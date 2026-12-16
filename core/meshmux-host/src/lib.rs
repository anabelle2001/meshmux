//! App logic shared by every front end (Android via JNI, the Linux TUI):
//! profile bookkeeping, backend lifecycles, status, and change
//! notifications. Platform-free so it can be tested anywhere.

mod backend;
mod controller;
mod lease;
mod profile;
mod status;

pub use backend::{go_factory, BackendFactory, StartableBackend};
pub use controller::{Config, Controller, SignOut};
pub use profile::{valid_id, ExitChoice, ProfileSpec};
pub use status::{Device, ExitStatus, ProfileStatus, State, Status};
