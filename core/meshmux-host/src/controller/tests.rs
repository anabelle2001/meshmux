use super::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use meshmux::runtime::Backend;
use meshmux::{Kind, PeerOverride};

/// Plays a client. Like the real ones it reports events from inside calls
/// and waits until they are handled.
struct Fake {
    id: String,
    sink: Arc<dyn EventSink>,
    log: Log,
    /// `logout` takes this first, so a test can hold it up.
    server: Arc<Mutex<()>>,
}

type Log = Arc<Mutex<Vec<String>>>;

impl Fake {
    fn note(&self, what: &str) {
        self.log.lock().unwrap().push(format!("{what} {}", self.id));
    }
    /// Reports from another thread, as Go does, and waits for it.
    fn report(&self, state: &str) {
        let (sink, id, event) = (self.sink.clone(), self.id.clone(), json!({ "type": "state", "state": state }));
        std::thread::spawn(move || sink.backend_event(&id, &event)).join().unwrap();
    }
}

impl Backend for Fake {
    fn send(&self, _: &[u8]) {}
}

impl StartableBackend for Fake {
    fn start(&self) -> Result<(), String> {
        self.note("start");
        Ok(())
    }
    fn stop(&self) {
        self.report("stopped");
        self.note("stop");
    }
    fn login(&self) -> Result<(), String> {
        Ok(())
    }
    fn logout(&self) -> Result<(), String> {
        self.note("logout");
        drop(self.server.lock().unwrap());
        self.report("stopped");
        Ok(())
    }
    fn set_exit_node(&self, node: &str) -> Result<(), String> {
        if !node.is_empty() {
            self.note(node);
        }
        Ok(())
    }
}

struct Setup {
    c: Arc<Controller>,
    events: Arc<Mutex<Vec<Value>>>,
    /// One per client created, in order.
    sinks: Arc<Mutex<Vec<Arc<dyn EventSink>>>>,
    log: Log,
    server: Arc<Mutex<()>>,
}

impl Setup {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("meshmux-test-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        Self::in_dir(dir)
    }

    fn in_dir(dir: PathBuf) -> Self {
        let events: Arc<Mutex<Vec<Value>>> = Arc::default();
        let sinks: Arc<Mutex<Vec<Arc<dyn EventSink>>>> = Arc::default();
        let (log, server): (Log, Arc<Mutex<()>>) = Default::default();
        let (ev, sk, lg, sv) = (events.clone(), sinks.clone(), log.clone(), server.clone());
        let factory: Box<BackendFactory> = Box::new(move |_, id, _, sink| {
            sk.lock().unwrap().push(sink.clone());
            Ok(Arc::new(Fake { id: id.into(), sink, log: lg.clone(), server: sv.clone() }))
        });
        let config = Config { ula_prefix: "fd00:1:2::".into(), mtu: 1280, state_dir: dir, aaaa_hint_route: true };
        let c = Controller::new(config, factory, Box::new(move |v| ev.lock().unwrap().push(v))).unwrap();
        Self { c, events, sinks, log, server }
    }

    /// What the clients were asked to do since the last call.
    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.log.lock().unwrap())
    }

    /// An event from the nth client created.
    fn event(&self, nth: usize, profile: &str, event: Value) {
        let sink = self.sinks.lock().unwrap()[nth].clone();
        sink.backend_event(profile, &event);
    }

    fn state(&self, nth: usize, profile: &str, state: &str) {
        self.event(nth, profile, json!({ "type": "state", "state": state }));
    }

    /// As front ends get it.
    fn status(&self) -> Value {
        serde_json::to_value(self.c.status()).unwrap()
    }

    fn profile(&self, nth: usize) -> Value {
        self.status()["profiles"][nth].clone()
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.c.state_dir);
    }
}

const SOON: Duration = Duration::from_secs(5);

fn spec(id: &str, mode: Mode, slot: u16, backend: Value) -> ProfileSpec {
    ProfileSpec { id: id.into(), kind: Kind::NetBird, label: id.into(), mode, slot, backend, overrides: BTreeMap::new() }
}

