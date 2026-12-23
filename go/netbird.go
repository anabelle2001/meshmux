package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/netip"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/sirupsen/logrus"
	"golang.zx2c4.com/wireguard/wgctrl/wgtypes"
	"google.golang.org/grpc/codes"
	gstatus "google.golang.org/grpc/status"

	nbandroid "github.com/netbirdio/netbird/client/android"
	"github.com/netbirdio/netbird/client/embed"
	"github.com/netbirdio/netbird/client/iface/wgbackend"
	"github.com/netbirdio/netbird/client/mobile"
	"github.com/netbirdio/netbird/client/system"
	mgm "github.com/netbirdio/netbird/shared/management/client"
)

const (
	nbConfigFile  = "netbird.json"         // profilemanager config: keys, management URL
	nbAccountFile = "netbird.account.json" // login hint written by the SSO flow
)

func initNetBirdProcess() {
	// logrus is process-global: one level and output for all NetBird
	// instances. embed.New only touches them when asked, which we don't.
	if debug {
		logrus.SetLevel(logrus.DebugLevel)
	} else {
		logrus.SetLevel(logrus.WarnLevel)
	}
}

// nbBackend runs one embed.Client on the instance's in-memory TUN. A new
// Client is made for every start.
type nbBackend struct {
	inst *instance

	mu     sync.Mutex
	cancel context.CancelFunc
	done   chan struct{}

	pokeCh   chan struct{}
	loginCh  chan struct{} // login requests, for loginAttempt
	rebindCh chan struct{} // underlay interface changed on Windows
}

var errNetBirdRebind = errors.New("underlay interface changed")

func newNetBird(inst *instance) *nbBackend {
	return &nbBackend{
		inst:     inst,
		pokeCh:   make(chan struct{}, 1),
		loginCh:  make(chan struct{}, 1),
		rebindCh: make(chan struct{}, 1),
	}
}

func (b *nbBackend) rebind() {
	select {
	case b.rebindCh <- struct{}{}:
	default:
	}
}

func (b *nbBackend) poke() {
	select {
	case b.pokeCh <- struct{}{}:
	default:
	}
}

func (b *nbBackend) login() error {
	if err := b.start(); err != nil {
		return err
	}
	select {
	case b.loginCh <- struct{}{}:
	default:
	}
	return nil
}

func (b *nbBackend) cfgPath() string { return filepath.Join(b.inst.cfg.StateDir, nbConfigFile) }

func (b *nbBackend) start() error {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.done != nil {
		select {
		case <-b.done: // the previous run failed by itself
			b.cancel()
		default:
			return nil // running
		}
	}
	ctx, cancel := context.WithCancel(context.Background())
	b.cancel = cancel
	b.done = make(chan struct{})
	b.inst.setState("starting")
	go b.run(ctx, b.done)
	return nil
}

func (b *nbBackend) run(ctx context.Context, done chan struct{}) {
	defer close(done)
	// Once connected, NetBird reconnects by itself, but it gives up if the
	// first attempt fails, e.g. because the phone has no internet yet.
	wait := nbRetryFirst
	for {
		err := b.connect(ctx)
		if ctx.Err() != nil || err == nil {
			return
		}
		if errors.Is(err, errNetBirdRebind) {
			b.inst.setState("starting")
			wait = nbRetryFirst
			continue
		}
		b.inst.setError(err)
		if nbRefused(err) {
			return
		}
		select {
		case <-ctx.Done():
			return
		case <-time.After(wait):
		}
		wait = min(2*wait, nbRetryMax)
	}
}

const (
	nbRetryFirst = 2 * time.Second
	nbRetryMax   = 30 * time.Second
)

// nbRefused tells an answer that trying again won't change, like a setup key
// that isn't valid, from not getting an answer.
func nbRefused(err error) bool {
	switch gstatus.Code(err) {
	case codes.PermissionDenied, codes.Unauthenticated, codes.InvalidArgument:
		return true
	}
	return false
}

