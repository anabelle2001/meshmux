//! What front ends show: a snapshot of every profile and its devices.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use meshmux::runtime::Runtime;
use meshmux::{Account, Collision, Engine, ExitNode, InternetPolicy, Mode, Peer, PeerOverride, ProfileConfig};
use serde::Serialize;
use serde_json::{json, Value};

use crate::profile::ExitChoice;

/// One device on a profile's network, and how to reach it from here.
#[derive(Serialize, Clone)]
pub(crate) struct Device {
    /// The network's own name for it; the key for overrides.
    id: String,
    /// Short name for display.
    name: String,
    /// `null` when the network can't tell.
    online: Option<bool>,
    relayed: Option<bool>,
    /// Name and addresses that work from here, given the profile's mode.
    dns: String,
    v4: Option<Ipv4Addr>,
    v6: Option<Ipv6Addr>,
    /// Its addresses inside its own network, whether or not they work here.
    network_v4: Option<Ipv4Addr>,
    network_v6: Option<Ipv6Addr>,
    /// Works in every mode but Off.
    qualified_name: String,
    qualified_v6: Option<Ipv6Addr>,
    /// Whether that is the only way to reach it, by mode or by override.
    qualified: bool,
    #[serde(rename = "override")]
    decision: Option<PeerOverride>,
    /// Round trip in milliseconds, if measured lately (see
    /// [`Controller::measure_latency`](crate::Controller::measure_latency)).
    latency_ms: Option<f64>,
    collisions: Vec<Collision>,
}

#[derive(Serialize, Clone, Default)]
pub(crate) struct ProfileStatus {
    pub id: String,
    pub state: String,
    address: Option<IpAddr>,
    pub login_url: Option<String>,
    /// What the login page asks to compare, if the network uses codes.
    pub login_code: Option<String>,
    pub error: Option<String>,
    peers: usize,
    devices: Vec<Device>,
    exit_nodes: Vec<ExitNode>,
    account: Option<Account>,
    /// DNS zone of the network's own names, e.g. `netbird.cloud`.
    domain: Option<String>,
}

impl ProfileStatus {
    pub fn new(id: &str, state: &str) -> Self {
        Self { id: id.to_owned(), state: state.to_owned(), ..Default::default() }
    }

    /// A login page works once. Forget it when it has been used or may have.
    pub fn forget_login_page(&mut self) {
        self.login_url = None;
        self.login_code = None;
    }

    /// Takes in a backend's `state` or `login_url` event.
    pub fn apply_event(&mut self, event: &Value) {
        match event["type"].as_str() {
            Some("state") => self.set_state(event["state"].as_str().unwrap_or("error"), event["error"].as_str()),
            Some("login_url") => {
                self.login_url = event["url"].as_str().filter(|u| !u.is_empty()).map(Into::into);
                self.login_code = event["code"].as_str().map(Into::into);
            }
            _ => {}
        }
    }

    pub fn set_state(&mut self, state: &str, error: Option<&str>) {
        self.state = state.to_owned();
        self.error = error.map(Into::into);
        if state == "connected" {
            self.forget_login_page();
        }
    }
}

/// The status document (docs/jni.md). `known` is what the controller keeps
/// about each profile; the rest comes from the engine.
pub(crate) fn status(rt: &Runtime, known: impl Fn(&str) -> Option<ProfileStatus>, exit: Option<ExitChoice>) -> Value {
    let e = rt.engine();
    let profiles: Vec<ProfileStatus> = e
        .profiles()
        .map(|p| {
            let mut st = known(&p.id).unwrap_or_default();
            st.id = p.id.clone();
            st.address = e.display_address(&p.id);
            let Some(n) = e.network(&p.id) else { return st };
            st.peers = n.peers.len();
            st.domain = n.domain.clone();
            if p.mode != Mode::Off {
                let latency = |peer: &Peer| peer.v4.and_then(|v4| rt.pings.latency(&p.id, v4));
                st.devices = n.peers.iter().map(|peer| device(&e, p, n.short_name(peer), peer, latency(peer))).collect();
                st.account = n.account.clone();
                st.exit_nodes = n.exit_nodes.clone();
            }
            st
        })
        .collect();
    let exit = exit.map(|c| {
        let node = e.network(&c.profile).and_then(|n| n.exit_nodes.iter().find(|x| x.id == c.node));
        json!({
            "profile": c.profile,
            "node": c.node,
            "name": node.map(|n| n.name.clone()),
            // Internet traffic is being sent into this network.
            "active": e.exit_active(),
            // Internet traffic is held back until it can be.
            "blocked": *e.internet_policy() != InternetPolicy::Split && !e.exit_active(),
            // The network still has this exit node.
            "offered": node.is_some(),
        })
    });
    json!({ "profiles": profiles, "conflicts": e.conflicts(), "exit_node": exit })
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
