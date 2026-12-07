"""Recording and motion controls without a display or ffmpeg."""

import argparse
import contextlib
import io
import signal
import subprocess
import unittest
from pathlib import Path
from unittest.mock import ANY, MagicMock, Mock, call, patch

import lab as cli
import recording
from core import Lab
from xtest import X11


class LabCliTests(unittest.TestCase):
    def setUp(self):
        lab_class = self.enterContext(patch("lab.Lab", autospec=True))
        self.lab = lab_class.return_value
        self.lab.dir = Path("/lab")
        self.lab.xauthority = self.lab.dir / "run" / "xvfb.auth"

    def invoke(self, *args):
        with patch("sys.argv", ["lab.py", "motion", *args]):
            cli.main()

    def test_gui_motion_reaches_spawn_and_defaults_to_off(self):
        self.lab.env.side_effect = lambda **extra: extra
        self.lab.load.return_value = {"display": {"kind": "x11", "name": ":123"}}
        self.lab.spawn.return_value = Mock(pid=123)
        with (patch.object(Path, "mkdir"), patch.object(Path, "exists", return_value=False),
              patch.object(Path, "write_text"), patch("lab.endpoint", return_value="unix:///lab/server.sock"),
              patch("lab.warn_default"), patch("lab.time.sleep"), patch("xtest.X11") as x11,
              contextlib.redirect_stdout(io.StringIO())):
            for motion, legacy in ((None, False), ("natural", False), ("snappy", False), ("off", True)):
                with self.subTest(motion=motion, legacy=legacy):
                    args = ["--motion", motion] if motion else []
                    if legacy:
                        args.append("--legacy-title")
                    self.invoke("gui", "start", "--bin", "/fake/gui", *args)
                    self.assertEqual(self.lab.spawn.call_args.args[2]["REX_GUI_MOTION"], motion or "off")
                    x11.assert_called_with(":123", authority=self.lab.xauthority)
                    x11.return_value.wait_for_window.assert_called_with(("Rex Ox", "Rex") if legacy else "Rex Ox", 123)
                    x11.return_value.close.assert_called()

    def test_record_parses_options_and_defaults(self):
        with patch("lab.record") as record, contextlib.redirect_stdout(io.StringIO()):
            self.invoke("record", "scene", "--seconds", "1.25")
            record.assert_called_once_with(self.lab, "scene.mp4", 1.25, 60, None, [])
            self.invoke("record", "scene.mp4", "--seconds", "2", "--fps", "30", "--crop", "40x20+1+5",
                        "--input", "ctrl+p", "sleep:0.5", "click")
            self.assertEqual(record.call_args, call(self.lab, "scene.mp4", 2.0, 30, (40, 20, 1, 5),
                                                   ["ctrl+p", "sleep:0.5", "click"]))

    def test_bad_options_are_rejected_by_cli(self):
        cases = [("record", "scene"), ("record", "../scene", "--seconds", "1"),
                 ("gui", "start", "--bin", "/fake/gui", "--motion", "slow")]
        cases += [("record", "scene", "--seconds", value) for value in ("0", "-1", "inf", "nan")]
        cases += [("record", "scene", "--seconds", "1", "--fps", value) for value in ("0", "-1", "1.5")]
        with patch("lab.record") as record, patch("lab.gui_start") as gui, contextlib.redirect_stderr(io.StringIO()):
            for args in cases:
                with self.subTest(args=args):
                    with self.assertRaises(SystemExit) as error:
                        self.invoke(*args)
                    self.assertEqual(error.exception.code, 2)
        record.assert_not_called()
        gui.assert_not_called()

    def test_x11_stop_and_down_stop_capture_before_xvfb(self):
        self.lab.load.return_value = {"display": {"kind": "x11"},
                                      "procs": {"xvfb": {"pid": 100},
                                                "record": {"pid": 200, "progress": "/lab/logs/done"}}}
        self.lab.edit_state.return_value.__enter__.return_value = self.lab.load.return_value
        sequence = Mock()
        sequence.attach_mock(self.lab.stop, "stop")
        sequence.attach_mock(self.lab.forget, "forget")
        with patch.object(Path, "exists", return_value=False):
            self.invoke("x11", "stop")
        self.assertEqual(sequence.mock_calls, [call.forget("record", 200), call.stop("xvfb")])
        self.assertNotIn("display", self.lab.load.return_value)
        self.lab.sock = Mock()
        self.lab.relay_sock = Mock()
        sequence.reset_mock()
        with (patch("lab.kill_group") as kill, patch("lab.check", return_value=0),
              patch("lab.matches_process", return_value=True), patch.object(Path, "exists", return_value=False)):
            sequence.attach_mock(kill, "kill")
            self.assertEqual(cli.down(self.lab), 0)
        self.assertEqual(sequence.mock_calls, [call.forget("record", 200), call.kill(100)])


