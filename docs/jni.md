# JNI interface (`dev.meshmux.core.MeshMux`)

The Android app talks to the Rust core only through
[`MeshMux.java`](../android/app/src/main/java/dev/meshmux/core/MeshMux.java),
implemented by the `meshmux-jni` crate (`libmeshmux_jni.so`). Everything is
exchanged as JSON strings so the boundary stays small.

## `create(configJson, listener)`

```json
{ "ula_prefix": "fd12:3456:789a::", "mtu": 1280, "state_dir": "/data/user/0/dev.meshmux/files/profiles" }
```

`ula_prefix` is generated once per install (random 40 bits after `fd`, RFC
4193) and must stay the same afterwards, or every Qualified address changes.
Each profile's backend keeps its state in `<state_dir>/<profile id>/`.

## `setProfiles(handle, profilesJson)`

Order matters: earlier profiles win conflicts between On profiles.

```json
[
  { "id": "a1", "kind": "netbird", "label": "work", "mode": "qualified", "slot": 1,
    "backend": { "hostname": "pixel", "management_url": "https://api.netbird.io:443" } },
  { "id": "b2", "kind": "tailscale", "label": "home", "mode": "on", "slot": 2,
    "backend": { "hostname": "pixel" } }
]
```

`id` names the state directory, so only letters, digits, `-` and `_` are allowed.
`slot` picks the profile's /64 for Qualified addresses. Assign it once when
the profile is created and never reuse it. `backend` is passed to `mmgo_new`
(see [`go/meshmux_go.h`](../go/meshmux_go.h)) with `kind` and `state_dir`
filled in by the core. An optional `overrides` object maps device ids (from
`status`) to `"qualified"` or `"ignore"`; see "One device at a time" in the
[design](design.md).

## `setExitNode(handle, json)`

`{ "profile": "a1", "node": "<id from exit_nodes>" }`, or null for none. Call it
before `setProfiles` at the start, so nothing goes out directly in between. Until
the network is connected, internet traffic is blocked. While the profile is off or
shows a login page, the choice is kept but has no effect.

## `login(handle, id)`

Call when the user wants to log in. A `login_url` event with `"requested": true`
follows; open that page. Earlier pages may hold a code that was already used.

## `forget(handle, id)`

Logs out and deletes the profile's state directory in the background. Call it
before removing the profile.

## `signOut(handle, id)`

Logs out in the background but keeps the profile. If it isn't off it starts
over without an identity: it ends up in `needs_login`, or joins again if it has
a key.

## Events (`Listener.onEvent`)

```json
{ "type": "vpn_config_changed" }
{ "type": "profile", "id": "a1", "event": { "type": "state", "state": "needs_login" } }
{ "type": "profile", "id": "a1", "event": { "type": "login_url", "url": "https://...", "code": "AB-CD", "requested": false } }
{ "type": "profile", "id": "a1", "event": { "type": "state", "state": "error", "error": "..." } }
{ "type": "conflicts_changed" }
```

`profile` events wrap the backend events from `meshmux_go.h`, except
`network`, which the core consumes itself (it then emits `vpn_config_changed`
or `conflicts_changed` if those changed).

## `vpnConfig(handle)`

```json
{ "mtu": 1280,
  "addresses": [ { "addr": "fd12:3456:789a::1", "prefix_len": 64 },
                 { "addr": "fd12:3456:789a:1::646c:7dd7", "prefix_len": 64 },
                 { "addr": "100.90.0.1", "prefix_len": 32 } ],
  "routes": [ "fd12:3456:789a::/48", "2000::/128", "100.64.0.0/10" ],
  "dns_servers": [ "fd12:3456:789a::53" ] }
```

Build the interface with exactly these values, plus
`addDisallowedApplication(<own package>)` so the backends' own traffic
doesn't loop into the tunnel. Then hand the descriptor to `attachTun`. The
core takes ownership: it switches the descriptor to non-blocking, and when a
new one is attached it stops reading the old one and closes it.

## `status(handle)`

```json
{ "profiles": [ { "id": "a1", "state": "connected", "address": "fd12:3456:789a:1::646c:7dd7",
                  "login_url": null, "login_code": null, "error": null, "peers": 4,
                  "account": { "name": "alice@example.com", "sso": true },
                  "exit_nodes": [ { "id": "gw", "name": "gw", "peers": [ "nas.netbird.cloud" ] } ],
                  "devices": [ { "id": "nas.netbird.cloud", "name": "nas", "online": true, "relayed": false,
                                 "dns": "nas.netbird.cloud", "v4": "100.64.0.5", "v6": null,
                                 "network_v4": "100.64.0.5", "network_v6": null,
                                 "qualified": false, "qualified_name": "nas.work.netbird6", "qualified_v6": "fd12:3456:789a:1::6440:5",
                                 "override": null, "latency_ms": 12.3,
                                 "collisions": [ { "profile": "c3", "peer": "pc.netbird.cloud",
                                                   "addrs": [ "100.64.0.5" ], "other_wins": false } ] } ] } ],
  "exit_node": { "profile": "a1", "node": "gw", "name": "gw", "active": true, "blocked": false, "offered": true },
  "conflicts": [ { "winner": "b2", "loser": "c3", "reason": { "kind": "peer_addresses", "addrs": [ "100.64.0.5" ] } } ] }
```

`dns`, `v4` and `v6` are what works from this device; `network_*` is what the
device has inside its own network. `qualified_*` work in every mode but Off. `online` is null when the network can't
tell. `exit_node` is null when none is chosen; `active` means internet traffic
is being sent into that network, `blocked` that it is held back until it can be.

`account` is null until connected, and its `name` is null or empty if the
network doesn't say. `sso` is false when the device joined with a key.
`relayed` is null
without a connection to the device. `latency_ms` is null unless `measureLatency(handle, id)` was called for that
profile in the last 20 seconds; call it every few seconds while someone is
looking.

`state` is `off`, `starting`, `needs_login`, `needs_approval`
(signed in, but the network's admin has to let the device in), `connected`,
`stopped` or `error`.

## DNS in the host

After `answerDnsInHost(handle)`, queries the core can't answer arrive as
`{ "type": "dns_query", "id": 7, "query": "<hex>" }` events. Answer each with
`dnsAnswer(handle, id, replyBytes)`, or null if it failed; the core then asks the
`setUpstreamDns` servers itself. The app uses Android's `DnsResolver`
(`service/HostDns.java`).

`diagnostics(handle)` returns counters for the Connection check screen.
