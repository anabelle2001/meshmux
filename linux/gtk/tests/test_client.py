"""Unit tests for meshmux_gtk.client protocol parsing, socket I/O, exit policies, and formatting."""

from __future__ import annotations

import json
import os
from pathlib import Path
import socket
import sys
import tempfile
import threading
import unittest

# Make linux/gtk importable regardless of working directory
GTK_ROOT = Path(__file__).resolve().parents[1]
if str(GTK_ROOT) not in sys.path:
    sys.path.insert(0, str(GTK_ROOT))

from meshmux_gtk.client import (  # noqa: E402
    ConnectionInfo,
    DaemonCommandError,
    DaemonStatus,
    DaemonUnavailableError,
    ExitPolicy,
    ExitPolicyEntry,
    GtkSettings,
    MeshmuxClient,
    candidate_socket_paths,
    disable_exit_node,
    enable_exit_node,
    format_bytes,
    format_latency,
    partition_exit_nodes,
    reorder_exit_nodes,
    slugify_label,
    valid_label,
)


def _sample_modern_status() -> dict:
    return {
        "enabled": True,
        "can_use_exit_node": True,
        "problems": [],
        "conflicts": [],
        "exit_policy": {
            "mode": "always_on",
            "nodes": [
                {"profile": "p-work", "node": "gw-1"},
                {"profile": "p-home", "node": "home-exit"},
            ],
        },
        "exit_node": {
            "profile": "p-work",
            "node": "gw-1",
            "name": "eu-gateway",
            "active": True,
            "blocked": False,
            "offered": True,
            "problem": None,
        },
        "profiles": [
            {
                "id": "p-work",
                "name": "Work",
                "label": "work",
                "kind": "netbird",
                "mode": "on",
                "state": "connected",
                "address": "100.80.0.2",
                "login_url": None,
                "login_code": None,
                "login_pages": 1,
                "error": None,
                "peers": 2,
                "domain": "netbird.cloud",
                "account": {"name": "alice@example.com", "sso": True},
                "exit_nodes": [
                    {"id": "gw-1", "name": "eu-gateway", "peers": ["gw-1.netbird.cloud"]},
                    {"id": "gw-2", "name": "us-gateway", "peers": ["gw-2.netbird.cloud"]},
                ],
                "on_blocked_by": [],
                "devices": [
                    {
                        "id": "nas.netbird.cloud",
                        "name": "nas",
                        "online": True,
                        "relayed": False,
                        "dns": "nas.netbird.cloud",
                        "v4": "100.80.0.10",
                        "v6": None,
                        "network_v4": "100.80.0.10",
                        "network_v6": None,
                        "qualified_name": "nas.work.netbird6",
                        "qualified_v6": "fd00:1::10",
                        "qualified": False,
                        "override": None,
                        "latency_ms": 14.3,
                        "collisions": [],
                        "connection": {
                            "protocol": "WireGuard",
                            "crypto": "Noise_IKpsk2 + Rosenpass",
                            "nat_traversal": "ICE P2P (hole punched)",
                            "local_endpoint": "192.168.1.5:51820",
                            "remote_endpoint": "203.0.113.9:51820",
                            "relay": None,
                            "local_ice_type": "srflx",
                            "remote_ice_type": "prflx",
                            "post_quantum": True,
                            "last_handshake": "12s ago",
                            "rx_bytes": 1572864,
                            "tx_bytes": 524288,
                        },
                    }
                ],
            },
            {
                "id": "p-home",
                "name": "Home",
                "label": "home",
                "kind": "tailscale",
                "mode": "qualified",
                "state": "connected",
                "address": "100.64.0.5",
                "peers": 1,
                "domain": "tail1234.ts.net",
                "exit_nodes": [
                    {"id": "home-exit", "name": "rpi-exit", "peers": ["rpi.tail1234.ts.net"]},
                ],
                "on_blocked_by": [
                    {"profile": "p-work", "addrs": ["100.80.0.10", "100.80.0.11"]},
                ],
                "devices": [],
            },
        ],
    }


