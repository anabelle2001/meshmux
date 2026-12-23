"""Exit Nodes page with policy mode selector, drag-and-drop priority list, and available nodes."""

from __future__ import annotations

from typing import Callable, Optional

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, GObject, Gtk

from .client import (
    DaemonStatus,
    ExitNodeItem,
    ExitPolicy,
    disable_exit_node,
    enable_exit_node,
    partition_exit_nodes,
    reorder_exit_nodes,
)


class ExitNodesPage(Gtk.Box):
    """Exit node management view."""

    def __init__(self, on_policy_change: Callable[[ExitPolicy], None]):
        super().__init__(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        self._on_policy_change = on_policy_change
        self._status: Optional[DaemonStatus] = None
        self._updating = False

        self._banner = Adw.Banner()
        self._banner.set_revealed(False)
        self.append(self._banner)

        scrolled = Gtk.ScrolledWindow()
        scrolled.set_vexpand(True)
        scrolled.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)

        self._page = Adw.PreferencesPage()
        scrolled.set_child(self._page)
        self.append(scrolled)

        # Policy mode selector group
        mode_group = Adw.PreferencesGroup(
            title="Internet Routing Policy",
            description="Choose how internet traffic uses exit nodes.",
        )
        mode_row = Adw.ActionRow(
            title="Exit Node Mode",
            subtitle="Always On blocks direct internet access if no enabled exit node is ready.",
        )
        mode_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=0)
        mode_box.add_css_class("linked")
        mode_box.set_valign(Gtk.Align.CENTER)

        self._btn_disabled = Gtk.ToggleButton(label="Disabled")
        self._btn_on = Gtk.ToggleButton(label="On")
        self._btn_always = Gtk.ToggleButton(label="Always On")
        self._btn_on.set_group(self._btn_disabled)
        self._btn_always.set_group(self._btn_disabled)

        self._btn_disabled.connect("toggled", self._on_mode_toggled, "disabled")
        self._btn_on.connect("toggled", self._on_mode_toggled, "on")
        self._btn_always.connect("toggled", self._on_mode_toggled, "always_on")

        mode_box.append(self._btn_disabled)
        mode_box.append(self._btn_on)
        mode_box.append(self._btn_always)
        mode_row.add_suffix(mode_box)
        mode_group.add(mode_row)
        self._page.add(mode_group)

        # Enabled (priority-ordered) list
        self._enabled_group = Adw.PreferencesGroup(
            title="Enabled Exit Nodes",
            description="Drag rows to reorder failover priority. The highest available node becomes active.",
        )
        self._enabled_rows: list[Gtk.Widget] = []
        self._page.add(self._enabled_group)

        # Disabled (available) list
        self._disabled_group = Adw.PreferencesGroup(
            title="Disabled Exit Nodes",
            description="Click any offered exit node to enable it at the top of the priority list.",
        )
        self._disabled_rows: list[Gtk.Widget] = []
        self._page.add(self._disabled_group)

    def update_status(self, status: Optional[DaemonStatus]) -> None:
        self._status = status
        self._updating = True
        try:
            if status is None:
                self._banner.set_revealed(False)
                self._set_mode_buttons("disabled", sensitive=False)
                self._clear_group(self._enabled_group, self._enabled_rows)
                self._clear_group(self._disabled_group, self._disabled_rows)
                return

            # Banner for capability or active exit problems
            banner_msg = None
            if not status.can_use_exit_node:
                banner_msg = "Exit nodes are unavailable on this system (requires running meshmux as its dedicated service user)."
            elif status.exit_node and status.exit_node.problem:
                banner_msg = f"Exit node warning: {status.exit_node.problem}"
            elif status.exit_node and status.exit_node.blocked:
                banner_msg = "Internet traffic is paused until an enabled exit node connects."

            if banner_msg:
                self._banner.set_title(banner_msg)
                self._banner.set_revealed(True)
            else:
                self._banner.set_revealed(False)

            policy = status.exit_policy
            self._set_mode_buttons(policy.mode, sensitive=status.can_use_exit_node)

            enabled_items, disabled_items = partition_exit_nodes(status)
            self._rebuild_enabled(enabled_items, can_use=status.can_use_exit_node)
            self._rebuild_disabled(disabled_items, can_use=status.can_use_exit_node)
        finally:
            self._updating = False

    def _set_mode_buttons(self, mode: str, sensitive: bool) -> None:
        for btn, target in (
            (self._btn_disabled, "disabled"),
            (self._btn_on, "on"),
            (self._btn_always, "always_on"),
        ):
            btn.set_sensitive(sensitive or target == "disabled")
            btn.set_active(mode == target)

    def _on_mode_toggled(self, button: Gtk.ToggleButton, mode: str) -> None:
        if self._updating or not button.get_active() or self._status is None:
            return
        policy = self._status.exit_policy
        if policy.mode == mode:
            return
        self._on_policy_change(ExitPolicy(mode=mode, nodes=list(policy.nodes)))

    @staticmethod
    def _clear_group(group: Adw.PreferencesGroup, tracked: list[Gtk.Widget]) -> None:
        for widget in tracked:
            group.remove(widget)
        tracked.clear()

    def _rebuild_enabled(self, items: list[ExitNodeItem], can_use: bool) -> None:
        self._clear_group(self._enabled_group, self._enabled_rows)
        if not items:
            empty = Adw.ActionRow(
                title="No exit nodes enabled",
                subtitle="Select a node from Disabled Exit Nodes below to add it here.",
            )
            empty.set_sensitive(False)
            self._enabled_group.add(empty)
            self._enabled_rows.append(empty)
            return

        for idx, item in enumerate(items):
            row = self._make_enabled_row(idx, len(items), item, can_use)
            self._enabled_group.add(row)
            self._enabled_rows.append(row)

    def _make_enabled_row(self, index: int, total: int, item: ExitNodeItem, can_use: bool) -> Adw.ActionRow:
        subtitle_parts = [f"#{index + 1}", item.profile_name, item.profile_kind]
        if not item.offered:
            subtitle_parts.append("Not currently offered")
        row = Adw.ActionRow(title=item.node_name, subtitle=" · ".join(subtitle_parts))

        drag_icon = Gtk.Image.new_from_icon_name("list-drag-handle-symbolic")
        drag_icon.add_css_class("dim-label")
        row.add_prefix(drag_icon)

        if item.active:
            badge = Gtk.Label(label="Active")
            badge.add_css_class("meshmux-pill")
            badge.add_css_class("meshmux-pill-success")
            badge.set_valign(Gtk.Align.CENTER)
            row.add_suffix(badge)
        elif item.blocked:
            badge = Gtk.Label(label="Waiting")
            badge.add_css_class("meshmux-pill")
            badge.add_css_class("meshmux-pill-warning")
            badge.set_valign(Gtk.Align.CENTER)
            row.add_suffix(badge)
        elif not item.offered:
            badge = Gtk.Label(label="Unavailable")
            badge.add_css_class("meshmux-pill")
            badge.add_css_class("meshmux-pill-muted")
            badge.set_valign(Gtk.Align.CENTER)
            row.add_suffix(badge)

        controls = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=2)
        controls.set_valign(Gtk.Align.CENTER)

        top_btn = Gtk.Button.new_from_icon_name("go-top-symbolic")
        top_btn.add_css_class("flat")
        top_btn.set_tooltip_text("Move to top priority")
        top_btn.set_sensitive(can_use and index > 0)
        top_btn.connect("clicked", lambda _b, i=index: self._move_node(i, 0))
        controls.append(top_btn)

        up_btn = Gtk.Button.new_from_icon_name("go-up-symbolic")
        up_btn.add_css_class("flat")
        up_btn.set_tooltip_text("Move up")
        up_btn.set_sensitive(can_use and index > 0)
        up_btn.connect("clicked", lambda _b, i=index: self._move_node(i, i - 1))
        controls.append(up_btn)

        disable_btn = Gtk.Button.new_from_icon_name("list-remove-symbolic")
        disable_btn.add_css_class("flat")
        disable_btn.set_tooltip_text("Disable exit node")
        disable_btn.set_sensitive(can_use)
        disable_btn.connect(
            "clicked",
            lambda _b, pid=item.profile_id, nid=item.node_id: self._disable_node(pid, nid),
        )
        controls.append(disable_btn)
        row.add_suffix(controls)

        # Drag-and-drop reordering
        if can_use and total > 1:
            drag_source = Gtk.DragSource()
            drag_source.set_actions(Gdk.DragAction.MOVE)
            drag_source.connect("prepare", self._on_drag_prepare, index)
            row.add_controller(drag_source)

            drop_target = Gtk.DropTarget.new(GObject.TYPE_STRING, Gdk.DragAction.MOVE)
            drop_target.connect("drop", self._on_drop, index)
            row.add_controller(drop_target)

        return row

    def _on_drag_prepare(self, _source: Gtk.DragSource, _x: float, _y: float, index: int) -> Gdk.ContentProvider:
        val = GObject.Value(GObject.TYPE_STRING, str(index))
        return Gdk.ContentProvider.new_for_value(val)

    def _on_drop(self, _target: Gtk.DropTarget, value: str, _x: float, _y: float, dest_index: int) -> bool:
        try:
            src_index = int(value)
        except (TypeError, ValueError):
            return False
        if src_index == dest_index:
            return False
        self._move_node(src_index, dest_index)
        return True

    def _rebuild_disabled(self, items: list[ExitNodeItem], can_use: bool) -> None:
        self._clear_group(self._disabled_group, self._disabled_rows)
        if not items:
            empty = Adw.ActionRow(
                title="No other exit nodes offered",
                subtitle="Connect a network that advertises an exit node to see it here.",
            )
            empty.set_sensitive(False)
            self._disabled_group.add(empty)
            self._disabled_rows.append(empty)
            return

        for item in items:
            row = Adw.ActionRow(
                title=item.node_name,
                subtitle=f"{item.profile_name} · {item.profile_kind}",
            )
            row.set_activatable(can_use)
            row.set_sensitive(can_use)
            row.connect(
                "activated",
                lambda _r, pid=item.profile_id, nid=item.node_id: self._enable_node(pid, nid),
            )

            add_btn = Gtk.Button.new_from_icon_name("list-add-symbolic")
            add_btn.add_css_class("flat")
            add_btn.set_valign(Gtk.Align.CENTER)
            add_btn.set_tooltip_text("Enable and move to top priority")
            add_btn.connect(
                "clicked",
                lambda _b, pid=item.profile_id, nid=item.node_id: self._enable_node(pid, nid),
            )
            row.add_suffix(add_btn)
            self._disabled_group.add(row)
            self._disabled_rows.append(row)

    def _move_node(self, from_index: int, to_index: int) -> None:
        if self._status is None:
            return
        updated = reorder_exit_nodes(self._status.exit_policy, from_index, to_index)
        self._on_policy_change(updated)

    def _enable_node(self, profile_id: str, node_id: str) -> None:
        if self._status is None:
            return
        updated = enable_exit_node(self._status.exit_policy, profile_id, node_id, to_top=True)
        self._on_policy_change(updated)

    def _disable_node(self, profile_id: str, node_id: str) -> None:
        if self._status is None:
            return
        updated = disable_exit_node(self._status.exit_policy, profile_id, node_id)
        self._on_policy_change(updated)
