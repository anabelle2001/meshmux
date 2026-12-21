#![cfg_attr(windows, windows_subsystem = "windows")]

mod archive;

#[cfg(not(windows))]
fn main() {
    eprintln!("meshmux-setup is a Windows installer.");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let silent = args.iter().any(|a| a.eq_ignore_ascii_case("/s") || a.eq_ignore_ascii_case("--silent"));
    let uninstall = args.iter().any(|a| a.eq_ignore_ascii_case("--uninstall") || a.eq_ignore_ascii_case("/uninstall"));

    let result = if uninstall { win::run_uninstall(silent) } else { win::run_install(silent) };
    if let Err(err) = result {
        if !silent {
            win::error_box("meshmux Setup", &err);
        }
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::OsStr;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use windows_registry::LOCAL_MACHINE;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, SendMessageTimeoutW, HWND_BROADCAST, IDOK, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK,
        MB_OKCANCEL, MB_YESNO, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };

    use crate::archive;

    const VERSION: &str = env!("CARGO_PKG_VERSION");
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\meshmux";
    const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    const ENV_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";

    fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain([0]).collect()
    }

    pub fn error_box(title: &str, msg: &str) {
        let t = wide(title);
        let m = wide(msg);
        // SAFETY: NUL-terminated UTF-16 strings.
        unsafe { MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR) };
    }

    fn info_box(title: &str, msg: &str) {
        let t = wide(title);
        let m = wide(msg);
        // SAFETY: NUL-terminated UTF-16 strings.
        unsafe { MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_OK | MB_ICONINFORMATION) };
    }

    fn confirm_ok_cancel(title: &str, msg: &str) -> bool {
        let t = wide(title);
        let m = wide(msg);
        // SAFETY: NUL-terminated UTF-16 strings.
        unsafe { MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_OKCANCEL | MB_ICONINFORMATION) == IDOK }
    }

    fn confirm_yes_no(title: &str, msg: &str) -> bool {
        let t = wide(title);
        let m = wide(msg);
        // SAFETY: NUL-terminated UTF-16 strings.
        unsafe { MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_YESNO | MB_ICONQUESTION) == IDYES }
    }

    fn install_dir() -> PathBuf {
        std::env::var_os("ProgramFiles").map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from).join("meshmux")
    }

    fn start_menu_shortcut() -> PathBuf {
        let program_data = std::env::var_os("ProgramData").map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from);
        program_data.join(r"Microsoft\Windows\Start Menu\Programs\meshmux.lnk")
    }

    fn hidden_command(program: &str, args: &[&str]) -> std::io::Result<std::process::Output> {
        Command::new(program).args(args).creation_flags(CREATE_NO_WINDOW).output()
    }

    fn stop_running_processes() {
        let _ = hidden_command("taskkill.exe", &["/F", "/IM", "meshmux-ui.exe"]);
        let _ = hidden_command("net.exe", &["stop", "meshmux"]);
        // Give Windows SCM a moment to release meshmux.exe / meshmux_go.dll handles.
        std::thread::sleep(std::time::Duration::from_millis(700));
    }

    pub fn run_install(silent: bool) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| format!("locating setup executable: {e}"))?;
        let bundle = archive::locate_bundle(&exe).map_err(|e| format!("reading setup package: {e}"))?;
        let dir = install_dir();

        if !silent {
            let prompt = format!(
                "Install meshmux {VERSION}?\n\n\
                 This will install:\n\
                 • meshmux background VPN service and CLI\n\
                 • meshmux Windows 11 desktop & tray app\n\
                 • Wintun virtual network driver\n\n\
                 Destination: {}",
                dir.display()
            );
            if !confirm_ok_cancel(&format!("meshmux {VERSION} Setup"), &prompt) {
                return Ok(());
            }
        }

        stop_running_processes();

        let extracted_bytes =
            archive::extract_bundle(&exe, &bundle, &dir).map_err(|e| format!("extracting files to {}: {e}", dir.display()))?;

        let uninstaller = dir.join("uninstall.exe");
        archive::write_stub(&exe, bundle.stub_len, &uninstaller).map_err(|e| format!("writing uninstaller: {e}"))?;

        // Install/update the Windows service, firewall rule, and start it.
        let service_exe = dir.join("meshmux.exe");
        let out = Command::new(&service_exe)
            .arg("install")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("running {}: {e}", service_exe.display()))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            return Err(format!("installing the meshmux service failed:\n{}\n{}", stderr.trim(), stdout.trim()));
        }

        // Register CLI directory in system PATH.
        let _ = update_system_path(&dir, true);

        // Register auto-start in system tray for all users.
        let ui_exe = dir.join("meshmux-ui.exe");
        if let Ok(run_key) = LOCAL_MACHINE.create(RUN_KEY) {
            let _ = run_key.set_string("meshmux", format!("\"{}\" --tray", ui_exe.display()));
        }

        // Create Start Menu shortcut.
        let _ = create_shortcut(&start_menu_shortcut(), &ui_exe, &dir.join("meshmux.ico"));

        // Register in Windows Settings -> Apps -> Installed apps.
        register_uninstall(&dir, &uninstaller, extracted_bytes).map_err(|e| format!("registering uninstaller: {e}"))?;

        // Launch the desktop UI non-elevated via explorer.exe.
        if !silent {
            let _ = Command::new("explorer.exe").arg(&ui_exe).spawn();
            info_box(
                &format!("meshmux {VERSION} Setup"),
                &format!(
                    "meshmux {VERSION} has been installed.\n\n\
                     The background service is running and the meshmux app is opening now.\n\
                     You can also run `meshmux` from any terminal."
                ),
            );
        }

        Ok(())
    }

    pub fn run_uninstall(silent: bool) -> Result<(), String> {
        let dir = install_dir();
        if !silent {
            let prompt = "Uninstall meshmux?\n\n\
                          This removes the meshmux app and background service.\n\
                          Your saved networks in C:\\ProgramData\\meshmux will be kept.";
            if !confirm_yes_no("Uninstall meshmux", prompt) {
                return Ok(());
            }
        }

        let _ = hidden_command("taskkill.exe", &["/F", "/IM", "meshmux-ui.exe"]);
        std::thread::sleep(std::time::Duration::from_millis(400));

        let service_exe = dir.join("meshmux.exe");
        if service_exe.exists() {
            let _ = Command::new(&service_exe).arg("uninstall").creation_flags(CREATE_NO_WINDOW).output();
        } else {
            let _ = hidden_command("net.exe", &["stop", "meshmux"]);
            let _ = hidden_command("sc.exe", &["delete", "meshmux"]);
        }

        if let Ok(run_key) = LOCAL_MACHINE.create(RUN_KEY) {
            let _ = run_key.remove_value("meshmux");
        }
        let _ = fs::remove_file(start_menu_shortcut());
        let _ = update_system_path(&dir, false);
        let _ = LOCAL_MACHINE.remove_tree(UNINSTALL_KEY);

        for name in ["meshmux.exe", "meshmux_go.dll", "wintun.dll", "meshmux-ui.exe", "meshmux.ico"] {
            let _ = fs::remove_file(dir.join(name));
        }

        // Schedule delayed removal of uninstall.exe and the empty install folder.
        let cleanup = format!("ping 127.0.0.1 -n 3 >nul & rd /s /q \"{}\"", dir.display());
        let _ = Command::new("cmd.exe").args(["/C", &cleanup]).creation_flags(CREATE_NO_WINDOW).spawn();

        if !silent {
            info_box("Uninstall meshmux", "meshmux has been uninstalled.");
        }
        Ok(())
    }

    fn register_uninstall(dir: &Path, uninstaller: &Path, total_bytes: u64) -> windows_registry::Result<()> {
        let key = LOCAL_MACHINE.create(UNINSTALL_KEY)?;
        key.set_string("DisplayName", "meshmux")?;
        key.set_string("DisplayVersion", VERSION)?;
        key.set_string("Publisher", "meshmux")?;
        key.set_string("InstallLocation", dir.to_string_lossy().as_ref())?;
        key.set_string("DisplayIcon", dir.join("meshmux.ico").to_string_lossy().as_ref())?;
        key.set_string("UninstallString", format!("\"{}\" --uninstall", uninstaller.display()))?;
        key.set_string("QuietUninstallString", format!("\"{}\" --uninstall /S", uninstaller.display()))?;
        key.set_u32("EstimatedSize", (total_bytes / 1024).max(1) as u32)?;
        key.set_u32("NoModify", 1)?;
        key.set_u32("NoRepair", 1)?;
        Ok(())
    }

    fn update_system_path(dir: &Path, add: bool) -> windows_registry::Result<()> {
        let key = LOCAL_MACHINE.create(ENV_KEY)?;
        let current = key.get_string("Path").unwrap_or_default();
        let needle = dir.to_string_lossy();
        let needle_trimmed = needle.trim_end_matches('\\');

        let mut parts: Vec<&str> = current.split(';').filter(|p| !p.trim().is_empty()).collect();
        let already = parts.iter().any(|p| p.trim().trim_end_matches('\\').eq_ignore_ascii_case(needle_trimmed));

        if add {
            if already {
                return Ok(());
            }
            parts.push(needle_trimmed);
        } else {
            if !already {
                return Ok(());
            }
            parts.retain(|p| !p.trim().trim_end_matches('\\').eq_ignore_ascii_case(needle_trimmed));
        }

        key.set_expand_string("Path", parts.join(";"))?;
        let env_wide = wide("Environment");
        // SAFETY: broadcasting WM_SETTINGCHANGE with a valid NUL-terminated string.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                env_wide.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                2000,
                std::ptr::null_mut(),
            );
        }
        Ok(())
    }

    fn create_shortcut(lnk: &Path, target: &Path, icon: &Path) -> std::io::Result<()> {
        let escape = |p: &Path| p.to_string_lossy().replace('\'', "''");
        let script = format!(
            "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}');\
             $s.TargetPath='{}';\
             $s.WorkingDirectory='{}';\
             $s.IconLocation='{}';\
             $s.Description='Connect several NetBird and Tailscale accounts at once';\
             $s.Save()",
            escape(lnk),
            escape(target),
            escape(target.parent().unwrap_or(target)),
            escape(icon),
        );
        let _ = hidden_command("powershell.exe", &["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])?;
        Ok(())
    }
}
