"""The smoke test's runner, bounds file and display setup, without a GUI."""

import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, Mock, call, patch

import lab
from gnome import Gnome
from smoke import BoundsFile, Failed, Rect, Runner, Smoke, Step, app_steps, check_window_buttons, parse_line, run as run_smoke, tailscale_fixture


class LineTests(unittest.TestCase):
    def test_a_rectangle_line(self):
        self.assertEqual(
            parse_line('{"id":"sidebar-new-session","x":8,"y":770,"w":24,"h":24}'),
            ("rect", "sidebar-new-session", Rect(8, 770, 24, 24)),
        )

    def test_a_gone_line(self):
        self.assertEqual(parse_line('{"id":"w:window:1","gone":true}'), ("gone", "w:window:1", None))

    def test_a_line_still_being_written_is_skipped(self):
        self.assertIsNone(parse_line('{"id":"palette","x":1'))
        self.assertIsNone(parse_line(""))
        self.assertIsNone(parse_line('["not an object"]'))

    def test_a_line_without_a_rectangle_is_skipped(self):
        self.assertIsNone(parse_line('{"id":"palette","x":1}'))
        self.assertIsNone(parse_line('{"x":1,"y":2,"w":3,"h":4}'))


class BoundsFileTests(unittest.TestCase):
    def setUp(self):
        self.dir = self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-bounds-", dir="/var/tmp"))
        self.path = Path(self.dir) / "bounds.jsonl"
        self.bounds = BoundsFile(self.path)

    def write(self, *lines):
        self.path.write_text("\n".join(lines) + "\n")

    def test_the_last_line_for_a_control_wins(self):
        self.write(
            '{"id":"palette","x":1,"y":2,"w":30,"h":40}',
            '{"id":"palette","x":5,"y":6,"w":30,"h":40}',
        )
        self.assertEqual(self.bounds.read(), {"palette": Rect(5, 6, 30, 40)})

    def test_gone_takes_a_control_away(self):
        self.write(
            '{"id":"palette","x":1,"y":2,"w":30,"h":40}',
            '{"id":"palette","gone":true}',
        )
        self.assertEqual(self.bounds.read(), {})

    def test_a_presenter_cannot_replace_or_retract_a_main_control(self):
        self.write(
            '{"window":1,"id":"pane","x":1,"y":2,"w":30,"h":40}',
            '{"window":2,"id":"pane","x":5,"y":6,"w":30,"h":40}',
            '{"window":2,"id":"pane","gone":true}',
        )
        self.assertEqual(BoundsFile(self.path, window=1).read(), {"pane": Rect(1, 2, 30, 40)})
        self.assertEqual(BoundsFile(self.path, window=2).read(), {})

    def test_reading_the_file_again_keeps_what_it_held(self):
        self.write('{"id":"palette","x":1,"y":2,"w":30,"h":40}')
        self.bounds.read()
        self.write('{"id":"toolbar-new-tab","x":9,"y":3,"w":32,"h":30}')
        self.assertEqual(set(self.bounds.read()), {"palette", "toolbar-new-tab"})

    def test_a_missing_file_reports_nothing(self):
        self.assertEqual(self.bounds.read(), {})

    def test_waiting_for_a_control_says_what_was_instead(self):
        self.path.write_text('{"id":"palette","x":1,"y":2,"w":30,"h":40}\n')
        with self.assertRaisesRegex(Failed, "show-tab-filter.*reports palette"):
            self.bounds.wait_for("show-tab-filter", timeout=0.05)

    def test_waiting_for_a_control_that_is_gone(self):
        self.write('{"id":"palette","x":1,"y":2,"w":30,"h":40}', '{"id":"palette","gone":true}')
        self.bounds.wait_gone("palette", timeout=0.05)

    def test_a_control_is_found_by_the_end_of_its_name(self):
        self.write(
            '{"id":"host:9:/run/rex.sock:close:session:1:window:2","x":196,"y":104,"w":18,"h":18}',
            '{"id":"w:window:2","x":8,"y":98,"w":216,"h":30}',
        )
        self.assertEqual(
            self.bounds.find(suffix="close:session:1:window:2"),
            ("host:9:/run/rex.sock:close:session:1:window:2", Rect(196, 104, 18, 18)),
        )
        self.assertEqual(self.bounds.find(suffix="w:window:2")[1], Rect(8, 98, 216, 30))

    def test_a_control_is_found_by_the_start_of_its_name(self):
        self.write('{"id":"new-tab:host:session:1","x":1,"y":2,"w":18,"h":18}')
        self.assertEqual(self.bounds.find(prefix="new-tab:")[0], "new-tab:host:session:1")

    def test_two_controls_that_match_are_an_error(self):
        self.write(
            '{"id":"a:close:1","x":1,"y":2,"w":18,"h":18}',
            '{"id":"b:close:1","x":1,"y":2,"w":18,"h":18}',
        )
        with self.assertRaisesRegex(Failed, "found 2"):
            self.bounds.find(suffix="close:1", timeout=0.05)

    def test_the_middle_of_a_control_is_where_a_click_goes(self):
        self.assertEqual(Rect(196, 104, 18, 18).center, (205, 113))


