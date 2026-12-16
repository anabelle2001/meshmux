//! The running daemon, shared by the TUI and headless mode.

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use meshmux::Mode;
use meshmux_host::{go_factory, ExitChoice, Config as HostConfig, Controller};
use serde_json::{json, Value};

use crate::config::Store;
use crate::control::{self, Request, Server};
use crate::net::{self, Interface};

pub struct App {
    pub store: Store,
    pub controller: Arc<Controller>,
    interface: Interface,
    server: Server,
    events: Receiver<Value>,
    /// What is wrong with the interface, and when that was last looked at.
    problems: Vec<String>,
    checked: Instant,
    dns_domains: Vec<String>,
    upstream: Upstream,
    /// The choice last given to the controller.
    exit_node: Option<ExitChoice>,
    /// Recent notable events, newest last.
    pub log: VecDeque<String>,
    /// A page the user asked for, for the TUI to open.
    pub login_page: Option<String>,
}

/// Resolvers for names that aren't ours.
enum Upstream {
    /// Given on the command line.
    Fixed,
    /// The machine's, which change as it moves between networks.
    System(Vec<SocketAddr>),
}

/// How often to look after things that change behind our back, and to retry
/// what failed.
const CHECK: Duration = Duration::from_secs(10);

impl App {
    pub fn start(store: Store, state_dir: PathBuf, ifname: &str, upstream: Option<Vec<SocketAddr>>, socket: PathBuf) -> Result<Self, String> {
        let server = Server::bind(socket)?;
        let (tx, events) = channel();
        let tx = Mutex::new(tx);
        let controller = Controller::new(
            HostConfig { ula_prefix: store.config.ula_prefix.clone(), mtu: 1280, state_dir },
            go_factory(),
            Box::new(move |event| {
                let _ = tx.lock().unwrap().send(event);
            }),
        )?;
        // glibc doesn't hide AAAA answers the way Android's resolver does.
        controller.runtime.engine_mut().aaaa_hint_route = false;

        let fd = net::open_tun(ifname).map_err(|e| format!("opening TUN {ifname}: {e} (needs CAP_NET_ADMIN)"))?;
        controller.runtime.attach_tun(fd).map_err(|e| e.to_string())?;
        let dns: Vec<IpAddr> = controller.vpn_config().dns_servers;
        let upstream = match upstream {
            Some(servers) => {
                controller.runtime.set_upstream_dns(servers);
                Upstream::Fixed
            }
            None => Upstream::System(Vec::new()),
        };

        let mut app = Self {
            store,
            controller,
            interface: Interface::new(ifname),
            server,
            events,
            problems: Vec::new(),
            checked: Instant::now(),
            dns_domains: Vec::new(),
            upstream,
            exit_node: None,
            log: VecDeque::new(),
            login_page: None,
        };
        app.note(format!("TUN {ifname} up; DNS {}", dns.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", ")));
        app.update_upstream();
        app.apply_profiles();
        app.apply_network();
        Ok(app)
    }

    pub fn interface_name(&self) -> &str {
        self.interface.name()
    }

    pub fn note(&mut self, msg: String) {
        if self.log.back() == Some(&msg) {
            return;
        }
        if self.log.len() >= 200 {
            self.log.pop_front();
        }
        self.log.push_back(msg);
    }

    fn apply_profiles(&mut self) {
        // First, so that internet traffic is held back from the start.
        if self.store.config.exit_node != self.exit_node {
            self.exit_node = self.store.config.exit_node.clone();
            if let Err(e) = self.controller.set_exit_node(self.exit_node.clone()) {
                self.note(e);
            }
        }
        if let Err(e) = self.controller.set_profiles(self.store.specs()) {
            self.note(format!("profiles rejected: {e}"));
        }
    }

    fn update_upstream(&mut self) {
        let Upstream::System(current) = &mut self.upstream else { return };
        let servers = net::system_resolvers(&self.controller.vpn_config().dns_servers);
        if servers != *current {
            *current = servers.clone();
            self.note(format!("upstream DNS {servers:?}"));
            self.controller.runtime.set_upstream_dns(servers);
        }
    }

    fn apply_network(&mut self) {
        let cfg = self.controller.vpn_config();
        let problems = self.interface.apply(&cfg);
        if problems != self.problems {
            problems.iter().for_each(|e| self.note(e.clone()));
            if problems.is_empty() {
                self.note("the interface is set up after all".into());
            }
            self.problems = problems;
        }
        self.checked = Instant::now();

        let mut domains = vec!["netbird6".to_string(), "tailscale6".to_string()];
        if let Some(profiles) = self.controller.status()["profiles"].as_array() {
            for (p, conf) in profiles.iter().zip(&self.store.config.profiles) {
                if conf.mode == Mode::On && self.store.config.enabled {
                    if let Some(d) = p["domain"].as_str() {
                        domains.push(d.to_string());
                    }
                }
            }
        }
        domains.dedup();
        if domains != self.dns_domains {
            match net::configure_resolved(self.interface.name(), &cfg.dns_servers, &domains) {
                Some(Ok(())) => self.note(format!("systemd-resolved: {} -> {:?}", self.interface.name(), domains)),
                Some(Err(e)) => self.note(format!("couldn't set up split DNS: {e}")),
                None => {}
            }
            self.dns_domains = domains;
        }
    }

    /// Handles queued core events and control requests. Call often.
    pub fn pump(&mut self) {
        while let Some((req, reply)) = self.server.next() {
            if let Request::Logout { profile } = &req {
                // Talks to the network's servers, so don't hold up the loop.
                let id = control::index(&self.store, profile).map(|i| self.store.config.profiles[i].id.clone());
                let (controller, name) = (self.controller.clone(), profile.clone());
                std::thread::spawn(move || {
                    let done = id.and_then(|id| controller.sign_out(&id).recv().unwrap_or(Ok(())));
                    let _ = reply.send(done.map(|_| json!(format!("{name} is logged out"))));
                });
                continue;
            }
            let _ = reply.send(self.handle(&req));
        }
        if self.checked.elapsed() >= CHECK {
            self.update_upstream();
            self.apply_network();
        }
        while let Ok(event) = self.events.try_recv() {
            match event["type"].as_str() {
                Some("vpn_config_changed") | Some("conflicts_changed") => self.apply_network(),
                Some("profile") => {
                    let name = self.name_of(event["id"].as_str().unwrap_or(""));
                    let e = &event["event"];
                    match e["type"].as_str() {
                        Some("login_url") if e["url"] == "" => self.note(format!("{name}: login not finished; log in again to get a new page")),
                        Some("login_url") => {
                            let url = e["url"].as_str().unwrap_or("?");
                            let code = e["code"].as_str().map(|c| format!(" (code {c})")).unwrap_or_default();
                            self.note(format!("{name}: log in at {url}{code}"));
                            if e["requested"] == true {
                                self.login_page = Some(url.to_string());
                            }
                        }
                        Some("state") => {
                            let mut msg = format!("{name}: {}", e["state"].as_str().unwrap_or("?"));
                            if let Some(err) = e["error"].as_str() {
                                msg.push_str(&format!(" ({err})"));
                            }
                            self.note(msg);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    fn name_of(&self, id: &str) -> String {
        self.store.config.profiles.iter().find(|p| p.id == id).map_or_else(|| id.to_string(), |p| p.name.clone())
    }

    /// Carries out a request, from the control socket or the TUI.
    pub fn handle(&mut self, req: &Request) -> Result<Value, String> {
        if let Request::Status = req {
            return Ok(self.status());
        }
        if let Request::Ping = req {
            self.ping();
            return Ok(json!("ok"));
        }
        if let Request::Login { profile } = req {
            let id = self.store.config.profiles[control::index(&self.store, profile)?].id.clone();
            return self.controller.login(&id).map(|_| json!("getting a login page"));
        }
        let removed = match req {
            Request::Remove { profile } => Some(self.store.config.profiles[control::index(&self.store, profile)?].id.clone()),
            _ => None,
        };
        let status = self.controller.status();
        let msg = control::apply(&mut self.store, Some(&status), req)?;
        self.note(msg.clone());
        if let Some(id) = removed {
            self.controller.forget(&id);
        }
        self.apply_profiles();
        self.apply_network();
        Ok(json!(msg))
    }

    /// [`App::handle`] for the TUI: problems go to the event log.
    pub fn request(&mut self, req: Request) {
        if let Err(e) = self.handle(&req) {
            self.note(e);
        }
    }

    pub fn ping(&self) {
        for p in &self.store.config.profiles {
            self.controller.measure_latency(&p.id);
        }
    }

    pub fn set_mode(&mut self, index: usize, mode: Mode) {
        let Some(p) = self.store.config.profiles.get(index) else { return };
        if p.mode != mode {
            self.request(Request::Mode { profile: p.id.clone(), mode });
        }
    }

    /// Moves a profile up (-1) or down (+1) the priority list.
    pub fn move_profile(&mut self, index: usize, delta: isize) -> usize {
        let to = index as isize + delta;
        let len = self.store.config.profiles.len() as isize;
        if to < 0 || to >= len {
            return index;
        }
        self.store.config.profiles.swap(index, to as usize);
        if let Err(e) = self.store.save() {
            self.note(e);
        }
        self.apply_profiles();
        to as usize
    }

    /// The controller's status plus what only the configuration knows.
    pub fn status(&self) -> Value {
        let mut s = self.controller.status();
        if !s["exit_node"].is_null() {
            let problem = self.problems.iter().find(|p| p.starts_with(net::INTERNET_PROBLEM));
            s["exit_node"]["problem"] = json!(problem);
        }
        s["enabled"] = json!(self.store.config.enabled);
        for (out, p) in s["profiles"].as_array_mut().into_iter().flatten().zip(&self.store.config.profiles) {
            out["name"] = json!(p.name);
            out["label"] = json!(p.label);
            out["kind"] = json!(p.kind);
            out["mode"] = json!(p.mode);
        }
        s
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.controller.shutdown();
    }
}
