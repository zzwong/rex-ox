import json
import unittest
from collections import deque
from unittest.mock import Mock, patch

from ownership_close import CloseRace
from ownership_fixture import Fixture, Sample
from ownership_probe import Interrupt, ProbeFailure

S, U = "target-session-id", "standby-session-id"
T, V, W = "original-tab-id", "peer-tab-id", "standby-tab-id"
P, Q, R = "original-block-id", "peer-block-id", "standby-block-id"


def sessions(*ids):
    return {"sessions": [{"session_id": value} for value in ids]}


def inventory(*locations):
    return {"blocks": [{"block_id": block, "window_id": tab, "placement": "placed" if tab else "detached"}
                       for block, tab in locations]}


def view(session, revision, *locations):
    return {"session_id": session, "revision": revision, "active_window_id": locations[0][1],
            "windows": [{"window_id": tab, "focused_block_id": block, "layers": [{"blocks": [{"block_id": block}]}]}
                        for block, tab in locations]}


class CloseRaceChecks(unittest.TestCase):
    def setUp(self):
        self.steps = deque()
        self.emit = Mock()
        a, b = (Mock(client_id="client-" + actor, expected_pid=42, selected_revision=31) for actor in ("A", "B"))
        for peer, actor in ((a, "A"), (b, "B")):
            def take(method, *, actor=actor, **payload):
                self.assertTrue(self.steps, f"unexpected {actor} {method}")
                next_actor, next_method, next_payload, reply = self.steps.popleft()
                self.assertEqual((actor, method, payload), (next_actor, next_method, next_payload))
                return reply

            def send(method, *, take=take, peer=peer, **payload):
                reply = take(method, **payload)
                peer.receive_response.side_effect = reply if isinstance(reply, Exception) else None
                peer.receive_response.return_value = reply

            peer.call.side_effect = take
            peer.send_request.side_effect = send
        self.race = CloseRace(a, b, "/unused-mailbox", "/unused-home", self.emit, Interrupt())
        sample = patch.object(Fixture, "sample", return_value=Sample(80, 24, 0, 0, 0))
        sample.start()
        self.addCleanup(sample.stop)

    def expect(self, actor, method, reply, **payload):
        self.steps.append((actor, method, payload, reply))

    def preflight(self, *, standby=True):
        expect = self.expect
        expect("A", "server.status", {"pid": 42, "tailscale": {"state": "disabled"}})
        expect("A", "session.list", sessions())
        for session, tab, block, pane in ((S, T, P, "P"), (U, W, R, "R")):
            created = {"session_id": session, "initial_windows": [{"window_id": tab, "block_ids": [block]}]}
            expect("A", "session.create", created, initial_windows=[{"layout": self.race.fixtures[pane].layout(self.race.home)}])
        expect("B", "session.bootstrap", {"client_id": "client-B", "selected_session": None}, event_scope="all", attach_session_ids=[])
        expect("B", "session.view", view(U, 1, (R, W)), session_id=U)
        expect("B", "session.attach", {}, session_id=S)
        expect("A", "session.attach", {"view": view(S, 7, (P, T))}, session_id=S)
        expect("B", "session.list_clients", {"clients": [{"client_id": "client-" + actor, "connection_state": "connected"}
                                                        for actor in ("A", "B")]}, session_id=S)
        expect("A", "session.list", sessions(S, U) if standby else sessions(S))
        if standby:
            expect("A", "session.list_blocks", inventory((P, T)), session_id=S)

    def interleave(self, case, *, final=7, confirmed_block=Q):
        layout = self.race.fixtures["Q"].layout(self.race.home)
        if case == "detached-block":
            self.expect("B", "session.new_block", {"block_id": Q}, session_id=S, **layout["block"])
            self.expect("B", "session.list_blocks", inventory((P, T), (Q, None)), session_id=S)
        self.expect("A", "session.view", view(S, final, (P, T)), session_id=S)
        if case == "late-tab":
            self.expect("B", "session.new_window", {"window_id": V, "block_ids": [Q]}, session_id=S, layout=layout)
            self.expect("B", "session.view", view(S, 8, (P, T), (confirmed_block, V)), session_id=S)

    def after_destroy(self, *, rejected=False):
        # An implementation with a stronger server guard can preserve both blocks.
        reply = {"error": {"code": "conflict", "message": "private error detail"}} if rejected else {"payload": {}}
        self.expect("A", "session.destroy", reply, session_id=S, undoable=True)
        self.expect("B", "session.list", sessions(S, U) if rejected else sessions(U))
        reply = {"payload": inventory((P, T), (Q, V))} if rejected else {"error": {"code": "session_not_found"}}
        self.expect("B", "session.list_blocks", reply, session_id=S)
        self.expect("B", "session.view", view(U, 1, (R, W)), session_id=U)
        self.expect("B", "session.list_blocks", inventory((R, W)), session_id=U)

    def run_script(self, case):
        self.race.run(case)
        self.assertFalse(self.steps)
        record = json.dumps([entry.kwargs for entry in self.emit.call_args_list])
        for private in (S, U, T, V, W, P, Q, R, "client-A", "client-B", "private error detail"):
            self.assertNotIn(private, record)
        self.assertEqual(self.emit.call_args.args, ("result",))
        return self.emit.call_args.kwargs

    def test_late_tab_after_final_view(self):
        self.preflight()
        self.interleave("late-tab")
        self.after_destroy()
        result = self.run_script("late-tab")
        self.assertEqual((result["status"], result["sessions"], result["target_blocks"]), ("REPRODUCED", ["U"], []))

    def test_detached_block_between_inventory_and_final_view(self):
        self.preflight()
        self.interleave("detached-block")
        self.after_destroy()
        self.assertEqual(self.run_script("detached-block")["status"], "REPRODUCED")

    def test_revision_change_stops_before_destroy(self):
        self.preflight()
        self.interleave("detached-block", final=8)
        self.assertEqual(self.run_script("detached-block")["status"], "CHANGED")
        self.race.a.send_request.assert_not_called()

    def test_destroy_refusal_is_a_changed_result(self):
        self.preflight()
        self.interleave("late-tab")
        self.after_destroy(rejected=True)
        result = self.run_script("late-tab")
        self.assertEqual((result["status"], result["target_blocks"]), ("CHANGED", ["P", "Q"]))

    def test_missing_standby_stops_before_peer_create_or_destroy(self):
        self.preflight(standby=False)
        with self.assertRaisesRegex(ProbeFailure, "standby session"):
            self.race.run("late-tab")
        self.assertFalse(self.steps)
        self.race.a.send_request.assert_not_called()

    def test_wrong_peer_block_stops_before_destroy(self):
        self.preflight()
        self.interleave("late-tab", confirmed_block="unexpected-id")
        with self.assertRaisesRegex(ProbeFailure, "new tab was not confirmed"):
            self.race.run("late-tab")
        self.assertFalse(self.steps)
        self.race.a.send_request.assert_not_called()

    def test_unanswered_destroy_is_never_retried(self):
        self.preflight()
        self.interleave("late-tab")
        self.expect("A", "session.destroy", TimeoutError(), session_id=S, undoable=True)
        with self.assertRaises(TimeoutError):
            self.race.run("late-tab")
        self.assertFalse(self.steps)
        self.race.a.send_request.assert_called_once_with("session.destroy", session_id=S, undoable=True)
