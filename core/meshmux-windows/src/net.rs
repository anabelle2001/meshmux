//! The Windows side of the tunnel: a Wintun interface, its addresses and
//! routes, fail-closed WFP exit-node blocking, and split DNS.

mod dns;
mod underlay;
mod wfp;
mod wintun;

use std::collections::HashSet;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use meshmux::runtime::{DnsSocketBinder, TunDevice};
use meshmux::{InterfaceAddress, VpnConfig};
use meshmux_daemon::{sync, System, INTERNET_PROBLEM};
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, ERROR_OBJECT_ALREADY_EXISTS, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CreateIpForwardEntry2, CreateUnicastIpAddressEntry, DeleteIpForwardEntry2, DeleteUnicastIpAddressEntry, GetIpInterfaceEntry,
    InitializeIpForwardEntry, InitializeIpInterfaceEntry, InitializeUnicastIpAddressEntry, SetIpInterfaceEntry, MIB_IPFORWARD_ROW2,
    MIB_IPINTERFACE_ROW, MIB_UNICASTIPADDRESS_ROW,
};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::{
    IpDadStatePreferred, RouterDiscoveryDisabled, ADDRESS_FAMILY, AF_INET, AF_INET6, SOCKADDR_INET,
};

use wintun::Adapter;

pub use wfp::release_internet;

/// Snapshot of the WFP state last committed, so we only rewrite filters when
/// the adapter LUID or non-default LAN/route permits change (or if BFE drops them).
#[derive(PartialEq, Eq)]
struct WfpSnapshot {
    luid: u64,
    permits: underlay::RemotePermits,
}

pub struct Interface {
    name: String,
    luid: NET_LUID_LH,
    /// Shared with the upstream DNS socket binder so `reopen()` updates it.
    shared_luid: Arc<AtomicU64>,
    addresses: HashSet<(IpAddr, u8)>,
    routes: HashSet<(IpAddr, u8)>,
    /// Held while our WFP fail-closed rules for internet traffic are active.
    capture: Option<wfp::CaptureLock>,
    /// True if startup cleanup of crash-leftover WFP rules failed and needs retry.
    stale_wfp: bool,
    wfp_state: Option<WfpSnapshot>,
}

/// Creates the interface `name`.
///
/// `keep_captured`: after a crash, WFP rules holding internet traffic back may
/// still be in place. Leave them when an exit node is configured so nothing
/// leaks during startup; otherwise clear them (retrying on `apply()` if BFE
/// isn't ready yet).
pub fn open(name: &str, keep_captured: bool) -> Result<(Interface, Arc<dyn TunDevice>), String> {
    // Rules a crash left behind send our names to a server that isn't there.
    dns::clear();
    let stale_wfp = keep_captured || wfp::release_internet().is_err();
    let adapter = Adapter::create(name).map_err(|e| format!("creating the network interface: {e}"))?;
    let luid = adapter.luid();
    // SAFETY: reading the `Value` field of `NET_LUID_LH`.
    let shared_luid = Arc::new(AtomicU64::new(unsafe { luid.Value }));
    let interface = Interface {
        name: name.to_owned(),
        luid,
        shared_luid,
        addresses: HashSet::new(),
        routes: HashSet::new(),
        capture: None,
        stale_wfp,
        wfp_state: None,
    };
    Ok((interface, Arc::new(adapter)))
}

impl System for Interface {
    fn name(&self) -> &str {
        &self.name
    }

    fn reopen(&mut self) -> io::Result<Option<Arc<dyn TunDevice>>> {
        if wintun::exists(self.luid) {
            return Ok(None);
        }
        let adapter = Adapter::create(&self.name)?;
        self.luid = adapter.luid();
        // SAFETY: reading the `Value` field of the `NET_LUID_LH` union.
        self.shared_luid.store(unsafe { self.luid.Value }, Ordering::Relaxed);
        self.addresses.clear();
        self.routes.clear();
        self.wfp_state = None; // LUID changed; rewrite WFP permits on next apply()
        Ok(Some(Arc::new(adapter)))
    }

