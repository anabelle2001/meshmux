package main

import (
	"net/netip"
	"slices"
	"testing"
)

func TestSelectUnderlayRoute(t *testing.T) {
	r := func(pfx string, idx uint32, metric uint64, meshmux bool) underlayRoute {
		return underlayRoute{
			prefix:          netip.MustParsePrefix(pfx),
			ifIndex:         idx,
			effectiveMetric: metric,
			isMeshmux:       meshmux,
		}
	}

	routes := []underlayRoute{
		r("0.0.0.0/1", 99, 5, true),
		r("128.0.0.0/1", 99, 5, true),
		r("100.64.0.0/10", 99, 5, true),
		r("0.0.0.0/0", 2, 35, false),
		r("0.0.0.0/0", 3, 20, false),
		r("192.168.1.0/24", 2, 35, false),
		r("fe80::/64", 4, 25, false),
	}

	// Loopback stays unbound.
	if idx, unbound := selectUnderlayRoute(routes, netip.MustParseAddr("127.0.0.1")); idx != 0 || !unbound {
		t.Fatalf("loopback: got (%d, %v), want (0, true)", idx, unbound)
	}

	// Public internet picks lowest-metric physical default, skipping meshmux routes.
	if idx, unbound := selectUnderlayRoute(routes, netip.MustParseAddr("1.1.1.1")); idx != 3 || unbound {
		t.Fatalf("internet: got (%d, %v), want (3, false)", idx, unbound)
	}

	// Unspecified wildcard picks lowest-metric physical default.
	if idx, unbound := selectUnderlayRoute(routes, netip.IPv4Unspecified()); idx != 3 || unbound {
		t.Fatalf("wildcard: got (%d, %v), want (3, false)", idx, unbound)
	}

	// LAN destination picks the LAN interface.
	if idx, unbound := selectUnderlayRoute(routes, netip.MustParseAddr("192.168.1.50")); idx != 2 || unbound {
		t.Fatalf("LAN: got (%d, %v), want (2, false)", idx, unbound)
	}

	// Overlay destinations still skip meshmux (consistent with WFP anti-loop).
	if idx, unbound := selectUnderlayRoute(routes, netip.MustParseAddr("100.100.1.5")); idx != 3 || unbound {
		t.Fatalf("overlay: got (%d, %v), want (3, false)", idx, unbound)
	}

	// Zoned IPv6 link-local selects the zone interface directly.
	if idx, unbound := selectUnderlayRoute(routes, netip.MustParseAddr("fe80::1%12")); idx != 12 || unbound {
		t.Fatalf("zoned v6: got (%d, %v), want (12, false)", idx, unbound)
	}

	// No physical routes -> fail closed (0, false).
	if idx, unbound := selectUnderlayRoute(routes[:3], netip.MustParseAddr("1.1.1.1")); idx != 0 || unbound {
		t.Fatalf("no underlay: got (%d, %v), want (0, false)", idx, unbound)
	}
}

func TestOrderDNSServers(t *testing.T) {
	servers := []string{"1.1.1.1:53", "8.8.8.8:53", "9.9.9.9:53"}
	// Rotation advances across successive cursor values when requested isn't listed.
	if got := orderDNSServers(servers, "127.0.0.1:53", 0); !slices.Equal(got, []string{"1.1.1.1:53", "8.8.8.8:53", "9.9.9.9:53"}) {
		t.Fatalf("cursor 0: got %v", got)
	}
	if got := orderDNSServers(servers, "127.0.0.1:53", 1); !slices.Equal(got, []string{"8.8.8.8:53", "9.9.9.9:53", "1.1.1.1:53"}) {
		t.Fatalf("cursor 1: got %v", got)
	}
	// When requested is in the underlay list, honor it first.
	if got := orderDNSServers(servers, "9.9.9.9:53", 0); !slices.Equal(got, []string{"9.9.9.9:53", "1.1.1.1:53", "8.8.8.8:53"}) {
		t.Fatalf("requested match: got %v", got)
	}
}
