import argparse
from contextlib import contextmanager
import os
import sys
from types import SimpleNamespace
from unittest.mock import Mock, mock_open, patch
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import float_drag_out as driver
from float_drag_out import (CASES, FixtureX11, FloatDragLab, check_placement, classify, first_window_grids,
                            grids_fit, no_sizing_writes, opens_pane_window, private_x11_backend,
                            reachable_title, relative_layout, settled_resizes, validate_fixture_args)
from ownership_fixture import Sample
from smoke import Failed, Rect


def event(kind, position, *, outside=False, surface=7, decision=None):
    return {"event": kind, "surface": surface, "position": position, "outside": outside,
            "scale": 1.25, "size": [800, 600], "button": "Left", "float_release": decision}


class FloatReleaseTests(unittest.TestCase):
    press = event("press-float-header", [100, 100])
    away = event("motion", [820, 100], outside=True)
    release = event("release", [820, 100], outside=True, decision="outside")
    target = (1025, 125)

    def outcome(self, *events, target=None):
        return classify([self.press, *events], target or self.target)["outcome"]

    def test_one_source_release_classifies_the_actual_point(self):
        self.assertEqual(self.outcome(self.release), "outside-release")
        drop = event("release", [180, 100], decision="inside")
        self.assertEqual(self.outcome(drop, target=(225, 125)), "inside-release")
        self.assertEqual(self.outcome(self.away, drop, target=(225, 125)), "returned-release")

    def test_motion_cannot_fill_in_for_a_missing_or_stale_release(self):
        self.assertEqual(self.outcome(self.away), "unobserved-release")
        stale = event("release", self.press["position"], decision="inside")
        self.assertEqual(self.outcome(self.away, stale), "wrong-release-position")
        nonfinite = {**self.release, "position": [float("nan"), 100]}
        self.assertEqual(self.outcome(self.away, nonfinite), "unusable-release")
        self.assertEqual(self.outcome(self.away, {**self.release, "size": [810, 600]}), "unusable-release")

    def test_duplicates_and_other_surfaces_are_unusable(self):
        other = {**self.release, "surface": 8}
        self.assertEqual(self.outcome(other), "unusable-release")
        self.assertEqual(self.outcome(self.release, other), "unusable-release")
        self.assertEqual(self.outcome(self.release, self.release), "unusable-release")

    def test_escape_requires_both_a_real_release_and_an_ignored_decision(self):
        esc = event("escape", self.away["position"], outside=True)
        self.assertEqual(self.outcome(self.away, esc), "unobserved-release")
        self.assertEqual(self.outcome(self.away, esc, self.release), "decision-mismatch")
        ignored = {**self.release, "float_release": "ignored"}
        self.assertEqual(self.outcome(self.away, esc, ignored), "escape-outside")

    def test_escape_return_requires_held_motion_inside_after_escape(self):
        esc = event("escape", self.away["position"], outside=True)
        motion = event("motion", [180, 220])
        release = event("release", motion["position"], decision="ignored")
        target = (225, 275)
        self.assertEqual(self.outcome(self.away, esc, motion, release, target=target), "escape-returned")
        self.assertEqual(self.outcome(self.away, motion, esc, release, target=target), "ignored-release")
        unpressed = {**motion, "button": None}
        self.assertEqual(self.outcome(self.away, esc, unpressed, release, target=target), "ignored-release")

    def test_ignored_release_without_escape_does_not_qualify(self):
        lost = event("activation-loss", self.away["position"], outside=True)
        self.assertEqual(self.outcome(self.away, lost, {**self.release, "float_release": "ignored"}), "ignored-release")
        self.assertEqual(self.outcome(self.away, {**self.release, "float_release": "inside"}), "decision-mismatch")

    def test_tab_trace_does_not_qualify_a_float_header(self):
        tab = {**self.press, "event": "press-toolbar"}
        self.assertEqual(classify([tab, self.away, self.release], self.target)["outcome"], "unknown-source")