    fn apply(&mut self, cfg: &VpnConfig) -> Vec<String> {
        let mut errors = Vec::new();
        let luid = self.luid;
        // SAFETY: reading the `Value` field of `NET_LUID_LH`.
        let luid_val = unsafe { luid.Value };
        let has_v6 = match configure(luid, AF_INET6, cfg.mtu) {
            Err(e) if e.raw_os_error() == Some(ERROR_NOT_FOUND as i32) => {
                errors.push("IPv6 is turned off in Windows, so Qualified names and meshmux's name lookups don't work".into());
                false
            }
            result => {
                errors.extend(result.err().map(|e| format!("setting up IPv6: {e}")));
                true
            }
        };
        errors.extend(configure(luid, AF_INET, cfg.mtu).err().map(|e| format!("setting up IPv4: {e}")));
        let usable = |ip: &IpAddr| has_v6 || ip.is_ipv4();

        let address = |a: &InterfaceAddress| (a.addr, a.prefix_len);
        let addresses = cfg.addresses.iter().map(address).filter(|(ip, _)| usable(ip)).collect();
        sync(&mut self.addresses, &addresses, &mut errors, |(ip, len), add| {
            set_address(luid, *ip, *len, add).map_err(|e| format!("address {ip}: {e}"))
        });

        let expanded = underlay::expand_routes(&cfg.routes, has_v6);
        let has_default = expanded.has_capture();
        if has_default {
            self.arm_capture(luid_val, &mut errors);
        }

        // Install /1 capture halves whenever we own the capture lock.
        let capture_set: HashSet<(IpAddr, u8)> = expanded.capture.iter().copied().collect();
        let mut routes: HashSet<(IpAddr, u8)> = expanded.specific.into_iter().collect();
        if has_default && self.capture.is_some() {
            routes.extend(expanded.capture);
        }
        sync(&mut self.routes, &routes, &mut errors, |(ip, len), add| {
            let label = if capture_set.contains(&(*ip, *len)) {
                format!("{INTERNET_PROBLEM}: route {ip}/{len}")
            } else {
                format!("route {ip}/{len}")
            };
            set_route(luid, *ip, *len, add).map_err(|e| format!("{label}: {e}"))
        });

        // Release WFP only AFTER the /1 capture routes have been removed.
        if !has_default {
            self.disarm_capture(&mut errors);
        }
        errors
    }

    fn split_dns(&mut self, servers: &[IpAddr], domains: &[String]) -> Option<Result<(), String>> {
        Some(dns::set(servers, domains))
    }

    fn resolvers(&self, exclude: &[IpAddr]) -> Vec<SocketAddr> {
        dns::system_resolvers(self.luid, exclude)
    }

    fn can_use_exit_node(&self) -> bool {
        true
    }

    fn dns_socket_binder(&self) -> Option<Arc<DnsSocketBinder>> {
        let luid = self.shared_luid.clone();
        Some(Arc::new(move |sock, dst| underlay::bind_udp_to_underlay(sock, dst, luid.load(Ordering::Relaxed))))
    }
}

impl Interface {
    /// Installs or refreshes fail-closed WFP filters while holding `CaptureLock`.
    /// If we own the lock but WFP transiently fails (e.g. during a BFE restart),
    /// the caller keeps the `/1` tunnel routes in place while reporting degraded
    /// crash protection via `INTERNET_PROBLEM`.
    fn arm_capture(&mut self, luid_val: u64, errors: &mut Vec<String>) {
        let acquired = match self.capture.take() {
            Some(lock) => Ok(Some(lock)),
            None => wfp::CaptureLock::acquire(),
        };
        match acquired {
            Ok(Some(lock)) => {
                self.capture = Some(lock);
                self.stale_wfp = false;
                let permits = underlay::non_default_remote_prefixes(luid_val);
                let desired = WfpSnapshot { luid: luid_val, permits };
                // Also self-heal if BFE restarted or something removed our sublayer.
                if self.wfp_state.as_ref() != Some(&desired) || !wfp::is_sublayer_present() {
                    match wfp::apply_block(desired.luid, &desired.permits.v4, &desired.permits.v6) {
                        Ok(()) => self.wfp_state = Some(desired),
                        Err(e) => {
                            self.wfp_state = None;
                            errors.push(format!("{INTERNET_PROBLEM}: {e}"));
                        }
                    }
                }
            }
            Ok(None) => errors.push(format!("{INTERNET_PROBLEM}: another meshmux on this machine handles internet traffic")),
            Err(e) => errors.push(format!("{INTERNET_PROBLEM}: {e}")),
        }
    }