class RecordingTests(unittest.TestCase):
    def setUp(self):
        self.lab = Mock(spec=Lab)
        self.lab.name = "motion"
        self.lab.dir = Path("/lab")
        self.display = {"kind": "x11", "name": ":123", "size": "1280x800"}
        self.lab.load.return_value = {"display": self.display, "procs": {}}
        self.lab.running.return_value = True

    def test_output_name_cannot_traverse(self):
        for name in ("", ".", "..", ".mp4", "/escape", "../escape.mp4", "a/b", "a\\b", "a\nb"):
            with self.subTest(name=name), self.assertRaises(argparse.ArgumentTypeError):
                recording.output_name(name)
        self.assertEqual(recording.output_name("a clip"), "a clip.mp4")

    def test_requires_a_running_xvfb(self):
        for display, running, message in [(None, False, "no running Xvfb"),
                                          (self.display, False, "no running Xvfb"),
                                          ({"kind": "wayland"}, False, "does not support Wayland")]:
            self.lab.load.return_value["display"] = display
            self.lab.running.return_value = running
            with self.subTest(display=display), self.assertRaisesRegex(SystemExit, message):
                recording.record(self.lab, "scene.mp4", 2.0, 60, None, [])
        self.lab.spawn.assert_not_called()

    def test_checks_capture_bounds_and_even_dimensions(self):
        for crop, message in [((39, 30, 0, 0), "must be even"), ((40, 31, 0, 0), "must be even"),
                              ((40, 30, 1241, 0), "fit inside"), ((40, 30, 0, 771), "fit inside")]:
            with self.subTest(crop=crop), self.assertRaisesRegex(SystemExit, message):
                recording.record(self.lab, "scene.mp4", 2.0, 60, crop, [])
        self.display["size"] = "1281x800"
        with self.assertRaisesRegex(SystemExit, "must be even"):
            recording.record(self.lab, "scene.mp4", 2.0, 60, None, [])
        self.lab.spawn.assert_not_called()

    def test_refuses_output_symlinks(self):
        for path in (Path("/lab/recordings"), Path("/lab/recordings/scene.mp4")):
            with (self.subTest(path=path), patch.object(Path, "is_symlink", autospec=True,
                                                       side_effect=lambda p: p == path),
                  patch.object(Path, "exists", return_value=False), patch.object(Path, "mkdir"),
                  self.assertRaisesRegex(SystemExit, "symlink|already exists")):
                recording.record(self.lab, "scene.mp4", 2.0, 60, None, [])
        self.lab.spawn.assert_not_called()

    def test_ffmpeg_arguments_for_full_display_and_edge_crop(self):
        with (patch.object(Path, "mkdir"), patch.object(Path, "exists", return_value=False),
              patch.object(Path, "is_symlink", return_value=False), patch.object(Path, "unlink"),
              patch("recording.capture") as capture, patch("recording.input_time_base", return_value="demux"),
              patch("recording.tempfile.NamedTemporaryFile") as temporary):
            progress = "/lab/logs/record-fake.progress"
            temporary.return_value.__enter__.return_value.name = progress
            for crop, size, display in [(None, "1280x800", ":123+0,0"),
                                        ((40, 30, 1240, 770), "40x30", ":123+1240,770")]:
                with self.subTest(crop=crop):
                    out = recording.record(self.lab, "scene.mp4", 0.00001, 30, crop, ["click"])
                    self.assertEqual(out, Path("/lab/recordings/scene.mp4"))
                    lab, argv, metadata, tokens, seconds, progress_path = capture.call_args.args
                    self.assertIs(lab, self.lab)
                    self.assertEqual((metadata, tokens, seconds, progress_path),
                                     (self.display, ["click"], 0.00001, Path(progress)))
                    self.assertEqual(argv[0], "ffmpeg")
                    self.assertEqual(argv[-1], str(out))
                    self.assertIn("-n", argv)
                    for option, value in {"-f": "x11grab", "-framerate": "30", "-video_size": size,
                                          "-draw_mouse": "0", "-i": display, "-t": "0.000010",
                                          "-stats_period": "0.05", "-progress": progress, "-c:v": "libx264",
                                          "-g": "1", "-qp": "18", "-pix_fmt": "yuv420p",
                                          "-fps_mode": "passthrough", "-enc_time_base": "demux"}.items():
                        self.assertEqual(argv[argv.index(option) + 1], value)
            self.assertEqual(temporary.call_args.kwargs["dir"], Path("/lab/logs"))


