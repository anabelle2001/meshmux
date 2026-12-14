# libmeshmux_go

The Go half of meshmux: the real Tailscale and NetBird clients (the pinned
submodules in `../vendor/`), any number of each in one process, each wired to
an in-memory TUN so that raw IP packets go to and from the Rust core through
the C ABI in [`meshmux_go.h`](meshmux_go.h) instead of a kernel interface.

```
            mmgo_send ──► Pipe.Send ──► queue ──► TUN.Read ──► WireGuard ──► peers
 Rust core                                                     (tsnet / embed)
            on_packet ◄── deliver   ◄─────────── TUN.Write ◄──
```

## Layout

| Path | What |
| --- | --- |
| `meshmux_go.h` | The C ABI (the contract; hand-written) |
| `exports.go` | cgo exports; calls the C callbacks through small C trampolines |
| `instance.go` | Handles, config parsing, event emission and de-duplication |
| `tailscale.go` | Tailscale backend (`tsnet.Server` with a custom `Tun`) |
| `netbird.go` | NetBird backend (`client/embed` + SSO + logout) |
| `network.go` | The `network` event payload |
| `internal/memtun` | The in-memory TUN: one `Pipe` per handle, adapters for both wireguard-go forks |
| `smoketest/smoke.c` | Host smoke test that loads the `.so` |
| `../patches/netbird/0001-*.patch` | The one upstream patch (TUN injection for `embed`) |
| `../scripts/apply-patches.sh` | Applies the patches to the submodule working copies (idempotent; `--revert`) |
| `../scripts/build-go.sh` | Applies patches, builds `build/go/<abi>/libmeshmux_go.so` |

## Building

```sh
scripts/build-go.sh                      # host, arm64-v8a, x86_64
scripts/build-go.sh x86_64               # one ABI (also: armeabi-v7a)
```

Outputs go to `build/go/<abi>/`: `libmeshmux_go.so`, `meshmux_go.h` (copy of
the contract) and `libmeshmux_go.cgo.h` (cgo's generated header, for reference
only; it lacks the `const` qualifiers). Needs Go ≥ 1.27.4 (tailscale's
`go.mod`), and for Android the NDK (`ANDROID_NDK_HOME`, default
`~/Android/Sdk/ndk/28.2.13676358`, API level `ANDROID_API`, default 26).

