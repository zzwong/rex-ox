from contextlib import contextmanager
import json
import os
from pathlib import Path
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import Lab, is_installed_rex
from lab import TuiServerChecks, api_revision_env
from tui import Mirror, Pty, Script, host_modes
from tui_redraw import Trace

LAB = Path(__file__).with_name("lab.py")
DEBUG = LAB.parents[2] / "target" / "debug"
GRID = Path(os.environ.get("REX_LAB_GRID_BIN", DEBUG / "examples/lab_grid")).resolve()
TUI = Path(os.environ.get("REX_LAB_TUI_BIN", DEBUG / "rex-tui")).resolve()
SERVERS = os.environ.get("REX_LAB_TUI_MATRIX")
SNAPSHOT = os.environ.get("REX_LAB_TUI_REVIEW_SNAPSHOT")
STYLE_REX = os.environ.get("REX_LAB_TUI_STYLE_REX")


class RedrawTrace(unittest.TestCase):
    def test_split_hold_counts_only_after_the_closing_fence(self):
        trace = Trace()
        trace.read(b"startup\x1b[?20", 1)
        trace.read(b"26h\x1b[?25lpaint\x1b[?25h\x1b[?2026", 2)
        self.assertEqual(trace.frames, [])
        trace.read(b"l", 3)
        self.assertEqual(trace.frames, [{"end_byte": len(trace.raw), "read_ns": 3, "sync": True}])
        self.assertFalse(trace.sync)

    def test_does_not_count_startup_show_or_teardown_as_a_frame(self):
        trace = Trace()
        trace.read(b"\x1b[?25h\x1b[?25lfirst\x1b[?25h\x1b[?25lsecond\x1b[?25h", 1)
        trace.read(b"\x1b[?2026l\x1b[?25h", 2)
        self.assertEqual(len(trace.frames), 2)
        self.assertTrue(all(frame["read_ns"] == 1 and not frame["sync"] for frame in trace.frames))


def scratch_dir(test):
    root = Path(os.environ.get("TMPDIR", "/var/tmp")).resolve()
    if not root.is_relative_to("/var/tmp"):
        root = Path("/var/tmp")
    tmp = tempfile.TemporaryDirectory(prefix="rex-ox-pty-", dir=root)
    test.addCleanup(tmp.cleanup)
    return Path(tmp.name)


