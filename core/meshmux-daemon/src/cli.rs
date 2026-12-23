//! The command line's commands. They talk to a running daemon over its control
//! connection. Without one they edit the configuration, which the next start
//! picks up.

use std::path::Path;
use std::time::Duration;

use clap::{Subcommand, ValueEnum};
use meshmux::{Kind, Mode, PeerOverride};
use meshmux_host::{ExitMode, State};
use serde_json::{json, Value};

use crate::control::{self, Request};
use crate::status::DaemonStatus;
use crate::{config, show};

#[derive(Clone, Copy, ValueEnum)]
pub enum KindArg {
    Netbird,
    Tailscale,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ModeArg {
    Off,
    Qualified,
    On,
}

impl From<ModeArg> for Mode {
    fn from(m: ModeArg) -> Mode {
        match m {
            ModeArg::Off => Mode::Off,
            ModeArg::Qualified => Mode::Qualified,
            ModeArg::On => Mode::On,
        }
    }
}

#[derive(Subcommand)]
pub enum Command {
    /// Add a profile (starts Off).
    Add {
        kind: KindArg,
        /// DNS label used in Qualified names: `<peer>.<label>.netbird6`
        label: String,
        #[arg(long)]
        name: Option<String>,
        /// Device name shown in the network's admin panel.
        #[arg(long)]
        hostname: Option<String>,
        #[arg(long)]
        management_url: Option<String>,
        #[arg(long)]
        setup_key: Option<String>,
        #[arg(long)]
        control_url: Option<String>,
        #[arg(long)]
        auth_key: Option<String>,
    },
    /// Remove a profile and its state.
    Remove { profile: String },
    /// List profiles, whether or not the tunnel is running.
    List,
    /// Set how a profile is exposed.
    Mode { profile: String, mode: ModeArg },
    /// Turn everything on, with each profile in its own mode.
    Up,
    /// Disconnect everything, keeping the modes for the next `up`.
    Down,
    /// What is connected, and what needs attention.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Log in to a profile: prints the address to open and waits.
    Login { profile: String },
    /// Log a profile out and forget its account on this machine. Unless it is
    /// Off it starts over: it asks for a login, or joins again with its key.
    Logout { profile: String },
    /// List the devices on every network, or on one.
    Devices { profile: Option<String> },
    /// Show one device, or decide what to do about its address collision.
    Device {
        profile: String,
        device: String,
        /// Use only its Qualified name, leaving its address to the other device.
        #[arg(long, group = "choice")]
        use_qualified: bool,
        /// Stop warning about its address collision.
        #[arg(long, group = "choice")]
        ignore: bool,
        /// Undo either of the above.
        #[arg(long, group = "choice")]
        reset: bool,
    },
    /// List exit nodes, or send internet traffic through one.
    ExitNode {
        /// An exit node's name, or "off".
        node: Option<String>,
        /// Which network, if several have an exit node of that name.
        #[arg(long)]
        profile: Option<String>,
    },
    /// Change what a profile is called here.
    Rename {
        profile: String,
        /// The new DNS label.
        label: String,
        #[arg(long)]
        name: Option<String>,
    },
}

/// What the commands need to know about the machine.
pub struct Host<'a> {
    /// The daemon's directory.
    pub dir: &'a Path,
    /// Where the daemon listens.
    pub socket: &'a Path,
    /// What this machine is called.
    pub hostname: fn() -> String,
    /// Lets internet traffic out again if a crash left it blocked.
    pub release_internet: fn() -> Result<(), String>,
}

