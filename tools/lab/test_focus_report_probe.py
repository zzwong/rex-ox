import unittest

from focus_report_probe import FOCUS_IN, FOCUS_OUT, STATUS_REPLY, matches_step, reports


class FocusReports(unittest.TestCase):
    def test_classifies_focus_in_order_and_counts_status_separately(self):
        self.assertEqual(reports(FOCUS_OUT + STATUS_REPLY + FOCUS_IN + FOCUS_IN),
                         {"focus": "OII", "status_replies": 1, "other_bytes": 0})
        self.assertEqual(reports(STATUS_REPLY), {"focus": "-", "status_replies": 1, "other_bytes": 0})

    def test_incomplete_sequences_and_unrelated_input_count_as_other_bytes(self):
        self.assertEqual(reports(b"x" + STATUS_REPLY + FOCUS_OUT[:-1]),
                         {"focus": "-", "status_replies": 1, "other_bytes": 3})

    def test_quiet_sample_requires_exactly_one_status_reply_and_nothing_else(self):
        for data in (b"", STATUS_REPLY * 2, STATUS_REPLY + b"x", STATUS_REPLY + FOCUS_IN):
            with self.subTest(data=data):
                self.assertFalse(matches_step({"P": reports(data)}, {}))
        self.assertTrue(matches_step({"P": reports(STATUS_REPLY)}, {}))

    def test_switch_fails_for_wrong_order_duplicates_or_missing_target(self):
        expected = {"P": "OI"}
        for tokens in (FOCUS_IN + FOCUS_OUT, FOCUS_OUT + FOCUS_IN * 2, FOCUS_OUT):
            with self.subTest(tokens=tokens):
                self.assertFalse(matches_step({"P": reports(tokens + STATUS_REPLY)}, expected))
        self.assertFalse(matches_step({"Q": reports(STATUS_REPLY)}, expected))

    def test_hidden_pane_sample_includes_quiet_bystanders(self):
        observed = {"P": reports(FOCUS_IN + FOCUS_OUT + STATUS_REPLY), "R": reports(STATUS_REPLY)}
        self.assertTrue(matches_step(observed, {"P": "IO"}))
        observed["R"] = reports(FOCUS_IN + STATUS_REPLY)
        self.assertFalse(matches_step(observed, {"P": "IO"}))
