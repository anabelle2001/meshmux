//! Which names go to the core (split DNS), and where the core sends the rest.
//!
//! Windows has a table of rules for that, the Name Resolution Policy Table.

use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};

use windows_registry::LOCAL_MACHINE;
use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_FRIENDLY_NAME, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::NetworkManagement::Ndis::{IfOperStatusUp, NET_LUID_LH};
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6};

/// The table, and the one from group policy, which replaces it if it exists.
const LOCAL: &str = r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig";
const POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient\DnsPolicyConfig";
/// Our rule.
const RULE: &str = "meshmux";
/// `ConfigOptions`: ask the servers in `GenericDNSServers`.
const USE_SERVERS: u32 = 8;

#[link(name = "dnsapi", kind = "raw-dylib")]
extern "system" {
    fn DnsFlushResolverCache() -> i32;
}
#[link(name = "userenv", kind = "raw-dylib")]
extern "system" {
    fn RefreshPolicyEx(machine: i32, options: u32) -> i32;
}
const RP_FORCE: u32 = 1;

/// Sends names in `domains` to `servers`.
pub fn set(servers: &[IpAddr], domains: &[String]) -> Result<(), String> {
    let servers: Vec<String> = servers.iter().map(|s| s.to_string()).collect();
    let names: Vec<String> = domains.iter().map(|d| format!(".{d}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let write = |table: &str| -> windows_registry::Result<()> {
        let rule = LOCAL_MACHINE.create(format!("{table}\\{RULE}"))?;
        rule.set_u32("Version", 2)?;
        rule.set_multi_string("Name", &names)?;
        rule.set_string("GenericDNSServers", servers.join(";"))?;
        rule.set_u32("ConfigOptions", USE_SERVERS)
    };
    write(LOCAL).map_err(|e| e.to_string())?;
    if has_policy() {
        write(POLICY).map_err(|e| e.to_string())?;
    }
    refresh();
    Ok(())
}

/// Removes our rule.
pub fn clear() {
    let mut removed = false;
    for table in [LOCAL, POLICY] {
        // Only if there is one: opening a table to write could create it, and an
        // empty group policy table still replaces the local one.
        if LOCAL_MACHINE.open(format!("{table}\\{RULE}")).is_ok() {
            removed |= LOCAL_MACHINE.remove_tree(format!("{table}\\{RULE}")).is_ok();
        }
    }
    if removed {
        refresh();
    }
}

/// Whether group policy has rules, not counting ours.
fn has_policy() -> bool {
    let Ok(table) = LOCAL_MACHINE.open(POLICY) else { return false };
    let result = table.keys().is_ok_and(|mut rules| rules.any(|r| r != RULE));
    result
}

fn refresh() {
    // SAFETY: no pointers involved.
    unsafe {
        RefreshPolicyEx(1, RP_FORCE);
        DnsFlushResolverCache();
    }
}

/// The nameservers of the machine's other interfaces, preferred interface
/// first.
pub fn system_resolvers(ours: NET_LUID_LH, exclude: &[IpAddr]) -> Vec<SocketAddr> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_FRIENDLY_NAME;
    let mut buf: Vec<u64> = vec![0; 4096]; // aligned for the structures in it
    let mut found = Vec::new();
    // SAFETY: Windows fills the buffer with a linked list that points into it.
    unsafe {
        for _ in 0..4 {
            let mut size = (buf.len() * 8) as u32;
            let first = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            match GetAdaptersAddresses(AF_UNSPEC.into(), flags, std::ptr::null(), first, &mut size) {
                ERROR_SUCCESS => {
                    let mut next: *const IP_ADAPTER_ADDRESSES_LH = first;
                    while let Some(a) = next.as_ref() {
                        next = a.Next;
                        if a.OperStatus != IfOperStatusUp || a.Luid.Value == ours.Value {
                            continue;
                        }
                        let mut server = a.FirstDnsServerAddress;
                        while let Some(s) = server.as_ref() {
                            server = s.Next;
                            if let Some(addr) = resolver(s.Address.lpSockaddr) {
                                let metric = if addr.is_ipv4() { a.Ipv4Metric } else { a.Ipv6Metric };
                                found.push((metric, addr));
                            }
                        }
                    }
                    break;
                }
                ERROR_BUFFER_OVERFLOW => buf.resize(size as usize / 8 + 512, 0),
                _ => break,
            }
        }
    }
    found.retain(|(_, s)| !exclude.contains(&s.ip()));
    found.sort_by_key(|(metric, _)| *metric);
    let mut servers: Vec<SocketAddr> = Vec::new();
    for (_, s) in found {
        if !servers.contains(&s) {
            servers.push(s);
        }
    }
    servers
}

/// # Safety
/// `addr` must point to a socket address of the family it says.
unsafe fn resolver(addr: *const SOCKADDR) -> Option<SocketAddr> {
    // SAFETY: promised by the caller.
    unsafe {
        match addr.as_ref()?.sa_family {
            AF_INET => {
                let a = &*addr.cast::<SOCKADDR_IN>();
                Some((IpAddr::from(a.sin_addr.S_un.S_addr.to_ne_bytes()), 53).into())
            }
            AF_INET6 => {
                let a = &*addr.cast::<SOCKADDR_IN6>();
                let ip = Ipv6Addr::from(a.sin6_addr.u.Byte);
                // What Windows fills in when an interface has no nameservers.
                let placeholder = ip.segments()[..7] == [0xfec0, 0, 0, 0xffff, 0, 0, 0];
                (!placeholder).then(|| SocketAddrV6::new(ip, 53, 0, a.Anonymous.sin6_scope_id).into())
            }
            _ => None,
        }
    }
}
