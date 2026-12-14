package main

import (
	"encoding/json"
	"testing"
)

func TestNetBirdNetwork(t *testing.T) {
	n := nbNetwork("100.92.1.2/16", "fd00:1234:5678::2/64", "pixel.netbird.cloud", []nbPeer{
		{FQDN: "laptop.netbird.cloud", IP: "100.92.7.7", Routes: []string{"10.1.0.0/16", "0.0.0.0/0", "*.corp.example"}},
		{FQDN: "nas.netbird.cloud.", IP: "100.92.3.3/32", IPv6: "fd00:1234:5678::3"},
	})
	n.normalize()
	got, _ := json.Marshal(n)
	want := `{"self_v4":"100.92.1.2","self_v6":"fd00:1234:5678::2","domain":"netbird.cloud",` +
		`"prefixes":["10.1.0.0/16","100.92.0.0/16","fd00:1234:5678::/64"],` +
		`"peers":[{"name":"laptop.netbird.cloud","v4":"100.92.7.7","v6":null},` +
		`{"name":"nas.netbird.cloud","v4":"100.92.3.3","v6":"fd00:1234:5678::3"}]}`
	if string(got) != want {
		t.Errorf("got  %s\nwant %s", got, want)
	}
}

func TestNetBirdNetworkEmpty(t *testing.T) {
	n := nbNetwork("", "", "", nil)
	n.normalize()
	got, _ := json.Marshal(n)
	want := `{"self_v4":null,"self_v6":null,"domain":null,"prefixes":["100.64.0.0/10"],"peers":[]}`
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
