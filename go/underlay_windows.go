//go:build windows

package main

import (
	"context"
	"errors"
	"fmt"
	"log"
	"math/bits"
	"net"
	"net/http"
	"net/netip"
	"sort"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"
	"unsafe"

	nbnet "github.com/netbirdio/netbird/client/net"
	"golang.org/x/sys/windows"
	"golang.zx2c4.com/wireguard/windows/tunnel/winipcfg"
	"tailscale.com/net/dnscache"
)

const (
	// Fixed GUID matching core/meshmux-windows/src/net/wintun.rs.
	meshmuxWintunGUIDStr = "{8a1f0c52-6d3e-4b7a-9c41-6d6573686d78}"
	ipUnicastIfOpt       = 31
	ipv6UnicastIfOpt     = 31
	ipv6V6OnlyOpt        = 27
	underlayCacheTTL     = 30 * time.Second
)

var (
	meshmuxAdapterGUID = mustGUID(meshmuxWintunGUIDStr)

	underlayMu       sync.RWMutex
	refreshMu        sync.Mutex
	cacheGen         atomic.Uint64
	cachedRoutes4    []underlayRoute
	cachedRoutes6    []underlayRoute
	cachedDNS        []string
	cachedValid      bool
	cachedAt         time.Time
	lastDefaultIdxV4 uint32
	lastDefaultIdxV6 uint32
	baselineSeeded   bool

	dnsCursor atomic.Uint64

	changeTimerMu sync.Mutex
	changeTimer   *time.Timer
)

func mustGUID(s string) windows.GUID {
	g, err := windows.GUIDFromString(s)
	if err != nil {
		panic(err)
	}
	return g
}

func initUnderlay() {
	// 1. Hook NetBird sockets (gRPC, relay WS/QUIC, ICE/STUN, WireGuard UDP).
	nbnet.UnderlayControl = underlayControl

	// 2. Hook Go's default HTTP transport (used by NetBird SSO device flow).
	if tr, ok := http.DefaultTransport.(*http.Transport); ok {
		d := &net.Dialer{
			Timeout:   30 * time.Second,
			KeepAlive: 30 * time.Second,
			Control:   underlayControl,
		}
		tr.DialContext = d.DialContext
	}

	// 3. Replace Go's default DNS resolver and Tailscale's dnscache forwarder
	// with a pure-Go resolver that queries the physical underlay's DNS servers
	// directly over bound sockets, avoiding the Windows Dnscache/svchost deadlock.
	resolver := &net.Resolver{
		PreferGo: true,
		Dial:     dialUnderlayDNS,
	}
	net.DefaultResolver = resolver
	dnscache.Get().Forward = resolver

	// Seed baseline default interfaces and register OS change notifications.
	refreshUnderlayCache()
	if _, err := winipcfg.RegisterRouteChangeCallback(func(_ winipcfg.MibNotificationType, _ *winipcfg.MibIPforwardRow2) {
		onUnderlayChange()
	}); err != nil {
		log.Printf("meshmux-go: RegisterRouteChangeCallback failed (falling back to %s cache TTL): %v", underlayCacheTTL, err)
	}
	if _, err := winipcfg.RegisterInterfaceChangeCallback(func(_ winipcfg.MibNotificationType, _ *winipcfg.MibIPInterfaceRow) {
		onUnderlayChange()
	}); err != nil {
		log.Printf("meshmux-go: RegisterInterfaceChangeCallback failed (falling back to %s cache TTL): %v", underlayCacheTTL, err)
	}
}

func onUnderlayChange() {
	cacheGen.Add(1)
	underlayMu.Lock()
	cachedValid = false
	underlayMu.Unlock()

	// Debounce route/interface bursts before refreshing and deciding whether
	// pinned NetBird UDP sockets need to rebind.
	changeTimerMu.Lock()
	defer changeTimerMu.Unlock()
	if changeTimer != nil {
		changeTimer.Stop()
	}
	changeTimer = time.AfterFunc(400*time.Millisecond, func() {
		refreshUnderlayCache()
	})
}

func triggerNetBirdRebind() {
	instances.Range(func(_, v any) bool {
		if inst, ok := v.(*instance); ok {
			if nb, ok := inst.be.(*nbBackend); ok {
				nb.rebind()
			}
		}
		return true
	})
}

func getUnderlaySnapshot() (r4, r6 []underlayRoute, dnsServers []string) {
	underlayMu.RLock()
	if cachedValid && time.Since(cachedAt) < underlayCacheTTL {
		r4, r6, dnsServers = cachedRoutes4, cachedRoutes6, cachedDNS
		underlayMu.RUnlock()
		return
	}
	underlayMu.RUnlock()
	return refreshUnderlayCache()
}

