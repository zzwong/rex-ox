"""Offline controls for the two-GUI Close Tab driver."""

import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch

from close_gate import ClosePreflight
from lab import API_MAX_REVISION
from ownership_audit import identity_tag
from ownership_gui_close import CloseGate, GuiClose, close_preflight, close_requests, close_result, input_increased
from ownership_probe import ProbeFailure, require

S, U, TAB, BLOCK = "target-session", "standby-session", "tab", "block"
TABS = f"{identity_tag(TAB)}:{identity_tag(BLOCK)}"


def attach(*, revision=3, session=S, tabs=TABS):
    return f"reply session.attach session={identity_tag(session)} revision={revision} tabs={tabs}"


class ClosePreflightTests(unittest.TestCase):
    def test_takes_the_revision_from_the_attach_reply_of_a_late_resize(self):
        # On X11 the resize reaches A after the observer recorded the view at revision 2,
        # so the preflight's own attach reply is the only record of what A read.
        captured = [attach(revision=3),
                    "reply session.list sessions=" + " ".join(sorted(map(identity_tag, (S, U)))),
                    f"reply session.list_blocks blocks={identity_tag(BLOCK)}:{identity_tag(TAB)}",
                    "reply session.view session=" + identity_tag(S) + " revision=3 tabs=" + TABS]
        revision, view, lines = close_preflight(captured, S, U, TAB, BLOCK)
        self.assertEqual(revision, 3)
        self.assertEqual(view, "session=" + identity_tag(S) + " revision=3 tabs=" + TABS)
        self.assertEqual(lines, captured[:3])

    def test_rejects_another_session_or_another_tab(self):
        for replies in ([], [attach(session=U)], [attach(tabs="other-tab:" + identity_tag(BLOCK))]):
            with self.subTest(replies=replies), self.assertRaisesRegex(ProbeFailure, "attach"):
                close_preflight(replies, S, U, TAB, BLOCK)

    def test_rejects_an_attach_reply_without_a_revision(self):
        for revision in ("-", "", "3x"):
            with self.subTest(revision=revision), self.assertRaisesRegex(ProbeFailure, "revision"):
                close_preflight([attach(revision=revision)], S, U, TAB, BLOCK)


