# meshmux

Connect to several overlay networks at the same time on Android, Linux, and Windows 11: any number
of NetBird and Tailscale accounts, through one VPN tunnel.

Each account is a *profile* with a mode:

* **Off**: disconnected.
* **On**: the network's own addresses and names, as in the official app, plus the
  Qualified ones below.
* **Qualified**: peers are reached only as `laptop.work.netbird6` /
  `nas.home.tailscale6`, which resolve to IPv6 addresses unique to that
  profile, so accounts with clashing addresses can all be connected.

A single device of an On profile can be switched to Qualified when only its
address clashes. Internet traffic can go through an exit node of any profile.

See [docs/design.md](docs/design.md) for how it works and
[docs/jni.md](docs/jni.md) for the app/core interface.

## Installing on Linux

Install the daemon and GTK app through the [signed APT and DNF repositories](docs/linux-repositories.md)
on x86-64 Debian or Fedora. New stable releases arrive through normal package updates.

## Layout

* `core/`: Rust workspace. `meshmux` is the reusable networking core;
  `meshmux-go` connects it to the Go clients, `meshmux-host` adds what every
  app needs, `meshmux-daemon` is shared daemon logic, `meshmux-jni` is for
  Android, `meshmux-linux` is the [Linux daemon, CLI and TUI](core/meshmux-linux/README.md),
  and `meshmux-windows` is the Windows service and CLI.
* `go/`: Go shim that runs the vendored clients behind in-memory TUNs.
* `vendor/`: upstream Tailscale and NetBird, as pinned submodules.
* `patches/`: small patches applied to `vendor/` at build time.
* `android/`: the Java app.
* `windows/`: the [Windows 11 WPF desktop app and installer](windows/README.md).
* `nix/`, `flake.nix`: Linux package, NixOS module, test machine, end-to-end tests.
* `tests/netbird-server/`: a throwaway NetBird server for those tests.

## Building

```sh
git submodule update --init
scripts/build-go.sh      # libmeshmux_go.so for host + Android ABIs
scripts/build-rust.sh    # libmeshmux_jni.so, copied with the Go lib into android/.../jniLibs
(cd android && ./gradlew assembleDebug)
```

`scripts/check.sh` runs the linters and all quick tests. The core's own tests run
anywhere, even without the Go library:
`cargo test --manifest-path core/Cargo.toml --workspace --all-features`.

With Nix: `nix build` (Linux package), `nix build .#checks.x86_64-linux.exit-nodes`
(end-to-end test in virtual machines), and `scripts/vm.sh create` (a machine in
virt-manager to try it in).

Status: early. See "Open work" in the design doc.