class TuiCommand(unittest.TestCase):
    def setUp(self):
        self.root = scratch_dir(self)
        self.env = dict(os.environ, TMPDIR=str(self.root))
        self.lab = self.root / "rex-lab" / "fixture"
        sock = self.lab / "rex-run" / "server.sock"
        sock.parent.mkdir(parents=True)
        sock.touch()  # A synthetic child will not connect to it.

    def run_tui(self, program, *tokens, options=()):
        child = self.root / "child"
        child.write_text(f"#!{sys.executable}\n{program}\n")
        child.chmod(0o700)
        return subprocess.run([sys.executable, "-I", str(LAB), "fixture", "tui", "--bin", str(child),
                               *options, *tokens], env=self.env, capture_output=True, text=True, timeout=25)

    def test_child_failure_fails_the_command(self):
        run = self.run_tui("raise SystemExit(7)")
        self.assert_failed(run, "the program exited with 7; expected 0")
        self.assertEqual(run.returncode, 7, run.stdout)
        run = self.run_tui("raise SystemExit(7)", "wait-exit:7")
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)

    def result(self):
        return json.loads((self.lab / "tui.result.json").read_text())

    def assert_failed(self, run, check):
        self.assertNotEqual(run.returncode, 0, run.stdout)
        self.assertIn(check, run.stdout)
        self.assertFalse(self.result()["ok"])

    def test_timeout_stops_the_script_and_redacts_output(self):
        run = self.run_tui("import os, time; os.write(1, b'SYNTHETIC-SECRET'); time.sleep(60)",
                           "wait:NEVER", "bytes:ff", options=("--timeout", "0.3", "--seed", "773"))
        self.assert_failed(run, "step 1 failed")
        self.assertGreater(self.result()["output_bytes"], 0)
        self.assertEqual(self.result()["input_bytes"], 0)
        self.assertEqual(self.result()["seed"], 773)
        self.assertNotIn("SYNTHETIC-SECRET", (self.lab / "tui.txt").read_text())
        self.assertFalse((self.lab / "tui.raw").exists())

    def test_raw_high_bytes_and_signal_reach_the_owned_child(self):
        run = self.run_tui("""import os, signal, tty
# Keep SIGUSR1 pending if it arrives before the child starts waiting.
signals = {signal.SIGUSR1}
signal.pthread_sigmask(signal.SIG_BLOCK, signals)
tty.setraw(0)
os.write(1, b'READY')
data = b''
while len(data) < 3:
    data += os.read(0, 3 - len(data))
assert data == bytes.fromhex('0080ff'), data
os.write(1, b'BYTES')
signal.sigwait(signals)
os.write(1, b'SIGNAL')
""", "wait:READY", "bytes:00 80 ff", "wait:BYTES", "signal:STOP", "pause:0.05", "signal:CONT",
                           "signal:USR1", "wait:SIGNAL", options=("--timeout", "1"))
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(self.result()["input_bytes"], 3)
        self.assertFalse(self.result()["termios_restored"])

    def test_blocked_write_has_a_deadline(self):
        paste = self.root / "paste"
        paste.write_bytes(b"x" * (2 * 1024 * 1024))
        run = self.run_tui("import os, tty, time; tty.setraw(0); os.write(1, b'READY'); time.sleep(60)",
                           "wait:READY", "rate:1000", f"paste:{paste}", options=("--timeout", "0.4"))
        self.assert_failed(run, "did not accept input in time")
        self.assertGreater(self.result()["input_bytes"], 0)
        self.assertLess(self.result()["input_bytes"], paste.stat().st_size)

    def test_read_rate_limits_bytes_without_blocking_the_deadline(self):
        run = self.run_tui("import os; os.write(1, b'x' * (512 * 1024) + b'END')", "rate:1000", "wait:END",
                           options=("--timeout", "0.3"))
        self.assert_failed(run, "step 2 failed")
        self.assertIn(self.result()["output_bytes"], range(1, 501))

    def test_counts_more_than_the_bounded_tail(self):
        run = self.run_tui("import os; os.write(1, b'x' * (1024 * 1024))")
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(self.result()["output_bytes"], 1024 * 1024)
        self.assertEqual((self.lab / "tui.raw").stat().st_size, self.result()["retained_bytes"])
        self.assertLess(self.result()["retained_bytes"], self.result()["output_bytes"])
        run = self.run_tui("print('SYNTHETIC-SECRET')", options=("--no-capture",))
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(list(self.lab.glob("tui.*")), [self.lab / "tui.result.json"])

    def test_wrong_input_target_fails_despite_the_right_text(self):
        sid = "session:00000000-0000-0000-0000-000000000001"
        wid = "window:00000000-0000-0000-0000-000000000002"
        right = "block:00000000-0000-0000-0000-000000000003"
        wrong = "block:00000000-0000-0000-0000-000000000004"
        view = {"session_id": sid, "active_window_id": wid, "windows": [
            {"window_id": wid, "focused_block_id": wrong, "layers": [{"blocks": [
                {"block_id": right}, {"block_id": wrong}]}]}]}
        rex = self.root / "rex"
        rex.write_text(f"#!{sys.executable}\nimport json, sys\n"
                       f"if 'list' in sys.argv: print(json.dumps({view!r}))\n"
                       f"else: print(json.dumps({{'content': 'RIGHT-TEXT' if {wrong!r} in sys.argv else ''}}))\n")
        rex.chmod(0o700)
        (self.lab / "lab.json").write_text(json.dumps({"procs": {}, "rex": str(rex)}))
        run = self.run_tui("print('RIGHT-TEXT')", "wait:RIGHT-TEXT", f"wait-target:{sid},{wid},{right}",
                           options=("--timeout", "0.4"))
        self.assert_failed(run, "step 2 failed")
        run = self.run_tui("print('RIGHT-TEXT')", f"wait-capture:{sid},{wid},{wrong}=RIGHT-TEXT",
                           f"wait-capture:{sid},{wid},{right}=RIGHT-TEXT", options=("--timeout", "0.4"))
        self.assert_failed(run, "step 2 failed")

    def run_with_grid(self, program, *tokens, options=()):
        if not GRID.is_file() and "REX_LAB_GRID_BIN" not in os.environ:
            self.skipTest("build the lab_grid example to run outer-grid checks")
        return self.run_tui(program, *tokens, options=("--grid-bin", str(GRID), "--size", "24x6", "--timeout", "1",
                                                       *options))

    def test_overwritten_marker_cannot_pass(self):
        run = self.run_with_grid("import os; os.write(1, b'OLD-MARKER\\r\\x1b[2KNEW-MARKER')", "wait-grid:NEW-MARKER",
                                 "wait-grid-absent:OLD-MARKER", "wait-grid:OLD-MARKER", options=("--synthetic",))
        self.assert_failed(run, "step 3 failed")
        self.assertIn("OLD-MARKER", (self.lab / "tui.txt").read_text())
        self.assertFalse((self.lab / "tui.raw").exists())
        last = json.loads((self.lab / "tui.last-grid.json").read_text())
        self.assertEqual("".join(last["cells"][0]).strip(), "NEW-MARKER")

    def test_result_and_prompt_cleared_in_same_write_cannot_pass(self):
        program = r"""import os, tty
tty.setraw(0)
os.write(1, b'READY')
os.read(0, 1)
os.write(1, b'\rTUI-12345678\r\nNEXT-12345678$' + ERASE)
"""
        rows = r"wait-grid-lines:TUI-12345678\nNEXT-12345678$"
        run = self.run_with_grid(program.replace("ERASE", "b''"), "wait-grid:READY", "text:x", rows)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        run = self.run_with_grid(program.replace("ERASE", r"b'\x1b[2J\x1b[H'"),
                                 "wait-grid:READY", "text:x", rows, options=("--synthetic",))
        self.assert_failed(run, "step 3 failed")
        self.assertIn("TUI-12345678\nNEXT-12345678$", (self.lab / "tui.txt").read_text())

    def test_grid_lines_require_contrast_in_both_rows(self):
        rgb_black = b"\x1b[38;2;0;0;0;48;2;0;0;0m"
        palette_black = b"\x1b[30;40m"
        rows = r"wait-grid-lines:TUI-12345678\nNEXT-12345678$"
        for result, digits, prompt in [(b"", b"", b""), (rgb_black, rgb_black, palette_black),
                                       (b"", rgb_black, b""), (b"", b"", palette_black)]:
            with self.subTest(result=result, digits=digits, prompt=prompt):
                output = (b"\x1b[?25l" + result + b"TUI-" + digits + b"12345678\x1b[0m\r\n"
                          + prompt + b"NEXT-12345678$")
                run = self.run_with_grid(f"import os; os.write(1, {output!r})", "wait-grid:TUI-12345678",
                                         rows, options=("--synthetic",))
                if digits or prompt:
                    self.assert_failed(run, "step 2 failed")
                else:
                    self.assertEqual(run.returncode, 0, run.stdout + run.stderr)

    def test_correct_text_cannot_hide_a_wrong_cursor(self):
        run = self.run_with_grid("import os; os.write(1, b'MARKER\\x1b[3;4H')", "wait-cell:0,0:MARKER", "wait-cursor:3,2",
                                 "wait-cursor:4,2")
        self.assert_failed(run, "step 3 failed")

    def test_host_resize_and_mode_restore(self):
        run = self.run_with_grid("""import os, termios, tty
before = termios.tcgetattr(0)
tty.setraw(0)
os.write(1, b'\\x1b[?1049h\\x1b[?2004hREADY')
os.read(0, 1)
cols, rows = os.get_terminal_size(0)
os.write(1, f'\\x1b[{rows};{cols}H#'.encode() + b'\\x1b[5;6H')
os.read(0, 1)
os.write(1, b'\\x1b[?2004l\\x1b[?1049l')
termios.tcsetattr(0, termios.TCSANOW, before)
""", "wait-grid:READY", "resize:32x8", "text:x", "wait-cell:31,7:#", "wait-cursor:5,4", "text:x", "restored",
                                 options=("--no-capture",))
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertTrue(self.result()["termios_restored"])
        self.assertEqual(self.result()["final_modes"], self.result()["initial_modes"])
        self.assertEqual(list(self.lab.glob("tui.*")), [self.lab / "tui.result.json"])

    def test_leaked_modes_fail_even_with_clean_exit(self):
        run = self.run_with_grid("import os; os.write(1, b'\\x1b[?1049h\\x1b[?2004h')", "restored")
        self.assert_failed(run, "did not restore the host modes")
        self.assertTrue(self.result()["termios_restored"])

    def test_startup_replies_are_framed_and_ordered(self):
        program = r"""import os, tty

def read(n):
    data = b''
    while len(data) < n:
        data += os.read(0, n - len(data))
    return data

tty.setraw(0)
os.write(1, b'\x1b]0;title looking like [c\x07\x1b[')
os.write(1, b'?u\x1b]10;?\x1b\\\x1b[c')
reply = b''
while not reply.endswith(b'\x1b[?62;22c'):
    reply += read(1)
assert reply.startswith(b'\x1b[?0u') == KITTY
assert (b'\x1b]10;rgb:' in reply) == COLOR
os.write(1, b'READY')
assert read(3) == b'\x1b[I'
"""
        for profile in ("legacy", "color", "kitty"):
            with self.subTest(profile=profile):
                run = self.run_with_grid(program.replace("KITTY", str(profile == "kitty")).replace(
                    "COLOR", str(profile != "legacy")), "wait-grid:READY", "focus:in", options=("--host", profile))
                self.assertEqual(run.returncode, 0, run.stdout + run.stderr)


