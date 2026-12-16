# Design

## The problem

Android lets one app run one VPN at a time, and that VPN gets one TUN
interface. The official NetBird and Tailscale apps each want the whole tunnel
for one account. meshmux owns the tunnel and shares it between any number of
accounts ("profiles") on any mix of networks.

```
 apps ──► TUN (one, owned by meshmux) ──► Rust core ──► backend "work" (NetBird) ──► WireGuard/ICE
                                          (route, translate,   backend "home" (NetBird)
                                           answer DNS)          backend "lab"  (Tailscale)
```

## Pieces

| Directory | Language | What |
|---|---|---|
| `core/meshmux` | Rust | The reusable core: router, address translation, DNS. No Android code. |
| `core/meshmux-go` | Rust | Backends implemented by the Go library, over its C ABI. |
| `core/meshmux-host` | Rust | What every app needs: which clients run, sign-in and out, the exit node, status. |
| `core/meshmux-jni` | Rust | JNI for `dev.meshmux.core.MeshMux`. |
| `core/meshmux-linux` | Rust | Linux daemon, command line and terminal UI. |
| `go/` | Go | `libmeshmux_go.so`: the vendored clients, each behind an in-memory TUN. C ABI in `go/meshmux_go.h`. |
| `vendor/tailscale`, `vendor/netbird` | Go | Upstream clients, pinned submodules. Small patches live in `patches/`. |
| `android/` | Java | UI, VpnService, persistence. |

The core is sans-I/O: `Engine` takes packets and returns `Action`s
(`ToTun`, `ToNetwork`, `ForwardDns`). `Runtime` adds threads and a TUN file
descriptor. Anything that can produce/consume IP packets can be a backend
(the `Backend` trait), so the core can be reused with other clients, on
desktop, or with a native-Rust WireGuard backend later.

The networking logic is in Rust. The control planes (logging in, key
exchange, NAT traversal, the WireGuard data plane itself) stay in the
upstream Go clients, because rewriting them would mean re-implementing and
then tracking two moving protocols. They're reached through an in-memory
TUN, so the Go side only ever sees "a TUN device" and needs little patching.

## Address collisions

NetBird and Tailscale both allocate from `100.64.0.0/10`. Two accounts can
give out the same address, and two NetBird Cloud accounts both use the
`netbird.cloud` zone. Each profile has a mode:

### Off

Not connected.

### On

The network's own addresses and names, unchanged: `100.x.y.z`,
`laptop.netbird.cloud`, `nas.tail1234.ts.net`. This is what the official apps
give you.

Qualified names and addresses (below) work at the same time. They can't
collide, so whatever happens to the native address, a device always has one
that reaches it. The core remembers the flows the device started to a
Qualified address, because only that tells whether a packet from the peer has
to be translated back; everything else from the peer arrives unchanged. One
corner is unsupported: the same local and remote port used both ways at once.

The routes the device gets are each On profile's networks (e.g.
`100.108.0.0/16` for a NetBird account, `100.64.0.0/10` for a tailnet). Inside
the tunnel, a destination goes to:

1. the first On profile that has a peer with exactly that address, else
2. the On profile with the most specific network containing it,

with ties broken by the profile list order. DNS for a profile's zone is
answered from its peer list, first profile first.

Overlaps are reported to the UI as `Conflict`s:

* `prefix`: two networks overlap. Usually harmless thanks to rule 1.
* `peer_addresses`: both networks have peers at the same addresses. Only the
  first profile's is reachable.

Several On profiles can each put an IPv4 address on the interface. The OS
picks one source address for everything it sends into the tunnel, so a
packet for profile B may leave with profile A's address, which B's peers
would drop. The core rewrites the source to B's own address and keeps a
small flow table (`snat.rs`) so replies are rewritten back.

#### One device at a time

When only a few devices clash, switching a whole profile to Qualified is more
than needed. `ProfileConfig::overrides` settles single devices of an On
profile:

* `qualified`: the device is reached by its Qualified name and address only.
  (Its native name still resolves, to the Qualified address, unless another
  network uses that name.)
  It gives up its own address, so the other network's device gets it,
  whatever the list order.
* `ignore`: nothing changes, but it is no longer reported as a conflict.

### Qualified

Peers are reachable only by fully-qualified names under a top-level label of
our own:

```
<peer>.<profile label>.netbird6     e.g. laptop.work.netbird6
<peer>.<profile label>.tailscale6   e.g. nas.home.tailscale6
```