class SmokeCommandTests(unittest.TestCase):
    def backend_used(self, *options):
        with (patch("sys.argv", ["lab.py", "s1", "smoke", "--bin", "gui", "--rex", "rex", *options]),
              patch("smoke.run", return_value=0) as run, self.assertRaises(SystemExit) as exit):
            lab.main()
        self.assertEqual(exit.exception.code, 0)
        return run.call_args.kwargs["backend"]

    def test_smoke_defaults_to_x11(self):
        self.assertEqual(self.backend_used(), "x11")

    def test_smoke_selects_gnome(self):
        self.assertEqual(self.backend_used("--backend", "gnome"), "gnome")


class SmokeRunTests(unittest.TestCase):
    def setUp(self):
        scratch = self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-smoke-", dir="/var/tmp"))
        self.enterContext(patch.dict(os.environ, {"TMPDIR": scratch}))
        self.lab = lab.Lab("smoke")

    def test_an_existing_lab_is_left_untouched(self):
        self.lab.make()
        self.lab.save({"procs": {"server": {"pid": 123}}, "rex": "original"})
        self.lab.sock.write_bytes(b"original socket path")
        state = self.lab.state_file.read_bytes()
        entries = sorted(self.lab.dir.rglob("*"))
        with (patch.object(Smoke, "start", side_effect=Failed("unexpected startup")) as start,
              patch("lab._down", return_value=0) as down, patch("smoke.print", create=True) as report):
            status = run_smoke(self.lab, "gui", "rex")
        report.assert_called_once()
        self.assertIs(report.call_args.kwargs["file"], sys.stderr)
        self.assertEqual(status, 1)
        self.assertIn(f"{self.lab.dir} already exists", report.call_args.args[0])
        start.assert_not_called()
        down.assert_not_called()
        self.assertEqual(sorted(self.lab.dir.rglob("*")), entries)
        self.assertEqual(self.lab.state_file.read_bytes(), state)
        self.assertEqual(self.lab.sock.read_bytes(), b"original socket path")

    def test_startup_failure_tears_down_only_after_reserving_the_lab(self):
        def start(_settings):
            self.assertTrue(self.lab.dir.is_dir())
            self.assertEqual(list(self.lab.dir.iterdir()), [])
            raise Failed("startup failed")

        with (patch.object(Smoke, "start", side_effect=start), patch("lab._down", return_value=0) as down,
              patch("smoke.print", create=True)):
            status = run_smoke(self.lab, "gui", "rex")
        self.assertEqual(status, 1)
        down.assert_called_once_with(self.lab)
        self.assertTrue(self.lab.dir.is_dir())

    def test_standalone_server_cannot_start_until_smoke_has_finished_teardown(self):
        refused = []

        def try_standalone_start():
            try:
                lab.server_start(lab.Lab(self.lab.name), sys.executable)
            except SystemExit as error:
                refused.append(str(error))

        def start(_settings):
            # Interleave before smoke registers its own server.
            try_standalone_start()
            raise Failed("startup failed")

        def check(_lab):
            # Interleave after down clears the process journal.
            try_standalone_start()
            return 0

        with (patch.object(Smoke, "start", side_effect=start), patch("lab.check", side_effect=check),
              patch("core.subprocess.Popen", return_value=Mock(pid=123)) as spawn,
              patch("core.alive", return_value=True), patch("lab.kill_group") as kill,
              patch("lab.wait_for"), patch("builtins.print")):
            self.assertEqual(run_smoke(self.lab, "gui", "rex"), 1)
            kill.assert_not_called()
            spawn.assert_not_called()
            self.assertEqual(refused, [f"lab {self.lab.name} is reserved"] * 2)
            # A failed smoke leaves its directory for inspection, not locked.
            lab.server_start(lab.Lab(self.lab.name), sys.executable)
            spawn.assert_called_once()

    def test_external_down_is_refused_but_smoke_tears_down_its_lab(self):
        def new_session(_args):
            state = self.lab.load()
            self.assertEqual(state["procs"]["server"]["pid"], 123)
            self.lab.sock.touch()
            self.lab.relay_sock.touch()
            with (patch("sys.argv", ["lab.py", self.lab.name, "down"]),
                  self.assertRaisesRegex(SystemExit, f"lab {self.lab.name} is reserved")):
                lab.main()
            kill.assert_not_called()
            self.assertEqual(self.lab.load(), state)
            self.assertTrue(self.lab.sock.exists())
            self.assertTrue(self.lab.relay_sock.exists())
            raise Failed("session setup failed")

        with (patch.object(Smoke, "cli", side_effect=new_session) as cli,
              patch("core.subprocess.Popen", return_value=Mock(pid=123)) as spawn,
              patch("lab.wait_for"), patch("lab.check", return_value=0),
              patch("lab.kill_group") as kill, patch("builtins.print")):
            self.assertEqual(run_smoke(self.lab, "gui", sys.executable), 1)
            kill.assert_called_once_with(123)
            self.assertEqual(self.lab.load()["procs"], {})
            self.assertFalse(self.lab.sock.exists())
            self.assertFalse(self.lab.relay_sock.exists())
            self.assertEqual(lab.down(lab.Lab(self.lab.name)), 0)
        cli.assert_called_once()
        spawn.assert_called_once()

    def test_failed_screenshot_does_not_abort_steps_or_summary(self):
        def start(_settings):
            self.lab.make()
            self.lab.save({"procs": {}, "display": {"kind": "wayland"}, "dbus": "test bus"})

        def fails():
            raise Failed("the control is gone")

        with (patch.object(Smoke, "start", side_effect=start), patch.object(Smoke, "restart") as restart,
              patch("lab._down", return_value=0) as down, patch("smoke.print", create=True) as print_lines,
              patch("gnome.time.sleep"), patch("gnome.subprocess.run", side_effect=[
                  subprocess.CompletedProcess([], 0, "(false, '')\n", ""), OSError("disk full"),
              ]) as dbus,
              patch("smoke.toolbar_steps", return_value=[Step("first", "a control", fails),
                                                         Step("next", "state", lambda: "fine")]),
              patch("smoke.app_steps", return_value=[Step("last", "a control", fails)])):
            status = run_smoke(self.lab, "gui", "rex", backend="gnome")
        restart.assert_called_once_with({"toolbar_layout": "left"})
        down.assert_called_once_with(self.lab)
        self.assertEqual(status, 1)
        self.assertEqual([Path(c.args[0][-1]).name for c in dbus.call_args_list], ["smoke-first.png", "smoke-last.png"])
        output = "\n".join(line.args[0] for line in print_lines.call_args_list)
        self.assertIn("FAIL  first: the control is gone", output)
        self.assertIn("screenshot failed for first: SystemExit: GNOME screenshot failed: (false, '')", output)
        self.assertIn("PASS  next: fine", output)
        self.assertIn("screenshot failed for last: SystemExit: can't run gdbus: disk full", output)
        self.assertIn("smoke FAILED: 1 of 3 steps", output)


