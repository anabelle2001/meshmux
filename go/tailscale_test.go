package main

import (
	"encoding/json"
	"net/http/httptest"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"golang.org/x/net/dns/dnsmessage"

	"tailscale.com/ipn"
	"tailscale.com/net/netns"
	"tailscale.com/net/packet"
	"tailscale.com/tailcfg"
	"tailscale.com/tstest/integration"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/ipproto"
	"tailscale.com/types/logger"
)

// recorder collects what the shim would hand to the C callbacks.
type recorder struct {
	mu      sync.Mutex
	events  map[uint64][]string
	packets map[uint64][][]byte
	changed chan struct{}
}

func newRecorder(t *testing.T) *recorder {
	r := &recorder{
		events:  map[uint64][]string{},
		packets: map[uint64][][]byte{},
		changed: make(chan struct{}, 1),
	}
	eventHook = func(h uint64, b []byte) {
		t.Logf("event %d: %s", h, b)
		r.mu.Lock()
		r.events[h] = append(r.events[h], string(b))
		r.mu.Unlock()
		r.poke()
	}
	packetHook = func(h uint64, b []byte) {
		r.mu.Lock()
		r.packets[h] = append(r.packets[h], append([]byte(nil), b...))
		r.mu.Unlock()
		r.poke()
	}
	t.Cleanup(func() { eventHook, packetHook = nil, nil })
	return r
}

func (r *recorder) poke() {
	select {
	case r.changed <- struct{}{}:
	default:
	}
}

// waitFor polls cond (under the lock) until it is true or the timeout hits.
func (r *recorder) waitFor(t *testing.T, what string, timeout time.Duration, cond func() bool) {
	t.Helper()
	deadline := time.After(timeout)
	for {
		r.mu.Lock()
		ok := cond()
		r.mu.Unlock()
		if ok {
			return
		}
		select {
		case <-r.changed:
		case <-time.After(250 * time.Millisecond):
		case <-deadline:
			t.Fatalf("timed out waiting for %s", what)
		}
	}
}

func (r *recorder) lastNetwork(h uint64) *network {
	for i := len(r.events[h]) - 1; i >= 0; i-- {
		var ev struct {
			Type    string   `json:"type"`
			Network *network `json:"network"`
		}
		if json.Unmarshal([]byte(r.events[h][i]), &ev) == nil && ev.Type == "network" {
			return ev.Network
		}
	}
	return nil
}

// testControl starts an in-process control and DERP server.
func testControl(t *testing.T) *testcontrol.Server {
	netns.SetEnabled(false)
	t.Cleanup(func() { netns.SetEnabled(true) })
	t.Setenv("TS_NO_LOGS_NO_SUPPORT", "true")

	derpMap := integration.RunDERPAndSTUN(t, logger.Discard, "127.0.0.1")
	control := &testcontrol.Server{
		DERPMap:        derpMap,
		DNSConfig:      &tailcfg.DNSConfig{Proxied: true},
		MagicDNSDomain: "tail-scale.ts.net",
		Logf:           logger.Discard,
	}
	control.HTTPTestServer = httptest.NewUnstartedServer(control)
	control.HTTPTestServer.Start()
	t.Cleanup(control.HTTPTestServer.Close)
	return control
}