// connect runs one client until ctx ends. An error means it never got going.
func (b *nbBackend) connect(ctx context.Context) error {
	// Drain any stale rebind signal from before this attempt started.
	select {
	case <-b.rebindCh:
	default:
	}
	i := b.inst
	mtu := uint16(i.cfg.MTU)
	lazy := false // connecting only on demand would leave peers' online state unknown
	port := 0     // random: several instances share the host's UDP ports
	name := i.ifName()
	opts := embed.Options{
		DeviceName:    i.cfg.Hostname,
		ManagementURL: i.cfg.ManagementURL,
		ConfigPath:    b.cfgPath(),
		// No StatePath: in netstack mode that keeps state in memory, and
		// embed would otherwise set the process-wide NB_DNS_STATE_FILE.
		MTU:           &mtu,
		WireguardPort: &port,
		InterfaceName: name,

		LazyConnectionEnabled: &lazy,
		TUN: func() (wgbackend.TUN, error) {
			return i.pipe.OpenNetBird(name), nil
		},
	}
	interactive := i.cfg.SetupKey == ""
	if interactive {
		// embed.New insists on a credential. Use the profile's own key,
		// creating the profile first if needed, and run the SSO flow below
		// if management doesn't know the key yet.
		key, err := ensureNetBirdIdentity(b.cfgPath(), i.cfg.ManagementURL)
		if err != nil {
			return fmt.Errorf("netbird identity: %w", err)
		}
		opts.PrivateKey = key
	} else {
		opts.SetupKey = i.cfg.SetupKey
	}

	client, err := embed.New(opts)
	if err != nil {
		return fmt.Errorf("netbird: %w", err)
	}

	if interactive {
		if err := b.loginInteractive(ctx, client); err != nil {
			return fmt.Errorf("netbird login: %w", err)
		}
		i.setState("starting")
	}

	if err := client.Start(ctx); err != nil {
		return fmt.Errorf("netbird start: %w", err)
	}
	i.setState("connected")
	rebind := b.statusLoop(ctx, client)

	stopCtx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	if err := client.Stop(stopCtx); err != nil && !errors.Is(err, embed.ErrClientNotStarted) {
		i.logf("stop: %v", err)
	}
	if rebind {
		return errNetBirdRebind
	}
	return nil
}

// ensureNetBirdIdentity returns the WireGuard private key stored in the
// profile at cfgPath, creating the profile (and key) when there is none.
func ensureNetBirdIdentity(cfgPath, mgmURL string) (string, error) {
	if key, err := readNetBirdKey(cfgPath); err == nil && key != "" {
		return key, nil
	}
	// NewAuth loads or creates the config file without network access.
	if _, err := nbandroid.NewAuth(cfgPath, mgmURL, nil); err != nil {
		return "", err
	}
	key, err := readNetBirdKey(cfgPath)
	if err == nil && key == "" {
		err = errors.New("config has no private key")
	}
	return key, err
}

type nbStoredConfig struct {
	PrivateKey    string
	ManagementURL *url.URL
}

func readNetBirdConfig(cfgPath string) (nbStoredConfig, error) {
	var c nbStoredConfig
	raw, err := os.ReadFile(cfgPath)
	if err != nil {
		return c, err
	}
	err = json.Unmarshal(raw, &c)
	return c, err
}

func readNetBirdKey(cfgPath string) (string, error) {
	c, err := readNetBirdConfig(cfgPath)
	return c.PrivateKey, err
}

// loginInteractive registers the peer through the management server's
// device authorization (RFC 8628) flow when it isn't registered yet: the
// user opens the verification URL in any browser and confirms the code.
//
// A code is good for one visit. When the user comes back after abandoning
// one, or the code was refused or ran out, the next login request (see
// instance.login) gets a new one. Until then nothing is polled.
func (b *nbBackend) loginInteractive(ctx context.Context, client *embed.Client) error {
	cfg, err := client.GetConfig()
	if err != nil {
		return err
	}
	// Registration happens here, not in embed's Start, so the device name has
	// to be passed the same way embed does; otherwise the OS hostname is used.
	ctx = context.WithValue(ctx, system.DeviceNameCtxKey, b.inst.cfg.Hostname)
	newAuth := func(ctx context.Context) *nbandroid.Auth {
		return nbandroid.NewAuthWithConfig(ctx, &cfg, b.cfgPath())
	}
	for {
		again, err := b.loginAttempt(ctx, newAuth)
		if !again {
			// A request that came too late must not open a page next time.
			b.inst.loginWanted.Store(false)
			select {
			case <-b.loginCh:
			default:
			}
			return err
		}
	}
}

