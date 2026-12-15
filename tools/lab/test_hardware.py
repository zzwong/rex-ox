import fcntl
import json
import os
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, PropertyMock, patch

LAB = Path(__file__).resolve().parent
sys.path.insert(0, str(LAB / "hardware"))

import cancel  # noqa: E402
from desktop import Desktop, Display, inotify_threshold  # noqa: E402
from results import Results, horizontal_reports, ime_events, monitor_move, pty_bytes, scale_events, sidebar_events, wayland_outputs  # noqa: E402
from swipe import Capture, FULL_SWIPE_PX, drain, saw_scroll, scroll_trace, wayland_capture, xi2_capture  # noqa: E402
from run import Check, FixtureTheme, OwnedLab, Skip, kit_directories  # noqa: E402
from socket_fixture import socket_directory  # noqa: E402
from theme import changes, read_source, same_source  # noqa: E402

SURFACES = (b"xdg_wm_base#20.get_xdg_surface(new id xdg_surface#24, wl_surface#23)",
            b"xdg_surface#24.get_toplevel(new id xdg_toplevel#25)")


def scratch():
    # The kit validates real directories; worker aliases aren't part of the fixture.
    return tempfile.TemporaryDirectory(dir=Path(os.environ.get("TMPDIR") or "/var/tmp").resolve())


