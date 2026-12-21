package main

import (
	"net/netip"
	"strconv"
)

// underlayRoute is a simplified routing-table entry used by the platform-free
// underlay selector so it can be unit-tested on any OS.
type underlayRoute struct {
	prefix          netip.Prefix
	ifIndex         uint32
	effectiveMetric uint64
	isMeshmux       bool
}

// selectUnderlayRoute picks the physical interface index that should carry
// outbound underlay traffic for dest (or the default route when dest is
// unspecified).
//
// Rules (consistent with Rust's select_underlay_index and the WFP anti-loop
// rule that blocks meshmux.exe from sending into its own Wintun adapter):
//   - Loopback destinations return (0, true) so callers leave the socket unbound.
//   - A numeric IPv6 zone (e.g. "fe80::1%12") selects that interface directly.
//   - Every route belonging to meshmux's adapter is skipped.
//   - Otherwise picks the longest-prefix, lowest-effective-metric physical route,
//     returning (0, false) if none exists.
func selectUnderlayRoute(routes []underlayRoute, dest netip.Addr) (ifIndex uint32, leaveUnbound bool) {
	if dest.IsValid() && dest.IsLoopback() {
		return 0, true
	}
	if dest.IsValid() && dest.Zone() != "" {
		if idx, err := strconv.ParseUint(dest.Zone(), 10, 32); err == nil && idx > 0 {
			return uint32(idx), false
		}
		// Strip non-numeric zone before Prefix.Contains, which rejects zoned addrs.
		dest = dest.WithZone("")
	}

	unspec := !dest.IsValid() || dest.IsUnspecified()
	var best *underlayRoute
	for i := range routes {
		r := &routes[i]
		if r.ifIndex == 0 || r.isMeshmux {
			continue
		}
		if unspec {
			if r.prefix.Bits() != 0 {
				continue
			}
			if dest.IsValid() && r.prefix.Addr().Is6() != dest.Is6() {
				continue
			}
		} else {
			if r.prefix.Addr().Is6() != dest.Is6() || !r.prefix.Contains(dest) {
				continue
			}
		}
		if best == nil ||
			r.prefix.Bits() > best.prefix.Bits() ||
			(r.prefix.Bits() == best.prefix.Bits() && r.effectiveMetric < best.effectiveMetric) {
			best = r
		}
	}
	if best == nil {
		return 0, false
	}
	return best.ifIndex, false
}

// orderDNSServers returns the ordered list of servers to try for one dial
// attempt. If requested is already in servers, it is tried first; otherwise
// rotation starts at cursor % len(servers) so Go's UDP retries advance past
// unresponsive servers instead of hammering servers[0].
func orderDNSServers(servers []string, requested string, cursor uint64) []string {
	if len(servers) == 0 {
		if requested != "" {
			return []string{requested}
		}
		return nil
	}
	start := int(cursor % uint64(len(servers)))
	for i, s := range servers {
		if s == requested {
			start = i
			break
		}
	}
	ordered := make([]string, 0, len(servers))
	for i := range servers {
		ordered = append(ordered, servers[(start+i)%len(servers)])
	}
	return ordered
}
