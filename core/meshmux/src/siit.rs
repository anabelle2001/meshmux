//! Stateless IPv6 <-> IPv4 translation (a subset of RFC 7915).
//!
//! Qualified mode shows each peer to the device as an IPv6 address with the
//! peer's IPv4 overlay address in its low 32 bits (see
//! [`AddressPlan`](crate::addr::AddressPlan)). These functions convert packets
//! between that IPv6 view and the IPv4 packets the overlay network carries.
//!
//! Supported: TCP, UDP, ICMP echo request/reply. Not yet supported (packets are
//! dropped): IPv4 fragments, IPv6 extension headers, and ICMP errors (which
//! would need the quoted inner packet translated too).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::packet::{self, IPV4_HEADER, IPV6_HEADER, PROTO_ICMP, PROTO_ICMPV6, PROTO_TCP, PROTO_UDP};

const ICMP_ECHO_REPLY: u8 = 0;
const ICMP_ECHO_REQUEST: u8 = 8;
const ICMPV6_ECHO_REQUEST: u8 = 128;
const ICMPV6_ECHO_REPLY: u8 = 129;

/// Translates an IPv6 packet to IPv4 with the given addresses. `max_mss`
/// lowers the MSS option of TCP SYNs that exceed it.
pub fn v6_to_v4(packet: &[u8], src: Ipv4Addr, dst: Ipv4Addr, max_mss: Option<u16>) -> Option<Vec<u8>> {
    let info = packet::parse(packet)?;
    if !info.src.is_ipv6() {
        return None;
    }
    let payload_len = usize::from(u16::from_be_bytes([packet[4], packet[5]]));
    let hop_limit = packet[7];
    if hop_limit <= 1 {
        return None;
    }
    let proto = match info.proto {
        PROTO_TCP | PROTO_UDP => info.proto,
        PROTO_ICMPV6 => PROTO_ICMP,
        _ => return None,
    };
    let total = IPV4_HEADER + payload_len;
    if total > usize::from(u16::MAX) {
        return None;
    }
    let traffic_class = ((packet[0] & 0x0f) << 4) | (packet[1] >> 4);

    let mut out = vec![0u8; total];
    out[0] = 0x45;
    out[1] = traffic_class;
    out[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    out[6] = 0x40; // don't fragment: IPv6 senders never expect routers to fragment
    out[8] = hop_limit - 1;
    out[9] = proto;
    out[12..16].copy_from_slice(&src.octets());
    out[16..20].copy_from_slice(&dst.octets());
    out[IPV4_HEADER..].copy_from_slice(&packet[IPV6_HEADER..IPV6_HEADER + payload_len]);

    let l4 = &mut out[IPV4_HEADER..];
    if proto == PROTO_ICMP {
        translate_echo(l4, ICMPV6_ECHO_REQUEST, ICMP_ECHO_REQUEST, ICMPV6_ECHO_REPLY, ICMP_ECHO_REPLY)?;
    } else if proto == PROTO_TCP {
        clamp_mss(l4, max_mss);
    }
    packet::fix_l4_checksum(IpAddr::V4(src), IpAddr::V4(dst), proto, l4);
    packet::fix_ipv4_header_checksum(&mut out[..IPV4_HEADER]);
    Some(out)
}

/// Translates an IPv4 packet to IPv6 with the given addresses.
pub fn v4_to_v6(packet: &[u8], src: Ipv6Addr, dst: Ipv6Addr, max_mss: Option<u16>) -> Option<Vec<u8>> {
    let info = packet::parse(packet)?;
    if !info.src.is_ipv4() {
        return None;
    }
    let fragment = u16::from_be_bytes([packet[6], packet[7]]);
    if fragment & 0x3fff != 0 {
        return None; // more-fragments flag or a non-zero offset
    }
    let ttl = packet[8];
    if ttl <= 1 {
        return None;
    }
    let proto = match info.proto {
        PROTO_TCP | PROTO_UDP => info.proto,
        PROTO_ICMP => PROTO_ICMPV6,
        _ => return None,
    };
    let total = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
    let payload = &packet[info.payload_offset..total];

    let mut out = vec![0u8; IPV6_HEADER + payload.len()];
    let tos = packet[1];
    out[0] = 0x60 | (tos >> 4);
    out[1] = tos << 4;
    out[4..6].copy_from_slice(&(payload.len() as u16).to_be_bytes());
    out[6] = proto;
    out[7] = ttl - 1;
    out[8..24].copy_from_slice(&src.octets());
    out[24..40].copy_from_slice(&dst.octets());
    out[IPV6_HEADER..].copy_from_slice(payload);

    let l4 = &mut out[IPV6_HEADER..];
    if proto == PROTO_ICMPV6 {
        translate_echo(l4, ICMP_ECHO_REQUEST, ICMPV6_ECHO_REQUEST, ICMP_ECHO_REPLY, ICMPV6_ECHO_REPLY)?;
    } else if proto == PROTO_TCP {
        clamp_mss(l4, max_mss);
    }
    packet::fix_l4_checksum(IpAddr::V6(src), IpAddr::V6(dst), proto, l4);
    Some(out)
}

/// Rewrites the ICMP type of an echo request or reply. Other ICMP messages are
/// refused.
fn translate_echo(l4: &mut [u8], req_in: u8, req_out: u8, rep_in: u8, rep_out: u8) -> Option<()> {
    if l4.len() < 8 {
        return None;
    }
    l4[0] = match l4[0] {
        t if t == req_in => req_out,
        t if t == rep_in => rep_out,
        _ => return None,
    };
    Some(())
}

/// Lowers the maximum-segment-size option of a TCP SYN to `max`. The packet's
/// checksum is recomputed by the caller.
fn clamp_mss(tcp: &mut [u8], max: Option<u16>) {
    let Some(max) = max else { return };
    if tcp.len() < 20 || tcp[13] & 0x02 == 0 {
        return;
    }
    let header_len = (usize::from(tcp[12] >> 4) * 4).min(tcp.len());
    let mut i = 20;
    while i < header_len {
        match tcp[i] {
            0 => break,
            1 => i += 1,
            kind => {
                let Some(&len) = tcp.get(i + 1) else { break };
                let len = usize::from(len);
                if len < 2 || i + len > header_len {
                    break;
                }
                if kind == 2 && len == 4 {
                    let mss = u16::from_be_bytes([tcp[i + 2], tcp[i + 3]]);
                    if mss > max {
                        tcp[i + 2..i + 4].copy_from_slice(&max.to_be_bytes());
                    }
                }
                i += len;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::packet::{l4_checksum_ok, parse};

    /// An IPv6 TCP SYN with an MSS option of 1440.
    pub(crate) fn tcp_syn_v6(src: Ipv6Addr, dst: Ipv6Addr) -> Vec<u8> {
        let mut tcp = vec![0u8; 24];
        tcp[0..2].copy_from_slice(&40000u16.to_be_bytes());
        tcp[2..4].copy_from_slice(&22u16.to_be_bytes());
        tcp[12] = 6 << 4; // 24-byte header
        tcp[13] = 0x02; // SYN
        tcp[14..16].copy_from_slice(&65535u16.to_be_bytes());
        tcp[20..24].copy_from_slice(&[2, 4, 0x05, 0xa0]);
        let mut p = vec![0u8; IPV6_HEADER];
        p[0] = 0x60;
        p[4..6].copy_from_slice(&(tcp.len() as u16).to_be_bytes());
        p[6] = PROTO_TCP;
        p[7] = 64;
        p[8..24].copy_from_slice(&src.octets());
        p[24..40].copy_from_slice(&dst.octets());
        packet::fix_l4_checksum(IpAddr::V6(src), IpAddr::V6(dst), PROTO_TCP, &mut tcp);
        p.extend_from_slice(&tcp);
        p
    }

    pub(crate) fn ping_v4(src: Ipv4Addr, dst: Ipv4Addr, kind: u8) -> Vec<u8> {
        let mut p = vec![0u8; IPV4_HEADER + 12];
        p[0] = 0x45;
        let total = p.len() as u16;
        p[2..4].copy_from_slice(&total.to_be_bytes());
        p[8] = 64;
        p[9] = PROTO_ICMP;
        p[12..16].copy_from_slice(&src.octets());
        p[16..20].copy_from_slice(&dst.octets());
        p[IPV4_HEADER] = kind;
        p[IPV4_HEADER + 4..IPV4_HEADER + 8].copy_from_slice(&[0, 7, 0, 1]); // id 7, seq 1
        p[IPV4_HEADER + 8..].copy_from_slice(b"ping");
        packet::fix_l4_checksum(IpAddr::V4(src), IpAddr::V4(dst), PROTO_ICMP, &mut p[IPV4_HEADER..]);
        packet::fix_ipv4_header_checksum(&mut p[..IPV4_HEADER]);
        p
    }

    fn header_checksum_ok(v4: &[u8]) -> bool {
        packet::finish(packet::sum(0, &v4[..IPV4_HEADER])) == 0
    }

    #[test]
    fn tcp_syn_v6_to_v4() {
        let s6 = "fd00:0:0:1::100.108.1.1".parse().unwrap();
        let d6 = "fd00:0:0:1::100.108.1.2".parse().unwrap();
        let (s4, d4) = (Ipv4Addr::new(100, 108, 1, 1), Ipv4Addr::new(100, 108, 1, 2));
        let out = v6_to_v4(&tcp_syn_v6(s6, d6), s4, d4, Some(1240)).unwrap();
        let info = parse(&out).unwrap();
        assert_eq!((info.src, info.dst, info.proto), (IpAddr::V4(s4), IpAddr::V4(d4), PROTO_TCP));
        assert_eq!(out[8], 63, "hop limit decremented");
        assert!(header_checksum_ok(&out));
        assert!(l4_checksum_ok(&out));
        assert_eq!(&out[IPV4_HEADER + 20..IPV4_HEADER + 24], &[2, 4, 0x04, 0xd8], "MSS clamped to 1240");
    }

    #[test]
    fn ping_round_trip() {
        let (a4, b4) = (Ipv4Addr::new(100, 64, 0, 1), Ipv4Addr::new(100, 64, 0, 2));
        let (a6, b6): (Ipv6Addr, Ipv6Addr) = ("fd00::1:6440:1".parse().unwrap(), "fd00::1:6440:2".parse().unwrap());
        let v6 = v4_to_v6(&ping_v4(a4, b4, ICMP_ECHO_REQUEST), a6, b6, None).unwrap();
        assert_eq!(v6[IPV6_HEADER], ICMPV6_ECHO_REQUEST);
        assert!(l4_checksum_ok(&v6));
        let back = v6_to_v4(&v6, a4, b4, None).unwrap();
        assert_eq!(back[IPV4_HEADER], ICMP_ECHO_REQUEST);
        assert_eq!(&back[IPV4_HEADER + 4..], &ping_v4(a4, b4, 8)[IPV4_HEADER + 4..]);
        assert!(l4_checksum_ok(&back) && header_checksum_ok(&back));
    }

    #[test]
    fn drops_fragments_unknown_icmp_and_expiring_packets() {
        let (a, b) = (Ipv4Addr::new(100, 64, 0, 1), Ipv4Addr::new(100, 64, 0, 2));
        let (a6, b6) = (Ipv6Addr::LOCALHOST, Ipv6Addr::LOCALHOST);
        let mut frag = ping_v4(a, b, ICMP_ECHO_REQUEST);
        frag[6] = 0x20; // more fragments
        assert!(v4_to_v6(&frag, a6, b6, None).is_none());
        assert!(v4_to_v6(&ping_v4(a, b, 3), a6, b6, None).is_none(), "destination unreachable");
        let mut old = ping_v4(a, b, ICMP_ECHO_REQUEST);
        old[8] = 1;
        assert!(v4_to_v6(&old, a6, b6, None).is_none());
    }
}
