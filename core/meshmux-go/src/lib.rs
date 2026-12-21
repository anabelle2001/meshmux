//! [`Backend`]s backed by the vendored Go clients in `libmeshmux_go`
//! (see `go/meshmux_go.h`).
//!
//! Each [`GoBackend`] is one Tailscale or NetBird client. Packets and events
//! from Go arrive through two C callbacks, which look the handle up in a
//! process-wide registry and pass them to the right [`Runtime`].

use std::collections::HashMap;
use std::ffi::{c_char, CStr, CString};
use std::sync::{Arc, Once, OnceLock, RwLock, Weak};

use meshmux::runtime::{Backend, Runtime};
use meshmux::NetworkState;
use serde_json::Value;

/// Where backend events go, besides the engine.
pub trait EventSink: Send + Sync {
    /// Any event except `network` (`state`, `login_url`, ...), as sent by Go.
    fn backend_event(&self, profile: &str, event: &Value);
    /// The profile's network state changed; the engine already has it.
    fn network_changed(&self, profile: &str);
}

#[cfg(all(meshmux_go_linked, not(windows)))]
mod ffi {
    use super::*;
    use std::ffi::c_int;
    extern "C" {
        pub fn mmgo_init(on_packet: extern "C" fn(u64, *const u8, usize), on_event: extern "C" fn(u64, *const c_char));
        pub fn mmgo_new(config_json: *const c_char) -> u64;
        pub fn mmgo_start(handle: u64) -> c_int;
        pub fn mmgo_stop(handle: u64) -> c_int;
        pub fn mmgo_free(handle: u64);
        pub fn mmgo_send(handle: u64, packet: *const u8, len: usize);
        pub fn mmgo_logout(handle: u64) -> c_int;
        pub fn mmgo_login(handle: u64) -> c_int;
        pub fn mmgo_set_exit_node(handle: u64, id: *const c_char) -> c_int;
        pub fn mmgo_last_error() -> *mut c_char;
        pub fn mmgo_free_string(s: *mut c_char);
    }
}

/// Loaded when first used, not when the program starts: Go looks up where
/// stderr goes as soon as it is loaded, and a service has to set that first.
/// It also spares programs that only control the service from starting Go.
#[cfg(windows)]
#[path = "windows.rs"]
mod ffi;

/// Stand-ins so the crate builds and tests without the Go library.
#[cfg(not(any(meshmux_go_linked, windows)))]
#[allow(clippy::missing_safety_doc)]
mod ffi {
    use super::*;
    use std::ffi::c_int;
    pub unsafe fn mmgo_init(_: extern "C" fn(u64, *const u8, usize), _: extern "C" fn(u64, *const c_char)) {}
    pub unsafe fn mmgo_new(_: *const c_char) -> u64 {
        0
    }
    pub unsafe fn mmgo_start(_: u64) -> c_int {
        -1
    }
    pub unsafe fn mmgo_stop(_: u64) -> c_int {
        -1
    }
    pub unsafe fn mmgo_free(_: u64) {}
    pub unsafe fn mmgo_send(_: u64, _: *const u8, _: usize) {}
    pub unsafe fn mmgo_logout(_: u64) -> c_int {
        -1
    }
    pub unsafe fn mmgo_login(_: u64) -> c_int {
        -1
    }
    pub unsafe fn mmgo_set_exit_node(_: u64, _: *const c_char) -> c_int {
        -1
    }
    pub unsafe fn mmgo_last_error() -> *mut c_char {
        std::ptr::null_mut()
    }
    pub unsafe fn mmgo_free_string(_: *mut c_char) {}
}

/// Whether the Go library is there.
fn available() -> Result<(), String> {
    #[cfg(windows)]
    return ffi::load().map(drop);
    #[cfg(not(windows))]
    if cfg!(meshmux_go_linked) {
        Ok(())
    } else {
        Err("this build has no Go backends (libmeshmux_go not linked)".into())
    }
}

struct Entry {
    profile: String,
    runtime: Weak<Runtime>,
    sink: Arc<dyn EventSink>,
}

fn registry() -> &'static RwLock<HashMap<u64, Entry>> {
    static R: OnceLock<RwLock<HashMap<u64, Entry>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

extern "C" fn on_packet(handle: u64, packet: *const u8, len: usize) {
    let target = registry().read().unwrap().get(&handle).map(|e| (e.profile.clone(), e.runtime.clone()));
    let Some((profile, rt)) = target else { return };
    let Some(rt) = rt.upgrade() else { return };
    // SAFETY: Go guarantees packet points to len bytes for the duration of the call.
    let packet = unsafe { std::slice::from_raw_parts(packet, len) };
    rt.deliver_from_network(&profile, packet);
}

