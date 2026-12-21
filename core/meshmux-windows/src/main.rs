//! `meshmux` for Windows: a service that owns the tunnel, and the commands to
//! control it. The app (`windows/`) talks to the service the same way.
//!
//! On other systems this builds to an empty program, so that the workspace can
//! be checked as a whole.

#[cfg(windows)]
mod daemon;
#[cfg(windows)]
mod net;
#[cfg(windows)]
mod security;
#[cfg(windows)]
mod service;

#[cfg(windows)]
fn main() {
    if let Err(e) = windows::run() {
        eprintln!("meshmux: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This is the Windows version of meshmux.");
    std::process::exit(1);
}

#[cfg(windows)]
mod windows {
    use std::path::PathBuf;

    use clap::{Parser, Subcommand};
    use meshmux_daemon::cli::{self, Host};
    use meshmux_daemon::control;

    use crate::{daemon, service};

    #[derive(Parser)]
    #[command(version, about = "Connect several NetBird and Tailscale accounts at once")]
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
        /// Run the tunnel in this window instead of as a service. Needs an
        /// administrator.
        Run,
        /// Install the service and start it. Needs an administrator.
        Install,
        /// Stop and remove the service. Keeps the profiles.
        Uninstall,
        /// What Windows starts.
        #[command(hide = true)]
        Service,
    }

    /// `C:\ProgramData\meshmux`
    pub fn default_dir() -> PathBuf {
        std::env::var_os("ProgramData").map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from).join("meshmux")
    }

    fn hostname() -> String {
        std::env::var("COMPUTERNAME").map_or_else(|_| "windows".into(), |s| s.to_lowercase())
    }

    pub fn run() -> Result<(), String> {
        let cli = Cli::parse();
        let dir = cli.dir.unwrap_or_else(default_dir);
        let socket = control::socket_path(&dir);
        match cli.command {
            Cmd::Control(command) => {
                // Allow offline `down` and `exit-node off` so an administrator
                // can clear WFP fail-closed filters left behind after a crash.
                let allow_offline = match &command {
                    cli::Command::Down => true,
                    cli::Command::ExitNode { node: Some(n), .. } => matches!(n.as_str(), "off" | "none"),
                    _ => false,
                };
                if !allow_offline && control::status(&socket)?.is_none() {
                    return Err("the meshmux service isn't running; an administrator can start it with `net start meshmux`".into());
                }
                cli::run(command, &Host { dir: &dir, socket: &socket, hostname, release_internet: crate::net::release_internet })
            }
            Cmd::Run => daemon::run_in_console(&dir),
            Cmd::Install => service::install(),
            Cmd::Uninstall => service::uninstall(),
            Cmd::Service => service::run(),
        }
    }
}
