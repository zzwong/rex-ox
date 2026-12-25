"""The lab's GNOME startup and focus waits, with the shell's replies faked,
and the headless shell's options and extension install, with no shell
started."""

import io
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import call, patch

import lab
from core import Lab
from gnome import Gnome, install_extension, parse_swipe, shell_setting
from lab import parser


class GnomeStartTests(unittest.TestCase):
    """The shell covers the screen while it starts, and `start` leaves the
    overview alone until that ends. The bus and the shell are faked."""

    question = "Main.layoutManager._startingUp"

    def setUp(self):
        scratch = self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-gnome-test-", dir="/var/tmp"))
        self.enterContext(patch.dict(os.environ, {"TMPDIR": scratch}))
        self.lab = Lab("s1")
        self.lab.make()
        self.gnome = Gnome(self.lab)
        self.scripts = []

    def spawn(self, role, _argv, _env, **streams):
        """Leave the file that `start` waits for."""
        if role == "dbus":
            with streams["stdout"] as address:
                address.write(b"unix:path=/nonexistent\n")
        else:
            (self.lab.run / "rexlab").touch()

    def start(self, *answers: str):
        """Start with these answers to the startup question, and keep every script the shell was sent."""
        remaining = iter(answers)

        def answer(js, **_options):
            self.scripts.append(js)
            return next(remaining) if js == self.question else "(true, '')"

        with (patch.object(self.lab, "spawn", side_effect=self.spawn), patch("gnome.shell_setting"),
              patch.object(self.gnome, "eval", side_effect=answer), patch("gnome.time.sleep")):
            self.gnome.start("1400x900")

    def test_start_hides_the_overview_only_after_the_shell_has_started(self):
        self.start("", '(false, "TypeError: Main.layoutManager is null")', "(true, 'true')", "(true, 'false')")
        self.assertEqual(self.scripts[:5], [self.question] * 4 + ["Main.overview.hide()"])
        self.assertEqual(self.lab.load()["display"]["name"], "rexlab")

    def test_start_refuses_a_shell_that_cannot_say_whether_it_has_started(self):
        with self.assertRaisesRegex(SystemExit, r"can't tell when this GNOME Shell has started"):
            self.start("(true, '')")
        self.assertEqual(self.scripts, [self.question])
        self.assertNotIn("display", self.lab.load())

    def test_the_startup_wait_gives_up_and_shows_the_last_answer(self):
        for reply, shown in (("(true, 'true')", r"\(true, 'true'\)"), ("", "none")):
            with (self.subTest(reply=reply), patch.object(self.gnome, "eval", return_value=reply) as shell,
                  patch("gnome.time.sleep"), patch("gnome.time.monotonic", side_effect=[0.0, 0.0, 31.0]),
                  self.assertRaisesRegex(SystemExit, rf"didn't finish starting within 30 s \(last answer: {shown}\)")):
                self.gnome.wait_until_started()
            self.assertEqual(shell.call_count, 2)