The link flag `-checklinkname=0` is required: `github.com/wlynxg/anet`
(NetBird's Android interface listing) uses `go:linkname` into package `net`,
which Go ≥ 1.23 rejects otherwise. NetBird's own Android build does the same.

### One module, one runtime

`go.mod` requires both upstreams through `replace` directives pointing at
`../vendor/*`, and repeats NetBird's own replaces (circl, easyjson), since Go
ignores replace directives of dependencies. Minimum version selection
reconciled everything without source changes: gVisor resolves to Tailscale's
newer `v0.0.0-20261117040555`, and NetBird compiles against it unchanged; the
two wireguard-go forks have different module paths and coexist. Run
`go mod tidy` after bumping a submodule.

## Tests

```sh
cd go && go test ./...           # add -race if you like; -short skips the slow one
```

* `internal/memtun`: batching, the Tailscale slab layout, close/reopen,
  dropping when full, oversize packets.
* `network_test.go`: NetBird status → `network` mapping, config validation.
* `tailscale_test.go` (`TestTailscaleDataPath`, ~2 s): two Tailscale handles
  against Tailscale's in-process test control server and DERP
  (`tstest/integration`). Checks the `network` events, that an ICMP echo
  written into A's TUN comes out of B's TUN, that a DNS query from A to
  100.100.100.100 is answered back through A's TUN with B's address, and that
  stop + start reconnects with the stored identity. No internet access.

Host smoke test against the built library (talks to the real control
servers, only far enough to get a login URL; nothing is logged in):

```sh
cc -o /tmp/smoke go/smoketest/smoke.c -Igo -Lbuild/go/host -lmeshmux_go -Wl,-rpath,$PWD/build/go/host
/tmp/smoke /tmp/smoke-state tailscale netbird tailscale netbird
```

## In-memory TUN (`internal/memtun`)

A `Pipe` belongs to a handle and outlives the TUN devices opened on it: both
clients close their TUN when they tear the WireGuard device down (NetBird does
so on every engine restart within one run), so each open returns a fresh
device whose `Close` only unblocks its own `Read`s. `mmgo_send` copies the
packet into a bounded queue (1024 packets) and drops when it is full; `Read`
blocks for the first packet and then batches up to 32 already queued ones.
`Write` calls `on_packet` synchronously on the client's goroutine, so a slow
callback slows that client's receive path (it never blocks other handles).
The queue is drained on stop and logout.

## Tailscale

One `tsnet.Server` per start (a closed Server can't be restarted) with
`Dir = state_dir`, `Hostname`, `AuthKey`, `ControlURL`, `Ephemeral = false`
and `Tun` = the memtun device. Without an auth key tsnet calls
`StartLoginInteractive`; the shim watches the IPN bus (`BrowseToURL` →
`login_url`, `State` → `state`) and, after any state or peer change, reads
`LocalClient().Status()` for the `network` event (self IPs, MagicDNS suffix as
`domain`, peers' `DNSName`/`TailscaleIPs`; prefixes are always
`100.64.0.0/10` and `fd7a:115c:a1e0::/48`). `NeedsMachineAuth` (admin approval
pending) is reported as `needs_login` without a URL.

Behaviour with a custom `Tun`, checked in `tsnet.go` / `wgengine/netstack`
and by `TestTailscaleDataPath`:

* Traffic to **100.100.100.100 / fd7a:115c:a1e0::53 is still handled inside
  tsnet** (`handleLocalPackets` always absorbs quad-100 into its netstack):
  MagicDNS works if the core sends DNS queries for the tailnet domain to
  100.100.100.100 through this backend. Replies come out via `on_packet`.
* `ProcessLocalIPs`/`ProcessSubnets` are off: packets from peers to this
  node's address are written to the TUN, i.e. handed to the core, not
  answered by tsnet (no automatic ping replies, no tsnet listeners).
* No OS router or DNS configurator is touched.
* Subnet routes and exit nodes are not reported in `prefixes`.

## NetBird

`client/embed` in netstack mode with two new options added by
[`patches/netbird/0001-*.patch`](../patches/netbird/) (~100 lines, meant to
be upstreamable):

* `InterfaceName`: stored as the config's `WgIface`; the shim uses
  `mm<handle>`, unique within the process.
* `TUN func() (wgbackend.TUN, error)`: a **factory** rather than the single
  `wgbackend.TUN` the task description suggested, because closing a WireGuard
  device closes its TUN and NetBird's `ConnectClient` rebuilds the interface
  on reconnects within one run. `embed.Client.Start` registers it under the
  interface name in a small registry in `client/iface/device`
  (`SetTUNOverride`); `Stop` removes it. `TunNetstackDevice.create()` still
  builds the gVisor netstack (so `GetNet()` stays non-nil) but hands WireGuard
  the override TUN, and closes the unattached netstack TUN with the device.

Consequences: `Client.Dial`/`ListenTCP`/`NewHTTPClient` don't reach the tunnel
in this mode (unused here). NetBird's DNS resolver keeps working because in
userspace mode it is served in memory by a packet hook on the
`FilteredDevice` that wraps our TUN; it answers on the **last usable address
of the account network** (e.g. 100.92.255.254 for 100.92.0.0/16), which the
core can derive from `prefixes`.

`network` event (polled every 2 s from `Client.Status()`): `self_v4`/`self_v6`
from the local peer state, `domain` = our FQDN minus its first label,
`prefixes` = the account network(s) from our address's prefix length (falls
back to `100.64.0.0/10` only if no length is known) plus the network routes
the peers serve (domain routes and default/exit-node routes are left out),
`peers` = FQDN/IP/IPv6 of every known peer.

### Login

* **Setup key**: `embed.New{SetupKey}` + `Start`.
* **Interactive (SSO)** — implemented with the **device authorization flow**
  (RFC 8628). `client/internal/auth` is internal, so the shim uses NetBird's
  public `client/android` package, which wraps it:
  1. `android.NewAuth(state_dir/netbird.json, management_url, nil)` loads or
     creates the profile config (WireGuard key etc.) without network access.
  2. `embed.New` needs a credential; the shim passes the profile's own private
     key (`Options.PrivateKey`), which is also what lets later starts run
     without logging in again.
  3. `android.NewAuthWithConfig(ctx, &cfg, path).Login(..., isAndroidTV=true)`
     asks management whether login is needed and, if so, runs the device code
     flow (`isAndroidTV` forces it; PKCE would need a redirect to a localhost
     listener). The verification URL (`verification_uri_complete`, which
     includes the code) is emitted as `login_url` with `needs_login`. Once the
     user approves in any browser, the peer is registered with the JWT and the
     account email is stored in `netbird.account.json` as the next login hint.
  4. `Client.Start`. Cancelling (`mmgo_stop`) aborts the wait for the token.

  Verified against api.netbird.io: the smoke test gets a
  `https://login.netbird.io/activate?user_code=XXXX-XXXX` URL. Not verified:
  completing a login (no account was used).
* **Logout**: stops, sends management's `Logout` RPC with the profile key
  (`shared/management/client`, NotFound counts as success), then deletes
  `netbird.json` and `netbird.account.json`.

## Process-global state and other hazards

* **logrus** is global: one level and output for all NetBird instances. The
  shim sets the level once (Warn; Debug with `MESHMUX_GO_DEBUG=1`) and never
  passes `LogOutput`/`LogLevel` to `embed.New`. Output stays on stderr, which
  is `/dev/null` in an Android app; on Android `client/android`'s `init` also
  installs NetBird's logcat formatter.
* **Environment**: `embed.New` sets `NB_USE_NETSTACK_MODE=true` and
  `NB_NETSTACK_SKIP_PROXY=true` (same for every instance, fine). The shim
  never sets `StatePath`, which would set the process-wide
  `NB_DNS_STATE_FILE`; NetBird state is kept in memory, which netstack mode
  allows because nothing on the host needs restoring.
* **Interface names** are `mm<handle>`; the TUN registry is keyed by them.
* **UDP ports**: NetBird's WireGuard port is forced to 0 (random), otherwise
  every instance would try 51820. tsnet picks a random port by default.
* `wgbackend.SetPreallocatedBuffersPerPool`/`SetMaxBatchSizeOverride` are
  global in NetBird; the shim leaves them alone.
* Tailscale's `netns` and `hostinfo` are process-global but identical for all
  instances. `tsnet` is designed for several Servers per process.
* **Log upload**: tsnet uploads its logs to log.tailscale.com like every
  Tailscale client (`state_dir/tailscaled.log*.txt` buffer them). Set
  `TS_NO_LOGS_NO_SUPPORT=true` in the process environment to disable.
* **Go runtime**: one per process (one `.so`); don't load a second Go
  `c-shared` library into the same process.

## Known limitations / open problems

* **NetBird data plane is untested end to end.** Without an account or an
  in-process management server, the patched `create()` path (WireGuard on our
  TUN) has only been compiled, not run; Tailscale's has been run
  (`TestTailscaleDataPath`). A NetBird test against a self-hosted management
  would close this.
* **NetBird on Android has no P2P ICE**: `embed` on Android uses upstream's
  no-op interface discoverer (netlink is restricted on Android 11+), so only
  server-reflexive/relayed connections are likely to work. Fixing it needs an
  interface list from the app (an ABI addition).
* **Tailscale on Android interface discovery**: Tailscale's Android app
  registers an interface getter through JNI (`netmon.RegisterInterfaceGetter`)
  for the same netlink reason; tsnet here does not, so link-change detection
  and local endpoint discovery may be degraded on Android. Untested on a
  device. Same possible fix.
* **Socket protection**: the backends' own UDP/TCP sockets must not be routed
  into the VPN. This relies on `addDisallowedApplication(<own package>)` as
  `docs/jni.md` says; there is no per-socket `VpnService.protect` hook.
* **NetBird session expiry while running** is not detected: if management
  later demands a new SSO login, the engine just stops making progress. A
  restart (stop + start) runs the login check and emits a new `login_url`.
* NetBird's `connected` means the engine started (management login done),
  not that any peer is reachable. Tailscale's means `ipn.Running`.
* If the device-flow URI arrives without the code embedded
  (`verification_uri` only), the user code is only logged; the header has no
  field for it.
* `mmgo_logout` returns 0 when the local identity is deleted even if the
  server could not be reached (logged); see the header comment.
* Exit nodes / default routes are never reported in `prefixes`.
* The build doesn't attempt `armeabi-v7a` by default (supported by the
  script, not tested).

## Android-specific fixes found on the emulator

* `ifaces_android.go`: Android 11+ refuses the netlink bind behind Go's
  `net.Interfaces`, which made tsnet fail at start ("route ip+net:
  netlinkrib: permission denied"). The shim registers an interface getter
  with Tailscale's `netmon` that uses `github.com/wlynxg/anet` instead.
* `ensureScratchDirs` in `instance.go`: an Android app process has no HOME,
  XDG_CACHE_HOME or TMPDIR, and Tailscale's logpolicy panics without one,
  killing the app. The shim points them at `<state_dir>/../.go-scratch/`.
