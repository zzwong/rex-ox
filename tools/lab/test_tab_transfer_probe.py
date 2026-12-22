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

            peer.call.side_effect = take
            peer.send_request.side_effect = send
        self.probe = TransferProbe(a, b, "/unused-mailbox", "/unused-home", self.emit, Interrupt())
        self.probe.sessions.update(SESSIONS)
        self.probe.tabs.update(TABS)
        self.probe.blocks.update(BLOCKS)
        self.probe.attached = {a.client_id, b.client_id}
        self.enterContext(patch.object(Fixture, "sample", autospec=True, side_effect=self.sample))

    def tearDown(self):
        self.assertFalse(self.steps)
        record = json.dumps([entry.kwargs for entry in self.emit.call_args_list])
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
        self.expect("B", "session.view", view, session_id=sid)
        self.expect("B", "session.list_blocks", reply, session_id=sid)
        return view, inventory

    def transfer(self, tab, before, reply):
        for sid in SESSIONS.values():
            rows = [{"client_id": client, "connection_state": "connected"} for client in sorted(self.probe.attached)]
            self.expect("B", "session.list_clients", {"clients": rows}, session_id=sid)
        self.expect("A", TRANSFER, reply, session_id=SESSIONS["S"], window_id=TABS[tab], to_session_id=SESSIONS["D"],
                    before_window_id=TABS[before], focus=False)

    def first_move(self, destination, **state):
        self.transfer("s1", "d2", {"payload": {"revision": 2}})
        self.state("S", ("s2",), revision=2)
        self.state("D", destination, revision=2, **state)

    def test_exact_slot_keeps_active_tab_block_ids_and_pty(self):
        self.first_move(("d1", "s1", "d2", "d3"))
        self.assertTrue(self.probe.move_first({}))
        record = self.emit.call_args.kwargs
        self.assertEqual(record["status"], "PASS")
        self.assertEqual(record["orders"]["D"], ["d1", "s1", "d2", "d3"])
        self.assertEqual((record["pty_before"]["sample"], record["pty_after"]["sample"]), (1, 2))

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
                self.transfer(tab, before, {"error": {"code": "not_found"}})
                self.state("S", source)
                self.state("D", destination)
                self.assertTrue(self.probe.reject(phase, tab, before))
                self.assertEqual(self.emit.call_args.kwargs["unchanged"], {"S": True, "D": True})

    def test_refusal_with_changed_revision_fails(self):
        self.state("S", ("s2",))
        self.state("D", ("d1", "s1", "d2"))
        self.transfer("s2", "d3", {"error": {"code": "not_found"}})
        self.state("S", ("s2",))
        self.state("D", ("d1", "s1", "d2"), revision=2)
        with self.assertRaisesRegex(ProbeFailure, "did not leave both sessions unchanged"):
            self.probe.reject("stale-anchor", "s2", "d3")

    def test_unattached_conflict_is_not_not_found(self):
        self.probe.attached = {self.probe.b.client_id}
        self.state("S", SOURCE)
        self.state("D", DESTINATION)
        self.transfer("s1", "s2", {"error": {"code": "conflict"}})
        self.state("S", SOURCE)
        self.state("D", DESTINATION)
        self.assertFalse(self.probe.reject("source-anchor", "s1", "s2"))
        self.assertEqual(self.emit.call_args.kwargs["status"], "FAIL")

    def test_only_tab_requires_explicit_empty_windows_at_reply_revision(self):
        for name, fields, rev, passes in (
            ("null", {"windows": None}, 2, True), ("empty", {"windows": []}, 2, True),
            ("missing", {}, 2, False), ("empty", {"windows": []}, 3, False),
        ):
            with self.subTest(windows=name, revision=rev):
                destination = ("d1", "s1", "d2")
                self.state("S", ("s2",))
                self.state("D", destination)
                self.transfer("s2", "d1", {"payload": {"revision": 2}})
                self.expect("B", "session.list", {"sessions": [{"session_id": sid} for sid in SESSIONS.values()]})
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