class GnomeFocusTests(unittest.TestCase):
    def setUp(self):
        # The waits only talk to the shell, which these tests replace.
        self.gnome = Gnome.__new__(Gnome)

    # activate returns only once the shell gives the window the keys.

    def test_activate_polls_until_the_shell_reports_focus(self):
        with (patch.object(self.gnome, "take_focus", side_effect=[False, False, True]) as take,
              patch("gnome.time.sleep") as sleep):
            self.gnome.activate(102)
        self.assertEqual(take.call_args_list, [call(102)] * 3)
        self.assertEqual(sleep.call_args_list, [call(0.1)] * 2)

    def test_activate_refuses_an_impossible_window_id_without_asking(self):
        with (patch.object(self.gnome, "take_focus") as take,
              self.assertRaisesRegex(SystemExit, r"cannot focus Wayland window 0")):
            self.gnome.activate(0)
        take.assert_not_called()

    def test_activate_gives_up_and_names_the_window(self):
        with (patch.object(self.gnome, "take_focus", return_value=False),
              patch("gnome.time.sleep"), patch("gnome.time.monotonic", side_effect=[0.0, 0.0, 21.0]),
              self.assertRaisesRegex(SystemExit, r"window 103 never took keyboard focus")):
            self.gnome.activate(103)

    # gui start waits for the window this pid opened, and focuses it itself.

    def test_wait_for_window_finds_the_window_and_waits_for_focus(self):
        with (patch.object(self.gnome, "window_of", side_effect=[None, 7, 7]) as window_of,
              patch.object(self.gnome, "take_focus", side_effect=[False, True]) as take,
              patch("gnome.time.sleep")):
            self.gnome.wait_for_window("Rex Ox", 123)
        self.assertEqual(window_of.call_args_list, [call(123, "Rex Ox")] * 3)
        self.assertEqual(take.call_args_list, [call(7, fullscreen=False)] * 2)

    def test_wait_for_window_reports_a_window_that_never_appears(self):
        with (patch.object(self.gnome, "window_of", return_value=None),
              patch("gnome.time.sleep"), patch("gnome.time.monotonic", side_effect=[0.0, 0.0, 21.0]),
              self.assertRaisesRegex(SystemExit, r"no focused 'Rex Ox' window for pid 123")):
            self.gnome.wait_for_window("Rex Ox", 123)

    def test_focus_window_passes_the_window_and_fullscreen_on(self):
        with (patch.object(self.gnome, "window_of", return_value=9) as window_of,
              patch.object(self.gnome, "take_focus", return_value=True) as take):
            self.assertTrue(self.gnome.focus_window(123, title="Rex Ox", fullscreen=True))
        window_of.assert_called_once_with(123, "Rex Ox")
        take.assert_called_once_with(9, fullscreen=True)

    def test_focus_window_without_a_matching_window_is_not_focused(self):
        with (patch.object(self.gnome, "window_of", return_value=None),
              patch.object(self.gnome, "take_focus") as take):
            self.assertFalse(self.gnome.focus_window(123, title="Rex Ox"))
        take.assert_not_called()

    # What reaches the shell.

    def test_window_of_matches_the_pid_and_a_title_a_host_may_extend(self):
        with patch.object(self.gnome, "result", return_value=7) as result:
            self.assertEqual(self.gnome.window_of(123, "Rex Ox"), 7)
        js = result.call_args.args[0]
        self.assertIn('w.get_pid() === 123 && (w.get_title() === "Rex Ox"', js)
        self.assertIn('w.get_title()?.startsWith("Rex Ox \\u2014 ")', js)
        self.assertNotIn('w.get_title() === "Rex"', js)
        self.assertIn("w.get_id()", js)

    def test_window_of_can_allow_both_titles_without_relaxing_pid_or_delimiter(self):
        with patch.object(self.gnome, "result", return_value=7) as result:
            self.assertEqual(self.gnome.window_of(123, ("Rex Ox", "Rex")), 7)
        js = result.call_args.args[0]
        self.assertIn('w.get_pid() === 123 && (w.get_title() === "Rex Ox"', js)
        self.assertIn('w.get_title()?.startsWith("Rex Ox \\u2014 ")', js)
        self.assertIn('w.get_title() === "Rex" || w.get_title()?.startsWith("Rex \\u2014 "))', js)

    def test_wait_for_window_keeps_polling_when_the_title_is_not_set(self):
        def window(js):
            self.assertIn("w.get_title()?.startsWith(", js)
            return next(titles)

        titles = iter([None, 7])
        with (patch.object(self.gnome, "result", side_effect=window) as result,
              patch.object(self.gnome, "take_focus", return_value=True) as take,
              patch("gnome.time.sleep")):
            self.gnome.wait_for_window("Rex Ox", 123)
        self.assertEqual(result.call_count, 2)
        take.assert_called_once_with(7, fullscreen=False)

    def test_window_buffer_rect_uses_the_buffer_origin_not_the_frame(self):
        with patch.object(self.gnome, "result", return_value=[95, 28, 1000, 600]) as result:
            self.assertEqual(self.gnome.window_buffer_rect(7), [95, 28, 1000, 600])
        js = result.call_args.args[0]
        self.assertIn("w.get_id() === 7", js)
        self.assertIn("w.get_buffer_rect()", js)
        self.assertNotIn("get_frame_rect", js)

    def test_window_of_without_a_title_accepts_any_title(self):
        with patch.object(self.gnome, "result", return_value=None) as result:
            self.assertIsNone(self.gnome.window_of(123, None))
        js = result.call_args.args[0]
        self.assertIn("w.get_pid() === 123 && true", js)

    def test_take_focus_hides_the_overview_and_checks_keyboard_focus(self):
        with patch.object(self.gnome, "result", return_value=True) as result:
            self.assertTrue(self.gnome.take_focus(7))
        js = result.call_args.args[0]
        for part in ("w.get_id() === 7", "Main.overview.hide()", "Main.activateWindow(w)",
                     "w.appears_focused", "Main.modalCount === 0"):
            self.assertIn(part, js)
        self.assertNotIn("make_fullscreen", js)

    def test_take_focus_fullscreen_resizes_only_an_unfullscreen_window(self):
        with patch.object(self.gnome, "result", return_value=True) as result:
            self.gnome.take_focus(7, fullscreen=True)
        js = result.call_args.args[0]
        self.assertIn("if (w && !w.is_fullscreen()) w.make_fullscreen()", js)
        self.assertIn("w.is_fullscreen()", js)


