"""Daemon Unix socket client, protocol models, exit policy helpers, and GTK settings."""

from __future__ import annotations

from dataclasses import dataclass, field
import errno
import json
import os
from pathlib import Path
import re
import socket
from typing import Any, Optional

SYSTEM_SOCKET = Path("/run/meshmux/control.sock")
LABEL_RE = re.compile(r"^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$")
AUTO_PING_INTERVALS = (0, 5, 15, 30, 60)


def valid_label(label: str) -> bool:
    """Validate a DNS label matching meshmux core's valid_label."""
    return bool(LABEL_RE.match(label))


def slugify_label(name: str) -> str:
    """Turn a free-form profile name into a valid lowercase DNS label."""
    slug = re.sub(r"[^a-z0-9-]+", "-", name.strip().lower()).strip("-")
    slug = re.sub(r"-{2,}", "-", slug)
    return slug[:63].strip("-")


def default_config_dir() -> Path:
    xdg = os.environ.get("XDG_CONFIG_HOME")
    if xdg:
        return Path(xdg) / "meshmux"
    return Path.home() / ".config" / "meshmux"


def candidate_socket_paths(override: Optional[str | Path] = None) -> list[Path]:
    """Return ordered daemon control socket candidates."""
    paths: list[Path] = []
    seen: set[str] = set()

    def add(p: Optional[str | Path]) -> None:
        if not p:
            return
        path = Path(p).expanduser()
        key = str(path)
        if key not in seen:
            seen.add(key)
            paths.append(path)

    add(override)
    env_sock = os.environ.get("MESHMUX_SOCKET", "").strip()
    if env_sock:
        add(env_sock)
    add(SYSTEM_SOCKET)
    env_dir = os.environ.get("MESHMUX_DIR", "").strip()
    if env_dir:
        add(Path(env_dir) / "control.sock")
    add(default_config_dir() / "control.sock")
    return paths


def resolve_socket_path(override: Optional[str | Path] = None) -> Path:
    """Pick the first existing candidate socket, or fall back to the primary default."""
    candidates = candidate_socket_paths(override)
    for path in candidates:
        try:
            if path.exists():
                return path
        except OSError:
            continue
    return candidates[0]


def format_bytes(value: Optional[int]) -> str:
    """Human-readable byte count."""
    if value is None:
        return "—"
    if value < 0:
        return "0 B"
    units = ("B", "KiB", "MiB", "GiB", "TiB")
    num = float(value)
    for unit in units:
        if num < 1024.0 or unit == units[-1]:
            if unit == "B":
                return f"{int(num)} B"
            return f"{num:.1f} {unit}"
        num /= 1024.0
    return f"{value} B"


def format_latency(latency_ms: Optional[float]) -> Optional[str]:
    if latency_ms is None:
        return None
    if latency_ms < 1.0:
        return "<1 ms"
    if latency_ms < 10.0:
        return f"{latency_ms:.1f} ms"
    return f"{round(latency_ms)} ms"


class DaemonError(Exception):
    """Base error for meshmux daemon communication."""


class DaemonUnavailableError(DaemonError):
    """Raised when the daemon socket cannot be reached."""

    def __init__(self, message: str, socket_path: Path, permission_denied: bool = False):
        super().__init__(message)
        self.socket_path = socket_path
        self.permission_denied = permission_denied


class DaemonCommandError(DaemonError):
    """Raised when the daemon returns an explicit JSON error."""