class SmokeDisplayTests(unittest.TestCase):
    def test_gnome_parks_inside_rex_then_clicks_a_translated_rectangle(self):
        lab_dir = Path("/var/tmp/example-lab")
        smoke = Smoke(SimpleNamespace(dir=lab_dir), "gui", "rex", backend="gnome")
        smoke.gui_path = lab_dir / "smoke-bin"
        smoke.display = Mock(spec=Gnome)
        smoke.display.windows.return_value = [(4, None), (7, "Rex Ox — Lab host")]
        smoke.display.window_buffer_rect.return_value = [100, 50, 1000, 600]
        with patch("lab.gui_start") as launch:
            smoke.open_gui({"toolbar_layout": "above"})
        launch.assert_called_once()
        self.assertEqual(launch.call_args.kwargs["gui_path"], smoke.gui_path)
        smoke.click_rect(Rect(20, 30, 18, 12))
        self.assertEqual(smoke.display.mock_calls, [
            call.windows(), call.activate(7), call.window_buffer_rect(7),
            call.run(["move:850,350", "move:850,350"]),
            call.run(["move:129,86"]), call.held_click(1, 0.16),
        ])

    def test_gnome_releases_the_button_after_focus_is_lost(self):
        smoke = Smoke(SimpleNamespace(dir=Path("/var/tmp/example-lab")), "gui", "rex", backend="gnome")
        smoke.display = Gnome(smoke.lab)
        smoke.place = (0, 0)
        for release_error in (None, OSError("shell disconnected")):
            with (self.subTest(release_error=release_error), patch.object(smoke.display, "eval"),
                  patch.object(smoke.display, "focused", side_effect=[[0, 0, 20, 20]] * 2 + [None]),
                  patch.object(smoke.display, "_button", side_effect=[None, release_error]) as button,
                  patch("gnome.time.sleep")):
                with self.assertRaisesRegex(SystemExit, "no window has focus; refusing pointer input"):
                    smoke.click_rect(Rect(0, 0, 20, 20))
                self.assertEqual(button.call_args_list, [call(1, True), call(1, False)])

    def test_only_gnome_widens_the_left_sidebar(self):
        settings = {"toolbar_layout": "left"}
        lab_dir = Path("/var/tmp/example-lab")
        for backend, expected in [("x11", settings), ("gnome", {**settings, "sidebar_width": 320})]:
            with self.subTest(backend=backend):
                smoke = Smoke(SimpleNamespace(dir=lab_dir, stop=Mock()), "gui", "rex", backend=backend)
                smoke.display = Mock()
                with patch.object(smoke, "open_gui") as launch, patch.object(BoundsFile, "wait_for"):
                    smoke.restart(settings)
                launch.assert_called_once_with(expected)
                self.assertNotIn("sidebar_width", settings)


