//! The Linux side of the tunnel: create a TUN device and keep its addresses,
//! routes and DNS in line with the core's [`VpnConfig`]. Needs
//! CAP_NET_ADMIN (root, or root inside a user+network namespace).

use std::collections::HashSet;
use std::ffi::CString;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::os::fd::RawFd;
use std::process::Command;

use meshmux::VpnConfig;

const TUNSETIFF: libc::c_ulong = 0x4004_54ca;
const IFF_TUN: libc::c_short = 0x0001;
const IFF_NO_PI: libc::c_short = 0x1000;

#[repr(C)]
struct IfReq {
    name: [u8; libc::IFNAMSIZ],
    flags: libc::c_short,
    _pad: [u8; 22],
}

/// Opens (creating if needed) the TUN interface `name`.
pub fn open_tun(name: &str) -> io::Result<RawFd> {
    if name.len() >= libc::IFNAMSIZ {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "interface name too long"));
    }
    let path = CString::new("/dev/net/tun").unwrap();
    // SAFETY: valid C string; the descriptor is checked below.
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut req = IfReq { name: [0; libc::IFNAMSIZ], flags: IFF_TUN | IFF_NO_PI, _pad: [0; 22] };
    req.name[..name.len()].copy_from_slice(name.as_bytes());
    // SAFETY: req is a properly laid out struct ifreq for TUNSETIFF.
    if unsafe { libc::ioctl(fd, TUNSETIFF as _, &mut req) } < 0 {
        let err = io::Error::last_os_error();
        // SAFETY: fd is ours.
        unsafe { libc::close(fd) };
        return Err(err);
    }
    Ok(fd)
}

fn ip(args: &[&str]) -> Result<(), String> {
    let out = Command::new("ip").args(args).output().map_err(|e| format!("running ip: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("ip {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Brings the interface in line with `cfg`, changing only what differs from
/// `prev`. Returns the problems it hit (it keeps going after one).
pub fn apply(ifname: &str, cfg: &VpnConfig, prev: Option<&VpnConfig>) -> Vec<String> {
    let mut errors = Vec::new();
    let mut check = |r: Result<(), String>| {
        if let Err(e) = r {
            errors.push(e);
        }
    };
    check(ip(&["link", "set", "dev", ifname, "mtu", &cfg.mtu.to_string(), "up"]));

    let fmt_addr = |a: &meshmux::InterfaceAddress| format!("{}/{}", a.addr, a.prefix_len);
    let old_addrs: HashSet<String> = prev.map(|p| p.addresses.iter().map(fmt_addr).collect()).unwrap_or_default();
    let new_addrs: HashSet<String> = cfg.addresses.iter().map(fmt_addr).collect();
    for a in old_addrs.difference(&new_addrs) {
        check(ip(&["addr", "del", a, "dev", ifname]));
    }
    for a in cfg.addresses.iter().filter(|a| !old_addrs.contains(&fmt_addr(a))) {
        let s = fmt_addr(a);
        let mut args = vec!["addr", "add", s.as_str(), "dev", ifname];
        if a.addr.is_ipv6() {
            args.push("nodad"); // otherwise the address is unusable for a second or two
        }
        check(ip(&args));
    }

    // Default routes (an exit node) go in their own table, see below.
    let specific = |c: &VpnConfig| c.routes.iter().filter(|r| r.prefix_len() > 0).map(|r| r.to_string()).collect::<HashSet<_>>();
    let old_routes = prev.map(specific).unwrap_or_default();
    let new_routes = specific(cfg);
    for r in old_routes.difference(&new_routes) {
        check(ip(&["route", "del", r, "dev", ifname]));
    }
    for r in &new_routes {
        check(ip(&["route", "replace", r, "dev", ifname]));
    }

    let exit = |c: &VpnConfig| c.routes.iter().any(|r| r.prefix_len() == 0);
    match (prev.is_some_and(exit), exit(cfg)) {
        (false, true) => exit_on(ifname).into_iter().for_each(|e| check(Err(e))),
        (true, false) => exit_off(),
        _ => {}
    }
    errors
}

/// Routing table and rule priorities for the exit node. The priorities come
/// before the main table's (32766).
const EXIT_TABLE: &str = "5252";
const PREF_OWN: &str = "5250";
const PREF_SPECIFIC: &str = "5251";
const PREF_EXIT: &str = "5252";

/// Sends everything without a more specific route into the tunnel, except
/// this process's own traffic: that is what carries the tunnel. The clients
/// open sockets in many places (including Go's DNS resolver), so they are
/// recognised by user id rather than by marking each socket. Run meshmux as
/// its own user to exempt nothing else.
fn exit_on(ifname: &str) -> Vec<String> {
    exit_off(); // rules left over from a crash
    // SAFETY: always succeeds.
    let uid = unsafe { libc::getuid() };
    let own = format!("{uid}-{uid}");
    let mut errors = Vec::new();
    for family in ["-4", "-6"] {
        // The catch-all rule is last, so a failure before it changes nothing.
        let steps = [
            vec![family, "route", "replace", "default", "dev", ifname, "table", EXIT_TABLE],
            vec![family, "rule", "add", "pref", PREF_OWN, "uidrange", &own, "lookup", "main"],
            // The LAN and the overlays keep their routes; only "default" is skipped.
            vec![family, "rule", "add", "pref", PREF_SPECIFIC, "lookup", "main", "suppress_prefixlength", "0"],
            vec![family, "rule", "add", "pref", PREF_EXIT, "lookup", EXIT_TABLE],
        ];
        if let Err(e) = steps.iter().try_for_each(|args| ip(args)) {
            errors.push(format!("exit node: {e}"));
        }
    }
    errors
}

/// Undoes [`exit_on`]. Harmless if nothing is set up.
pub fn exit_off() {
    for family in ["-4", "-6"] {
        for pref in [PREF_EXIT, PREF_SPECIFIC, PREF_OWN] {
            while ip(&[family, "rule", "del", "pref", pref]).is_ok() {}
        }
        let _ = ip(&[family, "route", "flush", "table", EXIT_TABLE]);
    }
}

/// Points systemd-resolved at the core for our domains only (split DNS).
/// Returns `None` when resolvectl isn't available.
pub fn configure_resolved(ifname: &str, dns: &[IpAddr], domains: &[String]) -> Option<Result<(), String>> {
    if Command::new("resolvectl").arg("--version").output().is_err() {
        return None;
    }
    let run = |args: Vec<String>| -> Result<(), String> {
        let out = Command::new("resolvectl").args(&args).output().map_err(|e| e.to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("resolvectl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
        }
    };
    let mut dns_args = vec!["dns".to_string(), ifname.to_string()];
    dns_args.extend(dns.iter().map(|d| d.to_string()));
    let mut domain_args = vec!["domain".to_string(), ifname.to_string()];
    domain_args.extend(domains.iter().map(|d| format!("~{d}")));
    Some(run(dns_args).and_then(|_| run(domain_args)))
}

/// Nameservers from /etc/resolv.conf, for names the core forwards.
pub fn system_resolvers(exclude: &[IpAddr]) -> Vec<SocketAddr> {
    std::fs::read_to_string("/etc/resolv.conf")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().strip_prefix("nameserver"))
        .filter_map(|s| s.trim().split('%').next()?.parse::<IpAddr>().ok())
        .filter(|ip| !exclude.contains(ip))
        .map(|ip| SocketAddr::new(ip, 53))
        .collect()
}