These names resolve only to AAAA records (A queries get an empty answer).
The address is built from a per-install unique-local /48:

```
fdXX:XXXX:XXXX : <slot> : 0:0 : <peer IPv4>
└── install ──┘  └ /64 per profile ┘ └ low 32 bits ┘

laptop.work.netbird6  ->  fd12:3456:789a:1::100.108.0.2
laptop.home.netbird6  ->  fd12:3456:789a:2::100.108.0.2   (same IPv4, no clash)
```

Traffic to those addresses is translated statelessly to and from IPv4
(a subset of SIIT, RFC 7915: TCP, UDP, ICMP echo; MSS clamped for the 20-byte
header difference). The device's own address in a Qualified profile is
`<prefix>:<slot>::<own IPv4>`, so peers see the profile's normal overlay
address and ACLs work as usual. Because every profile has its own /64,
Qualified profiles can't collide with each other or with On profiles, and
any number can be active.

Requirements and trade-offs:

* Apps must use names (or the IPv6 form); bare `100.x` addresses don't
  work for Qualified profiles.
* Apps must handle IPv6, which practically all do.
* Android's resolver hides AAAA answers unless it thinks there's IPv6
  internet, which it tests by looking for a route to `2000::`. The core adds
  a `2000::/128` route into the tunnel (`Engine::aaaa_hint_route`) to pass
  that test on IPv4-only networks. Packets to `2000::` itself are dropped.
  **Needs verifying on real devices.**
* The profile's own IPv6 overlay (NetBird's, Tailscale's `fd7a:...`) isn't
  exposed in this mode, nor are subnet routes yet. Its exit nodes work.
* Fragments, IPv6 extension headers and ICMP errors aren't translated
  yet (dropped). Path-MTU discovery therefore relies on the clamped MSS.

## DNS

The tunnel's only DNS server is `<prefix>::53`, served by the core:

1. `*.netbird6` / `*.tailscale6`: answered locally, never forwarded.
2. Names in an On profile's zone that match a known peer: answered locally.
   Any name in `ts.net` counts for Tailscale, because devices can be shared
   from another tailnet. A device named like something outside is ignored.
   Which zone is a network's own is up to its server, so an On network is trusted
   not to claim `com`.
3. Everything else: forwarded to the underlying network's resolvers (the
   app sends them with `setUpstreamDns`), using sockets that bypass the
   tunnel because the app excludes itself from its own VPN.

On Android, if "Private DNS" names a provider, the tunnel offers no DNS server at
all. Android would otherwise send every lookup to that provider by way of the
VPN's network, where it can't be reached, and nothing would resolve. Lookups then
work as without meshmux, but the networks' own names don't; the app says so.

Not yet: forwarding a NetBird account's custom nameserver groups or
Tailscale split-DNS routes to that network.

## Exit nodes

