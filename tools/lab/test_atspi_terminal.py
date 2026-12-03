"""Qualification is conservative even when some samples match the PTY."""

from dataclasses import replace
import os
from pathlib import Path
import socket
import sys
from types import SimpleNamespace
import unittest
from urllib.parse import quote_from_bytes

sys.path.insert(0, str(Path(__file__).resolve().parent))

from atspi_probe import private_address
from atspi_terminal import Sample, compare
from socket_fixture import socket_directory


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