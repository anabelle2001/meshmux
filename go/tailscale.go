package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
	"tailscale.com/tailcfg"
	"tailscale.com/tsnet"
)

// Prefixes Tailscale assigns node addresses from (tsaddr.CGNATRange and
// tsaddr.TailscaleULARange).
var tailscalePrefixes = []string{"100.64.0.0/10", "fd7a:115c:a1e0::/48"}

// tsBackend runs one tsnet.Server on the instance's in-memory TUN. A new
// Server is made for every start, since a closed Server cannot be restarted.
type tsBackend struct {
	inst *instance

	mu     sync.Mutex
	srv    *tsnet.Server
	cancel context.CancelFunc
	done   chan struct{}

	pokeCh chan struct{}
}

func newTailscale(inst *instance) *tsBackend {
	return &tsBackend{inst: inst, pokeCh: make(chan struct{}, 1)}
}

func (b *tsBackend) poke() {
	select {
	case b.pokeCh <- struct{}{}:
	default:
	}
}

// login asks for the login page again. Tailscale's pages can be reopened, so
// it may be the same one. The answer arrives on the bus or in the status.
func (b *tsBackend) login() error {
	if err := b.start(); err != nil {
		return err
	}
	b.mu.Lock()
	srv := b.srv
	b.mu.Unlock()
	go func() {
		ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
		defer cancel()
		lc, err := srv.LocalClient()
		if err == nil {
			err = lc.StartLoginInteractive(ctx)
		}
		if err != nil {
			b.inst.logf("login: %v", err)
		}
		b.poke()
	}()
	return nil
}

func (b *tsBackend) newServer(withTUN bool) *tsnet.Server {
	i := b.inst
	srv := &tsnet.Server{
		Dir:        i.cfg.StateDir,
		Hostname:   i.cfg.Hostname,
		AuthKey:    i.cfg.AuthKey,
		ControlURL: i.cfg.ControlURL,
		Ephemeral:  false,
		UserLogf: func(format string, args ...any) {
			// Repeated every few seconds while waiting for a login; the host
			// shows the login page itself.
			if msg := fmt.Sprintf(format, args...); !strings.HasPrefix(msg, "To start this tsnet server") {
				i.logf("%s", msg)
			}
		},
	}
	if debug {
		srv.Logf = i.logf
	}
	if withTUN {
		srv.Tun = i.pipe.OpenTailscale(i.ifName())
	}
	return srv
}

func (b *tsBackend) start() error {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.srv != nil {
		select {
		case <-b.done:
			// The previous run failed by itself; replace it.
			b.cancel()
			b.srv.Close()
		default:
			return nil // running
		}
	}
	ctx, cancel := context.WithCancel(context.Background())
	b.srv = b.newServer(true)
	b.cancel = cancel
	b.done = make(chan struct{})
	b.inst.setState("starting")
	go b.run(ctx, b.srv, b.done)
	return nil
}

func (b *tsBackend) run(ctx context.Context, srv *tsnet.Server, done chan struct{}) {
	defer close(done)
	i := b.inst
	if err := srv.Start(); err != nil {
		i.setError(fmt.Errorf("tailscale start: %w", err))
		return
	}
	lc, err := srv.LocalClient()
	if err != nil {
		i.setError(fmt.Errorf("tailscale local client: %w", err))
		return
	}
	var wg sync.WaitGroup
	wg.Add(1)
	go func() {
		defer wg.Done()
		b.statusLoop(ctx, lc)
	}()
	// No events after stop returns: it waits for done, which waits for this.
	defer wg.Wait()

	for {
		err := b.watch(ctx, lc)
		if ctx.Err() != nil {
			return
		}
		// The bus drops subscribers that fall behind, for one. The server goes
		// on, and a new subscription starts with its current state.
		i.logf("state updates ended, subscribing again: %v", err)
		select {
		case <-ctx.Done():
			return
		case <-time.After(time.Second):
		}
	}
}