// loginAttempt runs one code's worth of login. again means another attempt
// was asked for.
func (b *nbBackend) loginAttempt(parent context.Context, newAuth func(context.Context) *nbandroid.Auth) (again bool, err error) {
	ctx, cancel := context.WithCancel(parent)
	defer cancel()
	res := make(nbLoginResult, 1)
	page := &nbLoginPage{ctx: ctx, inst: b.inst}
	// isAndroidTV=true forces the device code flow: PKCE would need a
	// browser redirect back to a localhost listener in this process.
	newAuth(ctx).Login(res, page, true)
	over := false // the code is dead; only a new attempt helps
	for {
		select {
		case <-parent.Done():
			return false, parent.Err()
		case err := <-res:
			// Anything that goes wrong between showing the page and getting
			// a token means the user didn't finish: cancelled, or too late.
			if err != nil && page.wasShown() && strings.Contains(err.Error(), "interactive sso login failed") {
				b.inst.logf("login not finished: %v", err)
				over = true
				b.inst.loginPageOver()
				if b.inst.loginWanted.Load() {
					return true, nil
				}
				continue
			}
			return false, err
		case <-b.loginCh:
			if !over && page.give() {
				continue
			}
			return true, nil
		}
	}
}

type nbLoginResult chan error

func (r nbLoginResult) OnSuccess()        { r <- nil }
func (r nbLoginResult) OnError(err error) { r <- err }

// nbLoginPage is the page of one login attempt.
type nbLoginPage struct {
	ctx  context.Context // the attempt's: once over, no more events
	inst *instance

	mu        sync.Mutex
	url, code string
	given     bool // in answer to a login request
}

// Open is called by the login flow once it has a code.
func (o *nbLoginPage) Open(verificationURL, userCode string) {
	if verificationURL == "" || o.ctx.Err() != nil {
		return
	}
	o.mu.Lock()
	defer o.mu.Unlock()
	o.url, o.code = verificationURL, userCode
	o.given = o.inst.loginURL(o.url, o.code)
}

func (o *nbLoginPage) wasShown() bool {
	o.mu.Lock()
	defer o.mu.Unlock()
	return o.url != ""
}

// give answers a login request with this page. False if it was already given
// out, so its code may have been used.
func (o *nbLoginPage) give() bool {
	o.mu.Lock()
	defer o.mu.Unlock()
	if o.given {
		return !o.inst.loginWanted.Load() // Open just answered this very request
	}
	if o.url != "" {
		o.given = o.inst.loginURL(o.url, o.code)
	}
	return true // if there is no page yet, Open will answer
}

func (o *nbLoginPage) OnLoginSuccess() {}