class SmokeWindowTests(unittest.TestCase):
    def setUp(self):
        self.smoke = Smoke(SimpleNamespace(dir=Path("/var/tmp/example-lab")), "gui", "rex")
        self.smoke.display = Mock()

    def test_workspace_title_is_exact_except_for_the_host_suffix(self):
        self.smoke.display.windows.return_value = [
            (1, "Rex"), (2, "Rex — Lab host"), (3, "Rex Ox Diagnostics"), (4, "Rex Oxide"),
            (5, "Rex Ox—Lab host"), (6, "About Rex Ox"), (7, "Rex Ox — Lab host"),
        ]
        self.assertEqual(self.smoke.rex_window(), 7)

    def test_wait_windows_checks_exact_titles_and_counts(self):
        expected = ["Rex Ox", "Settings", "About Rex Ox"]
        with patch.object(self.smoke, "wait_for", side_effect=lambda _, read: read()):
            for last in ("About Rex", "About Rex Ox Preview", "Settings"):
                with self.subTest(last=last):
                    self.smoke.display.windows.return_value = [(1, "Rex Ox — Lab host"), (2, "Settings"), (3, last)]
                    self.assertIsNone(self.smoke.wait_windows(expected))
            self.smoke.display.windows.return_value[-1] = (3, "About Rex Ox")
            self.assertEqual(self.smoke.wait_windows(expected), ["Rex Ox — Lab host", "Settings", "About Rex Ox"])
            self.smoke.display.windows.return_value.append((4, "About Rex Ox"))
            self.assertIsNone(self.smoke.wait_windows(expected))

    def test_about_opens_from_both_entry_points_and_settings_reuses_it(self):
        smoke = self.smoke
        windows = [(1, "Rex Ox"), (2, "Settings")]
        smoke.display.windows.side_effect = lambda: windows
        smoke.bounds = Mock()
        about = "About Rex Ox"
        settings_windows = []

        def keys(*tokens):
            if "text:Updates" in tokens:
                settings_windows.append(windows.copy())
                if len(windows) == 2:
                    windows.append((3, about))
            elif tokens == ("esc",):
                windows.pop()

        step = next(step for step in app_steps(smoke) if step.name == "about-window")
        with (patch.object(smoke, "keys", side_effect=keys) as send, patch.object(smoke, "focus_pane"),
              patch.object(smoke, "click", side_effect=lambda _: windows.append((4, about))) as click,
              patch.object(smoke, "wait_for", side_effect=lambda what, read: read() or self.fail(what))):
            step.run()
        click.assert_called_once_with("palette-row-0")
        send.assert_any_call(f"text:{about}", "sleep:0.25")
        self.assertEqual(settings_windows, [windows[:2], windows])
        self.assertEqual(windows[-1], (4, about))
        self.assertEqual(smoke.display.activate.call_args_list, [call(2), call(3), call(1), call(2)])


