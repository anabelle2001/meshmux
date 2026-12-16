//! Telling the user where On profiles get in each other's way.

use std::net::IpAddr;

use super::{Engine, Profile};
use crate::addr::Prefix;
use crate::profile::{Mode, Peer, PeerOverride};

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

/// Another On profile's device with the same address as a given peer.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Collision {
    /// The other device's profile.
    pub profile: String,
    /// The other device's [`Peer::name`].
    pub peer: String,
    pub addrs: Vec<IpAddr>,
    /// Whether the shared addresses reach the other device, not this one.
    pub other_wins: bool,
}

impl Engine {
    /// Overlaps between On profiles, for the UI to warn about.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let on: Vec<&Profile> = self.profiles.iter().filter(|p| p.config.mode == Mode::On).collect();
        let mut out = Vec::new();
        for (i, a) in on.iter().enumerate() {
            for b in &on[i + 1..] {
                let mut push = |reason| out.push(Conflict { winner: a.config.id.clone(), loser: b.config.id.clone(), reason });
                for pa in &a.net.prefixes {
                    for pb in b.net.prefixes.iter().filter(|pb| pa.overlaps(pb)) {
                        push(ConflictReason::Prefix { winner: *pa, loser: *pb });
                    }
                }
                let mut addrs = Vec::new();
                let undecided = |p: &Profile, peer: &Peer| p.peer_override(peer) != Some(PeerOverride::Ignore);
                for peer in b.native_peers().filter(|peer| undecided(b, peer)) {
                    for addr in peer.v4.map(IpAddr::V4).into_iter().chain(peer.v6.map(IpAddr::V6)) {
                        if a.native_peers().any(|pa| pa.has_addr(addr) && undecided(a, pa)) && !addrs.contains(&addr) {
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

    /// Other On profiles' devices that share an address with this peer.
    /// Reported even if the user chose to ignore them (see
    /// [`ProfileConfig::overrides`](crate::ProfileConfig::overrides)).
    pub fn collisions(&self, id: &str, peer: &Peer) -> Vec<Collision> {
        let Some(at) = self.profiles.iter().position(|p| p.config.id == id) else { return Vec::new() };
        let me = &self.profiles[at];
        if me.config.mode != Mode::On || me.is_qualified(peer) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (i, p) in self.profiles.iter().enumerate().filter(|(i, _)| *i != at) {
            for other in p.native_peers() {
                let addrs: Vec<IpAddr> =
                    other.v4.map(IpAddr::V4).into_iter().chain(other.v6.map(IpAddr::V6)).filter(|a| peer.has_addr(*a)).collect();
                if !addrs.is_empty() {
                    out.push(Collision { profile: p.config.id.clone(), peer: other.name.clone(), addrs, other_wins: i < at });
                }
            }
        }
        out
    }
}
