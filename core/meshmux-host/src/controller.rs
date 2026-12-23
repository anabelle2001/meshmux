//! The [`Controller`] turns what the user wants (a profile list, an exit
//! node) into running clients, and what those report into status and events.
//!
//! Two locks, always taken in this order:
//!
//! * `lifecycle` is held while clients are started or stopped, so that only
//!   one thread at a time decides which should run. This can take a while.
//! * `state` is held only for a look or a change. Clients report events from
//!   their own threads and wait until we have handled them, so nothing that
//!   calls a client (or drops one) may hold `state`. The engine's lock may be
//!   taken inside `state`, never the other way round.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, Weak};

use meshmux::runtime::{DnsForwarder, DnsSocketBinder, Runtime, TunDevice};
use meshmux::{AddressPlan, Conflict, Engine, InternetPolicy, Mode, NetworkState, VpnConfig, MIN_MTU};
use meshmux_go::EventSink;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::backend::{BackendFactory, StartableBackend};
use crate::lease::Lease;
use crate::profile::{valid_id, ExitChoice, ExitMode, ExitPolicy, ProfileSpec};
use crate::status::{self, ProfileStatus, State, Status};

#[derive(Deserialize)]
pub struct Config {
    pub ula_prefix: String,
    #[serde(default = "default_mtu")]
    pub mtu: u16,
    pub state_dir: PathBuf,
    /// See [`Engine::aaaa_hint_route`].
    #[serde(default = "yes")]
    pub aaaa_hint_route: bool,
}

fn yes() -> bool {
    true
}

/// Creates a directory, and those it is in, that others can't read. On Windows
/// it gets the permissions of the one it is in, which the service restricts.
pub fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(dir)
}

fn default_mtu() -> u16 {
    MIN_MTU
}

/// Gets the result once a sign-out in the background is done. Dropping it is
/// fine.
pub type SignOut = Receiver<Result<(), String>>;

struct Running {
    backend: Arc<dyn StartableBackend>,
    config: Value,
    /// Tells this client's events from an earlier one's.
    generation: u64,
    /// Exit node id last sent to this backend ("" for none).
    wanted_exit: String,
}

#[derive(Default)]
struct Inner {
    /// The latest profile list, by id.
    specs: HashMap<String, ProfileSpec>,
    running: HashMap<String, Running>,
    /// Profiles whose last client is still signing out, or that of an earlier
    /// controller. It owns the state directory, so no other may start until it
    /// is done. Whoever waits for that is told the result.
    leaving: HashMap<String, Vec<Sender<Result<(), String>>>>,
    status: HashMap<String, ProfileStatus>,
    exit_policy: ExitPolicy,
    active_exit: Option<ExitChoice>,
    generation: u64,
    shut_down: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CandidateHealth {
    Online,
    Unknown,
    Offline,
}

fn candidate_health(engine: &Engine, choice: &ExitChoice) -> Option<CandidateHealth> {
    let net = engine.network(&choice.profile)?;
    let offer = net.exit_nodes.iter().find(|x| x.id == choice.node)?;
    if offer.peers.is_empty() {
        return Some(CandidateHealth::Unknown);
    }
    let mut any_unknown = false;
    for peer_id in &offer.peers {
        match net.peers.iter().find(|p| p.name == *peer_id).and_then(|p| p.online) {
            Some(true) => return Some(CandidateHealth::Online),
            None => any_unknown = true,
            Some(false) => {}
        }
    }
    Some(if any_unknown { CandidateHealth::Unknown } else { CandidateHealth::Offline })
}

impl Inner {
    /// Picks the first eligible exit node from `exit_policy.nodes`:
    /// 1. First offered node whose backing peer is online.
    /// 2. Else first offered node whose online status is unknown (e.g. idle).
    /// 3. Else (in AlwaysOn, or while connecting) first candidate whose profile
    ///    isn't Off, so its backend knows which exit node to prepare.
    fn select_exit(&self, engine: &Engine) -> Option<ExitChoice> {
        if self.exit_policy.mode == ExitMode::Disabled {
            return None;
        }
        let active_profile = |id: &str| self.specs.get(id).map_or(true, |s| s.mode != Mode::Off);
        let mut fallback_unknown: Option<ExitChoice> = None;
        let mut fallback_pending: Option<ExitChoice> = None;
        for c in &self.exit_policy.nodes {
            if !active_profile(&c.profile) {
                continue;
            }
            match candidate_health(engine, c) {
                Some(CandidateHealth::Online) => return Some(c.clone()),
                Some(CandidateHealth::Unknown) => {
                    if fallback_unknown.is_none() {
                        fallback_unknown = Some(c.clone());
                    }
                }
                Some(CandidateHealth::Offline) => {}
                None => {
                    if fallback_pending.is_none() {
                        fallback_pending = Some(c.clone());
                    }
                }
            }
        }
        fallback_unknown.or_else(|| (self.exit_policy.mode == ExitMode::AlwaysOn).then_some(fallback_pending).flatten())
    }

