"""Identity, visible-pane and per-process paint controls for the two-GUI lab."""

import base64
import json
import os
import subprocess
from pathlib import Path
import tempfile
import unittest

from ownership_audit import OwnershipAudit, identity_tag
from ownership_fixture import grid_marker
from ownership_gui import GuiLab, PANE, select_workspace, shown, wait_for_paint
from ownership_probe import ProbeFailure
from resume_audit import block_tag
from terminal_bench import BenchError, Events
from smoke import BoundsFile


class WorkspaceTests(unittest.TestCase):
    def test_selects_only_a_connected_direct_peer_on_the_actor_relay_and_pin(self):
        rows = [{"client_id": "other", "connection_state": "connected"},
                {"client_id": "workspace", "connection_state": "connected"}]
        welcomes = [(1, 24, identity_tag("sidebar"), 42), (2, 24, identity_tag("workspace"), 42)]
        self.assertEqual(select_workspace(rows, welcomes, 24, 42), ("workspace", 2))
        self.assertIsNone(select_workspace(rows, welcomes, 25, 42))
        self.assertIsNone(select_workspace(rows, welcomes, 24, 41))
        rows[1]["connection_state"] = "disconnected"
        self.assertIsNone(select_workspace(rows, welcomes, 24, 42))
        rows.append({"client_id": "sidebar", "connection_state": "connected"})
        rows[1]["connection_state"] = "connected"
        with self.assertRaisesRegex(ProbeFailure, "ambiguous"):
            select_workspace(rows, welcomes, 24, 42)

    def test_closed_and_previous_launch_bounds_cannot_select_a_pane(self):
        with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR", "/var/tmp")) as root:
            path = Path(root) / "bounds"
            path.write_text('{"id":"pane-split-right:P","x":0,"y":0,"w":2,"h":2}\n')
            bounds = BoundsFile(path)
            self.assertTrue(shown(bounds.read(), ["P"], "P"))
            self.assertFalse(shown(bounds.read(), ["Q"], "Q"))
            with path.open("a") as stream:
                stream.write('{"id":"pane-split-right:P","gone":true}\n')
            self.assertFalse(shown(bounds.read(), ["P"], "P"))
            self.assertFalse(shown(BoundsFile(Path(root) / "next").read(), ["P"], "P"))
            self.assertFalse(shown({PANE + "P": True, PANE + "old": True}, ["P"], "P"))

    def test_wrong_peer_old_paint_and_wrong_pty_do_not_acknowledge(self):
        with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR", "/var/tmp")) as root:
            a, b = (Path(root) / role for role in ("A", "B"))
            a.write_bytes(b"12 marker RXBENCH10000001\n")
            b.write_bytes(b"5 marker RXBENCH10000001\n12 marker RXBENCH20000001\n")
            self.assertTrue(Events(a).painted_after([10000001], 10))
            self.assertFalse(Events(b).painted_after([10000001], 10))

    def test_startup_requires_a_paint_frame_not_just_other_trace_events(self):
        with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR", "/var/tmp")) as root:
            path = Path(root) / "paint"
            path.write_bytes(b"12 ui tab-title local 0 other\n")
            events = Events(path)
            lab = GuiLab("paint-test")
            with self.assertRaisesRegex(BenchError, r"B terminal paint instrumentation .*--features terminal-bench"):
                wait_for_paint(lab, events, "B", None, timeout=0)
            with path.open("ab") as stream:
                stream.write(b"13 frame 0 0 0\n")
            self.assertEqual(wait_for_paint(lab, events, "B", None, timeout=0), [13])

    def test_audit_omits_tokens_terminal_bytes_and_unrecognized_arguments(self):
        ownership_summary = OwnershipAudit(42)
        secret = "private-fixture"
        welcome = {"type": "welcome", "api_revision": 24, "client": {"id": "peer", "reconnect_token": secret}}
        self.assertEqual(ownership_summary(welcome, False), "welcome r24 client=" + identity_tag("peer") + " pid=42 fresh")
        payload = {"method": "resize", "block_id": secret, "args": {"columns": 91, "rows": 23, "input": secret}}
        request = {"type": "request", "method": "block.method", "payload": payload}
        self.assertEqual(ownership_summary(request, True), "request block.method/resize block=- grid=91x23")
        payload["args"]["rows"] = secret
        self.assertNotIn("grid=", ownership_summary(request, True))
        payload["method"] = "write"
        self.assertEqual(ownership_summary(request, True), "request block.method/write block=-")

    def test_ownership_takes_name_the_blocks_they_claim(self):
        summary = OwnershipAudit(42)
        block = "block:00000000-0000-7000-8000-000000000001"
        request = {"type": "request", "method": "session.own_block",
                   "payload": {"session_id": "s", "block_ids": [block], "mode": "take"}}
        self.assertEqual(summary(request, True),
                         "request session.own_block session=" + identity_tag("s") + " blocks=" + block_tag(block))
        request["payload"]["block_ids"] = ["private-block"]
        self.assertEqual(summary(request, True), "request session.own_block session=" + identity_tag("s") + " blocks=-")

    def test_undo_confirmation_matches_the_request_on_the_same_socket(self):
        a, b = OwnershipAudit(42), OwnershipAudit(42)
        a({"type": "request", "method": "client.undo_close", "id": "test-id"}, True)
        reply = {"type": "response", "id": "test-id", "error": {"code": "not_found", "message": "private"}}
        self.assertIsNone(b(reply, False))
        self.assertIsNone(a({**reply, "id": "other"}, False))
        self.assertEqual(a(reply, False), "undo not_found")
        self.assertIsNone(a(reply, False))

    def test_each_dimension_must_match_to_paint_the_complete_marker(self):
        default = Path(__file__).resolve().parents[2] / "target/debug/examples/lab_grid"
        grid = Path(os.environ.get("REX_LAB_GRID_BIN", default))
        if not grid.is_file() and "REX_LAB_GRID_BIN" not in os.environ:
            self.skipTest("build the lab_grid example for the grid marker control")
        for expected, mirrors in (
            ((72, 19), ((72, 19), (71, 19), (73, 19), (72, 18), (72, 20), (72, 1))),
            ((56, 1), ((56, 1), (56, 2))),
            ((56, 2), ((56, 2), (56, 1), (56, 3))),
            ((56, 3), ((56, 3), (56, 2), (56, 4))),
        ):
            payload = base64.b64encode(grid_marker(*expected, 10000001))
            for cols, rows in mirrors:
                with self.subTest(expected=expected, cols=cols, rows=rows):
                    result = subprocess.run([grid, "silent", str(cols), str(rows)],
                                            input=b"feed " + payload + b"\ngrid\n",
                                            capture_output=True, timeout=5, check=True)
                    screen = json.loads(result.stdout.splitlines()[-1])["cells"]
                    painted = any("RXBENCH10000001" in "".join(row) for row in screen)
                    self.assertEqual(painted, (cols, rows) == expected)
