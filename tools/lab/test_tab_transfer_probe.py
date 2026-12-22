import json
import unittest
from collections import deque
from unittest.mock import Mock, patch

from ownership_fixture import Fixture, Sample
from ownership_probe import Interrupt, ProbeFailure
from tab_transfer_probe import DESTINATION, SOURCE, TRANSFER, TransferProbe

SESSIONS = {"S": "source-session-id", "D": "destination-session-id"}
TABS = {tab: f"window-id-{tab}" for tab in SOURCE + DESTINATION}
BLOCKS = {tab: f"block-id-{tab}" for tab in TABS}
NOT_FOUND = {"error": {"code": "not_found", "message": "before window not found"}}
CONFLICT = {"error": {"code": "conflict", "message": f"stream is not attached to session {SESSIONS['S']}"}}


class TransferChecks(unittest.TestCase):
    def setUp(self):
        self.steps = deque()
        self.emit = Mock()
        a, b = (Mock(client_id=f"client-{actor}") for actor in ("A", "B"))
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

            peer.send_request.side_effect = send
        self.probe = TransferProbe(a, b, "/unused-mailbox", "/unused-home", self.emit, Interrupt())
        self.probe.sessions.update(SESSIONS)
        self.probe.tabs.update(TABS)
        self.probe.blocks.update(BLOCKS)
        self.probe.attached = ("S", "D")
        self.enterContext(patch.object(Fixture, "sample", autospec=True, side_effect=self.sample))

    def tearDown(self):
        self.assertFalse(self.steps)
        record = json.dumps([{key: value for key, value in entry.kwargs.items() if key != "message"}
                             for entry in self.emit.call_args_list])
        for private in (*SESSIONS.values(), *TABS.values(), *BLOCKS.values(), "client-A", "client-B"):
            self.assertNotIn(private, record)

    def sample(self, fixture, _deadline, _interrupt, *, action):
        self.assertEqual(action, "paint")
        fixture.sequence += 1
        return Sample(80, 24, 0, 0, 0)

    def expect(self, actor, method, reply, **payload):
        self.steps.append((actor, method, payload, reply))

    def state(self, session, tabs, *, active=None, revision=1, blocks=None):
        if active is None:
            active = tabs[0]
        blocks = BLOCKS if blocks is None else blocks
        sid = SESSIONS[session]
        view = {"session_id": sid, "revision": revision, "active_window_id": TABS[active], "windows": [
            {"window_id": TABS[tab], "focused_block_id": blocks[tab],
             "layers": [{"blocks": [{"block_id": blocks[tab]}]}]} for tab in tabs]}
        inventory = {blocks[tab]: TABS[tab] for tab in tabs}
        reply = {"blocks": [{"block_id": block, "window_id": tab} for block, tab in inventory.items()]}
        self.expect("B", "session.view", {"payload": view}, session_id=sid)
        self.expect("B", "session.list_blocks", {"payload": reply}, session_id=sid)
        return view, inventory

    def attachments(self):
        for session, sid in SESSIONS.items():
            clients = ["client-A", "client-B"] if session in self.probe.attached else ["client-B"]
            rows = [{"client_id": client, "connection_state": "connected"} for client in clients]
            self.expect("B", "session.list_clients", {"payload": {"clients": rows}}, session_id=sid)

    def transfer(self, tab, before, reply, *, brief_attach=False):
        self.attachments()
        if brief_attach:
            self.expect("A", "session.attach", {"payload": {"view": {"session_id": SESSIONS["S"]}}}, session_id=SESSIONS["S"])
        self.expect("A", TRANSFER, reply, session_id=SESSIONS["S"], window_id=TABS[tab], to_session_id=SESSIONS["D"],
                    before_window_id=TABS[before], focus=False)
        if brief_attach and not isinstance(reply, Exception):
            self.expect("A", "session.detach", {"payload": {}}, session_id=SESSIONS["S"])
            self.attachments()

    def first_move(self, destination, *, brief_attach=False, **state):
        self.transfer("s1", "d2", {"payload": {"revision": 2}}, brief_attach=brief_attach)
        self.state("S", ("s2",), revision=2)
        self.state("D", destination, revision=2, **state)

    def test_source_only_exact_slot_keeps_active_tab_block_ids_and_pty(self):
        self.probe.attached = ("S",)
        self.first_move(("d1", "s1", "d2", "d3"))
        self.assertTrue(self.probe.move_first({}))
        record = self.emit.call_args.kwargs
        self.assertEqual(record["status"], "PASS")
        self.assertEqual(record["orders"]["D"], ["d1", "s1", "d2", "d3"])
        self.assertEqual((record["pty_before"]["sample"], record["pty_after"]["sample"]), (1, 2))

    def test_attach_move_detach_reads_committed_transfer_only_after_detach(self):
        self.probe.attached = ()
        self.first_move(("d1", "s1", "d2", "d3"), brief_attach=True)
        self.assertTrue(self.probe.move_first({}, brief_attach=True))
        cycle, move = self.emit.call_args_list
        self.assertEqual(cycle.kwargs["after_detach"], [])
        self.assertEqual(move.kwargs["orders"]["D"], ["d1", "s1", "d2", "d3"])

    def test_append_is_not_the_requested_slot(self):
        self.first_move(("d1", "d2", "d3", "s1"))
        with self.assertRaisesRegex(ProbeFailure, "wrong tab order"):
            self.probe.move_first({})
        self.assertEqual(self.emit.call_args.kwargs["status"], "FAIL")
        self.assertTrue(self.emit.call_args.kwargs["blocks_intact"])

    def test_even_exact_slot_does_not_excuse_block_or_focus_changes(self):
        for fields, reason in (({"blocks": {**BLOCKS, "s1": "replacement-id"}}, "block IDs changed"),
                               ({"active": "s1"}, "changed the destination active tab")):
            with self.subTest(reason=reason):
                self.first_move(("d1", "s1", "d2", "d3"), **fields)
                with self.assertRaisesRegex(ProbeFailure, reason):
                    self.probe.move_first({})

    def test_stale_and_source_anchors_require_not_found_and_unchanged_views(self):
        for phase, tab, before, source, destination in (
            ("source-anchor", "s1", "s2", SOURCE, DESTINATION),
            ("stale-anchor", "s2", "d3", ("s2",), ("d1", "s1", "d2")),
        ):
            with self.subTest(phase=phase):
                self.state("S", source)
                self.state("D", destination)
                self.transfer(tab, before, NOT_FOUND)
                self.state("S", source)
                self.state("D", destination)
                self.probe.reject(phase, tab, before)
                self.assertEqual(self.emit.call_args.kwargs["unchanged"], {"S": True, "D": True})
                self.assertEqual(self.emit.call_args.kwargs["status"], "PASS")

    def test_refusal_with_changed_revision_fails(self):
        self.state("S", ("s2",))
        self.state("D", ("d1", "s1", "d2"))
        self.transfer("s2", "d3", NOT_FOUND)
        self.state("S", ("s2",))
        self.state("D", ("d1", "s1", "d2"), revision=2)
        with self.assertRaisesRegex(ProbeFailure, "did not leave both sessions unchanged"):
            self.probe.reject("stale-anchor", "s2", "d3")

    def test_callers_without_source_attachment_must_get_conflict(self):
        for attached in ((), ("D",)):
            with self.subTest(attached=attached):
                self.probe.attached = attached
                self.state("S", SOURCE)
                self.state("D", DESTINATION)
                self.transfer("s1", "s2", CONFLICT)
                self.state("S", SOURCE)
                self.state("D", DESTINATION)
                self.probe.reject("source-anchor", "s1", "s2")
                refusal, phase = self.emit.call_args_list[-2:]
                self.assertEqual(refusal.kwargs["message"], CONFLICT["error"]["message"])
                self.assertEqual(refusal.kwargs["mentioned_sessions"], ["S"])
                self.assertEqual((phase.kwargs["status"], phase.kwargs["error"]), ("PASS", "conflict"))

    def test_destination_only_caller_must_not_move_a_tab(self):
        self.probe.attached = ("D",)
        baseline = {"S": self.state("S", SOURCE), "D": self.state("D", DESTINATION)}
        self.assertEqual(self.probe.snapshot(), baseline)
        self.first_move(("d1", "s1", "d2", "d3"))
        with self.assertRaisesRegex(ProbeFailure, "refusal did not leave both sessions unchanged"):
            self.probe.move_first(baseline)

    def test_only_tab_accepts_missing_windows_only_at_reply_revision(self):
        for name, fields, rev, passes in (
            ("null", {"windows": None}, 2, True), ("empty", {"windows": []}, 2, True),
            ("missing", {}, 2, True), ("missing", {}, 3, False), ("empty", {"windows": []}, 3, False),
        ):
            with self.subTest(windows=name, revision=rev):
                destination = ("d1", "s1", "d2")
                self.state("S", ("s2",))
                self.state("D", destination)
                self.transfer("s2", "d1", {"payload": {"revision": 2}})
                self.expect("B", "session.list", {"payload": {"sessions": [{"session_id": sid} for sid in SESSIONS.values()]}})
                self.expect("B", "session.view", {"payload": {"session_id": SESSIONS["S"], "revision": rev, **fields}},
                            session_id=SESSIONS["S"])
                self.state("D", ("s2", *destination), active="d1", revision=2)
                if passes:
                    self.probe.move_last(destination)
                else:
                    with self.assertRaisesRegex(ProbeFailure, "expected listed source"):
                        self.probe.move_last(destination)
                record = self.emit.call_args.kwargs
                self.assertEqual((record["windows"], record["same_revision"]), (name, rev == 2))
                self.assertEqual(record["status"], "PASS" if passes else "FAIL")

    def test_unanswered_move_is_not_retried(self):
        self.transfer("s1", "d2", TimeoutError())
        with self.assertRaisesRegex(ProbeFailure, "outcome unknown; not retried"):
            self.probe.move_first({})
        self.probe.a.send_request.assert_called_once()

    def test_unanswered_temporary_move_sends_no_detach_or_retry(self):
        self.probe.attached = ()
        self.transfer("s1", "d2", TimeoutError(), brief_attach=True)
        with self.assertRaisesRegex(ProbeFailure, "outcome unknown; not retried"):
            self.probe.move_first({}, brief_attach=True)
        self.assertEqual([call.args[0] for call in self.probe.a.send_request.call_args_list], ["session.attach", TRANSFER])
