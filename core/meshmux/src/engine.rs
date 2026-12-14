//! The packet router. Pure state machine: packets in, [`Action`]s out. No I/O.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddrV6};

use crate::addr::{AddressPlan, Prefix};
use crate::dns::{self, Answer};
use crate::packet::{self, PROTO_UDP};
use crate::profile::{valid_label, Kind, Mode, NetworkState, ProfileConfig};
use crate::siit;
use crate::snat::SourceNat;

/// TTL of answers the resolver makes up itself.
const DNS_TTL: u32 = 30;

/// Something the host must do with a packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Hand to the backend of this profile.
    ToNetwork { profile: String, packet: Vec<u8> },
    /// Write to the TUN device.
    ToTun(Vec<u8>),
    /// Send `query` to an upstream resolver and pass the reply to
    /// [`Engine::dns_reply`] with the same `client`.
    ForwardDns { query: Vec<u8>, client: SocketAddrV6 },
}

/// An address the host should put on the TUN device, with its prefix length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct InterfaceAddress {
    pub addr: IpAddr,
    pub prefix_len: u8,
}

/// How the host should configure the TUN device. When this changes, the host
/// has to rebuild the device (Android can't edit a VPN's routes in place).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct VpnConfig {
    pub mtu: u16,
    pub addresses: Vec<InterfaceAddress>,
    pub routes: Vec<Prefix>,
    pub dns_servers: Vec<IpAddr>,
}

/// Two On profiles claim the same thing. The earlier profile wins.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Conflict {
    pub winner: String,
    pub loser: String,
    pub reason: ConflictReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(tag = "kind", rename_all = "snake_case"))]
pub enum ConflictReason {
    /// Both route an overlapping network. Peers are still matched by exact
    /// address first, so this only matters for addresses neither knows.
    Prefix { winner: Prefix, loser: Prefix },
    /// Peers in both networks use the same addresses. Only the winner's are
    /// reachable.
    PeerAddresses { addrs: Vec<IpAddr> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    DuplicateId(String),
    DuplicateSlot(u16),
    DuplicateLabel(String),
    InvalidLabel(String),
    ReservedSlot,
}

struct Profile {
    config: ProfileConfig,
    net: NetworkState,
}

impl Profile {
    fn active(&self) -> bool {
        self.config.mode != Mode::Off
    }
}

pub struct Engine {
    plan: AddressPlan,
    mtu: u16,
    /// In priority order: earlier profiles win conflicts.
    profiles: Vec<Profile>,
    /// Route `2000::/128` into the tunnel. Android's resolver drops AAAA
    /// answers unless it thinks the device has IPv6 internet, which it checks
    /// by looking for a route to `2000::`. Qualified mode only hands out AAAA
    /// records, so without this it breaks on IPv4-only networks.
    pub aaaa_hint_route: bool,
    snat: SourceNat,
}

impl Engine {
    pub fn new(plan: AddressPlan, mtu: u16) -> Self {
        Self { plan, mtu, profiles: Vec::new(), aaaa_hint_route: true, snat: SourceNat::default() }
    }

    pub fn plan(&self) -> &AddressPlan {
        &self.plan
    }

    /// Replaces the profile list. Network state is kept for profiles whose id
    /// is still present.
    pub fn set_profiles(&mut self, configs: Vec<ProfileConfig>) -> Result<(), ConfigError> {
        let mut ids = HashSet::new();
        let mut slots = HashSet::new();
        let mut labels = HashSet::new();
        for c in &configs {
            if !ids.insert(c.id.as_str()) {
                return Err(ConfigError::DuplicateId(c.id.clone()));
            }
            if c.slot == 0 {
                return Err(ConfigError::ReservedSlot);
            }
            if !slots.insert(c.slot) {
                return Err(ConfigError::DuplicateSlot(c.slot));
            }
            if !valid_label(&c.label) {
                return Err(ConfigError::InvalidLabel(c.label.clone()));
            }
            if !labels.insert((c.kind, c.label.as_str())) {
                return Err(ConfigError::DuplicateLabel(c.label.clone()));
            }
        }
        for p in &self.profiles {
            if !configs.iter().any(|c| c.id == p.config.id && c.mode == Mode::On) {
                self.snat.forget(&p.config.id);
            }
        }
        let mut old: Vec<Profile> = std::mem::take(&mut self.profiles);
        self.profiles = configs
            .into_iter()
            .map(|config| {
                let net = old
                    .iter_mut()
                    .find(|p| p.config.id == config.id)
                    .map(|p| std::mem::take(&mut p.net))
                    .unwrap_or_default();
                Profile { config, net }
            })
            .collect();
        Ok(())
    }

