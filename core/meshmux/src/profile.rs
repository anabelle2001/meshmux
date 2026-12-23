//! Profiles: one account on one overlay network, and how it's exposed.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::addr::Prefix;

/// Which overlay network a profile belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum Kind {
    NetBird,
    Tailscale,
}

impl Kind {
    /// The top-level DNS label for Qualified-mode names, e.g.
    /// `laptop.work.netbird6`.
    pub fn qualified_suffix(self) -> &'static str {
        match self {
            Kind::NetBird => "netbird6",
            Kind::Tailscale => "tailscale6",
        }
    }

    /// Zones that hold names of any account of this kind, next to each
    /// network's own: a tailnet can contain devices shared from another.
    pub(crate) fn shared_zones(self) -> &'static [&'static str] {
        match self {
            Kind::NetBird => &[],
            Kind::Tailscale => &["ts.net", "beta.tailscale.net"],
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            Kind::NetBird => "netbird",
            Kind::Tailscale => "tailscale",
        })
    }
}

/// How a profile is exposed to the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum Mode {
    /// Not connected.
    Off,
    /// Peers are reachable only as `<host>.<label>.<suffix>`, which resolves
    /// to an IPv6 address in the profile's own /64. Can't collide with
    /// anything, so any number of profiles can be Qualified at once.
    Qualified,
    /// The network's own IPv4/IPv6 addresses and DNS names, unchanged, next to
    /// the Qualified ones. If two
    /// On profiles claim the same address, the one listed first wins and the
    /// overlap is reported as a [`Conflict`](crate::engine::Conflict).
    On,
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            Mode::Off => "off",
            Mode::Qualified => "qualified",
            Mode::On => "on",
        })
    }
}

/// What the user decided about one device of an On profile whose address is
/// also used by another network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum PeerOverride {
    /// Reach this device as if its profile were Qualified. It gives up its
    /// own address, so the other network's device gets it.
    Qualified,
    /// Leave things as they are and stop warning.
    Ignore,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ProfileConfig {
    /// Stable identifier chosen by the host app.
    pub id: String,
    pub kind: Kind,
    /// DNS label used in Qualified names. Lower-case letters, digits and `-`.
    pub label: String,
    pub mode: Mode,
    /// Which /64 of the address plan the profile uses, `1..=0xffff`. Keep it
    /// stable so addresses don't change between runs.
    pub slot: u16,
    /// Per-device decisions, keyed by [`Peer::name`]. Only used in On mode.
    #[cfg_attr(feature = "serde", serde(default))]
    pub overrides: BTreeMap<String, PeerOverride>,
}

/// A way out to the internet that a network offers.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ExitNode {
    /// What the backend needs to select it. Opaque, and stable across runs.
    pub id: String,
    /// For display.
    pub name: String,
    /// Names of the peers that provide it; several for a redundant group.
    #[cfg_attr(feature = "serde", serde(default))]
    pub peers: Vec<String>,
}

/// Transport, NAT traversal and cryptography metadata for a peer connection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ConnectionInfo {
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub protocol: Option<String>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub crypto: Option<String>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub nat_traversal: Option<String>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub local_endpoint: Option<String>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub remote_endpoint: Option<String>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub relay: Option<String>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub local_ice_type: Option<String>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub remote_ice_type: Option<String>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub post_quantum: Option<bool>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub last_handshake: Option<i64>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub rx_bytes: Option<u64>,
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub tx_bytes: Option<u64>,
}

/// A device on the overlay network.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Peer {
    /// Fully-qualified name the network gives it, e.g. `laptop.netbird.cloud`
    /// or `laptop.tail1234.ts.net`.
    pub name: String,
    #[cfg_attr(feature = "serde", serde(default))]
    pub v4: Option<Ipv4Addr>,
    #[cfg_attr(feature = "serde", serde(default))]
    pub v6: Option<Ipv6Addr>,
    /// `None` when the network doesn't say, e.g. a NetBird peer whose
    /// connection is idle.
    #[cfg_attr(feature = "serde", serde(default))]
    pub online: Option<bool>,
    /// Whether traffic takes a detour through a relay server. `None` when
    /// there is no connection to the device.
    #[cfg_attr(feature = "serde", serde(default))]
    pub relayed: Option<bool>,
    /// Detailed connection metadata (hole punching, crypto, endpoints, relay).
    #[cfg_attr(feature = "serde", serde(default, skip_serializing_if = "Option::is_none"))]
    pub connection: Option<ConnectionInfo>,
}

impl Peer {
    pub fn has_addr(&self, ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(a) => self.v4 == Some(a),
            IpAddr::V6(a) => self.v6 == Some(a),
        }
    }
}

/// Whose device this is.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Account {
    /// Usually an email address, if known.
    #[cfg_attr(feature = "serde", serde(default))]
    pub name: Option<String>,
    /// Signed in through a browser rather than with a key.
    pub sso: bool,
}

/// What a connected backend reports about its network.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct NetworkState {
    pub self_v4: Option<Ipv4Addr>,
    pub self_v6: Option<Ipv6Addr>,
    /// The DNS zone peer names live in, e.g. `netbird.cloud` or
    /// `tail1234.ts.net`.
    pub domain: Option<String>,
    /// Networks routed to this backend in On mode, e.g. `100.64.0.0/10`.
    pub prefixes: Vec<Prefix>,
    pub peers: Vec<Peer>,
    pub exit_nodes: Vec<ExitNode>,
    /// [`ExitNode::id`] of the one in effect. It may lag behind the one the
    /// backend was asked to use.
    pub exit_node: Option<String>,
    pub account: Option<Account>,
}

impl NetworkState {
    /// A peer's name inside the zone: `laptop` for `laptop.netbird.cloud`.
    pub fn short_name<'a>(&self, peer: &'a Peer) -> &'a str {
        let name = peer.name.trim_end_matches('.');
        if let Some(domain) = self.domain.as_deref().map(|d| d.trim_matches('.')) {
            let split = name.len().checked_sub(domain.len() + 1).and_then(|at| name.split_at_checked(at));
            if let Some((host, zone)) = split {
                if zone.strip_prefix('.').is_some_and(|z| z.eq_ignore_ascii_case(domain)) {
                    return host;
                }
            }
        }
        name.split('.').next().unwrap_or(name)
    }
}

/// Checks that a label is usable as one DNS label.
pub fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_name_strips_zone() {
        let net = NetworkState { domain: Some("tail1234.ts.net".into()), ..Default::default() };
        let peer = Peer { name: "laptop.tail1234.ts.net.".into(), v4: None, v6: None, online: None, relayed: None, connection: None };
        assert_eq!(net.short_name(&peer), "laptop");
        let other = Peer { name: "nas.elsewhere".into(), v4: None, v6: None, online: None, relayed: None, connection: None };
        assert_eq!(net.short_name(&other), "nas");
        let net = NetworkState { domain: Some("Office.Example.".into()), ..Default::default() };
        let nested = Peer { name: "a.b.office.example".into(), ..other };
        assert_eq!(net.short_name(&nested), "a.b");
    }

    #[test]
    fn labels() {
        assert!(valid_label("work-2"));
        assert!(!valid_label("Work"));
        assert!(!valid_label("-x"));
        assert!(!valid_label("a.b"));
        assert!(!valid_label(""));
    }
}