// watch reports state changes until the subscription ends.
func (b *tsBackend) watch(ctx context.Context, lc *local.Client) error {
	i := b.inst
	w, err := lc.WatchIPNBus(ctx, ipn.NotifyInitialState|ipn.NotifyPeerChanges)
	if err != nil {
		return err
	}
	defer w.Close()
	for {
		n, err := w.Next()
		if err != nil {
			return err
		}
		if n.ErrMessage != nil {
			i.setError(errors.New(*n.ErrMessage))
		}
		if n.State != nil {
			switch *n.State {
			case ipn.NoState, ipn.Starting:
				i.setState("starting")
			case ipn.NeedsLogin:
				i.setState("needs_login")
			case ipn.NeedsMachineAuth:
				i.setState("needs_approval")
			case ipn.Running:
				i.setState("connected")
			case ipn.Stopped:
				i.setState("stopped")
			}
		}
		if n.BrowseToURL != nil {
			i.loginURL(*n.BrowseToURL, "")
		}
		if n.State != nil || n.LoginFinished != nil || n.SelfChange != nil ||
			n.PeersChanged != nil || n.PeersRemoved != nil || n.PeerChangedPatch != nil {
			b.poke()
		}
	}
}

// statusLoop turns status snapshots into network events. It runs when the
// bus reports a change, coalescing bursts, and every 30s as a safety net.
func (b *tsBackend) statusLoop(ctx context.Context, lc *local.Client) {
	tick := time.NewTicker(30 * time.Second)
	defer tick.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-b.pokeCh:
			// Let a burst of notifications settle.
			select {
			case <-ctx.Done():
				return
			case <-time.After(200 * time.Millisecond):
			}
		case <-tick.C:
		}
		sctx, cancel := context.WithTimeout(ctx, 10*time.Second)
		st, err := lc.Status(sctx)
		cancel()
		if err != nil {
			if ctx.Err() == nil {
				b.inst.logf("status: %v", err)
			}
			continue
		}
		if st.BackendState == ipn.NeedsLogin.String() && st.AuthURL != "" {
			b.inst.loginURL(st.AuthURL, "")
		}
		if st.BackendState != ipn.Running.String() {
			continue
		}
		exit, err := b.applyExitNode(ctx, lc)
		if err != nil && ctx.Err() == nil {
			b.inst.logf("exit node: %v", err)
		}
		n := &network{Prefixes: append([]string(nil), tailscalePrefixes...), ExitNode: strp(exit)}
		if st.Self != nil {
			for _, a := range st.Self.TailscaleIPs {
				if a.Is4() && n.SelfV4 == nil {
					n.SelfV4 = strp(a.String())
				} else if a.Is6() && n.SelfV6 == nil {
					n.SelfV6 = strp(a.String())
				}
			}
		}
		if st.CurrentTailnet != nil {
			n.Domain = strp(fqdn(st.CurrentTailnet.MagicDNSSuffix))
		}
		n.Account = &account{SSO: b.inst.cfg.AuthKey == ""}
		if st.Self != nil {
			n.Account.Name = st.User[st.Self.UserID].LoginName
		}
		for _, ps := range st.Peer {
			p := peer{Name: fqdn(ps.DNSName)}
			if p.Name == "" {
				p.Name = ps.HostName
			}
			online := ps.Online
			p.Online = &online
			if direct := ps.CurAddr != ""; ps.Online && (direct || ps.Relay != "" && ps.Active) {
				relayed := !direct
				p.Relayed = &relayed
			}
			if ps.Online && (ps.CurAddr != "" || ps.PeerRelay != "" || ps.Relay != "" || !ps.LastHandshake.IsZero()) {
				ci := &connectionInfo{
					Protocol:       "WireGuard",
					Crypto:         wireGuardCrypto,
					RemoteEndpoint: ps.CurAddr,
				}
				switch {
				case ps.CurAddr != "":
					ci.NatTraversal = "Direct UDP (Tailscale Disco / NAT hole punching)"
					if ps.Relay != "" {
						ci.Relay = "DERP (" + ps.Relay + ", fallback)"
					}
				case ps.PeerRelay != "":
					ci.NatTraversal = "Relayed via Tailscale peer relay"
					ci.Relay = ps.PeerRelay
				case ps.Relay != "":
					ci.NatTraversal = "Relayed via DERP (" + ps.Relay + ")"
					ci.Relay = "DERP (" + ps.Relay + ")"
				}
				if !ps.LastHandshake.IsZero() {
					hs := ps.LastHandshake.Unix()
					ci.LastHandshake = &hs
				}
				if ps.RxBytes > 0 || ps.TxBytes > 0 {
					rx, tx := uint64(max(0, ps.RxBytes)), uint64(max(0, ps.TxBytes))
					ci.RxBytes, ci.TxBytes = &rx, &tx
				}
				p.Connection = ci
			}
			if ps.ExitNodeOption {
				name, _, _ := strings.Cut(p.Name, ".")
				n.ExitNodes = append(n.ExitNodes, exitNode{ID: string(ps.ID), Name: name, Peers: []string{p.Name}})
			}
			for _, a := range ps.TailscaleIPs {
				if a.Is4() && p.V4 == nil {
					p.V4 = strp(a.String())
				} else if a.Is6() && p.V6 == nil {
					p.V6 = strp(a.String())
				}
			}
			n.Peers = append(n.Peers, p)
		}
		b.inst.network(n)
	}
}

