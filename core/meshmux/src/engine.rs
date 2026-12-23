//! The packet router. Pure state machine: packets in, [`Action`]s out. No I/O.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddrV6};

use crate::addr::{AddressPlan, Prefix};
use crate::packet;
use crate::profile::{valid_label, Mode, NetworkState, Peer, PeerOverride, ProfileConfig};
use crate::siit;
use crate::snat::SourceNat;

mod conflicts;
mod names;

pub use conflicts::{Collision, Conflict, ConflictReason, OnBlocker};

/// The smallest MTU that IPv6 allows.
pub const MIN_MTU: u16 = 1280;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    DuplicateId(String),
    DuplicateSlot(u16),
    DuplicateLabel(String),
    InvalidLabel(String),
    ReservedSlot,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DuplicateId(id) => write!(f, "two profiles have the id {id:?}"),
            Self::DuplicateSlot(slot) => write!(f, "two profiles have the slot {slot}"),
            Self::DuplicateLabel(label) => write!(f, "two profiles of the same kind have the label {label:?}"),
            Self::InvalidLabel(label) => write!(f, "{label:?} isn't a valid label (lowercase letters, digits, '-')"),
            Self::ReservedSlot => write!(f, "slot 0 is reserved"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// What happens to traffic that no profile claims, i.e. to the internet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum InternetPolicy {
    /// It doesn't enter the tunnel and uses the device's normal connection.
    #[default]
    Split,
    /// It enters the tunnel and is dropped.
    Block,
    /// It goes out through an exit node, and is dropped until the profile is
    /// connected and its backend reports that very node to be in effect.
    /// Works in Qualified mode too: only the overlay's own addresses are
    /// translated.
    Exit {
        profile: String,
        /// [`ExitNode::id`](crate::ExitNode::id).
        node: String,
    },
}

struct Profile {
    config: ProfileConfig,
    net: NetworkState,
}

impl Profile {
    fn active(&self) -> bool {
        self.config.mode != Mode::Off
    }

    fn peer_override(&self, peer: &Peer) -> Option<PeerOverride> {
        self.config.overrides.get(&peer.name).copied()
    }

    /// Whether a peer is reached only through its Qualified address. (It also
    /// has one otherwise, next to its own.)
    fn is_qualified(&self, peer: &Peer) -> bool {
        match self.config.mode {
            Mode::Off => false,
            Mode::Qualified => true,
            Mode::On => self.peer_override(peer) == Some(PeerOverride::Qualified),
        }
    }

    /// Whether this is the own address of a peer that has to be reached
    /// through its Qualified one.
    fn owns_qualified(&self, ip: IpAddr) -> bool {
        self.net.peers.iter().any(|peer| peer.has_addr(ip) && self.is_qualified(peer))
    }

    /// The peers that use their own addresses on this device.
    fn native_peers(&self) -> impl Iterator<Item = &Peer> {
        self.net.peers.iter().filter(|p| self.config.mode == Mode::On && !self.is_qualified(p))
    }

    /// Whether an address is inside the overlay (not out on the internet).
    fn knows(&self, ip: IpAddr) -> bool {
        self.net.prefixes.iter().any(|p| p.contains(ip)) || self.net.peers.iter().any(|p| p.has_addr(ip))
    }
}

/// Destinations that never belong on the far side of an exit node.
fn stays_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.is_multicast() || a.is_broadcast() || a.is_link_local() || a.is_loopback() || a.is_unspecified(),
        IpAddr::V6(a) => a.is_multicast() || (a.segments()[0] & 0xffc0) == 0xfe80 || a.is_loopback() || a.is_unspecified(),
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
    internet: InternetPolicy,
}