class PaneWindowTests(unittest.TestCase):
    def test_first_window_grid_does_not_use_the_source_preview_or_a_later_layout(self):
        trace = ("1 size-layout 11 pane 20x5 180x110 36\n"
                 "2 size-layout 12 other 80x10 610x130 0\n"
                 "3 size-layout 12 pane 11x2 110x60 0\n"
                 "4 size-layout 12 pane 20x5 180x110 0\n")
        self.assertEqual(first_window_grids(trace, 11, ["pane", "other", "absent"]), [(11, 2), (80, 10), None])

    def test_every_split_grid_must_fit_the_pty_not_just_the_first_pane(self):
        required = [(22, 6), (14, 4)]
        self.assertTrue(grids_fit([(22, 6), (14, 5)], required, exact=False))
        self.assertFalse(grids_fit([(22, 6), (14, 5)], required, exact=True))
        self.assertFalse(grids_fit([(22, 6), (13, 5)], required, exact=False))
        self.assertFalse(grids_fit([(22, 6), None], required, exact=False))
        self.assertFalse(grids_fit([(22, 6)], required, exact=False))

    def test_only_outside_release_opens_a_pane_window(self):
        self.assertEqual({case for case in CASES if opens_pane_window(case, False)},
                         {"left", "right", "top", "bottom", "edge", "across-other"})
        self.assertFalse(any(opens_pane_window(case, True) for case in CASES))

    def test_x11_placement_checks_the_release_and_accepts_screen_edge_clamping(self):
        screen = (1600, 1000)
        self.assertTrue(check_placement(Rect(642, 277, 320, 300), (800, 300), screen))
        self.assertTrue(check_placement(Rect(2, 0, 320, 300), (20, 2), screen))
        self.assertTrue(check_placement(Rect(1282, 700, 320, 300), (1598, 998), screen))
        self.assertFalse(check_placement(Rect(1282, 920, 320, 300), (1598, 998), screen))
        self.assertFalse(check_placement(Rect(642, 277, 320, 300), (1200, 300), screen))
        self.assertFalse(check_placement(Rect(2, -50, 320, 300), (20, 2), screen))


