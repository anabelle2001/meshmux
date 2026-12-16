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

use crate::packet::{self, IpInfo, PROTO_ICMP, PROTO_ICMPV6, PROTO_TCP, PROTO_UDP};

/// Flows idle for longer than this are forgotten.
const IDLE: Duration = Duration::from_secs(5 * 60);
/// TCP connections may sit idle for long without either end giving up
/// (RFC 5382 asks for at least 2 hours and 4 minutes).
const IDLE_TCP: Duration = Duration::from_secs(124 * 60);
/// How long the pieces of one fragmented packet may take to arrive.
const REASSEMBLY: Duration = Duration::from_secs(30);
/// How often idle flows are looked for.
const SWEEP: Duration = Duration::from_secs(60);
/// Upper bounds on what is remembered. The oldest entries make room.
const MAX_FLOWS: usize = 65_536;
const MAX_FRAGMENTS: usize = 4_096;

#[derive(Clone, PartialEq, Eq, Hash)]
struct FlowKey {
    profile: String,
    proto: u8,
    remote: IpAddr,
    remote_port: u16,
    local_port: u16,
}

/// A fragmented packet from the network. Only its first piece has ports, so
/// the result of looking those up is kept for the others.
#[derive(Clone, PartialEq, Eq, Hash)]
struct FragmentKey {
    profile: String,
    proto: u8,
    src: IpAddr,
    dst: IpAddr,
    id: u32,
}

/// The address the application used, and when that was last of use.
type Entry = (IpAddr, Instant);

#[derive(Default)]
struct Table {
    flows: HashMap<FlowKey, Entry>,
    fragments: HashMap<FragmentKey, Entry>,
    swept: Option<Instant>,
}

impl Table {
    fn idle_limit(key: &FlowKey) -> Duration {
        if key.proto == PROTO_TCP {
            IDLE_TCP
        } else {
            IDLE
        }
    }

    fn remember(&mut self, key: FlowKey, original: IpAddr, now: Instant) {
        if self.swept.map_or(true, |at| now.duration_since(at) >= SWEEP) {
            self.swept = Some(now);
            self.flows.retain(|k, (_, seen)| now.duration_since(*seen) < Self::idle_limit(k));
            self.fragments.retain(|_, (_, seen)| now.duration_since(*seen) < REASSEMBLY);
        }
        if self.flows.len() >= MAX_FLOWS && !self.flows.contains_key(&key) {
            drop_oldest(&mut self.flows);
        }
        self.flows.insert(key, (original, now));
    }

    fn lookup(&mut self, key: &FlowKey, now: Instant) -> Option<IpAddr> {
        let (original, seen) = self.flows.get_mut(key)?;
        if now.duration_since(*seen) >= Self::idle_limit(key) {
            self.flows.remove(key);
            return None;
        }
        *seen = now;
        Some(*original)
    }

    fn remember_fragment(&mut self, key: FragmentKey, original: IpAddr, now: Instant) {
        if self.fragments.len() >= MAX_FRAGMENTS && !self.fragments.contains_key(&key) {
            drop_oldest(&mut self.fragments);
        }
        self.fragments.insert(key, (original, now));
    }

    fn lookup_fragment(&self, key: &FragmentKey, now: Instant) -> Option<IpAddr> {
        self.fragments.get(key).filter(|(_, seen)| now.duration_since(*seen) < REASSEMBLY).map(|(a, _)| *a)
    }
}

/// Drops the oldest eighth of a full map, so this stays rare.
fn drop_oldest<K: Eq + std::hash::Hash>(map: &mut HashMap<K, Entry>) {
    let mut times: Vec<Instant> = map.values().map(|(_, seen)| *seen).collect();
    let mut left = times.len() / 8 + 1;
    let (_, cutoff, _) = times.select_nth_unstable(left - 1);
    let cutoff = *cutoff;
    // Many entries may share the cutoff instant, hence the count.
    map.retain(|_, (_, seen)| {
        let go = *seen <= cutoff && left > 0;
        left -= usize::from(go);
        !go
    });
}

#[derive(Default)]
pub struct SourceNat {
    table: Mutex<Table>,
}

