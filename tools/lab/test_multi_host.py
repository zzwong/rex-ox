"""Two-host qualification driver contracts without a desktop."""

import io
import json
import os
import signal
import tempfile
import unittest
from argparse import Namespace
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import Mock, patch

import lab
import multi_host as pair
from core import Lab
from smoke import Rect


class MultiHostCliTests(unittest.TestCase):
    def test_path_wake_requires_an_outage_case(self):
        parser = lab.parser()
        base = ["pair", "multi-host", "--bin", "gui", "--local-rex", "a", "--remote-rex", "b",
                "--out", "evidence", "--expect-revisions", "24,27", "--expect-path-wake"]
        for case in ("outage", "all"):
            with self.subTest(case=case):
                pair.validate_options(parser, parser.parse_args([*base, "--case", case]))
        with patch.object(parser, "error", side_effect=ValueError) as error:
            for case in ("baseline", "handoff", "soak"):
                with self.subTest(case=case), self.assertRaises(ValueError):
                    pair.validate_options(parser, parser.parse_args([*base, "--case", case]))
                error.assert_called_with("--expect-path-wake requires an outage case")

    def test_multi_host_cap_accepts_r75_but_not_r76(self):
        parser = lab.parser()
        base = ["pair", "multi-host", "--bin", "gui", "--local-rex", "a", "--remote-rex", "b",
                "--out", "evidence", "--expect-revisions", "31,27", "--api-revision"]
        for revision in (28, 29, 30, 31, 33, 39, 40, 41, 47, 52, 55, 57, 65, 67, 68, 69, 70, 71, 72, 73, 74, 75):
            with self.subTest(revision=revision):
                pair.validate_options(parser, parser.parse_args([*base, str(revision)]))
        with patch.object(parser, "error", side_effect=ValueError) as error, self.assertRaises(ValueError):
            pair.validate_options(parser, parser.parse_args([*base, "76"]))
        error.assert_called_once_with("--api-revision must be between 20 and 75")

    def test_baseline_is_available_through_the_lab_cli(self):
        args = lab.parser().parse_args([
            "pair", "multi-host", "--case", "baseline", "--bin", "gui",
            "--local-rex", "a", "--remote-rex", "b", "--out", "evidence",
            "--expect-revisions", "24,27",
        ])
        self.assertEqual((args.case, args.expect_revisions), ("baseline", (24, 27)))


class MultiHostTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-multi-host-test-", dir="/var/tmp")))
        self.enterContext(patch.dict(os.environ, TMPDIR=str(self.root)))
        self.a, self.b = Lab("pair-a"), Lab("pair-b")

    def test_colliding_ids_stay_host_qualified(self):
        a = pair.Target(pair.Identity("host-a", "instance-a", "session:shared"), "window:shared", "block:shared")
        b = pair.Target(pair.Identity("host-b", "instance-b", "session:shared"), "window:shared", "block:shared")
        receipts = {a: 1, b: 0}
        self.assertEqual(len(receipts), 2)
        self.assertNotEqual(pair.row_id(self.a, False, "w", a.window), pair.row_id(self.b, True, "w", b.window))
        self.assertTrue(pair.row_id(self.b, True, "w", b.window).endswith(":w:window:shared"))

    def test_tab_wait_tracks_the_session_on_the_saved_host(self):
        host = Namespace(lab=self.b)
        check = pair.Baseline(Namespace(backend="x11", api_revision=None), pair.Watchdog(), None,
                              Namespace(lab=self.a, rex="rex"), host, "gui")
        target = pair.Target(pair.Identity("remote", "instance", "lab:é"), "window:1", "block:1")
        header = pair.row_id(self.b, True, "s", "lab:é")
        current = pair.row_id(self.b, True, "w", target.window)
        cached = pair.row_id(self.b, True, "cached", "6:lab:é:window:1")
        other = {
            pair.row_id(self.a, False, "s", "lab:é"): Rect(0, 10, 100, 30),
            pair.row_id(self.a, False, "cached", "6:lab:é:window:1"): Rect(0, 40, 100, 30),
            header: Rect(0, 70, 100, 30),
            pair.row_id(self.b, True, "s", "old"): Rect(0, 130, 100, 30),
            current: Rect(0, 160, 100, 30),
        }
        expected = Rect(0, 100, 100, 30)
        frames = [other, {**other, cached: expected}, {header: other[header], current: expected}]
        with patch.object(check.smoke.bounds, "read", side_effect=frames):
            self.assertEqual(check.wait_tab(host, target), expected)
            self.assertEqual(check.tab_row(host, target), expected)

    def test_output_cannot_overlap_either_lab_even_through_an_alias(self):
        alias = self.root / "shortcut"
        alias.symlink_to(self.b.dir, target_is_directory=True)
        for out in (self.a.dir / "inside", self.b.dir, alias / "inside", self.a.dir.parent):
            with self.subTest(out=out), self.assertRaisesRegex(pair.CheckFailed, "output"):
                pair.output_directory(out, (self.a, self.b))
        with patch.dict(os.environ, XDG_CONFIG_HOME=str(self.root)), self.assertRaisesRegex(pair.CheckFailed, "output"):
            pair.output_directory(self.root / "rex-gui", (self.a, self.b))
        good = self.root / "evidence"
        self.assertEqual(pair.output_directory(good, (self.a, self.b)), good)
        self.assertFalse(good.exists())
        good.mkdir(mode=0o700)
        self.assertEqual(pair.output_directory(good, (self.a, self.b)), good)
        (good / "sentinel").touch()
        with self.assertRaisesRegex(pair.CheckFailed, "output"):
            pair.output_directory(good, (self.a, self.b))

    def test_reserving_b_does_not_create_a_or_touch_b(self):
        pair.safe_scratch((self.a, self.b))
        self.b.dir.mkdir(mode=0o700)
        sentinel = self.b.dir / "keep"
        sentinel.write_text("untouched")
        for locked in (True, False):
            with self.subTest(locked=locked), ExitStack() as other:
                if locked:
                    self.assertTrue(other.enter_context(self.b.try_lock_name()))
                with ExitStack() as locks, self.assertRaisesRegex(pair.CheckFailed, "reserved"):
                    pair.reserve((self.b, self.a), locks)
                self.assertFalse(self.a.dir.exists())
                self.assertEqual(sentinel.read_text(), "untouched")
                self.assertEqual(list(self.b.dir.iterdir()), [sentinel])
                with self.a.try_lock_name() as available:
                    self.assertTrue(available)

    def test_bench_trace_is_not_inherited_by_lab_servers(self):
        lab = pair.PairLab("pair-a", pair.Watchdog())
        lab.make()
        trace = lab.dir / "logs" / "paint.events"
        with patch.dict(os.environ, REX_TERM_BENCH_LOG=str(self.root / "outside"), SSH_AUTH_SOCK="/external"):
            self.assertNotIn("REX_TERM_BENCH_LOG", lab.env())
            self.assertNotIn("SSH_AUTH_SOCK", lab.env())
            self.assertEqual(lab.env(REX_TERM_BENCH_LOG=trace)["REX_TERM_BENCH_LOG"], str(trace))
        with self.assertRaisesRegex(SystemExit, "trace must stay inside"):
            pair.kit.gui_start(lab, "gui", None, False, None, False, "off", terminal_trace=self.root / "outside")

    def test_rejects_installed_executable_aliases(self):
        installed = self.root / "installed"
        installed.touch(mode=0o700)
        symlink, hardlink = self.root / "alias", self.root / "hardlink"
        symlink.symlink_to(installed)
        hardlink.hardlink_to(installed)
        with patch.object(pair.shutil, "which", return_value=str(installed)):
            for alias in (installed, symlink, hardlink):
                with self.subTest(alias=alias), self.assertRaisesRegex(pair.CheckFailed, "executable"):
                    pair.dedicated_executable(alias, rex=True)

    def test_evidence_rejects_raw_data_and_exception_messages(self):
        secret = "unix:///private/relay.sock clipboard RXBENCH00001234"
        stream, export = io.StringIO(), io.StringIO()
        report = pair.Evidence(Namespace(backend="x11", case="baseline"), stream)
        report.file = export
        report.emit("local-version", "observed", role="A", revision=24, expected_revision=25)
        for field in ("path", "version", "commit", "reason", "target", "role"):
            with self.subTest(field=field), self.assertRaises(pair.CheckFailed):
                report.emit("local-version", "fail", **{field: secret})
        for error in (RuntimeError(secret), SystemExit(secret), pair.CheckFailed(secret), pair.CheckFailed({secret})):
            report.fail("local-version", pair.reason_for(error))
        self.assertNotIn(secret, stream.getvalue())
        self.assertNotIn(secret, export.getvalue())
        rows = [json.loads(line) for line in export.getvalue().splitlines()]
        self.assertEqual([row.get("reason") for row in rows], [None] + ["check-failed"] * 4)
        self.assertIn("Last observation:", stream.getvalue())

    def test_fixture_with_other_nonce_is_rejected_before_emitting(self):
        (self.root / "receipt").write_text(json.dumps({"nonce": "the-other-pty", "sequence": 1, "received": 0}))
        fixture = pair.Fixture(self.root, "the-target-pty")
        with self.assertRaisesRegex(pair.CheckFailed, "fixture-replaced"):
            fixture.paint(5)
        self.assertFalse((self.root / "paint").exists())

    def test_server_capture_without_fresh_gui_paint_does_not_pass(self):
        driver = pair.Baseline(Namespace(backend="x11", api_revision=None), pair.Watchdog(), None,
                               Mock(lab=self.a), Mock(lab=self.b), "gui")
        driver.watchdog.wait = lambda read: read() or fail()
        driver.shown = Mock()
        target = pair.Target(pair.Identity("host", "instance", "session"), "window", "block")
        fixture = Mock(sequence=1)
        fixture.receipt.return_value = {"sequence": 1}
        driver.fixtures[target] = fixture
        driver.events = pair.Events(self.root / "paint.events")
        # The same token was seen, but before this emission.
        driver.events.path.write_text("1 marker RXBENCH00000005\n")
        host = Mock()
        host.capture.return_value = "RXBENCH00000005"

        def fail():
            raise pair.CheckFailed("deadline")

        with patch.object(pair.secrets, "randbelow", return_value=5), self.assertRaisesRegex(pair.CheckFailed, "deadline"):
            driver.paint(host, target)
        host.capture.assert_called_once_with(target)
        driver.shown.assert_not_called()

    def test_sidebar_welcome_is_not_an_attachment_welcome(self):
        log = ("time conn 1 control down welcome r27\n"
               "time conn 1 control up request session.attach_all block=-\n")
        self.assertIsNone(pair.welcome_for_attachment(log))
        log += ("time conn 2 control down welcome r24\n"
                "time conn 2 control up request session.attach block=-\n"
                "time conn 3 control down welcome r27\n")
        self.assertEqual(pair.welcome_for_attachment(log), 24)

    def test_signal_is_deferred_until_owned_start_can_be_unwound(self):
        reached = []
        with pair.Watchdog() as watchdog, self.assertRaisesRegex(pair.CheckFailed, "interrupted"):
            with watchdog.protect():
                os.kill(os.getpid(), signal.SIGTERM)
                reached.append("registered")
        self.assertEqual(reached, ["registered"])

    def test_cleanup_keeps_stopping_other_roles_after_a_failure(self):
        calls = []
        labs = []
        for lab in (self.a, self.b):
            lab.dir.mkdir(mode=0o700, parents=True)
            lab.children = {}
            labs.append(lab)

            def stop(role, name=lab.name):
                calls.append((name, role))
                if (name, role) == (self.a.name, "gui"):
                    raise RuntimeError("private diagnostic")

            lab.stop = stop
            lab.leftovers = Mock(return_value=[])
        self.assertFalse(pair.cleanup(labs, None))
        self.assertEqual(calls[-2:], [(self.b.name, "server"), (self.a.name, "server")])
        self.assertTrue(all(not lab.dir.exists() for lab in labs))