#[test]
fn starts_restarts_and_stops_backends() {
    let s = Setup::new();
    s.c.set_profiles(vec![spec("a", Mode::Qualified, 1, json!({})), spec("b", Mode::Off, 2, json!({}))]).unwrap();
    assert_eq!(s.calls(), ["start a"]);
    // Switching modes keeps the backend; changing its config restarts it.
    s.c.set_profiles(vec![spec("a", Mode::On, 1, json!({})), spec("b", Mode::Off, 2, json!({}))]).unwrap();
    assert!(s.calls().is_empty());
    s.c.set_profiles(vec![spec("a", Mode::On, 1, json!({"setup_key": "x"}))]).unwrap();
    assert_eq!(s.calls(), ["stop a", "start a"]);
    s.state(0, "a", "connected");
    assert_eq!(s.profile(0)["state"], "starting", "the first client is history");
    s.c.set_profiles(vec![spec("a", Mode::Off, 1, json!({"setup_key": "x"}))]).unwrap();
    assert_eq!(s.calls(), ["stop a"]);
    s.state(1, "a", "stopped");
    assert_eq!(s.profile(0)["state"], "off");
    s.c.shutdown();
    assert!(s.c.set_profiles(vec![spec("a", Mode::On, 1, json!({}))]).is_err());
    assert!(s.calls().is_empty());
}

#[test]
fn ids_cannot_point_at_other_directories() {
    let s = Setup::new();
    std::fs::create_dir_all(s.c.state_dir.join("other")).unwrap();
    for id in ["", ".", "..", "x/../other"] {
        assert!(s.c.set_profiles(vec![spec(id, Mode::Off, 1, json!({}))]).is_err(), "{id:?}");
        assert!(s.c.forget(id).recv_timeout(SOON).unwrap().is_err());
        assert!(s.c.sign_out(id).recv_timeout(SOON).unwrap().is_err());
    }
    assert!(s.c.state_dir.join("other").exists());
}

fn network(address: &str) -> NetworkState {
    serde_json::from_value(json!({ "self_v4": address, "peers": [], "account": { "sso": true } })).unwrap()
}

#[test]
fn signing_out_starts_over() {
    let s = Setup::new();
    s.c.set_profiles(vec![spec("a", Mode::On, 1, json!({}))]).unwrap();
    let key = s.c.state_dir.join("a").join("key");
    std::fs::write(&key, "x").unwrap();
    s.c.runtime.engine_mut().update_network("a", network("100.108.0.1"));
    s.state(0, "a", "connected");
    s.c.sign_out("a").recv_timeout(SOON).unwrap().unwrap();
    assert_eq!(s.calls(), ["start a", "logout a", "stop a", "start a"]);
    let p = s.profile(0);
    assert_eq!(p["state"], "starting");
    assert!(p["account"].is_null() && p["address"].is_null(), "{p}");
    assert!(!key.exists(), "the identity is gone");
}

/// A server that doesn't answer mustn't keep the user from anything else, and
/// the next client mustn't share the state directory with the last one.
#[test]
fn profiles_can_change_while_one_signs_out() {
    let s = Setup::new();
    let on = |id: &str, slot| spec(id, Mode::On, slot, json!({}));
    s.c.set_profiles(vec![on("a", 1)]).unwrap();
    let server = s.server.lock().unwrap();
    s.event(0, "a", json!({ "type": "state", "state": "needs_login" }));
    s.event(0, "a", json!({ "type": "login_url", "url": "https://login" }));
    let (done, again) = (s.c.sign_out("a"), s.c.sign_out("a"));
    assert_eq!(s.profile(0)["state"], "stopped");
    assert!(s.profile(0)["login_url"].is_null(), "that page is dead");
    assert!(again.try_recv().is_err(), "not done yet either");
    s.c.set_profiles(vec![on("a", 1), on("b", 2)]).unwrap();
    s.c.set_profiles(vec![spec("a", Mode::Off, 1, json!({})), on("b", 2)]).unwrap();
    s.c.set_profiles(vec![spec("a", Mode::On, 1, json!({"setup_key": "x"})), on("b", 2)]).unwrap();
    assert!(s.c.login("a").unwrap_err().contains("signing out"));
    let mut calls = s.calls();
    calls.retain(|c| c != "logout a"); // whenever its thread got there
    assert_eq!(calls, ["start a", "start b"], "a waits");
    drop(server);
    done.recv_timeout(SOON).unwrap().unwrap();
    again.recv_timeout(SOON).unwrap().unwrap();
    let calls = s.calls();
    assert_eq!(calls[calls.len() - 2..], ["stop a", "start a"]);
    assert_eq!(s.profile(0)["state"], "starting");
}

