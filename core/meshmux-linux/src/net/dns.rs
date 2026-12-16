//! Which names go to the core (split DNS), and where the core sends the rest.

use std::net::{IpAddr, SocketAddr, SocketAddrV6};
use std::process::Command;

use super::tun::interface_index;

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
    let scope = zone.parse().ok().or_else(|| interface_index(zone))?;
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
}
