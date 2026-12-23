# meshmux for Windows 11

Native Windows 11 desktop application, background service, CLI, and installer for meshmux.

## Architecture

- **`core/meshmux-windows` (`meshmux.exe`)**: Windows service (`LocalSystem`) owning the Wintun virtual adapter, IPv4/IPv6 routes, Windows NRPT split-DNS rules, and the `\\.\pipe\meshmux` control pipe. Also works as a CLI for interactive users without admin rights.
- **`build/go/windows-x86_64/meshmux_go.dll`**: Vendored NetBird and Tailscale clients compiled as a Windows x64 DLL and dynamically loaded by `meshmux.exe`.
- **`windows/Meshmux.Client`**: Shared .NET 10 client library implementing the named-pipe JSON protocol and DNS label validation.
- **`windows/Meshmux.App` (`meshmux-ui.exe`)**: Native .NET 10 WPF desktop application with Windows 11 Fluent theming (`ThemeMode="System"`), system tray icon, single-instance activation, profile management, browser SSO sign-in, device search, latency pings, and address collision resolution. Runs without administrator privileges.
- **`windows/installer` (`meshmux-<version>-setup.exe`)**: Self-extracting native Win32 installer and uninstaller with UAC manifest, upgrade support, service installation, firewall rule setup, Start Menu shortcut, system tray auto-start, `PATH` registration, and Windows Settings → Apps integration.

## Building from Linux

Requires `llvm-mingw`, `.NET 10 SDK`, Rust `x86_64-pc-windows-gnullvm` target, Go, and `wintun.dll` (amd64):

```sh
scripts/build-windows.sh
```

Outputs:
- `build/windows/meshmux-0.3.5-setup.exe`
- `build/windows/meshmux-0.3.5-windows-x64.zip`

## Notes

- Exit nodes use `/1` split default routes (`0.0.0.0/1`, `128.0.0.0/1`, `::/1`, `8000::/1`), explicit `IP_UNICAST_IF` / `IPV6_UNICAST_IF` underlay socket binding + pure-Go DNS resolution for `meshmux.exe`'s own traffic, and non-persistent WFP fail-closed outbound blocking (survives daemon crash, clears on reboot or `meshmux exit-node off` / `meshmux down` / `meshmux uninstall`).
- Profile keys and `config.json` live in `C:\ProgramData\meshmux` with an administrator/SYSTEM-only ACL.
