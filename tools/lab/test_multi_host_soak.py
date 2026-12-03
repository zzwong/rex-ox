"""Check retention accounting and failure oracles without a display."""

import json
import os
import signal
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import lab
from multi_host import CheckFailed, Watchdog, validate_options
from multi_host_soak import (
    SOAK_TITLE, TITLE, RelayLifetime, Soak, client_counts, distribution, passive_ready, ranges, resource_counts,
)


def client(name, state, *sessions, kind="app"):
    return {"info": {"name": name, "kind": kind}, "connection_state": state, "session_ids": sessions,
            "client_id": "private-wire-id"}


class MultiHostSoakTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-soak-test-", dir="/var/tmp")))
        self.log = self.root / "relay.log"

    def append(self, *lines):
        with self.log.open("a") as log:
            for line in lines:
                print(f"12:00:00 {line}", file=log)

    def test_relay_exit_accounts_for_missing_closes_and_reused_ids(self):
        self.append("conn 1 control opened", "conn 2 data opened", "conn 2 data closed")
        relay = RelayLifetime(self.log, 0)
        self.assertEqual(relay.sample()["control"], {"opened": 1, "closed": 0, "retired": 0, "live": 1})
        self.append("conn 3 data opened")
        relay.restart(self.log.stat().st_size)
        self.append("conn 1 control opened")
        self.assertEqual(relay.sample()["control"], {"opened": 2, "closed": 0, "retired": 1, "live": 1})
        self.assertEqual(relay.sample()["data"], {"opened": 2, "closed": 1, "retired": 1, "live": 0})
        self.append("conn 1 control closed")
        self.assertEqual(relay.sample()["control"], {"opened": 2, "closed": 1, "retired": 1, "live": 0})

    def test_relay_ignores_old_incarnation_and_rejects_unmatched_close(self):
        self.append("conn 1 data opened")
        relay = RelayLifetime(self.log, self.log.stat().st_size)
        self.assertEqual(relay.sample()["data"]["live"], 0)
        self.append("conn 1 control closed")
        with self.assertRaisesRegex(CheckFailed, "soak-resources"):
            relay.sample()

    def test_counts_keep_reserved_clients_distinct_from_attachments(self):
        sid = "private-session"
        clients = client_counts([
            client("rex-gui", "disconnected", sid),
            client("rex-gui", "lost", sid),
            client("rex-gui-sidebar", "connected"),
            client("rex-gui-tailscale", "connected"),
            client("rex", "connected", kind="cli"),
            client("private-name", "connected"),
        ], sid)
        self.assertEqual(clients["workspace"]["reserved"], {"clients": 2, "anchor": 2})
        self.assertEqual(clients["workspace"]["connected"], {"clients": 0, "anchor": 0})
        self.assertEqual(clients["observer"]["connected"], {"clients": 1, "anchor": 0})
        self.assertEqual(clients["local_background"]["connected"], {"clients": 1, "anchor": 0})
        self.assertEqual(clients["other"]["connected"], {"clients": 1, "anchor": 0})
        self.assertNotIn("private-", json.dumps(clients))

    def test_stuck_stream_does_not_qualify_as_passive_observation(self):
        observer = client("rex-gui-sidebar", "connected")
        clients = client_counts([observer], "anchor")
        self.assertTrue(passive_ready(True, clients, 0))
        with Watchdog() as watchdog, self.assertRaisesRegex(CheckFailed, "deadline"):
            with watchdog.limit(.05):
                watchdog.wait(lambda: passive_ready(True, clients, 1))
        with self.assertRaisesRegex(CheckFailed, "wrong-target"):
            passive_ready(True, client_counts([observer, client("rex-gui", "connected", "anchor")], "anchor"), 0)
        with self.assertRaisesRegex(CheckFailed, "soak-topology"):
            client_counts([client("rex-gui", "connected", "wrong-anchor")], "anchor")

    def test_observer_ignores_fallback_title_after_relay_restoration(self):
        self.log.touch()
        soak = Mock()
        soak.p.audit = self.log
        soak.pane.side_effect = lambda target: target == soak.a1
        soak.note.return_value = "online"
        soak.audit.return_value.listening_at = 1_000_000
        soak.ui_rows.side_effect = [{TITLE: value} for value in ("control-probe", "control-probe", "other", "soak-probe")]
        soak.ui.changes = [(2_000_000, TITLE, "other"), (3_000_000, TITLE, "soak-probe")]
        with Watchdog() as watchdog, watchdog.limit(1):
            soak.wait = watchdog.wait
            self.assertEqual(Soak.observer_refresh(soak, True, "control-probe"), (1_000_000, 2))
        soak.label.assert_called_once_with(soak.b1, SOAK_TITLE)

    def test_stuck_wait_is_interruptible(self):
        with Watchdog() as watchdog, self.assertRaisesRegex(CheckFailed, "interrupted"):
            with watchdog.limit(1):
                watchdog.wait(lambda: os.kill(os.getpid(), signal.SIGTERM))

    def test_process_sample_drops_labels_and_paths_and_counts_staging_files(self):
        roots = [self.root / name for name in ("A", "B")]
        for i, root in enumerate(roots):
            root.mkdir()
            (root / f".rex-download-private-{i}").touch()
            (root / "ignored.txt").touch()
        with patch("multi_host_soak.proc_sample", return_value={
            "fds": {"0": "/private/path"}, "fd_count": 2, "socket_fd_count": 1,
            "threads": {"private-thread": 2}, "thread_count": 2,
            "memory_kib": {"Rss": 100, "Pss": 90, "Anonymous": 40, "Private_Dirty": 35},
        }):
            sample = resource_counts(123, roots)
        self.assertEqual(sample["staging_files"], 2)
        self.assertEqual(sample["memory_kib"], {"Rss": 100, "Pss": 90, "Anonymous": 40})
        self.assertNotIn("private", json.dumps(sample))

    def test_ranges_preserve_growth_and_latency_keeps_slow_tail(self):
        self.assertEqual(ranges([{"resources": {"fds": n}} for n in (3, 2, 4)]),
                         {"fds": {"min": 2, "max": 4, "last_minus_first": 1}})
        self.assertEqual(distribution(list(range(1, 21))), {"samples": 20, "p50": 10, "p95": 19, "max": 20})

    def test_soak_options_are_bounded_and_belong_to_soak(self):
        parser = lab.parser()
        base = ["pair", "multi-host", "--bin", "gui", "--local-rex", "a", "--remote-rex", "b",
                "--expect-revisions", "24,27", "--out", "report"]
        args = parser.parse_args([*base, "--case", "soak", "--cycles", "2"])
        validate_options(parser, args)
        self.assertEqual(args.cycles, 2)
        with patch.object(parser, "error", side_effect=ValueError):
            for options in (["--case", "outage", "--cycles", "2"], ["--seconds", "1801"],
                            ["--cycles", "0"], ["--cycles", "2", "--seconds", "60"]):
                with self.subTest(options=options), self.assertRaises(ValueError):
                    validate_options(parser, parser.parse_args([*base, *options]))
