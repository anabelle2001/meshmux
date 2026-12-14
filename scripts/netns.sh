#!/usr/bin/env bash
# Rootless sandbox for trying the Linux front end: a user + network + mount
# namespace with internet access through pasta, where meshmux may create its
# TUN device and point /etc/resolv.conf at itself.
#
#   scripts/netns.sh start        # prints the namespace's PID, saved in $STATE
#   scripts/netns.sh exec CMD...  # run a command inside it
#   scripts/netns.sh stop
set -euo pipefail
STATE="${MESHMUX_NETNS_STATE:-${XDG_RUNTIME_DIR:-/tmp}/meshmux-netns.pid}"

case "${1:-}" in
  start)
    unshare --user --map-root-user --net --mount sleep infinity &
    pid=$!
    sleep 0.3
    pasta --config-net --quiet "$pid"
    echo "$pid" > "$STATE"
    # Our own resolv.conf, visible only inside the namespace.
    resolv="$(dirname "$STATE")/meshmux-netns.resolv.conf"
    grep -v '^nameserver' /etc/resolv.conf > "$resolv" || true
    nsenter --preserve-credentials -U -n -m -t "$pid" mount --bind "$resolv" /etc/resolv.conf
    echo "$pid"
    ;;
  exec)
    shift
    exec nsenter --preserve-credentials -U -n -m -t "$(cat "$STATE")" "$@"
    ;;
  resolver)
    # Point the namespace's resolver at meshmux's DNS (argument), keeping the
    # host's real resolvers as meshmux's upstream.
    resolv="$(dirname "$STATE")/meshmux-netns.resolv.conf"
    { grep -v '^nameserver' /etc/resolv.conf; echo "nameserver $2"; } > "$resolv"
    ;;
  stop)
    kill "$(cat "$STATE")" 2>/dev/null || true
    rm -f "$STATE"
    ;;
  *)
    echo "usage: $0 start|exec CMD...|resolver ADDR|stop" >&2
    exit 1
    ;;
esac
