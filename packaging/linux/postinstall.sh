#!/bin/sh
set -e

# Create meshmux system user and group.
if command -v systemd-sysusers >/dev/null 2>&1; then
    systemd-sysusers /usr/lib/sysusers.d/meshmux.conf >/dev/null 2>&1 || true
fi

if ! getent group meshmux >/dev/null 2>&1; then
    if command -v groupadd >/dev/null 2>&1; then
        groupadd --system meshmux || true
    elif command -v addgroup >/dev/null 2>&1; then
        addgroup --system meshmux || true
    fi
fi

if ! getent passwd meshmux >/dev/null 2>&1; then
    if command -v useradd >/dev/null 2>&1; then
        useradd --system --gid meshmux --home-dir /var/lib/meshmux \
            --no-create-home --shell /usr/sbin/nologin \
            --comment "meshmux VPN daemon" meshmux || true
    elif command -v adduser >/dev/null 2>&1; then
        adduser --system --ingroup meshmux --home /var/lib/meshmux \
            --no-create-home --disabled-login --gecos "meshmux VPN daemon" meshmux || true
    fi
fi

# Refresh dynamic linker cache for /usr/lib/meshmux.
if command -v ldconfig >/dev/null 2>&1; then
    ldconfig || true
fi

# Apply loose reverse-path filtering sysctl setting (best-effort in containers).
if command -v sysctl >/dev/null 2>&1; then
    sysctl -p /usr/lib/sysctl.d/90-meshmux.conf >/dev/null 2>&1 || \
        sysctl --system >/dev/null 2>&1 || true
fi

# Reload systemd and restart service cleanly on upgrade if running.
if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload >/dev/null 2>&1 || true
    if systemctl is-active --quiet meshmux.service 2>/dev/null; then
        systemctl try-restart meshmux.service >/dev/null 2>&1 || true
    fi
fi

cat <<'EOF'

meshmux installed.
To control meshmux without sudo, add your user to the meshmux group:
  sudo usermod -aG meshmux "$USER"
Then log out and back in, and start the daemon:
  sudo systemctl enable --now meshmux.service

EOF