pub fn run(command: Command, host: &Host) -> Result<(), String> {
    let (dir, socket) = (host.dir, host.socket);
    // Carries out a change, through the running tunnel if there is one.
    let change = |req: Request| -> Result<(), String> {
        let msg = match control::call(socket, &req)? {
            Some(reply) => reply.as_str().unwrap_or("done").to_string(),
            None => {
                let mut store = config::Store::open(dir)?;
                let gone = match &req {
                    Request::Remove { profile } => store.find(profile).ok().map(|i| store.config.profiles[i].id.clone()),
                    _ => None,
                };
                let msg = control::apply(&mut store, None, &req)?;
                if let Some(id) = gone {
                    let _ = std::fs::remove_dir_all(dir.join("profiles").join(id));
                    println!("The device stays registered with the network until you delete it there.");
                }
                if matches!(
                    req,
                    Request::ExitNode { node: None, .. }
                        | Request::ExitPolicy { mode: ExitMode::Disabled, .. }
                        | Request::Enable { on: false }
                ) {
                    (host.release_internet)().map_err(|e| format!("{msg}, but couldn't release internet block: {e}"))?;
                }
                format!("{msg}\n(meshmux isn't running; this applies when it starts)")
            }
        };
        println!("{msg}");
        Ok(())
    };
    let status = || control::status(socket)?.ok_or_else(|| format!("meshmux isn't running (no {})", socket.display()));
    match command {
        Command::Add { kind, label, name, hostname, management_url, setup_key, control_url, auth_key } => {
            let mut backend = json!({ "hostname": hostname.unwrap_or_else(host.hostname) });
            let mut set = |k: &str, v: Option<String>| {
                if let Some(v) = v {
                    backend[k] = Value::String(v);
                }
            };
            let kind = match kind {
                KindArg::Netbird => {
                    set("management_url", management_url);
                    set("setup_key", setup_key);
                    Kind::NetBird
                }
                KindArg::Tailscale => {
                    set("control_url", control_url);
                    set("auth_key", auth_key);
                    Kind::Tailscale
                }
            };
            change(Request::Add { name: name.unwrap_or_else(|| label.clone()), kind, label, backend })?;
        }
        Command::Remove { profile } => change(Request::Remove { profile })?,
        Command::Mode { profile, mode } => change(Request::Mode { profile, mode: mode.into() })?,
        Command::Up => change(Request::Enable { on: true })?,
        Command::Down => change(Request::Enable { on: false })?,
        Command::Logout { profile } => change(Request::Logout { profile })?,
        Command::List => match control::status(socket)? {
            Some(s) => show::profiles(&s),
            None => {
                for p in config::Store::open(dir)?.config.profiles {
                    println!("{:<14} {:<10} {:<10} {}", p.name, p.label, p.kind, p.mode);
                }
            }
        },
        Command::Status { json: true } => println!("{}", serde_json::to_string_pretty(&status()?).expect("status serializes")),
        Command::Status { json: false } => show::status(&status()?),
        Command::Login { profile } => {
            let s = status()?;
            let p = s.find(&profile)?;
            if p.mode != Mode::Off && !p.connected() {
                control::call(socket, &Request::Login { profile: profile.clone() })?;
            }
            login(&status, &profile)?;
        }
        Command::Devices { profile } => {
            control::call(socket, &Request::Ping)?;
            std::thread::sleep(Duration::from_millis(700)); // for the answers
            show::devices(&status()?, profile.as_deref())?
        }
        Command::Device { profile, device, use_qualified, ignore, reset } => {
            let choice = match (use_qualified, ignore, reset) {
                (true, ..) => Some(Some(PeerOverride::Qualified)),
                (_, true, _) => Some(Some(PeerOverride::Ignore)),
                (.., true) => Some(None),
                _ => None,
            };
            match choice {
                Some(choice) => change(Request::Device { profile, device, choice })?,
                None => show::device(&status()?, &profile, &device)?,
            }
        }
        Command::ExitNode { node: None, .. } => show::exit_nodes(&status()?),
        Command::ExitNode { node: Some(node), profile } => {
            let node = (!matches!(node.as_str(), "off" | "none")).then_some(node);
            change(Request::ExitNode { profile, node })?;
        }
        Command::Rename { profile, label, name } => {
            let name = name.unwrap_or_else(|| label.clone());
            change(Request::Rename { profile, name, label })?
        }
    }
    Ok(())
}

/// Prints the login address and waits until the profile is connected.
fn login(status: &dyn Fn() -> Result<DaemonStatus, String>, profile: &str) -> Result<(), String> {
    let mut shown = String::new();
    loop {
        let s = status()?;
        let p = s.find(profile)?;
        if !s.enabled {
            return Err("meshmux is off; run `meshmux up` first".into());
        }
        match p.status.state {
            State::Off => return Err(format!("{profile} is Off; run `meshmux mode {profile} on` (or qualified) first")),
            State::Connected => {
                println!("{} is connected ({})", p.name, show::or(p.status.address, "no address yet"));
                return Ok(());
            }
            State::Error => return Err(p.status.error.clone().unwrap_or_else(|| "login failed".into())),
            State::NeedsApproval if shown != "approval" => {
                println!("Logged in. An admin of the network has to approve this device.\nWaiting...");
                shown = "approval".into();
            }
            _ => {}
        }
        if let Some(url) = p.status.login_url.as_ref().filter(|u| **u != shown) {
            println!("Open this in a browser to log in:\n\n  {url}\n");
            if let Some(code) = &p.status.login_code {
                println!("The page asks you to confirm this code: {code}\n");
            }
            println!("Waiting...");
            shown = url.clone();
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}
