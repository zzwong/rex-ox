import argparse
from io import StringIO
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import tab_drag_out as driver
from tab_drag_out import (REORDER_REPLY_MS, TRANSFER_FOLLOWUPS, classify, compare_requests, product_requests,
                          read_trace, reorder_read_before_reply, unprimed_requests, with_size_owner)
from managed_x11 import MAXIMIZE_FLAGS
from ownership_audit import RequestAudit, SizeRequestAudit, identity_tag
from resume_audit import block_tag
from smoke import Failed, Rect


def event(kind, x=20, y=20, *, surface=7, button="Left", outside=None):
    if outside is None:
        outside = x is not None and (not 0 <= x < 900 or not 0 <= y < 600)
    return {"event": kind, "surface": surface, "position": [x, y], "size": [900, 600], "button": button,
            "outside": outside}


class ClassifierTests(unittest.TestCase):
    def setUp(self):
        self.press = event("press-toolbar")

    def classify(self, *events, backend="x11"):
        return classify([self.press, *events], backend)

    def test_negative_and_far_edges_are_outside(self):
        for x, y in ((-1, 20), (20, -1), (900, 20), (20, 600), (920, 650)):
            with self.subTest(x=x, y=y):
                proof = self.classify(event("release", x, y))
                self.assertEqual(proof["outcome"], "outside-release")
                self.assertEqual(proof["position"], [x, y])

    def test_shadow_is_outside_even_when_the_point_is_inside_the_surface(self):
        shadow = event("motion", 882, outside=True)
        proof = self.classify(shadow, event("release", 882, outside=True), backend="gnome")
        self.assertEqual(proof["outcome"], "outside-release")
        self.assertEqual(self.classify(shadow, event("motion", 200), event("release", 200),
                                       backend="gnome")["outcome"], "returned-release")

    def test_release_without_a_press_or_on_another_surface_is_not_a_drop(self):
        self.assertEqual(classify([event("release", -1)], "x11")["outcome"], "unknown-source")
        proof = self.classify(event("motion", -1), event("release", -1, surface=8))
        self.assertEqual(proof["source_releases"], 0)
        self.assertEqual(proof["outcome"], "lost-grab")
        self.assertIsNone(proof["position"])

    def test_escape_while_held_outside_is_distinct_from_an_outside_release(self):
        proof = self.classify(event("motion", -25), event("escape", -25), event("cancel", -25),
                              event("release", -25))
        self.assertEqual(proof["outcome"], "escape-outside")
        self.assertEqual(proof["source_releases"], 1)
        self.assertEqual(proof["position"], [-25, 20])

    def test_escape_held_inside_is_not_escape_outside(self):
        proof = self.classify(event("motion", 100), event("escape", 100), event("cancel", 100),
                              event("release", 100))
        self.assertNotEqual(proof["outcome"], "escape-outside")
        self.assertEqual(proof["outcome"], "cancelled-with-release")

    def test_cancel_followed_by_release(self):
        proof = self.classify(event("motion", 930), event("activation-loss", 930), event("cancel", 930),
                              event("release", 930), backend="gnome")
        self.assertEqual(proof["outcome"], "cancelled-with-release")
        self.assertEqual(proof["position_from"], "last-surface-motion")

    def test_cancel_without_release(self):
        proof = self.classify(event("motion", 930), event("activation-loss", 930), event("cancel", 930),
                              backend="x11")
        self.assertEqual(proof["outcome"], "lost-grab")
        self.assertEqual(proof["source_releases"], 0)

    def test_buttonless_motion_alone_marks_lost_grab(self):
        proof = self.classify(event("motion", 930), event("motion", 930, button=None))
        self.assertEqual(proof["outcome"], "lost-grab")

    def test_return_before_release_only_needs_one_outside_motion(self):
        proof = self.classify(event("motion", 920), event("motion", 200), event("release", 200))
        self.assertEqual(proof["outcome"], "returned-release")
        self.assertEqual(proof["position"], [200, 20])

    def test_wayland_uses_only_the_last_motion_of_the_source(self):
        proof = self.classify(event("motion", 920), event("motion", 40, surface=8),
                              event("release", 20), backend="gnome")
        self.assertEqual(proof["outcome"], "outside-release")
        self.assertEqual(proof["position"], [920, 20])
        self.assertEqual(proof["position_from"], "last-surface-motion")
        self.assertEqual(self.classify(event("release", 920), backend="gnome")["outcome"], "unusable-release")

    def test_blur_and_missing_button_explain_a_lost_release(self):
        for loss in (event("activation-loss", 930), event("motion", 930, button=None)):
            self.assertEqual(self.classify(event("motion", 930), loss, event("cancel"))["outcome"], "lost-grab")
        self.assertEqual(self.classify(event("motion", 930))["outcome"], "unobserved-release")
        self.assertEqual(self.classify(event("release", 930), event("release", 930))["outcome"], "unusable-release")

    def test_invalid_or_stale_position_is_not_usable(self):
        bad = event("release", None)
        self.assertEqual(self.classify(bad)["outcome"], "unusable-release")
        legacy = event("release", 920)
        del legacy["outside"]
        self.assertEqual(self.classify(legacy)["outcome"], "unusable-release")
        proof = self.classify(event("motion", -1, button=None), event("release", -1), backend="gnome")
        self.assertIsNone(proof["position"])