    /// Where internet traffic should go.
    ///
    /// * `Disabled`: always `Split` (direct internet).
    /// * `On`: route through `active_exit` once the backend confirms it is
    ///   active and online/unknown; otherwise fall back to `Split` (direct).
    /// * `AlwaysOn`: fail-closed — route through `active_exit` and block
    ///   internet whenever no enabled exit node is active, except while a
    ///   candidate profile has a login page open or all candidate profiles are
    ///   explicitly Off.
    fn internet_policy(&self, engine: &Engine) -> InternetPolicy {
        match self.exit_policy.mode {
            ExitMode::Disabled => InternetPolicy::Split,
            ExitMode::On => {
                let Some(exit) = &self.active_exit else { return InternetPolicy::Split };
                let ready = engine.network(&exit.profile).is_some_and(|net| {
                    net.exit_node.as_ref() == Some(&exit.node)
                        && (net.self_v4.is_some() || net.self_v6.is_some())
                        && matches!(candidate_health(engine, exit), Some(CandidateHealth::Online | CandidateHealth::Unknown))
                });
                if ready {
                    InternetPolicy::Exit { profile: exit.profile.clone(), node: exit.node.clone() }
                } else {
                    InternetPolicy::Split
                }
            }
            ExitMode::AlwaysOn => {
                let any_ready = self.active_exit.as_ref().is_some_and(|exit| {
                    engine.network(&exit.profile).is_some_and(|net| {
                        net.exit_node.as_ref() == Some(&exit.node)
                            && (net.self_v4.is_some() || net.self_v6.is_some())
                            && matches!(candidate_health(engine, exit), Some(CandidateHealth::Online | CandidateHealth::Unknown))
                    })
                });
                let login_page = !any_ready
                    && self.exit_policy.nodes.iter().any(|c| {
                        self.specs.get(&c.profile).map_or(true, |s| s.mode != Mode::Off)
                            && self.status.get(&c.profile).is_some_and(|s| s.state == State::NeedsLogin && s.login_url.is_some())
                    });
                if login_page {
                    return InternetPolicy::Split;
                }
                if let Some(exit) = &self.active_exit {
                    let wanted = self.specs.get(&exit.profile).map_or(true, |s| s.mode != Mode::Off);
                    if wanted {
                        return InternetPolicy::Exit { profile: exit.profile.clone(), node: exit.node.clone() };
                    }
                }
                let all_explicitly_off = !self.exit_policy.nodes.is_empty()
                    && self.exit_policy.nodes.iter().all(|c| self.specs.get(&c.profile).is_some_and(|s| s.mode == Mode::Off));
                if all_explicitly_off {
                    InternetPolicy::Split
                } else {
                    InternetPolicy::Block
                }
            }
        }
    }
}

pub struct Controller {
    runtime: Arc<Runtime>,
    state_dir: PathBuf,
    factory: Box<BackendFactory>,
    notify: Box<dyn Fn(Value) + Send + Sync>,
    lifecycle: Mutex<()>,
    state: Mutex<Inner>,
    /// What front ends were last told about.
    announced: Mutex<(VpnConfig, Vec<Conflict>)>,
    me: Weak<Controller>,
}

/// Forwards one client's events to the controller without keeping that alive.
struct Sink {
    controller: Weak<Controller>,
    generation: u64,
}

impl EventSink for Sink {
    fn backend_event(&self, profile: &str, event: &Value) {
        if let Some(c) = self.controller.upgrade() {
            c.on_backend_event(profile, self.generation, event);
        }
    }
    fn network_changed(&self, _profile: &str) {
        if let Some(c) = self.controller.upgrade() {
            let _ = c.reconcile_exit_node();
            c.check_changes();
        }
    }
}

impl Controller {
    /// `notify` gets events (docs/jni.md) from many threads. It must not call
    /// back into the controller.
    pub fn new(config: Config, factory: Box<BackendFactory>, notify: Box<dyn Fn(Value) + Send + Sync>) -> Result<Arc<Self>, String> {
        let prefix = config.ula_prefix.parse().map_err(|_| format!("bad ula_prefix {:?}", config.ula_prefix))?;
        if config.mtu < MIN_MTU {
            return Err(format!("mtu {} is below {MIN_MTU}, the least IPv6 allows", config.mtu));
        }
        let mut engine = Engine::new(AddressPlan::new(prefix)?, config.mtu);
        engine.aaaa_hint_route = config.aaaa_hint_route;
        let initial_vpn = engine.vpn_config();
        Ok(Arc::new_cyclic(|me| Self {
            runtime: Runtime::new(engine),
            state_dir: config.state_dir,
            factory,
            notify,
            lifecycle: Mutex::default(),
            state: Mutex::default(),
            announced: Mutex::new((initial_vpn, Vec::new())),
            me: me.clone(),
        }))
    }