class GnomePointerTests(unittest.TestCase):
    def setUp(self):
        self.gnome = Gnome(None)
        self.enterContext(patch.object(self.gnome, "env", return_value={}))
        self.enterContext(patch.object(self.gnome, "focused", return_value=[0, 0, 20, 20]))
        self.enterContext(patch("gnome.time.sleep"))

    def test_held_click_holds_for_requested_interval(self):
        clock = [0.0]
        events = []

        def sleep(seconds):
            clock[0] += seconds

        def record(js, **_kwargs):
            if "notify_button" in js:
                events.append(("PRESSED" if "PRESSED" in js else "RELEASED", clock[0]))

        with (patch("gnome.time.sleep", side_effect=sleep), patch.object(self.gnome, "devices"),
              patch.object(self.gnome, "eval", side_effect=record)):
            self.gnome.held_click(1, 0.16)
        self.assertEqual([event[0] for event in events], ["PRESSED", "RELEASED"])
        self.assertAlmostEqual(events[1][1] - events[0][1], 0.16)

    def test_held_click_reports_press_failure_even_when_cleanup_also_fails(self):
        replies = ["(true, '')", "(false, 'press failed')", "(false, 'cleanup failed')"]
        with (patch("gnome.subprocess.run", side_effect=[subprocess.CompletedProcess([], 0, reply, "")
                                                        for reply in replies]) as dbus,
              self.assertRaisesRegex(SystemExit, "GNOME button 1 pressed failed.*press failed")):
            self.gnome.held_click(1, 0.16)
        self.assertEqual(dbus.call_count, 3)
        self.assertIn("ButtonState.PRESSED", dbus.call_args_list[1].args[0][-1])
        self.assertIn("ButtonState.RELEASED", dbus.call_args_list[2].args[0][-1])

    def test_held_click_reports_release_failure_and_attempts_cleanup(self):
        replies = ["(true, '')"] * 2 + ["(false, 'release failed')", "(true, '')"]
        with (patch("gnome.subprocess.run", side_effect=[subprocess.CompletedProcess([], 0, reply, "")
                                                        for reply in replies]) as dbus,
              self.assertRaisesRegex(SystemExit, "GNOME button 1 released failed.*release failed")):
            self.gnome.held_click(1, 0.16)
        self.assertEqual(dbus.call_count, 4)
        self.assertIn("ButtonState.PRESSED", dbus.call_args_list[1].args[0][-1])
        self.assertIn("ButtonState.RELEASED", dbus.call_args_list[2].args[0][-1])
        self.assertEqual(dbus.call_args_list[2], dbus.call_args_list[3])

    def test_move_stops_before_click_when_shell_eval_fails(self):
        ok = subprocess.CompletedProcess([], 0, "(true, '')", "")
        for stage, failure, message in (
            (1, subprocess.CompletedProcess([], 0, "(false, 'overview error')", ""), "overview error"),
            (2, subprocess.CompletedProcess([], 1, "(true, '')", "bus disconnected"), "bus disconnected"),
            (2, subprocess.CompletedProcess([], 0, "(true, )", ""), r"\(true, \)"),
            (2, subprocess.CompletedProcess([], 0, "(true, ''), 'extra'", ""), "extra"),
            (3, subprocess.CompletedProcess([], 0, "(false, 'hot corner error')", ""), "hot corner error"),
        ):
            with self.subTest(stage=stage, failure=failure):
                with (patch("gnome.subprocess.run", side_effect=[ok] * stage + [failure] + [ok] * 5) as dbus,
                      self.assertRaisesRegex(SystemExit, f"GNOME pointer move.*failed.*{message}")):
                    self.gnome.run(["move:8,12", "click"])
                self.assertEqual(dbus.call_count, stage + 1)
                self.assertFalse(any("notify_button" in c.args[0][-1] for c in dbus.call_args_list))

    def test_move_failure_releases_only_buttons_still_held_from_this_batch(self):
        ok = subprocess.CompletedProcess([], 0, "(true, '')", "")
        failed_move = subprocess.CompletedProcess([], 0, "(false, 'move failed')", "")
        failed_release = subprocess.CompletedProcess([], 0, "(false, 'cleanup failed')", "")
        for stage in range(3):
            with self.subTest(stage=stage):
                self.gnome.focused.side_effect = [[0, 0, 20, 20]] * 5 + [None] * 2
                replies = [ok] * (5 + stage) + [failed_move, failed_release, ok]
                with (patch("gnome.subprocess.run", side_effect=replies) as dbus,
                      self.assertRaisesRegex(SystemExit, "GNOME pointer move.*failed.*move failed")):
                    self.gnome.run(["press:1", "press:2", "press:3", "release:2", "move:8,12", "click:4"])
                cleanup = [c.args[0][-1] for c in dbus.call_args_list[6 + stage:]]
                self.assertCountEqual(cleanup, [
                    "global._labPt.notify_button(imports.gi.GLib.get_monotonic_time(), "
                    f"{n}, imports.gi.Clutter.ButtonState.RELEASED)" for n in (1, 3)
                ])

    def test_standalone_press_stays_down_and_is_not_cleaned_up_by_a_later_batch(self):
        ok = subprocess.CompletedProcess([], 0, "(true, '')", "")
        failure = subprocess.CompletedProcess([], 0, "(false, 'move failed')", "")
        with patch("gnome.subprocess.run", return_value=ok) as dbus:
            self.gnome.run(["press:1"])
        self.assertEqual(dbus.call_count, 2)
        self.assertIn("1, imports.gi.Clutter.ButtonState.PRESSED", dbus.call_args.args[0][-1])
        with (patch("gnome.subprocess.run", side_effect=[ok, failure, ok]) as dbus,
              self.assertRaisesRegex(SystemExit, "GNOME pointer move.*failed.*move failed")):
            self.gnome.run(["move:8,12"])
        self.assertEqual(dbus.call_count, 2)

    def test_standalone_click_releases_after_a_failed_press(self):
        replies = ["(true, '')", "(false, 'press failed')", "(false, 'cleanup failed')"]
        with (patch("gnome.subprocess.run", side_effect=[subprocess.CompletedProcess([], 0, reply, "")
                                                        for reply in replies]) as dbus,
              self.assertRaisesRegex(SystemExit, "GNOME button 2 pressed failed.*press failed")):
            self.gnome.run(["click:2"])
        self.assertEqual(dbus.call_count, 3)
        self.assertIn("2, imports.gi.Clutter.ButtonState.PRESSED", dbus.call_args_list[1].args[0][-1])
        self.assertIn("2, imports.gi.Clutter.ButtonState.RELEASED", dbus.call_args_list[2].args[0][-1])

    def test_standalone_rclick_releases_again_after_a_failed_release(self):
        replies = ["(true, '')"] * 2 + ["(false, 'release failed')", "(true, '')"]
        with (patch("gnome.subprocess.run", side_effect=[subprocess.CompletedProcess([], 0, reply, "")
                                                        for reply in replies]) as dbus,
              self.assertRaisesRegex(SystemExit, "GNOME button 3 released failed.*release failed")):
            self.gnome.run(["rclick"])
        self.assertEqual(dbus.call_count, 4)
        self.assertIn("3, imports.gi.Clutter.ButtonState.PRESSED", dbus.call_args_list[1].args[0][-1])
        self.assertIn("3, imports.gi.Clutter.ButtonState.RELEASED", dbus.call_args_list[2].args[0][-1])
        self.assertEqual(dbus.call_args_list[2], dbus.call_args_list[3])

    def test_click_without_focus_does_not_inject_a_button_event(self):
        for click in (lambda: self.gnome.run(["click"]), lambda: self.gnome.held_click(1, 0.16)):
            with (patch.object(self.gnome, "focused", return_value=None), patch.object(self.gnome, "eval"),
                  patch.object(self.gnome, "_button") as button,
                  self.assertRaisesRegex(SystemExit, "no window has focus")):
                click()
            button.assert_not_called()

    def test_horizontal_swipe_generates_finger_motion_and_horizontal_finish(self):
        for token, step in (("swipe-x:-4x24@8", -4 / 3), ("swipe-x:+6", 2.0)):
            with self.subTest(token=token), patch.object(self.gnome, "devices"), \
                 patch.object(self.gnome, "eval") as evaluate, \
                 patch.object(self.gnome, "result", return_value=[123, 120]):
                self.gnome.run([token])
                js = evaluate.call_args.args[0]
                self.assertIn(f"dx = {step!r}", js)
                self.assertIn("notify_scroll_continuous(t, dx, 0, imports.gi.Clutter.ScrollSource.FINGER", js)
                self.assertIn("ScrollFinishFlags.NONE", js)
                self.assertIn("ScrollFinishFlags.HORIZONTAL", js)
                self.assertEqual(self.gnome.last_swipe_ns, 120000)
                self.assertIn("n = 24, dx = " if "x24" in token else "n = 1, dx = ", js)
                self.assertIn("interval = 8", js)

    def test_swipe_axes_focus_and_invalid_tokens(self):
        with (patch.object(self.gnome, "devices"), patch.object(self.gnome, "eval") as evaluate,
              patch.object(self.gnome, "result", return_value=[2, 1])):
            self.gnome.run(["swipe:3x2@16"])
            js = evaluate.call_args.args[0]
            self.assertIn("n = 2, dy = 1.0, interval = 16", js)
            self.assertIn("notify_scroll_continuous(t, 0, dy, imports.gi.Clutter.ScrollSource.FINGER", js)
            self.assertIn("ScrollFinishFlags.VERTICAL", js)
            for token in ("swipe-x:", "swipe-x:3x0", "swipe-x:3@-1"):
                with self.subTest(token=token), self.assertRaisesRegex(SystemExit, "swipe takes"):
                    self.gnome.run([token])
            with patch.object(self.gnome, "focused", return_value=None), \
                 self.assertRaisesRegex(SystemExit, "no window has focus"):
                self.gnome.run(["swipe-x:4"])
            self.assertEqual(evaluate.call_count, 1)

    def test_button_reports_transport_errors(self):
        with (patch("gnome.subprocess.run", return_value=subprocess.CompletedProcess([], 1, "", "bus disconnected")),
              self.assertRaisesRegex(SystemExit, "GNOME button 1 pressed failed.*bus disconnected")):
            self.gnome._button(1, True)


