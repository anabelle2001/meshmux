//! Finding the physical underlay interface and non-default remote prefixes,
//! excluding meshmux's own Wintun adapter, and binding outbound sockets with
//! `IP_UNICAST_IF` / `IPV6_UNICAST_IF` so they bypass the tunnel.

use std::collections::{BTreeSet, HashMap};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::os::windows::io::AsRawSocket;

use meshmux::Prefix;
use windows_sys::Win32::Foundation::NO_ERROR;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfEntry2, GetIpForwardTable2, GetIpInterfaceEntry, InitializeIpInterfaceEntry, IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_ROW2,
    MIB_IPFORWARD_TABLE2, MIB_IPINTERFACE_ROW,
};
use windows_sys::Win32::NetworkManagement::Ndis::{IfOperStatusUp, NET_LUID_LH};
use windows_sys::Win32::Networking::WinSock::{
    setsockopt, WSAGetLastError, ADDRESS_FAMILY, AF_INET, AF_INET6, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, IP_UNICAST_IF,
    SOCKADDR_INET, SOCKET_ERROR,
};

/// One active route entry extracted from Windows' forwarding table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteInfo {
    pub prefix: Prefix,
    pub luid: u64,
    pub if_index: u32,
    pub effective_metric: u64,
}

/// One IPv4 non-default route on a non-meshmux interface, scoped to its LUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RemotePermitV4 {
    pub ip: Ipv4Addr,
    pub len: u8,
    pub luid: u64,
}

/// One IPv6 non-default route on a non-meshmux interface, scoped to its LUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RemotePermitV6 {
    pub ip: Ipv6Addr,
    pub len: u8,
    pub luid: u64,
}

/// Non-default remote prefixes on non-meshmux interfaces, permitted through WFP.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemotePermits {
    pub v4: Vec<RemotePermitV4>,
    pub v6: Vec<RemotePermitV6>,
}

/// Windows routes split into normal overlay routes and `/1` internet-capture halves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExpandedRoutes {
    pub specific: Vec<(IpAddr, u8)>,
    pub capture: Vec<(IpAddr, u8)>,
}

impl ExpandedRoutes {
    pub fn has_capture(&self) -> bool {
        !self.capture.is_empty()
    }
}

/// Pure route selector: picks the best interface index to reach `dest`,
/// skipping every route on `skip_luid` (consistent with the WFP anti-loop rule
/// that blocks `meshmux.exe` from sending into its own Wintun adapter).
/// Prefers longest matching prefix, then lowest effective metric.
pub fn select_underlay_index(routes: &[RouteInfo], dest: IpAddr, skip_luid: u64) -> Option<u32> {
    let mut best: Option<&RouteInfo> = None;
    for r in routes {
        if r.luid == skip_luid || r.if_index == 0 || !r.prefix.contains(dest) {
            continue;
        }
        let better = match best {
            None => true,
            Some(cur) => {
                r.prefix.prefix_len() > cur.prefix.prefix_len()
                    || (r.prefix.prefix_len() == cur.prefix.prefix_len() && r.effective_metric < cur.effective_metric)
            }
        };
        if better {
            best = Some(r);
        }
    }
    best.map(|r| r.if_index)
}

/// Collects specific remote prefixes (`prefix_len > 1`) on interfaces other
/// than `skip_luid`, scoped to each route's originating LUID.
/// Skipping `/0` and `/1` ensures competing split-default VPN routes cannot
/// turn into blanket internet permits through WFP.
pub fn collect_remote_permits(routes: &[RouteInfo], skip_luid: u64) -> RemotePermits {
    let mut v4 = BTreeSet::new();
    let mut v6 = BTreeSet::new();
    for r in routes {
        if r.luid == skip_luid || r.prefix.prefix_len() <= 1 {
            continue;
        }
        match r.prefix.addr() {
            IpAddr::V4(ip) => {
                v4.insert(RemotePermitV4 { ip, len: r.prefix.prefix_len(), luid: r.luid });
            }
            IpAddr::V6(ip) => {
                v6.insert(RemotePermitV6 { ip, len: r.prefix.prefix_len(), luid: r.luid });
            }
        }
    }
    RemotePermits { v4: v4.into_iter().collect(), v6: v6.into_iter().collect() }
}

