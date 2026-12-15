//! Remembering which address the device used for a flow.
//!
//! When several On profiles put addresses on the same device, the OS picks
//! one source address for everything it sends into the tunnel. A packet for
//! profile B may therefore leave with profile A's address, and B's peers drop
//! it (WireGuard only accepts a peer's own overlay address). The engine fixes
//! the source on the way out and remembers the flow, so replies can be
//! rewritten back to the address the application used.
//!
//! The same table remembers flows to a peer's Qualified address. A peer of an
//! On profile is reachable both ways, and only the table tells whether a
//! packet from it answers the one or the other.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::packet::{self, IpInfo, IPV4_HEADER, PROTO_ICMP, PROTO_ICMPV6, PROTO_TCP, PROTO_UDP};

/// Flows idle for longer than this are forgotten.
const IDLE: Duration = Duration::from_secs(300);
/// Upper bound on remembered flows.
const MAX_FLOWS: usize = 65_536;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    profile: String,
    proto: u8,
    remote: IpAddr,
    remote_port: u16,
    local_port: u16,
}

#[derive(Default)]
pub struct SourceNat {
    flows: Mutex<HashMap<Key, (IpAddr, Instant)>>,
}

/// (source port, destination port) of TCP/UDP, or the echo identifier twice
/// for ICMP echo. `None` for anything else.
fn ports(pkt: &[u8], info: &IpInfo) -> Option<(u16, u16)> {
    let l4 = pkt.get(info.payload_offset..)?;
    match info.proto {
        PROTO_TCP | PROTO_UDP if l4.len() >= 4 => {
            Some((u16::from_be_bytes([l4[0], l4[1]]), u16::from_be_bytes([l4[2], l4[3]])))
        }
        PROTO_ICMP | PROTO_ICMPV6 if l4.len() >= 8 => {
            let id = u16::from_be_bytes([l4[4], l4[5]]);
            Some((id, id))
        }
        _ => None,
    }
}

impl SourceNat {
    /// Rewrites the source of an outgoing packet to `own` if it isn't
    /// already, and remembers the flow. Returns `None` if the packet can't be
    /// tracked (it then goes out unchanged).
    pub fn outbound(&self, profile: &str, pkt: &[u8], own: IpAddr) -> Option<Vec<u8>> {
        let info = packet::parse(pkt)?;
        if info.src.is_ipv4() != own.is_ipv4() {
            return None;
        }
        let key = Self::outbound_key(profile, pkt, &info)?;
        if info.src == own {
            // Nothing to rewrite, but an earlier Qualified flow may have used
            // the same ports.
            self.flows.lock().unwrap().remove(&key);
            return None;
        }
        self.remember(key, info.src)?;
        Some(rewrite(pkt, &info, Some(own), None))
    }

    /// Remembers that the device sent `pkt`, already translated to IPv4, from
    /// the Qualified address `original`.
    pub fn translated(&self, profile: &str, pkt: &[u8], original: Ipv6Addr) {
        if let Some(key) = packet::parse(pkt).and_then(|info| Self::outbound_key(profile, pkt, &info)) {
            self.remember(key, IpAddr::V6(original));
        }
    }

    /// The Qualified address an IPv4 packet from the network has to be
    /// translated back to, if it answers a [`translated`](Self::translated)
    /// flow.
    pub fn qualified_reply(&self, profile: &str, pkt: &[u8]) -> Option<Ipv6Addr> {
        let info = packet::parse(pkt)?;
        match self.original(profile, pkt, &info)? {
            IpAddr::V6(a) if info.src.is_ipv4() => Some(a),
            _ => None,
        }
    }

    fn outbound_key(profile: &str, pkt: &[u8], info: &IpInfo) -> Option<Key> {
        let (sport, dport) = ports(pkt, info)?;
        Some(Key { profile: profile.to_owned(), proto: info.proto, remote: info.dst, remote_port: dport, local_port: sport })
    }

    fn remember(&self, key: Key, original: IpAddr) -> Option<()> {
        {
            let mut flows = self.flows.lock().unwrap();
            if flows.len() >= MAX_FLOWS {
                let now = Instant::now();
                flows.retain(|_, (_, seen)| now.duration_since(*seen) < IDLE);
                if flows.len() >= MAX_FLOWS {
                    return None;
                }
            }
            flows.insert(key, (original, Instant::now()));
        }
        Some(())
    }

    fn original(&self, profile: &str, pkt: &[u8], info: &IpInfo) -> Option<IpAddr> {
        let (sport, dport) = ports(pkt, info)?;
        let key = Key { profile: profile.to_owned(), proto: info.proto, remote: info.src, remote_port: sport, local_port: dport };
        let mut flows = self.flows.lock().unwrap();
        let entry = flows.get_mut(&key)?;
        entry.1 = Instant::now();
        Some(entry.0)
    }

    /// Rewrites the destination of a reply back to the address the
    /// application used, if the flow was rewritten on the way out.
    pub fn inbound(&self, profile: &str, pkt: &[u8]) -> Option<Vec<u8>> {
        let info = packet::parse(pkt)?;
        let original = self.original(profile, pkt, &info).filter(|a| a.is_ipv4() == info.dst.is_ipv4())?;
        Some(rewrite(pkt, &info, None, Some(original)))
    }