class SwipeTokenTests(unittest.TestCase):
    """`swipe:DY[xN][@MS]` defaults to one event eight milliseconds apart."""

    def test_swipe_takes_a_delta(self):
        self.assertEqual(parse_swipe("-3"), (-3, 1, 8))
        self.assertEqual(parse_swipe("+12"), (12, 1, 8))

    def test_swipe_takes_a_count_and_an_interval(self):
        self.assertEqual(parse_swipe("4x240@8"), (4, 240, 8))
        self.assertEqual(parse_swipe("-3@16"), (-3, 1, 16))
        self.assertEqual(parse_swipe("-3x4@0"), (-3, 4, 0))

    def test_swipe_refuses_what_it_cannot_parse(self):
        for spec in ("", "x4", "3x0", "3@", "3 x4", "3x4@-1"):
            with self.subTest(spec=spec), self.assertRaisesRegex(SystemExit, r"swipe takes"):
                parse_swipe(spec)


class GnomeOptionTests(unittest.TestCase):
    """`lab gnome` takes an extension to enable at startup, and can enable or
    disable one in the running shell."""

    def parse(self, *argv):
        return parser().parse_args(["s1", "gnome", *argv])

    def test_start_takes_a_repeatable_extension_directory(self):
        args = self.parse("start", "--extension", "/x/a", "--size", "1280x800", "--extension", "/x/b")
        self.assertEqual((args.action, args.size, args.extensions),
                         ("start", "1280x800", ["/x/a", "/x/b"]))

    def test_start_without_an_extension_enables_none(self):
        self.assertEqual(self.parse("start").extensions, [])

    def test_extension_takes_enable_or_disable_and_a_uuid(self):
        args = self.parse("extension", "disable", "dash-to-dock@micxgx.gmail.com")
        self.assertEqual((args.action, args.values), ("extension", ["disable", "dash-to-dock@micxgx.gmail.com"]))


