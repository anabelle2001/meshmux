"""Add Network and Manage Network Libadwaita dialogs."""

from __future__ import annotations

import socket
from typing import Callable, Optional

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gtk

from .client import ProfileInfo, slugify_label, valid_label


class AddNetworkDialog(Adw.Dialog):
    """Dialog to add a new NetBird or Tailscale profile."""

    def __init__(self, on_submit: Callable[[str, str, str, dict], None]):
        super().__init__()
        self._on_submit = on_submit
        self._label_touched = False

        self.set_title("Add Network")
        self.set_content_width(460)
        self.set_content_height(520)

        toolbar = Adw.ToolbarView()
        header = Adw.HeaderBar()
        header.set_show_end_title_buttons(False)
        header.set_show_start_title_buttons(False)

        cancel_btn = Gtk.Button(label="Cancel")
        cancel_btn.connect("clicked", lambda *_: self.close())
        header.pack_start(cancel_btn)

        self._add_btn = Gtk.Button(label="Add")
        self._add_btn.add_css_class("suggested-action")
        self._add_btn.set_sensitive(False)
        self._add_btn.connect("clicked", self._handle_add)
        header.pack_end(self._add_btn)
        toolbar.add_top_bar(header)

        page = Adw.PreferencesPage()

        basics = Adw.PreferencesGroup(title="Network")
        self._kind_row = Adw.ComboRow(title="Type")
        self._kind_row.set_model(Gtk.StringList.new(["NetBird", "Tailscale"]))
        self._kind_row.connect("notify::selected", self._on_kind_changed)
        basics.add(self._kind_row)

        self._name_row = Adw.EntryRow(title="Display Name")
        self._name_row.connect("changed", self._on_name_changed)
        basics.add(self._name_row)

        self._label_row = Adw.EntryRow(title="DNS Label")
        self._label_row.connect("changed", self._on_label_changed)
        basics.add(self._label_row)

        self._label_hint = Gtk.Label(xalign=0)
        self._label_hint.add_css_class("caption")
        self._label_hint.add_css_class("dim-label")
        self._label_hint.set_margin_top(4)
        self._label_hint.set_margin_start(4)
        self._label_hint.set_wrap(True)
        basics.add(self._label_hint)

        self._hostname_row = Adw.EntryRow(title="Device Hostname")
        self._hostname_row.set_text(socket.gethostname())
        basics.add(self._hostname_row)
        page.add(basics)

        self._backend_group = Adw.PreferencesGroup(
            title="Optional Backend Settings",
            description="Leave blank to sign in via browser against the default server.",
        )
        self._url_row = Adw.EntryRow(title="Management URL")
        self._backend_group.add(self._url_row)

        self._key_row = Adw.PasswordEntryRow(title="Setup Key")
        self._backend_group.add(self._key_row)
        page.add(self._backend_group)

        self._error_label = Gtk.Label(xalign=0)
        self._error_label.add_css_class("error")
        self._error_label.add_css_class("caption")
        self._error_label.set_wrap(True)
        self._error_label.set_margin_start(16)
        self._error_label.set_margin_end(16)
        self._error_label.set_visible(False)

        content_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        content_box.append(page)
        content_box.append(self._error_label)

        scrolled = Gtk.ScrolledWindow()
        scrolled.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scrolled.set_child(content_box)
        toolbar.set_content(scrolled)
        self.set_child(toolbar)

        self._update_kind_fields()
        self._update_validation()

    def _selected_kind(self) -> str:
        return "netbird" if self._kind_row.get_selected() == 0 else "tailscale"

    def _on_kind_changed(self, *_args) -> None:
        self._update_kind_fields()
        self._update_validation()

    def _update_kind_fields(self) -> None:
        if self._selected_kind() == "netbird":
            self._url_row.set_title("Management URL (optional)")
            self._key_row.set_title("Setup Key (optional)")
        else:
            self._url_row.set_title("Control URL (optional)")
            self._key_row.set_title("Auth Key (optional)")

    def _on_name_changed(self, *_args) -> None:
        if not self._label_touched:
            self._label_row.set_text(slugify_label(self._name_row.get_text()))
        self._update_validation()

    def _on_label_changed(self, *_args) -> None:
        expected = slugify_label(self._name_row.get_text())
        if self._label_row.get_text() != expected:
            self._label_touched = True
        self._update_validation()

    def _update_validation(self) -> None:
        name = self._name_row.get_text().strip()
        label = self._label_row.get_text().strip()
        suffix = "netbird6" if self._selected_kind() == "netbird" else "tailscale6"
        if label:
            self._label_hint.set_label(f"Qualified peer names: <device>.{label}.{suffix}")
        else:
            self._label_hint.set_label(f"Lowercase letters, digits, and hyphens (e.g. work.{suffix}).")

        if not name:
            self._error_label.set_visible(False)
            self._add_btn.set_sensitive(False)
            return

        if not valid_label(label):
            self._error_label.set_label("DNS label must use lowercase letters, digits, and hyphens only.")
            self._error_label.set_visible(True)
            self._add_btn.set_sensitive(False)
            return

        self._error_label.set_visible(False)
        self._add_btn.set_sensitive(True)

    def _handle_add(self, *_args) -> None:
        name = self._name_row.get_text().strip()
        label = self._label_row.get_text().strip()
        kind = self._selected_kind()
        hostname = self._hostname_row.get_text().strip() or socket.gethostname()
        url = self._url_row.get_text().strip()
        key = self._key_row.get_text().strip()

        backend: dict[str, str] = {"hostname": hostname}
        if kind == "netbird":
            if url:
                backend["management_url"] = url
            if key:
                backend["setup_key"] = key
        else:
            if url:
                backend["control_url"] = url
            if key:
                backend["auth_key"] = key

        self.close()
        self._on_submit(name, kind, label, backend)