def _sample_legacy_status() -> dict:
    return {
        "enabled": True,
        "can_use_exit_node": True,
        "problems": [],
        "conflicts": [],
        "exit_node": {
            "profile": "p-home",
            "node": "rpi-exit",
            "name": "rpi-exit",
            "active": True,
            "blocked": False,
            "offered": True,
            "problem": None,
        },
        "profiles": [
            {
                "id": "p-home",
                "name": "Home",
                "label": "home",
                "kind": "tailscale",
                "mode": "on",
                "state": "connected",
                "peers": 1,
                "exit_nodes": [{"id": "rpi-exit", "name": "rpi-exit"}],
                "devices": [
                    {
                        "id": "rpi.tail1234.ts.net",
                        "name": "rpi",
                        "online": True,
                        "relayed": True,
                        "dns": "rpi.tail1234.ts.net",
                        "v4": "100.64.0.9",
                        "qualified_name": "rpi.home.tailscale6",
                        "qualified": False,
                        "collisions": [],
                    }
                ],
            }
        ],
    }


class _MockDaemonServer:
    """Tiny Unix socket server speaking meshmux's line-delimited JSON protocol."""

    def __init__(self, handler):
        self._dir = tempfile.TemporaryDirectory(prefix="meshmux-gtk-test-")
        self.socket_path = Path(self._dir.name) / "control.sock"
        self.handler = handler
        self.requests: list[dict] = []
        self._stop = threading.Event()
        self._sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._sock.bind(str(self.socket_path))
        self._sock.listen(8)
        self._sock.settimeout(0.2)
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def _serve(self) -> None:
        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            with conn:
                data = conn.recv(65536).decode("utf-8").strip()
                if not data:
                    continue
                req = json.loads(data)
                self.requests.append(req)
                reply = self.handler(req)
                conn.sendall((json.dumps(reply) + "\n").encode("utf-8"))

    def close(self) -> None:
        self._stop.set()
        self._sock.close()
        self._thread.join(timeout=2)
        self._dir.cleanup()


