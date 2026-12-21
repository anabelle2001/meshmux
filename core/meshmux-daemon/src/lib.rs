//! What the desktop front ends share: a daemon that owns the tunnel ([`App`]),
//! its configuration, the protocol other processes control it with, and the
//! command line. The platform provides the network interface ([`System`]).

mod app;
pub mod cli;
pub mod config;
pub mod control;
pub mod show;
pub mod status;
mod system;

pub use app::App;
pub use system::{sync, System, INTERNET_PROBLEM};