func refreshUnderlayCache() (r4, r6 []underlayRoute, dnsServers []string) {
	refreshMu.Lock()
	defer refreshMu.Unlock()

	genBefore := cacheGen.Load()
	r4 = loadWindowsRoutes(windows.AF_INET)
	r6 = loadWindowsRoutes(windows.AF_INET6)
	dnsServers = loadWindowsDNSServers()
	idx4, _ := selectUnderlayRoute(r4, netip.IPv4Unspecified())
	idx6, _ := selectUnderlayRoute(r6, netip.IPv6Unspecified())

	rebind := false
	underlayMu.Lock()
	prev4, prev6, seeded := lastDefaultIdxV4, lastDefaultIdxV6, baselineSeeded
	cachedRoutes4 = r4
	cachedRoutes6 = r6
	cachedDNS = dnsServers
	cachedAt = time.Now()
	// Only mark valid if no OS change landed while we were reading the tables.
	cachedValid = cacheGen.Load() == genBefore
	lastDefaultIdxV4 = idx4
	lastDefaultIdxV6 = idx6
	baselineSeeded = true
	underlayMu.Unlock()

	// Rebind NetBird whenever a usable underlay interface appears or changes
	// (0 -> X or X -> Y), but never restart while transitioning offline (X -> 0).
	if seeded && ((idx4 != prev4 && idx4 != 0) || (idx6 != prev6 && idx6 != 0)) {
		rebind = true
	}
	if rebind {
		triggerNetBirdRebind()
	}
	return
}

func loadWindowsRoutes(family winipcfg.AddressFamily) []underlayRoute {
	rows, err := winipcfg.GetIPForwardTable2(family)
	if err != nil {
		return nil
	}
	type ifMeta struct {
		index     uint32
		metric    uint32
		isMeshmux bool
		usable    bool
	}
	metaCache := make(map[winipcfg.LUID]ifMeta)
	lookup := func(luid winipcfg.LUID) ifMeta {
		if m, ok := metaCache[luid]; ok {
			return m
		}
		var m ifMeta
		ifRow, err := luid.Interface()
		if err == nil && ifRow.OperStatus == winipcfg.IfOperStatusUp && ifRow.Type != winipcfg.IfTypeSoftwareLoopback {
			if ipIf, err := luid.IPInterface(family); err == nil {
				m = ifMeta{
					index:     ifRow.InterfaceIndex,
					metric:    ipIf.Metric,
					isMeshmux: ifRow.InterfaceGUID == meshmuxAdapterGUID,
					usable:    true,
				}
			}
		}
		metaCache[luid] = m
		return m
	}

	out := make([]underlayRoute, 0, len(rows))
	for i := range rows {
		r := &rows[i]
		if r.Loopback {
			continue
		}
		pfx := r.DestinationPrefix.Prefix()
		if !pfx.IsValid() {
			continue
		}
		m := lookup(r.InterfaceLUID)
		if !m.usable {
			continue
		}
		out = append(out, underlayRoute{
			prefix:          pfx,
			ifIndex:         m.index,
			effectiveMetric: uint64(m.metric) + uint64(r.Metric),
			isMeshmux:       m.isMeshmux,
		})
	}
	return out
}

func loadWindowsDNSServers() []string {
	adapters, err := winipcfg.GetAdaptersAddresses(windows.AF_UNSPEC, winipcfg.GAAFlagIncludeAllInterfaces)
	if err != nil {
		return nil
	}
	type entry struct {
		metric uint32
		addr   string
	}
	var found []entry
	for _, a := range adapters {
		if a.OperStatus != winipcfg.IfOperStatusUp || a.IfType == winipcfg.IfTypeSoftwareLoopback {
			continue
		}
		if strings.EqualFold(a.AdapterName(), meshmuxWintunGUIDStr) {
			continue
		}
		for s := a.FirstDNSServerAddress; s != nil; s = s.Next {
			ip := s.Address.IP()
			addr, ok := netip.AddrFromSlice(ip)
			if !ok {
				continue
			}
			addr = addr.Unmap()
			if addr.Is6() && isWindowsPlaceholderDNS6(addr) {
				continue
			}
			// Preserve the adapter's scope ID for link-local IPv6 DNS servers.
			if addr.Is6() && addr.IsLinkLocalUnicast() && a.IPv6IfIndex != 0 {
				addr = addr.WithZone(strconv.FormatUint(uint64(a.IPv6IfIndex), 10))
			}
			metric := a.Ipv4Metric
			if addr.Is6() {
				metric = a.Ipv6Metric
			}
			found = append(found, entry{
				metric: metric,
				addr:   net.JoinHostPort(addr.String(), "53"),
			})
		}
	}
	sort.SliceStable(found, func(i, j int) bool { return found[i].metric < found[j].metric })
	out := make([]string, 0, len(found))
	seen := make(map[string]struct{}, len(found))
	for _, e := range found {
		if _, dup := seen[e.addr]; !dup {
			seen[e.addr] = struct{}{}
			out = append(out, e.addr)
		}
	}
	return out
}