/// Translates `cfg.routes` into Windows routes: each `/0` is split into two `/1`
/// halves (returned in `capture`) so the physical interface's `/0` stays
/// untouched for underlay binding and more-specific LAN/overlay routes win
/// automatically. Captures both address families whenever any default route is
/// present (if IPv6 is available on the adapter), matching Linux.
pub fn expand_routes(routes: &[Prefix], has_v6: bool) -> ExpandedRoutes {
    let mut specific = Vec::new();
    let mut has_default = false;
    for r in routes {
        if r.prefix_len() == 0 {
            has_default = true;
            continue;
        }
        if has_v6 || r.addr().is_ipv4() {
            specific.push((r.addr(), r.prefix_len()));
        }
    }
    let mut capture = Vec::new();
    if has_default {
        capture.push((IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)), 1));
        capture.push((IpAddr::V4(Ipv4Addr::new(128, 0, 0, 0)), 1));
        if has_v6 {
            capture.push((IpAddr::V6(Ipv6Addr::UNSPECIFIED), 1));
            capture.push((IpAddr::V6(Ipv6Addr::new(0x8000, 0, 0, 0, 0, 0, 0, 0)), 1));
        }
    }
    ExpandedRoutes { specific, capture }
}

/// Reads active, non-loopback routes from Windows for `family` (`AF_INET` or `AF_INET6`).
pub fn active_routes(family: ADDRESS_FAMILY) -> Vec<RouteInfo> {
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    // SAFETY: Windows allocates `table` and we free it with `FreeMibTable`.
    let status = unsafe { GetIpForwardTable2(family, &mut table) };
    if status != NO_ERROR || table.is_null() {
        return Vec::new();
    }

    let mut iface_cache: HashMap<u64, Option<(u32, u32)>> = HashMap::new();
    let mut out = Vec::new();
    // SAFETY: `table` points to a valid `MIB_IPFORWARD_TABLE2` with `NumEntries` rows.
    unsafe {
        let count = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
        for row in rows {
            if row.Loopback {
                continue;
            }
            let Some(addr) = prefix_addr(&row.DestinationPrefix.Prefix) else { continue };
            let Some(prefix) = Prefix::new(addr, row.DestinationPrefix.PrefixLength) else { continue };
            let luid = row.InterfaceLuid.Value;
            let meta = *iface_cache.entry(luid).or_insert_with(|| lookup_interface(row.InterfaceLuid, family));
            let Some((if_index, if_metric)) = meta else { continue };
            out.push(RouteInfo { prefix, luid, if_index, effective_metric: u64::from(if_metric) + u64::from(row.Metric) });
        }
        FreeMibTable(table.cast());
    }
    out
}

/// Returns `(InterfaceIndex, IpInterfaceMetric)` if the interface is up and not loopback.
fn lookup_interface(luid: NET_LUID_LH, family: ADDRESS_FAMILY) -> Option<(u32, u32)> {
    let mut if_row = MIB_IF_ROW2 { InterfaceLuid: luid, ..Default::default() };
    // SAFETY: valid initialized row.
    if unsafe { GetIfEntry2(&mut if_row) } != NO_ERROR {
        return None;
    }
    if if_row.OperStatus != IfOperStatusUp || if_row.Type == IF_TYPE_SOFTWARE_LOOPBACK {
        return None;
    }
    let mut ip_row = MIB_IPINTERFACE_ROW::default();
    // SAFETY: initialized before querying.
    unsafe {
        InitializeIpInterfaceEntry(&mut ip_row);
        ip_row.InterfaceLuid = luid;
        ip_row.Family = family;
        if GetIpInterfaceEntry(&mut ip_row) != NO_ERROR {
            return None;
        }
    }
    Some((if_row.InterfaceIndex, ip_row.Metric))
}

fn prefix_addr(sa: &SOCKADDR_INET) -> Option<IpAddr> {
    // SAFETY: inspecting the discriminant `si_family` before reading the matching variant.
    unsafe {
        match sa.si_family {
            AF_INET => Some(IpAddr::V4(Ipv4Addr::from(sa.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes()))),
            AF_INET6 => Some(IpAddr::V6(Ipv6Addr::from(sa.Ipv6.sin6_addr.u.Byte))),
            _ => None,
        }
    }
}

/// Returns all specific remote permits on non-meshmux interfaces for both families.
pub fn non_default_remote_prefixes(skip_luid: u64) -> RemotePermits {
    let mut routes = active_routes(AF_INET);
    routes.extend(active_routes(AF_INET6));
    collect_remote_permits(&routes, skip_luid)
}

