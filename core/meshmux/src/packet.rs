//! Just enough IPv4/IPv6/UDP parsing and building for routing and translation.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const PROTO_ICMP: u8 = 1;
pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;
pub const PROTO_ICMPV6: u8 = 58;

pub const IPV4_HEADER: usize = 20;
pub const IPV6_HEADER: usize = 40;

/// The parts of an IP header the router cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IpInfo {
    pub src: IpAddr,
    pub dst: IpAddr,
    /// Transport protocol (after IPv6 extension headers are ruled out).
    pub proto: u8,
    /// Offset of the transport header.
    pub payload_offset: usize,
}

/// Reads the version, addresses and protocol. Returns `None` for anything
/// truncated or malformed.
pub fn parse(packet: &[u8]) -> Option<IpInfo> {
    match packet.first()? >> 4 {
        4 => {
            if packet.len() < IPV4_HEADER {
                return None;
            }
            let ihl = usize::from(packet[0] & 0x0f) * 4;
            let total = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
            if ihl < IPV4_HEADER || total < ihl || packet.len() < total {
                return None;
            }
            Some(IpInfo {
                src: IpAddr::V4(v4_at(packet, 12)),
                dst: IpAddr::V4(v4_at(packet, 16)),
                proto: packet[9],
                payload_offset: ihl,
            })
        }
        6 => {
            if packet.len() < IPV6_HEADER {
                return None;
            }
            let payload = usize::from(u16::from_be_bytes([packet[4], packet[5]]));
            if packet.len() < IPV6_HEADER + payload {
                return None;
            }
            Some(IpInfo {
                src: IpAddr::V6(v6_at(packet, 8)),
                dst: IpAddr::V6(v6_at(packet, 24)),
                proto: packet[6],
                payload_offset: IPV6_HEADER,
            })
        }
        _ => None,
    }
}

pub fn v4_at(b: &[u8], at: usize) -> Ipv4Addr {
    Ipv4Addr::new(b[at], b[at + 1], b[at + 2], b[at + 3])
}

pub fn v6_at(b: &[u8], at: usize) -> Ipv6Addr {
    let mut o = [0u8; 16];
    o.copy_from_slice(&b[at..at + 16]);
    Ipv6Addr::from(o)
}

/// Ones-complement sum of `data`, folded later by [`finish`].
pub fn sum(mut acc: u32, data: &[u8]) -> u32 {
    let mut chunks = data.chunks_exact(2);
    for c in &mut chunks {
        acc += u32::from(u16::from_be_bytes([c[0], c[1]]));
    }
    if let [last] = chunks.remainder() {
        acc += u32::from(*last) << 8;
    }
    acc
}

pub fn finish(mut acc: u32) -> u16 {
    while acc > 0xffff {
        acc = (acc & 0xffff) + (acc >> 16);
    }
    !(acc as u16)
}

/// Sum of the pseudo-header used by TCP, UDP and ICMPv6 checksums.
pub fn pseudo_header_sum(src: IpAddr, dst: IpAddr, proto: u8, len: usize) -> u32 {
    let mut acc = 0;
    match (src, dst) {
        (IpAddr::V4(s), IpAddr::V4(d)) => {
            acc = sum(acc, &s.octets());
            acc = sum(acc, &d.octets());
        }
        (IpAddr::V6(s), IpAddr::V6(d)) => {
            acc = sum(acc, &s.octets());
            acc = sum(acc, &d.octets());
        }
        _ => unreachable!("mixed address families"),
    }
    acc += u32::from(proto);
    acc += len as u32; // IPv6 uses 32 bits; lengths here are always < 65536
    acc
}

/// Recomputes the transport checksum of `l4` (the bytes after the IP header).
/// ICMPv4 has no pseudo-header; everything else does.
pub fn fix_l4_checksum(src: IpAddr, dst: IpAddr, proto: u8, l4: &mut [u8]) {
    let at = match proto {
        PROTO_TCP => 16,
        PROTO_UDP => 6,
        PROTO_ICMP | PROTO_ICMPV6 => 2,
        _ => return,
    };
    if l4.len() < at + 2 {
        return;
    }
    l4[at] = 0;
    l4[at + 1] = 0;
    let acc = if proto == PROTO_ICMP { 0 } else { pseudo_header_sum(src, dst, proto, l4.len()) };
    let mut c = finish(sum(acc, l4));
    if proto == PROTO_UDP && c == 0 {
        c = 0xffff;
    }
    l4[at..at + 2].copy_from_slice(&c.to_be_bytes());
}

