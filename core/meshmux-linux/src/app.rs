//! The running daemon, shared by the TUI and headless mode.

use std::collections::VecDeque;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

use meshmux::{Mode, VpnConfig};
use meshmux_host::{go_factory, ExitChoice, Config as HostConfig, Controller};
use serde_json::{json, Value};

use crate::config::Store;
use crate::control::{self, Request, Server};
use crate::net;

pub struct App {
    pub store: Store,
    pub controller: Arc<Controller>,
    pub ifname: String,
    state_dir: PathBuf,
    server: Server,
    events: Receiver<Value>,
    applied: Option<VpnConfig>,
    dns_domains: Vec<String>,
    /// The choice last given to the controller.
    exit_node: Option<ExitChoice>,
    /// Recent notable events, newest last.
    pub log: VecDeque<String>,
    /// A page the user asked for, for the TUI to open.
    pub login_page: Option<String>,
}

impl App {
    pub fn start(store: Store, state_dir: PathBuf, ifname: &str, upstream: Option<Vec<std::net::SocketAddr>>, socket: PathBuf) -> Result<Self, String> {
        let server = Server::bind(socket)?;
        let (tx, events) = channel();
        let tx = Mutex::new(tx);
        let controller = Controller::new(
            HostConfig { ula_prefix: store.config.ula_prefix.clone(), mtu: 1280, state_dir: state_dir.clone() },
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
        let upstream = upstream.unwrap_or_else(|| net::system_resolvers(&dns));
        controller.set_upstream_dns(&upstream.iter().map(|s| s.to_string()).collect::<Vec<_>>());

        let mut app = Self {
            store,
            controller,
            ifname: ifname.to_owned(),
            state_dir,
            server,
            events,
            applied: None,
            dns_domains: Vec::new(),
            exit_node: None,
            log: VecDeque::new(),
            login_page: None,
        };
        app.note(format!("TUN {ifname} up; DNS {}; upstream {:?}", dns.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", "), upstream));
        app.apply_profiles();
        app.apply_network();
        Ok(app)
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
        if let Err(e) = self.controller.set_profiles(self.store.specs()) {
            self.note(format!("profiles rejected: {e}"));
        }
        if self.store.config.exit_node != self.exit_node {
            self.exit_node = self.store.config.exit_node.clone();
            if let Err(e) = self.controller.set_exit_node(self.exit_node.clone()) {
                self.note(e);
            }
        }
    }

    fn apply_network(&mut self) {
        let cfg = self.controller.vpn_config();
        for e in net::apply(&self.ifname, &cfg, self.applied.as_ref()) {
            self.note(e);
        }
        self.applied = Some(cfg.clone());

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
            match net::configure_resolved(&self.ifname, &cfg.dns_servers, &domains) {
                Some(Ok(())) => self.note(format!("systemd-resolved: {} -> {:?}", self.ifname, domains)),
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
                    let _ = reply.send(id.and_then(|id| controller.logout(&id)).map(|_| json!(format!("{name} is logged out"))));
                });
                continue;
            }
            let _ = reply.send(self.handle(&req));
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
        self.apply_profiles();
        self.apply_network();
        if let Some(id) = removed {
            let _ = std::fs::remove_dir_all(self.state_dir.join(id));
        }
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
        net::exit_off();
        self.controller.shutdown();
    }
}