class TuiLab(unittest.TestCase):
    name = "lc"

    def setUp(self):
        self.root = scratch_dir(self)
        self.env = dict(os.environ, TMPDIR=str(self.root))
        self.addCleanup(self.stop)

    @property
    def lab_dir(self):
        return self.root / "rex-lab" / self.name

    def lab(self, *args, timeout=35, **kw):
        result = subprocess.run([sys.executable, "-I", "-B", str(LAB), self.name, *map(str, args)], env=self.env,
                                timeout=timeout, capture_output=True, text=True, **kw)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result.stdout

    def stop(self):
        if (self.lab_dir / "lab.json").exists():
            self.assertIn("nothing left running", self.lab("down"))
            self.assertIn("nothing left running", self.lab("check"))

    def start(self, build):
        self.lab("server", "start", "--rex", Path(SERVERS) / f"0.1.0-{build}/rex")

    def target(self, label, window=None):
        view = json.loads(self.lab("rex", "window", "list", "-s", label, "--json"))
        if window is None:
            win = next(w for w in view["windows"] if w["window_id"] == view["active_window_id"])
        else:
            win = next(w for w in view["windows"] if w["label"] == window)
        return ",".join((view["session_id"], win["window_id"], win["focused_block_id"]))


@unittest.skipUnless(SERVERS, "set REX_LAB_TUI_MATRIX to run with private pinned servers")
class TuiLifecycle(TuiLab):
    def run_fixture(self, rev, *tokens, relay=False, subset=False):
        name = f"r{rev}" + ("-headless" if subset else "")
        folder = self.lab_dir
        evidence = os.environ.get("REX_LAB_TUI_EVIDENCE")
        try:
            self.lab("tui", "--bin", TUI, "--grid-bin", GRID, "--host", "kitty", "--session", "alpha",
                     "--api-revision", rev, "--size", "76x16", "--seed", "773", "--timeout", "5", "--out", name,
                     "--synthetic", *(["--relay"] if relay else []), *tokens)
        finally:
            if evidence:
                dest = Path(evidence)
                dest.mkdir(parents=True, exist_ok=True)
                for artifact in sorted(folder.glob(f"{name}.*")):
                    if artifact.suffix == ".json":
                        shutil.copyfile(artifact, dest / artifact.name)
                if relay:
                    shutil.copyfile(folder / "logs/relay.log", dest / f"{name}.relay.log")

    def lifecycle(self, build, rev):
        self.start(build)
        self.lab("session", "alpha")
        self.lab("session", "beta")
        self.lab("relay", "start", "--audit-resume")
        alpha, beta = self.target("alpha"), self.target("beta")
        beta_window = beta.rsplit(",", 1)[0]
        inventory = json.loads(self.lab("rex", "session", "list", "--json"))
        beta_slot = next(i for i, s in enumerate(inventory["sessions"], 1) if s["label"] == "beta")
        self.run_fixture(
            rev, "wait-grid:lab$", f"wait-target:{alpha}",
            r"text:printf '\\033[2J\\033[HALPHA-%s\\n' ATTACHED\r", "wait-cell:0,0:ALPHA-ATTACHED",
            "wait-cursor:5,1", f"wait-capture:{alpha}=ALPHA-ATTACHED", "grid:attach",
            "bytes:1d73", "wait-grid:enter switch", "grid:picker", f"text:{beta_slot}", "wait-cell:0,15: beta",
            f"wait-target:{beta}", "wait-grid:lab$", r"text:printf '\\033[2J\\033[HLEFT-%s\\n' READY\r",
            "wait-cell:0,0:LEFT-READY", "wait-cursor:5,1", "grid:before-split",
            "bytes:1d25", f"wait-split:right={beta}", "wait-grid:│", "wait-cell:0,0:LEFT-READY", "wait-grid:lab$",
            r"text:printf '\\033[2J\\033[HRIGHT-%s\\n' READY\r", "wait-cell:39,0:RIGHT-READY", "wait-cursor:44,1",
            f"wait-capture:{beta_window},$right=RIGHT-READY", f"wait-target:{beta_window},$right", "grid:split",
            "bytes:1d5b", "wait-cell:0,15: COPY", "wait-cursor:hidden", "grid:copy",
            "key:esc", "wait-grid:^] ? help", "relay-drop:session.focus_next_pane", "bytes:1d6f",
            "wait-relay:cut", "wait-relay:open", f"wait-target:{beta}", "wait-cursor:5,1",
            r"text:printf '\\033[2J\\033[HBACK-%s\\n' READY\r", "wait-cell:0,0:BACK-READY",
            f"wait-capture:{beta}=BACK-READY", "grid:back", "resize:72x15", "wait-cell:0,14: beta", "grid:resized",
            "detach", "wait-bytes:1b5b3c75", "restored", f"wait-session:{alpha.split(',')[0]}",
            f"wait-session:{beta.split(',')[0]}", relay=True)
        evidence = os.environ.get("REX_LAB_TUI_EVIDENCE")
        if evidence:
            view = json.loads(self.lab("rex", "window", "list", "-s", "beta", "--json"))
            win = next(w for w in view["windows"] if w["window_id"] == view["active_window_id"])
            ids = {"initial_alpha": alpha.split(","), "initial_beta": beta.split(","),
                   "final_beta_focus": win["focused_block_id"],
                   "final_beta_blocks": [b["block_id"] for layer in win["layers"] for b in layer["blocks"]]}
            (Path(evidence) / f"r{rev}.targets.json").write_text(json.dumps(ids, indent=2) + "\n")

    def headless_subset(self, build, rev):
        self.start(build)
        self.lab("session", "alpha")
        alpha = self.target("alpha")
        self.run_fixture(rev, "wait-grid:lab$", f"wait-target:{alpha}", "focus:in", r"text:printf 'HEADLESS-%s\\n' OK\r",
                         "wait-grid:HEADLESS-OK", f"wait-capture:{alpha}=HEADLESS-OK", "grid:headless",
                         "detach", "restored", f"wait-session:{alpha.split(',')[0]}", subset=True)

    def test_r20(self):
        self.lifecycle("snapshot.2683", 20)

    def test_r24(self):
        self.lifecycle("preview.25", 24)

    def test_r25(self):
        self.lifecycle("snapshot.2683", 25)

    def test_r27(self):
        self.lifecycle("snapshot.2742", 27)

    def test_floor_headless(self):
        self.headless_subset("snapshot.2683", 20)

    def test_current_headless(self):
        self.headless_subset("snapshot.2742", 27)


