//! The Windows side of the tunnel: a Wintun interface, its addresses and
//! routes, and which names are looked up through it.

mod dns;
mod wintun;

use std::collections::HashSet;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use meshmux::runtime::TunDevice;
use meshmux::{InterfaceAddress, Prefix, VpnConfig};
use meshmux_daemon::{sync, System};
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

pub struct Interface {
    name: String,
    luid: NET_LUID_LH,
    addresses: HashSet<(IpAddr, u8)>,
    routes: HashSet<(IpAddr, u8)>,
}

/// Creates the interface `name`.
pub fn open(name: &str) -> Result<(Interface, Arc<dyn TunDevice>), String> {
    // Rules a crash left behind send our names to a server that isn't there.
    dns::clear();
    let adapter = Adapter::create(name).map_err(|e| format!("creating the network interface: {e}"))?;
    let interface = Interface { name: name.to_owned(), luid: adapter.luid(), addresses: HashSet::new(), routes: HashSet::new() };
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
        self.addresses.clear();
        self.routes.clear();
        Ok(Some(Arc::new(adapter)))
    }

    fn apply(&mut self, cfg: &VpnConfig) -> Vec<String> {
        let mut errors = Vec::new();
        let luid = self.luid;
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

        // No default routes: see `can_use_exit_node`.
        let route = |r: &Prefix| (r.addr(), r.prefix_len());
        let routes = cfg.routes.iter().map(route).filter(|(ip, len)| *len > 0 && usable(ip)).collect();
        sync(&mut self.routes, &routes, &mut errors, |(ip, len), add| {
            set_route(luid, *ip, *len, add).map_err(|e| format!("route {ip}/{len}: {e}"))
        });
        errors
    }

    fn split_dns(&mut self, servers: &[IpAddr], domains: &[String]) -> Option<Result<(), String>> {
        Some(dns::set(servers, domains))
    }

    fn resolvers(&self, exclude: &[IpAddr]) -> Vec<SocketAddr> {
        dns::system_resolvers(self.luid, exclude)
    }

    /// Windows can't route by program or user, so the clients' own traffic
    /// would follow a default route back into the tunnel.
    fn can_use_exit_node(&self) -> bool {
        false
    }
}

impl Drop for Interface {
    fn drop(&mut self) {
        dns::clear();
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