/// Writes an IPv4 header checksum in place.
pub fn fix_ipv4_header_checksum(header: &mut [u8]) {
    header[10] = 0;
    header[11] = 0;
    let c = finish(sum(0, header));
    header[10..12].copy_from_slice(&c.to_be_bytes());
}

/// Builds an IPv4 ICMP echo request.
pub fn build_ping4(src: Ipv4Addr, dst: Ipv4Addr, id: u16, seq: u16, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; IPV4_HEADER + 8 + payload.len()];
    let len = p.len() as u16;
    p[0] = 0x45;
    p[2..4].copy_from_slice(&len.to_be_bytes());
    p[8] = 64;
    p[9] = PROTO_ICMP;
    p[12..16].copy_from_slice(&src.octets());
    p[16..20].copy_from_slice(&dst.octets());
    let l4 = &mut p[IPV4_HEADER..];
    l4[0] = 8;
    l4[4..6].copy_from_slice(&id.to_be_bytes());
    l4[6..8].copy_from_slice(&seq.to_be_bytes());
    l4[8..].copy_from_slice(payload);
    fix_l4_checksum(IpAddr::V4(src), IpAddr::V4(dst), PROTO_ICMP, l4);
    fix_ipv4_header_checksum(&mut p[..IPV4_HEADER]);
    p
}

/// Builds a complete IPv6/UDP packet.
pub fn build_udp6(src: Ipv6Addr, sport: u16, dst: Ipv6Addr, dport: u16, payload: &[u8]) -> Vec<u8> {
    let udp_len = 8 + payload.len();
    let mut p = vec![0u8; IPV6_HEADER + udp_len];
    p[0] = 0x60;
    p[4..6].copy_from_slice(&(udp_len as u16).to_be_bytes());
    p[6] = PROTO_UDP;
    p[7] = 64;
    p[8..24].copy_from_slice(&src.octets());
    p[24..40].copy_from_slice(&dst.octets());
    let u = &mut p[IPV6_HEADER..];
    u[0..2].copy_from_slice(&sport.to_be_bytes());
    u[2..4].copy_from_slice(&dport.to_be_bytes());
    u[4..6].copy_from_slice(&(udp_len as u16).to_be_bytes());
    u[8..].copy_from_slice(payload);
    fix_l4_checksum(IpAddr::V6(src), IpAddr::V6(dst), PROTO_UDP, u);
    p
}

/// Checks a transport checksum. Used by tests.
pub fn l4_checksum_ok(packet: &[u8]) -> bool {
    let Some(info) = parse(packet) else { return false };
    let end = match info.src {
        IpAddr::V4(_) => usize::from(u16::from_be_bytes([packet[2], packet[3]])),
        IpAddr::V6(_) => IPV6_HEADER + usize::from(u16::from_be_bytes([packet[4], packet[5]])),
    };
    let l4 = &packet[info.payload_offset..end];
    let acc = if info.proto == PROTO_ICMP {
        0
    } else {
        pseudo_header_sum(info.src, info.dst, info.proto, l4.len())
    };
    finish(sum(acc, l4)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_udp_packet_parses_and_checksums() {
        let src: Ipv6Addr = "fd00::53".parse().unwrap();
        let dst: Ipv6Addr = "fd00::1".parse().unwrap();
        let p = build_udp6(src, 53, dst, 40000, b"hello");
        let info = parse(&p).unwrap();
        assert_eq!(info.src, IpAddr::V6(src));
        assert_eq!(info.dst, IpAddr::V6(dst));
        assert_eq!(info.proto, PROTO_UDP);
        assert!(l4_checksum_ok(&p));
    }

    #[test]
    fn rejects_truncated_packets() {
        assert!(parse(&[]).is_none());
        assert!(parse(&[0x45; 10]).is_none());
        assert!(parse(&[0x60; 39]).is_none());
    }
}
