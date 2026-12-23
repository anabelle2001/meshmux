"""Device Info dialog with click-to-copy addresses, collision resolution, and connection details."""

from __future__ import annotations

from typing import Callable, Optional

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, Gtk

from .client import DeviceInfo, ProfileInfo, format_latency


class DeviceInfoDialog(Adw.Dialog):
    """Modal sheet showing full device addresses, collision actions, and connection details."""

    def __init__(
        self,
        profile: ProfileInfo,
        device: DeviceInfo,
        profile_names: dict[str, str],
        on_copy: Callable[[str, str], None],
        on_override: Callable[[str, str, Optional[str]], None],
    ):
        super().__init__()
        self._profile = profile
        self._device = device
        self._on_copy = on_copy
        self._on_override = on_override

        self.set_title(device.name)
        self.set_content_width(480)
        self.set_content_height(560)

        toolbar = Adw.ToolbarView()
        header = Adw.HeaderBar()
        toolbar.add_top_bar(header)

        page = Adw.PreferencesPage()

        # Summary header group
        status_bits: list[str] = [profile.name]
        if device.online is True:
            status_bits.append("Online")
        elif device.online is False:
            status_bits.append("Offline")
        if device.relayed is True:
            status_bits.append("Relayed")
        elif device.relayed is False:
            status_bits.append("Direct")
        lat = format_latency(device.latency_ms)
        if lat:
            status_bits.append(lat)

        addr_group = Adw.PreferencesGroup(
            title="Addresses",
            description=" · ".join(status_bits),
        )

        if device.dns:
            addr_group.add(self._copy_row("Active DNS", device.dns))
        if device.v4:
            addr_group.add(self._copy_row("IPv4 Address", device.v4))
        if device.v6:
            addr_group.add(self._copy_row("IPv6 Address", device.v6))
        if device.qualified_name and device.qualified_name != device.dns:
            addr_group.add(self._copy_row("Qualified DNS", device.qualified_name))
        elif device.qualified_name and not device.dns:
            addr_group.add(self._copy_row("Qualified DNS", device.qualified_name))
        if device.qualified_v6 and device.qualified_v6 != device.v6:
            addr_group.add(self._copy_row("Qualified IPv6", device.qualified_v6))
        if device.network_v4 and device.network_v4 != device.v4:
            addr_group.add(self._copy_row("Network IPv4", device.network_v4, subtitle_note="Not active locally"))
        if device.network_v6 and device.network_v6 != device.v6:
            addr_group.add(self._copy_row("Network IPv6", device.network_v6, subtitle_note="Not active locally"))
        if device.id and device.id != device.dns:
            addr_group.add(self._copy_row("Network Peer ID", device.id))

        page.add(addr_group)

        # Collisions & override resolution
        if device.collisions or device.override is not None:
            coll_group = Adw.PreferencesGroup(
                title="Address Collisions",
                description="Choose how meshmux should route traffic when another On network uses the same IP.",
            )
            for collision in device.collisions:
                other_profile = profile_names.get(collision.profile, collision.profile)
                addrs = ", ".join(collision.addrs) if collision.addrs else "shared address"
                outcome = f"{other_profile} currently wins" if collision.other_wins else f"{profile.name} currently wins"
                row = Adw.ActionRow(
                    title=f"Overlaps with {collision.peer} ({other_profile})",
                    subtitle=f"{addrs} — {outcome}",
                )
                icon = Gtk.Image.new_from_icon_name("dialog-warning-symbolic")
                icon.add_css_class("warning")
                row.add_prefix(icon)
                coll_group.add(row)

            actions_row = Adw.ActionRow(
                title="Collision Resolution",
                subtitle=self._override_subtitle(device.override),
            )
            btn_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
            btn_box.set_valign(Gtk.Align.CENTER)

            qual_btn = Gtk.Button(label="Use Qualified")
            if device.override == "qualified":
                qual_btn.add_css_class("suggested-action")
            qual_btn.connect("clicked", lambda *_: self._apply_override("qualified"))
            btn_box.append(qual_btn)

            ign_btn = Gtk.Button(label="Ignore")
            if device.override == "ignore":
                ign_btn.add_css_class("suggested-action")
            ign_btn.connect("clicked", lambda *_: self._apply_override("ignore"))
            btn_box.append(ign_btn)

            reset_btn = Gtk.Button(label="Reset")
            reset_btn.set_sensitive(device.override is not None)
            reset_btn.connect("clicked", lambda *_: self._apply_override(None))
            btn_box.append(reset_btn)

            actions_row.add_suffix(btn_box)
            coll_group.add(actions_row)
            page.add(coll_group)

        # Connection details (NAT traversal / WireGuard / Rosenpass / endpoints / traffic)
        conn_group = Adw.PreferencesGroup(title="Connection Details")
        expander = Adw.ExpanderRow(
            title="Transport & Cryptography",
            subtitle=self._connection_subtitle(device),
        )
        expander.set_expanded(device.connection is not None)

        if device.connection is not None:
            rows = device.connection.summary_rows()
            if rows:
                for label, value in rows:
                    detail_row = Adw.ActionRow(title=label, subtitle=value)
                    detail_row.add_css_class("property")
                    if label in ("Local Endpoint", "Remote Endpoint", "Relay"):
                        copy_btn = Gtk.Button.new_from_icon_name("edit-copy-symbolic")
                        copy_btn.add_css_class("flat")
                        copy_btn.set_valign(Gtk.Align.CENTER)
                        copy_btn.set_tooltip_text(f"Copy {label}")
                        copy_btn.connect("clicked", lambda _b, lbl=label, val=value: self._copy_value(lbl, val))
                        detail_row.add_suffix(copy_btn)
                    expander.add_row(detail_row)
            else:
                expander.add_row(Adw.ActionRow(title="Status", subtitle="No active tunnel telemetry yet"))
        else:
            path_desc = (
                "Relayed via DERP / TURN"
                if device.relayed is True
                else "Direct peer-to-peer"
                if device.relayed is False
                else "Idle or not reported by daemon"
            )
            expander.add_row(Adw.ActionRow(title="Path", subtitle=path_desc))
            expander.add_row(
                Adw.ActionRow(
                    title="Telemetry",
                    subtitle="Extended NAT traversal, crypto, and traffic stats are shown when reported by the daemon.",
                )
            )

        conn_group.add(expander)
        page.add(conn_group)

        scrolled = Gtk.ScrolledWindow()
        scrolled.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scrolled.set_child(page)
        toolbar.set_content(scrolled)
        self.set_child(toolbar)

    def _copy_row(self, title: str, value: str, subtitle_note: Optional[str] = None) -> Adw.ActionRow:
        subtitle = f"{value} ({subtitle_note})" if subtitle_note else value
        row = Adw.ActionRow(title=title, subtitle=subtitle)
        row.add_css_class("property")
        row.set_activatable(True)
        copy_btn = Gtk.Button.new_from_icon_name("edit-copy-symbolic")
        copy_btn.add_css_class("flat")
        copy_btn.set_valign(Gtk.Align.CENTER)
        copy_btn.set_tooltip_text(f"Copy {title}")
        copy_btn.connect("clicked", lambda *_: self._copy_value(title, value))
        row.connect("activated", lambda *_: self._copy_value(title, value))
        row.add_suffix(copy_btn)
        return row

    def _copy_value(self, label: str, value: str) -> None:
        display = Gdk.Display.get_default()
        if display is not None:
            display.get_clipboard().set(value)
        self._on_copy(label, value)

    def _apply_override(self, choice: Optional[str]) -> None:
        self.close()
        self._on_override(self._profile.id, self._device.id, choice)

    @staticmethod
    def _override_subtitle(override: Optional[str]) -> str:
        if override == "qualified":
            return "Currently using Qualified address only"
        if override == "ignore":
            return "Currently ignoring collision warnings"
        return "Default routing"

    @staticmethod
    def _connection_subtitle(device: DeviceInfo) -> str:
        conn = device.connection
        if conn is not None:
            bits = []
            if conn.nat_traversal:
                bits.append(conn.nat_traversal)
            elif device.relayed is True:
                bits.append("Relayed")
            elif device.relayed is False:
                bits.append("Direct")
            if conn.crypto:
                bits.append(conn.crypto)
            elif conn.protocol:
                bits.append(conn.protocol)
            if conn.post_quantum is True:
                bits.append("Post-Quantum")
            if bits:
                return " · ".join(bits)
        if device.relayed is True:
            return "Relayed connection"
        if device.relayed is False:
            return "Direct connection"
        return "Click to inspect transport details"