func (b *nbBackend) statusLoop(ctx context.Context, client *embed.Client) bool {
	tick := time.NewTicker(2 * time.Second)
	email := mobile.ReadProfileEmail(b.cfgPath()) // stored by the SSO login
	// Since when each peer has been in "Connecting". NetBird's own timestamp
	// restarts with every attempt.
	connecting := map[string]time.Time{}
	online := func(key, status string, expired bool) *bool {
		if status != "Connecting" {
			delete(connecting, key)
		} else if _, ok := connecting[key]; !ok {
			connecting[key] = time.Now()
		}
		return nbOnline(status, expired, time.Since(connecting[key]))
	}
	defer tick.Stop()
	for {
		if st, err := client.Status(); err == nil {
			names := make(map[string]string, len(st.Peers)) // by public key
			peers := make([]nbPeer, 0, len(st.Peers))
			for _, ps := range st.Peers {
				p := nbPeer{FQDN: ps.FQDN, IP: ps.IP, IPv6: ps.IPv6, Online: online(ps.PubKey, ps.ConnStatus.String(), client.PeerExpired(ps.PubKey))}
				if ps.ConnStatus.String() == "Connected" {
					relayed := ps.Relayed
					p.Relayed = &relayed
					pq := ps.RosenpassEnabled
					crypto := wireGuardCrypto
					if pq {
						crypto += " + Rosenpass PQ-PSK"
					}
					ci := &connectionInfo{
						Protocol:       "WireGuard",
						Crypto:         crypto,
						NatTraversal:   nbNatTraversal(ps.Relayed, ps.LocalIceCandidateType, ps.RemoteIceCandidateType, ps.RelayServerAddress),
						LocalEndpoint:  ps.LocalIceCandidateEndpoint,
						RemoteEndpoint: ps.RemoteIceCandidateEndpoint,
						Relay:          ps.RelayServerAddress,
						LocalIceType:   ps.LocalIceCandidateType,
						RemoteIceType:  ps.RemoteIceCandidateType,
						PostQuantum:    &pq,
					}
					if !ps.LastWireguardHandshake.IsZero() {
						hs := ps.LastWireguardHandshake.Unix()
						ci.LastHandshake = &hs
					}
					if ps.BytesRx > 0 || ps.BytesTx > 0 {
						rx, tx := uint64(max(0, ps.BytesRx)), uint64(max(0, ps.BytesTx))
						ci.RxBytes, ci.TxBytes = &rx, &tx
					}
					p.Connection = ci
				}
				names[ps.PubKey] = fqdn(ps.FQDN)
				for r := range ps.GetRoutes() {
					p.Routes = append(p.Routes, r)
				}
				peers = append(peers, p)
			}
			self := st.LocalPeerState
			n := nbNetwork(self.IP, self.IPv6, self.FQDN, peers)
			n.ExitNodes, n.ExitNode = b.syncExitNode(client, names)
			n.Account = &account{Name: email, SSO: email != "" || b.inst.cfg.SetupKey == ""}
			b.inst.network(n)
		}
		select {
		case <-ctx.Done():
			return false
		case <-b.rebindCh:
			return true
		case <-tick.C:
		case <-b.pokeCh:
		}
	}
}

// syncExitNode selects the wanted exit node if it isn't yet, and returns the
// ones on offer and the one in effect. names maps public keys to peer names.
func (b *nbBackend) syncExitNode(client *embed.Client, names map[string]string) ([]exitNode, *string) {
	nodes, err := client.ExitNodes()
	if err != nil {
		return nil, nil // engine not up yet
	}
	want := b.inst.wantedExitNode()
	var out []exitNode
	change := false
	for _, n := range nodes {
		e := exitNode{ID: n.ID, Name: n.ID}
		for _, key := range n.Peers {
			if name := names[key]; name != "" {
				e.Peers = append(e.Peers, name)
			}
		}
		if e.Peers == nil {
			e.Peers = []string{}
		}
		out = append(out, e)
		// Management can select one by itself; only the user's choice counts.
		if n.Selected != (n.ID == want) {
			change = true
		}
	}
	if !slices.ContainsFunc(nodes, func(n embed.ExitNode) bool { return n.ID == want }) {
		want = "" // not offered (any more)
	}
	if change {
		if err := client.SelectExitNode(want); err != nil {
			b.inst.logf("exit node: %v", err)
			return out, nil
		}
	}
	return out, strp(want)
}

// nbOfflineAfter is how long a connection attempt may take before the peer
// is shown as offline.
const nbOfflineAfter = 20 * time.Second

// nbOnline guesses whether a peer is online. NetBird doesn't report that;
// it only knows whether its own connection to the peer is up. A connection
// that stays in "Connecting" means the peer isn't answering. "Idle" peers
// are only connected to when there is traffic, so nothing is known.
func nbOnline(connStatus string, expired bool, inState time.Duration) *bool {
	online := connStatus == "Connected"
	switch {
	case online, expired, connStatus == "Connecting" && inState > nbOfflineAfter:
		return &online
	}
	return nil
}

// nbPeer is the part of NetBird's peer.State (an internal type) we use.
type nbPeer struct {
	FQDN, IP, IPv6 string
	Online         *bool
	Relayed        *bool
	Connection     *connectionInfo
	Routes         []string
}

