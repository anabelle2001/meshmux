//! Round-trip times to peers, measured with pings inside the tunnel.
//!
//! The clients don't agree on reporting latency (NetBird only knows it for
//! direct connections), so the core asks the peers itself. The replies never
//! reach the device.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::packet::{self, PROTO_ICMP};

/// Tells our replies from those to the device's own pings.
const MARK: &[u8; 16] = b"meshmux latency\n";
/// A result or an unanswered ping older than this means nothing any more.
const STALE: Duration = Duration::from_secs(20);

#[derive(Default)]
struct State {
    seq: u16,
    sent: HashMap<(String, Ipv4Addr, u16), Instant>,
    rtt: HashMap<(String, Ipv4Addr), (Duration, Instant)>,
}

#[derive(Default)]
pub struct Pings(Mutex<State>);

impl Pings {
    /// Pings for these peers, to be handed to the profile's backend.
    pub fn requests(&self, profile: &str, me: Ipv4Addr, peers: impl Iterator<Item = Ipv4Addr>) -> Vec<Vec<u8>> {
        let mut s = self.0.lock().unwrap();
        let now = Instant::now();
        s.sent.retain(|_, at| now.duration_since(*at) < STALE);
        s.rtt.retain(|_, (_, at)| now.duration_since(*at) < STALE);
        peers
            .map(|peer| {
                s.seq = s.seq.wrapping_add(1);
                let seq = s.seq;
                s.sent.insert((profile.to_owned(), peer, seq), Instant::now());
                packet::build_ping4(me, peer, 0x6d6d, seq, MARK)
            })
            .collect()
    }

    /// Takes a packet from the network if it answers one of our pings.
    pub fn take_reply(&self, profile: &str, pkt: &[u8]) -> bool {
        let Some(info) = packet::parse(pkt) else { return false };
        let IpAddr::V4(peer) = info.src else { return false };
        if info.proto != PROTO_ICMP {
            return false;
        }
        let l4 = &pkt[info.payload_offset..];
        if l4.len() < 8 + MARK.len() || l4[0] != 0 || &l4[8..8 + MARK.len()] != MARK {
            return false;
        }
        let seq = u16::from_be_bytes([l4[6], l4[7]]);
        let mut s = self.0.lock().unwrap();
        if let Some(at) = s.sent.remove(&(profile.to_owned(), peer, seq)) {
            s.rtt.insert((profile.to_owned(), peer), (at.elapsed(), Instant::now()));
        }
        true
    }

    /// The last measured round trip, if recent.
    pub fn latency(&self, profile: &str, peer: Ipv4Addr) -> Option<Duration> {
        let s = self.0.lock().unwrap();
        s.rtt.get(&(profile.to_owned(), peer)).filter(|(_, at)| at.elapsed() < STALE).map(|(d, _)| *d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_its_own_pings_only() {
        let (me, peer): (Ipv4Addr, Ipv4Addr) = ("100.64.0.1".parse().unwrap(), "100.64.0.2".parse().unwrap());
        let pings = Pings::default();
        let out = pings.requests("a", me, [peer].into_iter()).remove(0);
        assert!(packet::l4_checksum_ok(&out));
        let reply = |request: &[u8]| {
            let mut r = request.to_vec();
            r[12..16].copy_from_slice(&peer.octets());
            r[16..20].copy_from_slice(&me.octets());
            r[20] = 0;
            r
        };
        assert!(!pings.take_reply("a", &reply(&packet::build_ping4(me, peer, 0x6d6d, 1, b"somebody else's ping"))));
        assert_eq!(pings.latency("a", peer), None);
        assert!(pings.take_reply("a", &reply(&out)));
        assert!(pings.latency("a", peer).unwrap() < Duration::from_secs(1));
        assert_eq!(pings.latency("b", peer), None, "the same address in another network");
    }
}