class GnomeCommandTests(unittest.TestCase):
    """`lab gnome` refuses invalid arguments without starting or stopping the shell."""

    def setUp(self):
        scratch = self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-gnome-test-", dir="/var/tmp"))
        self.enterContext(patch.dict(os.environ, {"TMPDIR": scratch}))

    def assert_refused(self, *argv, message: str):
        with (patch("sys.argv", ["lab.py", *argv]), patch("sys.stderr", new=io.StringIO()) as stderr,
              self.assertRaises(SystemExit) as exit):
            lab.main()
        self.assertEqual(exit.exception.code, 2)
        self.assertIn(message, stderr.getvalue())

    def test_start_refuses_a_stray_argument(self):
        self.assert_refused("s1", "gnome", "start", "extra", message="gnome start takes no arguments")

    def test_stop_refuses_an_extension(self):
        self.assert_refused("s1", "gnome", "stop", "--extension", "/x/a",
                            message="gnome stop takes no arguments and no --extension")

    def test_extension_refuses_a_start_option(self):
        self.assert_refused("s1", "gnome", "extension", "enable", "u", "--extension", "/x/a",
                            message="--extension is only valid with gnome start")

    def test_extension_needs_a_uuid(self):
        self.assert_refused("s1", "gnome", "extension", "enable",
                            message="gnome extension takes enable or disable and a UUID")

    def test_extension_needs_a_known_verb(self):
        self.assert_refused("s1", "gnome", "extension", "toggle", "u",
                            message="gnome extension takes enable or disable and a UUID")