@dataclass
class ConnectionInfo:
    protocol: Optional[str] = None
    crypto: Optional[str] = None
    nat_traversal: Optional[str] = None
    local_endpoint: Optional[str] = None
    remote_endpoint: Optional[str] = None
    relay: Optional[str] = None
    local_ice_type: Optional[str] = None
    remote_ice_type: Optional[str] = None
    post_quantum: Optional[bool] = None
    last_handshake: Optional[str] = None
    rx_bytes: Optional[int] = None
    tx_bytes: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Optional[dict[str, Any]]) -> Optional["ConnectionInfo"]:
        if not isinstance(data, dict):
            return None
        hs = data.get("last_handshake")
        if hs is not None and not isinstance(hs, str):
            hs = str(hs)
        rx = data.get("rx_bytes")
        tx = data.get("tx_bytes")
        pq = data.get("post_quantum")
        return cls(
            protocol=_opt_str(data.get("protocol")),
            crypto=_opt_str(data.get("crypto")),
            nat_traversal=_opt_str(data.get("nat_traversal")),
            local_endpoint=_opt_str(data.get("local_endpoint")),
            remote_endpoint=_opt_str(data.get("remote_endpoint")),
            relay=_opt_str(data.get("relay")),
            local_ice_type=_opt_str(data.get("local_ice_type")),
            remote_ice_type=_opt_str(data.get("remote_ice_type")),
            post_quantum=bool(pq) if isinstance(pq, bool) else None,
            last_handshake=_opt_str(hs),
            rx_bytes=int(rx) if isinstance(rx, (int, float)) and not isinstance(rx, bool) else None,
            tx_bytes=int(tx) if isinstance(tx, (int, float)) and not isinstance(tx, bool) else None,
        )

    def summary_rows(self) -> list[tuple[str, str]]:
        """Structured (label, value) pairs for the Connection Details section."""
        rows: list[tuple[str, str]] = []
        if self.protocol:
            rows.append(("Protocol", self.protocol))
        if self.crypto:
            crypto_val = self.crypto
            if self.post_quantum is True and "quantum" not in crypto_val.lower() and "rosenpass" not in crypto_val.lower():
                crypto_val = f"{crypto_val} (Post-Quantum)"
            rows.append(("Cryptography", crypto_val))
        elif self.post_quantum is True:
            rows.append(("Cryptography", "Post-Quantum enabled"))
        if self.post_quantum is not None:
            rows.append(("Post-Quantum", "Enabled" if self.post_quantum else "Disabled"))
        if self.nat_traversal:
            rows.append(("NAT Traversal", self.nat_traversal))
        if self.local_endpoint:
            rows.append(("Local Endpoint", self.local_endpoint))
        if self.remote_endpoint:
            rows.append(("Remote Endpoint", self.remote_endpoint))
        if self.local_ice_type or self.remote_ice_type:
            local_t = self.local_ice_type or "unknown"
            remote_t = self.remote_ice_type or "unknown"
            rows.append(("ICE Candidate Types", f"Local: {local_t} / Remote: {remote_t}"))
        if self.relay:
            rows.append(("Relay", self.relay))
        if self.last_handshake:
            rows.append(("Last Handshake", self.last_handshake))
        if self.rx_bytes is not None or self.tx_bytes is not None:
            rows.append(("Traffic", f"↓ {format_bytes(self.rx_bytes)}  ↑ {format_bytes(self.tx_bytes)}"))
        return rows


@dataclass
class CollisionInfo:
    profile: str
    peer: str
    addrs: list[str] = field(default_factory=list)
    other_wins: bool = False

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "CollisionInfo":
        return cls(
            profile=str(data.get("profile", "")),
            peer=str(data.get("peer", "")),
            addrs=[str(a) for a in data.get("addrs") or []],
            other_wins=bool(data.get("other_wins", False)),
        )


@dataclass
class DeviceInfo:
    id: str
    name: str
    online: Optional[bool] = None
    relayed: Optional[bool] = None
    dns: str = ""
    v4: Optional[str] = None
    v6: Optional[str] = None
    network_v4: Optional[str] = None
    network_v6: Optional[str] = None
    qualified_name: str = ""
    qualified_v6: Optional[str] = None
    qualified: bool = False
    override: Optional[str] = None
    latency_ms: Optional[float] = None
    collisions: list[CollisionInfo] = field(default_factory=list)
    connection: Optional[ConnectionInfo] = None

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "DeviceInfo":
        lat = data.get("latency_ms")
        return cls(
            id=str(data.get("id", "")),
            name=str(data.get("name") or data.get("id") or ""),
            online=data.get("online") if isinstance(data.get("online"), bool) else None,
            relayed=data.get("relayed") if isinstance(data.get("relayed"), bool) else None,
            dns=str(data.get("dns", "")),
            v4=_opt_str(data.get("v4")),
            v6=_opt_str(data.get("v6")),
            network_v4=_opt_str(data.get("network_v4")),
            network_v6=_opt_str(data.get("network_v6")),
            qualified_name=str(data.get("qualified_name", "")),
            qualified_v6=_opt_str(data.get("qualified_v6")),
            qualified=bool(data.get("qualified", False)),
            override=_opt_str(data.get("override")),
            latency_ms=float(lat) if isinstance(lat, (int, float)) and not isinstance(lat, bool) else None,
            collisions=[CollisionInfo.from_dict(c) for c in (data.get("collisions") or []) if isinstance(c, dict)],
            connection=ConnectionInfo.from_dict(data.get("connection")),
        )


