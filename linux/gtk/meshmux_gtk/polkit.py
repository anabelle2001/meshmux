"""Startup service/socket probing and Polkit elevation helpers for meshmux-gtk."""

from __future__ import annotations

from dataclasses import dataclass
import enum
import errno
import getpass
import grp
import os
from pathlib import Path
import pwd
import shutil
import socket
import subprocess
from typing import Optional

from .client import SYSTEM_SOCKET

SERVICE_NAME = "meshmux.service"
GROUP_NAME = "meshmux"
INSTALLED_POLKIT_DIR = Path("/usr/lib/meshmux-gtk/polkit")
DEV_POLKIT_DIR = Path(__file__).resolve().parents[3] / "packaging" / "linux" / "polkit"


class ElevationAction(enum.Enum):
    START_SERVICE = "start-service"
    USE_SOCKET = "use-socket"
    START_AND_USE_SOCKET = "start-and-use-socket"
    CONFIGURE = "configure"
    ADD_GROUP = "add-group"

    @property
    def wrapper_name(self) -> str:
        return {
            ElevationAction.START_SERVICE: "meshmux-pk-start",
            ElevationAction.USE_SOCKET: "meshmux-pk-socket",
            ElevationAction.START_AND_USE_SOCKET: "meshmux-pk-start-socket",
            ElevationAction.CONFIGURE: "meshmux-pk-configure",
            ElevationAction.ADD_GROUP: "meshmux-pk-add-group",
        }[self]


class PolkitError(Exception):
    """Raised when a Polkit elevation attempt fails or is cancelled."""

    def __init__(self, message: str, cancelled: bool = False):
        super().__init__(message)
        self.cancelled = cancelled


@dataclass(frozen=True)
class StartupProbe:
    service_running: bool
    socket_accessible: bool


@dataclass(frozen=True)
class ElevationPlan:
    action: Optional[ElevationAction]
    needed: tuple[str, ...]
    message: Optional[str]


def current_username() -> str:
    """Return the current real user's login name."""
    try:
        return pwd.getpwuid(os.getuid()).pw_name
    except KeyError:
        return getpass.getuser()


def user_in_meshmux_group(username: Optional[str] = None) -> bool:
    """Return True if the user is a member of the system 'meshmux' group (or root)."""
    if username is None and os.geteuid() == 0:
        return True
    user = username or current_username()
    try:
        group = grp.getgrnam(GROUP_NAME)
    except KeyError:
        return False
    if user in group.gr_mem:
        return True
    try:
        pw = pwd.getpwnam(user)
        if pw.pw_gid == group.gr_gid:
            return True
    except KeyError:
        pass
    return False


def process_has_meshmux_group() -> bool:
    """Return True if this process's active credentials include the 'meshmux' group (or root)."""
    if os.geteuid() == 0:
        return True
    try:
        gid = grp.getgrnam(GROUP_NAME).gr_gid
    except KeyError:
        return False
    return gid == os.getegid() or gid in os.getgroups()


def effective_authenticate_on_launch(setting_value: bool, in_group: Optional[bool] = None) -> bool:
    """Users not in the meshmux group effectively authenticate on launch until they join it."""
    if setting_value:
        return True
    member = user_in_meshmux_group() if in_group is None else in_group
    return not member


def is_service_active() -> bool:
    """Return True if systemd reports meshmux.service as active."""
    systemctl = shutil.which("systemctl")
    if not systemctl:
        return False
    try:
        res = subprocess.run(
            [systemctl, "is-active", "--quiet", SERVICE_NAME],
            check=False,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=3.0,
        )
        return res.returncode == 0
    except (OSError, subprocess.SubprocessError):
        return False


def probe_startup_state(socket_path: Path = SYSTEM_SOCKET) -> StartupProbe:
    """Probe whether meshmux.service is running and whether the control socket is accessible."""
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    sock.settimeout(1.5)
    try:
        sock.connect(str(socket_path))
        return StartupProbe(service_running=True, socket_accessible=True)
    except PermissionError:
        return StartupProbe(service_running=is_service_active(), socket_accessible=False)
    except OSError as exc:
        if exc.errno in (errno.EACCES, errno.EPERM):
            return StartupProbe(service_running=is_service_active(), socket_accessible=False)
        # ENOENT / ECONNREFUSED: daemon is not listening yet.
        # Predict whether this process can open the socket once started.
        return StartupProbe(
            service_running=False,
            socket_accessible=process_has_meshmux_group(),
        )
    finally:
        sock.close()


def build_launch_plan(
    service_running: bool,
    socket_accessible: bool,
    authenticate_on_launch: bool,
) -> ElevationPlan:
    """Decide whether launch requires Polkit and compute the exact prompt message."""
    needed: list[str] = []
    if not service_running:
        needed.append(f"start {SERVICE_NAME}")
    if not socket_accessible:
        needed.append(f"use {SYSTEM_SOCKET}")

    if needed:
        message = "Elevation required to " + ", ".join(needed)
        if not service_running and not socket_accessible:
            action = ElevationAction.START_AND_USE_SOCKET
        elif not service_running:
            action = ElevationAction.START_SERVICE
        else:
            action = ElevationAction.USE_SOCKET
        return ElevationPlan(action=action, needed=tuple(needed), message=message)

    if authenticate_on_launch:
        return ElevationPlan(
            action=ElevationAction.CONFIGURE,
            needed=(),
            message="Elevation required to configure meshmux",
        )

    return ElevationPlan(action=None, needed=(), message=None)


def add_group_message(username: Optional[str] = None) -> str:
    """Human-readable prompt description for adding a user to the meshmux group."""
    user = username or current_username()
    return f'Elevation required to add user "{user}" to the "{GROUP_NAME}" group'


def resolve_wrapper_path(action: ElevationAction) -> Path:
    """Locate the pkexec wrapper executable for an elevation action."""
    installed = INSTALLED_POLKIT_DIR / action.wrapper_name
    if installed.is_file():
        return installed
    dev = DEV_POLKIT_DIR / action.wrapper_name
    if dev.is_file():
        return dev
    raise PolkitError(
        f"Polkit helper not found at {installed}. Reinstall the meshmux-gtk package.",
        cancelled=False,
    )


def run_elevation(action: ElevationAction) -> None:
    """Invoke pkexec for the requested elevation action."""
    pkexec = shutil.which("pkexec")
    if not pkexec:
        raise PolkitError(
            "pkexec is not installed. Install polkit / pkexec to enable elevation.",
            cancelled=False,
        )

    wrapper = resolve_wrapper_path(action)
    try:
        res = subprocess.run(
            [pkexec, str(wrapper)],
            check=False,
            capture_output=True,
            text=True,
        )
    except OSError as exc:
        raise PolkitError(f"Failed to launch pkexec: {exc}", cancelled=False) from exc

    if res.returncode == 0:
        return
    # pkexec returns 126 when the user dismisses the auth dialog, 127 when not authorized.
    if res.returncode == 126:
        raise PolkitError("Authentication cancelled by user.", cancelled=True)
    detail = (res.stderr or res.stdout or f"pkexec exited with status {res.returncode}").strip()
    if "dismissed" in detail.lower() or "cancelled" in detail.lower() or "canceled" in detail.lower():
        raise PolkitError("Authentication cancelled by user.", cancelled=True)
    raise PolkitError(detail, cancelled=(res.returncode == 127))


def run_add_to_group() -> None:
    """Prompt Polkit to add the current user to the meshmux group."""
    run_elevation(ElevationAction.ADD_GROUP)
