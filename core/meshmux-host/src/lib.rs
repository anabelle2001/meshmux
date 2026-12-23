//! App logic shared by every front end (Android via JNI, the Linux and Windows daemons):
//! profile bookkeeping, backend lifecycles, status, and change
//! notifications. Platform-free so it can be tested anywhere.

mod backend;
mod controller;
mod lease;
mod profile;
mod status;

pub use backend::{go_factory, BackendFactory, StartableBackend};
pub use controller::{create_private_dir, Config, Controller, SignOut};
pub use profile::{valid_id, ExitChoice, ExitMode, ExitPolicy, ProfileSpec};
pub use status::{Device, ExitStatus, ProfileStatus, State, Status};