class ExtensionInstallTests(unittest.TestCase):
    """An unpacked package's extension is copied where the shell finds it,
    with the schemas the package keeps in a directory beside it."""

    uuid = "dash-to-dock@micxgx.gmail.com"

    def setUp(self):
        # /var/tmp, as the kit's other scratch tests do: /tmp is RAM here.
        self.scratch = tempfile.TemporaryDirectory(prefix="rex-ox-extension-test-", dir="/var/tmp")
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name)
        self.data = self.root / "data"

    @property
    def installed(self) -> Path:
        return self.data / "gnome-shell" / "extensions" / self.uuid

    def unpack(self, uuid: str | None = None, *, directory: str | None = None, metadata: bool = True) -> Path:
        """An unpacked package: usr/share/gnome-shell/extensions/UUID."""
        name = directory or uuid or self.uuid
        source = self.root / "pkg" / "usr" / "share" / "gnome-shell" / "extensions" / name
        source.mkdir(parents=True)
        if metadata:
            (source / "metadata.json").write_text(json.dumps({"uuid": uuid or self.uuid, "shell-version": ["50"]}))
        (source / "extension.js").write_text("// the extension\n")
        return source

    def package_schema(self, name: str = "org.gnome.shell.extensions.dash-to-dock.gschema.xml", body: str = ""):
        schemas = self.root / "pkg" / "usr" / "share" / "glib-2.0" / "schemas"
        schemas.mkdir(parents=True, exist_ok=True)
        (schemas / name).write_text(body or '<schemalist><schema id="org.gnome.shell.extensions.dash-to-dock"/></schemalist>')

    def compile_into(self, argv, **_kwargs):
        """Stand in for glib-compile-schemas, and leave what it would write."""
        Path(argv[1], "gschemas.compiled").write_bytes(b"compiled")
        return subprocess.CompletedProcess(argv, 0, "", "")

    def test_the_packages_schemas_are_copied_and_compiled_with_the_extension(self):
        source = self.unpack()
        self.package_schema()
        self.package_schema("org.gnome.shell.extensions.other.gschema.xml", '<schemalist><schema id="org.gnome.shell.extensions.other"/></schemalist>')
        with patch("gnome.subprocess.run", side_effect=self.compile_into) as run:
            self.assertEqual(install_extension(source, self.data), self.uuid)
        self.assertEqual((self.installed / "extension.js").read_text(), "// the extension\n")
        self.assertEqual(sorted(p.name for p in (self.installed / "schemas").iterdir()),
                         ["gschemas.compiled", "org.gnome.shell.extensions.dash-to-dock.gschema.xml"])
        self.assertEqual(run.call_args.args[0], ["glib-compile-schemas", str(self.installed / "schemas")])
        self.assertIsNone(run.call_args.kwargs["timeout"])

    def test_compile_timeout_is_opt_in_and_plain(self):
        source = self.unpack()
        self.package_schema()
        with (patch("gnome.subprocess.run", side_effect=subprocess.TimeoutExpired("glib-compile-schemas", 5)) as run,
              self.assertRaisesRegex(SystemExit, "glib-compile-schemas did not finish")):
            install_extension(source, self.data, timeout=5)
        self.assertEqual(run.call_args.kwargs["timeout"], 5)

    def test_shell_setting_timeout_is_opt_in_and_plain(self):
        env = {"GSETTINGS_BACKEND": "keyfile"}
        with patch("gnome.subprocess.run", return_value=subprocess.CompletedProcess([], 0, "")) as run:
            shell_setting(env, "test-key", "false")
        self.assertIsNone(run.call_args.kwargs["timeout"])
        with (patch("gnome.subprocess.run", side_effect=subprocess.TimeoutExpired("gsettings", 5)) as run,
              self.assertRaisesRegex(SystemExit, "gsettings did not finish")):
            shell_setting(env, "test-key", "false", timeout=5)
        self.assertEqual(run.call_args.kwargs["timeout"], 5)

    def test_an_extension_that_ships_compiled_schemas_is_copied_as_is(self):
        source = self.unpack()
        (source / "schemas").mkdir()
        (source / "schemas" / "gschemas.compiled").write_bytes(b"compiled")
        self.package_schema()
        with patch("gnome.subprocess.run") as run:
            install_extension(source, self.data)
        run.assert_not_called()
        self.assertEqual([p.name for p in (self.installed / "schemas").iterdir()], ["gschemas.compiled"])

    def test_another_packages_schemas_stay_out_of_the_extension(self):
        source = self.unpack()
        # Its text mentions the name; only the schema ID an extension declares counts.
        self.package_schema("org.gnome.shell.extensions.other.gschema.xml",
                            '<schemalist><!-- dash-to-dock --></schemalist>')
        with patch("gnome.subprocess.run") as run:
            install_extension(source, self.data)
        run.assert_not_called()
        self.assertFalse((self.installed / "schemas").exists())

    def test_an_extension_that_ships_uncompiled_schemas_has_them_compiled(self):
        source = self.unpack()
        (source / "schemas").mkdir()
        (source / "schemas" / "mine.gschema.xml").write_text(
            '<schemalist><schema id="org.gnome.shell.extensions.dash-to-dock"/></schemalist>')
        with patch("gnome.subprocess.run", side_effect=self.compile_into) as run:
            install_extension(source, self.data)
        self.assertEqual(run.call_args.args[0], ["glib-compile-schemas", str(self.installed / "schemas")])

    def test_a_directory_not_named_after_its_uuid_is_refused(self):
        source = self.unpack(directory="wrong-name")
        with (patch("gnome.subprocess.run") as run,
              self.assertRaisesRegex(SystemExit, r"name its directory")):
            install_extension(source, self.data)
        run.assert_not_called()

    def test_a_directory_without_metadata_is_not_an_extension(self):
        source = self.unpack(metadata=False)
        with (patch("gnome.subprocess.run") as run,
              self.assertRaisesRegex(SystemExit, r"has no metadata.json")):
            install_extension(source, self.data)
        run.assert_not_called()

    def test_a_bad_extension_stops_before_the_lab_bus_starts(self):
        class FakeLab:
            """A lab that fails the test if anything is started."""

            def __init__(self, directory: Path):
                self.dir = directory

            @staticmethod
            def spawn(role, *_args, **_kwargs):
                raise AssertionError(f"started {role}")

        with self.assertRaisesRegex(SystemExit, r"has no metadata.json"):
            Gnome(FakeLab(self.root)).start("1400x900", [str(self.root / "nothing")])


if __name__ == "__main__":
    unittest.main()