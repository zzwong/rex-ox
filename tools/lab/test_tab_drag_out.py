import unittest

from tab_drag_out import REORDER_REPLY_MS, TRANSFER_FOLLOWUPS, classify, compare_requests, read_trace, reorder_read_before_reply
from ownership_audit import RequestAudit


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

    def test_trace_ignores_other_stderr_but_rejects_truncation(self):
        self.assertEqual(read_trace('unrelated\ntab-drag {"event":"release"}\n'), [{"event": "release"}])
        with self.assertRaisesRegex(ValueError, "truncated"):
            read_trace('tab-drag {"event":"truncated"}\n')


if __name__ == "__main__":
    unittest.main()
