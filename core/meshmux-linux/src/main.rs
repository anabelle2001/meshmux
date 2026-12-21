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

mod net;
mod tui;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use meshmux_daemon::cli::{self, Host};
use meshmux_daemon::{config, control, show, App};
use serde_json::json;

#[derive(Parser)]
#[command(about = "Connect several NetBird and Tailscale accounts at once")]
struct Cli {
    /// Directory for config.json and per-profile state.
    #[arg(long, env = "MESHMUX_DIR")]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    #[command(flatten)]
    Control(cli::Command),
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
    match cli.command {
        Cmd::Control(command) => {
            // Releasing needs root.
            cli::run(
                command,
                &Host {
                    dir: &dir,
                    socket: &socket,
                    hostname,
                    release_internet: || {
                        net::release_internet();
                        Ok(())
                    },
                },
            )?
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
            let open = |keep_captured| {
                let device = net::open_tun(&ifname).map_err(|e| format!("opening TUN {ifname}: {e} (needs CAP_NET_ADMIN)"))?;
                Ok((Box::new(net::Interface::new(&ifname, keep_captured)) as _, device))
            };
            let app = App::start(config::Store::open(&dir)?, dir.join("profiles"), open, upstream_dns, socket.clone())?;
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
    let file = std::fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // SAFETY: both descriptors are valid; dup2 replaces fd 2 atomically.
    if unsafe { libc::dup2(file.as_raw_fd(), 2) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn headless_loop(mut app: App, status_file: Option<PathBuf>) {
    let mut printed = 0;
    let mut last_status = None;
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
            if last_status.as_ref() != Some(&status) {
                for p in &status.profiles {
                    println!("[status] {} {} {} peers={}", p.name, p.status.state, show::or(p.status.address, "-"), p.status.peers);
                }
                for c in &status.conflicts {
                    println!("[conflict] {}", json!(c));
                }
                if let Some(path) = &status_file {
                    let _ = std::fs::write(path, serde_json::to_string_pretty(&status).unwrap());
                }
                last_status = Some(status);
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