@dataclass
class ExitNodeOffer:
    id: str
    name: str
    peers: list[str] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "ExitNodeOffer":
        return cls(
            id=str(data.get("id", "")),
            name=str(data.get("name") or data.get("id") or ""),
            peers=[str(p) for p in (data.get("peers") or [])],
        )


@dataclass
class OnBlockedBy:
    profile: str
    addrs: list[str] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "OnBlockedBy":
        return cls(
            profile=str(data.get("profile", "")),
            addrs=[str(a) for a in (data.get("addrs") or [])],
        )


@dataclass
class AccountInfo:
    name: Optional[str] = None
    sso: bool = False

    @classmethod
    def from_dict(cls, data: Optional[dict[str, Any]]) -> Optional["AccountInfo"]:
        if not isinstance(data, dict):
            return None
        return cls(
            name=_opt_str(data.get("name")),
            sso=bool(data.get("sso", False)),
        )


@dataclass
class ProfileInfo:
    id: str
    name: str
    label: str
    kind: str
    mode: str
    state: str
    address: Optional[str] = None
    login_url: Optional[str] = None
    login_code: Optional[str] = None
    login_pages: int = 0
    error: Optional[str] = None
    peers: int = 0
    domain: Optional[str] = None
    account: Optional[AccountInfo] = None
    exit_nodes: list[ExitNodeOffer] = field(default_factory=list)
    on_blocked_by: list[OnBlockedBy] = field(default_factory=list)
    devices: list[DeviceInfo] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "ProfileInfo":
        return cls(
            id=str(data.get("id", "")),
            name=str(data.get("name") or data.get("label") or data.get("id") or ""),
            label=str(data.get("label", "")),
            kind=str(data.get("kind", "")).lower(),
            mode=str(data.get("mode", "off")).lower(),
            state=str(data.get("state", "off")).lower(),
            address=_opt_str(data.get("address")),
            login_url=_opt_str(data.get("login_url")),
            login_code=_opt_str(data.get("login_code")),
            login_pages=int(data.get("login_pages", 0) or 0),
            error=_opt_str(data.get("error")),
            peers=int(data.get("peers", 0) or 0),
            domain=_opt_str(data.get("domain")),
            account=AccountInfo.from_dict(data.get("account")),
            exit_nodes=[ExitNodeOffer.from_dict(x) for x in (data.get("exit_nodes") or []) if isinstance(x, dict)],
            on_blocked_by=[OnBlockedBy.from_dict(b) for b in (data.get("on_blocked_by") or []) if isinstance(b, dict)],
            devices=[DeviceInfo.from_dict(d) for d in (data.get("devices") or []) if isinstance(d, dict)],
        )

    @property
    def kind_display(self) -> str:
        if self.kind == "netbird":
            return "NetBird"
        if self.kind == "tailscale":
            return "Tailscale"
        return self.kind.capitalize() if self.kind else "Network"

    @property
    def qualified_suffix(self) -> str:
        if self.kind == "tailscale":
            return "tailscale6"
        return "netbird6"

    @property
    def can_enable_on(self) -> bool:
        return self.mode == "on" or len(self.on_blocked_by) == 0

    def on_blocked_tooltip(self, profile_names: Optional[dict[str, str]] = None) -> Optional[str]:
        if not self.on_blocked_by:
            return None
        names = profile_names or {}
        parts: list[str] = []
        for blocker in self.on_blocked_by:
            pname = names.get(blocker.profile, blocker.profile)
            if blocker.addrs:
                preview = ", ".join(blocker.addrs[:3])
                if len(blocker.addrs) > 3:
                    preview += f" (+{len(blocker.addrs) - 3} more)"
                parts.append(f"{pname} ({preview})")
            else:
                parts.append(pname)
        return (
            "Cannot switch to On mode because addresses overlap with active On network(s): "
            + "; ".join(parts)
            + ". Switch the other network to Partial/Off or resolve device collisions first."
        )


@dataclass(frozen=True)
class ExitPolicyEntry:
    profile: str
    node: str

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "ExitPolicyEntry":
        return cls(profile=str(data.get("profile", "")), node=str(data.get("node", "")))

    def to_dict(self) -> dict[str, str]:
        return {"profile": self.profile, "node": self.node}