    /// Forgets every flow of a profile (e.g. when it leaves On mode).
    pub fn forget(&self, profile: &str) {
        self.flows.lock().unwrap().retain(|k, _| k.profile != profile);
    }

    pub fn len(&self) -> usize {
        self.flows.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn rewrite(pkt: &[u8], info: &IpInfo, src: Option<IpAddr>, dst: Option<IpAddr>) -> Vec<u8> {
    let mut out = pkt.to_vec();
    let (src_at, dst_at) = if info.src.is_ipv4() { (12, 16) } else { (8, 24) };
    let put = |out: &mut Vec<u8>, at: usize, addr: IpAddr| match addr {
        IpAddr::V4(a) => out[at..at + 4].copy_from_slice(&a.octets()),
        IpAddr::V6(a) => out[at..at + 16].copy_from_slice(&a.octets()),
    };
    if let Some(a) = src {
        put(&mut out, src_at, a);
    }
    if let Some(a) = dst {
        put(&mut out, dst_at, a);
    }
    let new_src = src.unwrap_or(info.src);
    let new_dst = dst.unwrap_or(info.dst);
    let end = if info.src.is_ipv4() {
        usize::from(u16::from_be_bytes([out[2], out[3]]))
    } else {
        packet::IPV6_HEADER + usize::from(u16::from_be_bytes([out[4], out[5]]))
    };
    // ICMPv4 checksums don't cover addresses; everything else does.
    if info.proto != PROTO_ICMP {
        packet::fix_l4_checksum(new_src, new_dst, info.proto, &mut out[info.payload_offset..end]);
    }
    if info.src.is_ipv4() {
        let ihl = info.payload_offset.max(IPV4_HEADER);
        packet::fix_ipv4_header_checksum(&mut out[..ihl]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::l4_checksum_ok;
    use crate::siit::tests::ping_v4;

    fn udp_v4(src: &str, sport: u16, dst: &str, dport: u16) -> Vec<u8> {
        let (s, d): (std::net::Ipv4Addr, std::net::Ipv4Addr) = (src.parse().unwrap(), dst.parse().unwrap());
        let mut p = vec![0u8; IPV4_HEADER + 8 + 3];
        p[0] = 0x45;
        let total = p.len() as u16;
        p[2..4].copy_from_slice(&total.to_be_bytes());
        p[8] = 64;
        p[9] = PROTO_UDP;
        p[12..16].copy_from_slice(&s.octets());
        p[16..20].copy_from_slice(&d.octets());
        let l4 = &mut p[IPV4_HEADER..];
        l4[0..2].copy_from_slice(&sport.to_be_bytes());
        l4[2..4].copy_from_slice(&dport.to_be_bytes());
        l4[4..6].copy_from_slice(&11u16.to_be_bytes());
        l4[8..].copy_from_slice(b"abc");
        packet::fix_l4_checksum(IpAddr::V4(s), IpAddr::V4(d), PROTO_UDP, l4);
        packet::fix_ipv4_header_checksum(&mut p[..IPV4_HEADER]);
        p
    }

    fn header_ok(p: &[u8]) -> bool {
        packet::finish(packet::sum(0, &p[..IPV4_HEADER])) == 0
    }

    #[test]
    fn rewrites_source_and_restores_reply_destination() {
        let nat = SourceNat::default();
        let own: IpAddr = "100.108.0.9".parse().unwrap();
        let out = nat.outbound("b", &udp_v4("100.108.0.1", 4000, "100.108.0.2", 53), own).unwrap();
        let info = packet::parse(&out).unwrap();
        assert_eq!(info.src, own);
        assert!(l4_checksum_ok(&out) && header_ok(&out));

        let back = nat.inbound("b", &udp_v4("100.108.0.2", 53, "100.108.0.9", 4000)).unwrap();
        let info = packet::parse(&back).unwrap();
        assert_eq!(info.dst, "100.108.0.1".parse::<IpAddr>().unwrap());
        assert!(l4_checksum_ok(&back) && header_ok(&back));

        // Unrelated replies and other profiles are left alone.
        assert!(nat.inbound("b", &udp_v4("100.108.0.2", 53, "100.108.0.9", 4001)).is_none());
        assert!(nat.inbound("a", &udp_v4("100.108.0.2", 53, "100.108.0.9", 4000)).is_none());
        nat.forget("b");
        assert!(nat.is_empty());
    }

    #[test]
    fn leaves_correct_sources_alone_and_tracks_pings() {
        let nat = SourceNat::default();
        let own: IpAddr = "100.108.0.9".parse().unwrap();
        assert!(nat.outbound("b", &udp_v4("100.108.0.9", 1, "100.108.0.2", 2), own).is_none());
        let ping = ping_v4("100.108.0.1".parse().unwrap(), "100.108.0.2".parse().unwrap(), 8);
        let out = nat.outbound("b", &ping, own).unwrap();
        assert!(l4_checksum_ok(&out) && header_ok(&out));
        let reply = ping_v4("100.108.0.2".parse().unwrap(), "100.108.0.9".parse().unwrap(), 0);
        let back = nat.inbound("b", &reply).unwrap();
        assert_eq!(packet::parse(&back).unwrap().dst, "100.108.0.1".parse::<IpAddr>().unwrap());
    }
}
