package main

import (
	"encoding/json"
	"os"
	"testing"
	"time"
)

func startNetBird(t *testing.T, url, name string) uint64 {
	cfg, _ := json.Marshal(config{Kind: "netbird", StateDir: t.TempDir(), Hostname: name, ManagementURL: url,
		SetupKey: "A2C8E62B-38F5-4553-B31E-DD66C696CEBB"})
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

// TestNetBirdExitNode needs a running tests/netbird-server; set
// NETBIRD_TEST_URL to its address (http://127.0.0.1:33073). It only checks that
// the exit node is found; nix/tests.nix sends traffic through one.
func TestNetBirdExitNode(t *testing.T) {
	url := os.Getenv("NETBIRD_TEST_URL")
	if url == "" {
		t.Skip("NETBIRD_TEST_URL is not set")
	}
	rec := newRecorder(t)
	startNetBird(t, url, "gateway")
	client := startNetBird(t, url, "client")
	rec.waitFor(t, "the exit node to be offered", 30*time.Second, func() bool {
		n := rec.lastNetwork(client)
		return n != nil && len(n.ExitNodes) == 1 && n.ExitNodes[0].ID == "gateway-exit" && len(n.ExitNodes[0].Peers) == 1
	})

}
