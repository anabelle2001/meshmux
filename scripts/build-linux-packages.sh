#!/usr/bin/env bash
# Build native Debian (.deb) and Fedora (.rpm) packages for meshmux and meshmux-gtk.
#
# Usage:
#   scripts/build-linux-packages.sh [options]
#
# Options:
#   --version VER     Package version (default: $MESHMUX_VERSION or 0.3.5)
#   --arch ARCH       Target arch: amd64/x86_64 or arm64/aarch64 (default: host)
#   --out-dir DIR     Output directory (default: build/linux-packages)
#   --skip-build      Reuse prebuilt meshmux binary and libmeshmux_go.so
#   --deb-only        Only build .deb packages
#   --rpm-only        Only build .rpm packages
#   --bin PATH        Path to prebuilt meshmux binary (implies --skip-build)
#   --go-so PATH      Path to prebuilt libmeshmux_go.so (implies --skip-build)
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
version="${MESHMUX_VERSION:-0.3.5}"
out_dir="$root/build/linux-packages"
skip_build=0
build_deb=1
build_rpm=1
bin_override=""
go_so_override=""
arch_arg=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version) version="$2"; shift 2 ;;
        --arch) arch_arg="$2"; shift 2 ;;
        --out-dir) out_dir="$2"; shift 2 ;;
        --skip-build) skip_build=1; shift ;;
        --deb-only) build_deb=1; build_rpm=0; shift ;;
        --rpm-only) build_deb=0; build_rpm=1; shift ;;
        --bin) bin_override="$2"; skip_build=1; shift 2 ;;
        --go-so) go_so_override="$2"; skip_build=1; shift 2 ;;
        -h|--help)
            sed -n '2,16p' "$0" | sed 's/^# \?//'
            exit 0
            ;;
        *)
            echo "Unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

host_uname="$(uname -m)"
if [[ -z "$arch_arg" ]]; then
    arch_arg="$host_uname"
fi

case "$arch_arg" in
    x86_64|amd64)
        deb_arch="amd64"
        rpm_arch="x86_64"
        ;;
    aarch64|arm64)
        deb_arch="arm64"
        rpm_arch="aarch64"
        ;;
    *)
        echo "Unsupported architecture: $arch_arg" >&2
        exit 2
        ;;
esac

mkdir -p "$out_dir"
stage_root="$root/build/linux-packages-stage"
rm -rf "$stage_root"
mkdir -p "$stage_root"

go_so="${go_so_override:-$root/build/go/host/libmeshmux_go.so}"
meshmux_bin="${bin_override:-$root/core/target/release/meshmux}"

if [[ "$skip_build" -eq 0 ]]; then
    if [[ ! -f "$go_so" || -n "$(find "$root/go" "$root/patches" -newer "$go_so" -type f ! -name '*_test.go' ! -name '*.md' -print -quit 2>/dev/null || true)" ]]; then
        echo "==> Building libmeshmux_go.so (host)"
        "$root/scripts/build-go.sh" host
    fi

    echo "==> Building meshmux-linux (release, rpath \$ORIGIN/../lib/meshmux)"
    MESHMUX_GO_LIB_DIR="$(dirname "$go_so")" \
    RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-rpath,\$ORIGIN/../lib/meshmux" \
        cargo build --release --manifest-path "$root/core/Cargo.toml" -p meshmux-linux
fi

if [[ ! -f "$meshmux_bin" ]]; then
    echo "Missing meshmux binary at $meshmux_bin" >&2
    exit 1
fi
if [[ ! -f "$go_so" ]]; then
    echo "Missing libmeshmux_go.so at $go_so" >&2
    exit 1
fi

# Stage binaries so we can ensure rpath without mutating cargo target in-place
bin_stage="$stage_root/bin"
mkdir -p "$bin_stage"
cp "$meshmux_bin" "$bin_stage/meshmux"
cp "$go_so" "$bin_stage/libmeshmux_go.so"
chmod 0755 "$bin_stage/meshmux" "$bin_stage/libmeshmux_go.so"

if command -v patchelf >/dev/null 2>&1; then
    existing_rpath="$(patchelf --print-rpath "$bin_stage/meshmux" 2>/dev/null || true)"
    if [[ "$existing_rpath" != *'$ORIGIN/../lib/meshmux'* ]]; then
        patchelf --set-rpath '$ORIGIN:$ORIGIN/../lib:$ORIGIN/../lib/meshmux' "$bin_stage/meshmux"
    fi
fi

export MESHMUX_VERSION="$version"
export MESHMUX_BIN="$bin_stage/meshmux"
export MESHMUX_GO_SO="$bin_stage/libmeshmux_go.so"

