"""Main Libadwaita application and window for MeshMux."""

from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
from typing import Any, Callable, Optional

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gdk, Gio, GLib, Gtk

from . import APP_ID, APP_NAME, __version__
from .client import (
    AUTO_PING_INTERVALS,
    SYSTEM_SOCKET,
    DaemonCommandError,
    DaemonStatus,
    DaemonUnavailableError,
    DeviceInfo,
    ExitPolicy,
    GtkSettings,
    MeshmuxClient,
    ProfileInfo,
    candidate_socket_paths,
    format_latency,
)
from .device_dialog import DeviceInfoDialog
from .dialogs import AddNetworkDialog, ManageNetworkDialog
from .exit_page import ExitNodesPage
from .polkit import (
    ElevationAction,
    ElevationPlan,
    PolkitError,
    add_group_message,
    build_launch_plan,
    current_username,
    effective_authenticate_on_launch,
    probe_startup_state,
    run_add_to_group,
    run_elevation,
    user_in_meshmux_group,
)

APP_CSS = """
.meshmux-pill {
    font-size: 11px;
    font-weight: 700;
    padding: 2px 8px;
    border-radius: 999px;
}
.meshmux-pill-success {
    background-color: alpha(@success_color, 0.18);
    color: @success_color;
}
.meshmux-pill-warning {
    background-color: alpha(@warning_color, 0.2);
    color: @warning_color;
}
.meshmux-pill-error {
    background-color: alpha(@error_color, 0.18);
    color: @error_color;
}
.meshmux-pill-accent {
    background-color: alpha(@accent_bg_color, 0.2);
    color: @accent_color;
}
.meshmux-pill-muted {
    background-color: alpha(currentColor, 0.1);
    color: alpha(currentColor, 0.65);
}
.meshmux-dot {
    min-width: 10px;
    min-height: 10px;
    border-radius: 999px;
}
.meshmux-dot-online {
    background-color: @success_color;
}
.meshmux-dot-offline {
    background-color: alpha(currentColor, 0.3);
}
.meshmux-dot-unknown {
    background-color: @warning_color;
}
.meshmux-code-box {
    font-family: monospace;
    font-weight: 700;
    font-size: 14px;
    padding: 4px 10px;
    border-radius: 6px;
    background-color: alpha(currentColor, 0.08);
}
.meshmux-json-view {
    font-family: monospace;
    font-size: 12px;
}
"""

AUTO_PING_LABELS = ["Off", "5 seconds", "15 seconds", "30 seconds", "60 seconds"]


