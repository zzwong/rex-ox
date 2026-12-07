"""Acceptance checks for the lab launch and residency command."""

import json
import os
import socket
import subprocess
import sys
import tempfile
import unittest
from collections import Counter
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from bench_x11 import focus_pid
from lab import parser
from perf import (PerfLab, TuiView, balanced_layout, file_hash, freeze_binaries, native_windows, new_session, options,
                  reconnect, scratch_identity, safe_paths, verified_input, window_scene)
from perf_checks import PerfError, fresh_grid, input_proof, residency, scene_with_markers, validate_run
from perf_link import Link, validate_peer
from perf_wire import WireAudit, attachment_proof, marker_tag, rejected_certificate
from socket_fixture import socket_directory
from ownership_audit import identity_tag
from terminal_bench import BenchLab, Events
from terminal_transitions import require_distinct_markers
from terminal_workload import marker


class PerfCommandTests(unittest.TestCase):
    def test_help_exposes_both_clients_and_comparison(self):
        result = subprocess.run([sys.executable, '-I', '-B', str(Path(__file__).with_name('lab.py')),
                                 'perf-help-test', 'perf', '--help'], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        for flag in ('--gui', '--tui', '--compare-gui', '--compare-tui', '--repeat', '--panes', '--cache', '--windows'):
            self.assertIn(flag, result.stdout)

    def test_three_windows_requires_the_local_one_pane_gui_workload(self):
        base = ['test', 'perf', '--gui', sys.executable, '--rex', sys.executable,
                '--api-revision', '27', '--out', 'report']
        self.assertEqual(parser().parse_args(base).windows, 1)
        many = base + ['--windows', '3']
        options(parser().parse_args(many))
        for extra in (['--panes', '5'], ['--tui', sys.executable, '--grid-bin', sys.executable],
                      ['--switch'], ['--link', 'delay'], ['--fault', 'reconnect'], ['--profile']):
            with self.subTest(extra=extra), self.assertRaisesRegex(PerfError, 'Three windows'):
                options(parser().parse_args(many + extra))


class PerfProofTests(unittest.TestCase):
    def test_echoed_marker_is_not_input_proof(self):
        with self.assertRaisesRegex(PerfError, "mistaken"):
            input_proof(b"echo RXBENCH00000001", 1, (1, 200), 100, 300)

    def test_verify_input_rejects_an_existing_paint_or_missing_receipt(self):
        session, view = Mock(), Mock()
        session.next_reply.return_value = 17
        session.receipt.return_value = None
        view.absent.return_value = False
        with self.assertRaisesRegex(PerfError, "visible before"):
            verified_input(view, session)
        view.send.assert_not_called()
        view.absent.return_value = True
        view.send.return_value = 100
        view.wait.return_value = 300
        with self.assertRaisesRegex(PerfError, "confirm fresh input"):
            verified_input(view, session)
        session.receipt.return_value = (1, 200)
        self.assertEqual(verified_input(view, session), (300, 17))

    def test_wrong_pid_cannot_supply_residency(self):
        with self.assertRaisesRegex(PerfError, "not the selected client"):
            residency(os.getpid(), Path("/bin/sh"))

    def test_focus_has_no_title_fallback_for_the_wrong_pid(self):
        screen = Mock()
        for title in ("Rex — Lab", "Rex Ox — Lab"):
            with self.subTest(title=title):
                screen.reset_mock()
                screen.windows.side_effect = lambda *, pid: [(8, title)] if pid == 10 else []
                self.assertFalse(focus_pid(screen, 20, 1400, 900))
                screen._focus.assert_not_called()
                self.assertTrue(focus_pid(screen, 10, 1400, 900))
                screen._focus.assert_called_once_with(8, size=(1400, 900))

    def test_native_windows_reject_a_second_process(self):
        display = Mock()
        display.window_owners.return_value = [(1, 'Rex Ox', 30), (2, 'Rex Ox', 30), (3, 'Rex Ox', 31)]
        with self.assertRaisesRegex(PerfError, 'Another process'):
            native_windows(display, 30)
        display.window_owners.return_value[2] = (3, 'Rex Ox', 30)
        self.assertEqual(native_windows(display, 30), {1, 2, 3})

    def test_window_proof_needs_the_key_and_all_paints_in_the_focused_workspace(self):
        events = SimpleNamespace(workspace_frames={3: 10, 4: 11}, workspace_keys=[(2, 10)],
                                 marker_history={marker(17): [3]})
        window_scene(events, 10, 17, 3, sent=1)
        with self.assertRaisesRegex(PerfError, 'painted in a different window'):
            window_scene(events, 11, 17, 3, sent=1)
        events.workspace_keys[0] = (2, 11)
        with self.assertRaisesRegex(PerfError, 'input went to a different window'):
            window_scene(events, 10, 17, 3, sent=1)
        events.marker_history[marker(17)].append(4)
        with self.assertRaisesRegex(PerfError, 'content appeared in another window'):
            window_scene(events, 10, 17, 3, sent=1)

    def test_a_new_workspace_needs_a_new_session_and_exactly_one_focused_pane(self):
        tab = {"window_id": "tab", "focused_block_id": "pane", "layers": [{"blocks": [{"block_id": "pane"}]}]}
        view = {"session_id": "new", "active_window_id": "tab", "windows": [tab]}
        inventory = {"sessions": [{"session_id": "old"}, {"session_id": "new"}]}
        lab, pane = Mock(), Mock()
        pane.first_pane.__truediv__ = Mock(return_value=Mock(is_file=lambda: True))
        lab.rex.side_effect = [json.dumps(inventory), json.dumps(view)]
        self.assertIs(new_session(lab, {"old"}, pane), pane)
        self.assertEqual((pane.sid, pane.window, pane.blocks), ("new", "tab", ["pane"]))
        for tabs in ([tab, dict(tab, window_id="hidden")], [dict(tab, focused_block_id="other")]):
            lab.rex.side_effect = [json.dumps(inventory), json.dumps(dict(view, windows=tabs))]
            with self.assertRaisesRegex(PerfError, "exactly one"):
                new_session(lab, {"old"}, pane)
        lab.rex.side_effect = [json.dumps(inventory)]
        with self.assertRaisesRegex(PerfError, "new session"):
            new_session(lab, {"old", "new"}, pane)

    def test_stale_grid_cannot_supply_content(self):
        grid = {"cells": [list("RXBENCH00000017")], "alternate": True, "modes": []}
        self.assertIsNone(fresh_grid(grid, [17], 100, 100))
        self.assertIsNone(fresh_grid(grid, [18], 101, 100))
        self.assertEqual(fresh_grid(grid, [17], 101, 100), 101)
        self.assertIsNone(fresh_grid({**grid, "modes": ["sync"]}, [17], 101, 100))
        self.assertIsNone(fresh_grid({**grid, "alternate": False}, [17], 101, 100))

    def test_absence_drains_queued_output_and_checks_each_committed_grid(self):
        blank = {"cells": [[]], "alternate": True}
        queued = {**blank, "cells": [list("RXBENCH00000017")]}
        view = TuiView.__new__(TuiView)
        view.args = SimpleNamespace(timeout=1)
        view.pty = Mock(eof=False)
        view.pty.grid.side_effect = [blank, queued, blank]
        view.pty.pump.side_effect = [(True, False), (True, False)]
        self.assertFalse(view.absent([17]))
        view.pty.pump.assert_called_once()

    def test_absence_waits_for_an_open_sync_update_to_commit(self):
        held = {"cells": [list("RXBENCH00000017")], "alternate": True, "modes": ["sync"]}
        view = TuiView.__new__(TuiView)
        view.args = SimpleNamespace(timeout=1)
        view.pty = Mock(eof=False)
        view.pty.grid.side_effect = [held, held, {**held, "modes": []}]
        view.pty.pump.side_effect = [(False, False), (True, False)]
        self.assertFalse(view.absent([17]))

    def test_reconnect_keeps_observing_until_offline_receipt(self):
        lab, link, view, session = Mock(), Mock(), Mock(), Mock()
        session.blocks = ["block"]
        session.receipt.side_effect = [None, object()]
        view.absent.side_effect = [True, True, False]
        lab.rex.side_effect = lambda *args, observe: observe()
        lab.wait.side_effect = lambda check, *_: check() or check()
        with self.assertRaisesRegex(PerfError, "while the link was down"):
            reconnect(lab, link, view, session, None)
        self.assertEqual(view.absent.call_count, 3)
        link.start.assert_not_called()

    def test_switch_requires_distinct_destination(self):
        with self.assertRaisesRegex(ValueError, "distinct"):
            require_distinct_markers([1, 2], [2, 3])
        require_distinct_markers([1, 2], [3, 4])

    def wire_proof(self, *, peer="pid:10", revision=24, client="workspace", token=17, data_peer="pid:10"):
        control = f"00 conn 1 control down perf welcome r{revision} client={identity_tag(client)} peer={peer}\n"
        data = (f"00 conn 2 data down perf data welcome peer={data_peer}\n"
                f"00 conn 2 data down perf data marker={marker_tag(marker(token))} peer={data_peer}\n")
        return control, data

    def test_rejects_launcher_nonworkspace_wrong_revision_and_wrong_data_peer(self):
        rows = [{"client_id": "workspace", "connection_state": "connected"}]
        for options in ({"peer": "pid:11", "data_peer": "pid:11"}, {"client": "observer"},
                        {"data_peer": "pid:11"}, {"revision": 25}, {"token": 18}):
            self.assertIsNone(attachment_proof("".join(self.wire_proof(**options)), rows, {"pid:10"}, 24, 17))
        control, data = self.wire_proof()
        self.assertIsNone(attachment_proof(control + "00 conn 2 data opened\n", rows, {"pid:10"}, 24, 17))
        self.assertIsNone(attachment_proof(control + data + "00 conn 2 data closed\n", rows, {"pid:10"}, 24, 17))
        inactive = [dict(rows[0], connection_state="disconnected")]
        self.assertIsNone(attachment_proof(control + data, inactive, {"pid:10"}, 24, 17))
        self.assertEqual(attachment_proof(control + data, rows, {"pid:10"}, 24, 17)["data_streams"], 1)

    def test_only_successful_data_handshake_and_fresh_stream_bytes_count(self):
        def frame(payload):
            return bytes([0x82, len(payload)]) + payload

        audit = WireAudit("pid:10")
        audit.data(b"HTTP/1.1 403 Rejected\r\n\r\n")
        self.assertFalse(audit.data(frame(marker(17))))
        audit = WireAudit("pid:10")
        audit.data(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
        self.assertTrue(audit.data(frame(b"\x81" + b"\0" * 31)))
        self.assertFalse(audit.data(frame(marker(17)[:8])))
        self.assertIn(marker_tag(marker(17)), audit.data(frame(marker(17)[8:]))[0])

    def test_certificate_rejection_requires_listener_alert(self):
        self.assertFalse(rejected_certificate("UnknownIssuer\n", 1))
        self.assertFalse(rejected_certificate("00 tls accepted\n00 tls rejected unknown CA\n", 1))
        self.assertFalse(rejected_certificate("00 tls rejected unknown CA\n", 0))
        self.assertTrue(rejected_certificate("00 tls rejected unknown CA\n", 1))

    def test_one_way_delay_uses_rtt_helper_and_records_acknowledgment(self):
        link = Link.__new__(Link)
        link.requested_delay = 1
        link.relay = Mock(tcp_port=30000, delay_ms=1)
        link.start()
        link.relay.delay.assert_called_once_with(2)
        self.assertEqual(link.delay, 1)
        link.relay.delay_ms = 0
        with self.assertRaisesRegex(PerfError, "apply the requested delay"):
            link.start()

    def test_incomplete_pair_or_failed_cleanup_invalidates_run(self):
        both = Counter({"baseline": 1, "candidate": 1})
        with self.assertRaisesRegex(PerfError, "incomplete"):
            validate_run(both, Counter({"baseline": 1}), clean=True)
        with self.assertRaisesRegex(PerfError, "teardown"):
            validate_run(both, both, clean=False)
        validate_run(both, both, clean=True)

    def test_twenty_panes_are_balanced_and_distinct(self):
        def visit(layout, depth=0):
            if isinstance(layout, int):
                return [(layout, depth)]
            a, b = (visit(layout["split"][part], depth + 1) for part in ("before", "after"))
            self.assertLessEqual(abs(len(a) - len(b)), 1)
            return a + b

        leaves = visit(balanced_layout(list(range(20))))
        self.assertEqual([i for i, _ in leaves], list(range(20)))
        self.assertEqual({d for _, d in leaves}, {4, 5})


class PerfIsolationTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="rex-perf-test-", dir=os.environ.get("TMPDIR", "/var/tmp"))
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)

    def lab(self, name, kind=PerfLab, *, root=None):
        if root is None:
            root = self.root
        # Match scratch_root's canonical path before the lab checks its parents.
        with patch("core.scratch_root", return_value=root.resolve() / "rex-lab"):
            return kind(name)

    def test_observed_command_runs_once_and_keeps_polling(self):
        lab = self.lab("command-proof", BenchLab)
        started = self.root / "started"
        command = [sys.executable, "-I", "-B", "-c",
                   "import sys,time; open(sys.argv[1],'a').write('1'); time.sleep(.1)", str(started)]
        observe = Mock()
        self.assertEqual(lab.rex_while_observing(command, observe).returncode, 0)
        self.assertGreater(observe.call_count, 1)
        self.assertEqual(started.read_text(), "1")

    def test_each_gui_role_is_preflighted_before_launch(self):
        modern = self.root / "modern"
        modern.write_bytes(b"\x7fELF\0REX_RUNTIME_DIR\0REX_TERM_BENCH_LOG\0")
        old = self.root / "old"
        old.write_bytes(b"\x7fELF\0REX_TERM_BENCH_LOG\0")
        for i, (gui, compare) in enumerate(((old, modern), (modern, old))):
            args = SimpleNamespace(rex=None, gui=gui, compare_gui=compare, tui=None, compare_tui=None, grid_bin=None,
                                   windows=1)
            with self.assertRaisesRegex(PerfError, "lab-local server discovery"):
                freeze_binaries(self.root / str(i), args)

    def test_frozen_executable_survives_source_replacement(self):
        source = self.root / "client"
        source.write_bytes(b"#!/bin/sh\nprintf first\n")
        args = SimpleNamespace(rex=None, gui=None, compare_gui=None, tui=source, compare_tui=source, grid_bin=None)
        freeze_binaries(self.root / "binaries", args)
        digest = file_hash(args.tui)
        source.write_bytes(b"#!/bin/sh\nprintf replaced\n")
        self.assertEqual(args.tui, args.compare_tui)
        self.assertEqual(file_hash(args.tui), digest)
        self.assertEqual(subprocess.check_output([args.tui]), b"first")

    def test_scene_needs_all_markers_in_one_completed_frame(self):
        trace = self.root / "scenes"
        trace.write_bytes(b"101 frame\n101 marker RXBENCH00000001\n102 frame\n102 marker RXBENCH00000002\n"
                          b"103 marker RXBENCH00000001\n103 marker RXBENCH00000002\n")
        events = Events(trace)
        self.assertEqual(events.painted_after([1, 2], 101), [101, 102])
        self.assertIsNone(scene_with_markers(events, [1, 2], 100))
        with trace.open("ab") as file:
            file.write(b"104 frame\n104 marker RXBENCH00000001\n104 marker RXBENCH00000002\n")
        self.assertEqual(scene_with_markers(events, [1, 2], 100), 104)

    def test_pty_stops_group_before_reaping_exited_leader_and_adopts_escapees(self):
        script = r'''
import os, signal, sys, time
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from core import group_running
from perf_process import adopt_orphans, reap_adopted
from tui import Pty
adopt_orphans()
state = Path(sys.argv[2])
program = """
import os, signal, sys, time
signal.signal(signal.SIGHUP, signal.SIG_IGN)
for escape in (False, True):
    if os.fork() == 0:
        if escape:
            os.setsid()
        open(sys.argv[1] + str(escape), 'w').write(str(os.getpid()))
        while True:
            time.sleep(1)
"""
pty = Pty([sys.executable, '-I', '-B', '-c', program, str(state)], os.environ, 80, 24, None, own_group=True)
try:
    end = time.monotonic() + 2
    while time.monotonic() < end:
        if pty.poll() == 0 and all(Path(str(state) + str(flag)).exists() for flag in (False, True)):
            break
        time.sleep(.01)
    assert pty.status == 0 and group_running(pty.pid)
    assert os.waitid(os.P_PID, pty.pid, os.WEXITED | os.WNOWAIT).si_status == 0
finally:
    try:
        pty.close()
        assert not group_running(pty.pid)
    finally:
        assert reap_adopted()
assert not Path('/proc', Path(str(state) + 'True').read_text()).exists()
'''
        run = subprocess.run([sys.executable, "-I", "-B", "-c", script, str(Path(__file__).resolve().parent),
                              str(self.root / "child-")], capture_output=True, text=True, timeout=15)
        self.assertEqual(run.returncode, 0, run.stderr)

    def test_proxied_launch_cannot_find_the_local_server(self):
        lab = self.lab("perf-proof")
        lab.make()
        link = Link.__new__(Link)
        link.relay, link.tls = object(), None
        env = lab.env()
        link.environment(env, lab.dir)
        runtime = Path(env["REX_RUNTIME_DIR"])
        self.assertNotEqual(runtime, lab.rex_run)
        self.assertEqual(list(runtime.iterdir()), [])

    def test_unix_socket_must_belong_to_the_selected_peer(self):
        root = self.enterContext(socket_directory("peer.sock", parent=self.root))
        path = root / "peer.sock"
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            listener.bind(str(path))
            listener.listen()
            validate_peer(path, os.getpid())
            with self.assertRaisesRegex(PerfError, "selected process"):
                validate_peer(path, os.getpid() + 1)

    def perf_args(self, lab):
        return parser().parse_args([lab.name, "perf", "--rex", sys.executable, "--api-revision", "27",
                                    "--gui", sys.executable, "--out", str(self.root / "report")])

    def test_namespace_rechecks_the_real_uid_scratch_identity(self):
        root = self.enterContext(socket_directory("rex-lab/perf-proof/rex-run/login-server.sock", parent=self.root))
        lab = self.lab("perf-proof", root=root)
        args = self.perf_args(lab)
        safe_paths(lab, args)
        real = scratch_identity(lab)
        safe_paths(lab, args, scratch=real)
        lock_root = lab.dir.parent / ".locks"
        lock_root.rename(lab.dir.parent / ".previous-locks")
        lock_root.mkdir(mode=0o700)
        with self.assertRaisesRegex(PerfError, "scratch directory changed"):
            safe_paths(lab, args, scratch=real)

    def test_overlong_real_lab_socket_is_rejected(self):
        target = self.root / "target"
        target.mkdir()
        alias = self.root / "alias"
        alias.symlink_to(target, target_is_directory=True)
        lab = self.lab("perf-proof", root=alias / ("é" * 54))
        with self.assertRaisesRegex(PerfError, "test socket path is too long"):
            safe_paths(lab, self.perf_args(lab))