@unittest.skipUnless(SERVERS, "set REX_LAB_TUI_MATRIX to run with private pinned servers")
class TuiHostRestoration(TuiLab):
    name = "host-restoration"

    def set_up_terminal(self, build, rev):
        if SNAPSHOT and build.startswith("snapshot."):
            self.lab("server", "start", "--rex", Path(SNAPSHOT).resolve())
        else:
            self.start(build)
        self.lab("session", "alpha")
        self.lab("relay", "start", "--audit-resume")
        with patch.dict(os.environ, {"TMPDIR": str(self.root)}):
            lab = Lab(self.name)
        env = lab.env(TERM="xterm-256color", **api_revision_env(rev))
        launcher = self.root / "host"
        launcher.write_text("#!/bin/sh\nulimit -c 0\nprintf '%s\\n' 'host$ rex-tui alpha'\n"
                            'case "${1}" in stdin) shift; exec </dev/null;; stdout) shift; exec >/dev/null;; esac\n'
                            f'exec {shlex.quote(str(TUI))} "$@"\n')
        launcher.chmod(0o700)
        self.argv = [str(launcher), "-S", str(lab.relay_sock), "alpha"]
        self.env_tui = env
        self.checks = TuiServerChecks(lab, env, True)

    def exercise(self, scenario, redirect=None, profile="kitty"):
        mirror = Mirror(GRID, self.env_tui, profile, 76, 14)
        try:
            initial = host_modes(mirror.call(b"grid", time.monotonic() + 5))
            argv = self.argv if redirect is None else [self.argv[0], redirect, *self.argv[1:]]
            pty = Pty(argv, self.env_tui, 76, 14, mirror)
            try:
                script = Script(pty, legacy=False, server=self.checks, capture=True)
                script.initial_modes = initial

                def steps(*tokens):
                    for token in tokens:
                        kind, _, arg = token.partition(":")
                        try:
                            script.execute(kind, arg, time.monotonic() + 5)
                        except Exception as error:
                            error.add_note(token)
                            raise

                scenario(steps)
                return script.grids, bytes(pty.tail)
            finally:
                pty.close()
        finally:
            mirror.close()

    def save_grids(self, rev, grids):
        if evidence := os.environ.get("REX_LAB_TUI_EVIDENCE"):
            dest = Path(evidence)
            dest.mkdir(parents=True, exist_ok=True)
            for name, grid in grids.items():
                (dest / f"restore-r{rev}-{name}.json").write_text(json.dumps(grid, ensure_ascii=False))

    def restoration(self, build, rev):
        self.set_up_terminal(build, rev)
        before = self.target("alpha")
        session = before.split(",")[0]
        self.lab("rex", "send", "-s", session, r"printf 'PANE-%s\n' READY" + "\r")

        def suspend_resume(steps):
            steps("wait-grid:PANE-READY", f"wait-target:{before}", "grid:attached",
                  "signal:TSTP", "suspended", "wait-cell:0,0:host$ rex-tui alpha", "grid:suspended")
            # Change the live session while the client is stopped. A redraw of
            # the old frame cannot show this window or its new pane contents.
            self.lab("rex", "window", "new", "-s", session, "Resumed", "--focus=true")
            after = self.target("alpha")
            self.assertNotEqual(before, after)
            self.lab("rex", "send", "-s", session, r"printf 'PANE-%s\n' UPDATED" + "\r")
            steps(f"wait-capture:{after}=PANE-UPDATED", "resize:72x13")
            self.lab("relay", "delay", "500", "--only", "control")
            steps("signal:CONT", "wait-grid:PANE-UPDATED")
            self.lab("relay", "clear")
            steps("wait-grid:Resumed", "wait-cell:0,12: alpha", f"wait-target:{after}", "grid:resumed",
                  r"text:printf 'AFTER-%s\\n' INPUT\r", f"wait-capture:{after}=AFTER-INPUT",
                  "detach", "restored", f"wait-session:{session}", "grid:detached")

        grids, raw = self.exercise(suspend_resume)
        self.assert_transitions(raw, cycles=2)
        attached, resumed = raw.split(b"\x1b[?u")[1:]
        self.assertIn(b"PANE-READY", attached)
        self.assertFalse(b"PANE-READY" in resumed, "resume painted the old pane before getting the new view")
        self.save_grids(rev, grids)

        signals = (signal.SIGTERM, signal.SIGHUP, signal.SIGINT, signal.SIGQUIT) if rev == 27 else (signal.SIGTERM,)
        for sig in signals:
            with self.subTest(signal=sig.name):
                grids, raw = self.exercise(lambda steps: steps(
                    "wait-grid:PANE-UPDATED", f"signal:{sig.name}", f"wait-exit:{-sig}", "restored",
                    f"wait-session:{session}", "grid:terminated"))
                self.assert_transitions(raw, cycles=1)
                if sig == signal.SIGTERM:
                    self.save_grids(rev, grids)

        wire = (self.lab_dir / "logs/relay.log").read_text()
        self.assertIn(f"down welcome r{rev}\n", wire)

    def assert_transitions(self, raw, *, cycles):
        negotiating = raw.split(b"\x1b[?u")
        self.assertEqual(len(negotiating), cycles + 1)
        for attempt in negotiating[1:]:
            for start, end in ((b"\x1b[?1049h", b"\x1b[?1049l"), (b"\x1b[?2004h", b"\x1b[?2004l"),
                               (b"\x1b[?1003h", b"\x1b[?1003l"), (b"\x1b[?1004h", b"\x1b[?1004l"),
                               (b"\x1b[?2031h", b"\x1b[?2031l"), (b"\x1b[>31u", b"\x1b[<u")):
                self.assertEqual(attempt.count(start), 1)
                self.assertEqual(attempt.count(end), 1)
                self.assertLess(attempt.index(start), attempt.index(end))

    def test_r20(self):
        self.restoration("snapshot.2683", 20)

    def test_r24(self):
        self.restoration("preview.25", 24)

    def test_r25(self):
        self.restoration("snapshot.2683", 25)

    def test_r27(self):
        self.restoration("snapshot.2742", 27)

    def test_redirected_descriptors(self):
        self.set_up_terminal("preview.25", 24)
        for stream in ("stdin", "stdout"):
            with self.subTest(stream=stream):
                _, raw = self.exercise(lambda steps: steps(
                    f"wait:{stream} is not a terminal", "wait-exit:1", "restored"), redirect=stream)
                self.assertNotIn(b"\x1b[?u", raw)
                self.assertNotIn(b"\x1b[?1049h", raw)

    def test_synchronized_output_is_restored_and_renegotiated(self):
        self.set_up_terminal("snapshot.2742", 27)
        _, raw = self.exercise(lambda steps: steps(
            "wait-grid:lab$", "signal:TSTP", "suspended", "signal:CONT", "wait-grid:lab$",
            "signal:TERM", "wait-exit:-15", "restored"), profile="sync")
        cycles = raw.split(b"\x1b[?2026$p")
        self.assertEqual(len(cycles), 3)
        for cycle in cycles[1:]:
            framed = cycle.count(b"\x1b[?2026h")
            self.assertGreater(framed, 0)
            self.assertEqual(cycle.count(b"\x1b[?2026l"), framed + 1)
            self.assertLess(cycle.rindex(b"\x1b[?2026l"), cycle.index(b"\x1b[?1049l"))


