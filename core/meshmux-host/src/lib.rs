//! App logic shared by every front end (Android via JNI, the Linux TUI):
//! profile bookkeeping, backend lifecycles, status, and change
//! notifications. Platform-free so it can be tested anywhere.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use meshmux::runtime::{Backend, Runtime};
use meshmux::{Account, AddressPlan, Collision, Conflict, Engine, ExitNode, Kind, Mode, NetworkState, Peer, PeerOverride, ProfileConfig, VpnConfig};
use meshmux_go::{EventSink, GoBackend};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Deserialize)]
pub struct Config {
    pub ula_prefix: String,
    #[serde(default = "default_mtu")]
    pub mtu: u16,
    pub state_dir: PathBuf,
}

fn default_mtu() -> u16 {
    1280
}

#[derive(Deserialize, Clone)]
pub struct ProfileSpec {
    pub id: String,
    pub kind: Kind,
    pub label: String,
    pub mode: Mode,
    pub slot: u16,
    #[serde(default)]
    pub backend: Value,
    /// See [`ProfileConfig::overrides`].
    #[serde(default)]
    pub overrides: BTreeMap<String, PeerOverride>,
}

/// The exit node for the whole device.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ExitChoice {
    /// Profile id.
    pub profile: String,
    /// [`ExitNode::id`] within that profile's network.
    pub node: String,
}

/// One device on a profile's network, and how to reach it from here.
#[derive(Serialize, Clone)]
struct Device {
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
    /// [`Controller::measure_latency`]).
    latency_ms: Option<f64>,
    collisions: Vec<Collision>,
}

#[derive(Serialize, Clone, Default)]
struct ProfileStatus {
    id: String,
    state: String,
    address: Option<IpAddr>,
    login_url: Option<String>,
    /// What the login page asks to compare, if the network uses codes.
    login_code: Option<String>,
    error: Option<String>,
    peers: usize,
    devices: Vec<Device>,
    exit_nodes: Vec<ExitNode>,
    account: Option<Account>,
    /// DNS zone of the network's own names, e.g. `netbird.cloud`.
    domain: Option<String>,
}

/// Starts the backends a profile needs. Tests replace it.
pub type BackendFactory =
    dyn Fn(&Arc<Runtime>, &str, &Value, Arc<dyn EventSink>) -> Result<Arc<dyn StartableBackend>, String> + Send + Sync;

pub trait StartableBackend: Backend {
    fn start(&self) -> Result<(), String>;
    /// See [`GoBackend::login`].
    fn login(&self) -> Result<(), String>;
    fn logout(&self) -> Result<(), String>;
    /// See [`GoBackend::set_exit_node`].
    fn set_exit_node(&self, id: &str) -> Result<(), String>;
}

impl StartableBackend for GoBackend {
    fn start(&self) -> Result<(), String> {
        GoBackend::start(self)
    }
    fn login(&self) -> Result<(), String> {
        GoBackend::login(self)
    }
    fn logout(&self) -> Result<(), String> {
        GoBackend::logout(self)
    }
    fn set_exit_node(&self, id: &str) -> Result<(), String> {
        GoBackend::set_exit_node(self, id)
    }
}

pub fn go_factory() -> Box<BackendFactory> {
    Box::new(|rt, id, cfg, sink| GoBackend::create(rt, id, cfg, sink).map(|b| b as Arc<dyn StartableBackend>))
}

struct Running {
    backend: Arc<dyn StartableBackend>,
    config: Value,
}

pub struct Controller {
    pub runtime: Arc<Runtime>,
    state_dir: PathBuf,
    factory: Box<BackendFactory>,
    notify: Box<dyn Fn(Value) + Send + Sync>,
    /// The latest profile list, by id.
    specs: Mutex<HashMap<String, ProfileSpec>>,
    running: Mutex<HashMap<String, Running>>,
    status: Mutex<HashMap<String, ProfileStatus>>,
    exit: Mutex<Option<ExitChoice>>,
    last_vpn: Mutex<VpnConfig>,
    last_conflicts: Mutex<Vec<Conflict>>,
    me: Weak<Controller>,
}

