"""Unit tests for meshmux_gtk.polkit startup planning, policy XML, and helper validation."""

from __future__ import annotations

import os
from pathlib import Path
import subprocess
import sys
import unittest
from unittest import mock
import xml.etree.ElementTree as ET

GTK_ROOT = Path(__file__).resolve().parents[1]
REPO_ROOT = GTK_ROOT.parents[1]
if str(GTK_ROOT) not in sys.path:
    sys.path.insert(0, str(GTK_ROOT))

from meshmux_gtk.polkit import (  # noqa: E402
    ElevationAction,
    PolkitError,
    add_group_message,
    build_launch_plan,
    effective_authenticate_on_launch,
    resolve_wrapper_path,
    run_elevation,
)


class LaunchPlanTests(unittest.TestCase):
    def test_both_stopped_and_socket_inaccessible(self) -> None:
        for auth_on_launch in (False, True):
            plan = build_launch_plan(
                service_running=False,
                socket_accessible=False,
                authenticate_on_launch=auth_on_launch,
            )
            self.assertEqual(plan.action, ElevationAction.START_AND_USE_SOCKET)
            self.assertEqual(
                plan.needed,
                ("start meshmux.service", "use /run/meshmux/control.sock"),
            )
            self.assertEqual(
                plan.message,
                "Elevation required to start meshmux.service, use /run/meshmux/control.sock",
            )

    def test_only_service_stopped(self) -> None:
        for auth_on_launch in (False, True):
            plan = build_launch_plan(
                service_running=False,
                socket_accessible=True,
                authenticate_on_launch=auth_on_launch,
            )
            self.assertEqual(plan.action, ElevationAction.START_SERVICE)
            self.assertEqual(plan.needed, ("start meshmux.service",))
            self.assertEqual(plan.message, "Elevation required to start meshmux.service")

    def test_only_socket_inaccessible(self) -> None:
        for auth_on_launch in (False, True):
            plan = build_launch_plan(
                service_running=True,
                socket_accessible=False,
                authenticate_on_launch=auth_on_launch,
            )
            self.assertEqual(plan.action, ElevationAction.USE_SOCKET)
            self.assertEqual(plan.needed, ("use /run/meshmux/control.sock",))
            self.assertEqual(
                plan.message,
                "Elevation required to use /run/meshmux/control.sock",
            )

    def test_ready_with_authenticate_on_launch_enabled(self) -> None:
        plan = build_launch_plan(
            service_running=True,
            socket_accessible=True,
            authenticate_on_launch=True,
        )
        self.assertEqual(plan.action, ElevationAction.CONFIGURE)
        self.assertEqual(plan.needed, ())
        self.assertEqual(plan.message, "Elevation required to configure meshmux")

    def test_ready_with_authenticate_on_launch_disabled(self) -> None:
        plan = build_launch_plan(
            service_running=True,
            socket_accessible=True,
            authenticate_on_launch=False,
        )
        self.assertIsNone(plan.action)
        self.assertEqual(plan.needed, ())
        self.assertIsNone(plan.message)

    def test_effective_authenticate_on_launch(self) -> None:
        self.assertTrue(effective_authenticate_on_launch(True, in_group=True))
        self.assertTrue(effective_authenticate_on_launch(True, in_group=False))
        self.assertFalse(effective_authenticate_on_launch(False, in_group=True))
        self.assertTrue(effective_authenticate_on_launch(False, in_group=False))

    def test_add_group_message_includes_username(self) -> None:
        self.assertEqual(
            add_group_message("anabelle"),
            'Elevation required to add user "anabelle" to the "meshmux" group',
        )


