%global debug_package %{nil}
%global _build_id_links none
%global __strip /bin/true
%global __provides_exclude_from ^/usr/lib/meshmux/.*$
%global __requires_exclude ^libmeshmux_go\\.so.*$

Name:           meshmux
Version:        %{pkg_version}
Release:        1%{?dist}
Summary:        Multi-network NetBird and Tailscale VPN daemon, CLI, and TUI
License:        MIT
URL:            https://github.com/meshmux/meshmux

Requires:       iproute
Recommends:     systemd-resolved
Recommends:     polkit

%description
Connect to several NetBird and Tailscale accounts at the same time through
one Linux TUN interface, with per-network isolation and exit-node failover.

%install
install -Dm0755 "%{stage_dir}/meshmux" "%{buildroot}/usr/bin/meshmux"
install -Dm0755 "%{stage_dir}/libmeshmux_go.so" "%{buildroot}/usr/lib/meshmux/libmeshmux_go.so"
install -Dm0644 "%{pkg_dir}/meshmux-ld.conf" "%{buildroot}/etc/ld.so.conf.d/meshmux.conf"
install -Dm0644 "%{pkg_dir}/meshmux.service" "%{buildroot}/usr/lib/systemd/system/meshmux.service"
install -Dm0644 "%{pkg_dir}/meshmux.sysusers" "%{buildroot}/usr/lib/sysusers.d/meshmux.conf"
install -Dm0644 "%{pkg_dir}/50-meshmux.rules" "%{buildroot}/usr/share/polkit-1/rules.d/50-meshmux.rules"
install -Dm0644 "%{pkg_dir}/90-meshmux.sysctl.conf" "%{buildroot}/usr/lib/sysctl.d/90-meshmux.conf"
install -Dm0644 "%{pkg_dir}/90-meshmux-nm.conf" "%{buildroot}/usr/lib/NetworkManager/conf.d/90-meshmux-nm.conf"
install -Dm0644 "%{pkg_dir}/50-meshmux.network" "%{buildroot}/usr/lib/systemd/network/50-meshmux.network"

%files
%attr(0755, root, root) /usr/bin/meshmux
%dir /usr/lib/meshmux
%attr(0755, root, root) /usr/lib/meshmux/libmeshmux_go.so
%config(noreplace) /etc/ld.so.conf.d/meshmux.conf
/usr/lib/systemd/system/meshmux.service
/usr/lib/sysusers.d/meshmux.conf
/usr/share/polkit-1/rules.d/50-meshmux.rules
/usr/lib/sysctl.d/90-meshmux.conf
/usr/lib/NetworkManager/conf.d/90-meshmux-nm.conf
/usr/lib/systemd/network/50-meshmux.network

%post
%include %{pkg_dir}/postinstall.sh

%preun
%include %{pkg_dir}/preremove.sh

%postun
%include %{pkg_dir}/postremove.sh