class ObservationTests(unittest.TestCase):
    def setUp(self):
        work = self.enterContext(scratch())
        self.root = Path(work)
        self.path = self.root / "sample"

    def test_distinguishes_sidebar_transitions_and_partial_line(self):
        self.path.write_text('\n'.join([
            '{"id":"sidebar-new-session","w":24}', '{"id":"sidebar-new-session","w":48}',
            '{"id":"pane-header","gone":true}', '{"id":"sidebar-new-session","gone":true}',
            '{"id":"sidebar-new-session","w":48}', '{"id":"sidebar-new-session","gone":true}',
        ]))
        self.assertEqual(sidebar_events(self.path), [True, False, True])

    def test_scale_observation_prefers_fractional_events(self):
        self.path.write_bytes(b'\n'.join((*SURFACES,
            b'wp_fractional_scale_manager_v1#9.get_fractional_scale(new id wp_fractional_scale_v1#40, wl_surface#23)',
            b'wl_surface#23.set_buffer_scale(2)', b'wp_fractional_scale_v1#40.preferred_scale(150)',
            b'wp_fractional_scale_v1#41.preferred_scale(240)', b'wp_fractional_scale_v1@40.preferred_scale(180)', b'')))
        self.assertEqual(scale_events(self.path), [1.25, 1.5])
        self.assertEqual(scale_events(self.path, 5), [1.5])
        self.path.write_bytes(b'\n'.join((*SURFACES, b'wl_surface#44.set_buffer_scale(3)',
                                         b'wl_surface#23.set_buffer_scale(2)', b'')))
        self.assertEqual(scale_events(self.path), [2.0])

    def test_mixed_dpi_needs_two_independent_different_outputs(self):
        start = {"id": 0, "scale": 1.25}
        window = {"monitor": 0}
        self.assertEqual(monitor_move([start, {"id": 1, "scale": 2, "mirrorOf": "eDP-1"}], window),
                         ("one monitor", None))
        self.assertEqual(monitor_move([start, {"id": 1, "scale": 1.25}], window),
                         ("no second monitor at a different scale", None))
        ext = {"id": 1, "scale": 2, "mirrorOf": "none"}
        self.assertEqual(monitor_move([start, ext], window), (None, (start, ext)))

    def test_ime_observation_counts_nonempty_events(self):
        self.path.write_bytes(b'\n'.join((*SURFACES, b'zwp_text_input_v3#8.enter(wl_surface#23)',
            b'zwp_text_input_v3#8.preedit_string("old", 3, 3)', b'zwp_text_input_v3#8.preedit_string("nihon", 5, 5)',
            b'zwp_text_input_v3#9.commit_string("other")', b'zwp_text_input_v3#8.preedit_string("", 0, 0)',
            b'zwp_text_input_v3@8.commit_string("' + '日本'.encode() + b'")', b'')))
        self.assertEqual(ime_events(self.path, 4, 7), {"preedit_string": ["nihon"], "commit_string": []})
        self.assertEqual(ime_events(self.path, 7), {"preedit_string": [], "commit_string": ["日本"]})

    def wayland(self, *events):
        lines = (*SURFACES, b"wl_pointer#12.enter(1, wl_surface#23, 0, 0)",
                 b"wl_keyboard#13.enter(1, wl_surface#23, array[0])", b"wl_keyboard#13.modifiers(1, 0, 0, 0, 0)", *events)
        self.path.write_bytes(b"\n".join((*lines, b"")))
        return wayland_capture(self.path, 1000, 2000)

    @staticmethod
    def frame(time=1010, delta=-27, axis=1, source=1):
        return (f"wl_pointer#12.axis_source({source})".encode(),
                f"wl_pointer#12.axis({time}, {axis}, {delta})".encode(), b"wl_pointer#12.frame()")

    def test_negative_swipe_requires_a_fresh_full_burst_with_the_requested_source_and_modifiers(self):
        def full(*events, alt=False):
            return saw_scroll(self.wayland(*events).scroll, "finger", minimum_px=FULL_SWIPE_PX, alt=alt)

        self.assertTrue(full(*self.frame()))
        self.assertFalse(full())
        self.assertFalse(full(*self.frame(delta=-0.001)))
        self.assertFalse(full(*self.frame(time=999)))  # Delivered after arming, generated before it.
        self.assertFalse(full(*self.frame(time=2001)))
        self.assertFalse(full(*self.frame(time=999, delta=-15), *self.frame()))  # Tail of an old burst.
        stop = (b"wl_pointer#12.axis_stop(1020, 1)", b"wl_pointer#12.frame()")
        self.assertFalse(full(*self.frame(delta=-15), *stop, *self.frame(time=1021, delta=-15)))
        self.assertFalse(full(*self.frame(delta=-15), *self.frame(delta=15)))
        self.assertFalse(full(*self.frame(axis=0)))
        self.assertFalse(full(*self.frame(source=0)))
        self.assertFalse(full(*self.frame(), alt=True))
        alt = (b"wl_keyboard#13.key(2, 1005, 56, 1)", b"wl_keyboard#13.modifiers(2, 8, 0, 0, 0)")
        self.assertTrue(full(*alt, *self.frame(), alt=True))

    def test_hide_control_requires_motion_towards_the_selected_edge(self):
        for direction in (-1, 1):
            events = self.wayland(*self.frame(delta=-30 * direction)).scroll
            self.assertTrue(saw_scroll(events, "finger", direction=direction, minimum_px=80))
            self.assertFalse(saw_scroll(events, "finger", direction=-direction, minimum_px=80))

    def test_focus_observer_cannot_replace_the_pointer_seat_keyboard(self):
        events = (b"wl_seat#5.get_keyboard(new id wl_keyboard#13)",
                  b"wl_seat#5.get_pointer(new id wl_pointer#12)",
                  b"wl_seat#42.get_keyboard(new id wl_keyboard#34)",
                  b"wl_keyboard#34.enter(1, wl_surface#23, array[0])",
                  b"wl_keyboard#34.modifiers(1, 0, 0, 0, 0)")
        alt = (b"wl_keyboard#13.key(2, 1005, 56, 1)", b"wl_keyboard#13.modifiers(2, 8, 0, 0, 0)")
        state = self.wayland(*events, *alt, *self.frame())
        self.assertTrue(saw_scroll(state.scroll, "finger", alt=True))
        self.assertFalse(saw_scroll(state.scroll, "finger"))
        lost = self.wayland(*events, b"wl_keyboard#13.leave(2, wl_surface#23)", *events, *self.frame())
        self.assertFalse(lost.focus)
        self.assertFalse(lost.scroll)

    def test_trace_preserves_focus_and_pointer_context_and_rejected_axes_not_other_keys(self):
        cross = (b"wl_pointer#12.leave(2, wl_surface#23)", b"wl_pointer#12.enter(3, wl_surface#42, 0, 0)")
        other_key = b"wl_keyboard#13.key(2, 1008, 30, 1)"
        state = self.wayland(other_key, *cross, *self.frame())
        self.assertFalse(state.ready)
        self.assertEqual(state.scroll, [])
        trace = scroll_trace(state, 3)
        self.assertEqual({e["event"] for e in trace["before_step"]}, {"keyboard.enter", "pointer.enter"})
        axis = next(e for e in trace["events"] if e["event"] == "pointer.axis")
        self.assertIn("1010", axis["args"])
        self.assertFalse(axis["inside"])
        self.assertNotIn("keyboard.key", [e["event"] for e in trace["events"]])

    def test_swipe_drain_waits_for_client_entry_and_drains_across_the_pty_sample(self):
        states = iter([Capture(focus=True), Capture(focus=True, inside=True, active=True),
                       Capture(focus=True, inside=True, trace=[1]), Capture(focus=True, inside=True, trace=[1]),
                       Capture(focus=True, inside=True, trace=[1, 2]), Capture(focus=True, inside=True, trace=[1, 2]),
                       Capture(focus=True, inside=True, trace=[1, 2])])
        baseline = Mock(side_effect=["stale", "fresh"])
        state, _, value = drain(lambda: next(states), baseline, quiet=0)
        self.assertEqual((state.trace, value), ([1, 2], "fresh"))
        self.assertEqual(baseline.call_count, 2)

    def test_dropped_synthetic_pointer_placement_is_retried_before_arming(self):
        state = Capture(focus=True)
        position = Mock(side_effect=[None, None])

        def read():
            state.inside = position.call_count == 2
            return state

        self.assertIsNotNone(drain(read, lambda: "baseline", position=position, quiet=0, timeout=2))
        self.assertEqual(position.call_count, 2)

    def test_synthetic_swipe_is_never_sent_without_client_acknowledgement(self):
        from contextlib import nullcontext
        results = Results(self.root / "results.json", {})
        check = Check(None, SimpleNamespace(dry=True), "swipe-wayland", results, results.begin("swipe-wayland"))
        check.lab = SimpleNamespace(dir=self.root)
        self.path = check.log
        self.path.parent.mkdir()
        check.display = Mock(x11=False)
        check.display.xi2_capture.return_value = nullcontext(None)
        def place_pointer():
            self.wayland(b"wl_pointer#12.leave(2, wl_surface#23)")
            return {"target": [20, 20], "actual": [0, 0]}

        check.display.prepare_swipe_pointer.side_effect = place_pointer
        with patch("run.drain", side_effect=lambda *args, **kwargs: drain(*args, **kwargs, timeout=0.06)):
            check.swipe_step("off", "test", ("synthetic",), [])
        check.display.prepare_swipe_pointer.assert_called_once()
        check.display.swipe_input.assert_not_called()
        step = check.record["steps"]["off"]
        self.assertEqual(step["status"], "unobserved")
        self.assertIn("pointer.leave", [e["event"] for e in step["swipe_trace"]["events"]])
        self.assertEqual(step["swipe_trace"]["synthetic_pointer_placements"], [{"target": [20, 20], "actual": [0, 0]}])

    def test_xvfb_without_xi2_does_not_assume_focus_or_inject_scroll(self):
        from contextlib import nullcontext
        results = Results(self.root / "results.json", {})
        check = Check(None, SimpleNamespace(dry=True), "swipe-x11", results, results.begin("swipe-x11"))
        check.display = Mock(x11=True)
        check.display.xi2_capture.return_value = nullcontext(None)
        check.swipe_step("reporting-pane", "test", ("click:6",), [], reporting=True)
        check.display.swipe_input.assert_not_called()
        self.assertEqual(check.record["steps"]["reporting-pane"]["status"], "unobserved")

    def test_xi2_requires_focus_entry_and_fresh_nonsynthetic_scroll(self):
        template = {"event": "axis", "device": 6, "source": "finger", "axis": 1, "delta": 2, "mods": 8}
        rows = [{"event": "state", "focused": False, "inside": True}, template | {"time_ms": 1001},
                {"event": "focus-in"}, template | {"time_ms": 900}, template | {"time_ms": 1019},
                template | {"time_ms": 1300, "source": "synthetic"}, template | {"time_ms": 1500}]
        self.path.write_text("".join(json.dumps(row) + "\n" for row in rows))
        state = xi2_capture(self.path, 1000, 2000)
        self.assertEqual([row["time_ms"] for row in state.scroll if row["source"] == "finger"], [1500])
        self.assertTrue(saw_scroll(state.scroll, "finger", alt=True, minimum_px=FULL_SWIPE_PX))
        self.assertFalse(saw_scroll(state.scroll, "finger", minimum_px=FULL_SWIPE_PX))

    def test_hyprland_relaunch_accepts_new_address_for_new_pid(self):
        window = {"pid": 2, "address": "new", "mapped": True, "xwayland": False}
        display = Display(SimpleNamespace(dry=False, name="hyprland", hypr=lambda _: [window]), None, "swipe-wayland")
        display.pid, display.window = 1, "old"
        display.map(2)
        self.assertEqual(display.window, "new")

    def test_pty_observation_rejects_extras_and_truncation(self):
        horizontal = b"\x1b[<66;19;4M\x1b[<75;19;4M"
        self.assertTrue(horizontal_reports(horizontal))
        for data in (b"", b"\x1b[<64;19;4M", horizontal + b"a", horizontal + b"\x1b[<67;19"):
            self.assertFalse(horizontal_reports(data))
        self.assertEqual(pty_bytes({"count": len(horizontal), "hex": horizontal.hex()}), horizontal)
        with self.assertRaisesRegex(ValueError, "budget"):
            pty_bytes({"count": 100, "hex": horizontal.hex()})

    def test_raw_pane_acknowledges_numeric_serial_and_delivers_exact_bytes(self):
        master, slave = os.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 20, 80, 0, 0))
        pane = subprocess.Popen([sys.executable, "-I", "-B", str(LAB / "hardware/pane.py"), str(self.root), "pane"],
                                stdin=slave, stdout=slave)

        def stop():
            pane.terminate()
            pane.wait(timeout=3)
        self.addCleanup(stop)

        def sample(serial, phase):
            mailbox = self.root / "pane.request"
            pending = self.root / "request.next"
            pending.write_text(f"{serial} {phase}\n")
            pending.replace(mailbox)
            until = time.monotonic() + 3
            while time.monotonic() < until:
                ack = self.root / "pane.ack"
                if ack.exists():
                    record = json.loads(ack.read_text())
                    if record["serial"] == serial:
                        return record
                time.sleep(0.02)
            self.fail("no numeric PTY acknowledgment")

        self.assertEqual(sample(1, "input")["grid"], [80, 20])
        token = "日本".encode()
        os.write(master, token)
        self.assertEqual(pty_bytes(sample(2, "sample")), token)

    def test_resume_preserves_finished_attempts(self):
        run = Results(self.path, {"mode": "synthetic"})
        run.begin("theme").update(status="pass")
        run.begin("ime").update(status="interrupted")
        run.flush()
        resumed = Results(self.path, {"mode": "synthetic"})
        self.assertEqual(resumed.checks["theme"]["status"], "pass")
        self.assertEqual(resumed.begin("ime")["attempt"], 2)
        with self.assertRaisesRegex(ValueError, "another kit"):
            Results(self.path, {"mode": "physical"})
        resumed.data["schema"] = 2  # Old pass records have no armed swipe evidence.
        resumed.flush()
        with self.assertRaisesRegex(ValueError, "another kit"):
            Results(self.path, {"mode": "synthetic"})


class GnomeHardwareTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(scratch()))
        self.enterContext(patch.dict(os.environ, {"XDG_SESSION_TYPE": "wayland", "WAYLAND_DISPLAY": "wayland-1",
                                                 "XDG_CURRENT_DESKTOP": "ubuntu:GNOME"}, clear=True))
        self.desktop = Desktop(False, self.root)
        self.check = Check(None, self.desktop, "mixed-dpi", Mock(path=self.root / "results.json"), {"steps": {}})
        self.check.lab = SimpleNamespace(dir=self.root)
        self.check.log.parent.mkdir()
        self.check.sample = Mock(return_value={"grid": [80, 24]})

    def trace(self, *events):
        self.check.log.write_bytes(b"\n".join((*SURFACES, b'wl_output#3.name("A")', b'wl_output@5.name("B")',
                                             b"wl_surface#23.enter(wl_output#3)", b"wl_surface#23.set_buffer_scale(1)",
                                             *events, b"")))

    def test_wayland_identity_and_skips(self):
        self.assertEqual(self.desktop.name, "gnome")
        self.assertFalse(self.desktop.native_x11)
        with patch.object(self.desktop, "hypr", side_effect=AssertionError):
            for name in ("keyboard", "swipe-wayland", "mixed-dpi", "palette"):
                self.check.name = name
                self.check.preflight()
            for name in ("theme", "swipe-x11"):
                self.check.name = name
                with self.assertRaises(Skip):
                    self.check.preflight()
            self.check.picture("start")
            self.assertEqual(self.check.record["steps"]["start"]["screenshot_status"], "skipped")
        for desktop in ("KDE", "notgnome"):
            os.environ["XDG_CURRENT_DESKTOP"] = desktop
            self.assertFalse(Desktop(False, self.root).native_wayland)

    def test_ignores_other_surfaces_released_outputs_and_partial_events(self):
        self.trace(b"wl_surface#33.enter(wl_output#5)", b"wl_surface#23.enter(wl_output#5)")
        self.assertIsNone(self.check.dpi_state())
        with self.check.log.open("ab") as log:
            log.write(b"wl_output#5.release()\nwl_surface#23.leave(wl_output#3)")
        self.assertEqual(wayland_outputs(self.check.log), ({3: "A"}, {3}))
        self.assertIsNone(self.check.output_pair()[1])

    def test_move_requires_output_change_and_fresh_scale(self):
        self.trace()
        self.check.ask = Mock(side_effect=["125", "125", "100", "200"])
        self.assertIsNone(self.check.output_pair()[1])
        start, end = self.check.output_pair()[1]

        def move(*args, armed):
            armed()
            with self.check.log.open("ab") as log:
                log.write(events)

        self.check.action = move
        events = b"wl_surface#33.set_buffer_scale(2)\n"
        self.assertFalse(self.check.move_fixture(end, "", None)[0])
        events = b"wl_surface#23.leave(wl_output#3)\nwl_surface#23.enter(wl_output#5)\n"
        self.assertFalse(self.check.move_fixture(end, "", None)[0])
        self.trace()
        events += b"wl_surface#23.set_buffer_scale(2)\n"
        self.assertTrue(self.check.move_fixture(end, "", None)[0])
        self.assertEqual(end, {"name": "B", "id": 5, "scale": 2})
        events = b"wl_surface#23.leave(wl_output#5)\nwl_surface#23.enter(wl_output#3)\n"
        self.assertFalse(self.check.move_fixture(start, "", None)[0])

    def test_keyboard_works_without_ime_and_rejects_extra_input(self):
        self.check.name = "keyboard"
        self.check.launch = Mock()
        self.check.action = Mock()
        self.check.ask = Mock(side_effect=["Test", "@", "é"])
        self.check.sample = Mock(side_effect=[{"count": 1, "hex": "40"}, {"count": 3, "hex": "c3a90d"}])
        self.assertFalse(self.check.keyboard())
        self.assertEqual(self.check.record["steps"]["AltGr"]["status"], "pass")
        self.assertEqual(self.check.record["steps"]["a dead-key composition"]["status"], "fail")
        self.check.ask = Mock(side_effect=["Test", "", ""])
        with self.assertRaises(Skip):
            self.check.keyboard()

    def test_private_palette_rejects_a_delivery_for_invalid_colors(self):
        (self.root / "config").mkdir()
        self.check.launch = Mock()
        self.check.watch_colors = Mock(return_value=True)
        self.check.colors = Mock(return_value={"background": "#402732", "foreground": "#d5eab8"})
        def delivery(_):
            (self.root / "logs/relay.log").write_text("block.method/set_theme\n")
        with patch("run.pause", side_effect=delivery):
            self.assertFalse(self.check.palette())
        self.assertEqual(self.check.record["steps"]["invalid"]["set_theme_requests"], 1)

    def test_palette_requires_a_fresh_welcome_at_the_same_revision(self):
        (self.root / "config").mkdir()
        audit = self.root / "logs/relay.log"
        audit.write_text("welcome r31\n")
        self.check.record["api_revision"] = 31
        self.check.launch = Mock()
        self.check.lab.stop = Mock()
        self.check.watch_colors = Mock(return_value=True)
        self.check.colors = Mock(side_effect=[{"background": "#402732", "foreground": "#d5eab8"},
                                              {"background": "#172a39", "foreground": "#edcfb3"}])

        def restart(*args, **kwargs):
            with audit.open("a") as log:
                log.write("welcome r41\n")

        def probe_once(probe, message):
            if not probe():
                raise RuntimeError(message)

        with patch("run.pause"), patch("run.relay_start", restart), patch("run.wait_for", probe_once):
            with self.assertRaisesRegex(RuntimeError, "original revision"):
                self.check.palette()
        self.check.lab.stop.assert_called_once_with("relay")

    def test_inotify_preflight_reserves_capacity(self):
        for limit, expected in ((128, 80), (1024, 640), (60, 12)):
            with patch.object(Path, "read_text", return_value=str(limit)):
                self.assertEqual(inotify_threshold(), expected)
        with patch.object(Path, "read_text", side_effect=OSError):
            self.assertEqual(inotify_threshold(), 80)


class ThemeSafetyTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(scratch()))
        self.desktop = FixtureTheme(self.root / "fixture")
        self.starting = self.desktop.source.snapshot()

    def check(self, colors, approve):
        check = Check(None, SimpleNamespace(dry=False), "theme", Mock(path=self.root / "results.json"), {"steps": {}})
        check.source = self.desktop.source
        check.lab = SimpleNamespace(dir=self.root)
        (self.root / "config").mkdir()
        check.launch = Mock()
        check.action = Mock()
        check.colors = Mock(return_value=colors)
        check.picture = Mock()
        check.yes = Mock(return_value=approve)
        return check

    def test_denied_consent_does_not_enter_observation(self):
        check = self.check(self.starting["palette"], False)
        with self.assertRaisesRegex(Skip, "not approved"):
            check.theme()
        self.assertFalse(check.record["steps"]["consent"]["granted"])
        self.assertFalse("return" in check.record["steps"])
        self.assertEqual(check.source.name(), "starting")

    def test_mismatched_baseline_skips_before_asking_for_consent(self):
        check = self.check({"foreground": None, "background": None}, True)
        with self.assertRaisesRegex(Skip, "baseline PTY colors disagree"):
            check.theme()
        check.yes.assert_not_called()

    def test_snapshot_identifies_symlink_swap_and_palette(self):
        self.desktop.switch("alternate")
        after = self.desktop.source.snapshot()
        self.assertEqual(after["palette"]["background"], "#402732")
        self.assertIn("symlink changed", changes(self.starting, after).values())
        self.assertFalse(same_source(self.starting, after))
        self.desktop.switch("starting")
        self.assertTrue(same_source(self.starting, self.desktop.source.snapshot()))

    def test_legacy_root_is_used_by_private_include(self):
        ghostty = self.desktop.source.ghostty
        (ghostty / "config.ghostty").rename(ghostty / "config")
        config = self.root / "private"
        config.mkdir()
        self.desktop.source.connect(config, self.desktop.source.snapshot())
        self.assertEqual((config / "ghostty/config.ghostty").read_text(), f'config-file = "{ghostty / "config"}"\n')

    def test_config_refuses_symlink_outside_sources_without_opening_target(self):
        path = self.desktop.source.ghostty / "outside"
        path.symlink_to(self.root / "canary")
        with patch("theme.os.open") as open_file:
            with self.assertRaisesRegex(ValueError, "leaves the approved"):
                read_source(path, self.desktop.source.allowed)
            open_file.assert_not_called()

    def test_manual_return_mismatch_is_never_fixed_by_the_kit(self):
        check = self.check(self.starting["palette"], True)
        check.last_theme = {"name": "alternate"}
        self.desktop.switch("alternate")
        changed = self.desktop.source.snapshot()
        self.desktop.switch("starting")

        def watch(matches):
            if matches("alternate", changed):
                self.desktop.switch("alternate")  # Simulate the operator, not Check.theme.
                return "alternate", changed, 100, time.monotonic()
            return None

        check.watch_theme = watch
        check.watch_colors = Mock(return_value=True)
        self.assertFalse(check.theme())
        self.assertEqual(check.record["steps"]["return"]["status"], "fail")
        self.assertEqual(check.source.name(), "alternate")