// TestTailscaleStopsAnytime stops clients at various moments of their start.
// Afterwards they must be gone for good: their state directory may be deleted
// or used by another client.
func TestTailscaleStopsAnytime(t *testing.T) {
	if testing.Short() {
		t.Skip("starts tsnet nodes")
	}
	control := testControl(t)
	rec := newRecorder(t)
	for n, after := range []time.Duration{0, 0, 200 * time.Microsecond, time.Millisecond, time.Millisecond, 2 * time.Millisecond, 10 * time.Millisecond, 300 * time.Millisecond} {
		dir := filepath.Join(t.TempDir(), "state")
		cfg, _ := json.Marshal(config{Kind: "tailscale", StateDir: dir, Hostname: "brief", ControlURL: control.HTTPTestServer.URL})
		h, err := newInstance(string(cfg))
		if err != nil {
			t.Fatal(err)
		}
		inst := lookup(h)
		if err := inst.start(); err != nil {
			t.Fatal(err)
		}
		if n%2 == 1 {
			if err := inst.login(); err != nil {
				t.Fatal(err)
			}
		}
		time.Sleep(after)
		if err := inst.stop(); err != nil {
			t.Errorf("stop after %v: %v", after, err)
		}
		if err := os.RemoveAll(dir); err != nil {
			t.Fatal(err)
		}
		rec.mu.Lock()
		events := len(rec.events[h])
		rec.mu.Unlock()
		time.Sleep(200 * time.Millisecond)
		if _, err := os.Stat(dir); !os.IsNotExist(err) {
			t.Errorf("stopped after %v, it still uses its state directory", after)
		}
		rec.mu.Lock()
		if late := rec.events[h][events:]; len(late) > 0 {
			t.Errorf("stopped after %v, it still reports %v", after, late)
		}
		rec.mu.Unlock()
		freeInstance(h)
	}
}