func nbNatTraversal(relayed bool, localICE, remoteICE, relayAddr string) string {
	if relayed {
		if relayAddr != "" {
			return fmt.Sprintf("Relayed via NetBird relay (%s)", relayAddr)
		}
		if localICE != "" || remoteICE != "" {
			return fmt.Sprintf("Relayed via TURN/ICE (%s ↔ %s)", orUnknown(localICE), orUnknown(remoteICE))
		}
		return "Relayed"
	}
	if localICE == "host" && remoteICE == "host" {
		return "Direct LAN (ICE host ↔ host)"
	}
	if localICE != "" || remoteICE != "" {
		return fmt.Sprintf("Direct P2P via ICE UDP hole punching (%s ↔ %s)", orUnknown(localICE), orUnknown(remoteICE))
	}
	return "Direct P2P (ICE)"
}

func orUnknown(s string) string {
	if s == "" {
		return "?"
	}
	return s
}

// nbNetwork builds the network event from NetBird's status. Our own address
// carries the account network's length ("100.92.1.2/16"), which gives the
// prefix; client routes the peers serve are added too.
func nbNetwork(selfV4, selfV6, selfFQDN string, peers []nbPeer) *network {
	n := &network{
		SelfV4: addrString(selfV4),
		SelfV6: addrString(selfV6),
		Domain: strp(domainOf(selfFQDN)),
	}
	if _, p, ok := addrOf(selfV4); ok && p.IsValid() {
		n.Prefixes = append(n.Prefixes, p.String())
	} else {
		n.Prefixes = append(n.Prefixes, "100.64.0.0/10")
	}
	if _, p, ok := addrOf(selfV6); ok && p.IsValid() {
		n.Prefixes = append(n.Prefixes, p.String())
	}
	for _, ps := range peers {
		n.Peers = append(n.Peers, peer{Name: fqdn(ps.FQDN), V4: addrString(ps.IP), V6: addrString(ps.IPv6), Online: ps.Online, Relayed: ps.Relayed, Connection: ps.Connection})
		for _, r := range ps.Routes {
			p, err := netip.ParsePrefix(r)
			// Domain routes aren't prefixes. Default routes (exit nodes)
			// are left out: taking all traffic is the host's decision.
			if err != nil || p.Bits() == 0 {
				continue
			}
			n.Prefixes = append(n.Prefixes, p.Masked().String())
		}
	}
	return n
}

func (b *nbBackend) halt() bool {
	b.mu.Lock()
	cancel, done := b.cancel, b.done
	b.cancel, b.done = nil, nil
	b.mu.Unlock()
	if done == nil {
		return false
	}
	cancel()
	<-done
	return true
}

func (b *nbBackend) stop() error {
	if b.halt() {
		b.inst.setState("stopped")
	}
	return nil
}

// logout deregisters the peer from the management server, then deletes the
// profile so the next start needs a new login.
func (b *nbBackend) logout() error {
	b.halt()
	b.inst.setState("stopped")
	cfgPath := b.cfgPath()
	var remoteErr error
	stored, err := readNetBirdConfig(cfgPath)
	if err == nil && stored.PrivateKey != "" {
		remoteErr = nbDeregister(stored, b.inst.cfg.ManagementURL)
	}
	for _, f := range []string{cfgPath, filepath.Join(b.inst.cfg.StateDir, nbAccountFile)} {
		if err := os.Remove(f); err != nil && !os.IsNotExist(err) {
			return fmt.Errorf("remove %s: %w", f, err)
		}
	}
	return notDeregistered(remoteErr)
}

func nbDeregister(stored nbStoredConfig, fallbackURL string) error {
	key, err := wgtypes.ParseKey(stored.PrivateKey)
	if err != nil {
		return err
	}
	u := stored.ManagementURL
	if u == nil || u.Host == "" {
		if u, err = url.Parse(fallbackURL); err != nil {
			return err
		}
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	c, err := mgm.NewClient(ctx, u.Host, key, u.Scheme == "https")
	if err != nil {
		return err
	}
	defer c.Close()
	if err := c.Logout(); err != nil {
		if s, ok := gstatus.FromError(err); ok && s.Code() == codes.NotFound {
			return nil // already gone
		}
		return err
	}
	return nil
}
