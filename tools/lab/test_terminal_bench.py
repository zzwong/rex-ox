"""Offline benchmark checks; no Rex server, client window, or display needed."""

import contextlib
import io
import json
import os
import pty
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import unittest
from pathlib import Path
from unittest.mock import Mock, call, patch

from core import Lab
from gnome import Gnome
from lab import lab_vulkan_driver
from terminal_bench import (HERE, BenchError, Events, Usage, amdgpu_clients, bootstrap_gpu_environment,
                            guard_socket_paths, gui_environment, hardware_proof, idle_process_stats, launch_gui,
                            layout, main, parse_args, private_lab, run)
from terminal_keys import controls
from terminal_link import ControlPing
from terminal_tabs import Fixture, destination_paint, interval, route, switch_summary, wire_stats
from terminal_transitions import request_resize
from terminal_workload import BURST_CASES, DEFAULT_CASES, make_ansi, marker, publish, screen


class ScratchTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="rex-ox-bench-test-", dir="/var/tmp")
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)


class DriverTests(ScratchTest):
    def setUp(self):
        super().setUp()
        self.manifest = self.root / "lvp_icd.json"
        self.manifest.touch()
        self.enterContext(patch("lab.lab_vulkan_driver", side_effect=lambda: lab_vulkan_driver(self.root)))

    def test_partial_events_duplicate_markers_and_frame_boundaries(self):
        path = self.root / "events"
        path.write_bytes(b"100 frame\n200 frame 0 1250000 500000\n200 marker RXBENCH0000")
        events = Events(path)
        self.assertFalse(events.seen([42]))
        with path.open("ab") as stream:
            stream.write(b"0042\n201 marker RXBENCH00000042\n205 key x\n210 key y\n300 frame\n")
        self.assertTrue(events.seen([42]))
        self.assertEqual(events.markers[marker(42)], 200)
        self.assertEqual(events.painted_after([42], 199), [200])
        self.assertEqual(events.painted_after([42], 201), [201])
        self.assertIsNone(events.painted_after([42], 202))
        self.assertIsNone(events.painted_after([42, 43], 199))
        self.assertEqual(events.keys, [205])
        stats = events.frame_stats(101, 300)
        self.assertEqual(stats["frames"], 2)
        self.assertEqual(stats["phase_ms_per_frame"]["refresh"]["p50"], 1.25)
        self.assertEqual(events.frame_stats(101, 199)["frames"], 0)

    def test_key_timing_tracks_the_reply_window_and_the_actual_pty_read(self):
        path = self.root / "events"
        path.write_text("1000000 workspace-key 1\n1000000 key x\n2000000 workspace-frame 7\n2000000 frame\n"
                        "3000000 workspace-frame 1\n3000000 frame\n"
                        "9000000 workspace-frame 1\n9000000 frame\n9000000 marker RXBENCH00000042\n")
        events = Events(path).read()
        self.assertEqual(events.key_sample(42, 0, 5_000_000), {
            "inject_to_handler_ms": 1, "inject_to_paint_ms": 9, "handler_to_paint_ms": 8,
            "handler_to_pty_ms": 4, "pty_to_paint_ms": 4, "inject_to_frame_ms": 3, "frame_to_paint_ms": 6})
        for received in (0, 10_000_000):
            with self.assertRaises(BenchError):
                events.key_sample(42, 0, received)
        events.workspace_keys = [(1_000_000, 7)]
        with self.assertRaisesRegex(BenchError, "different windows"):
            events.key_sample(42, 0, 5_000_000)
        events.workspace_keys = [(1_000_000, 1)]
        events.keys.append(1_500_000)
        with self.assertRaises(BenchError):
            events.key_sample(42, 0, 5_000_000)

    def test_first_frame_can_also_be_the_confirmed_paint(self):
        path = self.root / "events"
        path.write_text("10 key x\n20 frame\n20 marker RXBENCH00000042\n")
        self.assertEqual(Events(path).read().key_sample(42, 5, 15)["frame_to_paint_ms"], 0)

    def test_host_idle_counts_exclude_poll_and_reject_hotplug(self):
        from terminal_bench import cpu_idle_sample, idle_exits_per_second
        for state, name in enumerate(("POLL", "C1")):
            d = self.root / f"cpu0/cpuidle/state{state}"
            d.mkdir(parents=True)
            (d / "name").write_text(name)
            (d / "usage").write_text("123")
        _, before = cpu_idle_sample(self.root)
        self.assertEqual(list(before.values()), [123])
        (d / "usage").write_text("133")
        _, after = cpu_idle_sample(self.root)
        self.assertEqual(idle_exits_per_second((1, before), (3, after)), 5)
        self.assertIsNone(idle_exits_per_second((1, before), (3, {})))

    def test_counter_delta_uses_shared_threads(self):
        a = Usage(1_000_000_000, 12, {"1": 4, "2": 101, "4": 7})
        b = Usage(3_000_000_000, 12 + os.sysconf("SC_CLK_TCK"), {"1": 9, "3": 400, "4": 12})
        self.assertEqual(a.delta(b), {"proc_seconds": 2, "gui_cpu_pct": 50, "gui_voluntary_switches": 10,
                                     "gui_voluntary_switches_per_s": 5, "threads_sampled": 2,
                                     "threads_at_edges": [3, 3]})
        self.assertIn(str(os.getpid()), Usage.read(os.getpid()).switches)

    def test_startup_timing_ends_at_last_pane_marker(self):
        path = self.root / "events"
        path.write_text("1000000 frame 0 0 0\n2000000 frame 100000 200000 300000\n"
                        "3000000 frame 100000 300000 700000\n4000000 frame 999999 999999 999999\n")
        events = Events(path).read()
        self.assertEqual(events.startup_timing(0, [3000000, 2000000]), {
            "launch_to_frame_ms": 1, "launch_to_content_ms": 3, "frames_through_content": 3,
            "through_content_ms": {"feed": 0.2, "refresh": 0.5, "paint": 1}})
        with self.assertRaisesRegex(BenchError, "corresponding frame"):
            events.startup_timing(0, [3010000])

    def test_first_key_controls_count_only_pre_handler_frames_in_reply_window(self):
        path = self.root / "events"
        path.write_text("500 workspace-frame 2\n500 frame\n800 workspace-frame 1\n800 frame\n"
                        "1000 workspace-key 1\n1000 key x\n2000 workspace-frame 1\n"
                        "2000 frame\n2000 marker RXBENCH00000042\n")
        sample = Events(path).read().key_sample(42, 0, 1200, pre_handler=True)
        self.assertEqual(sample["pre_handler_frames"], 1)

    def test_controls_reject_worker_writes_outside_the_reply_interval(self):
        path = self.root / "events"
        path.write_text("100 key x\n200 frame\n200 marker RXBENCH00000042\n")
        display = Mock()
        display.tap.return_value = 50
        for written in (149, 201):
            (self.root / "received-42").write_text(json.dumps([150, written]))
            with patch("terminal_keys.time.sleep"), self.assertRaisesRegex(BenchError, "worker write"):
                controls(Mock(), self.root, Mock(), display, Events(path).read(), [42], "shell", "1400x900")

    def test_first_key_controls_select_two_panes_without_altering_regular_cases(self):
        base = ["--rex", sys.executable, "--bin", sys.executable, "--only", "key-idle"]
        args = parse_args(base + ["--backend", "gnome", "--key-controls", "shell"])
        self.assertEqual((args.panes, args.key_samples), ("2", 7))
        self.assertIn("split", layout(self.root, 2))
        self.assertEqual(parse_args(base).key_samples, 20)
        for extra in ([], ["--backend", "gnome", "--link-rtt", "0"], ["--backend", "gnome", "--panes", "8"]):
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                parse_args(base + ["--key-controls", "mutter"] + extra)

    def test_idle_rss_and_cpu_samples_are_separate(self):
        ticks = os.sysconf("SC_CLK_TCK")
        stats = idle_process_stats([(1_000_000_000, 0, 100), (2_000_000_000, ticks, 150), (3_000_000_000, ticks, 125)])
        self.assertEqual(stats["gui_rss_kib"], {"p50": 125, "p95": 150, "max": 150})
        self.assertEqual(stats["idle_cpu_pct"], {"p50": 50, "p95": 100, "max": 100})
        self.assertEqual(stats["idle_samples"][0], {"at_s": 0, "rss_kib": 100})

    def test_startup_cache_is_private_and_warm_launch_reuses_it(self):
        with patch.dict(os.environ, {"TMPDIR": str(self.root), "MESA_SHADER_CACHE_DIR": "/host/mesa",
                                     "MESA_GLSL_CACHE_DIR": "/host/legacy", "MESA_SHADER_CACHE_DISABLE": "true"}):
            lab = private_lab()
            lab.make()
            lab.save({"display": {"kind": "x11", "name": ":19"}, "procs": {}})
            args = parse_args(["--rex", sys.executable, "--bin", sys.executable, "--api-revision", "20"])
            with patch.object(lab, "spawn") as spawn, patch("terminal_bench.endpoint", return_value="unix://lab"):
                for i, mode in ((1, "cold"), (1, "warm"), (2, "cold")):
                    launch_gui(lab, args, lab.dir / f"p{i}", args.bin, "session", "startup", None,
                               name=f"p{i}-{mode}")
            cold, warm, fresh = [c.args[2] for c in spawn.call_args_list]
            self.assertEqual(cold["MESA_SHADER_CACHE_DIR"], str(lab.dir / "p1/cache"))
            self.assertEqual(cold["MESA_SHADER_CACHE_DIR"], warm["XDG_CACHE_HOME"])
            self.assertNotEqual(cold["XDG_CACHE_HOME"], fresh["MESA_SHADER_CACHE_DIR"])
            self.assertNotIn("MESA_GLSL_CACHE_DIR", cold)
            self.assertEqual(cold["MESA_SHADER_CACHE_DISABLE"], "false")
            self.assertEqual(cold["REX_OX_API_REVISION"], "20")

    def test_large_session_cache_is_fresh_unless_explicitly_shared(self):
        with patch.dict(os.environ, {"TMPDIR": str(self.root), "MESA_SHADER_CACHE_DIR": "/host/mesa"}):
            lab = private_lab()
            lab.make()
            lab.save({"display": {"kind": "x11", "name": ":19"}, "procs": {}})
            command = ["--rex", sys.executable, "--bin", sys.executable, "--only", "large-session"]
            with patch.object(lab, "spawn") as spawn, patch("terminal_bench.endpoint", return_value="unix://lab"):
                for i, extra in enumerate(([], [], ["--tab-cache", "shared"], ["--tab-cache", "shared"])):
                    args = parse_args(command + extra)
                    job = lab.dir / f"trial{i}"
                    launch_gui(lab, args, job, args.bin, "session", "large-session", None)
                    env = spawn.call_args.args[2]
                    expected = str((lab.dir if extra else job) / "cache")
                    self.assertEqual(env["XDG_CACHE_HOME"], expected)
                    self.assertEqual(env["MESA_SHADER_CACHE_DIR"], expected)

    def test_private_root_and_gui_environment(self):
        with patch.dict(os.environ, {"TMPDIR": str(self.root), "HOME": str(self.root / "caller"),
                                     "REX_HOME": "https://outside.invalid", "REX_SOCKET": "/not/the/lab.sock",
                                     "REX_TERM_BENCH_LOG": "/not/a/lab/log", "REX_CONFIG": "/not/lab/init.lua",
                                     "DISPLAY": ":123", "WAYLAND_DISPLAY": "host", "XAUTHORITY": "/real/xauth",
                                     "DBUS_SESSION_BUS_ADDRESS": "unix:path=/not/the/lab/bus",
                                     "VK_DRIVER_FILES": "/wrong/icd", "VK_ICD_FILENAMES": "/wrong/icd"}, clear=True):
            lab = private_lab()
            self.assertEqual(lab.dir.stat().st_mode & 0o777, 0o700)
            self.assertNotEqual(lab.dir, private_lab().dir)
            lab.make()
            self.assertNotIn("REX_HOME", lab.env())
            self.assertNotIn("REX_CONFIG", lab.env())
            self.assertNotIn("REX_SOCKET", lab.env())
            self.assertNotIn("REX_TERM_BENCH_LOG", lab.env())
            lab.save({"display": {"kind": "x11", "name": ":19"}, "procs": {}})
            job = lab.dir / "b1"
            sw = gui_environment(lab, job, False, "idle")
            hw = gui_environment(lab, job, True, "idle")
            self.assertEqual(sw.pop("VK_ICD_FILENAMES"), str(self.manifest))
            self.assertEqual(hw, sw)
            self.assertNotIn("VK_DRIVER_FILES", hw)
            self.assertNotIn("DBUS_SESSION_BUS_ADDRESS", hw)
            self.assertNotIn("WAYLAND_DISPLAY", hw)
            self.assertEqual(hw["DISPLAY"], ":19")
            self.assertEqual(hw["XAUTHORITY"], str(lab.dir / "xclient"))
            self.assertEqual(hw["REX_RUNTIME_DIR"], str(lab.rex_run))
            self.assertEqual(hw["REX_TERM_BENCH_LOG"], str(lab.dir / "logs/b1.events"))
            self.assertEqual(hw["XDG_CONFIG_HOME"], str(job / "config"))
            self.assertEqual(hw["REX_GUI_MOTION"], "natural")
            self.assertEqual(gui_environment(lab, job, False, "redraw")["REX_GUI_MOTION"], "off")

    def test_gnome_kit_focus_targets_the_recorded_gui_pid(self):
        display = Gnome(Mock())
        with patch.object(display, "focus_window", return_value=True) as focus:
            display.wait_for_window("Rex Ox", 123)
        focus.assert_called_once_with(123, title="Rex Ox")

    def test_x11_resize_targets_the_trial_pid_not_the_title(self):
        display, child = Mock(), Mock(pid=123)
        args = parse_args(["--rex", sys.executable, "--bin", sys.executable, "--size", "1400x900"])
        request_resize(display, child, args, False)
        request_resize(display, child, args, True)
        self.assertEqual(display.resize_pid.call_args_list, [call(123, 1120, 720), call(123, 1400, 900)])

    def test_gnome_hardware_environment_comes_from_software_gui(self):
        lab = Mock()
        lab.dir = self.root
        lab.children = {"gui": Mock(pid=123)}
        lab.load.return_value = {"procs": {"gui": {"pid": 123}}}
        calls = Mock()
        calls.attach_mock(lab.reap, "reap")
        calls.attach_mock(lab.stop, "stop")
        calls.attach_mock(lab.rex, "rex")
        environ = (f"VK_ICD_FILENAMES={self.manifest}\0WAYLAND_DISPLAY=rexlab\0"
                   "DBUS_SESSION_BUS_ADDRESS=unix:path=/lab/bus\0XDG_CONFIG_HOME=/bootstrap/config\0").encode()
        with (patch("terminal_bench.session", return_value=("123", ["456"])),
              patch("terminal_bench.gui_start") as launch,
              patch.object(Path, "read_bytes", autospec=True, return_value=environ) as read_proc):
            calls.attach_mock(launch, "launch")
            calls.attach_mock(read_proc, "read_proc")
            base = bootstrap_gpu_environment(lab, HERE / "rex-gui")
        self.assertEqual([c[0] for c in calls.mock_calls], ["launch", "read_proc", "reap", "rex"])
        self.assertEqual(launch.call_args.kwargs["vulkan_driver"], self.manifest)
        self.assertTrue(launch.call_args.kwargs["legacy_title"])
        read_proc.assert_called_once_with(Path("/proc/123/environ"))
        lab.reap.assert_called_once_with("gui")
        job = self.root / "b1"
        env = gui_environment(lab, job, True, "key-idle", base)
        self.assertNotIn("VK_ICD_FILENAMES", env)
        self.assertEqual(env["WAYLAND_DISPLAY"], "rexlab")
        self.assertEqual(env["DBUS_SESSION_BUS_ADDRESS"], "unix:path=/lab/bus")
        self.assertEqual(env["XDG_CONFIG_HOME"], str(job / "config"))
        self.assertEqual(env["XDG_STATE_HOME"], str(job / "state"))
        self.assertEqual(env["REX_TERM_BENCH_LOG"], str(self.root / "logs/b1.events"))
        self.assertEqual(base["XDG_CONFIG_HOME"], "/bootstrap/config")
        self.assertEqual(base["VK_ICD_FILENAMES"], str(self.manifest))
        lab.env.assert_not_called()

    def test_software_trials_and_gpu_bootstrap_require_lavapipe(self):
        self.manifest.unlink()
        lab = Mock(dir=self.root)
        lab.env.return_value = {}
        with patch("terminal_bench.display_env", return_value={}):
            with self.assertRaisesRegex(BenchError, "lavapipe.*not found"):
                gui_environment(lab, self.root / "trial", False, "idle")
            self.assertNotIn("VK_ICD_FILENAMES", gui_environment(lab, self.root / "trial", True, "idle"))
        with patch("terminal_bench.session") as session:
            with self.assertRaisesRegex(BenchError, "lavapipe.*not found"):
                bootstrap_gpu_environment(lab, HERE / "rex-gui")
        session.assert_not_called()

    def test_hardware_proof_requires_both_amd_vulkan_and_render_engine_work(self):
        proc = self.root
        (proc / "fd").mkdir()
        (proc / "fdinfo").mkdir()
        fdinfo = proc / "fdinfo/38"
        fd = proc / "fd/38"
        fd.symlink_to("/dev/dri/renderD128")
        maps = proc / "maps"
        maps.write_text("100-200 r-xp 0000 00:00 123 /usr/lib/libvulkan_lvp.so\n")

        def sample(ns):
            fdinfo.write_text(f"drm-driver:\tamdgpu\ndrm-client-id:\t7\ndrm-engine-gfx:\t{ns} ns\n")

        sample(420)
        before = amdgpu_clients(proc)
        self.assertEqual(before, {("/dev/dri/renderD128", "7"): 420})
        sample(750)
        self.assertIsNone(hardware_proof(proc, before))
        with maps.open("a") as stream:
            stream.write("200-300 r-xp 0000 00:00 124 /usr/lib/libvulkan_radeon.so\n")
        self.assertEqual(hardware_proof(proc, before),
                         {"driver": "amdgpu", "render_node": "/dev/dri/renderD128",
                          "vulkan_icd": "libvulkan_radeon.so", "gfx_delta_ns": 330})
        sample(420)
        self.assertIsNone(hardware_proof(proc, before))
        sample(750)
        fd.unlink()
        fd.symlink_to("/dev/dri/card1")
        self.assertIsNone(hardware_proof(proc, before))

    def test_scroll_cases_need_gnome_and_stay_out_of_x11_defaults(self):
        x11 = parse_args(["--rex", sys.executable, "--bin", sys.executable])
        self.assertIn("idle", x11.only)
        self.assertFalse(set(x11.only) & {"scroll-held", "swipe", "swipe-long"})
        gnome = parse_args(["--rex", sys.executable, "--bin", sys.executable, "--backend", "gnome"])
        self.assertEqual(gnome.only, list(DEFAULT_CASES))
        self.assertNotIn("startup", x11.only)
        with (contextlib.redirect_stderr(io.StringIO()) as stderr,
              self.assertRaises(SystemExit) as exit):
            parse_args(["--rex", sys.executable, "--bin", sys.executable, "--only", "swipe"])
        self.assertEqual(exit.exception.code, 2)
        self.assertIn("need --backend gnome", stderr.getvalue())

    def test_new_cases_and_delayed_link_parser(self):
        command = ["--rex", sys.executable, "--bin", sys.executable]
        args = parse_args(command + ["--only", "startup,tab-switch,session-switch,resize,reconnect," + ",".join(BURST_CASES)])
        self.assertEqual(args.only[-4:], list(BURST_CASES))
        args = parse_args(command + ["--link-rtt", "0,40,100,200"])
        self.assertEqual(args.only, ["key-idle", "key-busy"])
        self.assertEqual(args.link_rtt, [0, 40, 100, 200])
        for value in ("0,0", "-2", "41", "", "10,", "1002"):
            with self.subTest(rtt=value), contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                parse_args(command + ["--link-rtt=" + value])
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            parse_args(command + ["--only", "resize", "--link-rtt", "0"])

    def test_smooth_setting_defaults_on_and_can_be_off(self):
        default = parse_args(["--rex", sys.executable, "--bin", sys.executable])
        off = parse_args(["--rex", sys.executable, "--bin", sys.executable, "--smooth", "off"])
        self.assertEqual((default.smooth, off.smooth), ("on", "off"))

    def test_large_session_is_opt_in_and_uses_one_pane_per_tab(self):
        command = ["--rex", sys.executable, "--bin", sys.executable]
        self.assertNotIn("large-session", parse_args(command).only)
        case = command + ["--only", "large-session"]
        self.assertEqual(parse_args(case).tabs, [1, 10, 50, 64])
        self.assertEqual(parse_args(case + ["--tabs", "4,100"]).tabs, [4, 100])
        self.assertEqual(parse_args(case).busy_tabs, "all")
        self.assertEqual(parse_args(case + ["--busy-tabs", "last"]).busy_tabs, "last")
        for extra in (["--tabs", "0"], ["--tabs", "101"], ["--tabs", "8,8"], ["--tabs", "10,"],
                      ["--panes", "both"], ["--only", "large-session,idle"], ["--link-rtt", "40"]):
            with self.subTest(extra=extra), contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                parse_args(case + extra)
        self.assertTrue(parse_args(case + ["--rapid-switches"]).rapid_switches)
        for extra in (["--tabs", "10"], ["--busy-tabs", "last"], ["--rapid-switches"], ["--tab-cache", "shared"]):
            with self.subTest(extra=extra), contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                parse_args(command + extra)

    def test_tab_route_visits_every_tab_then_returns(self):
        for count in (1, 2, 7, 8, 10, 50, 64, 100):
            current = 0
            seen = {0}
            for target, chord in route(count):
                if chord[-1].isdigit():
                    current = int(chord[-1]) - 1
                else:
                    current += {"pagedown": 1, "pageup": -1}[chord[-1]]
                self.assertEqual(current, target)
                seen.add(target)
            self.assertEqual(seen, set(range(count)))
            self.assertEqual(current, 0)

    def test_stale_destination_is_an_error_even_if_new_output_follows(self):
        log = self.root / "events"
        log.write_bytes(b"10 marker RXBENCH00000001\n20 marker RXBENCH00000002\n")
        events = Events(log)
        self.assertIsNone(destination_paint(events, 3, 1, 2, 21))
        self.assertEqual(destination_paint(events, 3, 1, 2, 11), 20)
        with self.assertRaisesRegex(ValueError, "stale destination paint in tab 4"):
            destination_paint(events, 3, 1, 2, 10)

    def test_tab_switch_summary_separates_distance_and_revisits(self):
        self.assertEqual(switch_summary([]), {})
        times = switch_summary([{"visit": visit, "distance": distance, "ms": i}
                                for i, (visit, distance) in enumerate(
                                    [("first", 1), ("first", 1), ("first", 7), ("revisit", 1)])])
        self.assertEqual(times["first_adjacent"], {"count": 2, "p50": 0.5, "p95": 1, "max": 1})
        self.assertEqual(times["first_distant"]["p50"], 2)
        self.assertEqual(times["revisit_adjacent"]["p50"], 3)

    def test_tab_interval_uses_deltas_in_both_directions(self):
        a = {"at_ns": 100, "up": 410, "down": 10, "cpu_s": 1}
        b = {"at_ns": 2_000_000_100, "up": 415, "down": 20, "cpu_s": 4}
        self.assertEqual(interval(a, b), {"seconds": 2, "cpu_pct": 150, "bytes": 15})

    def test_count_only_live_streams_from_the_trial_gui(self):
        log = """00:00:01 conn 1 control down perf welcome r31 client=abc peer=pid:45
00:00:01 conn 2 data down perf data welcome peer=pid:45
00:00:01 conn 3 data down perf data welcome peer=pid:45
00:00:01 conn 4 data down perf data welcome peer=pid:456
00:00:01 traffic 100 2 4
00:00:01 conn 3 data closed
00:00:01 traffic 200 21 42
"""
        self.assertEqual(wire_stats(log, 45),
                         {"at_ns": 200, "api_revision": 31, "streams": 1, "up": 21, "down": 42})
        closed = "00:00:01 conn 2 data closed\n"
        self.assertEqual(wire_stats(log + closed, 45)["streams"], 1)
        with self.assertRaisesRegex(ValueError, "traffic"):
            wire_stats(log.split("00:00:01 traffic")[0], 45)
        for extra in (closed + "00:00:01 traffic 300 21 42\n", log):
            with self.assertRaises(ValueError):
                wire_stats(log + extra, 45)

    def test_only_the_visible_pane_can_change_owners_before_the_sweep(self):
        fixture = Fixture(self.root, "s", ["a", "b"], {"a": None, "b": "other"}, [], [], [], 0)
        with patch("terminal_tabs.owner_map", return_value={"a": "gui", "b": "other"}) as owners:
            fixture.check_hidden(None)
            owners.return_value["b"] = "gui"
            with self.assertRaisesRegex(ValueError, "ownership"):
                fixture.check_hidden(None)

    def test_socket_path_limits_use_bytes_not_characters(self):
        with patch.dict(os.environ, {"TMPDIR": str(self.root / ("λ" * 28))}):
            lab = private_lab()
            with self.assertRaisesRegex(BenchError, "shorter TMPDIR"):
                guard_socket_paths(lab)

    def test_eight_pane_layout_is_balanced(self):
        def size(node):
            if "block" in node:
                self.assertEqual(node["block"]["options"], {"cwd": str(self.root)})
                return 1, 1
            split = node["split"]
            a, b = size(split["before"])
            self.assertEqual((a, b), size(split["after"]))
            return (2 * a, b) if split["direction"] == "horizontal" else (a, 2 * b)
        self.assertEqual(size(layout(self.root, 1)), (1, 1))
        self.assertEqual(size(layout(self.root, 8)), (4, 2))

    def test_pairs_alternate_without_restarting_the_display(self):
        args = parse_args(["--rex", sys.executable, "--bin", sys.executable, "--compare", sys.executable,
                           "--panes", "8", "--size", "large", "--only", "key-busy,idle", "--link-rtt", "0,40",
                           "--repeat", "2", "--quick"])
        self.assertEqual(args.size, "2560x1440")
        lab = Mock(dir=self.root, sock=self.root / "rex-run/server.sock", run=self.root / "run",
                   relay_sock=self.root / "relay.sock")
        display = Mock()
        with (patch("terminal_bench.server_start") as start_server,
              patch("terminal_bench.start_x11", return_value=display) as start_display,
              patch("terminal_bench.warn_default"), patch("terminal_bench.trial", return_value={}) as trial,
              patch("terminal_bench.emit") as emit, contextlib.redirect_stderr(io.StringIO())):
            run(lab, args, None)
        start_server.assert_called_once()
        start_display.assert_called_once_with(lab, args.size)
        display.close.assert_called_once()
        self.assertEqual([c.args[0]["role"] for c in emit.call_args_list[1:]],
                         ["baseline", "candidate", "candidate", "baseline"] * 3)
        self.assertEqual([c.kwargs["rtt"] for c in trial.call_args_list], [0] * 4 + [40] * 4 + [None] * 4)
        self.assertTrue(all(c.args[-1] is display for c in trial.call_args_list))

    def test_gnome_hardware_bootstraps_once_for_all_trials(self):
        args = parse_args(["--rex", sys.executable, "--bin", sys.executable, "--backend", "gnome", "--gpu",
                           "--panes", "both", "--only", "idle", "--quick"])
        lab = Mock(dir=self.root, sock=self.root / "rex-run/server.sock", run=self.root / "run",
                   relay_sock=self.root / "relay.sock")
        base = {"WAYLAND_DISPLAY": "rexlab"}
        with (patch("terminal_bench.server_start"), patch("terminal_bench.Gnome") as gnome,
              patch("terminal_bench.bootstrap_gpu_environment", return_value=base) as bootstrap,
              patch("terminal_bench.warn_default"), patch("terminal_bench.trial", return_value={}) as trial,
              patch("terminal_bench.emit"), contextlib.redirect_stderr(io.StringIO())):
            run(lab, args, None)
        gnome.return_value.start.assert_called_once_with(args.size)
        bootstrap.assert_called_once_with(lab, args.bin)
        self.assertEqual(trial.call_count, 2)
        self.assertTrue(all(c.kwargs["gui_base"] is base for c in trial.call_args_list))