/// Android restarts the service whenever it likes.
#[test]
fn a_new_controller_waits_for_the_last_ones_sign_out() {
    let old = Setup::new();
    old.c.set_profiles(vec![spec("a", Mode::On, 1, json!({}))]).unwrap();
    let server = old.server.lock().unwrap();
    let done = old.c.sign_out("a");
    old.c.shutdown();

    let new = Setup::in_dir(old.c.state_dir.clone());
    new.c.set_profiles(vec![spec("a", Mode::On, 1, json!({}))]).unwrap();
    assert!(new.calls().is_empty());
    assert_eq!(new.profile(0)["state"], "stopped");
    drop(server);
    done.recv_timeout(SOON).unwrap().unwrap();
    let deadline = std::time::Instant::now() + SOON;
    while new.profile(0)["state"] != "starting" {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(new.c.state_dir.join("a").exists(), "the old one's cleanup came first");
    assert_eq!(old.calls(), ["start a", "logout a", "stop a"], "and it started nothing more");
}

#[test]
fn forgetting_is_for_good() {
    let s = Setup::new();
    let dir = s.c.state_dir.join("a");
    s.c.set_profiles(vec![spec("a", Mode::On, 1, json!({}))]).unwrap();
    s.c.forget("a").recv_timeout(SOON).unwrap().unwrap();
    s.c.set_profiles(vec![]).unwrap();
    assert_eq!(s.calls(), ["start a", "logout a", "stop a"]);
    assert!(!dir.exists());
    // One that is off tells its server too, if it ever signed in.
    s.c.set_profiles(vec![spec("a", Mode::Off, 1, json!({}))]).unwrap();
    s.c.sign_out("a").recv_timeout(SOON).unwrap().unwrap();
    assert!(s.calls().is_empty());
    std::fs::create_dir_all(&dir).unwrap();
    s.c.sign_out("a").recv_timeout(SOON).unwrap().unwrap();
    assert_eq!(s.calls(), ["logout a", "stop a"]);
    assert!(!dir.exists());
}

#[test]
fn everything_at_once_does_not_deadlock() {
    let s = Setup::new();
    let (done, finished) = channel();
    for n in 0..4 {
        let (c, done) = (s.c.clone(), done.clone());
        std::thread::spawn(move || {
            for i in 0..50 {
                let key = json!({ "setup_key": (n * i % 3).to_string() });
                let _ = c.set_profiles(vec![spec("a", Mode::On, 1, key), spec("b", Mode::Qualified, 2, json!({}))]);
                let _ = c.set_exit_node((i % 2 == 0).then(|| ExitChoice { profile: "a".into(), node: "gw".into() }));
                c.sign_out(if i % 2 == 0 { "a" } else { "b" });
                c.status();
            }
            done.send(()).unwrap();
        });
    }
    for _ in 0..4 {
        finished.recv_timeout(Duration::from_secs(30)).expect("deadlock");
    }
    s.c.shutdown();
}

#[test]
fn network_updates_raise_vpn_config_changed() {
    let s = Setup::new();
    s.c.set_profiles(vec![spec("a", Mode::Qualified, 1, json!({}))]).unwrap();
    s.events.lock().unwrap().clear();
    s.c.runtime.engine_mut().update_network("a", network("100.108.0.1"));
    s.sinks.lock().unwrap()[0].network_changed("a");
    assert!(s.events.lock().unwrap().iter().any(|e| e["type"] == "vpn_config_changed"));
    assert_eq!(s.profile(0)["address"], "fd00:1:2:1::646c:1");
}

#[test]
fn login_url_is_kept_until_connected() {
    let s = Setup::new();
    s.c.set_profiles(vec![spec("a", Mode::On, 1, json!({}))]).unwrap();
    s.event(0, "a", json!({ "type": "login_url", "url": "https://login", "code": "AB-CD" }));
    assert_eq!(s.profile(0)["login_url"], "https://login");
    assert_eq!(s.profile(0)["login_code"], "AB-CD");
    s.c.login("a").unwrap();
    assert!(s.profile(0)["login_url"].is_null(), "that page may be used up");
    s.event(0, "a", json!({ "type": "login_url", "url": "https://login2", "requested": true }));
    assert_eq!(s.profile(0)["login_url"], "https://login2");
    s.state(0, "a", "connected");
    assert!(s.profile(0)["login_url"].is_null());
}

fn two_networks_on(c: &Controller) {
    c.set_profiles(vec![spec("a", Mode::On, 1, json!({})), spec("b", Mode::On, 2, json!({}))]).unwrap();
    for id in ["a", "b"] {
        let net = json!({
            "self_v4": "100.108.0.1", "domain": "netbird.cloud", "prefixes": ["100.108.0.0/16"],
            "peers": [{"name": format!("{id}-nas.netbird.cloud"), "v4": "100.108.0.2", "online": true}],
            "exit_node": "gw",
            "exit_nodes": [{"id": "gw", "name": "gw", "peers": [format!("{id}-nas.netbird.cloud")]}],
        });
        c.runtime.engine_mut().update_network(id, serde_json::from_value(net).unwrap());
    }
}

#[test]
fn devices_show_collisions_and_overrides() {
    let s = Setup::new();
    let c = &s.c;
    two_networks_on(c);
    let dev = s.status()["profiles"][1]["devices"][0].clone();
    assert_eq!((dev["dns"].as_str(), dev["v4"].as_str()), (Some("b-nas.netbird.cloud"), Some("100.108.0.2")));
    assert_eq!(dev["qualified_v6"], "fd00:1:2:2::646c:2", "works next to its own address");
    assert_eq!(dev["collisions"][0]["profile"], "a");
    assert_eq!(dev["collisions"][0]["peer"], "a-nas.netbird.cloud");
    assert_eq!(dev["collisions"][0]["other_wins"], true);

    let mut b = spec("b", Mode::On, 2, json!({}));
    b.overrides.insert("b-nas.netbird.cloud".into(), PeerOverride::Qualified);
    c.set_profiles(vec![spec("a", Mode::On, 1, json!({})), b]).unwrap();
    let dev = s.status()["profiles"][1]["devices"][0].clone();
    assert_eq!(dev["dns"], "b-nas.b.netbird6");
    assert_eq!(dev["v6"], "fd00:1:2:2::646c:2");
    assert!(dev["v4"].is_null());
    assert_eq!(dev["network_v4"], "100.108.0.2");
    assert!(dev["collisions"].as_array().unwrap().is_empty());
}

#[test]
fn the_internet_is_blocked_unless_the_exit_carries_it() {
    let s = Setup::new();
    let c = &s.c;
    let captured = || c.vpn_config().routes.iter().any(|r| r.prefix_len() == 0);
    let exit = || s.status()["exit_node"].clone();
    c.set_exit_node(Some(ExitChoice { profile: "b".into(), node: "gw".into() })).unwrap();
    assert!(captured(), "no such profile yet");
    assert!(c.set_profiles(vec![spec("b", Mode::On, 0, json!({}))]).is_err());
    assert!(captured(), "a bad profile list doesn't let traffic out either");

    let off = || vec![spec("b", Mode::Off, 2, json!({}))];
    c.set_profiles(off()).unwrap();
    assert!(!captured(), "turned off by the user");
    c.set_profiles(vec![spec("b", Mode::On, 2, json!({}))]).unwrap();
    assert_eq!(s.calls(), ["gw", "start"].map(|x| format!("{x} b")));
    assert!(captured(), "held back from the start");
    assert_eq!((&exit()["active"], &exit()["blocked"]), (&json!(false), &json!(true)));
    s.state(0, "b", "needs_login");
    assert!(captured(), "no page yet, maybe never: there could be a key");
    s.event(0, "b", json!({ "type": "login_url", "url": "https://login" }));
    assert!(!captured(), "the browser has to reach the login page");
    assert_eq!(exit()["blocked"], false);
    s.state(0, "b", "needs_approval");
    assert!(captured(), "nothing to open, so no reason to let traffic out");

    s.state(0, "b", "connected");
    two_networks_on(c);
    assert!(captured());
    assert_eq!(exit(), json!({"profile": "b", "node": "gw", "name": "gw", "active": true, "blocked": false, "offered": true}));
    c.set_exit_node(Some(ExitChoice { profile: "b".into(), node: "gw2".into() })).unwrap();
    assert_eq!(exit()["blocked"], true, "until the network has switched");
    c.set_exit_node(Some(ExitChoice { profile: "b".into(), node: "gw".into() })).unwrap();
    s.event(0, "b", json!({ "type": "state", "state": "error", "error": "x" }));
    assert!(captured(), "trouble doesn't open another way out");

    let server = s.server.lock().unwrap();
    let done = c.sign_out("b");
    assert!(captured() && exit()["blocked"] == true);
    drop(server);
    done.recv_timeout(SOON).unwrap().unwrap();
    c.set_exit_node(None).unwrap();
    assert!(!captured() && exit().is_null());
}

#[test]
fn link_local_resolvers_keep_their_interface() {
    // The form Android's DnsServers.java sends.
    let a: SocketAddr = "[fe80:0:0:0:0:0:0:1%7]:53".parse().unwrap();
    assert!(matches!(a, SocketAddr::V6(a) if a.scope_id() == 7));
}

#[test]
fn rejects_invalid_configuration() {
    let s = Setup::new();
    assert!(s.c.set_profiles(vec![spec("a", Mode::On, 0, json!({}))]).is_err());
    let config = Config { ula_prefix: "fd00:1:2::".into(), mtu: 576, state_dir: "/nonexistent".into(), aaaa_hint_route: true };
    assert!(Controller::new(config, crate::go_factory(), Box::new(|_| {})).is_err());
}

#[test]
fn exit_policy_picks_first_online_and_respects_on_vs_always_on() {
    let s = Setup::new();
    let c = &s.c;
    let captured = || c.vpn_config().routes.iter().any(|r| r.prefix_len() == 0);
    c.set_profiles(vec![spec("a", Mode::Qualified, 1, json!({})), spec("b", Mode::Qualified, 2, json!({}))]).unwrap();

    // Profile a's exit node is offline; profile b's exit node is online and active.
    let net_a_off: NetworkState = serde_json::from_value(json!({
        "self_v4": "100.108.0.1", "prefixes": ["100.108.0.0/16"],
        "peers": [{"name": "gw-a.netbird.cloud", "v4": "100.108.0.2", "online": false}],
        "exit_nodes": [{"id": "gw-a", "name": "gw-a", "peers": ["gw-a.netbird.cloud"]}],
    }))
    .unwrap();
    let net_b_on: NetworkState = serde_json::from_value(json!({
        "self_v4": "100.64.0.1", "prefixes": ["100.64.0.0/10"],
        "peers": [{"name": "gw-b.ts.net", "v4": "100.64.0.2", "online": true}],
        "exit_node": "gw-b",
        "exit_nodes": [{"id": "gw-b", "name": "gw-b", "peers": ["gw-b.ts.net"]}],
    }))
    .unwrap();
    c.runtime.engine_mut().update_network("a", net_a_off);
    c.runtime.engine_mut().update_network("b", net_b_on);

    let nodes = vec![ExitChoice { profile: "a".into(), node: "gw-a".into() }, ExitChoice { profile: "b".into(), node: "gw-b".into() }];
    c.set_exit_policy(ExitPolicy { mode: ExitMode::On, nodes: nodes.clone() }).unwrap();
    let st = s.status();
    assert_eq!(st["exit_node"]["profile"], "b", "skips offline first node and picks first online");
    assert_eq!(st["exit_node"]["active"], true);
    assert!(captured());

    // Now b also goes offline: On mode falls back to direct internet (not blocked).
    let net_b_off: NetworkState = serde_json::from_value(json!({
        "self_v4": "100.64.0.1", "prefixes": ["100.64.0.0/10"],
        "peers": [{"name": "gw-b.ts.net", "v4": "100.64.0.2", "online": false}],
        "exit_nodes": [{"id": "gw-b", "name": "gw-b", "peers": ["gw-b.ts.net"]}],
    }))
    .unwrap();
    c.runtime.engine_mut().update_network("b", net_b_off);
    s.sinks.lock().unwrap()[1].network_changed("b");
    assert!(!captured(), "On mode should not block internet when all enabled exit nodes are offline");
    assert_eq!(s.status()["exit_node"]["blocked"], false);

    // Switching to AlwaysOn blocks internet while no enabled exit node is online.
    c.set_exit_policy(ExitPolicy { mode: ExitMode::AlwaysOn, nodes }).unwrap();
    assert!(captured(), "AlwaysOn must block internet when no enabled exit node is online");
    assert_eq!(s.status()["exit_node"]["blocked"], true);
}