class PolkitPolicyAndWrapperTests(unittest.TestCase):
    def test_policy_xml_matches_actions_and_messages(self) -> None:
        policy_path = REPO_ROOT / "packaging" / "linux" / "dev.meshmux.policy"
        tree = ET.parse(policy_path)
        root = tree.getroot()
        self.assertEqual(root.tag, "policyconfig")

        actions_by_exec: dict[str, str] = {}
        for action_el in root.findall("action"):
            msg_el = action_el.find("message")
            self.assertIsNotNone(msg_el)
            assert msg_el is not None
            exec_path = None
            for ann in action_el.findall("annotate"):
                if ann.attrib.get("key") == "org.freedesktop.policykit.exec.path":
                    exec_path = (ann.text or "").strip()
            self.assertIsNotNone(exec_path)
            assert exec_path is not None
            actions_by_exec[exec_path] = (msg_el.text or "").strip()

        for action in ElevationAction:
            expected_exec = f"/usr/lib/meshmux-gtk/polkit/{action.wrapper_name}"
            self.assertIn(expected_exec, actions_by_exec)
            dev_wrapper = REPO_ROOT / "packaging" / "linux" / "polkit" / action.wrapper_name
            self.assertTrue(dev_wrapper.is_file(), f"Missing wrapper {dev_wrapper}")
            self.assertTrue(os.access(dev_wrapper, os.X_OK), f"Wrapper not executable: {dev_wrapper}")
            self.assertEqual(resolve_wrapper_path(action).name, action.wrapper_name)

        # Verify exact message parity between policy XML and build_launch_plan
        self.assertEqual(
            actions_by_exec["/usr/lib/meshmux-gtk/polkit/meshmux-pk-start"],
            build_launch_plan(False, True, False).message,
        )
        self.assertEqual(
            actions_by_exec["/usr/lib/meshmux-gtk/polkit/meshmux-pk-socket"],
            build_launch_plan(True, False, False).message,
        )
        self.assertEqual(
            actions_by_exec["/usr/lib/meshmux-gtk/polkit/meshmux-pk-start-socket"],
            build_launch_plan(False, False, False).message,
        )
        self.assertEqual(
            actions_by_exec["/usr/lib/meshmux-gtk/polkit/meshmux-pk-configure"],
            build_launch_plan(True, True, True).message,
        )

    def test_helper_rejects_bad_args_and_non_root(self) -> None:
        helper = REPO_ROOT / "packaging" / "linux" / "polkit" / "meshmux-polkit-helper"
        self.assertTrue(helper.is_file())
        self.assertTrue(os.access(helper, os.X_OK))

        bad = subprocess.run([str(helper), "bogus-action"], capture_output=True, text=True)
        self.assertEqual(bad.returncode, 2)

        if os.geteuid() != 0:
            non_root = subprocess.run([str(helper), "configure"], capture_output=True, text=True)
            self.assertNotEqual(non_root.returncode, 0)
            self.assertIn("root", non_root.stderr.lower())

    def test_run_elevation_exit_codes(self) -> None:
        with mock.patch("meshmux_gtk.polkit.shutil.which", return_value="/usr/bin/pkexec"):
            with mock.patch(
                "meshmux_gtk.polkit.subprocess.run",
                return_value=subprocess.CompletedProcess(["pkexec"], 0, "", ""),
            ):
                run_elevation(ElevationAction.CONFIGURE)

            with mock.patch(
                "meshmux_gtk.polkit.subprocess.run",
                return_value=subprocess.CompletedProcess(["pkexec"], 126, "", "Request dismissed"),
            ):
                with self.assertRaises(PolkitError) as ctx:
                    run_elevation(ElevationAction.START_SERVICE)
                self.assertTrue(ctx.exception.cancelled)

            with mock.patch(
                "meshmux_gtk.polkit.subprocess.run",
                return_value=subprocess.CompletedProcess(["pkexec"], 1, "", "helper failed"),
            ):
                with self.assertRaises(PolkitError) as ctx2:
                    run_elevation(ElevationAction.USE_SOCKET)
                self.assertFalse(ctx2.exception.cancelled)
                self.assertIn("helper failed", str(ctx2.exception))


if __name__ == "__main__":
    unittest.main()