build_deb_via_dpkg() {
    echo "==> Building .deb packages via dpkg-deb"

    # 1. meshmux_<version>_<arch>.deb
    local d1="$stage_root/deb-meshmux"
    mkdir -p \
        "$d1/DEBIAN" \
        "$d1/usr/bin" \
        "$d1/usr/lib/meshmux" \
        "$d1/etc/ld.so.conf.d" \
        "$d1/usr/lib/systemd/system" \
        "$d1/usr/lib/sysusers.d" \
        "$d1/usr/share/polkit-1/rules.d" \
        "$d1/usr/lib/sysctl.d" \
        "$d1/usr/lib/NetworkManager/conf.d" \
        "$d1/usr/lib/systemd/network"

    install -m 0755 "$bin_stage/meshmux" "$d1/usr/bin/meshmux"
    install -m 0755 "$bin_stage/libmeshmux_go.so" "$d1/usr/lib/meshmux/libmeshmux_go.so"
    install -m 0644 "$root/packaging/linux/meshmux-ld.conf" "$d1/etc/ld.so.conf.d/meshmux.conf"
    install -m 0644 "$root/packaging/linux/meshmux.service" "$d1/usr/lib/systemd/system/meshmux.service"
    install -m 0644 "$root/packaging/linux/meshmux.sysusers" "$d1/usr/lib/sysusers.d/meshmux.conf"
    install -m 0644 "$root/packaging/linux/50-meshmux.rules" "$d1/usr/share/polkit-1/rules.d/50-meshmux.rules"
    install -m 0644 "$root/packaging/linux/90-meshmux.sysctl.conf" "$d1/usr/lib/sysctl.d/90-meshmux.conf"
    install -m 0644 "$root/packaging/linux/90-meshmux-nm.conf" "$d1/usr/lib/NetworkManager/conf.d/90-meshmux-nm.conf"
    install -m 0644 "$root/packaging/linux/50-meshmux.network" "$d1/usr/lib/systemd/network/50-meshmux.network"

    local installed_kb
    installed_kb="$(du -sk "$d1/usr" "$d1/etc" | awk '{s+=$1} END {print s}')"

    cat > "$d1/DEBIAN/control" <<EOF
Package: meshmux
Version: ${version}-1
Architecture: ${deb_arch}
Maintainer: meshmux maintainers <maintainers@meshmux.dev>
Installed-Size: ${installed_kb}
Section: net
Priority: optional
Depends: iproute2
Recommends: systemd-resolved, polkitd
Homepage: https://github.com/meshmux/meshmux
Description: Multi-network NetBird and Tailscale VPN daemon, CLI, and TUI
 Connect to several NetBird and Tailscale accounts at the same time through
 one Linux TUN interface, with per-network isolation and exit-node failover.
EOF
    printf '/etc/ld.so.conf.d/meshmux.conf\n' > "$d1/DEBIAN/conffiles"
    install -m 0755 "$root/packaging/linux/postinstall.sh" "$d1/DEBIAN/postinst"
    install -m 0755 "$root/packaging/linux/preremove.sh" "$d1/DEBIAN/prerm"
    install -m 0755 "$root/packaging/linux/postremove.sh" "$d1/DEBIAN/postrm"

    dpkg-deb --root-owner-group --build "$d1" "$out_dir/meshmux_${version}-1_${deb_arch}.deb"

    # 2. meshmux-gtk_<version>_all.deb
    local d2="$stage_root/deb-meshmux-gtk"
    mkdir -p \
        "$d2/DEBIAN" \
        "$d2/usr/bin" \
        "$d2/usr/lib/meshmux-gtk/meshmux_gtk" \
        "$d2/usr/lib/meshmux-gtk/polkit" \
        "$d2/usr/share/polkit-1/actions" \
        "$d2/usr/share/applications" \
        "$d2/usr/share/icons/hicolor/scalable/apps" \
        "$d2/usr/share/metainfo"

    install -m 0755 "$root/linux/gtk/meshmux-gtk" "$d2/usr/bin/meshmux-gtk"
    install -m 0644 "$root/linux/gtk"/meshmux_gtk/*.py "$d2/usr/lib/meshmux-gtk/meshmux_gtk/"
    install -m 0755 "$root/packaging/linux"/polkit/meshmux-* "$d2/usr/lib/meshmux-gtk/polkit/"
    install -m 0644 "$root/packaging/linux/dev.meshmux.policy" "$d2/usr/share/polkit-1/actions/dev.meshmux.policy"
    install -m 0644 "$root/linux/gtk/dev.meshmux.MeshMux.desktop" "$d2/usr/share/applications/dev.meshmux.MeshMux.desktop"
    install -m 0644 "$root/linux/gtk/dev.meshmux.MeshMux.svg" "$d2/usr/share/icons/hicolor/scalable/apps/dev.meshmux.MeshMux.svg"
    install -m 0644 "$root/linux/gtk/dev.meshmux.MeshMux.metainfo.xml" "$d2/usr/share/metainfo/dev.meshmux.MeshMux.metainfo.xml"

    installed_kb="$(du -sk "$d2/usr" | awk '{print $1}')"
    cat > "$d2/DEBIAN/control" <<EOF
Package: meshmux-gtk
Version: ${version}-1
Architecture: all
Maintainer: meshmux maintainers <maintainers@meshmux.dev>
Installed-Size: ${installed_kb}
Section: net
Priority: optional
Depends: meshmux, python3, python3-gi, gir1.2-gtk-4.0, gir1.2-adw-1, pkexec, acl
Homepage: https://github.com/meshmux/meshmux
Description: Native GNOME / GTK4 + Libadwaita desktop client for meshmux
 Graphical client for managing multiple NetBird and Tailscale profiles,
 device addresses, collision resolution, and prioritized exit node policies.
EOF
    install -m 0755 "$root/packaging/linux/postinstall-gtk.sh" "$d2/DEBIAN/postinst"
    install -m 0755 "$root/packaging/linux/postremove-gtk.sh" "$d2/DEBIAN/postrm"

    dpkg-deb --root-owner-group --build "$d2" "$out_dir/meshmux-gtk_${version}-1_all.deb"
}

build_rpm_via_rpmbuild() {
    echo "==> Building .rpm packages via local rpmbuild"
    local topdir="$stage_root/rpmbuild"
    mkdir -p "$topdir"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}

    rpmbuild -bb \
        --define "_topdir $topdir" \
        --define "pkg_version $version" \
        --define "stage_dir $bin_stage" \
        --define "pkg_dir $root/packaging/linux" \
        --target "$rpm_arch" \
        "$root/packaging/linux/meshmux.spec"

    rpmbuild -bb \
        --define "_topdir $topdir" \
        --define "pkg_version $version" \
        --define "gtk_dir $root/linux/gtk" \
        --define "pkg_dir $root/packaging/linux" \
        "$root/packaging/linux/meshmux-gtk.spec"

    cp "$topdir"/RPMS/*/*.rpm "$out_dir/"
}