class ControlPingTests(unittest.TestCase):
    def test_ping_uses_matching_pong_not_an_unrelated_frame(self):
        probe = ControlPing(Path("/unused"), 20)
        probe.sock = Mock()
        probe.stream = io.BytesIO(b"\x8a\x08unrelate\x01\x01{\x89\x01!\x80\x01}\x8a\x0812345678")
        with (patch("terminal_link.secrets.token_bytes", side_effect=[b"12345678", b"MASK", b"mask"]),
              patch("terminal_link.time.monotonic_ns", side_effect=[0, 100, 200, 300, 400, 500, 40_000_000])):
            self.assertEqual(probe.sample(), 40)
        for invocation, head, mask, body in zip(probe.sock.sendall.call_args_list,
                                                (b"\x89\x88", b"\x8a\x81"), (b"MASK", b"mask"), (b"12345678", b"!")):
            self.assertEqual(invocation.args[0], head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(body)))

    def test_closed_websocket_fails_instead_of_leaving_out_a_sample(self):
        probe = ControlPing(Path("/unused"), 25)
        probe.sock = Mock()
        probe.stream = io.BytesIO(b"\x88\x00")
        with self.assertRaisesRegex(ValueError, "no matching Rex WebSocket pong"):
            probe.sample()


class LifecycleTests(ScratchTest):
    def setUp(self):
        super().setUp()
        env = patch.dict(os.environ, {"TMPDIR": str(self.root)})
        env.start()
        self.addCleanup(env.stop)

    def make_lab(self):
        lab = private_lab()
        lab.make()
        return lab

    def spawn_python(self, lab, code):
        child = lab.spawn("gui", [sys.executable, "-I", "-B", "-c", code], os.environ)

        def finish():
            child.kill()
            child.wait(timeout=5)

        self.addCleanup(finish)
        return child

    def test_rejects_nonsticky_shared_writable_ancestor_before_creating_scratch(self):
        shared = self.root / "shared"
        shared.mkdir()
        tmpdir = shared / "nested"
        shared.chmod(0o777)
        with patch.dict(os.environ, {"TMPDIR": str(tmpdir)}):
            with self.assertRaisesRegex(BenchError, "shared-writable without the sticky bit"):
                private_lab()
            self.assertFalse(tmpdir.exists())
            shared.chmod(0o1777)
            self.assertEqual(private_lab().dir.parent, tmpdir / "rex-lab")

    def test_rejects_symlink_as_lab_root(self):
        target = self.root / "target"
        target.mkdir()
        (self.root / "rex-lab").symlink_to(target, target_is_directory=True)
        with self.assertRaisesRegex(BenchError, "unsafe benchmark scratch directory"):
            private_lab()
        self.assertEqual(list(target.iterdir()), [])

    def test_failed_first_journal_write_still_cleans_up_in_main(self):
        lab = self.make_lab()
        child = Mock(pid=345, returncode=None, args=[sys.executable])

        def launch(*_args):
            lab.spawn("gui", [sys.executable], os.environ)

        def save(_state):
            self.assertIs(lab.children["gui"], child)
            raise OSError("disk full")

        args = parse_args(["--rex", sys.executable, "--bin", sys.executable])
        with (patch("terminal_bench.parse_args", return_value=args),
              patch("terminal_bench.private_lab", return_value=lab),
              patch("terminal_bench.signal.signal") as set_signal, patch("terminal_bench.run", side_effect=launch),
              patch.object(lab, "save", side_effect=save), patch("terminal_bench.subprocess.Popen", return_value=child),
              patch("terminal_bench.os.waitid", return_value=object()),
              patch("terminal_bench.group_running", return_value=False),
              patch("terminal_bench.os.killpg") as killpg, contextlib.redirect_stderr(io.StringIO())):
            with self.assertRaisesRegex(OSError, "disk full"):
                main()
        set_signal.assert_any_call(signal.SIGCHLD, signal.SIG_DFL)
        self.assertFalse(lab.dir.exists())
        self.assertFalse(lab.children)
        self.assertEqual(killpg.call_args_list, [call(child.pid, signal.SIGTERM), call(child.pid, signal.SIGKILL)])
        child.wait.assert_called_once_with()

    def test_exited_child_is_not_reaped_by_check_and_cleanup_does_not_sleep(self):
        lab = self.make_lab()
        child = self.spawn_python(lab, "raise SystemExit(7)")
        self.assertEqual(Lab(lab.name).load()["procs"], {})
        self.assertEqual(lab.load()["procs"]["gui"]["pid"], child.pid)
        os.waitid(os.P_PID, child.pid, os.WEXITED | os.WNOWAIT)
        with self.assertRaisesRegex(BenchError, r"exited \(7\) while waiting for paint"):
            lab.check_process(child, "paint")
        self.assertIsNone(child.returncode)
        # Nothing in a corrupt journal should affect the owned group or leftovers scan.
        lab.state_file.write_text('{"procs":{"xvfb":{"pid":12}},')

        def signal_owned(pid, _sig):
            self.assertEqual(pid, child.pid)
            os.waitid(os.P_PID, pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)

        with (patch("terminal_bench.os.killpg", side_effect=signal_owned) as killpg,
              patch("terminal_bench.time.sleep") as sleep,
              patch.object(lab, "leftovers", return_value=["456 escaped helper"]) as leftovers,
              contextlib.redirect_stderr(io.StringIO()) as stderr):
            self.assertEqual(lab.cleanup(), 1)
            self.assertEqual(child.returncode, 7)
            lab.reap("gui")
        self.assertEqual(killpg.call_args_list, [call(child.pid, signal.SIGTERM), call(child.pid, signal.SIGKILL)])
        self.assertIn("456 escaped helper", stderr.getvalue())
        leftovers.assert_called_once_with()
        sleep.assert_not_called()
        self.assertFalse(lab.children)

    def test_term_grace_then_kill_before_reaping_leader_with_live_descendants(self):
        lab = self.make_lab()
        child = Mock(pid=345, returncode=None)
        lab.children["server"] = child
        calls = Mock()
        calls.attach_mock(child.wait, "reap")
        with (patch("terminal_bench.os.waitid", return_value=object()) as waitid,
              patch("terminal_bench.os.killpg") as killpg,
              patch("terminal_bench.group_running", side_effect=[True, False]) as running,
              patch("terminal_bench.time.monotonic", side_effect=[0, 3, 3])):
            calls.attach_mock(killpg, "signal")
            calls.attach_mock(running, "running")
            lab.reap("server")
            lab.stop("server")
        self.assertEqual(calls.mock_calls, [call.signal(345, signal.SIGTERM), call.running(345),
                                            call.signal(345, signal.SIGKILL), call.running(345), call.reap()])
        self.assertEqual(waitid.call_args_list, [call(os.P_PID, 345, os.WEXITED | os.WNOHANG | os.WNOWAIT)] * 4)
        child.poll.assert_not_called()
        self.assertFalse(lab.children)

    def test_refuses_to_signal_an_already_reaped_child_and_checks_other_roles(self):
        for external in (False, True):
            with self.subTest(external_waitpid=external):
                lab = self.make_lab()
                child = self.spawn_python(lab, "pass")
                if external:
                    os.waitpid(child.pid, 0)
                    self.assertIsNone(child.returncode)
                else:
                    child.wait(timeout=5)
                other = Mock(pid=1 << 30, returncode=None)
                lab.children["extra-role"] = other
                real_waitid = os.waitid

                def waitid(kind, pid, flags):
                    return object() if pid == other.pid else real_waitid(kind, pid, flags)

                with (patch("terminal_bench.os.waitid", side_effect=waitid),
                      patch("terminal_bench.os.killpg") as killpg,
                      patch("terminal_bench.group_running", return_value=False),
                      contextlib.redirect_stderr(io.StringIO()) as stderr):
                    self.assertEqual(lab.cleanup(), 1)
                self.assertIn(f"process {child.pid} was already reaped", stderr.getvalue())
                self.assertIn("nothing left running", stderr.getvalue())
                self.assertEqual(killpg.call_args_list, [call(other.pid, signal.SIGTERM),
                                                        call(other.pid, signal.SIGKILL)])
                other.wait.assert_called_once_with()
                self.assertFalse(lab.children)


