//! The running daemon, shared by the TUI and headless mode.

use std::collections::VecDeque;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

use meshmux::{Mode, VpnConfig};
use meshmux_host::{go_factory, Config as HostConfig, Controller};
use serde_json::Value;

use crate::config::Store;
use crate::net;

pub struct App {
    pub store: Store,
    pub controller: Arc<Controller>,
    pub ifname: String,
    events: Receiver<Value>,
    applied: Option<VpnConfig>,
    dns_domains: Vec<String>,
    /// Recent notable events, newest last.
    pub log: VecDeque<String>,
}

impl App {
    pub fn start(store: Store, state_dir: PathBuf, ifname: &str, upstream: Option<Vec<std::net::SocketAddr>>) -> Result<Self, String> {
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
        let upstream = upstream.unwrap_or_else(|| net::system_resolvers(&dns));
        controller.set_upstream_dns(&upstream.iter().map(|s| s.to_string()).collect::<Vec<_>>());

        let mut app = Self {
            store,
            controller,
            ifname: ifname.to_owned(),
            events,
            applied: None,
            dns_domains: Vec::new(),
            log: VecDeque::new(),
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
                if conf.mode == Mode::On {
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

    /// Handles queued core events. Call often.
    pub fn pump(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event["type"].as_str() {
                Some("vpn_config_changed") | Some("conflicts_changed") => self.apply_network(),
                Some("profile") => {
                    let name = self.name_of(event["id"].as_str().unwrap_or(""));
                    let e = &event["event"];
                    match e["type"].as_str() {
                        Some("login_url") => self.note(format!("{name}: log in at {}", e["url"].as_str().unwrap_or("?"))),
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

    pub fn set_mode(&mut self, index: usize, mode: Mode) {
        let Some(p) = self.store.config.profiles.get_mut(index) else { return };
        if p.mode == mode {
            return;
        }
        p.mode = mode;
        let msg = format!("{} -> {mode:?}", p.name);
        if let Err(e) = self.store.save() {
            self.note(e);
        }
        self.note(msg);
        self.apply_profiles();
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

    pub fn status(&self) -> Value {
        self.controller.status()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.controller.shutdown();
    }
}