/// (source port, destination port) of TCP/UDP, or the echo identifier twice
/// for ICMP echo. `None` for anything else, including later fragments.
fn ports(pkt: &[u8], info: &IpInfo) -> Option<(u16, u16)> {
    if info.fragment.is_some_and(|f| !f.first) {
        return None;
    }
    let l4 = pkt.get(info.payload_offset..)?;
    match info.proto {
        PROTO_TCP | PROTO_UDP if l4.len() >= 4 => {
            Some((u16::from_be_bytes([l4[0], l4[1]]), u16::from_be_bytes([l4[2], l4[3]])))
        }
        PROTO_ICMP | PROTO_ICMPV6 if l4.len() >= 8 && is_echo(info.proto, l4[0]) => {
            let id = u16::from_be_bytes([l4[4], l4[5]]);
            Some((id, id))
        }
        _ => None,
    }
}

/// Whether an ICMP message is an echo request or reply, the only ones with an
/// identifier.
fn is_echo(proto: u8, icmp_type: u8) -> bool {
    if proto == PROTO_ICMP {
        matches!(icmp_type, 0 | 8)
    } else {
        matches!(icmp_type, 128 | 129)
    }
}

impl SourceNat {
    /// Rewrites the source of an outgoing packet to `own` if it isn't
    /// already, and remembers the flow. Returns `None` if there is nothing to
    /// rewrite.
    pub fn outbound(&self, profile: &str, pkt: &[u8], own: IpAddr) -> Option<Vec<u8>> {
        let info = packet::parse(pkt)?;
        if info.src.is_ipv4() != own.is_ipv4() {
            return None;
        }
        let key = Self::outbound_key(profile, pkt, &info);
        if info.src == own {
            // An earlier Qualified flow may have used the same ports.
            if let Some(key) = key {
                self.table.lock().unwrap().flows.remove(&key);
            }
            return None;
        }
        // Without ports (a later fragment, an unusual protocol) there is
        // nothing to remember, but the network still wants its own address.
        if let Some(key) = key {
            self.table.lock().unwrap().remember(key, info.src, Instant::now());
        }
        Some(rewrite(pkt, &info, Side::Source, own))
    }