@unittest.skipUnless(SERVERS, "set REX_LAB_TUI_MATRIX to run with private pinned servers")
class TuiStartupInput(TuiLab):
    name = "startup-input"
    da = b"\x1b[?1;2c"
    query = b"\x1b]11;?\x1b\\"
    background = b"\x1b]11;rgb:2525/2929/3232\x1b\\"
    old_background = b"\x1b]11;rgb:3333/4444/5555\x1b\\"

    @contextmanager
    def screen_pty(self, *, probe=False, hold_theme=False):
        self.lab("server", "start", "--rex", Path(SERVERS) / "1.0.1/rex")
        log = self.lab_dir / "pane-input"
        pane = r"""import os, select, sys, time, tty

tty.setraw(0)
with open(sys.argv[1], 'ab', buffering=0) as log:
    os.write(1, b'PANE-READY')
    while True:
        data = os.read(0, 4096)
        if sys.argv[2] == 'True' and data.endswith(b'z'):
            # Query independently of the key's ordering against set_theme.
            # Keep the latest answer, or none if Rex didn't have a background.
            answer = b''
            for _ in range(5):
                os.write(1, b'\x1b]11;?\x1b\\')
                end = time.monotonic() + 0.08
                reply = b''
                while select.select([0], [], [], max(0, end - time.monotonic()))[0]:
                    reply += os.read(0, 4096)
                if reply:
                    answer = reply
            log.write((data + answer).hex().encode() + b'\n')
        else:
            log.write(data)
"""
        self.lab("session", "alpha", "--", sys.executable, "-I", "-c", pane, log, probe)
        self.lab("relay", "start", "--audit-resume")
        audit = self.lab_dir / "logs/relay.log"
        if hold_theme:
            self.lab("relay", "hold", "block.method", "3000")
        with patch.dict(os.environ, {"TMPDIR": str(self.root)}):
            lab = Lab(self.name)
        pty = Pty([str(TUI), "-S", str(lab.relay_sock), "alpha"], lab.env(TERM="screen"), 76, 14, None)
        try:
            if hold_theme:
                pty.wait(lambda _: "'method': 'block.method'" in audit.read_text(), time.monotonic() + 5)
            yield pty, log, audit
            deadline = time.monotonic() + 5
            pty.send(b"\x1dd", deadline)
            pty.expect_exit(0, deadline)
        finally:
            pty.close()
        self.assertEqual(pty.after, pty.before)
        self.assertIn("down welcome r30\n", audit.read_text())

    def wait_startup_query(self, pty, deadline):
        pty.wait(lambda _: b"\x1b[c" in pty.tail, deadline)
        return time.monotonic()

    def wait_paint(self, pty, deadline):
        pty.wait(lambda _: b"PANE-READY" in pty.tail, deadline)

    def resume(self, pty, deadline):
        pty.signal(signal.SIGTSTP)
        pty.wait(lambda _: pty.stopped(), deadline)
        pty.tail.clear()
        pty.signal(signal.SIGCONT)

    def assert_pane_color(self, pty, log, cycle, expected, deadline):
        pty.wait(lambda _: log.exists() and log.read_bytes().count(b"\n") > cycle, deadline)
        actual = bytes.fromhex(log.read_text().splitlines()[cycle])
        self.assertEqual(actual.replace(b"\x07", b"\x1b\\"), b"z" + expected)

    def background_cycles(self, timings):
        with self.screen_pty(probe=True) as (pty, log, _):
            for cycle, timing in enumerate(timings):
                deadline = time.monotonic() + 5
                sent = self.wait_startup_query(pty, deadline)
                expected = self.background
                if timing == "early":
                    expected = self.old_background
                    pty.send(expected + self.da, deadline)
                    self.wait_paint(pty, deadline)
                    pty.send(b"z", deadline)
                else:
                    pty.send(self.da, deadline)
                    self.wait_paint(pty, sent + 0.6)
                    if timing == "expired":
                        pty.settle(max(0, sent + 1.05 - time.monotonic()), deadline)
                        expected = self.old_background if cycle else b""
                    pty.send(self.background + b"z", deadline)
                with self.subTest(cycle=cycle, timing=timing):
                    self.assert_pane_color(pty, log, cycle, expected, deadline)
                if cycle == 0:
                    self.resume(pty, deadline)

    def test_background_after_first_attach_paint(self):
        self.background_cycles(("late", "early"))

    def test_background_after_first_resume_paint(self):
        self.background_cycles(("early", "late"))

    def test_background_after_the_startup_deadline_is_ignored(self):
        self.background_cycles(("early", "expired"))

    def interrupted_background(self, tail, expected):
        with self.screen_pty() as (pty, log, _):
            deadline = time.monotonic() + 5
            sent = self.wait_startup_query(pty, deadline)
            pty.send(self.da, deadline)
            self.wait_paint(pty, deadline)
            pty.settle(max(0, sent + 0.85 - time.monotonic()), deadline)
            pty.send(b"\x1b]11;rgb:2525/29", deadline)
            pty.settle(0.015, deadline)
            pty.send(tail, deadline)
            pty.wait(lambda _: log.read_bytes().endswith(b"z"), deadline)
            self.assertEqual(log.read_bytes(), expected)

    def test_interrupted_background_keeps_paste_framing(self):
        self.interrupted_background(b"\x1b[I\x1b]52;c;YQ==\x07\x1b[200~PASTE\x1b[201~z", b"PASTEz")

    def test_malformed_background_is_not_pane_input(self):
        self.interrupted_background(b"x/3232\x07z", b"z")

    def test_focus_on_resume_keeps_its_refresh_query(self):
        with self.screen_pty(probe=True) as (pty, log, _):
            deadline = time.monotonic() + 5
            sent = self.wait_startup_query(pty, deadline)
            pty.send(self.old_background + self.da, deadline)
            self.wait_paint(pty, deadline)
            pty.settle(max(0, sent + 1.05 - time.monotonic()), deadline)
            self.resume(pty, deadline)
            sent = self.wait_startup_query(pty, deadline)
            pty.send(self.da, deadline)
            self.wait_paint(pty, deadline)
            pty.send(b"\x1b[O\x1b[I", deadline)
            pty.wait(lambda _: pty.tail.count(self.query) == 2, sent + 0.85)
            pty.send(self.background + self.da + b"z", deadline)
            self.assert_pane_color(pty, log, 0, self.background, deadline)

    def scheme_refresh_then_background(self, refresh):
        with self.screen_pty(probe=True) as (pty, log, _):
            deadline = time.monotonic() + 5
            sent = self.wait_startup_query(pty, deadline)
            pty.send(self.da, deadline)
            self.wait_paint(pty, deadline)
            pty.send(b"\x1b[?997;1n", deadline)
            pty.wait(lambda _: pty.tail.count(self.query) == 2, sent + 0.85)
            pty.send(refresh + self.da + self.background + b"z", deadline)
            self.assert_pane_color(pty, log, 0, refresh or self.background, deadline)

    def test_scheme_refresh_with_a_background_takes_priority(self):
        self.scheme_refresh_then_background(self.old_background)

    def test_background_after_an_empty_scheme_refresh(self):
        self.scheme_refresh_then_background(b"")

    def test_split_utf8_during_held_resume_view(self):
        with self.screen_pty() as (pty, log, audit):
            deadline = time.monotonic() + 5
            self.wait_startup_query(pty, deadline)
            pty.send(self.da, deadline)
            self.wait_paint(pty, deadline)
            self.lab("relay", "hold", "session.view", "1550")
            self.resume(pty, deadline)
            self.wait_startup_query(pty, deadline)
            pty.send(self.da, deadline)
            pty.wait(lambda _: "holding the reply to session.view for 1550 ms" in audit.read_text(), deadline)
            pty.send(b"\xc3", deadline)
            pty.settle(0.220, deadline)
            pty.send(b"\xa9Z", deadline)
            pty.settle(0.100, deadline)
            self.assertNotIn("released the held reply", audit.read_text())
            self.assertNotIn(b"PANE-READY", pty.tail)
            self.assertEqual(log.read_bytes(), b"")
            self.wait_paint(pty, deadline)
            pty.wait(lambda _: log.read_bytes().endswith(b"Z"), deadline)
            self.assertEqual(log.read_bytes(), b"\xc3\xa9Z")

    def test_alt_bracket_typing_on_attach_and_resume(self):
        with self.screen_pty() as (pty, log, _):
            for cycle in (1, 2):
                deadline = time.monotonic() + 5
                sent = self.wait_startup_query(pty, deadline)
                pty.send(self.background + self.da, deadline)
                self.wait_paint(pty, deadline)
                pty.send(b"\x1b]", deadline)
                pty.settle(0.040, deadline)
                pty.send(b"11;", deadline)
                pty.settle(max(0, sent + 1.25 - time.monotonic()), deadline)
                pty.send(b"hello\r", deadline)
                pty.wait(lambda _: log.read_bytes().count(b"\r") == cycle, deadline)
                self.assertEqual(log.read_bytes(), b"\x1b]11;hello\r" * cycle)
                if cycle == 1:
                    self.resume(pty, deadline)

    def test_typing_after_a_partial_background_reply(self):
        with self.screen_pty() as (pty, log, _):
            deadline = time.monotonic() + 5
            sent = self.wait_startup_query(pty, deadline)
            pty.send(self.da, deadline)
            self.wait_paint(pty, deadline)
            partial = b"\x1b]11;rgb:2525/292"
            pty.send(partial, deadline)
            pty.settle(max(0, sent + 1.07 - time.monotonic()), deadline)
            pty.send(b"hello\rR", deadline)
            pty.wait(lambda _: log.read_bytes().endswith(b"R"), deadline)
            self.assertEqual(log.read_bytes(), partial + b"hello\rR")

    def test_detach_preserves_keys_with_theme_reply_held(self):
        with self.screen_pty(hold_theme=True) as (pty, log, audit):
            deadline = time.monotonic() + 5
            self.wait_startup_query(pty, deadline)
            pty.send(self.background + self.da, deadline)
            self.wait_paint(pty, deadline)
            held = "holding the reply to block.method for 3000 ms"
            pty.wait(lambda _: held in audit.read_text(), deadline)
            before_hold = audit.read_text().split(held)[0].splitlines()[-2]
            self.assertIn("request block.method/set_theme", before_hold)
            pty.send(b"hello\r", deadline)
            pty.settle(0.250, deadline)
        self.assertNotIn("released the held reply", audit.read_text())
        self.assertEqual(log.read_bytes(), b"hello\r")

    def exercise_typeahead(self, *, late_background=False, pause_sensitive=False, handoff_frame=None):
        self.lab("server", "start", "--rex", Path(SERVERS) / "1.0.1/rex")
        received = self.lab_dir / "pane-input"
        pane = """import os, sys, tty
from pathlib import Path

tty.setraw(0)
os.write(1, b'PANE-READY')
with Path(sys.argv[1]).open('ab', buffering=0) as log:
    while True:
        log.write(os.read(0, 4096))
"""
        self.lab("session", "alpha", "--", sys.executable, "-I", "-c", pane, received)
        self.lab("relay", "start", "--audit-resume")
        with patch.dict(os.environ, {"TMPDIR": str(self.root)}):
            lab = Lab(self.name)
        env = lab.env(TERM="xterm-256color")
        pty = Pty([str(TUI), "-S", str(lab.relay_sock), "alpha"], env, 76, 14, None)
        observed = []
        markers = (b"!", b"@")
        try:
            for last_key in markers:
                deadline = time.monotonic() + 5
                pty.wait(lambda _: b"\x1b[c" in pty.tail, deadline)
                pty.send(b"\x1b[?1;2c", deadline)
                pty.settle(0.012, deadline)
                if handoff_frame:
                    first, middle, _, _ = handoff_frame
                    pty.send(first, deadline)
                    pty.settle(0.065, deadline)
                    pty.send(middle, deadline)
                    self.assertNotIn(b"\x1b[?1049h", pty.tail, "the prefix must be read during negotiation")
                elif pause_sensitive:
                    pty.send(b"\x1b[", deadline)
                    pty.settle(0.065, deadline)
                    pty.send(b"x", deadline)
                    self.assertNotIn(b"\x1b[?1049h", pty.tail, "the pause must be inside negotiation")
                elif late_background:
                    pty.send(b"a\x1b]11;rgb:2525/2929/3232\x1b", deadline)
                    pty.settle(0.010, deadline)
                    pty.send(b"\\", deadline)
                else:
                    pty.send(b"a", deadline)
                pty.wait(lambda _: b"PANE-READY" in pty.tail, deadline)
                pty.send((handoff_frame[2] if handoff_frame else b"") + last_key, deadline)
                pty.wait(lambda _: received.exists() and last_key in received.read_bytes(), deadline)
                observed.append(received.read_bytes())
                if last_key == markers[0]:
                    pty.signal(signal.SIGTSTP)
                    pty.wait(lambda _: pty.stopped(), deadline)
                    pty.tail.clear()
                    pty.signal(signal.SIGCONT)
            pty.send(b"\x1dd", deadline)
            pty.expect_exit(0, deadline)
        finally:
            pty.close()
        self.assertEqual(pty.after, pty.before)
        self.assertIn("down welcome r30\n", (self.lab_dir / "logs/relay.log").read_text())
        data = handoff_frame[3] if handoff_frame else b"\x1b[x" if pause_sensitive else b"a"
        expected = [data + markers[0], data + markers[0] + data + markers[1]]
        self.assertEqual(observed, expected, "cumulative pane bytes on attach and resume")

    def test_typeahead_with_a_late_background(self):
        self.exercise_typeahead(late_background=True)

    def test_typeahead_without_a_background(self):
        self.exercise_typeahead()

    def test_typeahead_preserves_legacy_key_pauses(self):
        self.exercise_typeahead(pause_sensitive=True)

    def test_paste_opener_split_across_the_handoff(self):
        self.exercise_typeahead(handoff_frame=(b"\x1b[", b"20", b"0~PAYLOAD\x1b[201~", b"PAYLOAD"))

    def test_osc_reply_split_across_the_handoff(self):
        self.exercise_typeahead(handoff_frame=(b"\x1b]", b"52;c;", b"YQ==\x07", b""))