/// Forwards backend events to the controller without keeping it alive.
struct Sink(Weak<Controller>);

impl EventSink for Sink {
    fn backend_event(&self, profile: &str, event: &Value) {
        if let Some(c) = self.0.upgrade() {
            c.on_backend_event(profile, event);
        }
    }
    fn network_changed(&self, _profile: &str) {
        if let Some(c) = self.0.upgrade() {
            c.check_changes();
        }
    }
}

impl Controller {
    pub fn new(
        config: Config,
        factory: Box<BackendFactory>,
        notify: Box<dyn Fn(Value) + Send + Sync>,
    ) -> Result<Arc<Self>, String> {
        let prefix = config.ula_prefix.parse().map_err(|_| format!("bad ula_prefix {:?}", config.ula_prefix))?;
        let plan = AddressPlan::new(prefix)?;
        let engine = Engine::new(plan, config.mtu);
        let initial_vpn = engine.vpn_config();
        Ok(Arc::new_cyclic(|me| Self {
            runtime: Runtime::new(engine),
            state_dir: config.state_dir,
            factory,
            notify,
            specs: Mutex::default(),
            running: Mutex::default(),
            status: Mutex::default(),
            exit: Mutex::default(),
            last_vpn: Mutex::new(initial_vpn),
            last_conflicts: Mutex::default(),
            me: me.clone(),
        }))
    }

    /// Applies a new profile list and starts/stops backends to match.
    pub fn set_profiles(&self, specs: Vec<ProfileSpec>) -> Result<(), String> {
        let configs = specs
            .iter()
            .map(|s| ProfileConfig { id: s.id.clone(), kind: s.kind, label: s.label.clone(), mode: s.mode, slot: s.slot, overrides: s.overrides.clone() })
            .collect();
        self.runtime.engine_mut().set_profiles(configs).map_err(|e| format!("{e:?}"))?;
        *self.specs.lock().unwrap() = specs.iter().map(|s| (s.id.clone(), s.clone())).collect();

        let mut stopped = Vec::new();
        let mut to_start = Vec::new();
        {
            let mut running = self.running.lock().unwrap();
            let mut status = self.status.lock().unwrap();
            running.retain(|id, r| {
                let keep = specs.iter().any(|s| &s.id == id && s.mode != Mode::Off && self.backend_config(s) == r.config);
                if !keep {
                    stopped.push(id.clone());
                }
                keep
            });
            status.retain(|id, _| specs.iter().any(|s| &s.id == id));
            for s in &specs {
                let st = status.entry(s.id.clone()).or_insert_with(|| ProfileStatus { id: s.id.clone(), ..Default::default() });
                if s.mode == Mode::Off {
                    *st = ProfileStatus { id: s.id.clone(), state: "off".into(), ..Default::default() };
                } else if !running.contains_key(&s.id) {
                    to_start.push(s.clone());
                }
            }
        }
        for id in stopped {
            self.runtime.remove_backend(&id);
        }
        for s in to_start {
            self.start_backend(&s);
        }
        self.apply_exit();
        self.check_changes();
        Ok(())
    }

    /// Sends internet traffic through an exit node, or directly (`None`).
    /// The choice is kept while its profile is off or disconnected.
    pub fn set_exit_node(&self, choice: Option<ExitChoice>) -> Result<(), String> {
        let previous = std::mem::replace(&mut *self.exit.lock().unwrap(), choice.clone());
        let mut result = Ok(());
        for (id, b) in self.backends() {
            let wanted = choice.as_ref().filter(|c| c.profile == id);
            if wanted.is_some() || previous.as_ref().is_some_and(|c| c.profile == id) {
                result = result.and(b.set_exit_node(wanted.map_or("", |c| &c.node)));
            }
        }
        self.apply_exit();
        self.check_changes();
        result
    }

