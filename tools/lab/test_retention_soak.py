"""The soak's session switches and resource readings, without a display or server."""

import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, call, patch

from lab import Lab
from retention_soak import RelayConnections, Soak, proc_sample, process_start, run
from smoke import Failed, Rect


class RetentionSoakTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-soak-test-", dir="/var/tmp")))
        self.log = self.root / "relay.log"

    def switch_fixture(self, rows):
        args = SimpleNamespace(bin="gui", rex="rex", backend="x11", api_revision=31)
        soak = Soak(SimpleNamespace(dir=self.root), args)
        soak.bounds.latest.update(rows)
        soak.json = Mock(return_value={"windows": [{"window_id": "window:1"}]})
        soak.click_rect = Mock()
        soak.ready = Mock()
        return soak

    def test_switch_uses_the_expanded_cached_row_even_with_a_stale_copy(self):
        target = Rect(8, 110, 300, 30)
        soak = self.switch_fixture({
            "s:old": Rect(8, 10, 300, 30),
            "cached:3:old:window:1": Rect(8, 40, 300, 30),
            "s:lab:é": Rect(8, 80, 300, 30),
            "cached:6:lab:é:window:1": target,
        })
        soak.switch("lab:é", "window:1", "pane:1")
        soak.click_rect.assert_called_once_with(target)
        soak.ready.assert_called_once_with("lab:é", "pane:1")

    def test_switch_uses_the_current_row_under_the_requested_header(self):
        target = Rect(8, 40, 300, 30)
        soak = self.switch_fixture({
            "host:3:lab:s:new": Rect(8, 10, 300, 30),
            "host:3:lab:w:window:1": target,
            "host:3:lab:s:old": Rect(8, 80, 300, 30),
            "host:3:lab:cached:3:old:window:1": Rect(8, 110, 300, 30),
        })
        soak.switch("new", "window:1", "pane:1")
        soak.click_rect.assert_called_once_with(target)
        soak.ready.assert_called_once_with("new", "pane:1")

    def test_switch_expands_once_and_ignores_a_current_row_in_another_session(self):
        header = Rect(8, 10, 300, 30)
        target = Rect(8, 40, 300, 30)
        soak = self.switch_fixture({
            "s:new": header,
            "s:old": Rect(8, 48, 300, 30),
            "w:window:1": Rect(8, 78, 300, 30),
        })

        def expand(rect):
            if rect == header:
                soak.bounds.latest.update({
                    "cached:3:new:window:1": target,
                    "s:old": Rect(8, 78, 300, 30),
                    "w:window:1": Rect(8, 108, 300, 30),
                })

        soak.click_rect.side_effect = expand
        soak.switch("new", "window:1", "pane:1")
        self.assertEqual(soak.click_rect.call_args_list, [call(header), call(target)])
        soak.ready.assert_called_once_with("new", "pane:1")

    def test_switch_waits_for_a_missing_tab_without_folding_its_sibling(self):
        target = Rect(8, 70, 300, 30)
        initial = {
            "s:lab": Rect(8, 10, 300, 30),
            "cached:3:lab:window:2": Rect(8, 40, 300, 30),
        }
        soak = self.switch_fixture(initial)
        updated = {**initial, "cached:3:lab:window:1": target}
        soak.bounds.read = Mock(side_effect=[initial, initial, updated])
        soak.switch("lab", "window:1", "pane:1")
        soak.click_rect.assert_called_once_with(target)

    def test_switch_refuses_a_cached_row_after_the_tab_moved_away(self):
        soak = self.switch_fixture({
            "s:old": Rect(8, 10, 300, 30),
            "cached:3:old:window:1": Rect(8, 40, 300, 30),
        })
        soak.json.return_value = {"windows": [{"window_id": "window:2"}]}
        with self.assertRaisesRegex(Failed, "no longer belongs"):
            soak.switch("old", "window:1", "pane:1")
        soak.json.assert_called_once_with(["session", "inspect", "old"])
        soak.click_rect.assert_not_called()

    def test_reconnect_waits_for_the_restored_server_before_querying_clients(self):
        soak = self.switch_fixture({})
        soak.anchor, soak.pane = "session:1", "block:1"
        soak.lab.stop = Mock()
        old = {1: "control", 2: "data"}
        events = iter([
            (False, old, {1: 31}),
            (False, {}, {}),
            (False, {3: "control", 4: "data"}, {}),
            (False, {3: "control"}, {3: 31}),
            (False, {3: "control", 5: "data"}, {3: 31}),
            (True, {3: "control"}, {3: 31}),
            (True, {3: "control", 6: "data"}, {3: 31}),
        ])

        def read():
            attached, live, soak.relay.revisions = next(events)
            self.assertEqual(soak.ready.called, attached)
            return live

        with patch("retention_soak._server_start") as start, patch.object(soak.relay, "read", read):
            soak.reconnect()
        start.assert_called_once_with(soak.lab, soak.rex, restore=True)
        soak.ready.assert_called_once_with(soak.anchor, soak.pane)
        self.assertIsNone(next(events, None))

    def test_tracks_only_live_connections_and_preserves_totals(self):
        counts = RelayConnections(self.log)
        self.log.write_text("00:00:01 conn 1 control opened\n"
                            "00:00:01 conn 1 control down welcome r25\n"
                            "00:00:02 conn 2 data opened\n"
                            "00:00:03 conn 1 control closed\n"
                            "00:00:03 conn 3 server unavailable\n"
                            "00:00:04 conn 4 control opened\n"
                            "00:00:04 conn 4 control down welcome r24\n")
        self.assertEqual(counts.read(), {"2": "data", "4": "control"})
        self.assertEqual(counts.revisions, {"4": 24})
        self.assertEqual(dict(counts.opened), {"control": 2, "data": 1})
        self.assertEqual(dict(counts.closed), {"control": 1})
        counts.read()
        self.assertEqual(counts.opened["control"], 2)

    def test_leaves_an_incomplete_line_for_the_next_read(self):
        counts = RelayConnections(self.log)
        self.log.write_text("00:00:01 conn 1 data opened\n00:00:02 conn 1 data clo")
        self.assertEqual(counts.read(), {"1": "data"})
        with self.log.open("a") as log:
            log.write("sed\n")
        self.assertEqual(counts.read(), {})
        self.assertEqual(counts.closed["data"], 1)

    def test_reads_the_current_process(self):
        pid = os.getpid()
        self.log.touch()
        with self.log.open() as held:
            sample = proc_sample(pid)
            self.assertEqual(sample["fds"][str(held.fileno())], str(self.log.resolve()))
        self.assertEqual(sample["fd_count"], len(sample["fds"]))
        self.assertGreaterEqual(sample["thread_count"], 1)
        self.assertGreater(sample["memory_kib"]["Rss"], 0)
        self.assertGreater(sample["memory_kib"]["Pss"], 0)
        self.assertGreater(process_start(pid), 0)

    def test_refuses_an_existing_lab_without_creating_evidence(self):
        with patch.dict(os.environ, {"TMPDIR": str(self.root)}):
            lab = Lab("retention")
            lab.make()
            args = SimpleNamespace(out=self.root / "out")
            with self.assertRaisesRegex(SystemExit, "choose a fresh lab name"):
                run(lab, args)
            self.assertFalse(args.out.exists())
            self.assertTrue(lab.home.is_dir())

    def test_refuses_to_overwrite_evidence(self):
        with patch.dict(os.environ, {"TMPDIR": str(self.root)}):
            lab = Lab("retention")
            args = SimpleNamespace(out=self.root / "out")
            args.out.mkdir()
            existing = args.out / "checkpoints.jsonl"
            existing.write_text("original")
            with self.assertRaisesRegex(SystemExit, "choose a new evidence directory"):
                run(lab, args)
            self.assertEqual(existing.read_text(), "original")
            self.assertFalse(lab.dir.exists())

    def test_refuses_evidence_under_the_lab_that_it_removes(self):
        with patch.dict(os.environ, {"TMPDIR": str(self.root)}):
            lab = Lab("retention")
            args = SimpleNamespace(out=lab.dir / "out")
            with self.assertRaisesRegex(SystemExit, "outside the lab"):
                run(lab, args)
            self.assertFalse(lab.dir.exists())
