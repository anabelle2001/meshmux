//! The Windows service.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::io::IntoRawHandle;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
    ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};
use windows_sys::Win32::Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS};
use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE};

use crate::{daemon, security, windows::default_dir};

const NAME: &str = "meshmux";
const TYPE: ServiceType = ServiceType::OWN_PROCESS;
/// Beyond this the log starts over, keeping one old file.
const MAX_LOG: u64 = 5 * 1024 * 1024;

define_windows_service!(ffi_main, service_main);

pub fn run() -> Result<(), String> {
    service_dispatcher::start(NAME, ffi_main).map_err(|e| format!("this is for Windows to start, see `meshmux install`: {}", describe(e)))
}

fn service_main(_: Vec<OsString>) {
    let dir = default_dir();
    let log = security::private_dir(&dir).and_then(|_| open_log(&dir).map_err(|e| e.to_string()));
    let log = |line: &str| {
        if let Ok(file) = &log {
            let _ = writeln!(&mut &*file, "{line}");
        }
    };
    if let Err(e) = serve(&dir, log) {
        log(&format!("stopped: {e}"));
    }
}

/// Opens the log and makes it this process's stderr, which is where the
/// clients write.
fn open_log(dir: &Path) -> io::Result<File> {
    let path = dir.join("meshmux.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG) {
        let _ = std::fs::rename(&path, dir.join("meshmux.old.log"));
    }
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let _ = security::allow_interactive_read(&file);
    // SAFETY: a valid handle that is never closed.
    unsafe { SetStdHandle(STD_ERROR_HANDLE, file.try_clone()?.into_raw_handle()) };
    Ok(file)
}

fn serve(dir: &Path, log: impl Fn(&str)) -> Result<(), String> {
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let handler = service_control_handler::register(NAME, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            stopping.store(true, Ordering::Relaxed);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })
    .map_err(describe)?;
    let report = |state, exit_code| {
        let running = state == ServiceState::Running;
        let _ = handler.set_service_status(ServiceStatus {
            service_type: TYPE,
            current_state: state,
            controls_accepted: if running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code,
            checkpoint: 0,
            wait_hint: if running || state == ServiceState::Stopped { Duration::ZERO } else { Duration::from_secs(60) },
            process_id: None,
        });
    };
    report(ServiceState::StartPending, ServiceExitCode::NO_ERROR); // the first start installs a driver
    let stopping = || {
        let stop = stop.load(Ordering::Relaxed);
        if stop {
            report(ServiceState::StopPending, ServiceExitCode::NO_ERROR);
        }
        stop
    };
    let result = daemon::run(dir, || report(ServiceState::Running, ServiceExitCode::NO_ERROR), stopping, log);
    // An error makes Windows start it again, see `install`.
    report(ServiceState::Stopped, if result.is_ok() { ServiceExitCode::NO_ERROR } else { ServiceExitCode::ServiceSpecific(1) });
    result
}

fn describe(e: windows_service::Error) -> String {
    match e {
        windows_service::Error::Winapi(e) => e.to_string(),
        e => e.to_string(),
    }
}

fn is(e: &windows_service::Error, code: u32) -> bool {
    matches!(e, windows_service::Error::Winapi(e) if e.raw_os_error() == Some(code as i32))
}

pub fn install() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let info = ServiceInfo {
        name: NAME.into(),
        display_name: "meshmux".into(),
        service_type: TYPE,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe.clone(),
        launch_arguments: vec!["service".into()],
        dependencies: vec![],
        account_name: None, // the system: it sets up a network interface
        account_password: None,
    };
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)
        .map_err(describe)?;
    let access = ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS;
    let service = match manager.create_service(&info, access) {
        Err(e) if is(&e, ERROR_SERVICE_EXISTS) => {
            let service = manager.open_service(NAME, access).map_err(describe)?;
            service.change_config(&info).map_err(describe)?;
            service
        }
        other => other.map_err(describe)?,
    };
    service.set_description("Connects this PC to NetBird and Tailscale networks.").map_err(describe)?;
    let restart = |secs| ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(secs) };
    service
        .update_failure_actions(ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 60 * 60)),
            reboot_msg: None,
            command: None,
            actions: Some(vec![restart(2), restart(10), restart(60)]),
        })
        .map_err(describe)?;
    service.set_failure_actions_on_non_crash_failures(true).map_err(describe)?;
    if let Err(e) = allow_direct_connections(&exe) {
        eprintln!("meshmux: connections to other devices may be slower: {e}");
    }
    if service.query_status().map_err(describe)?.current_state == ServiceState::Stopped {
        service.start::<&OsStr>(&[]).map_err(describe)?;
    }
    println!("The meshmux service is installed.");
    Ok(())
}

pub fn uninstall() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).map_err(describe)?;
    let service = match manager.open_service(NAME, ServiceAccess::STOP | ServiceAccess::QUERY_STATUS | ServiceAccess::DELETE) {
        Err(e) if is(&e, ERROR_SERVICE_DOES_NOT_EXIST) => {
            let _ = netsh(&["advfirewall", "firewall", "delete", "rule", RULE]);
            crate::net::release_internet()?;
            return Ok(());
        }
        other => other.map_err(describe)?,
    };
    let state = || service.query_status().map(|s| s.current_state).map_err(describe);
    if state()? != ServiceState::Stopped {
        service.stop().map_err(describe)?;
        // Clients say goodbye to their servers.
        let deadline = Instant::now() + Duration::from_secs(60);
        while state()? != ServiceState::Stopped {
            if Instant::now() > deadline {
                return Err("the service doesn't stop".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    service.delete().map_err(describe)?;
    let _ = netsh(&["advfirewall", "firewall", "delete", "rule", RULE]);
    crate::net::release_internet()?;
    println!("The meshmux service is removed.");
    Ok(())
}

const RULE: &str = "name=meshmux (direct connections)";

/// Lets other devices' packets reach the clients, so that they can connect
/// directly instead of through a relay. Only affects this program's own
/// sockets, not what can be reached through the tunnel.
fn allow_direct_connections(exe: &Path) -> Result<(), String> {
    let _ = netsh(&["advfirewall", "firewall", "delete", "rule", RULE]);
    let program = format!("program={}", exe.display());
    netsh(&["advfirewall", "firewall", "add", "rule", RULE, "dir=in", "action=allow", "protocol=udp", &program])
}

fn netsh(args: &[&str]) -> Result<(), String> {
    let out = Command::new(r"C:\Windows\System32\netsh.exe").args(args).output().map_err(|e| format!("netsh: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("netsh: {}", String::from_utf8_lossy(&out.stdout).trim()))
    }
}
