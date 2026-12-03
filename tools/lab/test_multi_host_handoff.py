"""The handoff checks fail for a wrong recipient, duplicate create or incomplete cut."""

import hashlib
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from lab import parser
from multi_host import CheckFailed, evidence_row
from multi_host_handoff import (Handoff, creates, cut_once, events, input_receipt, no_app_replies, ordered_digest,
                                question_on_attachment, settings_control)
from smoke import Rect

CREATE = "conn 2 control up request session.new_window block=- key=present"
FORWARD = "conn 2 control up drop-reply forwarded"
CUT = "conn 2 control down drop-reply cut"
ARMED = "drop-reply armed"


class HandoffChecks(unittest.TestCase):
    def test_parser_and_evidence_accept_handoff(self):
        args = parser().parse_args(["pair", "multi-host", "--case", "handoff", "--bin", "gui",
                                   "--local-rex", "a", "--remote-rex", "b", "--expect-revisions", "24,27",
                                   "--out", "evidence"])
        row = evidence_row("handoff-create-unknown", "pass", case=args.case, result="unknown", create_key="present")
        self.assertEqual(row["result"], "unknown")
        for field in ("digest", "prompt", "key", "answer", "text", "call_id"):
            with self.subTest(field=field), self.assertRaises(CheckFailed):
                evidence_row("handoff-question", "pass", **{field: "private"})

    def test_cut_requires_one_new_arm_forward_and_matching_cut(self):
        self.assertEqual(cut_once([ARMED, CREATE, FORWARD, CUT]), "2")
        for trace in ([ARMED, CREATE, CUT], [ARMED, CREATE, CUT, FORWARD],
                      [ARMED, CREATE, FORWARD, CUT.replace("2", "3")], [CREATE, FORWARD, CUT],
                      [ARMED, ARMED, CREATE, FORWARD, CUT]):
            with self.subTest(trace=trace), self.assertRaisesRegex(CheckFailed, "create-gate"):
                cut_once(trace)
        trace = events("\n".join(f"time {line}" for line in [ARMED, CREATE, FORWARD, CUT]))
        with self.assertRaisesRegex(CheckFailed, "create-gate"):
            cut_once(trace)  # A writer can still be appending the cut line.

    def test_duplicate_create_fails_even_if_only_one_reply_was_cut(self):
        with self.assertRaisesRegex(CheckFailed, "create-count"):
            cut_once([ARMED, CREATE, FORWARD, CUT, CREATE.replace("conn 2", "conn 3")])
        self.assertEqual(creates([CREATE], 1, 27), "present")
        self.assertEqual(creates([CREATE.replace("present", "absent")], 1, 25), "absent")
        with self.assertRaisesRegex(CheckFailed, "create-count"):
            creates([CREATE], 1, 25)
        with self.assertRaisesRegex(CheckFailed, "create-count"):
            creates([CREATE], 0, 27)

    def test_previously_queued_input_cannot_go_to_any_pane(self):
        before = {"A": 1, "B": 2, "new": 0}
        input_receipt(before, before, "new", b"")
        for pane in before:
            after = before | {pane: before[pane] + 1}
            with self.subTest(pane=pane), self.assertRaisesRegex(CheckFailed, "input-receipt"):
                input_receipt(after, before, "new", b"")
        with self.assertRaisesRegex(CheckFailed, "input-receipt"):
            input_receipt({"A": 2, "B": 2, "new": 0}, before, "B", b"x")

    def test_receipt_distinguishes_input_order_and_duplicate_bytes(self):
        data = b"xfixturepaste"
        receipt = {"received": len(data), "digest": hashlib.sha256(data).hexdigest()}
        ordered_digest(receipt, data)
        for wrong in (b"fixturepastex", data + b"x"):
            with self.subTest(data=wrong), self.assertRaisesRegex(CheckFailed, "input-receipt"):
                ordered_digest(receipt, wrong)

    def test_question_on_observer_does_not_prove_app_delivery(self):
        trace = ["conn 1 control down client_prompt_requested", "conn 1 control up request client.reply block=-"]
        observer = ["conn 1 control up hello sidebar"]
        self.assertFalse(question_on_attachment(trace, "2"))
        no_app_replies(trace, observer)
        trace.append("conn 2 control down client_prompt_requested")
        self.assertTrue(question_on_attachment(trace, "2"))
        with self.assertRaisesRegex(CheckFailed, "question"):
            no_app_replies(trace + ["conn 2 control up request client.reply block=-"], observer)

    def test_workspace_frame_can_retract_bounds_of_focused_settings_window(self):
        trace = '\n'.join([
            '{"id":"settings-nav-remote-hosts","x":29,"y":180,"w":199,"h":32}',
            '{"id":"settings-nav-remote-hosts","x":29,"y":197,"w":199,"h":32}',
            '{"id":"settings-nav-remote-hosts","gone":true}',
            '{"id":"toolbar-new-tab","x":301,"y":24,"w":32,"h":30}',
        ])
        self.assertEqual(settings_control(trace, "settings-nav-remote-hosts"), Rect(29, 197, 199, 32))
        self.assertIsNone(settings_control(trace, "rh-script-questions-0"))

    def test_clipboard_replaces_an_exited_owner_before_pasting(self):
        with tempfile.TemporaryDirectory() as directory:
            first, second = object(), object()
            lab = Mock(dir=Path(directory))
            lab.spawn.side_effect = [first, second]
            command = Mock(return_value="fixturepaste")
            pair = SimpleNamespace(a=SimpleNamespace(lab=lab, targets=(None, None)),
                                   b=SimpleNamespace(lab=lab, targets=(None, None)),
                                   args=SimpleNamespace(expect_revisions=(27, 24)), clipboard_env={},
                                   watchdog=SimpleNamespace(wait=lambda read: read(), command=command),
                                   smoke=SimpleNamespace(backend="x11"))
            with patch("multi_host_handoff.child_exit", side_effect=[object(), None, None]) as exited:
                Handoff(pair).set_clipboard("fixturepaste")
            self.assertEqual([c.args[0] for c in exited.call_args_list], [first, second, second])
            self.assertEqual(lab.stop.call_count, 2)
            command.assert_called_once_with(["xsel", "--clipboard", "--output"], {}, allow_empty=True)