class DriverTests(unittest.TestCase):
    def test_requests_include_order_and_counts_but_no_payload(self):
        audit = RequestAudit(1)
        data = {"type": "request", "method": "block.method", "payload": {"method": "write", "arg": "PRIVATE"}}
        self.assertEqual(audit(data, True), "request-name block.method/write")
        self.assertEqual(audit({"type": "request", "method": "not a method"}, True), "request-name unknown")
        self.assertTrue(compare_requests({"source": ["session.move_window", "session.view"]},
                                         {"source": ["session.move_window", "session.view"]}))
        self.assertFalse(compare_requests({"source": []}, {"source": ["session.view"]}))
        self.assertFalse(compare_requests({"source": ["session.view", "session.move_window"]},
                                          {"source": ["session.move_window", "session.view"]}))

    def test_reorder_read_must_precede_the_release_on_the_same_connection(self):
        hold = f"00:00:00 conn 1 control up holding the reply to session.move_window for {REORDER_REPLY_MS} ms\n"
        read = "00:00:00 conn 1 control up request-name session.view\n"
        reply = "00:00:00 conn 1 control down released the held reply at 520000000 ns after 500000000 ns\n"
        self.assertTrue(reorder_read_before_reply(hold + read + reply))
        for audit in (hold + reply, hold + reply + read, hold + read, read + hold + reply,
                      hold + read.replace("conn 1", "conn 2") + reply,
                      hold + read + reply.replace("conn 1", "conn 2")):
            self.assertFalse(reorder_read_before_reply(audit), audit)

    def test_transfer_comparison_still_checks_mutation_count_and_actor(self):
        move = "session.transfer_window"
        baseline = {"A": [move, "session.view"], "B": ["data.connect"]}
        for traced, expected in [({"A": ["session.view", move], "B": []}, True),
                                 ({"A": [move, move], "B": []}, False),
                                 ({"A": [], "B": [move]}, False),
                                 ({"A": [move, "unknown"], "B": []}, False)]:
            self.assertEqual(compare_requests(baseline, traced, ignore=TRANSFER_FOLLOWUPS), expected)

    def test_product_drop_and_restore_allow_reads_and_pty_size_reports_only(self):
        baseline = {"A": ["session.view", "block.method/resize"], "B": []}
        self.assertTrue(product_requests(baseline))
        for method in ("session.move_window", "session.transfer_window", "session.focus_window",
                       "session.focus_block", "session.close_window", "block.close", "data.connect", "unknown"):
            for actor in baseline:
                self.assertFalse(product_requests({**baseline, actor: [*baseline[actor], method]}), (actor, method))

    def test_unprimed_audit_requires_one_claim_and_one_matching_resize_for_the_target(self):
        session, block = "session-fixture", "pane-fixture"
        audit = SizeRequestAudit(1)
        claim = audit({"type": "request", "method": "session.own_block", "payload": {
            "session_id": session, "block_ids": [block], "ignored": "PRIVATE"}}, True)
        resize = audit({"type": "request", "method": "block.method", "payload": {
            "method": "resize", "block_id": block, "args": {"columns": 80, "rows": 24}}}, True)
        claim = claim.removeprefix("request-name ")
        resize = resize.removeprefix("request-name ")
        self.assertEqual(claim, f"session.own_block session={identity_tag(session)} blocks={block_tag(block)}")
        self.assertEqual(resize, f"block.method/resize block={block_tag(block)} grid=80x24")
        expected = [claim, resize, "session.view"]
        for source, peer, ok in [(expected, ["session.view"], True), (expected[1:], [], False),
                                 ([claim, resize.replace("80x24", "81x24")], [], False),
                                 ([claim, resize, resize], [], False),
                                 ([*expected, "session.focus_window"], [], False), (expected, [resize], False)]:
            self.assertEqual(unprimed_requests({"A": source, "B": peer}, session, block, (80, 24)), ok)

    def test_unprimed_view_changes_only_owner_and_revision(self):
        pane = {"block_id": "pane-fixture", "owner": None}
        before = {"revision": 5, "active_window_id": "alpha", "windows": [{"window_id": "beta", "layers": [
            {"kind": "tiled", "blocks": [pane]}], "focused_block_id": "pane-fixture"}]}
        after = with_size_owner(before, "beta", "pane-fixture", "gui")
        self.assertIsNone(pane["owner"])
        self.assertEqual(after["revision"], 6)
        self.assertEqual(after["active_window_id"], "alpha")
        self.assertEqual(after["windows"][0]["layers"][0]["blocks"], [{"block_id": "pane-fixture", "owner": "gui"}])
        with self.assertRaisesRegex(Failed, "already owned"):
            with_size_owner(after, "beta", "pane-fixture", "gui")

    def test_product_inside_drop_requires_one_mutation_from_the_source(self):
        for mutation in ("session.move_window", "session.transfer_window"):
            follows = mutation == "session.transfer_window"
            self.assertEqual(product_requests({"A": [mutation, "session.view"], "B": []}, mutation), not follows)
            self.assertFalse(product_requests({"A": [], "B": [mutation]}, mutation))
            self.assertFalse(product_requests({"A": [mutation, mutation], "B": []}, mutation))
            self.assertEqual(product_requests({"A": [mutation, "session.focus_window"], "B": []}, mutation), follows)
            self.assertFalse(product_requests({"A": ["session.focus_window", mutation], "B": []}, mutation))

    def test_trace_ignores_other_stderr_but_rejects_truncation(self):
        self.assertEqual(read_trace('unrelated\ntab-drag {"event":"release"}\n'), [{"event": "release"}])
        with self.assertRaisesRegex(ValueError, "truncated"):
            read_trace('tab-drag {"event":"truncated"}\n')