class ManageNetworkDialog(Adw.Dialog):
    """Dialog to rename, sign in/out, or remove an existing profile."""

    def __init__(
        self,
        profile: ProfileInfo,
        parent_widget: Gtk.Widget,
        on_rename: Callable[[str, str, str], None],
        on_login: Callable[[str], None],
        on_logout: Callable[[str], None],
        on_remove: Callable[[str], None],
    ):
        super().__init__()
        self._profile = profile
        self._parent_widget = parent_widget
        self._on_rename = on_rename
        self._on_login = on_login
        self._on_logout = on_logout
        self._on_remove = on_remove

        self.set_title(f"Manage {profile.name}")
        self.set_content_width(440)
        self.set_content_height(460)

        toolbar = Adw.ToolbarView()
        header = Adw.HeaderBar()
        toolbar.add_top_bar(header)

        page = Adw.PreferencesPage()

        # Identity / Rename group
        rename_group = Adw.PreferencesGroup(
            title="Identity",
            description=f"{profile.kind_display} · Qualified suffix .{profile.qualified_suffix}",
        )
        self._name_row = Adw.EntryRow(title="Display Name")
        self._name_row.set_text(profile.name)
        self._name_row.connect("changed", self._update_save_state)
        rename_group.add(self._name_row)

        self._label_row = Adw.EntryRow(title="DNS Label")
        self._label_row.set_text(profile.label)
        self._label_row.connect("changed", self._update_save_state)
        rename_group.add(self._label_row)

        self._save_btn = Gtk.Button(label="Save Changes")
        self._save_btn.add_css_class("suggested-action")
        self._save_btn.set_halign(Gtk.Align.END)
        self._save_btn.set_margin_top(8)
        self._save_btn.connect("clicked", self._handle_save)
        rename_group.add(self._save_btn)
        page.add(rename_group)

        # Account / Session group
        acct_group = Adw.PreferencesGroup(title="Account")
        if profile.account and profile.account.name:
            acct_row = Adw.ActionRow(
                title=profile.account.name,
                subtitle="Signed in via SSO" if profile.account.sso else "Signed in with key",
            )
            acct_row.add_prefix(Gtk.Image.new_from_icon_name("avatar-default-symbolic"))
            acct_group.add(acct_row)

        login_row = Adw.ActionRow(
            title="Sign In",
            subtitle="Request a fresh sign-in link for this network",
        )
        login_btn = Gtk.Button(label="Sign In")
        login_btn.set_valign(Gtk.Align.CENTER)
        login_btn.set_sensitive(profile.mode != "off")
        if profile.mode == "off":
            login_btn.set_tooltip_text("Switch the network to Partial or On before signing in.")
        login_btn.connect("clicked", self._handle_login)
        login_row.add_suffix(login_btn)
        acct_group.add(login_row)

        logout_row = Adw.ActionRow(
            title="Sign Out",
            subtitle="Forget this account on this machine",
        )
        logout_btn = Gtk.Button(label="Sign Out")
        logout_btn.set_valign(Gtk.Align.CENTER)
        logout_btn.connect("clicked", self._handle_logout)
        logout_row.add_suffix(logout_btn)
        acct_group.add(logout_row)
        page.add(acct_group)

        # Danger zone
        danger_group = Adw.PreferencesGroup(title="Remove Network")
        remove_row = Adw.ActionRow(
            title="Delete Profile",
            subtitle="Removes local configuration and keys for this network",
        )
        remove_btn = Gtk.Button(label="Delete")
        remove_btn.add_css_class("destructive-action")
        remove_btn.set_valign(Gtk.Align.CENTER)
        remove_btn.connect("clicked", self._confirm_remove)
        remove_row.add_suffix(remove_btn)
        danger_group.add(remove_row)
        page.add(danger_group)

        scrolled = Gtk.ScrolledWindow()
        scrolled.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        scrolled.set_child(page)
        toolbar.set_content(scrolled)
        self.set_child(toolbar)

        self._update_save_state()

    def _update_save_state(self, *_args) -> None:
        name = self._name_row.get_text().strip()
        label = self._label_row.get_text().strip()
        changed = name != self._profile.name or label != self._profile.label
        self._save_btn.set_sensitive(bool(name) and valid_label(label) and changed)

    def _handle_save(self, *_args) -> None:
        name = self._name_row.get_text().strip()
        label = self._label_row.get_text().strip()
        self.close()
        self._on_rename(self._profile.id, name, label)

    def _handle_login(self, *_args) -> None:
        self.close()
        self._on_login(self._profile.id)

    def _handle_logout(self, *_args) -> None:
        self.close()
        self._on_logout(self._profile.id)

    def _confirm_remove(self, *_args) -> None:
        alert = Adw.AlertDialog(
            heading=f"Delete “{self._profile.name}”?",
            body="This removes the profile and its local keys from meshmux. The device remains registered in your network admin console until removed there.",
        )
        alert.add_response("cancel", "Cancel")
        alert.add_response("delete", "Delete")
        alert.set_response_appearance("delete", Adw.ResponseAppearance.DESTRUCTIVE)
        alert.set_default_response("cancel")
        alert.set_close_response("cancel")
        alert.connect("response", self._on_remove_response)
        alert.present(self._parent_widget)

    def _on_remove_response(self, _dialog: Adw.AlertDialog, response: str) -> None:
        if response == "delete":
            self.close()
            self._on_remove(self._profile.id)
