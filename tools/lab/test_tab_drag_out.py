import unittest

from tab_drag_out import (REORDER_REPLY_MS, TRANSFER_FOLLOWUPS, classify, compare_requests, product_requests,
                          read_trace, reorder_read_before_reply, unprimed_requests, with_size_owner)
from ownership_audit import RequestAudit, SizeRequestAudit, identity_tag
from resume_audit import block_tag
from smoke import Failed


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
            self.assertTrue(product_requests({"A": [mutation, "session.view"], "B": []}, mutation))
            self.assertFalse(product_requests({"A": [], "B": [mutation]}, mutation))
            self.assertFalse(product_requests({"A": [mutation, mutation], "B": []}, mutation))
            self.assertFalse(product_requests({"A": [mutation, "session.focus_window"], "B": []}, mutation))

    def test_trace_ignores_other_stderr_but_rejects_truncation(self):
        self.assertEqual(read_trace('unrelated\ntab-drag {"event":"release"}\n'), [{"event": "release"}])
        with self.assertRaisesRegex(ValueError, "truncated"):
            read_trace('tab-drag {"event":"truncated"}\n')


if __name__ == "__main__":
    unittest.main()