    /// Remembers that the device sent `pkt`, already translated to IPv4, from
    /// the Qualified address `original`.
    pub fn translated(&self, profile: &str, pkt: &[u8], original: Ipv6Addr) {
        if let Some(key) = packet::parse(pkt).and_then(|info| Self::outbound_key(profile, pkt, &info)) {
            self.table.lock().unwrap().remember(key, IpAddr::V6(original), Instant::now());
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

    fn outbound_key(profile: &str, pkt: &[u8], info: &IpInfo) -> Option<FlowKey> {
        let (sport, dport) = ports(pkt, info)?;
        Some(FlowKey { profile: profile.to_owned(), proto: info.proto, remote: info.dst, remote_port: dport, local_port: sport })
    }

    /// The address the application used for the flow this packet answers.
    fn original(&self, profile: &str, pkt: &[u8], info: &IpInfo) -> Option<IpAddr> {
        let now = Instant::now();
        let fragment = info.fragment.map(|f| FragmentKey { profile: profile.to_owned(), proto: info.proto, src: info.src, dst: info.dst, id: f.id });
        let Some((sport, dport)) = ports(pkt, info) else {
            return self.table.lock().unwrap().lookup_fragment(&fragment?, now);
        };
        let key = FlowKey { profile: profile.to_owned(), proto: info.proto, remote: info.src, remote_port: sport, local_port: dport };
        let mut table = self.table.lock().unwrap();
        let original = table.lookup(&key, now)?;
        if let Some(f) = fragment {
            table.remember_fragment(f, original, now);
        }
        Some(original)
    }

    /// Rewrites the destination of a reply back to the address the
    /// application used, if the flow was rewritten on the way out.
    pub fn inbound(&self, profile: &str, pkt: &[u8]) -> Option<Vec<u8>> {
        let info = packet::parse(pkt)?;
        let original = self.original(profile, pkt, &info).filter(|a| a.is_ipv4() == info.dst.is_ipv4())?;
        Some(rewrite(pkt, &info, Side::Destination, original))
    }

    /// Forgets every flow of a profile (e.g. when it leaves On mode).
    pub fn forget(&self, profile: &str) {
        let mut table = self.table.lock().unwrap();
        table.flows.retain(|k, _| k.profile != profile);
        table.fragments.retain(|k, _| k.profile != profile);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.table.lock().unwrap().flows.len()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Source,
    Destination,
}

/// Replaces one address, keeping the checksums right. `new` has the packet's
/// own address family.
fn rewrite(pkt: &[u8], info: &IpInfo, side: Side, new: IpAddr) -> Vec<u8> {
    let mut out = pkt.to_vec();
    let old = if side == Side::Source { info.src } else { info.dst };
    match new {
        IpAddr::V4(a) => {
            let at = if side == Side::Source { 12 } else { 16 };
            out[at..at + 4].copy_from_slice(&a.octets());
            packet::fix_ipv4_header_checksum(&mut out[..info.payload_offset]);
        }
        IpAddr::V6(a) => {
            let at = if side == Side::Source { 8 } else { 24 };
            out[at..at + 16].copy_from_slice(&a.octets());
        }
    }
    if info.fragment.map_or(true, |f| f.first) {
        packet::adjust_l4_checksum(info.proto, &mut out[info.payload_offset..], old, new);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::{IPV4_HEADER, IPV6_HEADER};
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
        assert_eq!(nat.len(), 0);
    }

    #[test]
    fn leaves_correct_sources_alone_and_tracks_pings() {
        let nat = SourceNat::default();
        let own: IpAddr = "100.108.0.9".parse().unwrap();
        assert!(nat.outbound("b", &udp_v4("100.108.0.9", 1, "100.108.0.2", 2), own).is_none());
        let ping = ping_v4("100.108.0.1".parse().unwrap(), "100.108.0.2".parse().unwrap(), 8);
        let out = nat.outbound("b", &ping, own).unwrap();
        assert!(l4_checksum_ok(&out) && header_ok(&out));
        let error = ping_v4("100.108.0.1".parse().unwrap(), "100.108.0.3".parse().unwrap(), 3);
        assert!(nat.outbound("b", &error, own).is_some());
        assert_eq!(nat.len(), 1, "an ICMP error is no flow");
        let reply = ping_v4("100.108.0.2".parse().unwrap(), "100.108.0.9".parse().unwrap(), 0);
        let back = nat.inbound("b", &reply).unwrap();
        assert_eq!(packet::parse(&back).unwrap().dst, "100.108.0.1".parse::<IpAddr>().unwrap());
    }

    /// Splits an IPv4 packet after `at` bytes of payload (a multiple of 8).
    fn split(pkt: &[u8], at: usize, id: u16) -> [Vec<u8>; 2] {
        let piece = |data: &[u8], flags: u16| {
            let mut p = pkt[..IPV4_HEADER].to_vec();
            p.extend_from_slice(data);
            let len = p.len() as u16;
            p[2..4].copy_from_slice(&len.to_be_bytes());
            p[4..6].copy_from_slice(&id.to_be_bytes());
            p[6..8].copy_from_slice(&flags.to_be_bytes());
            packet::fix_ipv4_header_checksum(&mut p[..IPV4_HEADER]);
            p
        };
        let l4 = &pkt[IPV4_HEADER..];
        [piece(&l4[..at], 0x2000), piece(&l4[at..], (at / 8) as u16)]
    }

    /// Puts two fragments back together.
    fn join(a: &[u8], b: &[u8]) -> Vec<u8> {
        let mut p = a.to_vec();
        p.extend_from_slice(&b[IPV4_HEADER..]);
        let len = p.len() as u16;
        p[2..4].copy_from_slice(&len.to_be_bytes());
        p[6..8].copy_from_slice(&[0, 0]);
        p
    }

    #[test]
    fn fragments_are_rewritten_consistently() {
        let nat = SourceNat::default();
        let own: IpAddr = "100.108.0.9".parse().unwrap();
        let [a, b] = split(&udp_v4("100.108.0.1", 4000, "100.108.0.2", 53), 8, 77);
        let (a, b) = (nat.outbound("b", &a, own).unwrap(), nat.outbound("b", &b, own).unwrap());
        assert!(header_ok(&a) && header_ok(&b));
        assert_eq!(&b[IPV4_HEADER..], b"abc", "data isn't mistaken for ports or a checksum");
        assert!(l4_checksum_ok(&join(&a, &b)));
        assert_eq!(nat.len(), 1);

        let [a, b] = split(&udp_v4("100.108.0.2", 53, "100.108.0.9", 4000), 8, 78);
        assert!(nat.inbound("b", &b).is_none(), "its first piece hasn't come by");
        let (a, b) = (nat.inbound("b", &a).unwrap(), nat.inbound("b", &b).unwrap());
        assert!(l4_checksum_ok(&join(&a, &b)));
        assert_eq!(packet::parse(&b).unwrap().dst, "100.108.0.1".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn ipv6_fragments_keep_their_checksum() {
        let (src, dst) = ("fd00::1".parse().unwrap(), "fd00::2".parse().unwrap());
        let whole = packet::build_udp6(src, 4000, dst, 53, b"12345678");
        let mut first = whole[..IPV6_HEADER].to_vec();
        first[4..6].copy_from_slice(&16u16.to_be_bytes());
        first[6] = 44;
        first.extend_from_slice(&[PROTO_UDP, 0, 0, 1, 0, 0, 0, 5]); // more to come, id 5
        first.extend_from_slice(&whole[IPV6_HEADER..IPV6_HEADER + 8]);
        let own: Ipv6Addr = "fd00::9".parse().unwrap();
        let out = SourceNat::default().outbound("b", &first, IpAddr::V6(own)).unwrap();
        let expected = packet::build_udp6(own, 4000, dst, 53, b"12345678");
        assert_eq!(out[IPV6_HEADER + 8..], expected[IPV6_HEADER..IPV6_HEADER + 8]);
    }

    fn flow(proto: u8, port: u32) -> FlowKey {
        let remote = std::net::Ipv4Addr::from(port);
        FlowKey { profile: "b".into(), proto, remote: IpAddr::V4(remote), remote_port: 1, local_port: 1 }
    }

    #[test]
    fn idle_flows_expire_and_tcp_lasts_longer() {
        let mut t = Table::default();
        let (me, start): (IpAddr, _) = ("100.108.0.1".parse().unwrap(), Instant::now());
        t.remember(flow(PROTO_UDP, 1), me, start);
        t.remember(flow(PROTO_TCP, 1), me, start);
        assert_eq!(t.lookup(&flow(PROTO_UDP, 1), start + IDLE / 2), Some(me), "and starts over");
        assert_eq!(t.lookup(&flow(PROTO_UDP, 1), start + IDLE), Some(me));
        let later = start + IDLE * 3;
        assert_eq!(t.lookup(&flow(PROTO_UDP, 1), later), None);
        assert_eq!(t.lookup(&flow(PROTO_TCP, 1), later), Some(me));
        t.remember(flow(PROTO_UDP, 2), me, start + IDLE_TCP * 2);
        assert_eq!(t.flows.len(), 1, "a new flow sweeps out idle ones");
    }

    #[test]
    fn a_full_table_drops_the_oldest() {
        let mut t = Table::default();
        let (me, start): (IpAddr, _) = ("100.108.0.1".parse().unwrap(), Instant::now());
        for i in 0..MAX_FLOWS as u32 {
            t.remember(flow(PROTO_UDP, i), me, start + Duration::from_micros(i.into()));
        }
        let now = start + Duration::from_secs(1);
        t.remember(flow(PROTO_UDP, u32::MAX), me, now);
        assert!(t.flows.len() < MAX_FLOWS);
        assert_eq!(t.lookup(&flow(PROTO_UDP, 0), now), None);
        assert!(t.lookup(&flow(PROTO_UDP, u32::MAX), now).is_some());
        assert!(t.lookup(&flow(PROTO_UDP, MAX_FLOWS as u32 - 1), now).is_some());
    }
}
