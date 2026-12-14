# meshmux Android app

Java app shell around the Rust core. All networking happens in the core (via JNI, see
[`../docs/jni.md`](../docs/jni.md)); this app only does UI, the `VpnService`, and persistence.

## Build

```sh
export ANDROID_HOME=$HOME/Android/Sdk JAVA_HOME=/usr/lib/jvm/java-25-openjdk-amd64
./gradlew :app:assembleDebug        # app/build/outputs/apk/debug/app-debug.apk
./gradlew :app:testDebugUnitTest    # JVM unit tests
```

The native libraries are not built here. Put `libmeshmux_jni.so` and `libmeshmux_go.so` into
`app/src/main/jniLibs/<abi>/` (e.g. `arm64-v8a`, `x86_64`). Without them the app still builds and
runs, and shows a "networking core is missing" banner instead of connecting.

AGP 9.1.1 / Gradle 9.6.1 / compileSdk 37, the same as the sibling JetBird repo. Java 17 source level.

## Layout (`app/src/main/java/dev/meshmux/`)

| Path | What |
| --- | --- |
| `core/MeshMux.java` | JNI contract (native methods). Don't change it without changing the Rust side. |
| `core/NativeCore.java` | Loads the library once and reports `UnsatisfiedLinkError` instead of crashing. |
| `core/CoreSession.java` | Owns one handle; serializes calls and makes them no-ops after `destroy`. |
| `model/Profile.java` | A profile; `toJson` (storage) and `toCoreJson` (the `setProfiles` element). |
| `model/ProfileStore.java` | `files/meshmux.json`: profiles in priority order, the slot counter, the install's ULA prefix. |
| `model/Labels.java`, `UlaPrefix.java` | Label rules (same as the core's `valid_label`), ULA prefix generation/formatting. |
| `model/CoreStatus.java`, `VpnConfig.java`, `DnsServers.java` | Parsing/formatting of the JSON exchanged with the core. |
| `Repository.java` | Process-wide singleton linking UI and service: LiveData for profiles, status, login URLs, errors. Runs UI-initiated native calls on one background thread. |
| `service/MeshMuxVpnService.java` | Foreground `VpnService`: creates the core, rebuilds the TUN on `vpn_config_changed`, feeds the underlying network's DNS servers to `setUpstreamDns`, shows login notifications. |
| `ui/MainActivity.java` | Profile list (mode toggle, reorder by drag or arrows, conflict banner, login button). Starts the service (after VPN consent) when any profile is not Off, stops it when all are Off. Polls `status()` every 2 s while visible. |
| `ui/EditProfileActivity.java` | Add/edit/delete a profile. |

## Persistence

`files/meshmux.json` (written atomically):

```json
{ "version": 1, "ula_prefix": "fdb6:c35b:c49e::", "next_slot": 3,
  "profiles": [ { "id": "<uuid>", "kind": "netbird", "name": "Work", "label": "work", "mode": "qualified",
                  "slot": 1, "hostname": "pixel-7", "management_url": "https://api.netbird.io:443",
                  "setup_key": "", "control_url": "", "auth_key": "" } ] }
```

- `ula_prefix` is created once with `SecureRandom` and never changes.
- `slot` is assigned at creation from `next_slot`, which only grows, so slots are never reused.
- Backend state lives in `files/profiles/<id>/` (the core's `state_dir`); deleting a profile removes it.
- Setup/auth keys are stored in plain text in app-private storage.