impl Engine {
    /// `mtu` is the TUN device's; IPv6 needs at least [`MIN_MTU`], so a
    /// smaller one is raised to that.
    pub fn new(plan: AddressPlan, mtu: u16) -> Self {
        let mtu = mtu.max(MIN_MTU);
        Self { plan, mtu, profiles: Vec::new(), aaaa_hint_route: true, snat: SourceNat::default(), internet: InternetPolicy::Split }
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
            if !configs.iter().any(|c| c.id == p.config.id && c.mode == p.config.mode) {
                self.snat.forget(&p.config.id, |_| true);
            }
        }
        let mut old: Vec<Profile> = std::mem::take(&mut self.profiles);
        self.profiles = configs
            .into_iter()
            .map(|config| {
                let net = old.iter_mut().find(|p| p.config.id == config.id).map(|p| std::mem::take(&mut p.net)).unwrap_or_default();
                Profile { config, net }
            })
            .collect();
        Ok(())
    }

    pub fn set_internet_policy(&mut self, policy: InternetPolicy) {
        if self.internet != policy {
            // Connections to the internet end with a change of exit. Those
            // within its network go on.
            if let InternetPolicy::Exit { profile: old, .. } = &self.internet {
                if let Some(p) = self.profiles.iter().find(|p| p.config.id == *old) {
                    self.snat.forget(old, |remote| !p.knows(remote));
                }
            }
            self.internet = policy;
        }
    }

    pub fn internet_policy(&self) -> &InternetPolicy {
        &self.internet
    }

    /// The exit profile, if it is ready to carry traffic.
    fn exit_profile(&self) -> Option<&Profile> {
        let InternetPolicy::Exit { profile, node } = &self.internet else { return None };
        self.profiles.iter().find(|p| {
            p.config.id == *profile
                && p.active()
                && p.net.exit_node.as_ref() == Some(node)
                && (p.net.self_v4.is_some() || p.net.self_v6.is_some())
        })
    }

    /// Whether internet traffic currently goes through an exit node.
    pub fn exit_active(&self) -> bool {
        self.exit_profile().is_some()
    }

    pub fn profiles(&self) -> impl Iterator<Item = &ProfileConfig> {
        self.profiles.iter().map(|p| &p.config)
    }

    /// The last state a profile's backend reported.
    pub fn network(&self, id: &str) -> Option<&NetworkState> {
        self.profiles.iter().find(|p| p.config.id == id).map(|p| &p.net)
    }

    /// Records what a backend reports. Unknown ids are ignored. So are default
    /// routes among its prefixes: those are up to the [`InternetPolicy`].
    pub fn update_network(&mut self, id: &str, mut net: NetworkState) {
        net.prefixes.retain(|p| p.prefix_len() > 0);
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
                    // A network is no way out to the internet just because an
                    // address says so; that is what the policy is for.
                    if !p.active() || !p.knows(IpAddr::V4(peer_v4)) {
                        return None;
                    }
                    let me = p.net.self_v4?;
                    let out = siit::v6_to_v4(pkt, me, peer_v4, Some(self.max_mss()))?;
                    if let IpAddr::V6(src) = info.src {
                        self.snat.translated(&p.config.id, &out, src);
                    }
                    return Some(Action::ToNetwork { profile: p.config.id.clone(), packet: out });
                }
                if self.plan.prefix().contains(info.dst) {
                    return None;
                }
                self.route(info.dst, pkt)
            }
            IpAddr::V4(_) => self.route(info.dst, pkt),
        }
    }

    /// For translated connections, in either direction: what fits the TUN
    /// device as IPv6 (40 bytes) with a TCP header (20).
    fn max_mss(&self) -> u16 {
        self.mtu - 60
    }

    fn route(&self, dst: IpAddr, pkt: &[u8]) -> Option<Action> {
        if let Some(p) = self.on_owner(dst) {
            return Some(self.forward(p, pkt));
        }
        let p = self.exit_profile()?;
        let has_family = if dst.is_ipv4() { p.net.self_v4.is_some() } else { p.net.self_v6.is_some() };
        // An address inside a Qualified overlay isn't an internet address.
        (has_family && !stays_local(dst) && !p.knows(dst)).then(|| self.forward(p, pkt))
    }

    /// Routes a packet a backend received from its network.
    pub fn handle_network_packet(&self, id: &str, pkt: &[u8]) -> Option<Action> {
        let p = self.profiles.iter().find(|p| p.config.id == id && p.active())?;
        let info = packet::parse(pkt)?;
        let from_internet = matches!(&self.internet, InternetPolicy::Exit { profile, .. } if profile == id) && !p.knows(info.src);
        // What the application was talking from, if not our own address.
        let original = self.snat.original(id, pkt, &info);
        let reply_to = match original {
            Some(IpAddr::V6(a)) if info.src.is_ipv4() => Some(a),
            _ => None,
        };
        let translate = match p.config.mode {
            Mode::On => reply_to.is_some() || p.owns_qualified(info.src),
            _ => !from_internet,
        };
        if !translate {
            return Some(Action::ToTun(match original.filter(|a| a.is_ipv4() == info.dst.is_ipv4()) {
                Some(a) => SourceNat::restore(pkt, &info, a),
                None => pkt.to_vec(),
            }));
        }
        let (IpAddr::V4(src), IpAddr::V4(dst)) = (info.src, info.dst) else {
            return None; // the profile's own IPv6 overlay isn't exposed
        };
        let slot = p.config.slot;
        let reply_to = reply_to.unwrap_or_else(|| self.plan.synthesize(slot, dst));
        siit::v4_to_v6(pkt, self.plan.synthesize(slot, src), reply_to, Some(self.max_mss())).map(Action::ToTun)
    }

    /// Sends a packet to an On profile, fixing its source address if the OS
    /// picked another profile's (see [`snat`](crate::snat)).
    fn forward(&self, p: &Profile, pkt: &[u8]) -> Action {
        let own = if pkt[0] >> 4 == 4 { p.net.self_v4.map(IpAddr::V4) } else { p.net.self_v6.map(IpAddr::V6) };
        let packet = own.and_then(|own| self.snat.outbound(&p.config.id, pkt, own)).unwrap_or_else(|| pkt.to_vec());
        Action::ToNetwork { profile: p.config.id.clone(), packet }
    }

    /// Which On profile an address belongs to: an exact peer match first, then
    /// the most specific routed prefix. Ties go to the earlier profile.
    fn on_owner(&self, ip: IpAddr) -> Option<&Profile> {
        let on = || self.profiles.iter().filter(|p| p.config.mode == Mode::On);
        if let Some(p) = on().find(|p| p.native_peers().any(|peer| peer.has_addr(ip))) {
            return Some(p);
        }
        let mut best: Option<(&Profile, u8)> = None;
        // A device made Qualified gave its address up, also to nobody.
        for p in on().filter(|p| !p.owns_qualified(ip)) {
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
        let exit = self.exit_profile();
        for p in self.profiles.iter().filter(|p| p.active()) {
            if let Some(v4) = p.net.self_v4 {
                let addr = IpAddr::V6(self.plan.synthesize(p.config.slot, v4));
                addresses.push(InterfaceAddress { addr, prefix_len: 64 });
            }
            // The exit profile needs its real addresses even when Qualified:
            // internet traffic leaves with them.
            if p.config.mode == Mode::On || exit.is_some_and(|e| e.config.id == p.config.id) {
                for addr in p.net.self_v4.map(IpAddr::V4).into_iter().chain(p.net.self_v6.map(IpAddr::V6)) {
                    let prefix_len = if addr.is_ipv4() { 32 } else { 128 };
                    let a = InterfaceAddress { addr, prefix_len };
                    if !addresses.contains(&a) {
                        addresses.push(a);
                    }
                }
            }
            if p.config.mode == Mode::On {
                for prefix in &p.net.prefixes {
                    if !routes.contains(prefix) {
                        routes.push(*prefix);
                    }
                }
            }
        }
        if self.internet != InternetPolicy::Split {
            // Also while the exit isn't ready: until then this blocks. Both families, even if the exit only carries IPv4: otherwise
            // IPv6 would quietly go around it.
            for any in [IpAddr::V4(Ipv4Addr::UNSPECIFIED), IpAddr::V6(Ipv6Addr::UNSPECIFIED)] {
                routes.push(Prefix::new(any, 0).expect("0 is a valid length"));
            }
        }
        VpnConfig { mtu: self.mtu, addresses, routes, dns_servers: vec![IpAddr::V6(self.plan.dns_server())] }
    }

    /// The IPv6 address a peer has (or would have) when reached as Qualified.
    pub fn qualified_address(&self, id: &str, peer: &Peer) -> Option<Ipv6Addr> {
        let p = self.profiles.iter().find(|p| p.config.id == id)?;
        peer.v4.map(|v4| self.plan.synthesize(p.config.slot, v4))
    }

    /// Whether a peer is currently reached through its Qualified address.
    pub fn peer_is_qualified(&self, id: &str, peer: &Peer) -> bool {
        self.profiles.iter().any(|p| p.config.id == id && p.is_qualified(peer))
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

#[cfg(test)]
mod tests;
