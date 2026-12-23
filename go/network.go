package main

import (
	"net/netip"
	"slices"
	"strings"
)

// network is the "network" event payload of meshmux_go.h.
type network struct {
	SelfV4    *string    `json:"self_v4"`
	SelfV6    *string    `json:"self_v6"`
	Domain    *string    `json:"domain"`
	Prefixes  []string   `json:"prefixes"`
	Peers     []peer     `json:"peers"`
	ExitNodes []exitNode `json:"exit_nodes"`
	// ExitNode is the ID of the one in effect, or nil. It may lag behind the
	// wanted one, or stay nil if that can't be applied.
	ExitNode *string  `json:"exit_node"`
	Account  *account `json:"account"`
}

// account is whose device this is.
type account struct {
	Name string `json:"name,omitempty"` // usually an email address
	SSO  bool   `json:"sso"`            // signed in through a browser, not with a key
}

type peer struct {
	Name string  `json:"name"`
	V4   *string `json:"v4"`
	V6   *string `json:"v6"`
	// Online is nil when the network doesn't say.
	Online *bool `json:"online"`
	// Relayed is nil unless connected.
	Relayed *bool `json:"relayed"`
	// Connection holds transport, NAT traversal, endpoint and crypto metadata.
	Connection *connectionInfo `json:"connection,omitempty"`
}

type connectionInfo struct {
	Protocol       string  `json:"protocol,omitempty"`
	Crypto         string  `json:"crypto,omitempty"`
	NatTraversal   string  `json:"nat_traversal,omitempty"`
	LocalEndpoint  string  `json:"local_endpoint,omitempty"`
	RemoteEndpoint string  `json:"remote_endpoint,omitempty"`
	Relay          string  `json:"relay,omitempty"`
	LocalIceType   string  `json:"local_ice_type,omitempty"`
	RemoteIceType  string  `json:"remote_ice_type,omitempty"`
	PostQuantum    *bool   `json:"post_quantum,omitempty"`
	LastHandshake  *int64  `json:"last_handshake,omitempty"`
	RxBytes        *uint64 `json:"rx_bytes,omitempty"`
	TxBytes        *uint64 `json:"tx_bytes,omitempty"`
}

const wireGuardCrypto = "WireGuard Noise_IKpsk2 (Curve25519, ChaCha20-Poly1305, BLAKE2s)"

type exitNode struct {
	ID    string   `json:"id"`
	Name  string   `json:"name"`
	Peers []string `json:"peers"`
}

// normalize sorts and dedups so that equal states marshal identically.
func (n *network) normalize() {
	if n.Prefixes == nil {
		n.Prefixes = []string{}
	}
	slices.Sort(n.Prefixes)
	n.Prefixes = slices.Compact(n.Prefixes)
	if n.Peers == nil {
		n.Peers = []peer{}
	}
	slices.SortFunc(n.Peers, func(a, b peer) int {
		if c := strings.Compare(a.Name, b.Name); c != 0 {
			return c
		}
		return strings.Compare(deref(a.V4)+deref(a.V6), deref(b.V4)+deref(b.V6))
	})
	if n.ExitNodes == nil {
		n.ExitNodes = []exitNode{}
	}
	for _, e := range n.ExitNodes {
		slices.Sort(e.Peers)
	}
	slices.SortFunc(n.ExitNodes, func(a, b exitNode) int { return strings.Compare(a.ID, b.ID) })
}

func deref(s *string) string {
	if s == nil {
		return ""
	}
	return *s
}

func strp(s string) *string {
	if s == "" {
		return nil
	}
	return &s
}

// addrOf parses "1.2.3.4" or "1.2.3.4/16" and returns the address and, when
// a length was given, the masked prefix.
func addrOf(s string) (netip.Addr, netip.Prefix, bool) {
	s = strings.TrimSpace(s)
	if s == "" {
		return netip.Addr{}, netip.Prefix{}, false
	}
	if p, err := netip.ParsePrefix(s); err == nil {
		return p.Addr().Unmap(), p.Masked(), true
	}
	if a, err := netip.ParseAddr(s); err == nil {
		return a.Unmap(), netip.Prefix{}, true
	}
	return netip.Addr{}, netip.Prefix{}, false
}

// addrString returns s's address, or nil when s holds none.
func addrString(s string) *string {
	a, _, ok := addrOf(s)
	if !ok {
		return nil
	}
	return strp(a.String())
}

// fqdn strips the root dot that DNS names carry.
func fqdn(name string) string { return strings.TrimSuffix(name, ".") }

// domainOf returns name without its first label ("pixel.netbird.cloud" ->
// "netbird.cloud"), or "" when it has a single label.
func domainOf(name string) string {
	name = fqdn(name)
	if i := strings.IndexByte(name, '.'); i >= 0 && i+1 < len(name) {
		return name[i+1:]
	}
	return ""
}