class ManagedFixtureTests(unittest.TestCase):
    def test_reserved_panel_and_horizontal_overlap_are_required_for_a_reachable_title(self):
        work = Rect(0, 48, 1600, 1002)
        self.assertTrue(reachable_title(Rect(620, 48, 400, 300), work))
        self.assertTrue(reachable_title(Rect(-250, 60, 400, 300), work))
        self.assertFalse(reachable_title(Rect(620, 30, 400, 300), work))
        self.assertFalse(reachable_title(Rect(1550, 60, 400, 300), work))
        self.assertFalse(reachable_title(Rect(620, 1030, 400, 300), work))

    def test_managed_windows_use_client_list_not_reparenting_frames(self):
        display = object.__new__(FixtureX11)
        display.dpy = 17
        display.root = Mock(return_value=1)
        display.property = Mock(return_value=[101, 102])
        display.atom = Mock(return_value=12)
        display._window_pid = Mock(side_effect=[4001, 4002])
        display.x = Mock()

        def fetch(_dpy, wid, name):
            name.value = {101: b"Rex", 102: b"Other Lab Window"}[wid]
            return 1

        display.x.XFetchName.side_effect = fetch

        @contextmanager
        def trap():
            yield lambda: False

        display._trap_window_errors = trap
        self.assertEqual(display._named_windows(with_pid=True),
                         [(101, "Rex", 4001), (102, "Other Lab Window", 4002)])
        display.property.assert_called_once_with(1, "_NET_CLIENT_LIST")
        display.x.XQueryTree.assert_not_called()
        self.assertEqual(display.x.XFree.call_count, 2)

    def test_managed_frame_excludes_client_shadows_or_includes_wm_decorations(self):
        check = object.__new__(driver.FloatCheck)
        check.args = SimpleNamespace(xfwm=Path("synthetic/xfwm4"))
        check.display = Mock()
        with patch.object(driver.DragCheck, "frame", return_value=Rect(100, 40, 400, 300)):
            check.display.property.return_value = [10, 10, 8, 12]
            self.assertEqual(check.frame(101), Rect(110, 48, 380, 280))
            check.display.property.side_effect = [[], [2, 2, 20, 2]]
            self.assertEqual(check.frame(101), Rect(98, 20, 404, 322))

    def test_panel_publishes_both_struts_before_mapping(self):
        display = object.__new__(FixtureX11)
        display.dpy = 17
        display.x = Mock()
        display.x.XCreateSimpleWindow.return_value = 101
        display.root = Mock(return_value=1)
        display.atom = Mock(return_value=55)
        display.set_property = Mock()
        display._flush = Mock()
        self.assertEqual(display.panel(), 101)
        properties = {call.args[1]: call.args[3] for call in display.set_property.call_args_list}
        self.assertEqual(properties["_NET_WM_STRUT"], [0, 0, 48, 0])
        self.assertEqual(properties["_NET_WM_STRUT_PARTIAL"], [0, 0, 48, 0, 0, 0, 0, 0, 0, 1599, 0, 0])
        self.assertEqual(properties["_NET_WM_WINDOW_TYPE"], [55])
        display.x.XMapWindow.assert_called_once_with(17, 101)

    def test_maximize_checks_native_state_and_panel_adjusted_geometry(self):
        check = Mock(spec=driver.FloatCheck)
        check.args = SimpleNamespace(xfwm=Path("synthetic/xfwm4"), window_state="maximized")
        check.source = 101
        check.display = Mock()
        check.display.atom.side_effect = [31, 32]
        check.display.property.return_value = [31, 32]
        check.work_area = Rect(0, 48, 1600, 1002)
        check.frame.return_value = check.work_area
        check.wait_for.side_effect = lambda _what, predicate: self.assertTrue(predicate())
        driver.FloatCheck.set_window_state(check)
        check.display.message.assert_called_once_with(101, "_NET_WM_STATE", [1, 31, 32, 1])
        self.assertEqual(check.wait_for.call_count, 2)
        check.window_eval.assert_not_called()

    def test_backend_override_is_scoped_even_on_failure(self):
        original = driver.kit.backend
        with self.assertRaisesRegex(RuntimeError, "fixture"):
            with private_x11_backend(True):
                self.assertIsNot(driver.kit.backend, original)
                raise RuntimeError("fixture")
        self.assertIs(driver.kit.backend, original)
        with private_x11_backend(False):
            self.assertIs(driver.kit.backend, original)

    def test_float_relay_always_keeps_per_leaf_size_metadata(self):
        lab = object.__new__(FloatDragLab)
        with patch("float_tab_gui.FloatLab.spawn", return_value="child") as spawn:
            self.assertEqual(lab.spawn("relay-A", ["relay.py", "--audit-requests"], {}), "child")
        self.assertEqual(spawn.call_args.args[1], ["relay.py", "--audit-size-requests"])

    def test_managed_bus_address_stays_in_the_private_lab_environment(self):
        lab = object.__new__(FloatDragLab)
        lab.fixture_bus = "unix:path=synthetic/bus"
        with patch("float_tab_gui.FloatLab.env", return_value={"HOME": "synthetic/home"}):
            self.assertEqual(lab.env(), {"HOME": "synthetic/home", "DBUS_SESSION_BUS_ADDRESS": lab.fixture_bus})


class DividerTrafficTests(unittest.TestCase):
    expected = {"first": (30, 12), "second": (20, 6), "third": (20, 5)}

    def requests(self):
        return [f"block.method/resize block={block} grid={cols}x{rows}"
                for block, (cols, rows) in self.expected.items()]

    def test_exactly_one_settled_resize_per_changed_leaf(self):
        requests = self.requests()
        self.assertTrue(settled_resizes(["session.view", "session.resize_pane", *requests], self.expected))
        self.assertFalse(settled_resizes(requests + requests[:1], self.expected))
        self.assertFalse(settled_resizes(requests[:-1], self.expected))
        self.assertFalse(settled_resizes(requests + ["block.method/resize block=tile grid=80x24"], self.expected))
        self.assertFalse(settled_resizes([*requests[:-1], "block.method/resize block=third grid=19x5"], self.expected))
        self.assertFalse(settled_resizes([*requests, "block.method/resize"], self.expected))

    def test_unconfirmed_interval_forbids_every_sizing_and_input_write(self):
        allowed = ["session.view", "session.resize_pane"]
        self.assertTrue(no_sizing_writes(allowed))
        for bad in [*self.requests(), "session.own_block blocks=second", "block.method/write", "client.key"]:
            with self.subTest(bad=bad):
                self.assertFalse(no_sizing_writes([*allowed, bad]))