// applyExitNode brings the node's preferences in line with the wanted exit
// node, and returns the one that is in effect now. They persist in the state
// file, so "none" has to be applied too.
func (b *tsBackend) applyExitNode(ctx context.Context, lc *local.Client) (string, error) {
	want := tailcfg.StableNodeID(b.inst.wantedExitNode())
	prefs, err := lc.GetPrefs(ctx)
	if err != nil {
		return "", err
	}
	if prefs.ExitNodeID == want && !prefs.ExitNodeIP.IsValid() {
		return string(want), nil
	}
	_, err = lc.EditPrefs(ctx, &ipn.MaskedPrefs{
		Prefs:         ipn.Prefs{ExitNodeID: want},
		ExitNodeIDSet: true,
		ExitNodeIPSet: true,
	})
	if err != nil {
		return "", err
	}
	return string(want), nil
}

// halt shuts the running server down, if any, and waits for it.
func (b *tsBackend) halt() (*tsnet.Server, error) {
	b.mu.Lock()
	srv, cancel, done := b.srv, b.cancel, b.done
	b.srv, b.cancel, b.done = nil, nil, nil
	b.mu.Unlock()
	if srv == nil {
		return nil, nil
	}
	cancel()
	// Close mustn't overlap with Start, nor come before it: whoever calls
	// Start later (run, login) would bring the server to life for good.
	// Start runs only once, so this waits for it, or settles it here.
	var err error
	if srv.Start() == nil {
		err = srv.Close()
	}
	<-done
	return srv, err
}

func (b *tsBackend) stop() error {
	srv, err := b.halt()
	if srv != nil {
		b.inst.setState("stopped")
	}
	if err != nil {
		return fmt.Errorf("tailscale close: %w", err)
	}
	return nil
}

// logout tells the control server to forget this node, using the running
// server or else a temporary one on the same state, then deletes the local
// state either way.
func (b *tsBackend) logout() error {
	b.mu.Lock()
	srv := b.srv
	b.mu.Unlock()

	var remoteErr error
	if srv != nil {
		remoteErr = tsLogout(srv)
		b.halt()
	} else if _, err := os.Stat(filepath.Join(b.inst.cfg.StateDir, "tailscaled.state")); err == nil {
		tmp := b.newServer(false)
		tmp.AuthKey = "" // don't register just to log out
		if err := tmp.Start(); err != nil {
			remoteErr = err
		} else {
			remoteErr = tsLogout(tmp)
		}
		tmp.Close()
	}
	b.inst.setState("stopped")
	err := os.Remove(filepath.Join(b.inst.cfg.StateDir, "tailscaled.state"))
	if err != nil && !os.IsNotExist(err) {
		return fmt.Errorf("remove tailscale state: %w", err)
	}
	return notDeregistered(remoteErr)
}

func tsLogout(srv *tsnet.Server) error {
	lc, err := srv.LocalClient()
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	return lc.Logout(ctx)
}
