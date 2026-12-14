package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sync"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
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
}

func newTailscale(inst *instance) *tsBackend { return &tsBackend{inst: inst} }

func (b *tsBackend) newServer(withTUN bool) *tsnet.Server {
	i := b.inst
	srv := &tsnet.Server{
		Dir:        i.cfg.StateDir,
		Hostname:   i.cfg.Hostname,
		AuthKey:    i.cfg.AuthKey,
		ControlURL: i.cfg.ControlURL,
		Ephemeral:  false,
		UserLogf:   i.logf,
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
	w, err := lc.WatchIPNBus(ctx, ipn.NotifyInitialState|ipn.NotifyPeerChanges)
	if err != nil {
		if ctx.Err() == nil {
			i.setError(fmt.Errorf("tailscale watch: %w", err))
		}
		return
	}
	defer w.Close()

	poke := make(chan struct{}, 1)
	var wg sync.WaitGroup
	wg.Add(1)
	go func() {
		defer wg.Done()
		b.statusLoop(ctx, lc, poke)
	}()
	// No events after stop returns: it waits for done, which waits for this.
	defer wg.Wait()

	for {
		n, err := w.Next()
		if err != nil {
			if ctx.Err() == nil {
				i.setError(fmt.Errorf("tailscale: %w", err))
			}
			return
		}
		if n.ErrMessage != nil {
			i.setError(errors.New(*n.ErrMessage))
		}
		if n.State != nil {
			switch *n.State {
			case ipn.NoState, ipn.Starting:
				i.setState("starting")
			case ipn.NeedsLogin, ipn.NeedsMachineAuth:
				// NeedsMachineAuth: logged in, waiting for an admin to
				// approve the device; there is no URL to open.
				i.setState("needs_login")
			case ipn.Running:
				i.setState("connected")
			case ipn.Stopped:
				i.setState("stopped")
			}
		}
		if n.BrowseToURL != nil {
			i.loginURL(*n.BrowseToURL)
		}
		if n.State != nil || n.LoginFinished != nil || n.SelfChange != nil ||
			n.PeersChanged != nil || n.PeersRemoved != nil || n.PeerChangedPatch != nil {
			select {
			case poke <- struct{}{}:
			default:
			}
		}
	}
}

// statusLoop turns status snapshots into network events. It runs when the
// bus reports a change, coalescing bursts, and every 30s as a safety net.
func (b *tsBackend) statusLoop(ctx context.Context, lc *local.Client, poke <-chan struct{}) {
	tick := time.NewTicker(30 * time.Second)
	defer tick.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-poke:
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
			b.inst.loginURL(st.AuthURL)
		}
		if st.BackendState != ipn.Running.String() {
			continue
		}
		n := &network{Prefixes: append([]string(nil), tailscalePrefixes...)}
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
		for _, ps := range st.Peer {
			p := peer{Name: fqdn(ps.DNSName)}
			if p.Name == "" {
				p.Name = ps.HostName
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
	err := srv.Close()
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
	if remoteErr != nil {
		b.inst.logf("logout from control server failed, forgetting the node locally only: %v", remoteErr)
	}
	b.inst.setState("stopped")
	err := os.Remove(filepath.Join(b.inst.cfg.StateDir, "tailscaled.state"))
	if err != nil && !os.IsNotExist(err) {
		return fmt.Errorf("remove tailscale state: %w", err)
	}
	return nil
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