class TargetOnlyTests(unittest.TestCase):
    def test_requires_the_single_accepted_addressed_close(self):
        snapshot = [attach()]
        request = f"request session.close_window undoable=True tab={identity_tag(TAB)}"
        accepted = "reply session.close_window accepted"
        self.assertEqual(close_result([*snapshot, request, accepted], snapshot, TAB, 31, target_only=True),
                         ("session.close_window", True))
        for tail in ([request, "reply session.close_window rejected"],
                     ["request session.destroy undoable=True tab=-", "reply session.destroy accepted"],
                     ["request session.close_window undoable=True tab=-", accepted],
                     [request.replace("True", "False"), accepted],
                     [request, accepted, request, accepted]):
            with self.subTest(tail=tail), self.assertRaises(ProbeFailure):
                close_result([*snapshot, *tail], snapshot, TAB, 31, target_only=True)

    def test_requires_the_undo_argument_of_the_selected_revision(self):
        snapshot = [attach()]
        tab = identity_tag(TAB)
        boolean = f"request session.close_window undoable=True tab={tab}"
        timed = f"request session.close_window undoable_for_secs=60 tab={tab}"
        accepted = "reply session.close_window accepted"
        for revision, sent, ignored in ((32, boolean, timed), (33, timed, boolean), (39, timed, boolean)):
            with self.subTest(revision=revision):
                self.assertEqual(close_result([*snapshot, sent, accepted], snapshot, TAB, revision, target_only=True),
                                 ("session.close_window", True))
                with self.assertRaisesRegex(ProbeFailure, f"Undo Close can restore at r{revision}"):
                    close_result([*snapshot, ignored, accepted], snapshot, TAB, revision, target_only=True)

    def test_the_gate_records_which_undo_argument_was_sent(self):
        for args, recorded in (({"undoable": True}, "undoable=True"),
                               ({"undoable_for_secs": 60}, "undoable_for_secs=60"),
                               ({}, "undoable=None")):
            with self.subTest(args=args):
                notes = []
                gate = ClosePreflight("close-tab/attach", identity_tag(S), notes.append)
                self.assertTrue(gate.request("session.attach", "attach", {"session_id": S}))
                gate.response("attach", {"payload": {"view": {"session_id": S, "revision": 3, "windows": []}}})
                gate.request("session.close_window", "close", {"session_id": S, "window_id": TAB, **args})
                self.assertEqual(notes[-1], f"request session.close_window {recorded} tab={identity_tag(TAB)}")
                self.assertEqual("unexpected payload session.close_window" in notes, not args)

    def test_rejects_addressed_fallback_after_legacy_inventory_read(self):
        notes = []
        gate = ClosePreflight("close-tab/attach", identity_tag(S), notes.append)
        self.assertTrue(gate.request("session.attach", "attach", {"session_id": S}))
        gate.response("attach", {"payload": {"view": {
            "session_id": S, "revision": 3, "windows": [{"window_id": TAB, "layers": [
                {"blocks": [{"block_id": BLOCK}]}]}],
        }}})
        self.assertFalse(gate.request("session.list_blocks", "other", {"session_id": U}))
        self.assertFalse(gate.request("session.list_blocks", "inventory", {"session_id": S}))
        self.assertFalse(gate.request("session.close_window", "close", {"session_id": S, "window_id": TAB,
                                                                        "undoable": True}))
        gate.response("close", {"payload": {}})
        self.assertEqual(notes[1], "unexpected request session.list_blocks")
        with self.assertRaisesRegex(ProbeFailure, "preflight changed"):
            close_result(notes, [attach()], TAB, 31, target_only=True)

    def test_close_count_includes_other_sessions_and_sockets_but_not_replies(self):
        self.assertEqual(list(close_requests([
            "00:00:00 conn 1 control up request session.view session=x",
            "00:00:00 conn 1 control up request session.close_window session=x",
            "00:00:00 conn 1 close-preflight reply session.close_window accepted",
            "00:00:00 conn 2 control up request session.destroy session=y",
        ])), ["session.close_window session=x", "session.destroy session=y"])

    def test_close_must_follow_the_relay_release(self):
        gate = CloseGate.__new__(CloseGate)
        gate.actor = SimpleNamespace(conn=1)
        release = "00:00:00 conn 1 reply-gate release"
        request = "00:00:00 conn 1 control up request session.close_window session=x"
        gate.lines = Mock(return_value=[release, request])
        gate.check_release_order()
        gate.lines.return_value = [request, release]
        with self.assertRaisesRegex(ProbeFailure, "before the relay released"):
            gate.check_release_order()

    def test_fresh_input_requires_exactly_one_more_j_and_no_other_bytes(self):
        self.assertFalse(input_increased((0, 0, 0), (0, 0, 0)))
        self.assertTrue(input_increased((0, 0, 0), (1, 0, 0)))
        for counts in ((2, 0, 0), (1, 1, 0), (1, 0, 1)):
            with self.subTest(counts=counts), self.assertRaises(ProbeFailure):
                input_increased((0, 0, 0), counts)

    def test_detached_preservation_requires_live_inventory_attachments_and_no_tabs(self):
        saved = {
            ("session.list", None): {"sessions": [{"session_id": S}, {"session_id": U}]},
            ("session.list_blocks", S): {"blocks": [{"block_id": "peer-pane", "placement": "detached"}]},
            ("session.list_clients", S): {"clients": [{"client_id": c, "connection_state": "connected"}
                                                      for c in ("A", "B", "peer")]},
            ("session.list_clients", U): {"clients": []},
            ("session.view", S): {"session_id": S, "active_window_id": None, "windows": []},
        }
        for change, error in (
                ({}, None),
                ({("session.list", None): {"sessions": [{"session_id": U}]}}, "preserve both sessions"),
                ({("session.list_blocks", S): {"blocks": []}}, "preserve Q"),
                ({("session.list_blocks", S): {"blocks": [{"block_id": "peer-pane", "window_id": TAB}]}},
                 "original placement"),
                ({("session.list_clients", S): {"clients": saved[("session.list_clients", S)]["clients"][:2]}},
                 "stay attached"),
                ({("session.view", S): {"session_id": S, "active_window_id": TAB, "windows": [{}]}}, "zero-tab")):
            with self.subTest(change=change):
                close = GuiClose.__new__(GuiClose)
                close.peer, close.verify_input = Mock(), Mock()
                responses = {**saved, **change}
                close.peer.call.side_effect = lambda rpc, session_id=None: responses[(rpc, session_id)]
                close.blocks = {"Q": "peer-pane"}
                close.a, close.b = Mock(), Mock()
                if error:
                    with self.assertRaisesRegex(ProbeFailure, error):
                        close.verify_preserved(S, U, {"A", "B", "peer"}, None)
                    close.verify_input.assert_not_called()
                else:
                    for actor in (close.a, close.b):
                        actor.bounds.read.return_value = {"empty-session-new-tab": True, "empty-session-close": True}
                        actor.wait.side_effect = lambda predicate, _: require(predicate(), "empty stage missing")
                    with patch("ownership_gui_close.emit"):
                        close.verify_preserved(S, U, {"A", "B", "peer"}, None)
                    close.verify_input.assert_called_once_with(S, None)
                    close.b.bounds.read.return_value = {"empty-session-new-tab": True}
                    with self.assertRaisesRegex(ProbeFailure, "empty stage missing"):
                        close.verify_preserved(S, U, {"A", "B", "peer"}, None)

    def test_both_actors_use_the_private_keep_session_override_and_only_the_maximum_is_uncapped(self):
        for revision, policy, case in ((31, True, "close-detached-block"), (31, False, "close-late-tab"),
                                       (20, True, "close-late-tab"), (API_MAX_REVISION, False, "close-late-tab")):
            with self.subTest(revision=revision, target_only=policy, case=case):
                close = GuiClose.__new__(GuiClose)
                close.args = SimpleNamespace(case=case, target_only=policy, revision=revision)
                close.setup, close.peer, close.a, close.b, close.lab = (Mock() for _ in range(5))
                close.sessions, close.tabs, close.blocks = {"S": S, "U": U}, {"S": TAB}, {"P": BLOCK, "U": "standby"}
                close.fixtures = {"Q": Mock()}
                close.fixtures["Q"].layout.return_value = {"block": {"options": {"command": ["raw-pty"]}}}
                # Stop after the launch calls. No sockets, display or Rex processes are needed here.
                close.a.resize.side_effect = ProbeFailure("launch checked")
                with self.assertRaisesRegex(ProbeFailure, "launch checked"):
                    close.run()
                settings = {"last_tab_closing": "keep_session"} if policy else None
                close.a.start.assert_called_once_with(close.peer, S, settings_override=settings, pin=revision != API_MAX_REVISION)
                close.b.start.assert_called_once_with(close.peer, S, settings_override=settings, pin=revision != API_MAX_REVISION,
                                                     startup_command="raw-pty" if case == "close-late-tab" else None)
                if policy and case == "close-detached-block":
                    close.peer.call.assert_called_once_with("session.attach", session_id=S)
                else:
                    close.peer.call.assert_not_called()


if __name__ == "__main__":
    unittest.main()