build_rpm_via_container() {
    local engine=""
    if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
        engine="docker"
    elif command -v podman >/dev/null 2>&1; then
        engine="podman"
    else
        echo "Cannot build .rpm: neither nfpm, rpmbuild, docker, nor podman is available." >&2
        exit 1
    fi

    echo "==> Building .rpm packages inside fedora:latest via $engine"
    "$engine" run --rm \
        -v "$root:/src:ro" \
        -v "$bin_stage:/stage:ro" \
        -v "$out_dir:/out" \
        -e "PKG_VERSION=$version" \
        -e "RPM_ARCH=$rpm_arch" \
        -e "HOST_UID=$(id -u)" \
        -e "HOST_GID=$(id -g)" \
        fedora:latest \
        bash -euo pipefail -c '
            dnf install -y --setopt=install_weak_deps=False rpm-build >/dev/null
            topdir=/tmp/rpmbuild
            mkdir -p "$topdir"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
            rpmbuild -bb \
                --define "_topdir $topdir" \
                --define "pkg_version $PKG_VERSION" \
                --define "stage_dir /stage" \
                --define "pkg_dir /src/packaging/linux" \
                --target "$RPM_ARCH" \
                /src/packaging/linux/meshmux.spec
            rpmbuild -bb \
                --define "_topdir $topdir" \
                --define "pkg_version $PKG_VERSION" \
                --define "gtk_dir /src/linux/gtk" \
                --define "pkg_dir /src/packaging/linux" \
                /src/packaging/linux/meshmux-gtk.spec
            cp "$topdir"/RPMS/*/*.rpm /out/
            chown "$HOST_UID:$HOST_GID" /out/*.rpm || true
        '
}

if [[ "$build_deb" -eq 1 ]]; then
    if command -v nfpm >/dev/null 2>&1; then
        echo "==> Building .deb packages via nfpm"
        (
            cd "$root"
            PKG_ARCH="$deb_arch" nfpm package -f packaging/linux/nfpm-meshmux.yaml -p deb -t "$out_dir/"
            PKG_ARCH="all" nfpm package -f packaging/linux/nfpm-meshmux-gtk.yaml -p deb -t "$out_dir/"
        )
    elif command -v dpkg-deb >/dev/null 2>&1; then
        build_deb_via_dpkg
    else
        echo "Cannot build .deb: neither nfpm nor dpkg-deb is installed." >&2
        exit 1
    fi
fi

if [[ "$build_rpm" -eq 1 ]]; then
    if command -v nfpm >/dev/null 2>&1; then
        echo "==> Building .rpm packages via nfpm"
        (
            cd "$root"
            PKG_ARCH="$rpm_arch" nfpm package -f packaging/linux/nfpm-meshmux.yaml -p rpm -t "$out_dir/"
            PKG_ARCH="noarch" nfpm package -f packaging/linux/nfpm-meshmux-gtk.yaml -p rpm -t "$out_dir/"
        )
    elif command -v rpmbuild >/dev/null 2>&1; then
        build_rpm_via_rpmbuild
    else
        build_rpm_via_container
    fi
fi

echo "==> Built packages in $out_dir:"
ls -lh "$out_dir"/*.deb "$out_dir"/*.rpm 2>/dev/null || true