class ComposedDividerTests(unittest.TestCase):
    def run_fixture(self, *, early_write=False, duplicate=False, retire=False):
        check = Mock(spec=driver.FloatCheck)
        check.source = 10
        check.display = Mock()
        check.sid = "synthetic-session"
        check.layer = "synthetic-layer"
        check.tiled_block = "tile"
        check.source_surface = 7
        check.card_blocks = [f"block:00000000-0000-0000-0000-{i:012d}" for i in range(1, 4)]
        check.card_block = check.card_blocks[0]
        check.backend = "x11"
        check.reader = SimpleNamespace(selected_revision=30)
        check.lab = SimpleNamespace(dir=Path("synthetic/lab"))
        check.bounds = Mock()
        check.bounds.read.return_value = {"lent-float:synthetic-layer": Rect(0, 0, 20, 20)}
        check.audits = {"A": Mock()}
        check.size_trace = Mock()
        check.size_trace.stat.return_value.st_size = 0
        check.start_at.return_value = (100, 100)
        check.targets.return_value = ((900, 100), (900, 100))
        check.detached.return_value = (20, Rect(0, 0, 400, 300))
        check.buffer.return_value = Rect(0, 0, 400, 300)
        check.view.return_value = {"revision": 1}
        check.attachments.return_value = {"GUI": "connected"}
        check.layer_ratio.return_value = .6
        prior = [Sample(80, 24, 0, 0, 0), *(Sample(20, 8, 0, 0, 0) for _ in range(3))]
        changed = [prior[0], *(Sample(30 if i == 0 else 15, 8, 0, 0, 0) for i in range(3))]
        resizes = [f"block.method/resize block={driver.block_tag(block)} grid={sample.columns}x{sample.rows}"
                   for block, sample in zip(check.card_blocks, changed[1:], strict=True)]
        phase = 0
        hold = {"method": "session.resize_pane", "nth": 1, "ms": driver.DIVIDER_REPLY_MS}

        def fixture_details():
            requests = ["session.resize_pane"] if phase >= 2 else []
            if phase == 2 and early_write:
                requests += resizes[1:2]
            if phase >= 3:
                requests += resizes + (resizes[:1] if duplicate else [])
            return requests

        def audit():
            text = str(hold) if phase >= 1 else ""
            if phase >= 2:
                text += "\ncaptured the held reply\n"
            if phase >= 3:
                text += "released the held reply\n"
            return text + "".join(f"conn 1 control up request-name {request}\n" for request in fixture_details())

        def wait(what, predicate):
            nonlocal phase
            if what == "divider reply delay to arm":
                phase = 1
            elif what == "the divider reply to be captured":
                phase = 2
            elif what == "the divider confirmation":
                phase = 3
            result = predicate()
            self.assertTrue(result, what)
            return result

        check.wait_for.side_effect = wait
        check.audits["A"].read_text.side_effect = audit
        check.requests.side_effect = lambda _pos, details=False: {
            "A": [line if details else line.split()[0] for line in fixture_details()]}
        check.samples.side_effect = lambda: changed if phase >= 3 else prior
        check.window_ids.side_effect = lambda: {10} if phase == 0 or retire else {10, 20}
        trace = "".join(f"1 size-layout 8 {block} {sample.columns}x{sample.rows} 400x300 0\n"
                        for block, sample in zip(check.card_blocks, changed[1:], strict=True))
        check.size_trace.open = mock_open(read_data=trace)
        bounds = Mock()
        bounds.wait_for.return_value = Rect(200, 0, 8, 300)
        with patch.object(driver, "BoundsFile", return_value=bounds), patch.object(driver, "publish"), \
                patch.object(driver.time, "sleep"), patch.object(driver, "emit"):
            driver.FloatCheck.check_divider_after_drop(check, "right")
        check.restore.assert_called_once_with(20)

    def test_native_followup_sequence_restores_only_after_confirmed_settled_sizes(self):
        self.run_fixture()

    def test_an_unconfirmed_second_leaf_resize_fails(self):
        with self.assertRaisesRegex(Failed, "unconfirmed divider wrote"):
            self.run_fixture(early_write=True)

    def test_duplicate_settled_resize_fails(self):
        with self.assertRaisesRegex(Failed, "exactly one settled resize"):
            self.run_fixture(duplicate=True)

    def test_automatic_return_instead_of_divider_resize_fails(self):
        with self.assertRaisesRegex(Failed, "retired the pane window"):
            self.run_fixture(retire=True)


