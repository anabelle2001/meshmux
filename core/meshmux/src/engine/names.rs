//! The resolver: which names the engine answers, and how.

use std::net::{IpAddr, SocketAddrV6};

use super::{Action, Engine, Profile};
use crate::dns::{self, Answer};
use crate::packet::{self, PROTO_UDP};
use crate::profile::{Kind, Mode, Peer};

/// TTL of answers the resolver makes up itself.
const DNS_TTL: u32 = 30;

impl Profile {
    /// Whether the network may say what `name` (lower case) means. A device
    /// called `example.com` doesn't get to replace the real one.
    fn may_name(&self, name: &str) -> bool {
        let inside = |zone: &str| {
            let zone = zone.trim_matches('.').to_ascii_lowercase();
            !zone.is_empty() && name.strip_suffix(&zone).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        };
        self.net.domain.as_deref().is_some_and(inside) || self.config.kind.shared_zones().iter().copied().any(inside)
    }
}

impl Engine {
    /// Wraps an upstream resolver's reply for the client that asked.
    pub fn dns_reply(&self, client: SocketAddrV6, reply: &[u8]) -> Vec<u8> {
        packet::build_udp6(self.plan.dns_server(), 53, *client.ip(), client.port(), reply)
    }

    /// Answers a DNS query, or says to forward it (`None`).
    fn resolve(&self, name: &str, qtype: u16) -> Option<Answer> {
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        if let Some(answer) = self.resolve_qualified(&name, qtype) {
            return Some(answer);
        }
        self.resolve_on(&name)
    }

    fn resolve_qualified(&self, name: &str, _qtype: u16) -> Option<Answer> {
        let suffix = [Kind::NetBird, Kind::Tailscale]
            .into_iter()
            .map(Kind::qualified_suffix)
            .find(|s| name == *s || name.ends_with(&format!(".{s}")))?;
        // From here on the name is ours: never leak it upstream.
        for p in self.profiles.iter().filter(|p| p.active()) {
            if p.config.kind.qualified_suffix() != suffix {
                continue;
            }
            let zone = format!("{}.{}", p.config.label, suffix);
            if name == zone {
                return Some(Answer::Addrs(Vec::new()));
            }
            let Some(host) = name.strip_suffix(&format!(".{zone}")) else { continue };
            let peer = p.net.peers.iter().find(|peer| p.net.short_name(peer).eq_ignore_ascii_case(host));
            return Some(match peer.and_then(|peer| peer.v4) {
                Some(v4) => Answer::Addrs(vec![IpAddr::V6(self.plan.synthesize(p.config.slot, v4))]),
                None => Answer::NxDomain,
            });
        }
        if name == suffix {
            return Some(Answer::Addrs(Vec::new()));
        }
        Some(Answer::NxDomain)
    }

    fn resolve_on(&self, name: &str) -> Option<Answer> {
        let named = |peer: &&Peer| peer.name.trim_end_matches('.').eq_ignore_ascii_case(name);
        let on = || self.profiles.iter().filter(|p| p.config.mode == Mode::On && p.may_name(name));
        if let Some(peer) = on().find_map(|p| p.native_peers().find(named)) {
            let addrs = peer.v4.map(IpAddr::V4).into_iter().chain(peer.v6.map(IpAddr::V6)).collect();
            return Some(Answer::Addrs(addrs));
        }
        // A device the user made Qualified keeps its own name too, unless
        // another network uses that name.
        if let Some((p, peer)) = on().find_map(|p| p.net.peers.iter().find(named).map(|peer| (p, peer))) {
            let addr = peer.v4.map(|v4| IpAddr::V6(self.plan.synthesize(p.config.slot, v4)));
            return Some(Answer::Addrs(addr.into_iter().collect()));
        }
        None // not a known peer: the zone may also hold public names, so ask upstream
    }

    pub(super) fn handle_dns(&self, pkt: &[u8], info: &packet::IpInfo) -> Option<Action> {
        let IpAddr::V6(client_ip) = info.src else { return None };
        if info.proto != PROTO_UDP || info.fragment.is_some() {
            return None;
        }
        let udp = &pkt[info.payload_offset..];
        if udp.len() < 8 || u16::from_be_bytes([udp[2], udp[3]]) != 53 {
            return None;
        }
        let client_port = u16::from_be_bytes([udp[0], udp[1]]);
        let udp_len = usize::from(u16::from_be_bytes([udp[4], udp[5]])).clamp(8, udp.len());
        let msg = &udp[8..udp_len];
        let client = SocketAddrV6::new(client_ip, client_port, 0, 0);
        let Some(query) = dns::parse_query(msg) else {
            return dns::refuse(msg).map(|reply| Action::ToTun(self.dns_reply(client, &reply)));
        };
        match self.resolve(&query.name, query.qtype) {
            Some(answer) => {
                let reply = dns::build_response(msg, &query, &answer, DNS_TTL);
                Some(Action::ToTun(self.dns_reply(client, &reply)))
            }
            None => Some(Action::ForwardDns { query: msg.to_vec(), client }),
        }
    }
}
