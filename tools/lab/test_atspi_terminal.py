"""Qualification is conservative even when some samples match the PTY."""

from dataclasses import replace
import json
import os
from pathlib import Path
import socket
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch
from urllib.parse import quote_from_bytes

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atspi_probe import private_address
from atspi_terminal import Qualification, Sample, compare
from atspi_viewport import ViewportProbe
from core import Lab
from lab import lab_vulkan_driver
from socket_fixture import socket_directory


class ProbeLaunchTests(unittest.TestCase):
    def setUp(self):
        root = self.enterContext(tempfile.TemporaryDirectory(dir="/var/tmp"))
        self.enterContext(patch.dict(os.environ, TMPDIR=root, VK_DRIVER_FILES="/caller/icd"))
        self.lab = Lab("atspi")
        self.lab.make()
        self.args = SimpleNamespace(bin=Path(sys.executable), rex=Path(sys.executable),
                                    backend="gnome", revision=24, no_opt_in=False, baseline=False, orca=False)
        self.manifest = Path(root) / "lvp_icd.json"
        self.manifest.touch()
        self.enterContext(patch("lab.lab_vulkan_driver", side_effect=lambda: lab_vulkan_driver(Path(root))))

    def assert_child_driver(self, spawn, opt_in):
        role, _, env = spawn.call_args.args
        self.assertEqual(role, "gui")
        self.assertEqual(env["VK_ICD_FILENAMES"], str(self.manifest))
        self.assertNotIn("VK_DRIVER_FILES", env)
        self.assertEqual(env[opt_in], "1")

    def test_terminal_launch_uses_generic_lavapipe_with_private_bus(self):
        probe = Qualification(self.lab, self.args)
        probe.env = {"DBUS_SESSION_BUS_ADDRESS": "unix:path=/lab/bus"}
        probe.display = probe.bus = probe.tree = Mock()
        with (patch.object(probe, "wait_for"), patch("lab.endpoint"),
              patch("atspi_terminal.tailscale_fixture"), patch.object(self.lab, "spawn") as spawn):
            spawn.return_value.pid = 123
            probe.launch()
        probe.display.wait_for_window.assert_called_once_with("Rex Ox", 123)
        self.assert_child_driver(spawn, "REX_TERMINAL_A11Y_LAB")
        self.assertEqual(spawn.call_args.args[2]["DBUS_SESSION_BUS_ADDRESS"], "unix:path=/lab/bus")

    def test_viewport_setup_reaches_gui_with_generic_lavapipe(self):
        probe = ViewportProbe(self.lab, self.args)
        windows = {"initial_windows": [{"window_id": "1", "block_ids": ["2"]}, {"window_id": "3"}]}
        self.lab.save({"dbus": "unix:path=/lab/bus"})
        gi = SimpleNamespace(repository=SimpleNamespace(GLib=SimpleNamespace(Error=RuntimeError)))
        with (patch("lab._server_start"), patch.object(probe, "cli", return_value=json.dumps(windows)),
              patch.object(probe, "wait_active"), patch("atspi_viewport.subprocess.run"), patch("atspi_viewport.Gnome"),
              patch("lab.backend"), patch("lab.display_env", return_value={}), patch("atspi_viewport.PrivateAtspi"),
              patch.dict(sys.modules, {"gi": gi, "gi.repository": gi.repository}), patch("lab.relay_start"),
              patch("lab.endpoint"), patch("atspi_viewport.tailscale_fixture"),
              patch.object(probe, "wait_for", return_value=["24"]), patch.object(self.lab, "spawn") as spawn):
            with probe.display_connection:
                probe.setup()
        self.assert_child_driver(spawn, "REX_TERMINAL_A11Y_VIEWPORT_LAB")
        probe.bus.start_orca.assert_not_called()


class QualificationTests(unittest.TestCase):
    sample = Sample.parse("27 1 2 3 4 1234 1 1 1 1 0 0 0 0 1 0 0 0")
    hidden = dict(canonical=True, echo=False, received=False)

    def test_no_echo_requires_positive_bit_even_with_invisible_cursor(self):
        self.assertFalse(compare(self.hidden, [self.sample])["signal_matches"])
        self.assertTrue(compare(self.hidden, [replace(self.sample, password=True)])["signal_matches"])

    def test_missing_and_late_transition_fail(self):
        positive = replace(self.sample, password=True)
        self.assertFalse(compare(self.hidden, [positive, replace(positive, known=False)])["signal_matches"])
        late = compare(self.hidden, [self.sample, positive])
        self.assertFalse(late["signal_matches"])
        self.assertEqual(late["password_transitions"], 1)
        self.assertFalse(compare(self.hidden, [])["signal_matches"])

    def test_raw_without_echo_does_not_infer_password(self):
        raw = self.hidden | {"canonical": False}
        self.assertTrue(compare(raw, [self.sample])["signal_matches"])

    def test_read_records_have_no_payload_fields(self):
        for bad in ("9 " + "0 " * 16 + "2", "0 " * 18 + "0", "0 " * 17 + "unknown"):
            with self.assertRaises(ValueError):
                Sample.parse(bad)

    def test_private_address_rejects_fallback_and_outside_socket(self):
        # No display, bus daemon or external service is involved.
        def unix_address(path):
            return f"unix:path={quote_from_bytes(os.fsencode(path))}"

        with (socket_directory("run,worker/bus", "outside") as root,
              socket.socket(socket.AF_UNIX) as sock, socket.socket(socket.AF_UNIX) as outside):
            run = root / "run,worker"
            run.mkdir()
            lab = SimpleNamespace(run=run)
            path = run / "bus"
            sock.bind(str(path))
            address = unix_address(path) + ",guid=abcd"
            self.assertEqual(private_address(lab, address), address)

            outside.bind(str(root / "outside"))
            link = run / "outside"
            link.symlink_to(root / "outside")
            for bad in (address + ";autolaunch:", "unix:abstract=bus", unix_address(link), "unix:path=/dev/null"):
                with self.assertRaises(ValueError):
                    private_address(lab, bad)