    pub fn profiles(&self) -> impl Iterator<Item = &ProfileConfig> {
        self.profiles.iter().map(|p| &p.config)
    }

    /// The last state a profile's backend reported.
    pub fn network(&self, id: &str) -> Option<&NetworkState> {
        self.profiles.iter().find(|p| p.config.id == id).map(|p| &p.net)
    }

    /// Records what a backend reports. Unknown ids are ignored.
    pub fn update_network(&mut self, id: &str, net: NetworkState) {
        if let Some(p) = self.profiles.iter_mut().find(|p| p.config.id == id) {
            p.net = net;
        }
    }

    /// Routes a packet the device sent into the tunnel.
    pub fn handle_tun_packet(&self, pkt: &[u8]) -> Option<Action> {
        let info = packet::parse(pkt)?;
        match info.dst {
            IpAddr::V6(dst) => {
                if dst == self.plan.dns_server() {
                    return self.handle_dns(pkt, &info);
                }
                if let Some((slot, peer_v4)) = self.plan.split(dst) {
                    let p = self.profiles.iter().find(|p| p.config.slot == slot)?;
                    if p.config.mode != Mode::Qualified {
                        return None;
                    }
                    let me = p.net.self_v4?;
                    let out = siit::v6_to_v4(pkt, me, peer_v4, Some(self.mtu - 40))?;
                    return Some(Action::ToNetwork { profile: p.config.id.clone(), packet: out });
                }
                self.on_owner(IpAddr::V6(dst)).map(|p| self.forward(p, pkt))
            }
            IpAddr::V4(dst) => self.on_owner(IpAddr::V4(dst)).map(|p| self.forward(p, pkt)),
        }
    }

    /// Routes a packet a backend received from its network.
    pub fn handle_network_packet(&self, id: &str, pkt: &[u8]) -> Option<Action> {
        let p = self.profiles.iter().find(|p| p.config.id == id)?;
        match p.config.mode {
            Mode::Off => None,
            Mode::On => Some(Action::ToTun(self.snat.inbound(id, pkt).unwrap_or_else(|| pkt.to_vec()))),
            Mode::Qualified => {
                let info = packet::parse(pkt)?;
                let (IpAddr::V4(src), IpAddr::V4(dst)) = (info.src, info.dst) else {
                    return None; // the profile's own IPv6 overlay isn't exposed
                };
                let slot = p.config.slot;
                let out = siit::v4_to_v6(
                    pkt,
                    self.plan.synthesize(slot, src),
                    self.plan.synthesize(slot, dst),
                    Some(self.mtu - 60),
                )?;
                Some(Action::ToTun(out))
            }
        }
    }

    /// Wraps an upstream resolver's reply for the client that asked.
    pub fn dns_reply(&self, client: SocketAddrV6, reply: &[u8]) -> Vec<u8> {
        packet::build_udp6(self.plan.dns_server(), 53, *client.ip(), client.port(), reply)
    }

