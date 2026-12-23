//! What front ends show: a snapshot of every profile and its devices.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use meshmux::runtime::Runtime;
use meshmux::{
    Account, Collision, Conflict, ConnectionInfo, Engine, ExitNode, InternetPolicy, Mode, OnBlocker, Peer, PeerOverride, ProfileConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::profile::{ExitChoice, ExitMode, ExitPolicy};

/// One device on a profile's network, and how to reach it from here.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Device {
    /// The network's own name for it; the key for overrides.
    pub id: String,
    /// Short name for display.
    pub name: String,
    /// `null` when the network can't tell.
    pub online: Option<bool>,
    pub relayed: Option<bool>,
    /// Name and addresses that work from here, given the profile's mode.
    pub dns: String,
    pub v4: Option<Ipv4Addr>,
    pub v6: Option<Ipv6Addr>,
    /// Its addresses inside its own network, whether or not they work here.
    pub network_v4: Option<Ipv4Addr>,
    pub network_v6: Option<Ipv6Addr>,
    /// Works in every mode but Off.
    pub qualified_name: String,
    pub qualified_v6: Option<Ipv6Addr>,
    /// Whether that is the only way to reach it, by mode or by override.
    pub qualified: bool,
    #[serde(rename = "override")]
    pub decision: Option<PeerOverride>,
    /// Round trip in milliseconds, if measured lately (see
    /// [`Controller::measure_latency`](crate::Controller::measure_latency)).
    pub latency_ms: Option<f64>,
    pub collisions: Vec<Collision>,
    /// Detailed transport, NAT traversal and crypto info when connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<ConnectionInfo>,
}

/// How a profile's client is doing.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    #[default]
    Off,
    Starting,
    /// Waits for the user, with a [`ProfileStatus::login_url`] if it has one.
    NeedsLogin,
    /// Signed in, but the network's admin has to let this device in first.
    NeedsApproval,
    Connected,
    /// Has no client at the moment, e.g. while signing out.
    Stopped,
    Error,
}

impl std::fmt::Display for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            Self::Off => "off",
            Self::Starting => "starting",
            Self::NeedsLogin => "needs login",
            Self::NeedsApproval => "needs approval",
            Self::Connected => "connected",
            Self::Stopped => "stopped",
            Self::Error => "error",
        })
    }
}

/// One profile and the network behind it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ProfileStatus {
    pub id: String,
    pub state: State,
    pub address: Option<IpAddr>,
    pub login_url: Option<String>,
    /// What the login page asks to compare, if the network uses codes.
    pub login_code: Option<String>,
    pub error: Option<String>,
    pub peers: usize,
    pub devices: Vec<Device>,
    pub exit_nodes: Vec<ExitNode>,
    pub account: Option<Account>,
    /// DNS zone of the network's own names, e.g. `netbird.cloud`.
    pub domain: Option<String>,
    /// Currently-On profiles that share addresses with this profile, blocking
    /// it from being turned fully On.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_blocked_by: Vec<OnBlocker>,
}

/// The chosen exit node, whether or not it is in use.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ExitStatus {
    #[serde(flatten)]
    pub choice: ExitChoice,
    /// For display, if the network is there to ask.
    pub name: Option<String>,
    /// Internet traffic is being sent into this network.
    pub active: bool,
    /// Internet traffic is held back until it can be.
    pub blocked: bool,
    /// The network still has this exit node.
    pub offered: bool,
}

/// Everything a front end shows (docs/jni.md).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub profiles: Vec<ProfileStatus>,
    pub conflicts: Vec<Conflict>,
    pub exit_node: Option<ExitStatus>,
    #[serde(default)]
    pub exit_policy: ExitPolicy,
}

impl ProfileStatus {
    pub(crate) fn new(id: &str, state: State) -> Self {
        Self { id: id.to_owned(), state, ..Default::default() }
    }

    /// A login page works once. Forget it when it has been used or may have.
    pub(crate) fn forget_login_page(&mut self) {
        self.login_url = None;
        self.login_code = None;
    }