@dataclass
class ExitPolicy:
    mode: str = "disabled"  # "disabled" | "on" | "always_on"
    nodes: list[ExitPolicyEntry] = field(default_factory=list)

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "ExitPolicy":
        mode = str(data.get("mode", "disabled")).lower()
        if mode not in ("disabled", "on", "always_on"):
            mode = "disabled"
        nodes = [ExitPolicyEntry.from_dict(n) for n in (data.get("nodes") or []) if isinstance(n, dict)]
        return cls(mode=mode, nodes=nodes)


@dataclass
class ExitNodeStatus:
    profile: str
    node: str
    name: Optional[str] = None
    active: bool = False
    blocked: bool = False
    offered: bool = False
    problem: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Optional[dict[str, Any]]) -> Optional["ExitNodeStatus"]:
        if not isinstance(data, dict):
            return None
        return cls(
            profile=str(data.get("profile", "")),
            node=str(data.get("node", "")),
            name=_opt_str(data.get("name")),
            active=bool(data.get("active", False)),
            blocked=bool(data.get("blocked", False)),
            offered=bool(data.get("offered", False)),
            problem=_opt_str(data.get("problem")),
        )


@dataclass
class DaemonStatus:
    enabled: bool
    can_use_exit_node: bool = True
    problems: list[str] = field(default_factory=list)
    conflicts: list[dict[str, Any]] = field(default_factory=list)
    exit_policy: ExitPolicy = field(default_factory=ExitPolicy)
    exit_node: Optional[ExitNodeStatus] = None
    profiles: list[ProfileInfo] = field(default_factory=list)
    raw: dict[str, Any] = field(default_factory=dict)

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "DaemonStatus":
        exit_node = ExitNodeStatus.from_dict(data.get("exit_node"))
        raw_policy = data.get("exit_policy")
        if isinstance(raw_policy, dict):
            exit_policy = ExitPolicy.from_dict(raw_policy)
        elif exit_node is not None and exit_node.profile and exit_node.node:
            exit_policy = ExitPolicy(
                mode="on",
                nodes=[ExitPolicyEntry(profile=exit_node.profile, node=exit_node.node)],
            )
        else:
            exit_policy = ExitPolicy(mode="disabled", nodes=[])

        return cls(
            enabled=bool(data.get("enabled", False)),
            can_use_exit_node=bool(data.get("can_use_exit_node", True)),
            problems=[str(p) for p in (data.get("problems") or [])],
            conflicts=[c for c in (data.get("conflicts") or []) if isinstance(c, dict)],
            exit_policy=exit_policy,
            exit_node=exit_node,
            profiles=[ProfileInfo.from_dict(p) for p in (data.get("profiles") or []) if isinstance(p, dict)],
            raw=data,
        )

    def profile_names(self) -> dict[str, str]:
        return {p.id: p.name for p in self.profiles}

    def profile_by_id(self, profile_id: str) -> Optional[ProfileInfo]:
        for p in self.profiles:
            if p.id == profile_id:
                return p
        return None


@dataclass
class ExitNodeItem:
    profile_id: str
    profile_name: str
    profile_kind: str
    node_id: str
    node_name: str
    offered: bool
    active: bool
    blocked: bool


def partition_exit_nodes(status: DaemonStatus) -> tuple[list[ExitNodeItem], list[ExitNodeItem]]:
    """Split exit nodes into ordered Enabled list and remaining Disabled offered list."""
    offered_map: dict[tuple[str, str], tuple[ProfileInfo, ExitNodeOffer]] = {}
    offered_order: list[tuple[str, str]] = []

    for profile in status.profiles:
        for node in profile.exit_nodes:
            key = (profile.id, node.id)
            if key not in offered_map:
                offered_map[key] = (profile, node)
                offered_order.append(key)

    active_key: Optional[tuple[str, str]] = None
    active_flag = False
    blocked_flag = False
    if status.exit_node is not None:
        active_key = (status.exit_node.profile, status.exit_node.node)
        active_flag = status.exit_node.active
        blocked_flag = status.exit_node.blocked

    enabled_items: list[ExitNodeItem] = []
    enabled_keys: set[tuple[str, str]] = set()
    for entry in status.exit_policy.nodes:
        key = (entry.profile, entry.node)
        if key in enabled_keys:
            continue
        enabled_keys.add(key)
        match = offered_map.get(key)
        profile = status.profile_by_id(entry.profile)
        if match is not None:
            prof, offer = match
            node_name = offer.name
            offered = True
            prof_name = prof.name
            prof_kind = prof.kind_display
        else:
            node_name = (
                status.exit_node.name
                if status.exit_node and active_key == key and status.exit_node.name
                else entry.node
            )
            offered = False
            prof_name = profile.name if profile else entry.profile
            prof_kind = profile.kind_display if profile else "Network"

        enabled_items.append(
            ExitNodeItem(
                profile_id=entry.profile,
                profile_name=prof_name,
                profile_kind=prof_kind,
                node_id=entry.node,
                node_name=node_name,
                offered=offered,
                active=(active_key == key and active_flag),
                blocked=(active_key == key and blocked_flag),
            )
        )

    disabled_items: list[ExitNodeItem] = []
    for key in offered_order:
        if key in enabled_keys:
            continue
        prof, offer = offered_map[key]
        disabled_items.append(
            ExitNodeItem(
                profile_id=prof.id,
                profile_name=prof.name,
                profile_kind=prof.kind_display,
                node_id=offer.id,
                node_name=offer.name,
                offered=True,
                active=False,
                blocked=False,
            )
        )

    return enabled_items, disabled_items