class WindowButtonTests(unittest.TestCase):
    sidebar = {"toggle-sidebar": Rect(29, 27, 24, 24), "sidebar-new-session": Rect(143, 769, 24, 24)}
    header = {"pane-close:block:b1": Rect(1195, 32, 22, 22)}

    def test_close_over_the_stage_shares_the_pane_header_row(self):
        rows = {**self.sidebar, **self.header, "close": Rect(1225, 32, 22, 22)}
        self.assertEqual(check_window_buttons(rows), {"close"})

    def test_close_over_the_stage_off_the_header_row_fails(self):
        rows = {**self.sidebar, **self.header, "close": Rect(1225, 28, 22, 22)}
        with self.assertRaisesRegex(Failed, "Close Pane"):
            check_window_buttons(rows)

    def test_close_over_the_stage_with_no_pane_header_fails(self):
        rows = {**self.sidebar, "close": Rect(1225, 32, 22, 22)}
        with self.assertRaisesRegex(Failed, "no pane header"):
            check_window_buttons(rows)

    def test_a_button_in_the_sidebar_row_shares_it_with_the_toggle(self):
        rows = {**self.sidebar, **self.header, "close": Rect(29, 28, 22, 22)}
        rows["toggle-sidebar"] = Rect(61, 27, 24, 24)
        self.assertEqual(check_window_buttons(rows), {"close"})
        rows["close"] = Rect(29, 32, 22, 22)
        with self.assertRaisesRegex(Failed, "Toggle Sidebar"):
            check_window_buttons(rows)

    def test_a_collapsed_sidebar_puts_every_button_on_the_header_row(self):
        rows = {**self.header, "toggle-sidebar": Rect(33, 31, 24, 24), "min": Rect(33, 32, 22, 22),
                "max": Rect(63, 32, 22, 22), "close": Rect(93, 32, 22, 22)}
        self.assertEqual(check_window_buttons(rows), {"min", "max", "close"})

    def test_no_window_buttons_pass_without_checks(self):
        self.assertEqual(check_window_buttons({**self.sidebar, **self.header}), set())