    /// Takes in a backend's `state` or `login_url` event.
    pub(crate) fn apply_event(&mut self, event: &Value) {
        match event["type"].as_str() {
            Some("state") => {
                let state = State::deserialize(&event["state"]).unwrap_or(State::Error);
                self.set_state(state, event["error"].as_str());
            }
            Some("login_url") => {
                self.login_url = event["url"].as_str().filter(|u| !u.is_empty()).map(Into::into);
                self.login_code = event["code"].as_str().map(Into::into);
            }
            _ => {}
        }
    }

    pub(crate) fn set_state(&mut self, state: State, error: Option<&str>) {
        self.state = state;
        self.error = error.map(Into::into);
        if state != State::NeedsLogin {
            self.forget_login_page();
        }
    }
}

/// Puts the status together. `known` is what the controller keeps
/// about each profile; the rest comes from the engine.
pub(crate) fn status(
    rt: &Runtime,
    known: impl Fn(&str) -> Option<ProfileStatus>,
    exit_policy: ExitPolicy,
    active_exit: Option<ExitChoice>,
) -> Status {
    let e = rt.engine();
    let profiles: Vec<ProfileStatus> = e
        .profiles()
        .map(|p| {
            let mut st = known(&p.id).unwrap_or_default();
            st.id = p.id.clone();
            st.address = e.display_address(&p.id);
            st.on_blocked_by = e.on_blockers(&p.id);
            let Some(n) = e.network(&p.id) else { return st };
            st.peers = n.peers.len();
            st.domain = n.domain.clone();
            if p.mode != Mode::Off {
                let latency = |peer: &Peer| peer.v4.and_then(|v4| rt.latency(&p.id, v4));
                st.devices = n.peers.iter().map(|peer| device(&e, p, n.short_name(peer), peer, latency(peer))).collect();
                st.account = n.account.clone();
                st.exit_nodes = n.exit_nodes.clone();
            }
            st
        })
        .collect();
    let blocked = *e.internet_policy() != InternetPolicy::Split && !e.exit_active();
    let shown_choice = if exit_policy.mode == ExitMode::Disabled {
        None
    } else {
        active_exit
            .or_else(|| exit_policy.nodes.first().cloned())
            .or_else(|| blocked.then(|| ExitChoice { profile: String::new(), node: String::new() }))
    };
    let exit_node = shown_choice.map(|choice| {
        let node = e.network(&choice.profile).and_then(|n| n.exit_nodes.iter().find(|x| x.id == choice.node));
        ExitStatus { name: node.map(|n| n.name.clone()), active: e.exit_active(), blocked, offered: node.is_some(), choice }
    });
    Status { profiles, conflicts: e.conflicts(), exit_node, exit_policy }
}

fn device(e: &Engine, p: &ProfileConfig, short: &str, peer: &Peer, latency: Option<Duration>) -> Device {
    let qualified = e.peer_is_qualified(&p.id, peer);
    let qualified_name = format!("{short}.{}.{}", p.label, p.kind.qualified_suffix());
    let own_name = peer.name.trim_end_matches('.').to_owned();
    Device {
        id: peer.name.clone(),
        name: short.to_owned(),
        online: peer.online,
        relayed: peer.relayed,
        dns: if qualified { qualified_name.clone() } else { own_name },
        v4: peer.v4.filter(|_| !qualified),
        v6: if qualified { e.qualified_address(&p.id, peer) } else { peer.v6 },
        network_v4: peer.v4,
        network_v6: peer.v6,
        qualified_name,
        qualified_v6: e.qualified_address(&p.id, peer),
        qualified,
        latency_ms: latency.map(|d| (d.as_secs_f64() * 10_000.0).round() / 10.0),
        decision: p.overrides.get(&peer.name).copied(),
        collisions: e.collisions(&p.id, peer),
        connection: peer.connection.clone(),
    }
}

/// Counters for a "why doesn't it work" screen.
pub(crate) fn diagnostics(rt: &Runtime) -> Value {
    let s = &rt.stats;
    json!({
        "tun_packets": s.tun_packets.load(Relaxed),
        "dns_local": s.local.load(Relaxed),
        "dns_forwarded": s.forwarded.load(Relaxed),
        "dns_answered": s.answered.load(Relaxed),
        "dns_host_failed": s.host_failed.load(Relaxed),
        "dns_failed": s.failed.load(Relaxed),
        "dns_tcp": s.dns_tcp.load(Relaxed),
        "dns_last_error": *s.last_error.lock().unwrap(),
    })
}