    fn backends(&self) -> Vec<(String, Arc<dyn StartableBackend>)> {
        self.running.lock().unwrap().iter().map(|(id, r)| (id.clone(), r.backend.clone())).collect()
    }

    /// Tells the engine which profile is the exit. While that profile waits
    /// for a login, traffic goes out directly: otherwise the browser couldn't
    /// reach the login page. In any other trouble it stays blocked rather
    /// than silently leaving another way.
    fn apply_exit(&self) {
        let profile = self.exit.lock().unwrap().as_ref().map(|c| c.profile.clone());
        let usable = profile.filter(|id| {
            self.running.lock().unwrap().contains_key(id)
                && self.status.lock().unwrap().get(id).is_some_and(|s| s.state != "needs_login")
        });
        self.runtime.engine_mut().set_exit(usable);
    }

    fn backend_config(&self, s: &ProfileSpec) -> Value {
        let mut cfg = match &s.backend {
            Value::Object(m) => Value::Object(m.clone()),
            _ => json!({}),
        };
        cfg["kind"] = json!(match s.kind {
            Kind::NetBird => "netbird",
            Kind::Tailscale => "tailscale",
        });
        cfg["state_dir"] = json!(self.state_dir.join(&s.id));
        cfg
    }

    fn start_backend(&self, s: &ProfileSpec) {
        let cfg = self.backend_config(s);
        let result = std::fs::create_dir_all(self.state_dir.join(&s.id))
            .map_err(|e| format!("creating state dir: {e}"))
            .and_then(|_| (self.factory)(&self.runtime, &s.id, &cfg, Arc::new(Sink(self.me.clone()))));
        match result {
            Ok(backend) => {
                self.runtime.set_backend(&s.id, backend.clone());
                self.running.lock().unwrap().insert(s.id.clone(), Running { backend: backend.clone(), config: cfg });
                self.set_state(&s.id, "starting", None);
                // Also when there is none: the client may remember an old one.
                let node = self.exit.lock().unwrap().as_ref().filter(|c| c.profile == s.id).map_or(String::new(), |c| c.node.clone());
                if let Err(e) = backend.set_exit_node(&node) {
                    self.set_state(&s.id, "error", Some(e));
                }
                if let Err(e) = backend.start() {
                    self.set_state(&s.id, "error", Some(e));
                }
            }
            Err(e) => self.set_state(&s.id, "error", Some(e)),
        }
    }

    fn set_state(&self, id: &str, state: &str, error: Option<String>) {
        if let Some(st) = self.status.lock().unwrap().get_mut(id) {
            st.state = state.into();
            st.error = error.clone();
            if state == "connected" {
                st.login_url = None;
                st.login_code = None;
            }
        }
        let mut event = json!({ "type": "state", "state": state });
        if let Some(e) = error {
            event["error"] = json!(e);
        }
        (self.notify)(json!({ "type": "profile", "id": id, "event": event }));
    }

    fn on_backend_event(&self, profile: &str, event: &Value) {
        if !self.running.lock().unwrap().contains_key(profile) {
            return; // the last words of a client that was just turned off
        }
        {
            let mut status = self.status.lock().unwrap();
            let Some(st) = status.get_mut(profile) else { return };
            match event["type"].as_str() {
                Some("state") => {
                    st.state = event["state"].as_str().unwrap_or("error").into();
                    st.error = event["error"].as_str().map(Into::into);
                    if st.state == "connected" {
                        st.login_url = None;
                        st.login_code = None;
                    }
                }
                Some("login_url") => {
                    st.login_url = event["url"].as_str().filter(|u| !u.is_empty()).map(Into::into);
                    st.login_code = event["code"].as_str().map(Into::into);
                }
                _ => {}
            }
        }
        self.apply_exit();
        self.check_changes();
        (self.notify)(json!({ "type": "profile", "id": profile, "event": event }));
    }