class TailscaleFixtureTests(unittest.TestCase):
    def setUp(self):
        scratch = self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-smoke-", dir="/var/tmp"))
        caller = Path(scratch) / "caller"
        caller.mkdir()
        sentinel = caller / "tailscale"
        sentinel.write_text("#!/bin/sh\nexit 42\n")
        sentinel.chmod(0o755)
        self.enterContext(patch.dict(os.environ, {"TMPDIR": scratch, "PATH": str(caller)}))
        self.lab = lab.Lab("smoke")
        self.lab.make()
        self.lab.sock.touch()

    def gui_env(self, fixture):
        smoke = Smoke(self.lab, sys.executable, "rex")
        smoke.gui_path = fixture
        smoke.display = Mock(**{"windows.return_value": [(7, "Rex Ox")]})
        with (patch("lab.backend"), patch("lab.display_env", return_value={}), patch("lab.warn_default"),
              patch.object(self.lab, "spawn") as spawn, patch("lab.time.sleep"), patch("builtins.print")):
            smoke.open_gui({})
        spawn.assert_called_once()
        role, _, env = spawn.call_args.args
        self.assertEqual(role, "gui")
        return env

    def test_start_selects_backend_and_isolates_gui_path(self):
        for name in ("x11", "gnome"):
            with self.subTest(backend=name):
                smoke = Smoke(self.lab, sys.executable, "rex", backend=name)
                display = Mock(**{"windows.return_value": [(7, "Rex Ox")],
                                  "window_buffer_rect.return_value": (0, 0, 1000, 600)})
                context = MagicMock()
                context.__enter__.return_value = display
                context.__exit__.return_value = False
                with (patch("lab._server_start"), patch.object(smoke, "cli"),
                      patch("lab.x11_start") as x11, patch("gnome.Gnome.start") as gnome,
                      patch("lab.backend", return_value=context), patch("lab.display_env", return_value={}),
                      patch("lab.warn_default"), patch.object(self.lab, "spawn") as spawn,
                      patch("lab.time.sleep"), patch.object(smoke.bounds, "wait_for"),
                      patch.object(smoke, "wait_for"), patch("builtins.print")):
                    smoke.start({})
                if name == "gnome":
                    gnome.assert_called_once_with("1400x900")
                    x11.assert_not_called()
                else:
                    x11.assert_called_once_with(self.lab, None, "1280x800")
                    gnome.assert_not_called()
                spawn.assert_called_once()
                env = spawn.call_args.args[2]
                self.assertEqual(env["PATH"], str(self.lab.dir / "smoke-bin"))
                result = subprocess.run(["tailscale", "status", "--json"], env=env, check=True,
                                        capture_output=True)
                self.assertEqual(json.loads(result.stdout), {"BackendState": "Running", "Peer": {}})
                smoke.display_connection.close()

    def test_the_gui_uses_the_fake_and_it_only_accepts_status_json(self):
        env = self.gui_env(tailscale_fixture(self.lab.dir))
        status = subprocess.run(["tailscale", "status", "--json"], env=env, check=True, capture_output=True)
        self.assertEqual(json.loads(status.stdout), {"BackendState": "Running", "Peer": {}})
        for args in ([], ["status"], ["up", "--json"], ["status", "--json", "--extra"]):
            with self.subTest(args=args):
                self.assertEqual(subprocess.run(["tailscale", *args], env=env).returncode, 1)

    def test_the_gui_cannot_fall_back_to_the_caller_if_the_fake_cannot_execute(self):
        fixture = tailscale_fixture(self.lab.dir)
        env = self.gui_env(fixture)
        # Like a noexec mount, this returns EACCES when PATH lookup tries the fake.
        (fixture / "tailscale").chmod(0o644)
        with self.assertRaises(PermissionError):
            subprocess.run(["tailscale", "status", "--json"], env=env)

    def test_smoke_refuses_a_fixture_it_cannot_execute(self):
        with (patch.object(Path, "chmod"),
              self.assertRaisesRegex(Failed, "Tailscale fixture.*executable.*TMPDIR")):
            tailscale_fixture(self.lab.dir)