What happens to traffic no profile claims is the `InternetPolicy`: `Split` (it
doesn't enter the tunnel), `Block`, or `Exit` through one profile.
It may be On or Qualified: internet traffic leaves with the profile's own
address (source NAT as above) and is never translated. Which of the network's
exit nodes is used is up to the Go client (`mmgo_set_exit_node`): Tailscale's
exit node preference, or a selected default route in NetBird.

While an exit node is chosen:

* Both `0.0.0.0/0` and `::/0` go into the tunnel, even if the exit only carries
  IPv4, so IPv6 can't slip past it.
* Whenever the exit node can't be used, traffic is blocked, not sent directly:
  before the network first connects, while it switches from another exit node,
  in an outage, while signing out. The client has to confirm that the chosen
  node is in effect. The one
  exception is a profile that needs a login: its page has to be reachable.
* On Linux this also holds if meshmux crashes: the rules stay, and lead nowhere
  until it runs again. (`sudo meshmux exit-node off` removes them.)
* If Linux refuses the routing rules, that can't be enforced. `meshmux status`
  says so, and it is tried again every 10 seconds.
* DNS lookups the core forwards still go to the underlying network's resolvers.
  Whoever runs those sees which names are looked up.

On Linux the default route goes in its own routing table, and the daemon's own
traffic is exempted by user id (`net.rs`), which is why the NixOS module runs
it as its own user. Run as root, all of root's traffic is exempt. The rules are
checked every 10 seconds, since other programs may remove them.

## Whether a device is online

Tailscale reports it. NetBird doesn't, so it is inferred from the connection to
the peer: up means online, trying for more than 20 seconds means offline. That
only works if connections aren't made on demand, so the shim turns NetBird's
lazy connections off. The price is keep-alive traffic to every online peer.

## Verified so far (Android 16 emulator)

* One NetBird Cloud profile in Qualified mode: device-code login, then
  `ping6` and TCP (SSH banner) to `<peer>.work.netbird6`; A lookups for
  Qualified names fail as intended; unknown names get NXDOMAIN.
* The same profile in On mode: `ping` and TCP to `<peer>.netbird.cloud`.
* Reconnects after an app restart without logging in again.
* Normal internet traffic and DNS forwarding keep working with the tunnel up
  (split tunnel via `allowFamily`; DNS answered by the core, forwarded
  upstream).
* Tailscale starts and produces a login URL; its packet path is covered by a
  Go test against Tailscale's in-process test control server, but no real
  tailnet has been tried on the device yet.
* Two NetBird profiles connected at once, signed in as two different users:
  both Qualified, both On, and one of each. The same peer answers `ping` and
  TCP through each profile; with both On, pings work from either profile's
  source address. Both reconnect after an app restart.

* Main switch; online state; collision popup; "Use Qualified" for one device
  while both profiles are On, with both devices answering afterwards.
* Direct NetBird connections (hole punching) on Android 16: about 35 ms to a
  remote device instead of 80-97 ms through the relay. Going from Wi-Fi to
  mobile data interrupts them for about 15 s; they come back direct.
* A NetBird exit node (test server, through a relay) carrying a browser's
  traffic, also with "Block connections without VPN" on.
* GrapheneOS (Android 17, built from source for the emulator): permissions, the
  VPN request, signing in through Vanadium, `ping` by Qualified name, signing
  out and in again. GrapheneOS turns on Always-on and "Block connections
  without VPN" at the moment the VPN is first allowed, so the app checks for the
  block right before it opens a login page and continues once it is off. Its
  emulator image needs `GLDirectMem = on` and
  `HasSharedSlotsHostMemoryAllocator = on` in `~/.android/advancedFeatures.ini`,
  or it restarts in a loop.
* NetBird's server being unreachable at the start: meshmux keeps trying and
  connects once it's back.
* "Block connections without VPN" without an exit node: the browser is blocked,
  the app explains it, and after following its steps the login page loads.
  Another app being Always-on: permission is refused, explained, and meshmux
  connects after that is turned off. Both on stock Android with the switches set
  by hand, as GrapheneOS sets them by default.

End-to-end test in NixOS machines (`nix/tests.nix`), with headscale and a
NetBird test server: both networks joined through the CLI, an exit node of each
(one profile On, one Qualified), LAN traffic staying direct, no leak when the
exit node disappears, restarts, down/up, and cleanup.

Linux front end, rootless namespace (`scripts/netns.sh`):

* Two NetBird profiles connected at once, signed in as two different users.
  Qualified: the same peer answers on two different addresses
  (`ryzen-server.work.netbird6` and `ryzen-server.home.netbird6`), one
  profile reaches the other through the mesh, TCP works, public DNS keeps
  working.
* Both On: the conflicts show in the TUI, and pings work from either
  profile's source address (source NAT).

Caveat: both test users belong to the same NetBird organisation (NetBird
Cloud groups sign-ups by email domain), so their networks are the same
network. That still exercises every clashing-address path, because each
profile sees the same peers at the same addresses, but a test with two
unrelated organisations is still to do.

## Open work

* Interactive Tailscale login end to end on a device.
* Separate browser sessions per login (`ui/Browser.java`) need a browser with
  ephemeral Custom Tabs. The emulator's Chrome 133 lacks them, so only the
  fallback (shared session plus a warning) has been run.
* Subnet routes from a Qualified profile. (On profiles get them already.)
* DNS through the exit node.
* An exit node on Tailscale's or NetBird's real service; only test servers so far.
* Per-profile DNS forwarding (NetBird nameserver groups, Tailscale split DNS).
* ICMP error translation (for path-MTU discovery and traceroute).
* A panic in any Go client kills the whole app. Recover where possible, or
  move backends into a separate process.
* Tailscale uploads its logs to log.tailscale.com like every Tailscale
  client; decide whether to set `TS_NO_LOGS_NO_SUPPORT`.
* Performance: the packet path allocates per packet and hops through cgo
  twice; batch it once things work.
