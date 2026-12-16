//! `meshmux` for Linux: the tunnel itself (`run`) and commands to control it.
//!
//! ```text
//! sudo meshmux run --headless &   # or without --headless for the TUI
//! meshmux add netbird work
//! meshmux mode work on
//! meshmux login work
//! meshmux status
//! ```
//!
//! Commands talk to a running tunnel over its control socket. Without one they
//! edit the configuration, which the next `run` picks up.

mod app;
mod config;
mod control;
mod net;
mod show;
mod tui;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};
use control::Request;
use meshmux::{Kind, Mode, PeerOverride};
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
    let socket = control::socket_path(&dir);
    // Carries out a change, through the running tunnel if there is one.
    let change = |req: Request| -> Result<(), String> {
        let msg = match control::call(&socket, &req)? {
            Some(reply) => reply.as_str().unwrap_or("done").to_string(),
            None => {
                let mut store = config::Store::open(&dir)?;
                let gone = match &req {
                    Request::Remove { profile } => store.find(profile).map(|i| store.config.profiles[i].id.clone()),
                    _ => None,
                };
                let msg = control::apply(&mut store, None, &req)?;
                if let Some(id) = gone {
                    let _ = std::fs::remove_dir_all(dir.join("profiles").join(id));
                    println!("The device stays registered with the network until you delete it there.");
                }
                format!("{msg}\n(meshmux isn't running; this applies when it starts)")
            }
        };
        println!("{msg}");
        Ok(())
    };
    let status = || control::call(&socket, &Request::Status)?.ok_or_else(|| format!("meshmux isn't running (no {})", socket.display()));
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
            change(Request::Add { name: name.unwrap_or_else(|| label.clone()), kind, label, backend })?;
        }
        Cmd::Remove { profile } => change(Request::Remove { profile })?,
        Cmd::Mode { profile, mode } => change(Request::Mode { profile, mode: mode.into() })?,
        Cmd::Up => change(Request::Enable { on: true })?,
        Cmd::Down => change(Request::Enable { on: false })?,
        Cmd::Logout { profile } => change(Request::Logout { profile })?,
        Cmd::List => match control::call(&socket, &Request::Status)? {
            Some(s) => show::profiles(&s),
            None => {
                for p in config::Store::open(&dir)?.config.profiles {
                    println!("{:<12} {:<10} {:<10} {:?}", p.name, p.label, format!("{:?}", p.kind), p.mode);
                }
            }
        },
        Cmd::Status { json: true } => println!("{}", serde_json::to_string_pretty(&status()?).expect("status serializes")),
        Cmd::Status { json: false } => show::status(&status()?),
        Cmd::Login { profile } => {
            let p = show::find_profile(&status()?, &profile)?.clone();
            if p["mode"] != "off" && p["state"] != "connected" {
                control::call(&socket, &Request::Login { profile: profile.clone() })?;
            }
            login(&status, &profile)?;
        }
        Cmd::Devices { profile } => {
            control::call(&socket, &Request::Ping)?;
            std::thread::sleep(Duration::from_millis(700)); // for the answers
            show::devices(&status()?, profile.as_deref())?
        }
        Cmd::Device { profile, device, use_qualified, ignore, reset } => {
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
        Cmd::ExitNode { node: None, .. } => show::exit_nodes(&status()?),
        Cmd::ExitNode { node: Some(node), profile } => {
            let node = (!matches!(node.as_str(), "off" | "none")).then_some(node);
            change(Request::ExitNode { profile, node })?;
        }
        Cmd::Run { headless, ifname, upstream_dns, status_file } => {
            // The clients keep keys in the state directory; let nobody else in.
            // SAFETY: always succeeds, and no other thread runs yet.
            unsafe { libc::umask(0o077) };
            if !headless {
                // The Go clients log to stderr, which would scribble over the TUI.
                std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                redirect_stderr(&dir.join("meshmux.log"))?;
            }
            let app = app::App::start(config::Store::open(&dir)?, dir.join("profiles"), &ifname, upstream_dns, socket.clone())?;
            stop_on_signals();
            if headless {
                headless_loop(app, status_file);
            } else {
                tui::run(app).map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

/// Prints the login address and waits until the profile is connected.
fn login(status: &dyn Fn() -> Result<Value, String>, profile: &str) -> Result<(), String> {
    let mut shown = String::new();
    loop {
        let s = status()?;
        let p = show::find_profile(&s, profile)?;
        if s["enabled"] == false {
            return Err("meshmux is off; run `meshmux up` first".into());
        }
        match p["state"].as_str().unwrap_or("") {
            "off" => return Err(format!("{profile} is Off; run `meshmux mode {profile} on` (or qualified) first")),
            "connected" => {
                println!("{} is connected ({})", p["name"].as_str().unwrap_or(profile), p["address"].as_str().unwrap_or("no address yet"));
                return Ok(());
            }
            "error" => return Err(p["error"].as_str().unwrap_or("login failed").to_string()),
            _ => {}
        }
        if let Some(url) = p["login_url"].as_str().filter(|u| *u != shown) {
            println!("Open this in a browser to log in:\n\n  {url}\n");
            if let Some(code) = p["login_code"].as_str() {
                println!("The page asks you to confirm this code: {code}\n");
            }
            println!("Waiting...");
            shown = url.to_string();
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

static STOP: AtomicBool = AtomicBool::new(false);

/// Lets `run` clean up its routing rules when it is asked to stop.
fn stop_on_signals() {
    extern "C" fn stop(_: libc::c_int) {
        STOP.store(true, Ordering::Relaxed);
    }
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: the handler only stores to an atomic.
        unsafe { libc::signal(sig, stop as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
}

pub fn stopping() -> bool {
    STOP.load(Ordering::Relaxed)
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
    while !stopping() {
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
                        p["name"].as_str().unwrap_or("?"),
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
