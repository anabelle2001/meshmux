%global debug_package %{nil}

Name:           meshmux-gtk
Version:        %{pkg_version}
Release:        1%{?dist}
Summary:        Native GNOME / GTK4 + Libadwaita desktop client for meshmux
License:        MIT
URL:            https://github.com/meshmux/meshmux
BuildArch:      noarch

Requires:       meshmux
Requires:       python3
Requires:       python3-gobject
Requires:       gtk4
Requires:       libadwaita
Requires:       polkit
Requires:       acl

%description
Native GTK4 + Libadwaita desktop client for meshmux. Manage multiple NetBird
and Tailscale accounts, inspect peer addresses and WireGuard connection details,
resolve address collisions, and configure prioritized exit node policies.

%install
install -Dm0755 "%{gtk_dir}/meshmux-gtk" "%{buildroot}/usr/bin/meshmux-gtk"
install -d "%{buildroot}/usr/lib/meshmux-gtk/meshmux_gtk"
install -m0644 "%{gtk_dir}"/meshmux_gtk/*.py "%{buildroot}/usr/lib/meshmux-gtk/meshmux_gtk/"
install -d "%{buildroot}/usr/lib/meshmux-gtk/polkit"
install -m0755 "%{pkg_dir}"/polkit/meshmux-* "%{buildroot}/usr/lib/meshmux-gtk/polkit/"
install -Dm0644 "%{pkg_dir}/dev.meshmux.policy" "%{buildroot}/usr/share/polkit-1/actions/dev.meshmux.policy"
install -Dm0644 "%{gtk_dir}/dev.meshmux.MeshMux.desktop" "%{buildroot}/usr/share/applications/dev.meshmux.MeshMux.desktop"
install -Dm0644 "%{gtk_dir}/dev.meshmux.MeshMux.svg" "%{buildroot}/usr/share/icons/hicolor/scalable/apps/dev.meshmux.MeshMux.svg"
install -Dm0644 "%{gtk_dir}/dev.meshmux.MeshMux.metainfo.xml" "%{buildroot}/usr/share/metainfo/dev.meshmux.MeshMux.metainfo.xml"

%files
%attr(0755, root, root) /usr/bin/meshmux-gtk
%dir /usr/lib/meshmux-gtk
/usr/lib/meshmux-gtk/meshmux_gtk
/usr/lib/meshmux-gtk/polkit
/usr/share/polkit-1/actions/dev.meshmux.policy
/usr/share/applications/dev.meshmux.MeshMux.desktop
/usr/share/icons/hicolor/scalable/apps/dev.meshmux.MeshMux.svg
/usr/share/metainfo/dev.meshmux.MeshMux.metainfo.xml

%post
%include %{pkg_dir}/postinstall-gtk.sh

%postun
%include %{pkg_dir}/postremove-gtk.sh
