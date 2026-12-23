#!/bin/sh
set -e

# Determine whether this is a full uninstall vs upgrade:
# - RPM passes $1 = 0 on uninstall, >= 1 on upgrade
# - Debian passes $1 = "remove" or "purge" on uninstall, "upgrade" on upgrade
is_uninstall=0
case "${1:-}" in
    0|remove|purge)
        is_uninstall=1
        ;;
esac

if [ "$is_uninstall" -eq 1 ] && [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
    systemctl stop meshmux.service >/dev/null 2>&1 || true
    systemctl disable meshmux.service >/dev/null 2>&1 || true
fi