/// Binds an outbound UDP socket to the best physical interface for `dst`,
/// excluding `skip_luid` (our Wintun adapter). Preserves IPv6 `scope_id`.
pub fn bind_udp_to_underlay(sock: &UdpSocket, dst: SocketAddr, skip_luid: u64) -> io::Result<()> {
    if dst.ip().is_loopback() {
        return Ok(());
    }
    let if_index = match dst {
        SocketAddr::V6(v6) if v6.scope_id() != 0 => v6.scope_id(),
        _ => {
            let family = if dst.is_ipv4() { AF_INET } else { AF_INET6 };
            let routes = active_routes(family);
            select_underlay_index(&routes, dst.ip(), skip_luid)
                .ok_or_else(|| io::Error::other("no physical underlay interface for upstream DNS"))?
        }
    };
    let raw = sock.as_raw_socket() as usize;
    // IP_UNICAST_IF takes the interface index in network (big-endian) byte order;
    // IPV6_UNICAST_IF takes it in host byte order.
    let (level, opt, val) = match dst {
        SocketAddr::V4(_) => (IPPROTO_IP, IP_UNICAST_IF, if_index.to_be()),
        SocketAddr::V6(_) => (IPPROTO_IPV6, IPV6_UNICAST_IF, if_index),
    };
    let bytes = val.to_ne_bytes();
    // SAFETY: valid socket handle and 4-byte DWORD option value.
    let rc = unsafe { setsockopt(raw, level, opt, bytes.as_ptr(), bytes.len() as i32) };
    if rc == SOCKET_ERROR {
        // SAFETY: immediate error query after SOCKET_ERROR.
        return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(prefix: &str, luid: u64, if_index: u32, effective_metric: u64) -> RouteInfo {
        RouteInfo { prefix: prefix.parse().unwrap(), luid, if_index, effective_metric }
    }

    #[test]
    fn underlay_skips_meshmux_and_prefers_longest_prefix_then_metric() {
        let wintun = 99;
        let routes = vec![
            route("0.0.0.0/1", wintun, 10, 5),
            route("128.0.0.0/1", wintun, 10, 5),
            route("100.64.0.0/10", wintun, 10, 5),
            route("0.0.0.0/0", 1, 2, 35),
            route("0.0.0.0/0", 2, 3, 20),
            route("192.168.1.0/24", 1, 2, 35),
        ];
        assert_eq!(select_underlay_index(&routes, "1.1.1.1".parse().unwrap(), wintun), Some(3));
        assert_eq!(select_underlay_index(&routes, "192.168.1.53".parse().unwrap(), wintun), Some(2));
        assert_eq!(select_underlay_index(&routes, "100.64.0.5".parse().unwrap(), wintun), Some(3));
        assert_eq!(select_underlay_index(&routes[..3], "1.1.1.1".parse().unwrap(), wintun), None);
    }

    #[test]
    fn remote_permits_skip_wintun_defaults_and_competing_split_defaults() {
        let wintun = 99;
        let other_vpn = 77;
        let routes = vec![
            route("0.0.0.0/0", 1, 2, 20),
            route("0.0.0.0/1", wintun, 10, 5),
            route("0.0.0.0/1", other_vpn, 11, 5),
            route("128.0.0.0/1", other_vpn, 11, 5),
            route("100.64.0.0/10", wintun, 10, 5),
            route("192.168.1.0/24", 1, 2, 20),
            route("fe80::/64", 1, 2, 20),
            route("::/0", 1, 2, 20),
            route("::/1", other_vpn, 11, 5),
        ];
        let permits = collect_remote_permits(&routes, wintun);
        assert_eq!(permits.v4, vec![RemotePermitV4 { ip: Ipv4Addr::new(192, 168, 1, 0), len: 24, luid: 1 }]);
        assert_eq!(permits.v6, vec![RemotePermitV6 { ip: "fe80::".parse::<Ipv6Addr>().unwrap(), len: 64, luid: 1 }]);
    }

    #[test]
    fn default_routes_expand_into_separate_capture_halves() {
        let cfg: Vec<Prefix> = ["100.64.0.0/10", "0.0.0.0/0"].into_iter().map(|s| s.parse().unwrap()).collect();
        let expanded = expand_routes(&cfg, true);
        assert!(expanded.has_capture());
        assert_eq!(expanded.specific, vec![(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 0)), 10)]);
        assert_eq!(
            expanded.capture,
            vec![
                (IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)), 1),
                (IpAddr::V4(Ipv4Addr::new(128, 0, 0, 0)), 1),
                (IpAddr::V6(Ipv6Addr::UNSPECIFIED), 1),
                (IpAddr::V6(Ipv6Addr::new(0x8000, 0, 0, 0, 0, 0, 0, 0)), 1),
            ]
        );

        let v4_only = expand_routes(&cfg, false);
        assert!(v4_only.has_capture());
        assert!(!v4_only.capture.iter().any(|(ip, _)| ip.is_ipv6()));
    }
}