class RunnerTests(unittest.TestCase):
    def run_steps(self, *steps, on_failure=None):
        out = io.StringIO()
        runner = Runner([Step(name, "the thing", run) for name, run in steps], on_failure=on_failure, out=out)
        failed = runner.run()
        return failed, out.getvalue()

    def test_a_passing_step_reports_what_it_saw(self):
        failed, lines = self.run_steps(("toolbar-new-tab", lambda: "1 -> 2 tabs"))
        self.assertEqual(failed, 0)
        self.assertEqual(lines, "PASS  toolbar-new-tab: 1 -> 2 tabs\n")

    def test_a_failing_step_reports_what_it_expected(self):
        def fails():
            raise Failed("the window reports none")

        failed, lines = self.run_steps(("palette-open", fails))
        self.assertEqual(failed, 1)
        self.assertIn("FAIL  palette-open: the window reports none", lines)
        self.assertIn("expected the thing", lines)

    def test_a_step_that_breaks_is_a_failure_and_the_rest_still_run(self):
        def breaks():
            raise KeyError("active_window_id")

        failed, lines = self.run_steps(
            ("keys-split", breaks),
            ("keys-close-pane", lambda: "2 -> 1 panes"),
        )
        self.assertEqual(failed, 1)
        self.assertIn("FAIL  keys-split: KeyError: 'active_window_id'", lines)
        self.assertIn("PASS  keys-close-pane: 2 -> 1 panes", lines)

    def test_every_failure_can_take_a_screenshot(self):
        seen = []

        def fails():
            raise Failed("no")

        failed, _ = self.run_steps(("a", fails), ("b", fails), on_failure=lambda step: seen.append(step.name))
        self.assertEqual(failed, 2)
        self.assertEqual(seen, ["a", "b"])

    def test_gnome_input_failure_takes_a_screenshot_and_the_rest_still_run(self):
        smoke = Smoke(SimpleNamespace(dir=Path("/var/tmp/example-lab")), "gui", "rex", backend="gnome")
        smoke.display = Gnome(smoke.lab)
        smoke.display.devices = Mock()
        smoke.display.focused = Mock(return_value=None)
        smoke.place = (0, 0)
        screenshot = Mock()
        failed, lines = self.run_steps(
            ("click", lambda: smoke.click_rect(Rect(0, 0, 20, 20))),
            ("next", lambda: "fine"),
            on_failure=screenshot,
        )
        self.assertEqual(failed, 1)
        self.assertIn("FAIL  click: no window has focus; refusing pointer input", lines)
        self.assertIn("PASS  next: fine", lines)
        screenshot.assert_called_once()
        self.assertEqual(screenshot.call_args.args[0].name, "click")

    def test_an_explicit_exit_status_still_exits_the_runner(self):
        def stop():
            raise SystemExit(130)

        with self.assertRaises(SystemExit) as stopped:
            self.run_steps(("stop", stop), on_failure=Mock())
        self.assertEqual(stopped.exception.code, 130)

    def test_no_failures_means_no_screenshots(self):
        seen = []
        failed, _ = self.run_steps(("a", lambda: "fine"), on_failure=lambda step: seen.append(step.name))
        self.assertEqual((failed, seen), (0, []))


if __name__ == "__main__":
    unittest.main()