class ProtocolAndModelTests(unittest.TestCase):
    def test_parse_modern_status_and_collision_gating(self) -> None:
        status = DaemonStatus.from_dict(_sample_modern_status())
        self.assertTrue(status.enabled)
        self.assertEqual(status.exit_policy.mode, "always_on")
        self.assertEqual(len(status.exit_policy.nodes), 2)
        self.assertEqual(status.exit_policy.nodes[0], ExitPolicyEntry("p-work", "gw-1"))

        work = status.profile_by_id("p-work")
        home = status.profile_by_id("p-home")
        self.assertIsNotNone(work)
        self.assertIsNotNone(home)
        assert work and home

        self.assertTrue(work.can_enable_on)
        self.assertIsNone(work.on_blocked_tooltip(status.profile_names()))

        self.assertFalse(home.can_enable_on)
        tip = home.on_blocked_tooltip(status.profile_names())
        self.assertIsNotNone(tip)
        assert tip
        self.assertIn("Work", tip)
        self.assertIn("100.80.0.10", tip)

    def test_parse_legacy_status_synthesizes_exit_policy(self) -> None:
        status = DaemonStatus.from_dict(_sample_legacy_status())
        self.assertEqual(status.exit_policy.mode, "on")
        self.assertEqual(status.exit_policy.nodes, [ExitPolicyEntry("p-home", "rpi-exit")])
        self.assertIsNotNone(status.exit_node)
        self.assertIsNone(status.profiles[0].devices[0].connection)

        # Legacy status with no exit_node -> disabled policy
        legacy_off = _sample_legacy_status()
        legacy_off["exit_node"] = None
        status_off = DaemonStatus.from_dict(legacy_off)
        self.assertEqual(status_off.exit_policy.mode, "disabled")
        self.assertEqual(status_off.exit_policy.nodes, [])

    def test_exit_policy_partition_and_reordering(self) -> None:
        status = DaemonStatus.from_dict(_sample_modern_status())
        enabled, disabled = partition_exit_nodes(status)

        self.assertEqual([(e.profile_id, e.node_id, e.active) for e in enabled], [
            ("p-work", "gw-1", True),
            ("p-home", "home-exit", False),
        ])
        self.assertEqual([(d.profile_id, d.node_id) for d in disabled], [
            ("p-work", "gw-2"),
        ])

        # Enabling a disabled node puts it at the top
        p2 = enable_exit_node(status.exit_policy, "p-work", "gw-2", to_top=True)
        self.assertEqual(p2.nodes[0], ExitPolicyEntry("p-work", "gw-2"))
        self.assertEqual(len(p2.nodes), 3)
        self.assertEqual(p2.mode, "always_on")

        # Reordering moves index 2 -> 0
        p3 = reorder_exit_nodes(p2, 2, 0)
        self.assertEqual(p3.nodes[0], ExitPolicyEntry("p-home", "home-exit"))

        # Disabling nodes down to empty
        single_on = ExitPolicy(mode="on", nodes=[ExitPolicyEntry("p-work", "gw-1")])
        disabled_pol = disable_exit_node(single_on, "p-work", "gw-1")
        self.assertEqual(disabled_pol.nodes, [])
        self.assertEqual(disabled_pol.mode, "disabled")

        # Always On stays Always On even when list becomes empty (fail-closed intent)
        always = ExitPolicy(mode="always_on", nodes=[ExitPolicyEntry("p-work", "gw-1")])
        always_empty = disable_exit_node(always, "p-work", "gw-1")
        self.assertEqual(always_empty.mode, "always_on")

        # Enabling from disabled mode transitions to "on"
        from_disabled = enable_exit_node(ExitPolicy("disabled", []), "p-work", "gw-2")
        self.assertEqual(from_disabled.mode, "on")
        self.assertEqual(from_disabled.nodes, [ExitPolicyEntry("p-work", "gw-2")])

    def test_connection_info_formatting(self) -> None:
        status = DaemonStatus.from_dict(_sample_modern_status())
        conn = status.profiles[0].devices[0].connection
        self.assertIsNotNone(conn)
        assert conn is not None
        rows = dict(conn.summary_rows())
        self.assertEqual(rows["Protocol"], "WireGuard")
        self.assertEqual(rows["Cryptography"], "Noise_IKpsk2 + Rosenpass")
        self.assertEqual(rows["Post-Quantum"], "Enabled")
        self.assertEqual(rows["NAT Traversal"], "ICE P2P (hole punched)")
        self.assertEqual(rows["ICE Candidate Types"], "Local: srflx / Remote: prflx")
        self.assertEqual(rows["Last Handshake"], "12s ago")
        self.assertEqual(rows["Traffic"], "↓ 1.5 MiB  ↑ 512.0 KiB")

        self.assertEqual(format_bytes(0), "0 B")
        self.assertEqual(format_bytes(1024), "1.0 KiB")
        self.assertEqual(format_bytes(None), "—")
        self.assertEqual(format_latency(0.4), "<1 ms")
        self.assertEqual(format_latency(4.26), "4.3 ms")
        self.assertEqual(format_latency(23.8), "24 ms")
        self.assertIsNone(format_latency(None))

        pq_only = ConnectionInfo(crypto="WireGuard", post_quantum=True)
        self.assertEqual(dict(pq_only.summary_rows())["Cryptography"], "WireGuard (Post-Quantum)")

    def test_label_helpers_and_settings_persistence(self) -> None:
        self.assertTrue(valid_label("work-2"))
        self.assertFalse(valid_label("Work"))
        self.assertFalse(valid_label("-bad"))
        self.assertFalse(valid_label("a.b"))
        self.assertEqual(slugify_label("My Work VPN!"), "my-work-vpn")

        with tempfile.TemporaryDirectory() as tmp:
            cfg = Path(tmp) / "gtk.json"
            loaded_default = GtkSettings.load(cfg)
            self.assertEqual(loaded_default.auto_ping_interval, 0)
            self.assertFalse(loaded_default.authenticate_on_launch)

            GtkSettings(auto_ping_interval=15, authenticate_on_launch=True).save(cfg)
            loaded = GtkSettings.load(cfg)
            self.assertEqual(loaded.auto_ping_interval, 15)
            self.assertTrue(loaded.authenticate_on_launch)

            # Invalid values fall back safely
            cfg.write_text('{"auto_ping_interval": 999, "authenticate_on_launch": "yes"}', encoding="utf-8")
            loaded_bad = GtkSettings.load(cfg)
            self.assertEqual(loaded_bad.auto_ping_interval, 0)
            self.assertFalse(loaded_bad.authenticate_on_launch)

    def test_socket_discovery_order(self) -> None:
        old_sock = os.environ.get("MESHMUX_SOCKET")
        old_dir = os.environ.get("MESHMUX_DIR")
        try:
            os.environ["MESHMUX_SOCKET"] = "/tmp/env-override.sock"
            os.environ["MESHMUX_DIR"] = "/tmp/env-dir"
            paths = candidate_socket_paths("/tmp/explicit.sock")
            self.assertEqual(paths[0], Path("/tmp/explicit.sock"))
            self.assertEqual(paths[1], Path("/tmp/env-override.sock"))
            self.assertEqual(paths[2], Path("/run/meshmux/control.sock"))
            self.assertEqual(paths[3], Path("/tmp/env-dir/control.sock"))
        finally:
            if old_sock is None:
                os.environ.pop("MESHMUX_SOCKET", None)
            else:
                os.environ["MESHMUX_SOCKET"] = old_sock
            if old_dir is None:
                os.environ.pop("MESHMUX_DIR", None)
            else:
                os.environ["MESHMUX_DIR"] = old_dir

    def test_client_socket_roundtrip_and_exit_policy_fallback(self) -> None:
        def handler(req: dict) -> dict:
            cmd = req.get("cmd")
            if cmd == "status":
                return {"ok": _sample_modern_status()}
            if cmd == "exit_policy":
                return {"error": "bad request: unknown variant `exit_policy`, expected one of `status`, `exit_node`"}
            if cmd == "exit_node":
                return {"ok": f"exit node set to {req.get('node')}"}
            if cmd == "mode":
                return {"error": "cannot enable on"}
            return {"ok": "done"}

        srv = _MockDaemonServer(handler)
        try:
            client = MeshmuxClient(socket_override=srv.socket_path)
            st = client.status()
            self.assertEqual(len(st.profiles), 2)

            # exit_policy falls back to exit_node when daemon rejects unknown variant
            reply = client.set_exit_policy(
                ExitPolicy(mode="on", nodes=[ExitPolicyEntry("p-work", "gw-1")])
            )
            self.assertEqual(reply, "exit node set to gw-1")
            self.assertEqual(srv.requests[-2]["cmd"], "exit_policy")
            self.assertEqual(srv.requests[-1], {"cmd": "exit_node", "profile": "p-work", "node": "gw-1"})

            # Disabled policy falls back to exit_node with None
            client.set_exit_policy(ExitPolicy(mode="disabled", nodes=[]))
            self.assertEqual(srv.requests[-1], {"cmd": "exit_node", "profile": None, "node": None})

            with self.assertRaises(DaemonCommandError):
                client.set_mode("p-home", "on")
        finally:
            srv.close()

    def test_client_missing_socket_raises_unavailable(self) -> None:
        client = MeshmuxClient(socket_override="/tmp/definitely-missing-meshmux-test.sock")
        with self.assertRaises(DaemonUnavailableError) as ctx:
            client.status()
        self.assertFalse(ctx.exception.permission_denied)


if __name__ == "__main__":
    unittest.main()