@unittest.skipUnless(STYLE_REX, "set REX_LAB_TUI_STYLE_REX to run the Ghostty style fixture")
class TuiGhosttyStyles(TuiLab):
    name = "ghostty-styles"

    def launcher(self, multiplexer):
        path = self.root / f"host-{multiplexer or 'direct'}"
        term = "xterm-256color" if multiplexer == "legacy" else "xterm-ghostty"
        # Keep the Ghostty TERM inside each multiplexer to test its variable on its own.
        setting = {"tmux": "export TMUX=fixture", "screen": "export STY=fixture"}.get(multiplexer, "")
        path.write_text(f"#!/bin/sh\nunset TMUX STY\nexport TERM={term}\n{setting}\n"
                        f'exec {shlex.quote(str(TUI))} "$@"\n')
        path.chmod(0o700)
        return path

    def check_styles(self, raw, multiplexer):
        if multiplexer:
            self.assertTrue(all(b"\x1b[4m" + marker in raw for marker in (b"STYLE-CURLY", b"STYLE-DOUBLE")),
                            "multiplexer output did not fall back to single underlines")
            self.assertFalse(any(sgr in raw for sgr in (b"\x1b[4:", b"\x1b[58;", b"\x1b[58:", b"\x1b[53m")),
                             "rich styles reached the multiplexer")
        else:
            self.assertTrue(b"\x1b[4:3m\x1b[58;2;1;2;3m\x1b[53mSTYLE-CURLY" in raw,
                            "curly underline, RGB underline color or overline missing from Ghostty output")
            self.assertTrue(b"\x1b[4:2m\x1b[58;5;12mSTYLE-DOUBLE" in raw,
                            "double underline or palette underline color missing from Ghostty output")

    def check_detach_reset(self, raw):
        # The Kitty keyboard pop starts teardown. A frame can also emit SGR 0.
        drawing, pop, teardown = raw.rpartition(b"\x1b[<u")
        self.assertTrue(pop and b"STYLE-DOUBLE" in drawing, "detach did not pop the Kitty keyboard mode after drawing")
        before_leave, leave, _ = teardown.partition(b"\x1b[?1049l")
        self.assertTrue(leave and b"\x1b[0m" in before_leave, "detach did not reset styles before leaving the alternate screen")

    def start_server(self):
        revision = os.environ.get("REX_LAB_TUI_STYLE_REVISION")
        self.assertTrue(revision, "set REX_LAB_TUI_STYLE_REVISION to the lab API revision")
        rex = Path(STYLE_REX).resolve()
        self.assertTrue(rex.is_file() and os.access(rex, os.X_OK) and not is_installed_rex(rex),
                        "set REX_LAB_TUI_STYLE_REX to a private lab server executable")
        self.lab("server", "start", "--rex", rex)
        return revision

    def test_style_bytes_and_detach(self):
        revision = self.start_server()
        for multiplexer in (None, "tmux", "screen"):
            case = multiplexer or "direct"
            with self.subTest(host=case):
                self.lab("session", case)
                self.lab("tui", "--bin", self.launcher(multiplexer), "--grid-bin", GRID, "--host", "kitty",
                         "--session", case, "--api-revision", revision, "--size", "76x16", "--out", case,
                         "--synthetic", "wait-grid:lab$",
                         r"text:printf '\\033[2J\\033[H\\033[4:3m\\033[58:2::1:2:3m\\033[53mSTYLE-%s\\033[0m\\n"
                         r"\\033[4:2m\\033[58:5:12mSTYLE-%s\\033[0m\\n' CURLY DOUBLE\r",
                         "wait-cell:0,0:STYLE-CURLY", "wait-cell:0,1:STYLE-DOUBLE", "detach", "restored")
                raw = (self.lab_dir / f"{case}.raw").read_bytes()
                result = json.loads((self.lab_dir / f"{case}.result.json").read_text())
                self.assertEqual(len(raw), result["output_bytes"], "style checks require the full PTY transcript")
                self.check_styles(raw, multiplexer)
                self.check_detach_reset(raw)

    def test_hyperlink_bytes_and_detach(self):
        revision = self.start_server()
        (self.lab_dir / "home" / "links.sh").write_text(
            r"""printf '\033[2J\033[H\033]8;id=fixture;HTTPS://EXAMPLE.INVALID/%s\007Link漢\033]8;;\007 Plain\n' "$1"
printf '\033]8;;file:///fixture\007File label\033]8;;\007\n'
printf '\033]8;;http://127.1/\007Loopback label\033]8;;\007\n'
printf '\033]8;;https://example.invalid/%%1B\007Encoded control label\033]8;;\007\n'
printf 'Ready %s\n' "$1"
""")
        close = b"\x1b]8;;\x1b\\"
        for host in (None, "tmux", "screen", "legacy"):
            case = host or "direct"
            with self.subTest(host=case):
                self.lab("session", case)
                self.lab("tui", "--bin", self.launcher(host), "--grid-bin", GRID, "--host", "kitty",
                         "--session", case, "--api-revision", revision, "--size", "76x16", "--out", case,
                         "--synthetic", "wait-grid:lab$", r"text:sh links.sh first\r",
                         "wait-cell:0,0:Link漢 Plain", "wait-cell:0,4:Ready first",
                         r"text:sh links.sh second\r", "wait-cell:0,4:Ready second",
                         "wait-cell:0,1:File label", "wait-cell:0,2:Loopback label",
                         "wait-cell:0,3:Encoded control label", "detach", "restored")
                raw = (self.lab_dir / f"{case}.raw").read_bytes()
                result = json.loads((self.lab_dir / f"{case}.result.json").read_text())
                self.assertEqual(len(raw), result["output_bytes"], "link checks require the full PTY transcript")
                if host:
                    self.assertNotIn(b"\x1b]8;", raw)
                    continue
                # Restore cancels any partial escape before sending the resets.
                drawing, cancel, teardown = raw.rpartition(b"\x18")
                before_leave, leave, _ = teardown.partition(b"\x1b[?1049l")
                self.assertTrue(cancel and leave and close in before_leave and b"\x1b[<u" in before_leave)
                openings = set()
                active = False
                for fragment in drawing.split(b"\x1b]8;")[1:]:
                    params_uri, end, after = fragment.partition(b"\x1b\\")
                    self.assertTrue(end)
                    opening = params_uri != b";"
                    self.assertNotEqual(opening, active, "each link run needs its own open and close")
                    if opening:
                        openings.add(params_uri)
                        self.assertTrue(after.startswith("Link漢".encode()))
                        self.assertNotIn(b" Plain", after)
                    active = opening
                self.assertFalse(active)
                self.assertEqual(openings, {b";https://example.invalid/first", b";https://example.invalid/second"})

                self.lab("tui", "--bin", self.launcher(host), "--grid-bin", GRID, "--host", "kitty",
                         "--session", case, "--api-revision", revision, "--size", "76x16", "--out", "reattach",
                         "--synthetic", "wait-cell:0,0:Link漢 Plain", "detach", "restored")
                reattached = (self.lab_dir / "reattach.raw").read_bytes()
                self.assertIn(b"\x1b]8;;https://example.invalid/second\x1b\\" + "Link漢".encode() + close, reattached)
