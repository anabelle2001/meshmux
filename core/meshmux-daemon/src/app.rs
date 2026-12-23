//! The running daemon.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use meshmux::runtime::TunDevice;
use meshmux::{Mode, MIN_MTU};
use meshmux_host::{go_factory, Config as HostConfig, Controller, ExitMode, ExitPolicy, SignOut};
use serde_json::{json, Value};

use crate::config::Store;
use crate::control::{self, Request, Server};
use crate::status::{DaemonStatus, Exit, Profile};
use crate::system::{System, INTERNET_PROBLEM};

pub struct App {
    pub store: Store,
    pub controller: Arc<Controller>,
    system: Box<dyn System>,
    server: Server,
    events: Receiver<Value>,
    /// What is wrong with the interface, and when that was last looked at.
    problems: Vec<String>,
    checked: Instant,
    dns_domains: Vec<String>,
    upstream: Upstream,
    /// The exit policy last given to the controller.
    exit_policy: ExitPolicy,
    /// The sign-out of a profile that is being removed.
    removing: Option<SignOut>,
    /// See [`Profile::login_pages`], by profile id.
    login_pages: HashMap<String, u64>,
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
    /// `open` makes the tunnel's interface. It is told whether internet traffic
    /// will go through an exit node, in which case blocks left over from a
    /// crash should stay in place.
    pub fn start(
        store: Store,
        state_dir: PathBuf,
        open: impl FnOnce(bool) -> Result<(Box<dyn System>, Arc<dyn TunDevice>), String>,
        upstream: Option<Vec<SocketAddr>>,
        socket: PathBuf,
    ) -> Result<Self, String> {
        let server = Server::bind(socket)?; // also makes sure we are the only one here
        store.remove_orphans(&state_dir);
        let (tx, events) = channel();
        let tx = Mutex::new(tx);
        let controller = Controller::new(
            // Desktop systems don't hide AAAA answers the way Android's resolver does.
            HostConfig { ula_prefix: store.config.ula_prefix.clone(), mtu: MIN_MTU, state_dir, aaaa_hint_route: false },
            go_factory(),
            Box::new(move |event| {
                let _ = tx.lock().unwrap().send(event);
            }),
        )?;
        let (system, device) = open(store.uses_exit_node())?;
        controller.set_dns_socket_binder(system.dns_socket_binder());
        controller.attach_device(device).map_err(|e| e.to_string())?;
        let dns: Vec<IpAddr> = controller.vpn_config().dns_servers;
        let upstream = match upstream {
            Some(servers) => {
                controller.set_upstream_dns(servers);
                Upstream::Fixed
            }
            None => Upstream::System(Vec::new()),
        };

        let mut app = Self {
            store,
            controller,
            system,
            server,
            events,
            problems: Vec::new(),
            checked: Instant::now(),
            dns_domains: Vec::new(),
            upstream,
            exit_policy: ExitPolicy::default(),
            removing: None,
            login_pages: HashMap::new(),
            log: VecDeque::new(),
            login_page: None,
        };
        let name = app.system.name().to_owned();
        app.note(format!("TUN {name} up; DNS {}", dns.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", ")));
        app.update_upstream();
        if app.store.uses_exit_node() {
            // Until the clients have been started and the real policy is known.
            app.controller.hold_internet();
            app.apply_network();
        }
        app.apply_profiles();
        app.apply_network();
        Ok(app)
    }

    pub fn interface_name(&self) -> &str {
        self.system.name()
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
        if self.store.config.exit_policy != self.exit_policy {
            self.exit_policy = self.store.config.exit_policy.clone();
            if let Err(e) = self.controller.set_exit_policy(self.exit_policy.clone()) {
                self.note(e);
            }
        }
        if let Err(e) = self.controller.set_profiles(self.store.specs()) {
            self.note(format!("profiles rejected: {e}"));
        }
    }

    fn update_upstream(&mut self) {
        let Upstream::System(current) = &mut self.upstream else { return };
        let servers = self.system.resolvers(&self.controller.vpn_config().dns_servers);
        if servers != *current {
            *current = servers.clone();
            self.note(format!("upstream DNS {servers:?}"));
            self.controller.set_upstream_dns(servers);
        }
    }

    fn apply_network(&mut self) {
        match self.system.reopen() {
            Ok(None) => {}
            Ok(Some(tun)) => {
                self.note(format!("{} was deleted; made a new one", self.system.name()));
                self.dns_domains.clear();
                if let Err(e) = self.controller.attach_device(tun) {
                    self.note(e.to_string());
                }
            }
            Err(e) => self.note(format!("{} was deleted: {e}", self.system.name())),
        }
        let cfg = self.controller.vpn_config();
        let mut problems = self.system.apply(&cfg);
        problems.extend(self.apply_dns(&cfg.dns_servers));
        if problems != self.problems {
            problems.iter().for_each(|e| self.note(e.clone()));
            if problems.is_empty() {
                self.note("the network is set up after all".into());
            }
            self.problems = problems;
        }
        self.checked = Instant::now();
    }

    /// Sends our names, and only those, to the core's resolver.
    fn apply_dns(&mut self, servers: &[IpAddr]) -> Option<String> {
        let mut domains = vec!["netbird6".to_string(), "tailscale6".to_string()];
        if self.store.config.enabled {
            let on = self.status().profiles.into_iter().filter(|p| p.mode == Mode::On);
            domains.extend(on.filter_map(|p| p.status.domain));
        }
        domains.dedup();
        if domains == self.dns_domains {
            return None;
        }
        match self.system.split_dns(servers, &domains) {
            Some(Err(e)) => return Some(format!("couldn't set up split DNS: {e}")),
            Some(Ok(())) => self.note(format!("split DNS: {} -> {:?}", self.system.name(), domains)),
            None => {}
        }
        self.dns_domains = domains;
        None
    }

    /// Handles queued core events and control requests. Call often.
    pub fn pump(&mut self) {
        while let Some((req, reply)) = self.server.next() {
            if let Request::Logout { profile } = &req {
                // Talks to the network's servers, so don't hold up the loop.
                let id = self.store.find(profile).map(|i| self.store.config.profiles[i].id.clone());
                let (controller, name) = (self.controller.clone(), profile.clone());
                std::thread::spawn(move || {
                    let done = id.and_then(|id| controller.sign_out(&id).recv().unwrap_or(Ok(())));
                    let _ = reply.send(match done {
                        Ok(()) => Ok(json!(format!("{name} is logged out"))),
                        Err(e) => Err(format!("{name} is logged out here, but {e}")),
                    });
                });
                continue;
            }
            let result = self.handle(&req);
            match self.removing.take() {
                None => drop(reply.send(result)),
                Some(done) => drop(std::thread::spawn(move || {
                    let left_over = done.recv().unwrap_or(Ok(())).err();
                    reply.send(match (result, left_over) {
                        (Ok(msg), Some(e)) => Ok(json!(format!("{}, but {e}", msg.as_str().unwrap_or("done")))),
                        (result, _) => result,
                    })
                })),
            }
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
                        Some("login_url") if e["url"] == "" => {
                            self.note(format!("{name}: login not finished; log in again to get a new page"))
                        }
                        Some("login_url") => {
                            let url = e["url"].as_str().unwrap_or("?");
                            let code = e["code"].as_str().map(|c| format!(" (code {c})")).unwrap_or_default();
                            self.note(format!("{name}: log in at {url}{code}"));
                            if e["requested"] == true {
                                *self.login_pages.entry(event["id"].as_str().unwrap_or("").to_owned()).or_default() += 1;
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
            return Ok(json!(self.status()));
        }
        if let Request::Ping = req {
            self.ping();
            return Ok(json!("ok"));
        }
        if let Request::Login { profile } = req {
            let id = self.store.config.profiles[self.store.find(profile)?].id.clone();
            return self.controller.login(&id).map(|_| json!("getting a login page"));
        }
        if (matches!(req, Request::ExitNode { node: Some(_), .. })
            || matches!(req, Request::ExitPolicy { mode, .. } if *mode != ExitMode::Disabled))
            && !self.system.can_use_exit_node()
        {
            return Err("exit nodes don't work on this system yet".into());
        }
        let removed = match req {
            Request::Remove { profile } => Some(self.store.config.profiles[self.store.find(profile)?].id.clone()),
            _ => None,
        };
        let status = self.status();
        let msg = control::apply(&mut self.store, Some(&status), req)?;
        self.note(msg.clone());
        if let Some(id) = removed {
            self.removing = Some(self.controller.forget(&id));
        }
        self.apply_profiles();
        self.apply_network();
        let enabling_exit = matches!(req, Request::ExitNode { node: Some(_), .. })
            || matches!(req, Request::ExitPolicy { mode, .. } if *mode != ExitMode::Disabled);
        match (enabling_exit, self.internet_problem()) {
            (true, Some(problem)) => Err(format!("{msg}, but internet traffic may still go out directly ({problem})")),
            _ => Ok(json!(msg)),
        }
    }

    /// Why internet traffic may take the wrong way, if it may.
    fn internet_problem(&self) -> Option<&String> {
        self.problems.iter().find(|p| p.starts_with(INTERNET_PROBLEM))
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
        let Some(profile) = self.store.config.profiles.get(index).map(|p| p.id.clone()) else { return index };
        self.request(Request::Move { profile, up: delta < 0 });
        to as usize
    }

    /// The controller's status plus what only the configuration knows.
    pub fn status(&self) -> DaemonStatus {
        let core = self.controller.status();
        let profiles = self.store.config.profiles.iter().map(|p| Profile {
            name: p.name.clone(),
            label: p.label.clone(),
            kind: p.kind,
            mode: p.mode,
            login_pages: self.login_pages.get(&p.id).copied().unwrap_or(0),
            status: core.profiles.iter().find(|s| s.id == p.id).cloned().unwrap_or_default(),
        });
        DaemonStatus {
            enabled: self.store.config.enabled,
            profiles: profiles.collect(),
            conflicts: core.conflicts,
            problems: self.problems.clone(),
            can_use_exit_node: self.system.can_use_exit_node(),
            exit_policy: core.exit_policy,
            exit_node: core.exit_node.map(|status| Exit { status, problem: self.internet_problem().cloned() }),
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.controller.shutdown();
    }
}