class MeshMuxWindow(Adw.ApplicationWindow):
    """Primary GNOME / Libadwaita window for controlling meshmux."""

    def __init__(self, app: Adw.Application, socket_override: Optional[str] = None):
        super().__init__(application=app, title=APP_NAME)
        self.set_default_size(760, 680)
        self.set_size_request(360, 480)

        self._client = MeshmuxClient(socket_override=socket_override)
        self._settings = GtkSettings.load()
        self._executor = ThreadPoolExecutor(max_workers=4, thread_name_prefix="meshmux-io")
        self._poll_in_flight = False
        self._elevation_in_flight = False
        self._startup_authorized = False
        self._status: Optional[DaemonStatus] = None
        self._last_raw_json: Optional[str] = None
        self._last_error: Optional[DaemonUnavailableError] = None
        self._updating_controls = False
        self._updating_auth_check = False

        # Preserve expander & search state across status refreshes
        self._expanded_profiles: set[str] = set()
        self._device_queries: dict[str, str] = {}

        # Timers
        self._poll_source_id: Optional[int] = None
        self._ping_source_id: Optional[int] = None

        self._build_ui()
        self._setup_actions()
        self._apply_auto_ping_timer()

        self.connect("close-request", self._on_close_request)
        self._run_startup_elevation()

    def _build_ui(self) -> None:
        self._toast_overlay = Adw.ToastOverlay()
        self._toolbar_view = Adw.ToolbarView()

        # HeaderBar
        header = Adw.HeaderBar()

        # Master enable/disable switch
        self._master_switch = Gtk.Switch()
        self._master_switch.set_valign(Gtk.Align.CENTER)
        self._master_switch.set_tooltip_text("Enable or disable meshmux tunnel")
        self._master_switch.set_sensitive(False)
        self._master_switch.connect("state-set", self._on_master_switch_changed)
        header.pack_start(self._master_switch)

        # ViewStack + ViewSwitcher
        self._view_stack = Adw.ViewStack()
        self._view_switcher = Adw.ViewSwitcher()
        self._view_switcher.set_stack(self._view_stack)
        self._view_switcher.set_policy(Adw.ViewSwitcherPolicy.WIDE)
        header.set_title_widget(self._view_switcher)

        # End buttons: Add, Ping, Menu
        menu = Gio.Menu()
        menu.append("Refresh Status", "win.refresh")
        menu.append("About MeshMux", "win.about")
        menu_btn = Gtk.MenuButton(icon_name="open-menu-symbolic", menu_model=menu)
        menu_btn.set_tooltip_text("Main Menu")
        header.pack_end(menu_btn)

        self._ping_btn = Gtk.Button.new_from_icon_name("network-transmit-receive-symbolic")
        self._ping_btn.set_tooltip_text("Ping all devices")
        self._ping_btn.set_sensitive(False)
        self._ping_btn.connect("clicked", lambda *_: self._trigger_ping(notify=True))
        header.pack_end(self._ping_btn)

        self._add_btn = Gtk.Button.new_from_icon_name("list-add-symbolic")
        self._add_btn.set_tooltip_text("Add Network")
        self._add_btn.set_sensitive(False)
        self._add_btn.connect("clicked", self._open_add_dialog)
        header.pack_end(self._add_btn)

        self._toolbar_view.add_top_bar(header)

        # Global daemon disconnect / warning banner
        self._conn_banner = Adw.Banner()
        self._conn_banner.set_button_label("Retry Elevation…")
        self._conn_banner.connect("button-clicked", lambda *_: self._run_startup_elevation())
        self._conn_banner.set_revealed(False)

        # Bottom switcher bar for narrow windows
        self._switcher_bar = Adw.ViewSwitcherBar()
        self._switcher_bar.set_stack(self._view_stack)
        self._toolbar_view.add_bottom_bar(self._switcher_bar)

        breakpoint_narrow = Adw.Breakpoint.new(
            Adw.BreakpointCondition.parse("max-width: 560sp")
        )
        breakpoint_narrow.add_setter(self._switcher_bar, "reveal", True)
        breakpoint_narrow.add_setter(header, "title-widget", Adw.WindowTitle(title=APP_NAME))
        self.add_breakpoint(breakpoint_narrow)

        # Pages
        self._networks_view = self._build_networks_page()
        self._exit_page = ExitNodesPage(on_policy_change=self._apply_exit_policy)
        self._settings_view = self._build_settings_page()

        self._view_stack.add_titled_with_icon(
            self._networks_view, "networks", "Networks", "network-workgroup-symbolic"
        )
        self._view_stack.add_titled_with_icon(
            self._exit_page, "exit-nodes", "Exit Nodes", "network-server-symbolic"
        )
        self._view_stack.add_titled_with_icon(
            self._settings_view, "settings", "Settings", "emblem-system-symbolic"
        )

        body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=0)
        body.append(self._conn_banner)
        self._view_stack.set_vexpand(True)
        body.append(self._view_stack)

        self._toolbar_view.set_content(body)
        self._toast_overlay.set_child(self._toolbar_view)
        self.set_content(self._toast_overlay)

    def _build_networks_page(self) -> Gtk.Widget:
        self._networks_stack = Gtk.Stack()
        self._networks_stack.set_transition_type(Gtk.StackTransitionType.CROSSFADE)

        # 1. Connecting / Waiting / Offline status page
        self._offline_page = Adw.StatusPage(
            icon_name="dialog-password-symbolic",
            title="Connecting to meshmux",
            description="Checking meshmux service and permissions…",
        )
        offline_actions = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        offline_actions.set_halign(Gtk.Align.CENTER)

        self._offline_instructions = Gtk.Label()
        self._offline_instructions.set_use_markup(True)
        self._offline_instructions.set_selectable(True)
        self._offline_instructions.set_wrap(True)
        self._offline_instructions.set_justify(Gtk.Justification.CENTER)
        offline_actions.append(self._offline_instructions)

        self._offline_retry_btn = Gtk.Button(label="Retry Elevation…")
        self._offline_retry_btn.add_css_class("pill")
        self._offline_retry_btn.add_css_class("suggested-action")
        self._offline_retry_btn.set_halign(Gtk.Align.CENTER)
        self._offline_retry_btn.set_visible(False)
        self._offline_retry_btn.connect("clicked", lambda *_: self._run_startup_elevation())
        offline_actions.append(self._offline_retry_btn)

        self._offline_page.set_child(offline_actions)
        self._networks_stack.add_named(self._offline_page, "offline")

        # 2. Connected but no profiles yet
        empty_page = Adw.StatusPage(
            icon_name="network-workgroup-symbolic",
            title="No Networks Configured",
            description="Add a NetBird or Tailscale account to connect through meshmux.",
        )
        empty_add = Gtk.Button(label="Add Network")
        empty_add.add_css_class("pill")
        empty_add.add_css_class("suggested-action")
        empty_add.set_halign(Gtk.Align.CENTER)
        empty_add.connect("clicked", self._open_add_dialog)
        empty_page.set_child(empty_add)
        self._networks_stack.add_named(empty_page, "empty")

        # 3. Profiles list
        scrolled = Gtk.ScrolledWindow()
        scrolled.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self._profiles_page = Adw.PreferencesPage()
        self._profile_groups: list[Gtk.Widget] = []
        scrolled.set_child(self._profiles_page)
        self._networks_stack.add_named(scrolled, "profiles")

        self._networks_stack.set_visible_child_name("offline")
        return self._networks_stack

    def _build_settings_page(self) -> Gtk.Widget:
        scrolled = Gtk.ScrolledWindow()
        scrolled.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        page = Adw.PreferencesPage()

        # Access & Security
        access_group = Adw.PreferencesGroup(
            title="Access & Security",
            description="Control Polkit authentication on launch and group permissions.",
        )

        auth_row = Adw.ActionRow(
            title="Authenticate on launch",
            subtitle=(
                'Always prompt Polkit on launch regardless of permissions '
                '(shows "configure meshmux" when service and socket are already accessible).'
            ),
        )
        self._auth_launch_check = Gtk.CheckButton()
        self._auth_launch_check.set_valign(Gtk.Align.CENTER)
        self._updating_auth_check = True
        try:
            self._auth_launch_check.set_active(
                effective_authenticate_on_launch(self._settings.authenticate_on_launch)
            )
        finally:
            self._updating_auth_check = False
        self._auth_launch_check.connect("toggled", self._on_auth_on_launch_toggled)
        auth_row.add_prefix(self._auth_launch_check)
        auth_row.set_activatable_widget(self._auth_launch_check)
        access_group.add(auth_row)

        self._group_status_row = Adw.ActionRow(
            title="Group Membership",
            subtitle="",
        )
        self._group_status_row.add_css_class("property")
        access_group.add(self._group_status_row)
        self._refresh_group_status()
        page.add(access_group)

        # Auto-ping preference
        mon_group = Adw.PreferencesGroup(
            title="Latency Monitoring",
            description="Periodically measure round-trip latency to connected peers.",
        )
        self._autoping_row = Adw.ComboRow(
            title="Auto-Ping Interval",
            subtitle="Saved in ~/.config/meshmux/gtk.json",
        )
        self._autoping_row.set_model(Gtk.StringList.new(AUTO_PING_LABELS))
        try:
            idx = AUTO_PING_INTERVALS.index(self._settings.auto_ping_interval)
        except ValueError:
            idx = 0
        self._autoping_row.set_selected(idx)
        self._autoping_row.connect("notify::selected", self._on_autoping_changed)
        mon_group.add(self._autoping_row)
        page.add(mon_group)

        # Daemon & Diagnostics
        diag_group = Adw.PreferencesGroup(
            title="Daemon & Diagnostics",
            description="Control socket information and live status JSON.",
        )
        self._socket_row = Adw.ActionRow(
            title="Control Socket",
            subtitle=str(self._client.current_socket_path()),
        )
        self._socket_row.add_css_class("property")
        copy_sock_btn = Gtk.Button.new_from_icon_name("edit-copy-symbolic")
        copy_sock_btn.add_css_class("flat")
        copy_sock_btn.set_valign(Gtk.Align.CENTER)
        copy_sock_btn.set_tooltip_text("Copy socket path")
        copy_sock_btn.connect(
            "clicked",
            lambda *_: self._copy_text("Socket path", str(self._client.last_socket_path)),
        )
        self._socket_row.add_suffix(copy_sock_btn)
        diag_group.add(self._socket_row)

        self._daemon_state_row = Adw.ActionRow(
            title="Daemon Status",
            subtitle="Connecting…",
        )
        self._daemon_state_row.add_css_class("property")
        diag_group.add(self._daemon_state_row)

        candidates_str = "\n".join(str(p) for p in candidate_socket_paths(self._client.socket_override))
        search_row = Adw.ActionRow(
            title="Socket Search Order",
            subtitle=candidates_str,
        )
        search_row.add_css_class("property")
        diag_group.add(search_row)

        copy_diag_row = Adw.ActionRow(
            title="Live Status JSON",
            subtitle="Copy full daemon diagnostics snapshot to clipboard",
        )
        self._copy_json_btn = Gtk.Button(label="Copy JSON")
        self._copy_json_btn.set_valign(Gtk.Align.CENTER)
        self._copy_json_btn.set_sensitive(False)
        self._copy_json_btn.connect("clicked", self._copy_diagnostics_json)
        copy_diag_row.add_suffix(self._copy_json_btn)
        diag_group.add(copy_diag_row)

        json_expander = Adw.ExpanderRow(
            title="Inspect Raw Status JSON",
            subtitle="Live payload returned by the daemon status command",
        )
        self._json_buffer = Gtk.TextBuffer()
        json_view = Gtk.TextView(buffer=self._json_buffer)
        json_view.set_editable(False)
        json_view.set_monospace(True)
        json_view.set_wrap_mode(Gtk.WrapMode.WORD_CHAR)
        json_view.add_css_class("meshmux-json-view")
        json_view.set_top_margin(8)
        json_view.set_bottom_margin(8)
        json_view.set_left_margin(12)
        json_view.set_right_margin(12)

        json_scroll = Gtk.ScrolledWindow()
        json_scroll.set_min_content_height(220)
        json_scroll.set_max_content_height(360)
        json_scroll.set_child(json_view)
        json_expander.add_row(json_scroll)
        diag_group.add(json_expander)

        page.add(diag_group)
        scrolled.set_child(page)
        return scrolled

    def _setup_actions(self) -> None:
        refresh_action = Gio.SimpleAction.new("refresh", None)
        refresh_action.connect("activate", lambda *_: self._poll_now())
        self.add_action(refresh_action)

        about_action = Gio.SimpleAction.new("about", None)
        about_action.connect("activate", self._show_about_dialog)
        self.add_action(about_action)

    def _show_about_dialog(self, *_args) -> None:
        about = Adw.AboutDialog(
            application_name=APP_NAME,
            application_icon=APP_ID,
            version=__version__,
            developer_name="meshmux",
            comments="Connect several NetBird and Tailscale accounts at once through one VPN tunnel.",
            website="https://github.com/meshmux/meshmux",
            license_type=Gtk.License.MIT_X11,
        )
        about.present(self)

    def _on_close_request(self, *_args) -> bool:
        if self._poll_source_id is not None:
            GLib.source_remove(self._poll_source_id)
            self._poll_source_id = None
        if self._ping_source_id is not None:
            GLib.source_remove(self._ping_source_id)
            self._ping_source_id = None
        self._executor.shutdown(wait=False, cancel_futures=True)
        return False

    # ── Background worker dispatch ──────────────────────────────────────────

    def _run_async(
        self,
        fn: Callable[[], Any],
        on_success: Optional[Callable[[Any], None]] = None,
        on_error: Optional[Callable[[Exception], None]] = None,
    ) -> None:
        def worker() -> None:
            try:
                result = fn()
            except Exception as exc:
                if on_error is not None:
                    GLib.idle_add(self._safe_cb, on_error, exc)
                else:
                    GLib.idle_add(self._show_toast, str(exc))
                return
            if on_success is not None:
                GLib.idle_add(self._safe_cb, on_success, result)

        self._executor.submit(worker)

    @staticmethod
    def _safe_cb(cb: Callable[[Any], None], arg: Any) -> bool:
        cb(arg)
        return False

    def _is_custom_socket(self) -> bool:
        return (
            self._client.socket_override is not None
            and self._client.socket_override.resolve() != SYSTEM_SOCKET
        )

    def _run_startup_elevation(self) -> None:
        if self._elevation_in_flight:
            return
        self._elevation_in_flight = True
        self._startup_authorized = False

        if self._poll_source_id is not None:
            GLib.source_remove(self._poll_source_id)
            self._poll_source_id = None

        self._conn_banner.set_revealed(False)
        self._offline_retry_btn.set_visible(False)
        self._offline_page.set_icon_name("dialog-password-symbolic")
        self._offline_page.set_title("Authenticating…")
        self._offline_page.set_description("Checking meshmux service and permissions…")
        self._offline_instructions.set_markup("")
        self._networks_stack.set_visible_child_name("offline")

        custom_sock = self._is_custom_socket()
        auth_setting = self._settings.authenticate_on_launch

        def worker() -> ElevationPlan:
            if custom_sock:
                plan = build_launch_plan(
                    service_running=True,
                    socket_accessible=True,
                    authenticate_on_launch=auth_setting,
                )
            else:
                probe = probe_startup_state(SYSTEM_SOCKET)
                plan = build_launch_plan(
                    service_running=probe.service_running,
                    socket_accessible=probe.socket_accessible,
                    authenticate_on_launch=effective_authenticate_on_launch(auth_setting),
                )

            if plan.action is not None:
                GLib.idle_add(self._set_waiting_description, plan.message or "")
                run_elevation(plan.action)
            return plan

        def on_ok(_plan: ElevationPlan) -> None:
            self._elevation_in_flight = False
            self._startup_authorized = True
            self._refresh_group_status()
            self._schedule_poll(immediate=True)

        def on_err(exc: Exception) -> None:
            self._elevation_in_flight = False
            self._startup_authorized = False
            self._on_elevation_error(exc)

        self._run_async(worker, on_success=on_ok, on_error=on_err)

    def _set_waiting_description(self, message: str) -> bool:
        if self._elevation_in_flight and message:
            self._offline_page.set_description(message)
        return False

    def _on_elevation_error(self, exc: Exception) -> None:
        self._status = None
        self._last_raw_json = None
        self._copy_json_btn.set_sensitive(False)
        self._add_btn.set_sensitive(False)
        self._ping_btn.set_sensitive(False)
        self._master_switch.set_sensitive(False)
        self._exit_page.update_status(None)

        cancelled = isinstance(exc, PolkitError) and exc.cancelled
        if cancelled:
            self._offline_page.set_icon_name("dialog-password-symbolic")
            self._offline_page.set_title("Elevation Cancelled")
            self._offline_page.set_description(
                "Authentication is required to connect to meshmux."
            )
            self._offline_instructions.set_markup("")
            self._daemon_state_row.set_subtitle("Elevation cancelled")
        else:
            self._offline_page.set_icon_name("dialog-error-symbolic")
            self._offline_page.set_title("Elevation Failed")
            self._offline_page.set_description(str(exc))
            self._offline_instructions.set_markup("")
            self._daemon_state_row.set_subtitle(f"Elevation failed: {exc}")

        self._offline_retry_btn.set_label("Retry Elevation…")
        self._offline_retry_btn.set_visible(True)
        self._networks_stack.set_visible_child_name("offline")

    def _schedule_poll(self, immediate: bool = False) -> None:
        if immediate:
            self._poll_now()
        if self._poll_source_id is None:
            self._poll_source_id = GLib.timeout_add_seconds(2, self._on_poll_tick)

    def _on_poll_tick(self) -> bool:
        if not self._startup_authorized or self._elevation_in_flight:
            return False
        self._poll_now()
        return True

    def _poll_now(self) -> None:
        if self._poll_in_flight or self._elevation_in_flight:
            return
        self._poll_in_flight = True
        self._run_async(
            self._client.status,
            on_success=self._on_status_loaded,
            on_error=self._on_status_error,
        )

    def _on_status_loaded(self, status: DaemonStatus) -> None:
        self._poll_in_flight = False
        self._last_error = None
        self._status = status

        self._socket_row.set_subtitle(str(self._client.last_socket_path))
        self._daemon_state_row.set_subtitle(
            "Connected (tunnel active)" if status.enabled else "Connected (tunnel paused)"
        )
        self._copy_json_btn.set_sensitive(True)
        self._add_btn.set_sensitive(True)
        self._ping_btn.set_sensitive(True)
        self._master_switch.set_sensitive(True)

        self._updating_controls = True
        try:
            self._master_switch.set_active(status.enabled)
            self._master_switch.set_state(status.enabled)
        finally:
            self._updating_controls = False

        self._conn_banner.set_revealed(False)

        raw_str = json.dumps(status.raw, sort_keys=True)
        if raw_str != self._last_raw_json:
            self._last_raw_json = raw_str
            pretty = json.dumps(status.raw, indent=2)
            self._json_buffer.set_text(pretty)
            self._render_networks(status)
            self._exit_page.update_status(status)

    def _on_status_error(self, exc: Exception) -> None:
        self._poll_in_flight = False
        self._status = None
        self._last_raw_json = None
        self._copy_json_btn.set_sensitive(False)
        self._add_btn.set_sensitive(False)
        self._ping_btn.set_sensitive(False)
        self._master_switch.set_sensitive(False)
        self._exit_page.update_status(None)

        self._socket_row.set_subtitle(str(self._client.last_socket_path))

        if isinstance(exc, DaemonUnavailableError):
            self._last_error = exc
            if exc.permission_denied:
                self._daemon_state_row.set_subtitle("Permission denied on socket")
                self._conn_banner.set_title(
                    f"Cannot access {exc.socket_path}. Elevation required to continue."
                )
                self._offline_page.set_icon_name("dialog-password-symbolic")
                self._offline_page.set_title("Elevation Required")
                self._offline_page.set_description(
                    f"Elevation required to use {exc.socket_path}"
                )
                self._offline_instructions.set_markup("")
            else:
                self._daemon_state_row.set_subtitle("Daemon not running")
                self._conn_banner.set_title(
                    "meshmux.service is not running. Elevate to start the service."
                )
                self._offline_page.set_icon_name("network-offline-symbolic")
                self._offline_page.set_title("meshmux Service Stopped")
                self._offline_page.set_description(
                    f"Could not connect to {exc.socket_path}."
                )
                self._offline_instructions.set_markup("")
            self._offline_retry_btn.set_label("Retry Elevation…")
            self._offline_retry_btn.set_visible(True)
        else:
            self._daemon_state_row.set_subtitle(f"Error: {exc}")
            self._conn_banner.set_title(str(exc))
            self._offline_page.set_icon_name("dialog-error-symbolic")
            self._offline_page.set_title("Daemon Error")
            self._offline_page.set_description(str(exc))
            self._offline_instructions.set_markup("")
            self._offline_retry_btn.set_label("Retry Elevation…")
            self._offline_retry_btn.set_visible(True)

        self._conn_banner.set_revealed(True)
        self._networks_stack.set_visible_child_name("offline")
        self._json_buffer.set_text("")

    # ── Networks rendering ──────────────────────────────────────────────────

    def _render_networks(self, status: DaemonStatus) -> None:
        for widget in self._profile_groups:
            self._profiles_page.remove(widget)
        self._profile_groups.clear()

        if not status.profiles:
            self._networks_stack.set_visible_child_name("empty")
            return

        self._networks_stack.set_visible_child_name("profiles")
        profile_names = status.profile_names()

        # Problems or conflicts alert group at top
        if status.problems or status.conflicts:
            alert_group = Adw.PreferencesGroup(title="Attention Needed")
            for problem in status.problems:
                row = Adw.ActionRow(title="System Problem", subtitle=problem)
                icon = Gtk.Image.new_from_icon_name("dialog-warning-symbolic")
                icon.add_css_class("warning")
                row.add_prefix(icon)
                alert_group.add(row)
            for conflict in status.conflicts:
                winner = profile_names.get(str(conflict.get("winner", "")), str(conflict.get("winner", "")))
                loser = profile_names.get(str(conflict.get("loser", "")), str(conflict.get("loser", "")))
                reason = conflict.get("reason") or {}
                if isinstance(reason, dict) and reason.get("kind") == "peer_addresses":
                    addrs = ", ".join(str(a) for a in (reason.get("addrs") or []))
                    desc = f"{winner} and {loser} share peer address(es): {addrs}"
                elif isinstance(reason, dict) and reason.get("kind") == "prefix":
                    desc = f"{winner} ({reason.get('winner')}) overlaps {loser} ({reason.get('loser')})"
                else:
                    desc = f"Overlap between {winner} and {loser}"
                row = Adw.ActionRow(title="Address Conflict", subtitle=desc)
                icon = Gtk.Image.new_from_icon_name("dialog-warning-symbolic")
                icon.add_css_class("warning")
                row.add_prefix(icon)
                alert_group.add(row)
            self._profiles_page.add(alert_group)
            self._profile_groups.append(alert_group)

        for profile in status.profiles:
            group = self._build_profile_group(profile, profile_names)
            self._profiles_page.add(group)
            self._profile_groups.append(group)

    def _build_profile_group(self, profile: ProfileInfo, profile_names: dict[str, str]) -> Adw.PreferencesGroup:
        subtitle_bits = [profile.kind_display, f"*.{profile.label}.{profile.qualified_suffix}"]
        if profile.address:
            subtitle_bits.append(profile.address)
        if profile.account and profile.account.name:
            subtitle_bits.append(profile.account.name)

        group = Adw.PreferencesGroup(
            title=profile.name,
            description=" · ".join(subtitle_bits),
        )

        # Header suffix: status pill + Off|Partial|On segmented toggle + Manage button
        suffix_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        suffix_box.set_valign(Gtk.Align.CENTER)

        pill = self._make_state_pill(profile.state)
        suffix_box.append(pill)

        # Mode segmented control (NO priority ordering)
        mode_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=0)
        mode_box.add_css_class("linked")

        btn_off = Gtk.ToggleButton(label="Off")
        btn_partial = Gtk.ToggleButton(label="Partial")
        btn_on = Gtk.ToggleButton(label="On")
        btn_partial.set_group(btn_off)
        btn_on.set_group(btn_off)

        btn_off.set_active(profile.mode == "off")
        btn_partial.set_active(profile.mode == "qualified")
        btn_on.set_active(profile.mode == "on")

        blocked_tip = profile.on_blocked_tooltip(profile_names)
        if blocked_tip and profile.mode != "on":
            btn_on.set_sensitive(False)
            btn_on.set_tooltip_text(blocked_tip)
        else:
            btn_on.set_tooltip_text("Expose network's own addresses and DNS names alongside Qualified names")

        btn_partial.set_tooltip_text(
            f"Reach peers via Qualified names (*.{profile.label}.{profile.qualified_suffix}) without address conflicts"
        )
        btn_off.set_tooltip_text("Disconnect this profile")

        btn_off.connect("toggled", self._on_profile_mode_toggled, profile.id, "off")
        btn_partial.connect("toggled", self._on_profile_mode_toggled, profile.id, "qualified")
        btn_on.connect("toggled", self._on_profile_mode_toggled, profile.id, "on")

        mode_box.append(btn_off)
        mode_box.append(btn_partial)
        mode_box.append(btn_on)
        suffix_box.append(mode_box)

        manage_btn = Gtk.Button.new_from_icon_name("document-edit-symbolic")
        manage_btn.add_css_class("flat")
        manage_btn.set_tooltip_text(f"Manage {profile.name}")
        manage_btn.connect("clicked", lambda _b, p=profile: self._open_manage_dialog(p))
        suffix_box.append(manage_btn)

        group.set_header_suffix(suffix_box)

        # Inline Sign In banner when needs_login
        if profile.state == "needs_login":
            login_subtitle = (
                "Open the sign-in page in your browser to authenticate this device."
                if profile.login_url
                else "Request a sign-in link to authenticate this device."
            )
            login_row = Adw.ActionRow(title="Sign In Required", subtitle=login_subtitle)
            icon = Gtk.Image.new_from_icon_name("dialog-password-symbolic")
            icon.add_css_class("accent")
            login_row.add_prefix(icon)

            login_actions = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=6)
            login_actions.set_valign(Gtk.Align.CENTER)

            if profile.login_code:
                code_lbl = Gtk.Label(label=profile.login_code)
                code_lbl.add_css_class("meshmux-code-box")
                code_lbl.set_selectable(True)
                login_actions.append(code_lbl)

                copy_code_btn = Gtk.Button.new_from_icon_name("edit-copy-symbolic")
                copy_code_btn.add_css_class("flat")
                copy_code_btn.set_tooltip_text("Copy verification code")
                copy_code_btn.connect(
                    "clicked",
                    lambda _b, c=profile.login_code: self._copy_text("Login code", c),
                )
                login_actions.append(copy_code_btn)

            if profile.login_url:
                open_btn = Gtk.Button(label="Open Sign In")
                open_btn.add_css_class("suggested-action")
                open_btn.connect("clicked", lambda _b, u=profile.login_url: self._launch_uri(u))
                login_actions.append(open_btn)
            else:
                req_btn = Gtk.Button(label="Get Sign-In Link")
                req_btn.add_css_class("suggested-action")
                req_btn.connect("clicked", lambda _b, pid=profile.id: self._request_login(pid))
                login_actions.append(req_btn)

            login_row.add_suffix(login_actions)
            group.add(login_row)

        if profile.state == "needs_approval":
            approval_row = Adw.ActionRow(
                title="Waiting for Admin Approval",
                subtitle="Signed in — an administrator must approve this device in the network console.",
            )
            icon = Gtk.Image.new_from_icon_name("dialog-information-symbolic")
            icon.add_css_class("warning")
            approval_row.add_prefix(icon)
            group.add(approval_row)

        if profile.error:
            err_row = Adw.ActionRow(title="Connection Error", subtitle=profile.error)
            icon = Gtk.Image.new_from_icon_name("dialog-error-symbolic")
            icon.add_css_class("error")
            err_row.add_prefix(icon)
            group.add(err_row)

        # Expandable & searchable device list
        device_count = len(profile.devices)
        online_count = sum(1 for d in profile.devices if d.online is True)
        if device_count > 0:
            dev_subtitle = f"{online_count} online · {device_count} total"
        elif profile.mode == "off":
            dev_subtitle = "Profile is off"
        else:
            dev_subtitle = f"{profile.peers} peer(s)" if profile.peers else "No peers discovered yet"

        expander = Adw.ExpanderRow(
            title=f"Devices ({device_count})",
            subtitle=dev_subtitle,
        )
        expander.set_enable_expansion(device_count > 0)
        expander.set_expanded(profile.id in self._expanded_profiles and device_count > 0)
        expander.connect("notify::expanded", self._on_expander_toggled, profile.id)

        if device_count > 0:
            device_rows: list[tuple[DeviceInfo, Adw.ActionRow]] = []

            if device_count >= 4:
                search_row = Adw.PreferencesRow()
                search_row.set_activatable(False)
                search_entry = Gtk.SearchEntry(placeholder_text="Filter devices by name, DNS, or IP…")
                search_entry.set_margin_top(6)
                search_entry.set_margin_bottom(6)
                search_entry.set_margin_start(12)
                search_entry.set_margin_end(12)
                prev_query = self._device_queries.get(profile.id, "")
                if prev_query:
                    search_entry.set_text(prev_query)
                search_row.set_child(search_entry)
                expander.add_row(search_row)
            else:
                search_entry = None

            sorted_devices = sorted(
                profile.devices,
                key=lambda d: (0 if d.online is True else (1 if d.online is None else 2), d.name.lower()),
            )
            for dev in sorted_devices:
                row = self._build_device_row(profile, dev, profile_names)
                expander.add_row(row)
                device_rows.append((dev, row))

            if search_entry is not None:
                def apply_filter(entry: Gtk.SearchEntry, pid: str = profile.id, rows=device_rows) -> None:
                    q = entry.get_text().strip().lower()
                    self._device_queries[pid] = q
                    for dev_item, dev_row in rows:
                        if not q:
                            dev_row.set_visible(True)
                            continue
                        haystack = " ".join(
                            filter(
                                None,
                                [
                                    dev_item.name,
                                    dev_item.dns,
                                    dev_item.v4,
                                    dev_item.v6,
                                    dev_item.qualified_name,
                                    dev_item.qualified_v6,
                                ],
                            )
                        ).lower()
                        dev_row.set_visible(q in haystack)

                search_entry.connect("search-changed", apply_filter)
                if self._device_queries.get(profile.id):
                    apply_filter(search_entry)

        group.add(expander)
        return group

    def _build_device_row(
        self,
        profile: ProfileInfo,
        device: DeviceInfo,
        profile_names: dict[str, str],
    ) -> Adw.ActionRow:
        sub_parts = [p for p in (device.dns, device.v4 or device.v6) if p]
        row = Adw.ActionRow(
            title=device.name,
            subtitle=" · ".join(sub_parts) if sub_parts else device.id,
        )
        row.set_activatable(True)
        row.connect(
            "activated",
            lambda _r, p=profile, d=device, names=profile_names: self._open_device_dialog(p, d, names),
        )

        # Online status dot
        dot = Gtk.Box()
        dot.add_css_class("meshmux-dot")
        dot.set_valign(Gtk.Align.CENTER)
        if device.online is True:
            dot.add_css_class("meshmux-dot-online")
            dot.set_tooltip_text("Online")
        elif device.online is False:
            dot.add_css_class("meshmux-dot-offline")
            dot.set_tooltip_text("Offline")
        else:
            dot.add_css_class("meshmux-dot-unknown")
            dot.set_tooltip_text("Status unknown / idle")
        row.add_prefix(dot)

        if device.collisions:
            warn_icon = Gtk.Image.new_from_icon_name("dialog-warning-symbolic")
            warn_icon.add_css_class("warning")
            warn_icon.set_tooltip_text("Address collision detected — click to resolve")
            row.add_suffix(warn_icon)

        if device.relayed is True:
            relay_lbl = Gtk.Label(label="Relayed")
            relay_lbl.add_css_class("meshmux-pill")
            relay_lbl.add_css_class("meshmux-pill-warning")
            relay_lbl.set_valign(Gtk.Align.CENTER)
            row.add_suffix(relay_lbl)

        lat = format_latency(device.latency_ms)
        if lat:
            lat_lbl = Gtk.Label(label=lat)
            lat_lbl.add_css_class("caption")
            lat_lbl.add_css_class("dim-label")
            lat_lbl.set_valign(Gtk.Align.CENTER)
            row.add_suffix(lat_lbl)

        chevron = Gtk.Image.new_from_icon_name("go-next-symbolic")
        chevron.add_css_class("dim-label")
        row.add_suffix(chevron)
        return row

    @staticmethod
    def _make_state_pill(state: str) -> Gtk.Label:
        labels = {
            "connected": ("Connected", "meshmux-pill-success"),
            "starting": ("Starting", "meshmux-pill-accent"),
            "needs_login": ("Sign In", "meshmux-pill-warning"),
            "needs_approval": ("Approval", "meshmux-pill-warning"),
            "error": ("Error", "meshmux-pill-error"),
            "stopped": ("Stopped", "meshmux-pill-muted"),
            "off": ("Off", "meshmux-pill-muted"),
        }
        text, css = labels.get(state, (state.replace("_", " ").title(), "meshmux-pill-muted"))
        lbl = Gtk.Label(label=text)
        lbl.add_css_class("meshmux-pill")
        lbl.add_css_class(css)
        return lbl

    # ── User actions ────────────────────────────────────────────────────────

    def _on_expander_toggled(self, expander: Adw.ExpanderRow, _pspec: Any, profile_id: str) -> None:
        if expander.get_expanded():
            self._expanded_profiles.add(profile_id)
        else:
            self._expanded_profiles.discard(profile_id)

    def _on_master_switch_changed(self, _switch: Gtk.Switch, state: bool) -> bool:
        if self._updating_controls:
            return False
        self._run_async(
            lambda: self._client.enable(state),
            on_success=lambda _r: self._after_mutation("meshmux enabled" if state else "meshmux paused"),
            on_error=self._on_mutation_error,
        )
        return True

    def _on_profile_mode_toggled(self, button: Gtk.ToggleButton, profile_id: str, mode: str) -> None:
        if not button.get_active() or self._status is None:
            return
        prof = self._status.profile_by_id(profile_id)
        if prof is not None and prof.mode == mode:
            return
        self._run_async(
            lambda: self._client.set_mode(profile_id, mode),
            on_success=lambda _r: self._after_mutation(),
            on_error=self._on_mutation_error,
        )

    def _open_add_dialog(self, *_args) -> None:
        dialog = AddNetworkDialog(on_submit=self._add_profile)
        dialog.present(self)

    def _add_profile(self, name: str, kind: str, label: str, backend: dict) -> None:
        self._run_async(
            lambda: self._client.add_profile(name, kind, label, backend),
            on_success=lambda _r: self._after_mutation(f"Added network “{name}”"),
            on_error=self._on_mutation_error,
        )

    def _open_manage_dialog(self, profile: ProfileInfo) -> None:
        dialog = ManageNetworkDialog(
            profile=profile,
            parent_widget=self,
            on_rename=self._rename_profile,
            on_login=self._request_login,
            on_logout=self._logout_profile,
            on_remove=self._remove_profile,
        )
        dialog.present(self)

    def _rename_profile(self, profile_id: str, name: str, label: str) -> None:
        self._run_async(
            lambda: self._client.rename_profile(profile_id, name, label),
            on_success=lambda _r: self._after_mutation(f"Renamed to “{name}”"),
            on_error=self._on_mutation_error,
        )

    def _request_login(self, profile_id: str) -> None:
        self._run_async(
            lambda: self._client.login(profile_id),
            on_success=lambda _r: self._after_mutation("Requested sign-in link"),
            on_error=self._on_mutation_error,
        )

    def _logout_profile(self, profile_id: str) -> None:
        self._run_async(
            lambda: self._client.logout(profile_id),
            on_success=lambda _r: self._after_mutation("Signed out"),
            on_error=self._on_mutation_error,
        )

    def _remove_profile(self, profile_id: str) -> None:
        self._run_async(
            lambda: self._client.remove_profile(profile_id),
            on_success=lambda _r: self._after_mutation("Network removed"),
            on_error=self._on_mutation_error,
        )

    def _open_device_dialog(
        self,
        profile: ProfileInfo,
        device: DeviceInfo,
        profile_names: dict[str, str],
    ) -> None:
        dialog = DeviceInfoDialog(
            profile=profile,
            device=device,
            profile_names=profile_names,
            on_copy=self._on_copied,
            on_override=self._set_device_override,
        )
        dialog.present(self)

    def _set_device_override(self, profile_id: str, device_id: str, choice: Optional[str]) -> None:
        self._run_async(
            lambda: self._client.set_device_override(profile_id, device_id, choice),
            on_success=lambda _r: self._after_mutation("Updated device routing"),
            on_error=self._on_mutation_error,
        )

    def _apply_exit_policy(self, policy: ExitPolicy) -> None:
        self._run_async(
            lambda: self._client.set_exit_policy(policy),
            on_success=lambda _r: self._after_mutation("Updated exit node policy"),
            on_error=self._on_mutation_error,
        )

    def _trigger_ping(self, notify: bool = False) -> None:
        if self._status is None:
            return
        self._run_async(
            self._client.ping,
            on_success=lambda _r: self._after_mutation("Pinged peers" if notify else None),
            on_error=self._on_mutation_error if notify else (lambda _e: None),
        )

    def _refresh_group_status(self) -> None:
        user = current_username()
        in_group = user_in_meshmux_group(user)
        if in_group:
            self._group_status_row.set_subtitle(f'{user} · Member of "meshmux" group')
        else:
            self._group_status_row.set_subtitle(f'{user} · Not in "meshmux" group')

    def _on_auth_on_launch_toggled(self, check: Gtk.CheckButton) -> None:
        if self._updating_auth_check:
            return
        want_auth = check.get_active()
        if want_auth:
            self._settings.authenticate_on_launch = True
            try:
                self._settings.save()
            except OSError as exc:
                self._show_toast(f"Could not save settings: {exc}")
                return
            self._show_toast("Will authenticate via Polkit on launch")
            return

        # User unchecked "Authenticate on launch":
        # If not in the "meshmux" group, prompt Polkit to add them first.
        user = current_username()
        if user_in_meshmux_group(user):
            self._settings.authenticate_on_launch = False
            try:
                self._settings.save()
            except OSError as exc:
                self._show_toast(f"Could not save settings: {exc}")
                return
            self._show_toast("Disabled launch authentication")
            return

        check.set_sensitive(False)
        self._show_toast(add_group_message(user))

        def on_group_added(_res: Any) -> None:
            check.set_sensitive(True)
            self._settings.authenticate_on_launch = False
            try:
                self._settings.save()
            except OSError as exc:
                self._show_toast(f"Added to group, but failed to save settings: {exc}")
            else:
                self._show_toast(f'Added "{user}" to the "meshmux" group')
            self._refresh_group_status()

        def on_group_error(exc: Exception) -> None:
            check.set_sensitive(True)
            self._updating_auth_check = True
            try:
                check.set_active(True)
            finally:
                self._updating_auth_check = False
            if isinstance(exc, PolkitError) and exc.cancelled:
                self._show_toast("Cancelled — kept Authenticate on launch enabled")
            else:
                self._show_toast(str(exc))

        self._run_async(run_add_to_group, on_success=on_group_added, on_error=on_group_error)

    def _on_autoping_changed(self, row: Adw.ComboRow, _pspec: Any) -> None:
        idx = row.get_selected()
        if 0 <= idx < len(AUTO_PING_INTERVALS):
            interval = AUTO_PING_INTERVALS[idx]
            self._settings.auto_ping_interval = interval
            try:
                self._settings.save()
            except OSError as exc:
                self._show_toast(f"Could not save settings: {exc}")
            self._apply_auto_ping_timer()

    def _apply_auto_ping_timer(self) -> None:
        if self._ping_source_id is not None:
            GLib.source_remove(self._ping_source_id)
            self._ping_source_id = None
        interval = self._settings.auto_ping_interval
        if interval > 0:
            self._ping_source_id = GLib.timeout_add_seconds(interval, self._on_auto_ping_tick)

    def _on_auto_ping_tick(self) -> bool:
        if self._status is not None and self._status.enabled:
            self._trigger_ping(notify=False)
        return True

    def _after_mutation(self, toast: Optional[str] = None) -> None:
        if toast:
            self._show_toast(toast)
        self._last_raw_json = None
        self._poll_now()

    def _on_mutation_error(self, exc: Exception) -> None:
        self._show_toast(str(exc))
        self._last_raw_json = None
        self._poll_now()

    def _launch_uri(self, url: str) -> None:
        try:
            Gio.AppInfo.launch_default_for_uri(url, None)
            self._show_toast("Opened sign-in page in browser")
        except Exception as exc:
            self._copy_text("Sign-in URL", url)
            self._show_toast(f"Could not open browser ({exc}); copied link instead")

    def _copy_diagnostics_json(self, *_args) -> None:
        if self._status is None:
            return
        self._copy_text("Diagnostics JSON", json.dumps(self._status.raw, indent=2))

    def _copy_text(self, label: str, text: str) -> None:
        display = Gdk.Display.get_default()
        if display is not None:
            display.get_clipboard().set(text)
        self._on_copied(label, text)

    def _on_copied(self, label: str, _value: str) -> None:
        self._show_toast(f"Copied {label}")

    def _show_toast(self, message: str) -> None:
        toast = Adw.Toast.new(message)
        toast.set_timeout(3)
        self._toast_overlay.add_toast(toast)


class MeshMuxApplication(Adw.Application):
    """GTK4 + Libadwaita Application entry point."""

    def __init__(self, socket_override: Optional[str] = None):
        super().__init__(
            application_id=APP_ID,
            flags=Gio.ApplicationFlags.DEFAULT_FLAGS,
        )
        self._socket_override = socket_override
        self._css_loaded = False

    def do_startup(self) -> None:
        Adw.Application.do_startup(self)
        self._load_css()

    def _load_css(self) -> None:
        if self._css_loaded:
            return
        display = Gdk.Display.get_default()
        if display is None:
            return
        provider = Gtk.CssProvider()
        provider.load_from_string(APP_CSS)
        Gtk.StyleContext.add_provider_for_display(
            display,
            provider,
            Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION,
        )
        self._css_loaded = True

    def do_activate(self) -> None:
        win = self.props.active_window
        if win is None:
            win = MeshMuxWindow(self, socket_override=self._socket_override)
        win.present()
