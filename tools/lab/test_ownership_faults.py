"""Check that the late-reply oracles reject stale and misrouted results."""

import json
import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

from ownership_audit import identity_tag
from ownership_faults import LateReplies, appeared, input_matches, sized, take_for_session, taken
from ownership_fixture import Fixture
from ownership_probe import ProbeFailure


class LateReplyOracleTests(unittest.TestCase):
    def test_complete_input_allows_two_cross_sender_interleavings(self):
        self.assertTrue(input_matches((0, 1, 2, 3), [0, 2, 1, 3]))
        self.assertTrue(input_matches((1, 3, 0, 2), [0, 2, 1, 3]))

    def test_pending_input_is_not_complete(self):
        self.assertFalse(input_matches((1,), [0, 1, 3]))

    def test_input_must_not_duplicate_reorder_or_spill_to_standby(self):
        for order, expected in [((0, 0), [0]), ((2, 0), [0, 2]), ((1,), []), ((2,), [0])]:
            with self.subTest(order=order), self.assertRaises(ProbeFailure):
                input_matches(order, expected)

    def test_ordered_ack_agrees_with_counts_and_excludes_raw_input(self):
        fixture = Fixture("/var/tmp", "1", "epoch", mode="ordered")
        header = ["epoch", "1", 1, 80, 21, 2, 1, 0]
        self.assertEqual(fixture.read_ack([*header, [0, 1, 2]], 1).order, (0, 1, 2))
        for invalid in ([0, 2], [0, 1, 4], "jKj", [0, 1, True]):
            with self.subTest(invalid=invalid), self.assertRaisesRegex(ValueError, "order"):
                fixture.read_ack([*header, invalid], 1)

    def test_a_size_request_and_a_take_name_the_block_they_target(self):
        q, other = "aaaaaaaaaaaa", "bbbbbbbbbbbb"
        take = f"conn 4 control up request session.own_block session=abc blocks={q}"
        self.assertTrue(taken(take, q))
        self.assertFalse(taken(take, other))
        self.assertFalse(taken(f"conn 4 control up request block.method/resize block={q} grid=1x2", q))
        self.assertFalse(taken(f"conn 4 control up request session.own_block session=abc blocks={other}", q))
        self.assertTrue(sized(f"conn 4 control up request block.method/resize block={q} grid=101x14", q))
        self.assertFalse(sized(f"conn 4 control up request block.method/resize block={other} grid=101x14", q))

    def test_take_for_session_distinguishes_other_requests_and_sessions(self):
        session = "synthetic-session"
        tag = identity_tag(session)
        self.assertTrue(take_for_session(f"session.own_block session={tag} blocks=abc,def", session))
        self.assertFalse(take_for_session(f"session.own_block session={tag}x blocks=abc", session))
        self.assertFalse(take_for_session(f"session.attach session={tag}", session))

    def test_wanted_attach_rejects_a_take_before_release(self):
        case = LateReplies.__new__(LateReplies)
        case.a, case.b, case.peer = MagicMock(), MagicMock(), MagicMock()
        case.sessions = {"S": "synthetic-session"}
        case.blocks = {"U": "u"}
        case.live = {"Q"}
        case.revisions = {"S": 2}
        case.attest_focus = MagicMock()
        case.checkpoint = MagicMock(return_value={})
        gate = case.arm = MagicMock()
        gate.return_value.release.side_effect = ProbeFailure("release reached")
        case.painted_tokens = {"Q": "token"}
        tag = identity_tag(case.sessions["S"])
        case.a.requests.return_value = [f"session.own_block session={tag} blocks=abc"]
        with patch("ownership_faults.View.read", return_value=SimpleNamespace(revision=1)), \
             patch("ownership_faults.shown", return_value=True):
            with self.assertRaisesRegex(ProbeFailure, "A claimed S before accepting the switch"):
                case.wanted_attach()
        gate.return_value.release.assert_not_called()

    def test_a_transient_obsolete_pane_is_not_hidden_by_the_final_bounds(self):
        with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR", "/var/tmp")) as directory:
            path = Path(directory) / "bounds"
            old = {"id": "pane-split-right:old", "x": 0, "y": 0, "w": 10, "h": 10}
            path.write_text(json.dumps(old) + "\n")
            offset = path.stat().st_size
            self.assertFalse(appeared(path, ["old"], offset))
            with path.open("a") as stream:
                stream.write(json.dumps(old) + "\n")
                stream.write(json.dumps({"id": old["id"], "gone": True}) + "\n")
            self.assertTrue(appeared(path, ["old"], offset))


if __name__ == "__main__":
    unittest.main()
