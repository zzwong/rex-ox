"""The soak's transport and process readings, without a display or server."""

import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from lab import Lab
from retention_soak import RelayConnections, proc_sample, process_start, run


class RetentionSoakTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-soak-test-", dir="/var/tmp")))
        self.log = self.root / "relay.log"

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