class FixtureArgumentTests(unittest.TestCase):
    def args(self, **overrides):
        return SimpleNamespace(**{"xfwm": None, "backend": "x11", "window_state": "floating", "case": None,
                                  "divider_after_drop": False, "split": False, "trace_only": False,
                                  "clip": False, **overrides})

    def validate(self, **overrides):
        parser = argparse.ArgumentParser()
        parser.error = Mock(side_effect=ValueError)
        with patch.object(Path, "is_file", return_value=True), patch.object(os, "access", return_value=True):
            validate_fixture_args(parser, self.args(**overrides))

    def test_existing_bare_x11_and_gnome_flags_keep_working(self):
        self.validate()
        self.validate(backend="gnome", window_state="maximized")
        with self.assertRaises(ValueError):
            self.validate(window_state="maximized")

    def test_private_xfwm_enables_only_the_supported_managed_x11_rows(self):
        self.validate(xfwm=Path("synthetic/xfwm4"), window_state="maximized")
        self.validate(xfwm=Path("synthetic/xfwm4"), window_state="maximized", case=["edge"])
        for overrides in ({"backend": "gnome"}, {"window_state": "maximized", "case": ["right"]}):
            with self.subTest(overrides=overrides), self.assertRaises(ValueError):
                self.validate(xfwm=Path("synthetic/xfwm4"), **overrides)
        parser = argparse.ArgumentParser()
        parser.error = Mock(side_effect=ValueError)
        with patch.object(Path, "is_file", return_value=False), self.assertRaises(ValueError):
            validate_fixture_args(parser, self.args(xfwm=Path("synthetic/missing")))

    def test_divider_followup_requires_split_and_a_real_outside_drop(self):
        self.validate(split=True, divider_after_drop=True, case=["right"])
        self.validate(split=True, divider_after_drop=True, window_state="maximized", backend="gnome")
        self.validate(split=True, divider_after_drop=True, window_state="maximized", xfwm=Path("synthetic/xfwm4"))
        for overrides in ({"split": False}, {"trace_only": True}, {"clip": True}, {"case": ["inside"]}):
            with self.subTest(overrides=overrides), self.assertRaises(ValueError):
                self.validate(**{"split": True, "divider_after_drop": True, **overrides})


class FloatLayoutTests(unittest.TestCase):
    def test_normalizing_server_rects_preserves_the_split(self):
        split = {"direction": "horizontal", "ratio": 0.5,
                 "before": {"rect": [0.25, 0.2, 0.25, 0.6], "block_id": "first"},
                 "after": {"rect": [0.5, 0.2, 0.25, 0.6], "block_id": "second"}}
        tree = {"rect": [0.25, 0.2, 0.5, 0.6], "split": split}
        moved = {"rect": [0.5, 0.3, 0.5, 0.6], "split": {**split,
                 "before": {**split["before"], "rect": [0.5, 0.3, 0.25, 0.6]},
                 "after": {**split["after"], "rect": [0.75, 0.3, 0.25, 0.6]}}}
        self.assertEqual(relative_layout(tree, tree["rect"]), relative_layout(moved, moved["rect"]))
        moved["split"]["ratio"] = 0.6
        self.assertNotEqual(relative_layout(tree, tree["rect"]), relative_layout(moved, moved["rect"]))
        self.assertEqual(tree["split"]["after"]["rect"], [0.5, 0.2, 0.25, 0.6])


if __name__ == "__main__":
    unittest.main()