func isWindowsPlaceholderDNS6(ip netip.Addr) bool {
	b := ip.As16()
	// fec0:0:0:ffff::1..3
	return b[0] == 0xfe && b[1] == 0xc0 && b[2] == 0 && b[3] == 0 &&
		b[4] == 0 && b[5] == 0 && b[6] == 0xff && b[7] == 0xff &&
		b[8] == 0 && b[9] == 0 && b[10] == 0 && b[11] == 0 &&
		b[12] == 0 && b[13] == 0
}

// dialUnderlayDNS dials the machine's non-meshmux DNS servers over bound
// UDP/TCP sockets, advancing round-robin across attempts so UDP retries don't
// stay stuck on a dead first server.
func dialUnderlayDNS(ctx context.Context, network, address string) (net.Conn, error) {
	_, _, servers := getUnderlaySnapshot()
	cursor := dnsCursor.Add(1) - 1
	candidates := orderDNSServers(servers, address, cursor)
	d := &net.Dialer{
		Timeout: 3 * time.Second,
		Control: underlayControl,
	}
	var lastErr error
	for _, srv := range candidates {
		conn, err := d.DialContext(ctx, network, srv)
		if err == nil {
			return conn, nil
		}
		lastErr = err
	}
	if lastErr == nil {
		lastErr = errors.New("no underlay DNS servers available")
	}
	return nil, lastErr
}

// underlayControl binds a Windows socket to the best physical interface using
// IP_UNICAST_IF (big-endian) and/or IPV6_UNICAST_IF (host-endian).
func underlayControl(network, address string, c syscall.RawConn) error {
	dest := parseControlDest(network, address)
	r4, r6, _ := getUnderlaySnapshot()

	var idx4, idx6 uint32
	if !dest.IsValid() || dest.IsUnspecified() {
		idx4, _ = selectUnderlayRoute(r4, netip.IPv4Unspecified())
		idx6, _ = selectUnderlayRoute(r6, netip.IPv6Unspecified())
	} else {
		var leaveUnbound bool
		if dest.Is4() {
			idx4, leaveUnbound = selectUnderlayRoute(r4, dest)
			if leaveUnbound {
				return nil
			}
			if idx4 == 0 {
				return fmt.Errorf("no physical IPv4 underlay interface for %s", dest)
			}
		} else {
			idx6, leaveUnbound = selectUnderlayRoute(r6, dest)
			if leaveUnbound {
				return nil
			}
			if idx6 == 0 {
				return fmt.Errorf("no physical IPv6 underlay interface for %s", dest)
			}
		}
	}

	var controlErr error
	err := c.Control(func(fd uintptr) {
		switch {
		case strings.HasSuffix(network, "4"):
			if idx4 != 0 {
				controlErr = setIPv4UnicastIf(fd, idx4)
			}
		case strings.HasSuffix(network, "6"):
			if isDualStackSocket(fd) && idx4 != 0 {
				if err4 := setIPv4UnicastIf(fd, idx4); err4 != nil {
					controlErr = err4
					return
				}
			}
			if idx6 != 0 {
				controlErr = setIPv6UnicastIf(fd, idx6)
			}
		default:
			if idx4 != 0 {
				controlErr = setIPv4UnicastIf(fd, idx4)
			}
		}
	})
	if err != nil {
		return err
	}
	if controlErr != nil {
		log.Printf("meshmux-go: underlay bind %s %s: %v", network, address, controlErr)
	}
	return controlErr
}

func parseControlDest(network, address string) netip.Addr {
	if address == "" {
		if strings.HasSuffix(network, "6") {
			return netip.IPv6Unspecified()
		}
		return netip.IPv4Unspecified()
	}
	if ap, err := netip.ParseAddrPort(address); err == nil {
		return ap.Addr().Unmap()
	}
	if addr, err := netip.ParseAddr(address); err == nil {
		return addr.Unmap()
	}
	host, _, err := net.SplitHostPort(address)
	if err != nil {
		host = address
	}
	if host == "" {
		if strings.HasSuffix(network, "6") {
			return netip.IPv6Unspecified()
		}
		return netip.IPv4Unspecified()
	}
	if addr, err := netip.ParseAddr(host); err == nil {
		return addr.Unmap()
	}
	return netip.Addr{}
}

func setIPv4UnicastIf(fd uintptr, idx uint32) error {
	return windows.SetsockoptInt(windows.Handle(fd), windows.IPPROTO_IP, ipUnicastIfOpt, int(bits.ReverseBytes32(idx)))
}

func setIPv6UnicastIf(fd uintptr, idx uint32) error {
	return windows.SetsockoptInt(windows.Handle(fd), windows.IPPROTO_IPV6, ipv6UnicastIfOpt, int(idx))
}

func isDualStackSocket(fd uintptr) bool {
	var v6Only int32
	size := int32(unsafe.Sizeof(v6Only))
	err := windows.Getsockopt(windows.Handle(fd), windows.IPPROTO_IPV6, ipv6V6OnlyOpt, (*byte)(unsafe.Pointer(&v6Only)), &size)
	return err == nil && v6Only == 0
}