    /// Clears WFP filters and releases `CaptureLock`, retaining the lock/flag to
    /// retry on the next `apply()` if clearing fails.
    fn disarm_capture(&mut self, errors: &mut Vec<String>) {
        if let Some(lock) = self.capture.take() {
            match wfp::clear_block() {
                Ok(()) => {
                    drop(lock);
                    self.wfp_state = None;
                }
                Err(e) => {
                    self.capture = Some(lock);
                    errors.push(format!("{INTERNET_PROBLEM}: clearing firewall rules: {e}"));
                }
            }
        } else if self.stale_wfp {
            match wfp::release_internet() {
                Ok(()) => self.stale_wfp = false,
                Err(e) => errors.push(format!("{INTERNET_PROBLEM}: clearing stale firewall rules: {e}")),
            }
        }
    }
}

impl Drop for Interface {
    fn drop(&mut self) {
        dns::clear();
        for &(ip, len) in &self.routes {
            let _ = set_route(self.luid, ip, len, false);
        }
        if let Some(lock) = self.capture.take() {
            let _ = lock.release_internet();
        }
    }
}

fn check(code: u32) -> io::Result<()> {
    if code == NO_ERROR {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// Success if there was nothing to do.
fn unless(result: io::Result<()>, code: u32) -> io::Result<()> {
    result.or_else(|e| if e.raw_os_error() == Some(code as i32) { Ok(()) } else { Err(e) })
}

fn configure(luid: NET_LUID_LH, family: ADDRESS_FAMILY, mtu: u16) -> io::Result<()> {
    let mut row = MIB_IPINTERFACE_ROW::default();
    // SAFETY: an initialized row, filled in by Windows before it is changed.
    unsafe {
        InitializeIpInterfaceEntry(&mut row);
        row.InterfaceLuid = luid;
        row.Family = family;
        check(GetIpInterfaceEntry(&mut row))?;
        row.SitePrefixLength = 0; // refused otherwise for IPv4
        row.NlMtu = mtu.into();
        row.UseAutomaticMetric = false;
        row.Metric = 5; // our routes win from equally specific ones
        row.DadTransmits = 0; // nobody else is on this link
        row.RouterDiscoveryBehavior = RouterDiscoveryDisabled;
        check(SetIpInterfaceEntry(&mut row))
    }
}

fn socket_address(ip: IpAddr) -> SOCKADDR_INET {
    let mut addr = SOCKADDR_INET::default();
    match ip {
        IpAddr::V4(ip) => {
            addr.Ipv4.sin_family = AF_INET;
            addr.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip.octets());
        }
        IpAddr::V6(ip) => {
            addr.Ipv6.sin6_family = AF_INET6;
            addr.Ipv6.sin6_addr.u.Byte = ip.octets();
        }
    }
    addr
}

fn set_address(luid: NET_LUID_LH, ip: IpAddr, len: u8, add: bool) -> io::Result<()> {
    let mut row = MIB_UNICASTIPADDRESS_ROW::default();
    // SAFETY: an initialized row.
    unsafe {
        InitializeUnicastIpAddressEntry(&mut row);
        row.InterfaceLuid = luid;
        row.Address = socket_address(ip);
        row.OnLinkPrefixLength = len;
        row.DadState = IpDadStatePreferred;
        if add {
            unless(check(CreateUnicastIpAddressEntry(&row)), ERROR_OBJECT_ALREADY_EXISTS)
        } else {
            unless(check(DeleteUnicastIpAddressEntry(&row)), ERROR_NOT_FOUND)
        }
    }
}

fn set_route(luid: NET_LUID_LH, ip: IpAddr, len: u8, add: bool) -> io::Result<()> {
    let any = if ip.is_ipv4() { IpAddr::from([0u8; 4]) } else { IpAddr::from([0u8; 16]) };
    let mut row = MIB_IPFORWARD_ROW2::default();
    // SAFETY: an initialized row.
    unsafe {
        InitializeIpForwardEntry(&mut row);
        row.InterfaceLuid = luid;
        row.DestinationPrefix.Prefix = socket_address(ip);
        row.DestinationPrefix.PrefixLength = len;
        row.NextHop = socket_address(any);
        row.Metric = 0;
        if add {
            unless(check(CreateIpForwardEntry2(&row)), ERROR_OBJECT_ALREADY_EXISTS)
        } else {
            unless(check(DeleteIpForwardEntry2(&row)), ERROR_NOT_FOUND)
        }
    }
}