# A passing wait ends in about 0.1 s. The budget only has to outlast a stalled
# CI guest, where the worker and this reader can both be off CPU for seconds.
PTY_WAIT = 30


class WorkloadTests(ScratchTest):
    def start_worker(self, case, *, samples=0, updates=0, pane=0, controls=False):
        folder = self.root / case
        folder.mkdir()
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        try:
            termios.tcsetwinsize(slave, (12, 50))
            child = subprocess.Popen([sys.executable, "-I", "-B", str(HERE / "terminal_workload.py"), case,
                                      str(folder), str(pane), "531", "532", "533", "0.1", "20", str(samples), str(updates),
                                      *(["--key-controls"] if controls else [])],
                                     stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
        finally:
            os.close(slave)

        def stop():
            child.kill()
            child.wait(timeout=5)

        self.addCleanup(stop)
        (folder / "prepare").touch()
        data = bytearray()

        def expect(value):
            return self.expect_pty(master, data, value)

        expect(marker(531))
        return folder, master, expect

    def test_hidden_tab_output_and_input_receipt(self):
        folder, master, expect = self.start_worker("large-session", pane=1)
        (folder / "start-1").touch()
        expect(b"\x1b[3;1H000000000000")
        (folder / "stop").touch()
        expect(marker(532))
        os.write(master, b"xx")
        expect(marker(534))
        (folder / "finish").touch()
        deadline = time.monotonic() + PTY_WAIT
        while not (folder / "keys-1").exists() and time.monotonic() < deadline:
            time.sleep(0.01)
        self.assertGreater(json.loads((folder / "done-1").read_text())["bytes"], 0)
        self.assertEqual(json.loads((folder / "keys-1").read_text()), {"keys": 2, "grid": [50, 12]})

    def expect_pty(self, master, data, value):
        deadline = time.monotonic() + PTY_WAIT
        while value not in data:
            remaining = deadline - time.monotonic()
            # Check queued output once more if the reader was descheduled across the deadline.
            if select.select([master], [], [], max(0, remaining))[0]:
                data.extend(os.read(master, 65536))
            if remaining <= 0:
                break
        self.assertIn(value, data)
        return bytes(data)

    def test_pty_reads_queued_marker_after_reader_delay(self):
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        token = marker(532)
        real_select = select.select

        def delayed_select(read, write, error, timeout):
            result = real_select(read, write, error, 0)
            if timeout > 0:
                self.assertFalse(result[0])
                os.write(slave, token[8:])
                self.assertEqual(real_select(read, write, error, 5)[0], [master])
            return result

        # Output became readable after an empty poll, while the reader was off CPU.
        with (patch.object(select, "select", side_effect=delayed_select),
              patch.object(time, "monotonic", side_effect=[0, 0, PTY_WAIT + 1])):
            self.assertEqual(self.expect_pty(master, bytearray(token[:8]), token), token)

    def test_seq_finishes_with_a_single_visible_marker(self):
        folder, _, expect = self.start_worker("seq")
        (folder / "start").touch()
        output = expect(marker(532))
        self.assertIn(b"18\r\n19\r\n20\r\n", output)
        self.assertEqual(output.count(marker(532)), 1)

    def test_key_worker_reports_receipt_times_without_input_text(self):
        for case in ("key-idle", "key-busy"):
            with self.subTest(case=case):
                folder, master, expect = self.start_worker(case)
                (folder / "start").touch()
                start = time.monotonic_ns()
                os.write(master, b"xx")
                expect(marker(534))
                end = time.monotonic_ns()
                deadline = time.monotonic() + PTY_WAIT
                while not (folder / "received-534").exists() and time.monotonic() < deadline:
                    time.sleep(0.01)
                first, second = [json.loads((folder / f"received-{i}").read_text()) for i in (533, 534)]
                self.assertTrue(start <= first <= second <= end)

    def test_second_control_worker_confirms_key_and_marker_write(self):
        folder, master, expect = self.start_worker("key-idle", pane=1, controls=True)
        (folder / "start").touch()
        start = time.monotonic_ns()
        os.write(master, b"x")
        expect(marker(533))
        receipt = folder / "received-533"
        deadline = time.monotonic() + PTY_WAIT
        while not receipt.exists() and time.monotonic() < deadline:
            time.sleep(0.01)
        read, written = json.loads(receipt.read_text())
        self.assertTrue(start <= read <= written <= time.monotonic_ns())

    def test_raw_key_produces_next_marker_during_redraw(self):
        folder, master, expect = self.start_worker("key-busy")
        (folder / "start").touch()
        os.write(master, b"x")
        expect(marker(533))
        os.write(master, b"x")
        expect(marker(534))
        self.assertIn(b"\x1b[12;1H", screen(50, 12, 0, 2))
        self.assertNotIn(b"\x1b[1;1H", screen(50, 12, 0, 2))
        self.assertNotEqual(screen(50, 12, 0, 1), screen(50, 12, 1, 1))

    def test_busy_redraw_keeps_probe_row_after_a_late_shrink(self):
        folder, master, expect = self.start_worker("key-busy")
        ready = expect(marker(531))
        self.assertIn(b"\x1b[?7l", ready)
        self.assertNotIn(b"\x1b[12;1H", ready)
        (folder / "start").touch()
        expect(screen(50, 12, 1, 2))
        termios.tcsetwinsize(master, (8, 28))
        expect(screen(28, 8, 0, 2))
        os.write(master, b"x")
        expect(marker(533))

    def test_bursts_write_the_expected_protocol_then_the_completion_marker(self):
        for case, wire in zip(BURST_CASES, ("λ界e\u0301".encode(), b"\x1b[1;3;4;38;2;", b"\x1b_Ga=T,f=32,", b"\x1b[?2026h")):
            with self.subTest(case=case):
                folder, _, expect = self.start_worker(case, samples=1, updates=2)
                (folder / "start").touch()
                publish(folder / "step-0", [532])
                output = expect(b"\x1b[?2026l" if case == "sync-burst" else marker(532))
                self.assertLess(output.index(wire), output.index(marker(532)))
                if case == "sync-burst":
                    self.assertLess(output.index(marker(532)), output.index(b"\x1b[?2026l"))

    def test_resize_marker_requires_a_changed_pty_grid(self):
        folder, master, expect = self.start_worker("resize", samples=1)
        (folder / "start").touch()
        publish(folder / "step-0", [532])
        self.assertFalse(select.select([master], [], [], 0.1)[0])
        termios.tcsetwinsize(master, (14, 44))
        expect(marker(532))
        report = folder / "step-0-0"
        deadline = time.monotonic() + PTY_WAIT
        while not report.exists() and time.monotonic() < deadline:
            time.sleep(0.005)
        self.assertEqual(json.loads(report.read_text())["cols"], 44)
        self.assertEqual(json.loads(report.read_text())["rows"], 14)

    def test_ansi_input_is_fixed_and_has_mixed_styles(self):
        path = self.root / "ansi.txt"
        make_ansi(path, 12)
        body = path.read_bytes()
        make_ansi(path, 12)
        self.assertEqual(path.read_bytes(), body)
        self.assertEqual(body.count(b"\n"), 12)
        self.assertIn(b"\x1b[48;2;", body)
        self.assertIn("λ漢字".encode(), body)


if __name__ == "__main__":
    unittest.main()
