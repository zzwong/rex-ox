import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from float_drag_out import classify, relative_layout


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