class IsolationTests(unittest.TestCase):
    def test_directories_are_real_private_subdirectories(self):
        root = Path(self.enterContext(scratch()))
        kit = root / "rex-ox-kit"
        self.assertEqual(kit_directories(kit, kit / "out", kit / "scratch"), (kit / "out", kit / "scratch"))
        (kit / "alias").symlink_to(root, target_is_directory=True)
        for out in (root / "outside", Path("/tmp/kit-test"), Path.home() / ".config/rex-gui", kit / "alias/out"):
            with self.subTest(out=out), self.assertRaises(ValueError):
                kit_directories(kit, out, kit / "scratch")
        with self.assertRaises(ValueError):
            kit_directories(kit, kit / "scratch/out", kit / "scratch")

    def test_rejects_protected_destinations_even_inside_the_kit(self):
        root = Path(self.enterContext(scratch())) / "kit"
        blocked = root / "redirected-flatpak"
        with patch.dict(os.environ, {"FLATPAK_USER_DIR": str(blocked)}):
            for out, scratch_dir in ((blocked / "results", root / "scratch"), (root / "results", blocked / "scratch")):
                with self.subTest(out=out, scratch=scratch_dir), self.assertRaisesRegex(ValueError, "installed desktop profiles"):
                    kit_directories(root, out, scratch_dir)
        self.assertFalse(root.exists())

    def test_driver_cache_and_toolkit_overrides_do_not_reach_lab_processes(self):
        root = self.enterContext(scratch())
        redirects = dict.fromkeys(("MESA_SHADER_CACHE_DIR", "__GL_SHADER_DISK_CACHE_PATH", "VK_DRIVER_FILES",
                                   "LIBGL_DRIVERS_PATH", "XCURSOR_PATH", "GSK_CACHE_DIR", "DBUS_SESSION_BUS_ADDRESS",
                                   "FLATPAK_USER_DIR", "XDG_CACHE_HOME"), root + "/host")
        with patch.dict(os.environ, {**redirects, "TMPDIR": root}):
            lab = OwnedLab()
            env = lab.env(VK_ICD_FILENAMES="/private/software.json")
        allowed = {"XDG_CACHE_HOME", "FLATPAK_USER_DIR", "DBUS_SESSION_BUS_ADDRESS"}
        self.assertFalse((set(redirects) - allowed) & set(env))
        self.assertEqual(env["XDG_CACHE_HOME"], str(lab.dir / "cache"))
        self.assertEqual(env["FLATPAK_USER_DIR"], str(lab.dir / "data/flatpak"))
        self.assertEqual(env["DBUS_SESSION_BUS_ADDRESS"], f"unix:path={lab.run}/no-session-bus")
        self.assertEqual(env["VK_ICD_FILENAMES"], "/private/software.json")
        self.assertFalse(Path(root, "host").exists())

    def test_signals_at_cleanup_entry_reap_all_roles_before_checkpoint(self):
        root = Path(self.enterContext(scratch())) / ("é" * 54)
        root.mkdir(mode=0o700)
        sockets = self.enterContext(socket_directory("server.sock", parent=root))
        previous = {sig: signal.getsignal(sig) for sig in cancel.SIGNALS}
        for sig, handler in previous.items():
            self.addCleanup(signal.signal, sig, handler)
        cancel.install()
        for sig in cancel.SIGNALS:
            with self.subTest(signal=sig), patch.object(cancel, "_pending", None):
                desktop = SimpleNamespace(dry=True, scratch=root, display=lambda *_: Mock())
                results = Mock(path=root / "results.json")
                check = Check(SimpleNamespace(rex="fixture"), desktop, "swipe-x11", results, {"steps": {}})
                children = []

                def swipe():
                    self.assertTrue(check.lab.home.is_relative_to(root))
                    for role in ("gui", "xi2", "server"):
                        children.append(check.lab.spawn(role, ["sleep", "60"], check.lab.env()))
                        self.assertTrue((check.lab.dir / "logs" / f"{role}.log").is_file())
                    return True

                def cleanup(lab):
                    signal.raise_signal(sig)
                    original_close(lab)

                original_close = OwnedLab.close
                with (patch.object(check, "swipe", swipe), patch.object(OwnedLab, "close", cleanup),
                      patch.object(OwnedLab, "sock", new_callable=PropertyMock, return_value=sockets / "server.sock"),
                      patch("run.server_start"), patch("run.rex_command", return_value=[]), patch("run.command"),
                      self.assertRaises(KeyboardInterrupt)):
                    check.run()
                self.assertEqual(len(children), 3)
                self.assertTrue(all(p.returncode is not None for p in children))
                self.assertEqual(list(root.glob("q-*")), [])
