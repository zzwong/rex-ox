from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from ownership_probe import ProbeFailure
from presenter_public import PublicTabLab
from presenter_sizing import exact_requests, resize_requests
from presenter_window import (LiveLab, PresenterLab, check_bytes, compare, marker_windows, palette_frames,
                              raised_windows, read_frames)
from terminal_bench import Events


class PresenterWindowTests(unittest.TestCase):
    def test_paint_ids_and_reconnecting_state_are_window_local(self):
        trace = (
            "101 workspace-frame 1\n101 frame 0 0 42\n101 marker RXBENCH10000001\n"
            "102 presenter-frame 2 ready\n103 presenter-frame 2 reconnecting\n"
            "104 workspace-frame 1\n105 presenter-frame 2 ready\n106 presenter-frame 3 read"
        )
        self.assertEqual(read_frames(trace), [
            (101, "workspace", 1, None), (102, "presenter", 2, "ready"),
            (103, "presenter", 2, "reconnecting"), (104, "workspace", 1, None),
            (105, "presenter", 2, "ready"),
        ])

    def test_live_marker_keeps_all_fresh_paint_window_ids(self):
        with TemporaryDirectory() as root:
            trace = Path(root) / "paint"
            trace.write_text("100 workspace-frame 1\n100 marker RXBENCH10000001\n"
                             "101 workspace-frame 2\n101 marker RXBENCH10000001\n"
                             "102 workspace-frame 1\n102 marker RXBENCH20000001\n")
            events = Events(trace)
            self.assertEqual(marker_windows(events, 10000001, 100), {1, 2})
            self.assertEqual(marker_windows(events, 10000001, 101), {2})
            self.assertEqual(marker_windows(events, 10000001, 102), set())
            self.assertEqual(marker_windows(events, 20000001, 101), {1})
            with trace.open("a") as output:
                output.write("103 marker RXBENCH10000002\n")
            with self.assertRaisesRegex(ProbeFailure, "no paint window ID"):
                marker_windows(events, 10000002, 101)

    def test_compares_the_same_checkpoints_and_each_resource(self):
        resources = {"clients": ["connected"], "attachments": {"Lab Alpha": 1},
                     "streams": 1, "grid": [80, 24], "owner": "workspace"}
        baseline = {"open": resources}
        compare(baseline, {"open": dict(resources)})
        for field, extra in [("clients", ["connected"] * 2), ("streams", 2),
                             ("attachments", {"Lab Alpha": 2}), ("grid", [60, 24]), ("owner", None)]:
            with self.subTest(field=field), self.assertRaisesRegex(ProbeFailure, "one-window baseline"):
                compare(baseline, {"open": dict(resources, **{field: extra})})
        with self.assertRaisesRegex(ProbeFailure, "same checkpoints"):
            compare(baseline, {})

    def test_sizing_checks_do_not_hide_duplicates_or_cross_window_requests(self):
        line = "conn 2 control up request block.method/resize block=tag grid=88x21\n"
        parse = lambda text: resize_requests(text, {"tag": "T", "other": "U"})
        expected = {"T": (88, 21)}
        self.assertFalse(exact_requests([], expected))
        self.assertTrue(exact_requests(parse(line), expected))
        for text in (line + line, line.replace("88x21", "89x21"), line.replace("=tag", "=other")):
            with self.subTest(text=text), self.assertRaisesRegex(ProbeFailure, "unexpected or duplicate"):
                exact_requests(parse(text), expected)
        for text in (line.replace("=tag", "=unknown"), line.replace(" grid=88x21", "")):
            with self.subTest(text=text), self.assertRaisesRegex(ProbeFailure, "unexpected block or no grid"):
                parse(text)

    def test_exact_bytes_do_not_accept_swaps_duplicates_or_extra_input(self):
        expected = {"T": b"text", "U": b"\x1b[A", "F": b""}
        self.assertTrue(check_bytes(expected, expected))
        self.assertFalse(check_bytes(dict(expected, U=b"\x1b["), expected))
        for bad in ({"T": b"text", "U": b"\x1b[A", "F": b"x"},
                    dict(expected, T=b"texttext"), dict(expected, T=expected["U"], U=expected["T"])):
            with self.subTest(wire=bad), self.assertRaises(ProbeFailure):
                check_bytes(bad, expected)
        with self.assertRaisesRegex(ProbeFailure, "missing"):
            check_bytes({"T": b"text", "U": b"\x1b[A"}, expected)

    def test_gnome_capture_waits_until_the_banner_is_hidden(self):
        with TemporaryDirectory() as root:
            out = Path(root)
            source = out / "shot.png"
            source.write_bytes(b"fixture")
            display = Mock()
            display.result.side_effect = [False, False, True, True]
            app = SimpleNamespace(lab=object(), display=display, wayland=True, args=SimpleNamespace(out=out))

            def wait(predicate, _description):
                self.assertFalse(predicate(), "the banner should still be visible at the first poll")
                self.assertTrue(predicate())
            app.wait = wait

            def shot(*_args, **_kwargs):
                self.assertEqual(display.result.call_count, 3, "the screenshot must wait for the banner")
                return source

            with patch("presenter_window.kit.shot", side_effect=shot):
                PresenterLab.capture(app, "presenter")
            self.assertEqual((out / "presenter.png").read_bytes(), b"fixture")
            calls = [item.args[0] for item in display.result.call_args_list]
            self.assertIn("bannerBlocked = true", calls[0])
            self.assertIn("bannerBlocked = false", calls[-1])

    def test_palette_probe_counts_presenter_window_and_stage_paints_separately(self):
        trace = read_frames("10 workspace-frame 1\n11 presenter-frame 2 ready\n12 workspace-frame 2\n"
                            "13 workspace-frame 1\n14 presenter-frame 2 ready\n")
        self.assertEqual(palette_frames(trace, 10, 14, 1, 2), {"main": 2, "presenter": 1, "presenter_stage": 1})
        self.assertEqual(palette_frames(trace, 13, 14, 1, 2), {"main": 1, "presenter": 0, "presenter_stage": 0})

    def test_live_retirement_waits_for_a_new_restore_admission(self):
        with TemporaryDirectory() as root:
            trace = Path(root) / "paint"
            prior = "100 post-restore-admitted 1\n101 post-restore-admitted 2\n"
            trace.write_text(prior)
            app = object.__new__(LiveLab)
            app.main_surface, app.presenter, app.trace = 1, 3, trace
            app.restore_admissions = 1
            waits = []

            def wait(predicate, description, **_options):
                waits.append(description)
                if len(waits) == 1:
                    self.assertTrue(predicate(), "the presenter is already gone")
                else:
                    self.assertFalse(predicate(), "a previous admission cannot clear this cycle")
                    trace.write_text(prior + "102 post-restore-admitted 1\n")
                    self.assertTrue(predicate())

            app.wait = wait
            app.windows = lambda: []
            app.retired()
            self.assertEqual(len(waits), 2, "native retirement is not a Restore admission")

    def test_public_window_identity_survives_suspension_but_rejects_duplicates(self):
        app = object.__new__(PublicTabLab)
        app.child = SimpleNamespace(pid=8)
        rows = [(1, 8, "Rex", False), (2, 7, "Other — Tab Window", False)]
        app.windows = lambda: rows
        self.assertIsNone(app.find_presenter())
        rows.append((3, 8, "Lab Presented — Tab Window — Reconnecting…", False))
        self.assertEqual(app.find_presenter(), 3)
        rows.append((4, 8, "Lab Main — Tab Window", False))
        with self.assertRaisesRegex(ProbeFailure, "more than one tab window"):
            app.find_presenter()

    def test_group_raise_distinguishes_a_single_surface_from_both_windows(self):
        group = {1, 2}
        self.assertEqual(raised_windows([2, 3, 1, 4], 3, group), {1})
        self.assertEqual(raised_windows([3, 2, 1, 4], 3, group), group)
        self.assertEqual(raised_windows([1, 2, 4], 3, group), set())


if __name__ == "__main__":
    unittest.main()