    /// Applies a new profile list and starts/stops backends to match. Waits
    /// for those it stops.
    pub fn set_profiles(&self, specs: Vec<ProfileSpec>) -> Result<(), String> {
        if let Some(s) = specs.iter().find(|s| !valid_id(&s.id)) {
            return Err(format!("{:?} isn't a valid profile id (letters, digits, '-', '_')", s.id));
        }
        let _lifecycle = self.lifecycle.lock().unwrap();
        if self.state.lock().unwrap().shut_down {
            return Err("already shut down".into());
        }
        self.runtime.engine_mut().set_profiles(specs.iter().map(ProfileSpec::config).collect()).map_err(|e| e.to_string())?;

        let stopped: Vec<(String, Running)> = {
            let mut state = self.state.lock().unwrap();
            state.specs = specs.iter().map(|s| (s.id.clone(), s.clone())).collect();
            state.status.retain(|id, _| specs.iter().any(|s| s.id == *id));
            for s in &specs {
                if s.mode == Mode::Off {
                    state.status.insert(s.id.clone(), ProfileStatus::new(&s.id, State::Off));
                } else {
                    // One without a client waits for its last one to sign out.
                    let waiting = || ProfileStatus::new(&s.id, State::Stopped);
                    let st = state.status.entry(s.id.clone()).or_insert_with(waiting);
                    if st.state == State::Off {
                        *st = waiting();
                    }
                }
            }
            let keep =
                |id: &String, r: &Running| specs.iter().any(|s| s.id == *id && s.mode != Mode::Off && self.backend_config(s) == r.config);
            let gone: Vec<String> = state.running.iter().filter(|(id, r)| !keep(id, r)).map(|(id, _)| id.clone()).collect();
            gone.into_iter().filter_map(|id| state.running.remove_entry(&id)).collect()
        };
        for (id, r) in stopped {
            self.disconnect(&id);
            r.backend.stop();
            self.disconnect(&id); // what it reported meanwhile
        }
        for s in &specs {
            self.start_if_wanted(&s.id);
        }
        let _ = self.reconcile_exit_node();
        self.check_changes();
        Ok(())
    }

    /// Takes a client that is no longer in `running` off the tunnel.
    fn disconnect(&self, id: &str) {
        self.runtime.remove_backend(id);
        self.runtime.engine_mut().update_network(id, NetworkState::default());
    }

    /// Sends internet traffic through a single exit node (`AlwaysOn`), or
    /// directly (`None`). Kept for callers using the single-exit API.
    pub fn set_exit_node(&self, choice: Option<ExitChoice>) -> Result<(), String> {
        let policy = match choice {
            Some(c) => ExitPolicy { mode: ExitMode::AlwaysOn, nodes: vec![c] },
            None => ExitPolicy::default(),
        };
        self.set_exit_policy(policy)
    }

