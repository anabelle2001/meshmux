# meshmux for Linux

The same core and Go clients as the Android app, over a real TUN device: a
daemon, a command line to control it, and a small terminal UI.

```sh
sudo meshmux run --headless &        # the tunnel; without --headless, the TUI

meshmux add netbird work             # Off until you set a mode
meshmux mode work on                 # or: qualified, off
meshmux login work                   # prints the address to open and waits

meshmux status                       # --json for scripts
meshmux devices                      # who is online, addresses, collisions
meshmux device work nas              # one device; --use-qualified, --ignore, --reset
meshmux exit-node                    # list; `exit-node NAME` to use one, `exit-node off`
meshmux down; meshmux up             # everything off and back on, keeping the modes
```

Commands talk to the running tunnel over `control.sock` next to the
configuration (`$MESHMUX_DIR`, default `~/.config/meshmux`), or
`/run/meshmux/control.sock` for a system service, or `$MESHMUX_SOCKET`. Only
the tunnel's user and group may use it. If nothing is running, `add`, `remove`,
`mode`, `up` and `down` edit the configuration for the next start. Run as
another user than the tunnel, set `MESHMUX_DIR` or `MESHMUX_SOCKET`, or use
`sudo -E`.

TUI keys: x/q/o mode, K/J priority, u up/down, e next exit node, l open login
page, Esc quit.

## NixOS

```nix
{
  imports = [ meshmux.nixosModules.default ];
  services.meshmux = { enable = true; users = [ "you" ]; };
}
```

## Try it in a virtual machine

`scripts/vm.sh create` builds a small NixOS machine with meshmux running and
adds it to libvirt, so it shows up in virt-manager as "meshmux". Its console
logs in by itself; `scripts/vm.sh ssh` works too.

## Building without Nix

```sh
scripts/build-go.sh host
MESHMUX_GO_LIB_DIR=$PWD/build/go/host cargo build --manifest-path core/Cargo.toml -p meshmux-linux
cp build/go/host/libmeshmux_go.so core/target/debug/   # found via rpath $ORIGIN
```

It needs CAP_NET_ADMIN, `ip` and, for names, systemd-resolved: only
`*.netbird6`, `*.tailscale6` and On profiles' zones are sent to meshmux. Without
resolved, point `/etc/resolv.conf` at the DNS address `run` prints. A DHCP
client that manages every interface (dhcpcd) has to be told to leave
`meshmux0` alone.

For an exit node, run it as its own user: everything that user sends bypasses
the tunnel. Strict reverse-path filtering has to be off (`rp_filter` 2 or 0).
meshmux uses the rule priorities 5180 to 5182 and the routing table 5252. If it
crashes, they keep internet traffic blocked until it runs again;
`sudo meshmux exit-node off` removes them.

Where a command takes a profile, give its name or label, or `work.netbird6` /
`work.tailscale6` if two share one.

## Without root

`scripts/netns.sh` makes a rootless sandbox (user + network + mount
namespace, internet via `pasta`) where meshmux can create its TUN and own
`/etc/resolv.conf`:

```sh
export MESHMUX_NETNS_STATE=/tmp/meshmux-netns.pid
scripts/netns.sh start
scripts/netns.sh resolver "$(jq -r .ula_prefix ~/.config/meshmux/config.json)53"
scripts/netns.sh exec meshmux run --upstream-dns 1.1.1.1:53,9.9.9.9:53
scripts/netns.sh exec ping -6 nas.work.netbird6   # in another terminal
```

Go client logs go to `meshmux.log` in the configuration directory while the TUI
runs.
