# meshmux for Linux (proof of concept)

A terminal front end over a real TUN device, using the same core and Go
clients as the Android app.

```sh
scripts/build-go.sh
MESHMUX_GO_LIB_DIR=$PWD/build/go/host cargo build --manifest-path core/Cargo.toml -p meshmux-linux
cp build/go/host/libmeshmux_go.so core/target/debug/   # found via rpath $ORIGIN
B=core/target/debug/meshmux

$B add netbird work --name Work --hostname laptop-work
$B add netbird home --name Home --hostname laptop-home
$B mode work qualified
$B mode home qualified
sudo $B run              # TUI: x/q/o = Off/Qualified/On, K/J priority, l open login URL
sudo $B run --headless   # events and status on stdout
```

Needs CAP_NET_ADMIN to create `meshmux0`. With systemd-resolved, `run` sets
split DNS so only `*.netbird6`, `*.tailscale6` and On profiles' zones go to
meshmux. Without it, point `/etc/resolv.conf` at the DNS address shown in the
TUI header.

## Without root

`scripts/netns.sh` makes a rootless sandbox (user + network + mount
namespace, internet via `pasta`) where meshmux can create its TUN and own
`/etc/resolv.conf`:

```sh
export MESHMUX_NETNS_STATE=/tmp/meshmux-netns.pid
scripts/netns.sh start
scripts/netns.sh resolver "$(jq -r .ula_prefix ~/.config/meshmux/config.json)53"
scripts/netns.sh exec $B run --upstream-dns 1.1.1.1:53,9.9.9.9:53
# in another terminal:
scripts/netns.sh exec ping -6 ryzen-server.work.netbird6
```

Go client logs go to `~/.config/meshmux/meshmux.log` while the TUI runs.