def enable_exit_node(policy: ExitPolicy, profile_id: str, node_id: str, to_top: bool = True) -> ExitPolicy:
    """Add or move an exit node into the enabled list (default: top priority)."""
    target = ExitPolicyEntry(profile=profile_id, node=node_id)
    nodes = [n for n in policy.nodes if n != target]
    if to_top:
        nodes.insert(0, target)
    else:
        nodes.append(target)
    mode = "on" if policy.mode == "disabled" else policy.mode
    return ExitPolicy(mode=mode, nodes=nodes)


def disable_exit_node(policy: ExitPolicy, profile_id: str, node_id: str) -> ExitPolicy:
    """Remove an exit node from the enabled list."""
    target = ExitPolicyEntry(profile=profile_id, node=node_id)
    nodes = [n for n in policy.nodes if n != target]
    mode = policy.mode
    if not nodes and mode == "on":
        mode = "disabled"
    return ExitPolicy(mode=mode, nodes=nodes)


def reorder_exit_nodes(policy: ExitPolicy, from_index: int, to_index: int) -> ExitPolicy:
    """Move an enabled exit node from from_index to to_index."""
    nodes = list(policy.nodes)
    if not nodes:
        return ExitPolicy(mode=policy.mode, nodes=nodes)
    if from_index < 0 or from_index >= len(nodes):
        return ExitPolicy(mode=policy.mode, nodes=nodes)
    clamped = max(0, min(to_index, len(nodes) - 1))
    item = nodes.pop(from_index)
    nodes.insert(clamped, item)
    return ExitPolicy(mode=policy.mode, nodes=nodes)


def _opt_str(value: Any) -> Optional[str]:
    if value is None:
        return None
    text = str(value)
    return text if text != "" else None


def _is_unknown_exit_policy_error(message: str) -> bool:
    lower = message.lower()
    return (
        "unknown variant" in lower
        or ("exit_policy" in lower and ("unknown" in lower or "bad request" in lower or "expected" in lower))
    )