// TestTailscaleDataPath runs two Tailscale instances against an in-process
// control and DERP server and checks the packet path through the in-memory
// TUN in both directions, plus MagicDNS on 100.100.100.100.
func TestTailscaleDataPath(t *testing.T) {
	if testing.Short() {
		t.Skip("starts two tsnet nodes")
	}
	control := testControl(t)

	rec := newRecorder(t)
	newTS := func(name string) uint64 {
		cfg, _ := json.Marshal(config{
			Kind: "tailscale", StateDir: t.TempDir(), Hostname: name,
			ControlURL: control.HTTPTestServer.URL,
		})
		h, err := newInstance(string(cfg))
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { freeInstance(h) })
		if err := lookup(h).start(); err != nil {
			t.Fatal(err)
		}
		return h
	}
	a, b := newTS("node-a"), newTS("node-b")

	var netA, netB *network
	rec.waitFor(t, "both nodes to see each other", 60*time.Second, func() bool {
		netA, netB = rec.lastNetwork(a), rec.lastNetwork(b)
		return netA != nil && netB != nil && netA.SelfV4 != nil && netB.SelfV4 != nil &&
			len(netA.Peers) == 1 && len(netB.Peers) == 1
	})
	if netA.Domain == nil || *netA.Domain != "tail-scale.ts.net" {
		t.Errorf("domain = %v, want tail-scale.ts.net", netA.Domain)
	}
	if netA.Peers[0].Name != "node-b.tail-scale.ts.net" || deref(netA.Peers[0].V4) != *netB.SelfV4 {
		t.Errorf("A's peer = %+v, want node-b at %s", netA.Peers[0], *netB.SelfV4)
	}
	if !strings.Contains(strings.Join(netA.Prefixes, ","), "100.64.0.0/10") {
		t.Errorf("prefixes = %v", netA.Prefixes)
	}
	ipA := netip.MustParseAddr(*netA.SelfV4)
	ipB := netip.MustParseAddr(*netB.SelfV4)

	// A -> B: an echo request written into A's TUN comes out of B's.
	payload := []byte("\x12\x34\x00\x01meshmux ping")
	echo := packet.Generate(packet.ICMP4Header{
		IP4Header: packet.IP4Header{IPProto: ipproto.ICMPv4, Src: ipA, Dst: ipB},
		Type:      packet.ICMP4EchoRequest,
	}, payload)
	rec.waitFor(t, "the echo request at B", 30*time.Second, func() bool {
		// Resend until the WireGuard session is up.
		lookup(a).pipe.Send(echo)
		for _, p := range rec.packets[b] {
			var q packet.Parsed
			q.Decode(p)
			if q.IPProto == ipproto.ICMPv4 && q.Src.Addr() == ipA && q.Dst.Addr() == ipB &&
				strings.Contains(string(p), "meshmux ping") {
				return true
			}
		}
		return false
	})

	// MagicDNS: a query to 100.100.100.100 sent into A's TUN is answered by
	// tsnet itself, and the answer comes back out of A's TUN.
	q := dnsmessage.Message{
		Header: dnsmessage.Header{ID: 0x4d4d, RecursionDesired: true},
		Questions: []dnsmessage.Question{{
			Name:  dnsmessage.MustNewName("node-b.tail-scale.ts.net."),
			Type:  dnsmessage.TypeA,
			Class: dnsmessage.ClassINET,
		}},
	}
	query, err := q.Pack()
	if err != nil {
		t.Fatal(err)
	}
	quad100 := netip.MustParseAddr("100.100.100.100")
	dnsPkt := packet.Generate(packet.UDP4Header{
		IP4Header: packet.IP4Header{IPProto: ipproto.UDP, Src: ipA, Dst: quad100},
		SrcPort:   40000, DstPort: 53,
	}, query)
	rec.waitFor(t, "the MagicDNS answer at A", 30*time.Second, func() bool {
		lookup(a).pipe.Send(dnsPkt)
		for _, p := range rec.packets[a] {
			var pp packet.Parsed
			pp.Decode(p)
			if pp.IPProto != ipproto.UDP || pp.Src.Addr() != quad100 || pp.Src.Port() != 53 {
				continue
			}
			var m dnsmessage.Message
			if m.Unpack(pp.Payload()) != nil || m.ID != 0x4d4d {
				continue
			}
			for _, ans := range m.Answers {
				if r, ok := ans.Body.(*dnsmessage.AResource); ok && netip.AddrFrom4(r.A) == ipB {
					return true
				}
			}
		}
		return false
	})

	// Exit node: B offers a default route, A picks it, and a packet for an
	// internet address written into A's TUN comes out of B's.
	defaults := []netip.Prefix{netip.MustParsePrefix("0.0.0.0/0"), netip.MustParsePrefix("::/0")}
	lcB, err := lookup(b).be.(*tsBackend).srv.LocalClient()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := lcB.EditPrefs(t.Context(), &ipn.MaskedPrefs{
		Prefs: ipn.Prefs{AdvertiseRoutes: defaults}, AdvertiseRoutesSet: true,
	}); err != nil {
		t.Fatal(err)
	}
	for _, n := range control.AllNodes() {
		if n.Addresses[0].Addr() == ipB {
			control.SetSubnetRoutes(n.Key, defaults)
		}
	}
	rec.waitFor(t, "B to be offered as an exit node", 30*time.Second, func() bool {
		n := rec.lastNetwork(a)
		return len(n.ExitNodes) == 1 && n.ExitNodes[0].Peers[0] == "node-b.tail-scale.ts.net"
	})
	internet := netip.MustParseAddr("93.184.216.34")
	out := packet.Generate(packet.ICMP4Header{
		IP4Header: packet.IP4Header{IPProto: ipproto.ICMPv4, Src: ipA, Dst: internet},
		Type:      packet.ICMP4EchoRequest,
	}, payload)
	arrived := func() bool {
		for _, p := range rec.packets[b] {
			var q packet.Parsed
			q.Decode(p)
			if q.Src.Addr() == ipA && q.Dst.Addr() == internet {
				return true
			}
		}
		return false
	}
	lookup(a).pipe.Send(out)
	time.Sleep(500 * time.Millisecond)
	rec.mu.Lock()
	early, exitID := arrived(), rec.lastNetwork(a).ExitNodes[0].ID
	rec.mu.Unlock()
	if early {
		t.Error("internet traffic went to B before it was chosen as exit node")
	}
	if err := lookup(a).setExitNode(exitID); err != nil {
		t.Fatal(err)
	}
	rec.waitFor(t, "internet traffic at the exit node", 30*time.Second, func() bool {
		lookup(a).pipe.Send(out)
		return arrived()
	})

	// Stop and start again on the same pipe: the new tsnet.Server opens a
	// new TUN and the node comes back with its stored identity.
	if err := lookup(a).stop(); err != nil {
		t.Fatal(err)
	}
	rec.mu.Lock()
	rec.events[a] = nil
	rec.mu.Unlock()
	if err := lookup(a).start(); err != nil {
		t.Fatal(err)
	}
	rec.waitFor(t, "A to reconnect with the same address", 60*time.Second, func() bool {
		n := rec.lastNetwork(a)
		return n != nil && deref(n.SelfV4) == ipA.String()
	})
}