    /// Emits `vpn_config_changed` / `conflicts_changed` if they changed.
    pub fn check_changes(&self) {
        let (vpn, conflicts) = {
            let e = self.runtime.engine();
            (e.vpn_config(), e.conflicts())
        };
        let vpn_changed = {
            let mut last = self.last_vpn.lock().unwrap();
            std::mem::replace(&mut *last, vpn.clone()) != vpn
        };
        let conflicts_changed = {
            let mut last = self.last_conflicts.lock().unwrap();
            std::mem::replace(&mut *last, conflicts.clone()) != conflicts
        };
        if vpn_changed {
            (self.notify)(json!({ "type": "vpn_config_changed" }));
        }
        if conflicts_changed {
            (self.notify)(json!({ "type": "conflicts_changed" }));
        }
    }

    pub fn vpn_config(&self) -> VpnConfig {
        self.runtime.engine().vpn_config()
    }

    pub fn set_upstream_dns(&self, servers: &[String]) {
        let parsed = servers
            .iter()
            .filter_map(|s| {
                s.parse::<SocketAddr>().ok().or_else(|| s.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, 53)))
            })
            .collect();
        self.runtime.set_upstream_dns(parsed);
    }

    /// The user wants to log in to a profile now. A `login_url` event with
    /// `"requested": true` follows; open that page, not an earlier one.
    pub fn login(&self, id: &str) -> Result<(), String> {
        let backend = self.running.lock().unwrap().get(id).map(|r| r.backend.clone()).ok_or("the profile is off")?;
        {
            let mut status = self.status.lock().unwrap();
            let Some(st) = status.get_mut(id) else { return Ok(()) };
            if st.state == "connected" {
                return Ok(());
            }
            // The old page may be used up; don't offer it any more.
            st.login_url = None;
            st.login_code = None;
        }
        backend.login()
    }

    pub fn logout(&self, id: &str) -> Result<(), String> {
        let backend = self.running.lock().unwrap().get(id).map(|r| r.backend.clone());
        match backend {
            Some(b) => b.logout(),
            None => Ok(()),
        }
    }

    /// Logs a profile out and deletes its state, in the background: an
    /// unreachable server can hold up a logout for a while. Call before
    /// removing it from the profile list.
    pub fn forget(&self, id: &str) {
        let backend = self.running.lock().unwrap().get(id).map(|r| r.backend.clone());
        let dir = self.state_dir.join(id);
        std::thread::spawn(move || {
            if let Some(b) = backend {
                let _ = b.logout(); // the local identity goes either way
            }
            let _ = std::fs::remove_dir_all(dir);
        });
    }

    /// Logs a profile out but keeps it, in the background: it starts over
    /// with no identity, so it needs a login again (or uses its key, if it
    /// has one). Works on a profile that is off too.
    pub fn sign_out(&self, id: &str) {
        let Some(me) = self.me.upgrade() else { return };
        let Some(spec) = self.specs.lock().unwrap().get(id).cloned() else { return };
        let old = self.running.lock().unwrap().get(id).map(|r| r.backend.clone());
        if old.is_some() {
            self.set_state(id, "stopped", None);
        }
        std::thread::spawn(move || {
            let id = spec.id.as_str();
            let dir = me.state_dir.join(id);
            let backend = match &old {
                Some(b) => Some(b.clone()),
                // One that isn't started, just to tell the server.
                None if dir.exists() => (me.factory)(&me.runtime, id, &me.backend_config(&spec), Arc::new(Sink(Weak::new()))).ok(),
                None => None,
            };
            if let Some(b) = backend {
                let _ = b.logout(); // the local identity goes either way
            }
            let _ = std::fs::remove_dir_all(dir);
            let Some(old) = old else { return };
            {
                let mut running = me.running.lock().unwrap();
                // Turned off or replaced meanwhile: that's taken care of.
                if !running.get(id).is_some_and(|r| Arc::ptr_eq(&r.backend, &old)) {
                    return;
                }
                running.remove(id);
            }
            me.runtime.remove_backend(id);
            me.runtime.engine_mut().update_network(id, NetworkState::default());
            let spec = me.specs.lock().unwrap().get(id).cloned();
            if let Some(spec) = spec.filter(|s| s.mode != Mode::Off) {
                me.start_backend(&spec);
            }
            me.apply_exit();
            me.check_changes();
        });
    }

    pub fn status(&self) -> Value {
        let e = self.runtime.engine();
        let status = self.status.lock().unwrap();
        let profiles: Vec<ProfileStatus> = e
            .profiles()
            .map(|p| {
                let mut st = status.get(&p.id).cloned().unwrap_or_default();
                st.id = p.id.clone();
                st.address = e.display_address(&p.id);
                st.peers = e.network(&p.id).map_or(0, |n| n.peers.len());
                st.domain = e.network(&p.id).and_then(|n| n.domain.clone());
                if let Some(n) = e.network(&p.id).filter(|_| p.mode != Mode::Off) {
                    let latency = |peer: &Peer| peer.v4.and_then(|v4| self.runtime.pings.latency(&p.id, v4));
                    st.devices = n.peers.iter().map(|peer| device(&e, p, n.short_name(peer), peer, latency(peer))).collect();
                    st.account = n.account.clone();
                    st.exit_nodes = n.exit_nodes.clone();
                }
                st
            })
            .collect();
        let exit = self.exit.lock().unwrap().as_ref().map(|c| {
            let node = e.network(&c.profile).and_then(|n| n.exit_nodes.iter().find(|x| x.id == c.node));
            json!({
                "profile": c.profile,
                "node": c.node,
                "name": node.map(|n| n.name.clone()),
                // Internet traffic is being sent into this network.
                "active": e.exit_active(),
                // The network still has this exit node.
                "offered": node.is_some(),
            })
        });
        json!({ "profiles": profiles, "conflicts": e.conflicts(), "exit_node": exit })
    }

    /// Measures round trips to a profile's devices. They show up in the
    /// status; call every few seconds while someone is looking.
    pub fn measure_latency(&self, id: &str) {
        self.runtime.measure_latency(id);
    }

    /// Counters for a "why doesn't it work" screen.
    pub fn diagnostics(&self) -> Value {
        use std::sync::atomic::Ordering::Relaxed;
        let s = &self.runtime.stats;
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

    /// Stops all backends and the TUN.
    pub fn shutdown(&self) {
        let ids: Vec<String> = self.running.lock().unwrap().drain().map(|(id, _)| id).collect();
        for id in ids {
            self.runtime.remove_backend(&id);
        }
        self.runtime.detach_tun();
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fake {
        started: AtomicUsize,
    }
    impl Backend for Fake {
        fn send(&self, _: &[u8]) {}
    }
    impl StartableBackend for Fake {
        fn start(&self) -> Result<(), String> {
            self.started.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        fn login(&self) -> Result<(), String> {
            Ok(())
        }
        fn logout(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_exit_node(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[allow(clippy::type_complexity)]
    fn controller() -> (Arc<Controller>, Arc<Mutex<Vec<Value>>>, Arc<AtomicUsize>, Arc<Mutex<Vec<Arc<dyn EventSink>>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let created = Arc::new(AtomicUsize::new(0));
        let sinks = Arc::new(Mutex::new(Vec::new()));
        let (ev, cr, sk) = (events.clone(), created.clone(), sinks.clone());
        let factory: Box<BackendFactory> = Box::new(move |_, _, _, sink| {
            cr.fetch_add(1, Ordering::Relaxed);
            sk.lock().unwrap().push(sink);
            Ok(Arc::new(Fake { started: AtomicUsize::new(0) }) as Arc<dyn StartableBackend>)
        });
        let dir = std::env::temp_dir().join(format!("meshmux-test-{}", std::process::id()));
        let c = Controller::new(
            Config { ula_prefix: "fd00:1:2::".into(), mtu: 1280, state_dir: dir },
            factory,
            Box::new(move |v| ev.lock().unwrap().push(v)),
        )
        .unwrap();
        (c, events, created, sinks)
    }

    fn spec(id: &str, mode: Mode, slot: u16, backend: Value) -> ProfileSpec {
        ProfileSpec { id: id.into(), kind: Kind::NetBird, label: id.into(), mode, slot, backend, overrides: BTreeMap::new() }
    }

    #[test]
    fn starts_restarts_and_stops_backends() {
        let (c, _, created, sinks) = controller();
        c.set_profiles(vec![spec("a", Mode::Qualified, 1, json!({})), spec("b", Mode::Off, 2, json!({}))]).unwrap();
        assert_eq!(created.load(Ordering::Relaxed), 1);
        // Switching modes keeps the backend; changing its config restarts it.
        c.set_profiles(vec![spec("a", Mode::On, 1, json!({})), spec("b", Mode::Off, 2, json!({}))]).unwrap();
        assert_eq!(created.load(Ordering::Relaxed), 1);
        c.set_profiles(vec![spec("a", Mode::On, 1, json!({"setup_key": "x"}))]).unwrap();
        assert_eq!(created.load(Ordering::Relaxed), 2);
        c.set_profiles(vec![spec("a", Mode::Off, 1, json!({"setup_key": "x"}))]).unwrap();
        assert!(c.running.lock().unwrap().is_empty());
        sinks.lock().unwrap()[0].backend_event("a", &json!({ "type": "state", "state": "stopped" }));
        assert_eq!(c.status()["profiles"][0]["state"], "off");
    }

    #[test]
    fn signing_out_starts_over() {
        let (c, _, created, sinks) = controller();
        c.set_profiles(vec![spec("so", Mode::On, 1, json!({}))]).unwrap();
        let dir = c.state_dir.join("so");
        std::fs::write(dir.join("key"), "x").unwrap();
        let net = serde_json::from_value(json!({ "self_v4": "100.108.0.1", "peers": [], "account": { "sso": true } })).unwrap();
        c.runtime.engine_mut().update_network("so", net);
        sinks.lock().unwrap()[0].backend_event("so", &json!({ "type": "state", "state": "connected" }));
        c.sign_out("so");
        for _ in 0..200 {
            if created.load(Ordering::Relaxed) == 2 && c.status()["profiles"][0]["state"] == "starting" {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let p = &c.status()["profiles"][0];
        assert_eq!(created.load(Ordering::Relaxed), 2, "a new client runs");
        assert_eq!(p["state"], "starting");
        assert!(p["account"].is_null() && p["address"].is_null(), "{p}");
        assert!(!dir.join("key").exists(), "the identity is gone");
    }

    #[test]
    fn network_updates_raise_vpn_config_changed() {
        let (c, events, _, sinks) = controller();
        c.set_profiles(vec![spec("a", Mode::Qualified, 1, json!({}))]).unwrap();
        events.lock().unwrap().clear();
        let net = serde_json::from_value(json!({ "self_v4": "100.108.0.1", "peers": [] })).unwrap();
        c.runtime.engine_mut().update_network("a", net);
        sinks.lock().unwrap()[0].network_changed("a");
        assert!(events.lock().unwrap().iter().any(|e| e["type"] == "vpn_config_changed"));
        assert_eq!(c.status()["profiles"][0]["address"], "fd00:1:2:1::646c:1");
    }

    #[test]
    fn login_url_is_kept_until_connected() {
        let (c, _, _, sinks) = controller();
        c.set_profiles(vec![spec("a", Mode::On, 1, json!({}))]).unwrap();
        let sink = sinks.lock().unwrap()[0].clone();
        sink.backend_event("a", &json!({ "type": "login_url", "url": "https://login", "code": "AB-CD" }));
        assert_eq!(c.status()["profiles"][0]["login_url"], "https://login");
        assert_eq!(c.status()["profiles"][0]["login_code"], "AB-CD");
        c.login("a").unwrap();
        assert!(c.status()["profiles"][0]["login_url"].is_null(), "that page may be used up");
        sink.backend_event("a", &json!({ "type": "login_url", "url": "https://login2", "requested": true }));
        assert_eq!(c.status()["profiles"][0]["login_url"], "https://login2");
        sink.backend_event("a", &json!({ "type": "state", "state": "connected" }));
        assert!(c.status()["profiles"][0]["login_url"].is_null());
    }

    fn two_networks_on(c: &Controller) {
        c.set_profiles(vec![spec("a", Mode::On, 1, json!({})), spec("b", Mode::On, 2, json!({}))]).unwrap();
        for id in ["a", "b"] {
            let net = json!({
                "self_v4": "100.108.0.1", "domain": "netbird.cloud", "prefixes": ["100.108.0.0/16"],
                "peers": [{"name": format!("{id}-nas.netbird.cloud"), "v4": "100.108.0.2", "online": true}],
                "exit_nodes": [{"id": "gw", "name": "gw", "peers": [format!("{id}-nas.netbird.cloud")]}],
            });
            c.runtime.engine_mut().update_network(id, serde_json::from_value(net).unwrap());
        }
    }

    #[test]
    fn devices_show_collisions_and_overrides() {
        let (c, _, _, _) = controller();
        two_networks_on(&c);
        let dev = c.status()["profiles"][1]["devices"][0].clone();
        assert_eq!((dev["dns"].as_str(), dev["v4"].as_str()), (Some("b-nas.netbird.cloud"), Some("100.108.0.2")));
        assert_eq!(dev["qualified_v6"], "fd00:1:2:2::646c:2", "works next to its own address");
        assert_eq!(dev["collisions"][0]["profile"], "a");
        assert_eq!(dev["collisions"][0]["peer"], "a-nas.netbird.cloud");
        assert_eq!(dev["collisions"][0]["other_wins"], true);

        let mut b = spec("b", Mode::On, 2, json!({}));
        b.overrides.insert("b-nas.netbird.cloud".into(), PeerOverride::Qualified);
        c.set_profiles(vec![spec("a", Mode::On, 1, json!({})), b]).unwrap();
        let dev = c.status()["profiles"][1]["devices"][0].clone();
        assert_eq!(dev["dns"], "b-nas.b.netbird6");
        assert_eq!(dev["v6"], "fd00:1:2:2::646c:2");
        assert!(dev["v4"].is_null());
        assert_eq!(dev["network_v4"], "100.108.0.2");
        assert!(dev["collisions"].as_array().unwrap().is_empty());
    }

    #[test]
    fn exit_node_is_lifted_only_for_login() {
        let (c, _, _, sinks) = controller();
        two_networks_on(&c);
        let has_default = |c: &Controller| c.vpn_config().routes.iter().any(|r| r.prefix_len() == 0);
        assert!(!has_default(&c) && c.status()["exit_node"].is_null());
        c.set_exit_node(Some(ExitChoice { profile: "b".into(), node: "gw".into() })).unwrap();
        assert!(has_default(&c));
        assert_eq!(c.status()["exit_node"], json!({"profile": "b", "node": "gw", "name": "gw", "active": true, "offered": true}));
        let sink = sinks.lock().unwrap()[1].clone();
        sink.backend_event("b", &json!({ "type": "state", "state": "error", "error": "x" }));
        assert!(has_default(&c), "blocked, not leaked");
        sink.backend_event("b", &json!({ "type": "state", "state": "needs_login" }));
        assert!(!has_default(&c), "the login page must be reachable");
        sink.backend_event("b", &json!({ "type": "state", "state": "connected" }));
        assert!(has_default(&c));
        c.set_exit_node(None).unwrap();
        assert!(!has_default(&c));
    }

    #[test]
    fn link_local_resolvers_keep_their_interface() {
        // The form Android's DnsServers.java sends.
        let a: SocketAddr = "[fe80:0:0:0:0:0:0:1%7]:53".parse().unwrap();
        assert!(matches!(a, SocketAddr::V6(a) if a.scope_id() == 7));
    }

    #[test]
    fn rejects_invalid_profiles() {
        let (c, _, _, _) = controller();
        assert!(c.set_profiles(vec![spec("a", Mode::On, 0, json!({}))]).is_err());
    }
}