    /// Answers a DNS query, or says to forward it (`None`).
    pub fn resolve(&self, name: &str, qtype: u16) -> Option<Answer> {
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
        for p in self.profiles.iter().filter(|p| p.config.mode == Mode::Qualified) {
            if p.config.kind.qualified_suffix() != suffix {
                continue;
            }
            let zone = format!("{}.{}", p.config.label, suffix);
            if name == zone {
                return Some(Answer::Addrs(Vec::new()));
            }
            let Some(host) = name.strip_suffix(&format!(".{zone}")) else { continue };
            let peer = p.net.peers.iter().find(|peer| p.net.short_name(peer) == host);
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
        for p in self.profiles.iter().filter(|p| p.config.mode == Mode::On) {
            let Some(domain) = p.net.domain.as_deref() else { continue };
            if !(name == domain || name.ends_with(&format!(".{domain}"))) {
                continue;
            }
            if let Some(peer) = p.net.peers.iter().find(|peer| peer.name.trim_end_matches('.') == name) {
                let addrs = peer.v4.map(IpAddr::V4).into_iter().chain(peer.v6.map(IpAddr::V6)).collect();
                return Some(Answer::Addrs(addrs));
            }
        }
        None // not a known peer: the zone may also hold public names, so ask upstream
    }

    fn handle_dns(&self, pkt: &[u8], info: &packet::IpInfo) -> Option<Action> {
        let IpAddr::V6(client_ip) = info.src else { return None };
        if info.proto != PROTO_UDP {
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
            return Some(Action::ForwardDns { query: msg.to_vec(), client });
        };
        match self.resolve(&query.name, query.qtype) {
            Some(answer) => {
                let reply = dns::build_response(msg, &query, &answer, DNS_TTL);
                Some(Action::ToTun(self.dns_reply(client, &reply)))
            }
            None => Some(Action::ForwardDns { query: msg.to_vec(), client }),
        }
    }

    /// Sends a packet to an On profile, fixing its source address if the OS
    /// picked another profile's (see [`snat`](crate::snat)).
    fn forward(&self, p: &Profile, pkt: &[u8]) -> Action {
        let own = if pkt[0] >> 4 == 4 { p.net.self_v4.map(IpAddr::V4) } else { p.net.self_v6.map(IpAddr::V6) };
        let packet = own
            .and_then(|own| self.snat.outbound(&p.config.id, pkt, own))
            .unwrap_or_else(|| pkt.to_vec());
        Action::ToNetwork { profile: p.config.id.clone(), packet }
    }

    /// Which On profile an address belongs to: an exact peer match first, then
    /// the most specific routed prefix. Ties go to the earlier profile.
    fn on_owner(&self, ip: IpAddr) -> Option<&Profile> {
        let on = || self.profiles.iter().filter(|p| p.config.mode == Mode::On);
        if let Some(p) = on().find(|p| p.net.peers.iter().any(|peer| peer.has_addr(ip))) {
            return Some(p);
        }
        let mut best: Option<(&Profile, u8)> = None;
        for p in on() {
            for prefix in p.net.prefixes.iter().filter(|pre| pre.contains(ip)) {
                if best.map_or(true, |(_, len)| prefix.prefix_len() > len) {
                    best = Some((p, prefix.prefix_len()));
                }
            }
        }
        best.map(|(p, _)| p)
    }

    /// What the TUN device should look like right now.
    pub fn vpn_config(&self) -> VpnConfig {
        let mut addresses = vec![InterfaceAddress { addr: IpAddr::V6(self.plan.host_address()), prefix_len: 64 }];
        let mut routes = vec![self.plan.prefix()];
        if self.aaaa_hint_route {
            routes.push(Prefix::host(IpAddr::V6(Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0))));
        }
        for p in self.profiles.iter().filter(|p| p.active()) {
            match p.config.mode {
                Mode::Qualified => {
                    if let Some(v4) = p.net.self_v4 {
                        let addr = IpAddr::V6(self.plan.synthesize(p.config.slot, v4));
                        addresses.push(InterfaceAddress { addr, prefix_len: 64 });
                    }
                }
                Mode::On => {
                    for addr in p.net.self_v4.map(IpAddr::V4).into_iter().chain(p.net.self_v6.map(IpAddr::V6)) {
                        let prefix_len = if addr.is_ipv4() { 32 } else { 128 };
                        let a = InterfaceAddress { addr, prefix_len };
                        if !addresses.contains(&a) {
                            addresses.push(a);
                        }
                    }
                    for prefix in &p.net.prefixes {
                        if !routes.contains(prefix) {
                            routes.push(*prefix);
                        }
                    }
                }
                Mode::Off => {}
            }
        }
        VpnConfig { mtu: self.mtu, addresses, routes, dns_servers: vec![IpAddr::V6(self.plan.dns_server())] }
    }