extern "C" fn on_event(handle: u64, json: *const c_char) {
    // SAFETY: Go passes a NUL-terminated string valid for the duration of the call.
    let text = unsafe { CStr::from_ptr(json) }.to_string_lossy();
    let Ok(event) = serde_json::from_str::<Value>(&text) else { return };
    let target = registry().read().unwrap().get(&handle).map(|e| (e.profile.clone(), e.runtime.clone(), e.sink.clone()));
    let Some((profile, rt, sink)) = target else { return };
    if event["type"] == "network" {
        let Ok(net) = serde_json::from_value::<NetworkState>(event["network"].clone()) else { return };
        if let Some(rt) = rt.upgrade() {
            rt.engine_mut().update_network(&profile, net);
        }
        sink.network_changed(&profile);
    } else {
        sink.backend_event(&profile, &event);
    }
}

fn init() {
    static INIT: Once = Once::new();
    // SAFETY: the callbacks are plain functions that live forever.
    INIT.call_once(|| unsafe { ffi::mmgo_init(on_packet, on_event) });
}

fn last_error(what: &str) -> String {
    // SAFETY: the returned string is owned by us and freed with mmgo_free_string.
    unsafe {
        let p = ffi::mmgo_last_error();
        if p.is_null() {
            return format!("{what} failed");
        }
        let msg = CStr::from_ptr(p).to_string_lossy().into_owned();
        ffi::mmgo_free_string(p);
        format!("{what}: {msg}")
    }
}

/// One Go client instance.
pub struct GoBackend {
    handle: u64,
}

impl GoBackend {
    /// Creates (but doesn't start) a client for `profile` with the
    /// `mmgo_new` config, and registers it so its packets reach `runtime`.
    pub fn create(runtime: &Arc<Runtime>, profile: &str, config: &Value, sink: Arc<dyn EventSink>) -> Result<Arc<Self>, String> {
        available()?;
        init();
        let json = CString::new(config.to_string()).map_err(|e| e.to_string())?;
        // SAFETY: json is a valid C string for the duration of the call.
        let handle = unsafe { ffi::mmgo_new(json.as_ptr()) };
        if handle == 0 {
            return Err(last_error("creating backend"));
        }
        registry().write().unwrap().insert(handle, Entry { profile: profile.to_owned(), runtime: Arc::downgrade(runtime), sink });
        Ok(Arc::new(Self { handle }))
    }

    /// Connects in the background. Progress arrives as events.
    pub fn start(&self) -> Result<(), String> {
        // SAFETY: handle came from mmgo_new and hasn't been freed.
        match unsafe { ffi::mmgo_start(self.handle) } {
            0 => Ok(()),
            _ => Err(last_error("starting backend")),
        }
    }

    /// The user wants to log in now: a `login_url` event with
    /// `"requested": true` follows, with a page that is still good.
    pub fn login(&self) -> Result<(), String> {
        // SAFETY: as above.
        match unsafe { ffi::mmgo_login(self.handle) } {
            0 => Ok(()),
            _ => Err(last_error("logging in")),
        }
    }

    /// Disconnects and waits until the client has shut down. No packets or
    /// events come from it afterwards.
    pub fn stop(&self) {
        // SAFETY: as above.
        unsafe { ffi::mmgo_stop(self.handle) };
        registry().write().unwrap().remove(&self.handle);
    }

    /// Forgets the account and disconnects.
    pub fn logout(&self) -> Result<(), String> {
        // SAFETY: as above.
        match unsafe { ffi::mmgo_logout(self.handle) } {
            0 => Ok(()),
            _ => Err(last_error("logging out")),
        }
    }

    /// Chooses one of [`NetworkState::exit_nodes`] by id, or none (`""`).
    /// Remembered until it can be applied.
    pub fn set_exit_node(&self, id: &str) -> Result<(), String> {
        let id = CString::new(id).map_err(|e| e.to_string())?;
        // SAFETY: as above; id is a valid C string for the duration of the call.
        match unsafe { ffi::mmgo_set_exit_node(self.handle, id.as_ptr()) } {
            0 => Ok(()),
            _ => Err(last_error("choosing exit node")),
        }
    }
}

impl Backend for GoBackend {
    fn send(&self, packet: &[u8]) {
        // SAFETY: packet is valid for the call; Go copies what it keeps.
        unsafe { ffi::mmgo_send(self.handle, packet.as_ptr(), packet.len()) };
    }
}

impl Drop for GoBackend {
    fn drop(&mut self) {
        self.stop();
        // SAFETY: handle came from mmgo_new; it is freed exactly once here.
        unsafe { ffi::mmgo_free(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_event_json_matches_engine_types() {
        let json = r#"{"self_v4":"100.108.0.1","self_v6":null,"domain":"netbird.cloud",
            "prefixes":["100.108.0.0/16"],
            "peers":[{"name":"laptop.netbird.cloud","v4":"100.108.0.2","v6":null}]}"#;
        let net: NetworkState = serde_json::from_str(json).unwrap();
        assert_eq!(net.peers[0].v4, Some("100.108.0.2".parse().unwrap()));
        assert_eq!(net.prefixes[0].to_string(), "100.108.0.0/16");
    }
}
