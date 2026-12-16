//! The Linux side of the tunnel: create a TUN device and keep its addresses,
//! routes and DNS in line with the core's [`VpnConfig`]. Needs
//! CAP_NET_ADMIN (root, or root inside a user+network namespace).

use std::collections::HashSet;
use std::ffi::CString;
use std::io;
use std::net::{IpAddr, SocketAddr, SocketAddrV6};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::process::Command;

use meshmux::{Prefix, VpnConfig};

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
pub fn open_tun(name: &str) -> io::Result<OwnedFd> {
    if name.len() >= libc::IFNAMSIZ {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "interface name too long"));
    }
    let path = CString::new("/dev/net/tun").unwrap();
    // SAFETY: valid C string; the descriptor is checked below.
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just opened, and nobody else has it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut req = IfReq { name: [0; libc::IFNAMSIZ], flags: IFF_TUN | IFF_NO_PI, _pad: [0; 22] };
    req.name[..name.len()].copy_from_slice(name.as_bytes());
    // SAFETY: req is a properly laid out struct ifreq for TUNSETIFF.
    if unsafe { libc::ioctl(fd.as_raw_fd(), TUNSETIFF as _, &mut req) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

fn ip(args: &[&str]) -> Result<(), String> {
    ip_output(args).map(drop)
}

fn ip_output(args: &[&str]) -> Result<String, String> {
    let out = Command::new("ip").args(args).output().map_err(|e| format!("running ip: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!("ip {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// The interface as it was last set up, so that only changes are made and
/// what failed is tried again.
pub struct Interface {
    name: String,
    addresses: HashSet<String>,
    routes: HashSet<String>,
    captures_internet: bool,
}

impl Interface {
    /// `keep_captured`: after a crash, the rules that hold internet traffic
    /// back may still be there. Leave them, because it will be captured again.
    pub fn new(name: &str, keep_captured: bool) -> Self {
        if !keep_captured {
            release_internet(Some(name));
        }
        Self { name: name.to_owned(), addresses: HashSet::new(), routes: HashSet::new(), captures_internet: false }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Brings the interface in line with `cfg`. Returns the problems it hit;
    /// it keeps going after one. Everything wanted is set every time, whether
    /// or not it was before: the kernel drops routes when an address goes, and
    /// nearly everything when the interface goes down. Call again to retry.
    pub fn apply(&mut self, cfg: &VpnConfig) -> Vec<String> {
        let mut errors = Vec::new();
        let ifname = self.name.as_str();
        errors.extend(ip(&["link", "set", "dev", ifname, "mtu", &cfg.mtu.to_string(), "up"]).err());

        let addresses: HashSet<String> = cfg.addresses.iter().map(|a| format!("{}/{}", a.addr, a.prefix_len)).collect();
        sync(&mut self.addresses, &addresses, &mut errors, |a, add| {
            if !add {
                return ip(&["addr", "del", a, "dev", ifname]);
            }
            let mut args = vec!["addr", "replace", a, "dev", ifname];
            if a.contains(':') {
                args.push("nodad"); // otherwise the address is unusable for a second or two
            }
            ip(&args)
        });

        // Default routes go in their own table, see below.
        let (default, specific): (Vec<&Prefix>, Vec<&Prefix>) = cfg.routes.iter().partition(|r| r.prefix_len() == 0);
        let routes = specific.into_iter().map(|r| r.to_string()).collect();
        sync(&mut self.routes, &routes, &mut errors, |r, add| ip(&["route", if add { "replace" } else { "del" }, r, "dev", ifname]));

        if !default.is_empty() {
            self.captures_internet = true;
            errors.extend(capture_internet(ifname).into_iter().map(|e| format!("{INTERNET_PROBLEM}: {e}")));
        } else if self.captures_internet {
            release_internet(Some(ifname));
            self.captures_internet = false;
        }
        errors
    }
}

impl Drop for Interface {
    fn drop(&mut self) {
        release_internet(Some(&self.name));
    }
}

/// Makes `have` equal to `want`: one `change` (true: add) for everything in
/// `want`, then one for everything that has to go. First adding, because the
/// kernel removes an interface's routes along with its last address.
fn sync(have: &mut HashSet<String>, want: &HashSet<String>, errors: &mut Vec<String>, change: impl Fn(&str, bool) -> Result<(), String>) {
    let mut changes: Vec<(String, bool)> = want.iter().map(|x| (x.clone(), true)).collect();
    changes.extend(have.difference(want).map(|x| (x.clone(), false)));
    for (item, add) in changes {
        match change(&item, add) {
            Err(e) if add || !is_gone(&e) => errors.push(e),
            _ if add => drop(have.insert(item)),
            _ => drop(have.remove(&item)),
        }
    }
}

/// Whether `ip` failed to delete something because it doesn't exist.
fn is_gone(error: &str) -> bool {
    ["No such process", "Cannot assign requested address", "Address not found"].iter().any(|m| error.contains(m))
}

/// How problems start that let internet traffic take the wrong way.
pub const INTERNET_PROBLEM: &str = "exit node";

/// Our routing table and rule priorities for internet traffic. They come
/// before Tailscale's own (5210 to 5270), in case that runs as well, and
/// before the main table's (32766).
const TABLE: &str = "5252";
/// The route that is used when there is no tunnel.
const BLOCK: [&str; 4] = ["unreachable", "default", "metric", "9999"];
const PREF_OWN: &str = "5180";
const PREF_SPECIFIC: &str = "5181";
const PREF_CAPTURE: &str = "5182";

/// Sends everything without a more specific route into the tunnel, except
/// this process's own traffic: that is what carries the tunnel. The clients
/// open sockets in many places (including Go's DNS resolver), so they are
/// recognised by user id rather than by marking each socket. Run meshmux as
/// its own user to exempt nothing else.
///
/// Only adds what is missing, so it also repairs rules that something else
/// removed (systemd-networkd does, when it restarts).
fn capture_internet(ifname: &str) -> Vec<String> {
    // SAFETY: always succeeds.
    let uid = unsafe { libc::getuid() };
    let own = format!("{uid}-{uid}");
    let mut errors = Vec::new();
    for family in families() {
        // The first one takes over when the other is gone, because the
        // interface is down or we crashed: better no internet than the wrong
        // way out. A clean exit removes both.
        for route in [&BLOCK[..], &["default", "dev", ifname]] {
            errors.extend(ip(&[&[family, "route", "replace"], route, &["table", TABLE]].concat()).err());
        }
        let present = match ip_output(&[family, "rule", "show"]) {
            Ok(rules) => rules,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        for (pref, rule) in rules(&own).iter().filter(|(pref, rule)| !has_rule(&present, pref, rule)) {
            if let Err(e) = ip(&[&[family, "rule", "add", "pref", pref], &rule[..]].concat()) {
                errors.push(e);
                break;
            }
        }
    }
    errors
}

/// Our rules, with their priorities. `own` is the range of user ids to exempt.
fn rules(own: &str) -> [(&'static str, Vec<&str>); 3] {
    [
        (PREF_OWN, vec!["uidrange", own, "lookup", "main"]),
        // The LAN and the overlays keep their routes; only "default" is skipped.
        (PREF_SPECIFIC, vec!["lookup", "main", "suppress_prefixlength", "0"]),
        // Last, so that a failure before it changes nothing.
        (PREF_CAPTURE, vec!["lookup", TABLE]),
    ]
}

/// Whether the output of `ip rule show` has this rule. The priority alone
/// isn't enough: anyone may use it.
fn has_rule(shown: &str, pref: &str, rule: &[&str]) -> bool {
    shown.lines().filter_map(|l| l.split_once(':')).any(|(p, r)| {
        let words: Vec<&str> = r.split_whitespace().collect();
        // `ip` shows some of the arguments in another order, e.g.
        // "from all lookup main suppress_prefixlength 0".
        p == pref && words.starts_with(&["from", "all"]) && words.len() == rule.len() + 2 && rule.iter().all(|w| words.contains(w))
    })
}

/// IPv4, and IPv6 unless it is turned off on this machine. (Then there is
/// nothing to capture, and trying would fail.)
fn families() -> impl Iterator<Item = &'static str> {
    let v6 = std::fs::read_to_string("/proc/net/if_inet6").is_ok_and(|s| !s.trim().is_empty());
    ["-4", "-6"].into_iter().filter(move |f| *f == "-4" || v6)
}

/// Undoes [`capture_internet`]. Harmless if nothing is set up.
pub fn release_internet(ifname: Option<&str>) {
    for family in ["-4", "-6"] {
        let shown = ip_output(&[family, "rule", "show"]).unwrap_or_default();
        // Whoever left them may have run as another user.
        let words: Vec<&str> = shown.split_whitespace().collect();
        let owners = words.windows(2).filter(|w| w[0] == "uidrange").map(|w| w[1]);
        for own in owners.chain(["0-0"]) {
            for (pref, rule) in rules(own).iter().rev().filter(|(pref, rule)| has_rule(&shown, pref, rule)) {
                let _ = ip(&[&[family, "rule", "del", "pref", pref], &rule[..]].concat());
            }
        }
        // Only our own routes, in case somebody else uses the table. The one
        // into the tunnel goes by itself when the device does.
        let _ = ip(&[&[family, "route", "del"], &BLOCK[..], &["table", TABLE]].concat());
        if let Some(ifname) = ifname {
            let _ = ip(&[family, "route", "del", "default", "dev", ifname, "table", TABLE]);
        }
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

/// The machine's own nameservers, for names the core forwards. `exclude` are
/// ours. Not systemd-resolved's stub: it sends names of our networks to us,
/// so one we don't know would go round in circles.
pub fn system_resolvers(exclude: &[IpAddr]) -> Vec<SocketAddr> {
    let read = |path| parse_resolvers(&std::fs::read_to_string(path).unwrap_or_default(), exclude);
    let servers = read("/etc/resolv.conf");
    if servers.iter().any(|s| is_resolved_stub(s.ip())) {
        return read("/run/systemd/resolve/resolv.conf"); // what it uses itself
    }
    servers
}

fn is_resolved_stub(ip: IpAddr) -> bool {
    ip == IpAddr::from([127, 0, 0, 53]) || ip == IpAddr::from([127, 0, 0, 54])
}

fn parse_resolvers(resolv_conf: &str, exclude: &[IpAddr]) -> Vec<SocketAddr> {
    resolv_conf
        .lines()
        .filter_map(|l| l.trim().strip_prefix("nameserver"))
        .filter_map(|s| parse_resolver(s.trim()))
        .filter(|s| !exclude.contains(&s.ip()))
        .collect()
}

/// `fe80::1%eth0` only works with its interface, as a number.
fn parse_resolver(s: &str) -> Option<SocketAddr> {
    let Some((addr, zone)) = s.split_once('%') else { return Some(SocketAddr::new(s.parse().ok()?, 53)) };
    let scope = zone.parse().ok().or_else(|| {
        let name = CString::new(zone).ok()?;
        // SAFETY: a valid C string; 0 means there is no such interface.
        Some(unsafe { libc::if_nametoindex(name.as_ptr()) }).filter(|i| *i != 0)
    })?;
    Some(SocketAddrV6::new(addr.parse().ok()?, 53, 0, scope).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_resolv_conf() {
        let text = "# nameserver 9.9.9.9\nsearch lan\nnameserver 192.168.1.1\nnameserver fd00::53\nnameserver fe80::1%7\nnameserver fe80::1%nope0\n";
        let servers: Vec<String> = parse_resolvers(text, &["fd00::53".parse().unwrap()]).iter().map(|s| s.to_string()).collect();
        assert_eq!(servers, ["192.168.1.1:53", "[fe80::1%7]:53"]);
    }

    #[test]
    fn only_our_own_rules_count() {
        let shown = "0:\tfrom all lookup local\n5180:\tfrom all uidrange 998-998 lookup main\n\
                     5181:\tfrom all lookup main suppress_prefixlength 0\n5182:\tfrom all lookup 99\n32766:\tfrom all lookup main\n";
        let present = |own| rules(own).map(|(pref, rule)| has_rule(shown, pref, &rule));
        assert_eq!(present("998-998"), [true, true, false], "somebody else's rule has the last one's priority");
        assert_eq!(present("0-0"), [false, true, false]);
        assert!(has_rule("5182:\tfrom all lookup 5252\n", PREF_CAPTURE, &["lookup", TABLE]));
        assert!(!has_rule("5182:\tfrom all fwmark 0x1 lookup 5252\n", PREF_CAPTURE, &["lookup", TABLE]));
    }

    #[test]
    fn failed_changes_are_tried_again() {
        let set = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<HashSet<_>>();
        let (mut have, want) = (set(&["old", "keep"]), set(&["keep", "new", "bad"]));
        let mut errors = Vec::new();
        let order = std::cell::RefCell::new(Vec::new());
        sync(&mut have, &want, &mut errors, |x, add| {
            order.borrow_mut().push(add);
            if x == "bad" {
                Err(x.into())
            } else {
                Ok(())
            }
        });
        assert_eq!(order.into_inner(), [true, true, true, false], "adds first, also what is there");
        assert_eq!((&have, &errors[..]), (&set(&["keep", "new"]), &["bad".to_string()][..]));
        sync(&mut have, &want, &mut errors, |_, _| Ok(()));
        assert_eq!(have, want);
        sync(&mut have, &set(&[]), &mut errors, |x, _| match x {
            "keep" => Err("RTNETLINK answers: No such process".into()),
            "new" => Err("Device or resource busy".into()),
            _ => Ok(()),
        });
        assert_eq!(have, set(&["new"]), "what couldn't be removed is still there");
    }

    /// Which interface traffic of an ordinary user takes to `to`, if any.
    fn way_to(to: &str) -> Option<String> {
        let shown = ip_output(&["route", "get", to, "uid", "1000"]).ok()?;
        shown.split_whitespace().skip_while(|w| *w != "dev").nth(1).map(Into::into)
    }

    /// Asks the real kernel. Needs a network namespace of its own:
    /// scripts/check.sh runs it in one.
    #[test]
    #[ignore = "changes the network configuration"]
    fn the_kernel_agrees() {
        const IF: &str = "mmtest0";
        let run = |args: &str| ip(&args.split(' ').collect::<Vec<_>>()).unwrap();
        assert!(!ip_output(&["link"]).unwrap().contains("state UP"), "run this in a namespace of its own");
        for args in
            ["link add lan0 type dummy", "addr add 192.168.1.2/24 dev lan0", "link set lan0 up", "route add default via 192.168.1.1"]
        {
            run(args);
        }
        let lan = || Some("lan0".to_string());
        let tunnel = || Some(IF.to_string());
        let config = |address: &str, routes: &[&str]| VpnConfig {
            mtu: 1280,
            addresses: [(address, 32), ("fd00:1:2::1", 64)]
                .map(|(a, prefix_len)| meshmux::InterfaceAddress { addr: a.parse().unwrap(), prefix_len })
                .to_vec(),
            routes: routes.iter().map(|r| r.parse().unwrap()).collect(),
            dns_servers: vec![],
        };
        let overlay = ["100.108.0.0/16", "fd00:1:2::/48"];
        let everything = ["100.108.0.0/16", "fd00:1:2::/48", "0.0.0.0/0", "::/0"];

        let tun = open_tun(IF).unwrap();
        let mut interface = Interface::new(IF, false);
        assert_eq!(interface.apply(&config("100.108.0.1", &overlay)), [""; 0]);
        assert_eq!((way_to("100.108.7.7"), way_to("1.1.1.1")), (tunnel(), lan()));
        assert_eq!(interface.apply(&config("100.108.0.9", &overlay)), [""; 0]);
        assert_eq!(way_to("100.108.7.7"), tunnel(), "another address, the same routes");
        assert!(!ip_output(&["addr"]).unwrap().contains("100.108.0.1/32"));

        let captured = config("100.108.0.9", &everything);
        assert_eq!(interface.apply(&captured), [""; 0]);
        assert_eq!((way_to("1.1.1.1"), way_to("2606:4700::1")), (tunnel(), tunnel()));
        assert_eq!(way_to("192.168.1.9"), lan(), "the LAN stays direct");
        let own = ip_output(&["route", "get", "1.1.1.1", "uid", "0"]).unwrap();
        assert!(own.contains("dev lan0"), "what carries the tunnel stays outside it: {own}");

        run("link set mmtest0 down");
        assert_eq!(way_to("1.1.1.1"), None, "no tunnel, no internet");
        assert_eq!(interface.apply(&captured), [""; 0]);
        assert_eq!((way_to("1.1.1.1"), way_to("100.108.7.7"), way_to("fd00:1:2::9")), (tunnel(), tunnel(), tunnel()));
        run("-4 rule del pref 5182");
        assert_eq!(way_to("1.1.1.1"), lan());
        assert_eq!(interface.apply(&captured), [""; 0]);
        assert_eq!(way_to("1.1.1.1"), tunnel());

        // A crash: the device goes, nothing is cleaned up.
        std::mem::forget(interface);
        drop(tun);
        assert_eq!(way_to("1.1.1.1"), None, "still no way around it");
        let tun = open_tun(IF).unwrap();
        let mut interface = Interface::new(IF, true);
        assert_eq!(way_to("1.1.1.1"), None, "nor while starting again");
        assert_eq!(interface.apply(&captured), [""; 0]);
        assert_eq!(way_to("1.1.1.1"), tunnel());

        run("route add 10.9.9.0/24 dev lan0 table 5252");
        run("-4 rule add pref 5182 fwmark 1 lookup 99");
        assert_eq!(interface.apply(&config("100.108.0.9", &overlay)), [""; 0]);
        assert_eq!(way_to("1.1.1.1"), lan());
        assert_eq!(ip_output(&["route", "show", "table", TABLE]).unwrap().lines().count(), 1, "only somebody else's route");
        run("route del 10.9.9.0/24 dev lan0 table 5252");
        run("-4 rule del pref 5182 fwmark 1 lookup 99"); // it's still there
        interface.apply(&captured);
        drop(interface);
        drop(tun);
        let rules = ip_output(&["-4", "rule"]).unwrap() + &ip_output(&["-6", "rule"]).unwrap();
        assert!(!rules.contains("518") && !rules.contains(TABLE), "{rules}");
        assert_eq!(way_to("1.1.1.1"), lan());
    }
}
