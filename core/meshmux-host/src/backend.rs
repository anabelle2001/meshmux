//! The clients behind the profiles, as the controller sees them.

use std::sync::Arc;

use meshmux::runtime::{Backend, Runtime};
use meshmux_go::{EventSink, GoBackend};
use serde_json::Value;

/// A [`Backend`] with a life of its own. Calls may take a while (`stop` and
/// `logout` in particular) and may report events before they return.
pub trait StartableBackend: Backend {
    fn start(&self) -> Result<(), String>;
    /// Disconnects. Once this returns it uses its state directory no more and
    /// reports nothing.
    fn stop(&self);
    /// See [`GoBackend::login`].
    fn login(&self) -> Result<(), String>;
    /// See [`GoBackend::logout`]. Also works if it was never started.
    fn logout(&self) -> Result<(), String>;
    /// See [`GoBackend::set_exit_node`].
    fn set_exit_node(&self, id: &str) -> Result<(), String>;
}

impl StartableBackend for GoBackend {
    fn start(&self) -> Result<(), String> {
        GoBackend::start(self)
    }
    fn stop(&self) {
        GoBackend::stop(self)
    }
    fn login(&self) -> Result<(), String> {
        GoBackend::login(self)
    }
    fn logout(&self) -> Result<(), String> {
        GoBackend::logout(self)
    }
    fn set_exit_node(&self, id: &str) -> Result<(), String> {
        GoBackend::set_exit_node(self, id)
    }
}

/// Creates the client for a profile, not yet started. Tests replace it.
pub type BackendFactory =
    dyn Fn(&Arc<Runtime>, &str, &Value, Arc<dyn EventSink>) -> Result<Arc<dyn StartableBackend>, String> + Send + Sync;

pub fn go_factory() -> Box<BackendFactory> {
    Box::new(|rt, id, cfg, sink| GoBackend::create(rt, id, cfg, sink).map(|b| b as Arc<dyn StartableBackend>))
}