class FixtureParser(argparse.ArgumentParser):
    def error(self, message):
        raise ValueError(message)


class ManagedX11Tests(unittest.TestCase):
    def args(self, **extra):
        return SimpleNamespace(**{"xfwm": None, "backend": "x11", "window_state": "floating",
                                  "clip": False, "shots": None, "product": False, "layout": None, **extra})

    def validate(self, **extra):
        parser = FixtureParser()
        with patch("managed_x11.os.access", return_value=True), \
                patch.object(Path, "is_file", return_value=True):
            driver.validate_fixture_args(parser, self.args(**extra))

    def test_maximized_x11_needs_explicit_private_xfwm_in_both_modes(self):
        for product in (False, True):
            with self.subTest(product=product):
                self.validate(xfwm=Path("synthetic/xfwm4"), window_state="maximized", product=product)
                with self.assertRaisesRegex(ValueError, "require GNOME or --xfwm"):
                    self.validate(window_state="maximized", product=product)
        self.validate()
        self.validate(backend="gnome", window_state="maximized")
        self.validate(backend="gnome", window_state="tiled")

    def test_private_xfwm_rejects_wayland_tiling_and_missing_or_nonexecutable_paths(self):
        xfwm = Path("synthetic/xfwm4")
        with self.assertRaisesRegex(ValueError, "requires X11"):
            self.validate(xfwm=xfwm, backend="gnome")
        with self.assertRaisesRegex(ValueError, "tiled windows require"):
            self.validate(xfwm=xfwm, window_state="tiled")
        for exists, executable in ((False, True), (True, False)):
            with patch.object(Path, "is_file", return_value=exists), \
                    patch("managed_x11.os.access", return_value=executable), \
                    self.assertRaisesRegex(ValueError, "executable private Xfwm path"):
                parser = FixtureParser()
                driver.validate_fixture_args(parser, self.args(xfwm=xfwm))

    def test_managed_product_uses_above_and_rejects_floating_only_clip(self):
        xfwm = Path("synthetic/xfwm4")
        self.validate(xfwm=xfwm, window_state="maximized", product=True, layout=["above"])
        with self.assertRaisesRegex(ValueError, "non-floating windows use above"):
            self.validate(xfwm=xfwm, window_state="maximized", product=True, layout=["left"])
        with self.assertRaisesRegex(ValueError, "floating X11"):
            self.validate(xfwm=xfwm, window_state="maximized", product=True, clip=True, shots=Path("synthetic/shots"))

    def test_maximizing_uses_ewmh_instead_of_gnome_keys(self):
        check = Mock(spec=driver.DragCheck)
        check.args = self.args(xfwm=Path("synthetic/xfwm4"), window_state="maximized")
        with patch.object(driver, "maximize_source") as maximize:
            driver.DragCheck.set_window_state(check)
        maximize.assert_called_once_with(check)
        check.keys.assert_not_called()
        check.window_eval.assert_not_called()

    def test_both_drivers_share_visible_frame_geometry(self):
        check = object.__new__(driver.DragCheck)
        check.args = self.args(xfwm=Path("synthetic/xfwm4"))
        check.backend = "x11"
        check.display = Mock()
        check.buffer = Mock(return_value=Rect(100, 40, 400, 300))
        check.display.property.return_value = [10, 10, 8, 12]
        self.assertEqual(check.frame(101), Rect(110, 48, 380, 280))
        check.args.xfwm = None
        self.assertEqual(check.frame(101), Rect(100, 40, 400, 300))

    def test_maximized_edge_targets_the_reserved_panel_not_offscreen_right(self):
        check = Mock(spec=driver.DragCheck)
        check.args = self.args(xfwm=Path("synthetic/xfwm4"), window_state="maximized")
        check.backend = "x11"
        check.surface = Rect(0, 48, 1600, 1002)
        check.source, check.peer, check.other = 101, 102, 103
        check.frame.return_value = check.surface
        for case in ("edge", "escape", "return"):
            with self.subTest(case=case):
                target = driver.DragCheck.drag(check, "toolbar", case, (200, 80), (300, 80), False)
                self.assertEqual(target, (200, 46))
        self.assertIn(unittest.mock.call((200, 50)), check.move.call_args_list)

    def test_open_and_cancels_reject_a_frame_or_flag_change_during_the_drag(self):
        for case, outcome, checkpoint in (("edge", "outside-release", "after_open"),
                                         ("return", "returned-release", "after_cancel"),
                                         ("escape", "escape-outside", "after_cancel")):
            for change in ("frame", "horizontal", "vertical"):
                with self.subTest(case=case, change=change):
                    check = Mock(spec=driver.ProductDrag)
                    check.args = self.args(xfwm=Path("synthetic/xfwm4"), window_state="maximized")
                    check.source, check.backend, check.sid = 101, "x11", "session"
                    check.work_area = Rect(0, 48, 1600, 1002)
                    check.frame.return_value = check.work_area
                    check.display = Mock()
                    check.display.property.return_value = [1, 2]
                    check.display.atom.side_effect = dict(zip(MAXIMIZE_FLAGS, (1, 2))).__getitem__
                    check.observe_maximized_source.side_effect = lambda *args: (
                        driver.ProductDrag.observe_maximized_source(check, *args))
                    check.view.return_value = {"revision": 10}
                    check.audits = {}
                    check.trace = Mock()
                    check.trace.open.return_value = StringIO()
                    check.trace.stat.return_value.st_size = 0
                    check.tab_window.return_value = 102 if case == "edge" else None
                    check.wait_for.side_effect = lambda _what, predicate: predicate()
                    def drag(*_args):
                        if change == "frame":
                            check.frame.return_value = Rect(1, 48, 1599, 1002)
                        else:
                            check.display.property.return_value = [2 if change == "horizontal" else 1]
                        return 200, 46

                    check.drag.side_effect = drag
                    with patch.object(driver, "classify", return_value={"outcome": outcome}), \
                            patch.object(driver.time, "sleep"), \
                            self.assertRaisesRegex(Failed, f"retain its maximized frame and flags at {checkpoint}"):
                        driver.ProductDrag.product_case(check, "above", case, "tab")
                    check.close_tab_window.assert_not_called()

    def test_managed_placement_allows_wm_position_but_requires_work_area_and_controls(self):
        check = Mock(spec=driver.ProductDrag)
        check.args = self.args(xfwm=Path("synthetic/xfwm4"))
        check.backend = "x11"
        check.work_area = Rect(0, 48, 1600, 1002)
        check.surface = Rect(90, 90, 840, 670)
        check.display = Mock()
        check.display.property.return_value = [0, 48, 1600, 1002]
        check.frame.return_value = Rect(700, 200, 840, 670)
        check.buffer.return_value = check.frame.return_value
        check.wait_for.side_effect = lambda _what, predicate: self.assertTrue(predicate())
        bounds = Mock()
        controls = {f"tab:{name}": Rect(10 + 50 * i, 10, 40, 30)
                    for i, name in enumerate(("restore", "min", "max", "close"))}
        state = controls.copy()
        def wait(what, predicate):
            return predicate(state) or self.fail(f"missing {what}")

        bounds.wait.side_effect = wait
        info = driver.ProductDrag.placement(check, 101, (200, 46), bounds, "tab")
        self.assertEqual(info["initial_bounds"], [700, 200, 840, 670])
        self.assertEqual(set(info["control_hit_rects"]), set(controls))
        for key in controls:
            with self.subTest(missing=key), self.assertRaisesRegex(AssertionError, "all managed tab window controls"):
                state = {k: v for k, v in controls.items() if k != key}
                driver.ProductDrag.placement(check, 101, (200, 46), bounds, "tab")
        for bad in (Rect(820, 10, 30, 30), Rect(10, 10, 0, 30), Rect(10, -1, 40, 30)):
            # A center inside is not sufficient, and an empty target is unusable.
            state = {**controls, "tab:restore": bad}
            with self.subTest(bad=bad), self.assertRaisesRegex(Failed, "unusable hit rectangle"):
                driver.ProductDrag.placement(check, 101, (200, 46), bounds, "tab")
        check.display.property.return_value = [0, 0, 1600, 1050]
        with self.assertRaisesRegex(Failed, "reserved panel work area changed"):
            driver.ProductDrag.placement(check, 101, (200, 46), bounds, "tab")


if __name__ == "__main__":
    unittest.main()