    /// Applies an ordered exit-node policy (`Disabled` / `On` / `AlwaysOn`).
    pub fn set_exit_policy(&self, policy: ExitPolicy) -> Result<(), String> {
        let _lifecycle = self.lifecycle.lock().unwrap();
        {
            let mut state = self.state.lock().unwrap();
            state.exit_policy = policy;
        }
        let result = self.reconcile_exit_node();
        self.check_changes();
        result
    }

    /// Picks the active exit node from `exit_policy`, updates the engine's
    /// [`InternetPolicy`], and notifies any backend whose wanted exit changed.
    fn reconcile_exit_node(&self) -> Result<(), String> {
        let updates: Vec<(Arc<dyn StartableBackend>, String)> = {
            let mut state = self.state.lock().unwrap();
            let mut engine = self.runtime.engine_mut();
            let selected = state.select_exit(&engine);
            state.active_exit = selected.clone();
            let policy = state.internet_policy(&engine);
            engine.set_internet_policy(policy);
            drop(engine);

            let mut out = Vec::new();
            for (id, r) in &mut state.running {
                let want = selected.as_ref().filter(|c| c.profile == *id).map_or("", |c| c.node.as_str());
                if r.wanted_exit != want {
                    r.wanted_exit = want.to_owned();
                    out.push((r.backend.clone(), r.wanted_exit.clone()));
                }
            }
            out
        };
        let mut result = Ok(());
        for (backend, node) in updates {
            result = result.and(backend.set_exit_node(&node));
        }
        result
    }

    fn backend_config(&self, s: &ProfileSpec) -> Value {
        let mut cfg = match &s.backend {
            Value::Object(m) => Value::Object(m.clone()),
            _ => json!({}),
        };
        cfg["kind"] = json!(s.kind);
        cfg["state_dir"] = json!(self.state_dir.join(&s.id));
        cfg
    }

    /// Starts a profile's client if it should have one and has none. The
    /// caller holds `lifecycle`.
    fn start_if_wanted(&self, id: &str) {
        let dir = self.state_dir.join(id);
        let lease = Lease::try_take(&dir);
        let (spec, generation, node) = {
            let mut state = self.state.lock().unwrap();
            if state.shut_down || state.running.contains_key(id) || state.leaving.contains_key(id) {
                return;
            }
            let Some(spec) = state.specs.get(id).filter(|s| s.mode != Mode::Off).cloned() else { return };
            if lease.is_none() {
                state.leaving.insert(id.to_owned(), Vec::new());
                let (Some(me), id) = (self.me.upgrade(), id.to_owned()) else { return };
                std::thread::spawn(move || {
                    drop(Lease::take(&dir));
                    me.has_left(&id, Ok(()));
                });
                return;
            }
            state.generation += 1;
            // Also when there is none: the client may remember an old one.
            let selected = state.select_exit(&self.runtime.engine());
            state.active_exit = selected.clone();
            let node = selected.as_ref().filter(|c| c.profile == id).map_or(String::new(), |c| c.node.clone());
            (spec, state.generation, node)
        };
        let config = self.backend_config(&spec);
        let sink = Arc::new(Sink { controller: self.me.clone(), generation });
        let created = create_private_dir(&dir) // it will hold the network identity
            .map_err(|e| format!("creating state dir: {e}"))
            .and_then(|_| (self.factory)(&self.runtime, id, &config, sink));
        let started = created.and_then(|backend| {
            self.runtime.set_backend(id, backend.clone());
            self.state
                .lock()
                .unwrap()
                .running
                .insert(id.to_owned(), Running { backend: backend.clone(), config, generation, wanted_exit: node.clone() });
            self.set_state(id, State::Starting, None);
            backend.set_exit_node(&node).and(backend.start())
        });
        if let Err(e) = started {
            self.set_state(id, State::Error, Some(&e));
        }
    }

