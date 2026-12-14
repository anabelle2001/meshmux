# meshmux

Connect to several overlay networks at the same time on Android: any number
of NetBird and Tailscale accounts, through one VPN tunnel.

Each account is a *profile* with a mode:

* **Off**: disconnected.
* **On**: the network's own addresses and names, as in the official app.
* **Qualified**: peers are reached as `laptop.work.netbird6` /
  `nas.home.tailscale6`, which resolve to IPv6 addresses unique to that
  profile, so accounts with clashing addresses can all be connected.

See [docs/design.md](docs/design.md) for how it works and
[docs/jni.md](docs/jni.md) for the app/core interface.

## Layout

* `core/`: Rust workspace. `meshmux` is the reusable networking core;
  `meshmux-go` and `meshmux-jni` connect it to the Go clients and Android.
* `go/`: Go shim that runs the vendored clients behind in-memory TUNs.
* `vendor/`: upstream Tailscale and NetBird, as pinned submodules.
* `patches/`: small patches applied to `vendor/` at build time.
* `android/`: the Java app.

## Building

```sh
git submodule update --init
scripts/build-go.sh      # libmeshmux_go.so for host + Android ABIs
scripts/build-rust.sh    # libmeshmux_jni.so, copied with the Go lib into android/.../jniLibs
(cd android && ./gradlew assembleDebug)
```

Core tests run anywhere: `cargo test --manifest-path core/Cargo.toml --workspace --all-features`.

Status: early. See "Open work" in the design doc.