class MeshmuxClient:
    """Synchronous Unix domain socket client (call from worker threads in GTK)."""

    def __init__(self, socket_override: Optional[str | Path] = None, timeout: float = 10.0):
        self.socket_override = Path(socket_override) if socket_override else None
        self.timeout = timeout
        self.last_socket_path: Path = resolve_socket_path(self.socket_override)

    def current_socket_path(self) -> Path:
        return resolve_socket_path(self.socket_override)

    def call(self, payload: dict[str, Any], timeout: Optional[float] = None) -> Any:
        path = self.current_socket_path()
        self.last_socket_path = path
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(timeout or self.timeout)
        try:
            sock.connect(str(path))
        except PermissionError as exc:
            sock.close()
            raise DaemonUnavailableError(
                f"Permission denied connecting to {path}",
                socket_path=path,
                permission_denied=True,
            ) from exc
        except OSError as exc:
            sock.close()
            if exc.errno in (errno.EACCES, errno.EPERM):
                raise DaemonUnavailableError(
                    f"Permission denied connecting to {path}",
                    socket_path=path,
                    permission_denied=True,
                ) from exc
            raise DaemonUnavailableError(
                f"Cannot connect to meshmux daemon at {path}: {exc.strerror or exc}",
                socket_path=path,
                permission_denied=False,
            ) from exc

        try:
            wire = (json.dumps(payload, separators=(",", ":")) + "\n").encode("utf-8")
            sock.sendall(wire)
            chunks: list[bytes] = []
            while True:
                chunk = sock.recv(65536)
                if not chunk:
                    break
                chunks.append(chunk)
                if b"\n" in chunk:
                    break
            raw = b"".join(chunks).decode("utf-8", errors="replace").strip()
        except OSError as exc:
            raise DaemonUnavailableError(
                f"Error communicating with meshmux daemon at {path}: {exc}",
                socket_path=path,
                permission_denied=False,
            ) from exc
        finally:
            sock.close()

        if not raw:
            raise DaemonUnavailableError(
                f"Empty reply from meshmux daemon at {path}",
                socket_path=path,
                permission_denied=False,
            )
        try:
            reply = json.loads(raw)
        except json.JSONDecodeError as exc:
            raise DaemonCommandError(f"Invalid JSON reply from daemon: {exc}") from exc

        if isinstance(reply, dict) and reply.get("error"):
            raise DaemonCommandError(str(reply["error"]))
        if isinstance(reply, dict) and "ok" in reply:
            return reply["ok"]
        return reply

    def status(self) -> DaemonStatus:
        data = self.call({"cmd": "status"})
        if not isinstance(data, dict):
            raise DaemonCommandError("Daemon returned unexpected status payload")
        return DaemonStatus.from_dict(data)

    def enable(self, on: bool) -> Any:
        return self.call({"cmd": "enable", "on": bool(on)})

    def set_mode(self, profile: str, mode: str) -> Any:
        return self.call({"cmd": "mode", "profile": profile, "mode": mode})

    def add_profile(self, name: str, kind: str, label: str, backend: Optional[dict[str, Any]] = None) -> Any:
        return self.call(
            {
                "cmd": "add",
                "name": name,
                "kind": kind,
                "label": label,
                "backend": backend or {},
            }
        )

    def remove_profile(self, profile: str) -> Any:
        return self.call({"cmd": "remove", "profile": profile})

    def rename_profile(self, profile: str, name: str, label: str) -> Any:
        return self.call({"cmd": "rename", "profile": profile, "name": name, "label": label})

    def login(self, profile: str) -> Any:
        return self.call({"cmd": "login", "profile": profile}, timeout=15.0)

    def logout(self, profile: str) -> Any:
        return self.call({"cmd": "logout", "profile": profile}, timeout=15.0)

    def ping(self) -> Any:
        return self.call({"cmd": "ping"}, timeout=15.0)

    def set_device_override(self, profile: str, device: str, choice: Optional[str]) -> Any:
        return self.call({"cmd": "device", "profile": profile, "device": device, "choice": choice})

    def set_exit_policy(self, policy: ExitPolicy) -> Any:
        payload = {
            "cmd": "exit_policy",
            "mode": policy.mode,
            "nodes": [n.to_dict() for n in policy.nodes],
        }
        try:
            return self.call(payload)
        except DaemonCommandError as exc:
            if not _is_unknown_exit_policy_error(str(exc)):
                raise
            # Fallback for daemons that only implement legacy exit_node.
            if policy.mode == "disabled" or not policy.nodes:
                return self.call({"cmd": "exit_node", "profile": None, "node": None})
            first = policy.nodes[0]
            return self.call({"cmd": "exit_node", "profile": first.profile, "node": first.node})


@dataclass
class GtkSettings:
    auto_ping_interval: int = 0
    authenticate_on_launch: bool = False

    @classmethod
    def settings_path(cls) -> Path:
        return default_config_dir() / "gtk.json"

    @classmethod
    def load(cls, path: Optional[Path] = None) -> "GtkSettings":
        target = path or cls.settings_path()
        try:
            data = json.loads(target.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return cls()
        interval = data.get("auto_ping_interval", 0)
        if not isinstance(interval, int) or interval not in AUTO_PING_INTERVALS:
            interval = 0
        auth_launch = data.get("authenticate_on_launch", False)
        if not isinstance(auth_launch, bool):
            auth_launch = False
        return cls(
            auto_ping_interval=interval,
            authenticate_on_launch=auth_launch,
        )

    def save(self, path: Optional[Path] = None) -> None:
        target = path or self.settings_path()
        target.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "auto_ping_interval": self.auto_ping_interval,
            "authenticate_on_launch": self.authenticate_on_launch,
        }
        target.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