    fn set_state(&self, id: &str, state: State, error: Option<&str>) {
        if let Some(st) = self.state.lock().unwrap().status.get_mut(id) {
            st.set_state(state, error);
        }
        let mut event = json!({ "type": "state", "state": state });
        if let Some(e) = error {
            event["error"] = json!(e);
        }
        (self.notify)(json!({ "type": "profile", "id": id, "event": event }));
    }

    fn on_backend_event(&self, profile: &str, generation: u64, event: &Value) {
        {
            let mut state = self.state.lock().unwrap();
            if state.running.get(profile).map(|r| r.generation) != Some(generation) {
                return; // the last words of a client that was turned off or replaced
            }
            let Some(st) = state.status.get_mut(profile) else { return };
            st.apply_event(event);
        }
        let _ = self.reconcile_exit_node();
        self.check_changes();
        (self.notify)(json!({ "type": "profile", "id": profile, "event": event }));
    }

    /// Emits `vpn_config_changed` / `conflicts_changed` if they changed.
    pub fn check_changes(&self) {
        let (vpn_changed, conflicts_changed) = {
            // Held while looking, so that threads can't overtake each other
            // and leave an old picture behind.
            let mut announced = self.announced.lock().unwrap();
            let (vpn, conflicts) = {
                let e = self.runtime.engine();
                (e.vpn_config(), e.conflicts())
            };
            let changed = (vpn != announced.0, conflicts != announced.1);
            *announced = (vpn, conflicts);
            changed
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

    /// Blocks internet traffic if an exit node is going to carry it. For
    /// front ends that can set up the tunnel before they call
    /// [`set_profiles`](Self::set_profiles), which then decides.
    pub fn hold_internet(&self) {
        self.runtime.engine_mut().set_internet_policy(InternetPolicy::Block);
    }

    /// See [`Runtime::attach_tun`].
    #[cfg(unix)]
    pub fn attach_tun(&self, fd: std::os::fd::OwnedFd) -> std::io::Result<()> {
        self.runtime.attach_tun(fd)
    }

    /// See [`Runtime::attach_device`].
    pub fn attach_device(&self, device: Arc<dyn TunDevice>) -> std::io::Result<()> {
        self.runtime.attach_device(device)
    }

    /// See [`Runtime::detach_tun`].
    pub fn detach_tun(&self) {
        self.runtime.detach_tun();
    }

    /// See [`Runtime::set_upstream_dns`].
    pub fn set_upstream_dns(&self, servers: Vec<SocketAddr>) {
        self.runtime.set_upstream_dns(servers);
    }

    /// See [`Runtime::set_dns_forwarder`].
    pub fn set_dns_forwarder(&self, forwarder: Option<Arc<DnsForwarder>>) {
        self.runtime.set_dns_forwarder(forwarder);
    }

    /// See [`Runtime::set_dns_socket_binder`].
    pub fn set_dns_socket_binder(&self, binder: Option<Arc<DnsSocketBinder>>) {
        self.runtime.set_dns_socket_binder(binder);
    }

    /// See [`Runtime::dns_answer`].
    pub fn dns_answer(&self, id: u64, reply: Option<&[u8]>) {
        self.runtime.dns_answer(id, reply);
    }

    /// The user wants to log in to a profile now. A `login_url` event with
    /// `"requested": true` follows; open that page, not an earlier one.
    pub fn login(&self, id: &str) -> Result<(), String> {
        let _lifecycle = self.lifecycle.lock().unwrap(); // it may start the client
        let backend = {
            let mut state = self.state.lock().unwrap();
            if state.leaving.contains_key(id) {
                return Err("the profile is still signing out".into());
            }
            let backend = state.running.get(id).map(|r| r.backend.clone()).ok_or("the profile is off")?;
            let Some(st) = state.status.get_mut(id) else { return Ok(()) };
            if st.state == State::Connected {
                return Ok(());
            }
            st.forget_login_page();
            backend
        };
        backend.login()
    }

    /// Logs a profile out and deletes its state, in the background: an
    /// unreachable server can hold up a logout for a while. Call before
    /// removing it from the profile list.
    pub fn forget(&self, id: &str) -> SignOut {
        self.leave(id, true)
    }

    /// Logs a profile out but keeps it, in the background: it starts over
    /// with no identity, so it needs a login again (or uses its key, if it
    /// has one). Works on a profile that is off too.
    pub fn sign_out(&self, id: &str) -> SignOut {
        self.leave(id, false)
    }

    fn leave(&self, id: &str, for_good: bool) -> SignOut {
        let (tx, done) = channel();
        let Some(me) = self.me.upgrade().filter(|_| valid_id(id)) else {
            let _ = tx.send(Err(format!("no profile {id:?}")));
            return done;
        };
        let lifecycle = self.lifecycle.lock().unwrap();
        let (spec, client) = {
            let mut state = self.state.lock().unwrap();
            let spec = if for_good { state.specs.remove(id) } else { state.specs.get(id).cloned() };
            if state.shut_down {
                let _ = tx.send(Err("already shut down".into()));
                return done;
            }
            if let Some(waiting) = state.leaving.get_mut(id) {
                waiting.push(tx);
                return done;
            }
            state.leaving.insert(id.to_owned(), vec![tx]);
            (spec, state.running.remove(id).map(|r| r.backend))
        };
        if client.is_some() {
            self.disconnect(id);
            self.set_state(id, State::Stopped, None);
        }
        let _ = self.reconcile_exit_node();
        self.check_changes();
        let dir = self.state_dir.join(id);
        let lease = Lease::try_take(&dir); // now, before anyone else can
        drop(lifecycle);

        let id = id.to_owned();
        std::thread::spawn(move || {
            let lease = lease.unwrap_or_else(|| Lease::take(&dir));
            // For a profile that is off: a client that isn't started, just to
            // tell the server.
            let client = client.or_else(|| {
                let spec = spec.filter(|_| dir.exists())?;
                let sink = Arc::new(Sink { controller: Weak::new(), generation: 0 });
                (me.factory)(&me.runtime, &id, &me.backend_config(&spec), sink).ok()
            });
            let mut result = Ok(());
            if let Some(client) = client {
                result = client.logout();
                client.stop();
            }
            // The local identity goes even if the server didn't hear of it.
            if let Err(e) = std::fs::remove_dir_all(&dir) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    result = result.and(Err(format!("{}: {e}", dir.display())));
                }
            }
            drop(lease);
            me.has_left(&id, result);
        });
        done
    }

