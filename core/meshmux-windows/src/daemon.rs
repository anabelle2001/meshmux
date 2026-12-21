//! Running the tunnel until told to stop.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use meshmux_daemon::{config, control, App};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

use crate::{net, security};

/// The interface's name in Windows' network settings.
const INTERFACE: &str = "meshmux";

pub fn run_in_console(dir: &Path) -> Result<(), String> {
    static STOP: AtomicBool = AtomicBool::new(false);
    extern "system" fn stop(_: u32) -> i32 {
        STOP.store(true, Ordering::Relaxed);
        1
    }
    // SAFETY: the handler only stores to an atomic.
    unsafe { SetConsoleCtrlHandler(Some(stop), 1) };
    run(dir, || println!("meshmux is running; Ctrl+C stops it"), || STOP.load(Ordering::Relaxed), |line| println!("{line}"))
}

/// Runs until `stopping`. `started` is called once it answers requests, and
/// `log` with everything worth writing down.
pub fn run(dir: &Path, started: impl FnOnce(), stopping: impl Fn() -> bool, log: impl Fn(&str)) -> Result<(), String> {
    security::private_dir(dir)?;
    let store = config::Store::open(dir)?;
    let open = |keep_captured| net::open(INTERFACE, keep_captured).map(|(interface, device)| (Box::new(interface) as _, device));
    let mut app = App::start(store, dir.join("profiles"), open, None, control::socket_path(dir))?;
    started();
    while !stopping() {
        app.pump();
        for line in app.log.drain(..) {
            log(&line);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}