    /// Overlaps between On profiles, for the UI to warn about.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let on: Vec<&Profile> = self.profiles.iter().filter(|p| p.config.mode == Mode::On).collect();
        let mut out = Vec::new();
        for (i, a) in on.iter().enumerate() {
            for b in &on[i + 1..] {
                let mut push = |reason| {
                    out.push(Conflict { winner: a.config.id.clone(), loser: b.config.id.clone(), reason })
                };
                for pa in &a.net.prefixes {
                    for pb in b.net.prefixes.iter().filter(|pb| pa.overlaps(pb)) {
                        push(ConflictReason::Prefix { winner: *pa, loser: *pb });
                    }
                }
                let mut addrs = Vec::new();
                for peer in &b.net.peers {
                    for addr in peer.v4.map(IpAddr::V4).into_iter().chain(peer.v6.map(IpAddr::V6)) {
                        if a.net.peers.iter().any(|pa| pa.has_addr(addr)) && !addrs.contains(&addr) {
                            addrs.push(addr);
                        }
                    }
                }
                if !addrs.is_empty() {
                    addrs.sort();
                    push(ConflictReason::PeerAddresses { addrs });
                }
            }
        }
        out
    }

    /// The profile's own address as the device sees it, for display.
    pub fn display_address(&self, id: &str) -> Option<IpAddr> {
        let p = self.profiles.iter().find(|p| p.config.id == id)?;
        match p.config.mode {
            Mode::Off => None,
            Mode::Qualified => p.net.self_v4.map(|v4| IpAddr::V6(self.plan.synthesize(p.config.slot, v4))),
            Mode::On => p.net.self_v4.map(IpAddr::V4).or(p.net.self_v6.map(IpAddr::V6)),
        }
    }
}