    /// The last client is done with the state directory.
    fn has_left(&self, id: &str, result: Result<(), String>) {
        let waiting = {
            let _lifecycle = self.lifecycle.lock().unwrap();
            self.disconnect(id); // what it reported meanwhile
            let waiting = self.state.lock().unwrap().leaving.remove(id);
            self.start_if_wanted(id);
            let _ = self.reconcile_exit_node();
            self.check_changes();
            waiting
        };
        for tx in waiting.into_iter().flatten() {
            let _ = tx.send(result.clone());
        }
    }

    /// Everything a front end shows (docs/jni.md).
    pub fn status(&self) -> Status {
        // Copied first: the engine's lock must not be taken before `state`.
        let (known, exit_policy, active_exit) = {
            let state = self.state.lock().unwrap();
            (state.status.clone(), state.exit_policy.clone(), state.active_exit.clone())
        };
        status::status(&self.runtime, |id| known.get(id).cloned(), exit_policy, active_exit)
    }

    /// Measures round trips to a profile's devices. They show up in the
    /// status; call every few seconds while someone is looking.
    pub fn measure_latency(&self, id: &str) {
        self.runtime.measure_latency(id);
    }

    /// Counters for a "why doesn't it work" screen.
    pub fn diagnostics(&self) -> Value {
        status::diagnostics(&self.runtime)
    }

    /// Stops all backends and the TUN, for good. A sign-out that is still
    /// under way finishes by itself.
    pub fn shutdown(&self) {
        let _lifecycle = self.lifecycle.lock().unwrap();
        let running = {
            let mut state = self.state.lock().unwrap();
            state.shut_down = true;
            std::mem::take(&mut state.running)
        };
        for (id, r) in running {
            self.runtime.remove_backend(&id);
            r.backend.stop();
        }
        self.runtime.detach_tun();
    }
}

#[cfg(test)]
mod tests;