class CaptureTests(unittest.TestCase):
    def setUp(self):
        self.lab = MagicMock(spec=Lab)
        self.lab.dir = Path("/lab")
        self.lab.xauthority = self.lab.dir / "run" / "xvfb.auth"
        self.proc = Mock(spec=subprocess.Popen, pid=123, **{"poll.return_value": 0, "wait.return_value": 0})
        self.lab.spawn.return_value = self.proc
        self.display = {"kind": "x11", "name": ":123"}
        self.lab.load.return_value = {"display": self.display, "procs": {"xvfb": {"pid": 789}}}
        self.progress = Mock(spec=Path)
        self.x11 = self.enterContext(patch("recording.X11"))
        self.sleep = self.enterContext(patch("recording.time.sleep"))

    def capture(self, tokens=None):
        recording.capture(self.lab, ["ffmpeg", "argv"], self.display, tokens or [], 2.0, self.progress)

    def test_completes_in_foreground_without_opening_x11_or_reading_progress(self):
        self.capture()
        self.lab.spawn.assert_called_once_with("record", ["ffmpeg", "argv"], self.lab.env.return_value,
                                               state_fields={"progress": str(self.progress)})
        self.proc.wait.assert_called_once()
        self.proc.terminate.assert_not_called()
        self.x11.assert_not_called()
        self.progress.read_text.assert_not_called()
        self.lab.forget.assert_called_once_with("record", 123)

    def test_opens_x11_after_baseline_and_acknowledges_only_after_x11_closes(self):
        self.proc.poll.side_effect = (None, None, 0)
        self.progress.read_text.side_effect = ("frame=0\nprogress=continue\n", "frame=   1\nprogress=continue\n")
        sequence = Mock()
        sequence.attach_mock(self.progress.read_text, "progress")
        sequence.attach_mock(self.x11, "open_x11")
        sequence.attach_mock(self.proc.wait, "wait")
        sequence.attach_mock(self.progress.unlink, "acknowledge")
        sequence.attach_mock(self.lab.forget, "forget")
        self.capture(["click"])
        self.assertEqual(sequence.mock_calls, [call.progress(), call.progress(),
                                               call.open_x11(":123", authority=self.lab.xauthority),
                                               call.open_x11().run(["click"], pause=ANY), call.wait(timeout=ANY),
                                               call.open_x11().release_held(), call.open_x11().close(),
                                               call.acknowledge(missing_ok=True), call.forget("record", 123)])

    def test_input_failure_closes_x11_and_reaps_capture(self):
        self.proc.poll.return_value = None
        self.progress.read_text.return_value = "frame=1\n"
        self.x11.return_value.run.side_effect = ValueError("invalid token")
        with self.assertRaisesRegex(SystemExit, "record input failed: invalid token"):
            self.capture(["click:oops"])
        self.x11.return_value.close.assert_called_once()
        self.proc.terminate.assert_called_once()
        self.proc.wait.assert_called_once_with(timeout=3)
        self.lab.forget.assert_called_once_with("record", 123)

    def test_timeout_terminates_then_kills_if_needed(self):
        self.proc.poll.return_value = None
        timeout = subprocess.TimeoutExpired(["ffmpeg"], 2)
        self.proc.wait.side_effect = (timeout, timeout, -9)
        with (patch("recording.STARTUP_TIMEOUT", -2),
              self.assertRaisesRegex(SystemExit, "timed out.*record.log")):
            self.capture()
        self.proc.terminate.assert_called_once()
        self.proc.kill.assert_called_once()
        self.assertEqual(self.proc.wait.call_args_list[1:], [call(timeout=3), call()])
        self.lab.forget.assert_called_once_with("record", 123)

    def test_first_frame_timeout_does_not_send_input(self):
        self.proc.poll.return_value = None
        self.progress.read_text.return_value = "frame=0\n"
        with (patch("recording.STARTUP_TIMEOUT", 0),
              self.assertRaisesRegex(SystemExit, "first encoded frame.*record.log")):
            self.capture(["click"])
        self.x11.assert_not_called()
        self.proc.terminate.assert_called_once()
        self.proc.wait.assert_called_once_with(timeout=3)

    def test_capture_that_ends_before_input_is_an_error(self):
        with self.assertRaisesRegex(SystemExit, "ended before input"):
            self.capture(["click"])
        self.x11.assert_not_called()
        self.lab.forget.assert_called_once_with("record", 123)

    def test_recording_ending_during_sleep_cancels_later_click(self):
        self.proc.poll.side_effect = (None, 0)
        self.proc.wait.side_effect = (subprocess.TimeoutExpired("ffmpeg", 0), 0)
        self.progress.read_text.return_value = "frame=1\n"
        x11 = self.x11.return_value
        x11.run.side_effect = lambda tokens, **kw: X11.run(x11, tokens, **kw)
        with self.assertRaisesRegex(SystemExit, "ended before input finished"):
            self.capture(["sleep:2", "click"])
        x11.button.assert_not_called()
        x11.close.assert_called_once()
        self.assertEqual(self.proc.wait.call_args_list, [call(timeout=0), call(timeout=recording.CANCEL_POLL)])
        self.lab.forget.assert_called_once_with("record", 123)

    def test_interrupted_input_releases_held_key_and_button(self):
        x11 = self.x11.return_value
        x11.held_keys, x11.held_buttons = set(), set()
        x11.keycode.return_value = 50
        x11.run.side_effect = lambda tokens, **kw: X11.run(x11, tokens, **kw)
        x11.key.side_effect = lambda code, down: X11.key(x11, code, down)
        x11._button.side_effect = lambda n, down: X11._button(x11, n, down)
        x11.button.side_effect = lambda n, down: X11.button(x11, n, down)
        x11.release_held.side_effect = lambda: X11.release_held(x11)
        self.proc.poll.side_effect = (None, 0)
        self.progress.read_text.return_value = "frame=1\n"
        with (patch("recording.wait_for_exit", side_effect=lambda *args: 0 if args[-1] == 2 else None),
              self.assertRaisesRegex(SystemExit, "ended before input finished")):
            self.capture(["keydown:Shift_L", "press:1", "sleep:2"])
        self.assertEqual(x11.t.XTestFakeKeyEvent.call_args_list, [call(x11.dpy, 50, 1, 0), call(x11.dpy, 50, 0, 0)])
        self.assertEqual(x11.t.XTestFakeButtonEvent.call_args_list, [call(x11.dpy, 1, 1, 0), call(x11.dpy, 1, 0, 0)])
        self.assertEqual(x11.mock_calls[-1], call.close())

    def test_long_input_wait_obeys_capture_deadline(self):
        self.proc.wait.side_effect = subprocess.TimeoutExpired("ffmpeg", 0)
        with (patch("recording.time.monotonic", side_effect=(100, 100.02, 100.05)),
              self.assertRaisesRegex(SystemExit, "timed out.*record.log")):
            recording.wait_for_exit(self.proc, 100.05, Path("record.log"), Mock(), 600)
        self.assertAlmostEqual(self.proc.wait.call_args.kwargs["timeout"], 0.03)

    def test_stopping_recorder_cancels_playback_before_waiting(self):
        self.lab.load.return_value["procs"]["record"] = {"pid": 123, "stopping": True}
        with self.assertRaisesRegex(SystemExit, "stopped by lab teardown"):
            self.capture()
        self.proc.wait.assert_not_called()

    def test_interrupt_after_tokens_releases_input_before_close(self):
        self.proc.poll.side_effect = (None, 0)
        self.progress.read_text.return_value = "frame=1\n"

        def interrupt_in_wait(_proc, _deadline, _log, check):
            signal.getsignal(signal.SIGINT)(signal.SIGINT, None)
            check()

        with (patch("recording.wait_for_exit", side_effect=interrupt_in_wait), self.assertRaises(SystemExit) as error):
            self.capture(["keydown:Shift_L"])
        self.assertEqual(error.exception.code, 130)
        self.assertEqual(self.x11.return_value.mock_calls[-2:], [call.release_held(), call.close()])

    def test_missing_ffmpeg_and_failed_capture_have_useful_errors(self):
        self.lab.spawn.side_effect = FileNotFoundError(2, "No such file or directory", "ffmpeg")
        with self.assertRaisesRegex(SystemExit, "ffmpeg on PATH"):
            self.capture()
        self.lab.forget.assert_not_called()
        self.lab.spawn.side_effect = None
        self.proc.wait.return_value = 1
        with self.assertRaisesRegex(SystemExit, "capture failed.*status 1.*record.log"):
            self.capture()
        self.lab.forget.assert_called_once_with("record", 123)

    def test_interrupt_during_spawn_still_reaps_and_restores_signal_handler(self):
        previous = signal.getsignal(signal.SIGINT)

        def spawn(*_args, **_kwargs):
            signal.getsignal(signal.SIGINT)(signal.SIGINT, None)
            return self.proc

        self.lab.spawn.side_effect = spawn
        self.proc.poll.return_value = None
        with self.assertRaises(SystemExit) as error:
            self.capture()
        self.assertEqual(error.exception.code, 130)
        self.assertEqual(signal.getsignal(signal.SIGINT), previous)
        self.proc.terminate.assert_called_once()
        self.proc.wait.assert_called_once_with(timeout=3)
        self.lab.forget.assert_called_once_with("record", 123)

    def test_capture_does_not_start_if_the_display_went_away(self):
        self.lab.load.return_value.pop("display")
        with self.assertRaisesRegex(SystemExit, "Xvfb display stopped or changed"):
            self.capture()
        self.lab.spawn.assert_not_called()


if __name__ == "__main__":
    unittest.main()