/// Convenience for tests and hosts: the IPv4 address embedded in a Qualified
/// address, if it is one.
pub fn embedded_v4(plan: &AddressPlan, addr: Ipv6Addr) -> Option<Ipv4Addr> {
    plan.split(addr).map(|(_, v4)| v4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dns::{build_query, parse_answers, TYPE_A, TYPE_AAAA};
    use crate::profile::Peer;
    use crate::siit::tests::{ping_v4, tcp_syn_v6};

    fn plan() -> AddressPlan {
        AddressPlan::new("fd12:3456:789a::".parse().unwrap()).unwrap()
    }

    fn profile(id: &str, kind: Kind, label: &str, mode: Mode, slot: u16) -> ProfileConfig {
        ProfileConfig { id: id.into(), kind, label: label.into(), mode, slot }
    }

    fn peer(name: &str, v4: &str) -> Peer {
        Peer { name: name.into(), v4: Some(v4.parse().unwrap()), v6: None }
    }

    /// Two NetBird Cloud accounts with clashing addresses, plus a tailnet.
    fn engine(modes: [Mode; 3]) -> Engine {
        let mut e = Engine::new(plan(), 1280);
        e.set_profiles(vec![
            profile("a", Kind::NetBird, "work", modes[0], 1),
            profile("b", Kind::NetBird, "home", modes[1], 2),
            profile("c", Kind::Tailscale, "home", modes[2], 3),
        ])
        .unwrap();
        let nb = |me: &str, laptop: &str| NetworkState {
            self_v4: Some(me.parse().unwrap()),
            domain: Some("netbird.cloud".into()),
            prefixes: vec!["100.108.0.0/16".parse().unwrap()],
            peers: vec![peer("laptop.netbird.cloud", laptop)],
            ..Default::default()
        };
        e.update_network("a", nb("100.108.0.1", "100.108.0.2"));
        e.update_network("b", nb("100.108.0.9", "100.108.0.2")); // same laptop address as "a"
        e.update_network(
            "c",
            NetworkState {
                self_v4: Some("100.90.0.1".parse().unwrap()),
                domain: Some("tail1234.ts.net".into()),
                prefixes: vec!["100.64.0.0/10".parse().unwrap()],
                peers: vec![peer("nas.tail1234.ts.net", "100.90.0.5")],
                ..Default::default()
            },
        );
        e
    }

    fn ask(e: &Engine, name: &str, qtype: u16) -> Action {
        let client: Ipv6Addr = "fd12:3456:789a::1".parse().unwrap();
        let pkt = packet::build_udp6(client, 5353, e.plan().dns_server(), 53, &build_query(1, name, qtype));
        e.handle_tun_packet(&pkt).unwrap()
    }

    fn answers(action: Action) -> (u16, Vec<IpAddr>) {
        let Action::ToTun(pkt) = action else { panic!("expected a local answer, got {action:?}") };
        parse_answers(&pkt[packet::IPV6_HEADER + 8..]).unwrap()
    }

    #[test]
    fn qualified_names_resolve_to_per_profile_addresses() {
        let e = engine([Mode::Qualified, Mode::Qualified, Mode::Qualified]);
        let (_, a) = answers(ask(&e, "laptop.work.netbird6", TYPE_AAAA));
        let (_, b) = answers(ask(&e, "laptop.home.netbird6", TYPE_AAAA));
        assert_eq!(a, vec!["fd12:3456:789a:1::100.108.0.2".parse::<IpAddr>().unwrap()]);
        assert_eq!(b, vec!["fd12:3456:789a:2::100.108.0.2".parse::<IpAddr>().unwrap()]);
        assert_eq!(answers(ask(&e, "nas.home.tailscale6", TYPE_AAAA)).1.len(), 1);
        assert_eq!(answers(ask(&e, "laptop.work.netbird6", TYPE_A)), (0, vec![]), "A is NODATA");
        assert_eq!(answers(ask(&e, "ghost.work.netbird6", TYPE_AAAA)).0, 3);
        assert_eq!(answers(ask(&e, "laptop.nope.netbird6", TYPE_AAAA)).0, 3);
    }

    #[test]
    fn other_names_are_forwarded() {
        let e = engine([Mode::Qualified, Mode::Qualified, Mode::Qualified]);
        assert!(matches!(ask(&e, "example.com", TYPE_A), Action::ForwardDns { .. }));
        // Qualified profiles don't answer their native zone.
        assert!(matches!(ask(&e, "laptop.netbird.cloud", TYPE_A), Action::ForwardDns { .. }));
    }

    #[test]
    fn on_mode_answers_native_names_first_profile_wins() {
        let e = engine([Mode::Off, Mode::On, Mode::On]);
        assert_eq!(answers(ask(&e, "laptop.netbird.cloud", TYPE_A)).1, vec!["100.108.0.2".parse::<IpAddr>().unwrap()]);
        assert_eq!(answers(ask(&e, "nas.tail1234.ts.net", TYPE_A)).1, vec!["100.90.0.5".parse::<IpAddr>().unwrap()]);
        assert!(matches!(ask(&e, "funnel.tail1234.ts.net", TYPE_A), Action::ForwardDns { .. }));
    }

    #[test]
    fn qualified_packets_are_translated_both_ways() {
        let e = engine([Mode::Qualified, Mode::Qualified, Mode::Off]);
        let me = e.plan().synthesize(2, "100.108.0.9".parse().unwrap());
        let laptop = e.plan().synthesize(2, "100.108.0.2".parse().unwrap());
        let Some(Action::ToNetwork { profile, packet: out }) = e.handle_tun_packet(&tcp_syn_v6(me, laptop)) else {
            panic!()
        };
        assert_eq!(profile, "b");
        let info = packet::parse(&out).unwrap();
        assert_eq!(info.src, "100.108.0.9".parse::<IpAddr>().unwrap());
        assert_eq!(info.dst, "100.108.0.2".parse::<IpAddr>().unwrap());

        let reply = ping_v4("100.108.0.2".parse().unwrap(), "100.108.0.9".parse().unwrap(), 0);
        let Some(Action::ToTun(v6)) = e.handle_network_packet("b", &reply) else { panic!() };
        let info = packet::parse(&v6).unwrap();
        assert_eq!((info.src, info.dst), (IpAddr::V6(laptop), IpAddr::V6(me)));
    }

    #[test]
    fn off_and_unknown_destinations_are_dropped() {
        let e = engine([Mode::Off, Mode::Qualified, Mode::Off]);
        let a = e.plan().synthesize(1, "100.108.0.2".parse().unwrap());
        assert_eq!(e.handle_tun_packet(&tcp_syn_v6(e.plan().host_address(), a)), None);
        let ping = ping_v4("100.90.0.1".parse().unwrap(), "100.90.0.5".parse().unwrap(), 8);
        assert_eq!(e.handle_tun_packet(&ping), None);
        assert_eq!(e.handle_network_packet("a", &ping), None);
    }

    #[test]
    fn on_mode_routes_by_peer_then_prefix() {
        let e = engine([Mode::Off, Mode::On, Mode::On]);
        let route = |dst: &str| match e.handle_tun_packet(&ping_v4("100.108.0.9".parse().unwrap(), dst.parse().unwrap(), 8)) {
            Some(Action::ToNetwork { profile, .. }) => profile,
            other => panic!("{other:?}"),
        };
        assert_eq!(route("100.90.0.5"), "c", "known tailscale peer");
        assert_eq!(route("100.108.0.2"), "b", "known netbird peer");
        assert_eq!(route("100.108.7.7"), "b", "/16 beats /10");
        assert_eq!(route("100.70.0.1"), "c", "only the /10 matches");
    }

    #[test]
    fn conflicts_between_on_profiles() {
        let e = engine([Mode::On, Mode::On, Mode::Off]);
        let c = e.conflicts();
        assert!(c.iter().all(|c| c.winner == "a" && c.loser == "b"));
        assert!(c.iter().any(|c| matches!(c.reason, ConflictReason::Prefix { .. })));
        assert!(c.iter().any(|c| c.reason == ConflictReason::PeerAddresses { addrs: vec!["100.108.0.2".parse().unwrap()] }));
        assert!(engine([Mode::Qualified, Mode::Qualified, Mode::On]).conflicts().is_empty());
    }

    #[test]
    fn vpn_config_lists_addresses_and_routes() {
        let cfg = engine([Mode::Qualified, Mode::Off, Mode::On]).vpn_config();
        let addrs: Vec<String> = cfg.addresses.iter().map(|a| format!("{}/{}", a.addr, a.prefix_len)).collect();
        assert_eq!(addrs, ["fd12:3456:789a::1/64", "fd12:3456:789a:1::646c:1/64", "100.90.0.1/32"]);
        let routes: Vec<String> = cfg.routes.iter().map(|r| r.to_string()).collect();
        assert_eq!(routes, ["fd12:3456:789a::/48", "2000::/128", "100.64.0.0/10"]);
        assert_eq!(cfg.dns_servers, vec!["fd12:3456:789a::53".parse::<IpAddr>().unwrap()]);
    }

    #[test]
    fn rejects_bad_profile_lists() {
        let mut e = Engine::new(plan(), 1280);
        let p = |id: &str, label: &str, slot| profile(id, Kind::NetBird, label, Mode::On, slot);
        assert_eq!(e.set_profiles(vec![p("a", "x", 1), p("a", "y", 2)]), Err(ConfigError::DuplicateId("a".into())));
        assert_eq!(e.set_profiles(vec![p("a", "x", 1), p("b", "y", 1)]), Err(ConfigError::DuplicateSlot(1)));
        assert_eq!(e.set_profiles(vec![p("a", "x", 1), p("b", "x", 2)]), Err(ConfigError::DuplicateLabel("x".into())));
        assert_eq!(e.set_profiles(vec![p("a", "X", 1)]), Err(ConfigError::InvalidLabel("X".into())));
        assert_eq!(e.set_profiles(vec![p("a", "x", 0)]), Err(ConfigError::ReservedSlot));
    }
}
