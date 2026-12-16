package main

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"strings"
	"testing"
	"time"

	"google.golang.org/grpc/codes"
	gstatus "google.golang.org/grpc/status"
)

// newInstance points unset scratch variables into its state dir, which for a
// test is gone before the next one runs.
func TestMain(m *testing.M) {
	for _, env := range []string{"TMPDIR", "XDG_CACHE_HOME"} {
		if os.Getenv(env) == "" {
			os.Setenv(env, os.TempDir())
		}
	}
	os.Exit(m.Run())
}

func TestNBOnline(t *testing.T) {
	str := func(b *bool) string {
		if b == nil {
			return "unknown"
		}
		return map[bool]string{true: "online", false: "offline"}[*b]
	}
	for _, c := range []struct {
		status  string
		expired bool
		in      time.Duration
		want    string
	}{
		{"Connected", false, 0, "online"},
		{"Connecting", false, time.Second, "unknown"},
		{"Connecting", false, time.Minute, "offline"},
		{"Idle", false, time.Hour, "unknown"},
		{"Idle", true, 0, "offline"},
	} {
		if got := str(nbOnline(c.status, c.expired, c.in)); got != c.want {
			t.Errorf("%s (expired=%v, %v): %s, want %s", c.status, c.expired, c.in, got, c.want)
		}
	}
}

func TestNetBirdNetwork(t *testing.T) {
	n := nbNetwork("100.92.1.2/16", "fd00:1234:5678::2/64", "pixel.netbird.cloud", []nbPeer{
		{FQDN: "laptop.netbird.cloud", IP: "100.92.7.7", Online: new(bool), Routes: []string{"10.1.0.0/16", "0.0.0.0/0", "*.corp.example"}},
		{FQDN: "nas.netbird.cloud.", IP: "100.92.3.3/32", IPv6: "fd00:1234:5678::3"},
	})
	n.normalize()
	got, _ := json.Marshal(n)
	want := `{"self_v4":"100.92.1.2","self_v6":"fd00:1234:5678::2","domain":"netbird.cloud",` +
		`"prefixes":["10.1.0.0/16","100.92.0.0/16","fd00:1234:5678::/64"],` +
		`"peers":[{"name":"laptop.netbird.cloud","v4":"100.92.7.7","v6":null,"online":false,"relayed":null},` +
		`{"name":"nas.netbird.cloud","v4":"100.92.3.3","v6":"fd00:1234:5678::3","online":null,"relayed":null}],"exit_nodes":[],"exit_node":null,"account":null}`
	if string(got) != want {
		t.Errorf("got  %s\nwant %s", got, want)
	}
}

func TestNetBirdNetworkEmpty(t *testing.T) {
	n := nbNetwork("", "", "", nil)
	n.normalize()
	got, _ := json.Marshal(n)
	want := `{"self_v4":null,"self_v6":null,"domain":null,"prefixes":["100.64.0.0/10"],"peers":[],"exit_nodes":[],"exit_node":null,"account":null}`
	if string(got) != want {
		t.Errorf("got  %s\nwant %s", got, want)
	}
}

func TestDomainOf(t *testing.T) {
	for in, want := range map[string]string{
		"pixel.netbird.cloud":    "netbird.cloud",
		"pixel.tail1234.ts.net.": "tail1234.ts.net",
		"pixel":                  "",
		"":                       "",
	} {
		if got := domainOf(in); got != want {
			t.Errorf("domainOf(%q) = %q, want %q", in, got, want)
		}
	}
}

func TestNewInstanceValidation(t *testing.T) {
	for _, cfg := range []string{
		`{"kind":"tailscale"}`,
		`{"kind":"nope","state_dir":"` + t.TempDir() + `"}`,
		`{"kind":"netbird","state_dir":"` + t.TempDir() + `","mtu":100}`,
		`not json`,
	} {
		if h, err := newInstance(cfg); err == nil {
			t.Errorf("newInstance(%s) = %d, want an error", cfg, h)
		}
	}
	h, err := newInstance(`{"kind":"netbird","state_dir":"` + t.TempDir() + `"}`)
	if err != nil {
		t.Fatal(err)
	}
	inst := lookup(h)
	if inst.cfg.MTU != defaultMTU || inst.cfg.ManagementURL != defaultManagementURL || inst.ifName() == "" {
		t.Errorf("defaults not applied: %+v", inst.cfg)
	}
	freeInstance(h)
	if lookup(h) != nil {
		t.Error("handle still registered after free")
	}
}

// A login page is handed out once; after that only a new code will do.
func TestNBLoginPageIsGivenOnce(t *testing.T) {
	var events []string
	eventHook = func(_ uint64, b []byte) { events = append(events, string(b)) }
	t.Cleanup(func() { eventHook = nil })
	inst := &instance{h: 1}
	page := &nbLoginPage{ctx: t.Context(), inst: inst}

	inst.loginWanted.Store(true)
	if !page.give() || len(events) != 0 {
		t.Error("before there is a page, the request should wait for it")
	}
	inst.loginWanted.Store(false)
	page.Open("https://login.example/?user_code=AB-CD", "AB-CD") // nobody asked yet
	last := func() string { return events[len(events)-1] }
	if want := `{"type":"login_url","url":"https://login.example/?user_code=AB-CD","code":"AB-CD","requested":false}`; last() != want {
		t.Errorf("got %s", last())
	}
	n := len(events)
	inst.loginWanted.Store(true)
	if !page.give() || len(events) != n+1 || !strings.Contains(last(), `"requested":true`) {
		t.Errorf("the first request should get this page: %v", events)
	}
	inst.loginWanted.Store(true)
	if page.give() || len(events) != n+1 {
		t.Error("the second request needs a new code")
	}
}

func TestNetBirdRetriesUnlessRefused(t *testing.T) {
	if nbRefused(fmt.Errorf("netbird start: %w", context.DeadlineExceeded)) {
		t.Error("no answer is worth another try")
	}
	if !nbRefused(fmt.Errorf("netbird start: %w", gstatus.Error(codes.PermissionDenied, "setup key is invalid"))) {
		t.Error("a bad key stays bad")
	}
}
