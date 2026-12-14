//! `meshmux` for Linux: a proof-of-concept front end over a real TUN device.
//!
//! ```text
//! meshmux add netbird work --name Work
//! meshmux mode work qualified
//! sudo meshmux run            # TUI
//! sudo meshmux run --headless # log to stdout
//! ```

mod app;
mod config;
mod net;
mod tui;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};
use meshmux::{Kind, Mode};
use serde_json::{json, Value};

#[derive(Parser)]
#[command(about = "Connect several NetBird and Tailscale accounts at once")]
struct Cli {
    /// Directory for config.json and per-profile state.
    #[arg(long, env = "MESHMUX_DIR")]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum KindArg {
    Netbird,
    Tailscale,
}

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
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
enum Cmd {
    /// Add a profile (starts Off).
    Add {
        kind: KindArg,
        /// DNS label used in Qualified names: <peer>.<label>.netbird6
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
    /// List profiles.
    List,
    /// Set a profile's mode (also works while `run` is running, after a restart).
    Mode { profile: String, mode: ModeArg },
    /// Start the tunnel. Needs CAP_NET_ADMIN.
    Run {
        /// Print events and status instead of the TUI.
        #[arg(long)]
        headless: bool,
        #[arg(long, default_value = "meshmux0")]
        ifname: String,
        /// Resolvers for names meshmux doesn't answer (default: /etc/resolv.conf).
        #[arg(long, value_delimiter = ',')]
        upstream_dns: Option<Vec<SocketAddr>>,
        /// In headless mode, also write the status JSON to this file whenever it changes.
        #[arg(long)]
        status_file: Option<PathBuf>,
    },
}

fn default_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("meshmux")
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("meshmux: {e}");
        std::process::exit(1);
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().to_string()).unwrap_or_else(|_| "linux".into())
}

fn run(cli: Cli) -> Result<(), String> {
    let dir = cli.dir.unwrap_or_else(default_dir);
    let mut store = config::Store::open(&dir)?;
    let state_dir = dir.join("profiles");
    match cli.command {
        Cmd::Add { kind, label, name, hostname: host, management_url, setup_key, control_url, auth_key } => {
            let mut backend = json!({ "hostname": host.unwrap_or_else(hostname) });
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
            let p = store.add(name.unwrap_or_else(|| label.clone()), kind, label, backend)?;
            println!("added {} ({:?}, label {}, slot {})", p.name, p.kind, p.label, p.slot);
        }
        Cmd::Remove { profile } => {
            let i = store.find(&profile).ok_or_else(|| format!("no profile {profile:?}"))?;
            let p = store.config.profiles.remove(i);
            store.save()?;
            let _ = std::fs::remove_dir_all(state_dir.join(&p.id));
            println!("removed {} (the device stays registered with the network until you delete it there)", p.name);
        }
        Cmd::List => {
            println!("ULA prefix {}/48", store.config.ula_prefix);
            for (i, p) in store.config.profiles.iter().enumerate() {
                println!(
                    "{}. {:<12} {:<9} {:<10} {:?} (slot {}) -> <peer>.{}.{}",
                    i + 1,
                    p.name,
                    format!("{:?}", p.kind),
                    p.label,
                    p.mode,
                    p.slot,
                    p.label,
                    p.kind.qualified_suffix()
                );
            }
        }
        Cmd::Mode { profile, mode } => {
            let i = store.find(&profile).ok_or_else(|| format!("no profile {profile:?}"))?;
            store.config.profiles[i].mode = mode.into();
            store.save()?;
            println!("{} is now {:?}", store.config.profiles[i].name, store.config.profiles[i].mode);
        }
        Cmd::Run { headless, ifname, upstream_dns, status_file } => {
            if !headless {
                // The Go clients log to stderr, which would scribble over the TUI.
                redirect_stderr(&dir.join("meshmux.log"))?;
            }
            let app = app::App::start(store, state_dir, &ifname, upstream_dns)?;
            if headless {
                headless_loop(app, status_file);
            } else {
                tui::run(app).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

fn redirect_stderr(path: &std::path::Path) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    // SAFETY: both descriptors are valid; dup2 replaces fd 2 atomically.
    if unsafe { libc::dup2(file.as_raw_fd(), 2) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn headless_loop(mut app: app::App, status_file: Option<PathBuf>) {
    let mut printed = 0;
    let mut last_status = Value::Null;
    let mut last_check = Instant::now() - Duration::from_secs(10);
    loop {
        app.pump();
        for line in app.log.iter().skip(printed) {
            println!("[event] {line}");
        }
        printed = app.log.len();
        if last_check.elapsed() >= Duration::from_secs(1) {
            last_check = Instant::now();
            let status = app.status();
            if status != last_status {
                for p in status["profiles"].as_array().into_iter().flatten() {
                    println!(
                        "[status] {} {} {} peers={}",
                        p["id"].as_str().unwrap_or("?"),
                        p["state"].as_str().unwrap_or("?"),
                        p["address"].as_str().unwrap_or("-"),
                        p["peers"]
                    );
                }
                for c in status["conflicts"].as_array().into_iter().flatten() {
                    println!("[conflict] {c}");
                }
                if let Some(path) = &status_file {
                    let _ = std::fs::write(path, serde_json::to_string_pretty(&status).unwrap());
                }
                last_status = status;
            }
        }
        // Keep the log from growing without bound while printing everything once.
        if app.log.len() > 150 {
            let drop = app.log.len() - 100;
            app.log.drain(..drop);
            printed -= drop;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
