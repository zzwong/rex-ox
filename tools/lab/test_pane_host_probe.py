import contextlib
import io
import json
import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, call, patch

import pane_host_probe as probe

SESSION = "session:synthetic"
LOCAL, REMOTE = "block:local-synthetic", "block:remote-synthetic"
HASH = "opaque-synthetic-hash"
ENDPOINT = "unix:///var/tmp/private-fixture/rex-run/server.sock"
BLOCKS = {"local": LOCAL, "remote": REMOTE}


def reply(payload, seq=1):
    return {"type": "response", "payload": payload, "seq": seq}


def rows():
    return [{"block_id": LOCAL}, {"block_id": REMOTE, "host": probe.HOST_ID, "host_id": "physical-host-id"}]


def view(blocks):
    return {"session_id": SESSION, "revision": 2, "windows": [{"layers": [{"kind": "tiled", "blocks": blocks}]}]}


def host_list(label=probe.BETA):
    return reply({"hosts": [{"id": probe.HOST_ID, "label": label, "endpoints": [ENDPOINT],
                             "updated_at": "opaque-timestamp", "notes": "private record detail"}], "hash": HASH})


class OutputTests(unittest.TestCase):
    def test_view_list_and_notice_sample_only_exposes_projections(self):
        # Keep the observed r48 Alpha/Beta wire containers, with identities and other values substituted.
        listed, ids = probe.describe_list(host_list(), ENDPOINT)
        panes = probe.describe_view(view(rows()), SESSION, BLOCKS, ids)
        peer = probe.Peer(Mock(), 48, "observer", probe.Interrupt())
        peer.note_event({"type": "event", "seq": 8, "payload": {"type": "hosts_changed", "payload": {"hash": HASH}}})
        peer.note_event({"type": "event", "seq": 9, "payload": {"type": "session_event", "payload": {
            "session_id": SESSION, "event": {"type": "block_created", "payload": rows()[1]},
        }}})
        events = probe.event_summary(peer.take_events(), SESSION, BLOCKS, ids, HASH)
        self.assertEqual(panes, {"revision": 2, "count": 2, "minimized": [], "panes": {
            "local": {"host": "absent", "matches_fixture_id": False, "matches_list_id": False},
            "remote": {"host": "string", "matches_fixture_id": True, "matches_list_id": True},
        }})
        self.assertEqual(listed, {"seq": 1, "error": None, "hosts": "array", "hash": "string",
                                  "hash_nonblank": True, "count": 1, "matching_records": 1, "other_fields": 0, "record": {
                                      "id": "string", "label": "string", "endpoints": "array", "updated_at": "string",
                                      "host_id": "absent", "synthetic_label": probe.BETA, "endpoint_matches": True,
                                  }})
        self.assertEqual(events, {"hosts_changed": [{"seq": 8, "hash": "string", "matches_list_hash": True}],
                                  "session_view_changed": [], "block_created": [{"seq": 9, "pane": "remote",
                                      "host": "string", "matches_fixture_id": True, "matches_list_id": True}]})
        encoded = json.dumps([panes, listed, events])
        for private in (SESSION, LOCAL, REMOTE, HASH, ENDPOINT, probe.HOST_ID, "physical-host-id",
                        "opaque-timestamp", "private record detail", "server.sock", "unix://"):
            self.assertNotIn(private, encoded)

    def test_hidden_layers_and_reversed_rows_match_by_id(self):
        local, remote = rows()
        wrapped = {"view": view([remote])}
        layers = wrapped["view"]["windows"][0]["layers"]
        layers[0]["state"] = "minimized"
        layers.append({"blocks": [local]})
        result = probe.describe_view(probe.unpack_view(wrapped), SESSION, BLOCKS, {probe.HOST_ID})
        self.assertEqual(result["minimized"], ["remote"])
        self.assertTrue(probe.expected_rows(result, {"local": "absent", "remote": "string"}))
        with self.assertRaisesRegex(probe.ProbeFailure, "wrong session"):
            probe.describe_view(wrapped["view"], "another-session", BLOCKS, set())
        layers[0]["blocks"].append(local)
        with self.assertRaisesRegex(probe.ProbeFailure, "ambiguous pane IDs"):
            probe.describe_view(wrapped["view"], SESSION, BLOCKS, set())

    def test_missing_record_is_distinct_from_cleared_host_or_missing_pane(self):
        removed, ids = probe.describe_list(reply({"hosts": [], "hash": "different-hash"}), ENDPOINT)
        self.assertTrue(probe.usable_list(removed, None))
        retained = probe.describe_view(view(rows()), SESSION, BLOCKS, ids)["panes"]["remote"]
        self.assertEqual(retained, {"host": "string", "matches_fixture_id": True, "matches_list_id": False})
        cleared = probe.describe_view(view([rows()[0], {"block_id": REMOTE}]), SESSION, BLOCKS, ids)
        self.assertEqual(cleared["panes"]["remote"]["host"], "absent")
        gone = probe.describe_view(view([rows()[0]]), SESSION, BLOCKS, ids)
        self.assertIsNone(gone["panes"]["remote"])

    def test_malformed_fields_and_other_ids_do_not_match(self):
        for value, kind in ((None, "null"), (False, "boolean"), (1, "number"), ({}, "object"),
                            ([], "array"), ("", "string"), ("non-list-id", "string")):
            with self.subTest(kind=kind, value=value):
                summary = probe.row_summary({"host": value, "host_id": probe.HOST_ID}, {probe.HOST_ID})
                self.assertEqual(summary["host"], kind)
                self.assertFalse(probe.matches_field(summary, "string"))
        wrong = host_list()
        wrong["payload"]["hosts"][0].update(id="different-id", host_id=probe.HOST_ID)
        listed, ids = probe.describe_list(wrong, ENDPOINT)
        self.assertEqual(listed["matching_records"], 0)
        self.assertFalse(probe.row_summary(rows()[1], ids)["matches_list_id"])

    def test_unknown_label_and_error_details_do_not_escape(self):
        unexpected = host_list("unexpected user label")
        unexpected["payload"]["hosts"][0]["endpoints"].append("ssh://example.invalid")
        unexpected["payload"]["permissions"] = ENDPOINT
        listed, _ = probe.describe_list(unexpected, ENDPOINT)
        self.assertEqual(listed["other_fields"], 1)
        self.assertNotIn("permissions", listed)
        self.assertIsNone(listed["record"]["synthetic_label"])
        self.assertFalse(listed["record"]["endpoint_matches"])
        self.assertFalse(probe.usable_list(listed, probe.BETA))
        for code, summary in (("forbidden", "forbidden"), (ENDPOINT, "other"), ({}, "other")):
            failure, ids = probe.describe_list({"error": {"code": code, "message": ENDPOINT}}, ENDPOINT)
            self.assertEqual(failure["error"], summary)
            self.assertIsNone(ids)
            self.assertNotIn(ENDPOINT, json.dumps([listed, failure]))

    def test_change_event_with_no_hash_and_unrelated_session(self):
        result = probe.event_summary([("hosts_changed", 5, None, {}),
                                      ("session_view_changed", 6, "another-session", {"revision": 10})],
                                     SESSION, BLOCKS, set(), HASH)
        self.assertEqual(result["hosts_changed"], [{"seq": 5, "hash": "absent", "matches_list_hash": False}])
        self.assertEqual(result["session_view_changed"], [])


class ReaderTests(unittest.TestCase):
    def test_reader_sequences_and_split_field_mismatch(self):
        fixture = SimpleNamespace(session=SESSION, blocks=BLOCKS)
        inventory = {"sessions": [{"session_id": SESSION}]}
        for role, first, args in (
            ("gui", "session.bootstrap", {"event_scope": "all", "attach_session_ids": []}),
            ("tui-direct", "session.list", {}),
            ("tui-picker", "session.bootstrap", {"event_scope": "session", "attach_session_ids": []}),
            ("bootstrap-selected", "session.bootstrap", {"event_scope": "all", "preferred_session_id": SESSION}),
        ):
            with self.subTest(role=role):
                older = view([rows()[0], {"block_id": REMOTE}])
                if role == "bootstrap-selected":
                    opening = [reply({"selected_session": {"session": {"session_id": SESSION}, "view": older}}, seq=0)]
                else:
                    opening = [reply(inventory if role == "tui-direct" else {"attach_all": inventory}, seq=0),
                               reply({"view": older})]
                peer = Mock(next_request=0)
                peer.rpc.side_effect = [*opening, reply(view(rows())), host_list(), reply({"blocks": rows()}),
                                        *(reply({"block": row}) for row in rows())]
                seen = probe.initial_reads(peer, role, fixture, ENDPOINT)
                prefix = [call(first, **args)]
                if role != "bootstrap-selected":
                    prefix.append(call("session.attach", session_id=SESSION))
                self.assertEqual(peer.rpc.call_args_list, [*prefix, call("session.view", session_id=SESSION),
                    call("hosts.list"), call("session.list_blocks", session_id=SESSION),
                    call("session.describe_block", session_id=SESSION, block_id=LOCAL),
                    call("session.describe_block", session_id=SESSION, block_id=REMOTE)])
                self.assertEqual(seen["embedded_view"]["panes"]["remote"]["host"], "absent")
                self.assertEqual(seen["session.view"]["view"]["panes"]["remote"]["host"], "string")
                self.assertFalse(probe.initial_matches(seen, {"remote": "string", "local": "absent"}, probe.BETA))

    def test_unanswered_change_stops_before_next_mutation(self):
        fixture = SimpleNamespace(session=SESSION, blocks=BLOCKS, setup=Mock(), beta=Mock(sock=ENDPOINT))
        fixture.setup.rpc.side_effect = TimeoutError
        peer = Mock()
        peer.rpc.return_value = reply(view(rows()))
        with self.assertRaises(TimeoutError):
            probe.check_changes(fixture, {"gui": peer}, ENDPOINT, {"local": "absent", "remote": "string"}, Mock())
        fixture.setup.rpc.assert_called_once()
        self.assertEqual(fixture.setup.rpc.call_args.args, ("hosts.put",))

    def test_welcome_requires_exact_selected_revision(self):
        lab = Mock()
        peer = probe.Peer(lab, 48, "gui", probe.Interrupt())
        with self.assertRaisesRegex(probe.ProbeFailure, "wrong API revision"):
            peer.accept_welcome({"type": "welcome", "protocol": "rex.control.v1", "api_revision": 47})


    def test_setup_and_beta_peers_do_not_queue_events(self):
        message = {"type": "event", "seq": 1, "payload": {"type": "hosts_changed", "payload": {"hash": HASH}}}
        for role in ("setup", "beta"):
            peer = probe.Peer(Mock(), 48, role, probe.Interrupt())
            for _ in range(257):
                peer.note_event(message)
            self.assertEqual(peer.take_events(), [])

    def test_stable_rejects_unexpected_creation(self):
        fixture = SimpleNamespace(session=SESSION, blocks={"local": LOCAL}, observer=Mock(selected_revision=31))
        fixture.observer.rpc.side_effect = [reply(view(rows()[:1])), reply({"hosts": [], "hash": HASH})] * 2
        fixture.observer.take_events.side_effect = [[], [("block_created", 2, SESSION, {"block_id": REMOTE})]]
        emit = Mock()
        self.assertTrue(probe.check_creation(fixture, {"local": "absent"}, ENDPOINT, emit))
        self.assertFalse(probe.check_creation(fixture, {"local": "absent"}, ENDPOINT, emit))
        self.assertFalse(emit.call_args.kwargs["matches"])


class ChangeTests(unittest.TestCase):
    expected = {"local": "absent", "remote": "string"}
    notice = ("hosts_changed", 3, None, {"hash": HASH})

    def change_report(self, label=None, *, events=None, list_seq=3, before=None, after=None):
        listed = host_list(label) if label else reply({"hosts": [], "hash": HASH})
        listed["seq"] = list_seq
        peer = Mock()
        peer.rpc.side_effect = [reply(view(rows()) if before is None else before), listed,
                                reply(view(rows()) if after is None else after)]
        peer.take_events.return_value = [self.notice] if events is None else events
        return probe.change_reads(peer, SimpleNamespace(session=SESSION, blocks=BLOCKS), ENDPOINT, 2)

    def test_change_requires_one_matching_notice_with_a_covered_sequence(self):
        for label in (probe.GAMMA, None):
            self.assertTrue(probe.change_matches(self.change_report(label), self.expected, label))
            for events, list_seq in (
                ([], 3), ([self.notice, self.notice], 3),
                ([("hosts_changed", 3, None, {})], 3),
                ([("hosts_changed", 3, None, {"hash": "different-hash"})], 3),
                ([("hosts_changed", None, None, {"hash": HASH})], 3),
                ([self.notice], None), ([self.notice], 2),
            ):
                with self.subTest(label=label, events=events, list_seq=list_seq):
                    report = self.change_report(label, events=events, list_seq=list_seq)
                    self.assertFalse(probe.change_matches(report, self.expected, label))
            self.assertTrue(probe.change_matches(self.change_report(label, list_seq=4), self.expected, label))

    def test_change_rejects_view_event_or_revision_advance(self):
        changed = dict(view(rows()), revision=3)
        for report in (
            self.change_report(events=[self.notice, ("session_view_changed", 2, SESSION, {"revision": 3})]),
            self.change_report(before=changed), self.change_report(after=changed),
            self.change_report(before=changed, after=changed),
        ):
            self.assertFalse(probe.change_matches(report, self.expected, None))

    def test_remove_requires_same_pane_and_host_id_at_positive_pins(self):
        local, remote = rows()
        for invalid in (view([local]), view([local, {"block_id": REMOTE}]),
                        view([local, dict(remote, host="different-host")])):
            for changes in ({"before": invalid}, {"after": invalid}):
                self.assertFalse(probe.change_matches(self.change_report(**changes), self.expected, None))
        omitted = view([local, {"block_id": REMOTE}])
        self.assertTrue(probe.change_matches(self.change_report(before=omitted, after=omitted),
                                             {"local": "absent", "remote": "absent"}, None))

    def check_edits(self, removal, *, missing_reader_notice=False):
        setup = Mock()
        fixture = SimpleNamespace(session=SESSION, blocks=BLOCKS, setup=setup, beta=Mock(sock=ENDPOINT))
        setup.rpc.side_effect = [reply({"hash": HASH}), removal]
        peers = {"gui": Mock(), "tui-direct": Mock()}
        for peer in peers.values():
            peer.rpc.return_value = reply(view(rows()))
        emit = Mock()
        reports = [self.change_report(probe.GAMMA), self.change_report(probe.GAMMA), self.change_report(),
                   self.change_report(events=[] if missing_reader_notice else [self.notice])]
        with patch.object(probe.time, "sleep"), patch.object(probe, "change_reads", side_effect=reports):
            matches = probe.check_changes(fixture, peers, ENDPOINT, self.expected, emit)
        return matches, emit

    def test_remove_requires_success_and_boolean_true(self):
        self.assertTrue(self.check_edits(reply({"removed": True}))[0])
        for removal in (reply({"removed": False}), reply({}), reply({"removed": 1}),
                        {**reply({"removed": True}), "error": {"code": "forbidden"}}):
            with self.subTest(removal=removal):
                matches, emit = self.check_edits(removal)
                self.assertFalse(matches)
                self.assertFalse(emit.call_args_list[3].kwargs["matches"])

    def test_one_failed_reader_changes_the_exit_status(self):
        matches, emit = self.check_edits(reply({"removed": True}), missing_reader_notice=True)
        self.assertFalse(matches)
        self.assertEqual(emit.call_args.kwargs["reader"], "tui-direct")
        self.assertFalse(emit.call_args.kwargs["matches"])
        with patch.object(probe, "run", return_value=matches), contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(probe.main(["x-offline", "--rex", "fixture", "--revision", "48"]), 1)
        self.assertEqual(json.loads(out.getvalue()), {"phase": "result", "matches": False, "teardown": "clean"})


class CleanupTests(unittest.TestCase):
    def test_both_labs_go_down_on_assertion(self):
        with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR") or "/var/tmp") as tmp, \
                patch.dict(os.environ, {"TMPDIR": tmp}), patch.object(probe, "_server_start") as start, \
                patch.object(probe, "_down", return_value=0) as down:
            alpha, beta = [probe.FixtureLab("x-test-" + side) for side in ("a", "b")]
            with self.assertRaisesRegex(AssertionError, "synthetic failure"), contextlib.ExitStack() as stack:
                for lab in (alpha, beta):
                    stack.enter_context(probe.start_lab(lab, Path("fixture"), probe.Interrupt()))
                    self.assertEqual(lab.dir.stat().st_mode & 0o777, 0o700)
                raise AssertionError("synthetic failure")
            self.assertEqual(start.call_args_list, [call(alpha, "fixture"), call(beta, "fixture")])
            self.assertEqual(down.call_args_list, [call(beta), call(alpha)])
            self.assertFalse(alpha.dir.exists())
            self.assertFalse(beta.dir.exists())

    def test_existing_lab_is_not_started_or_stopped(self):
        with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR") or "/var/tmp") as tmp, \
                patch.dict(os.environ, {"TMPDIR": tmp}), patch.object(probe, "_server_start") as start, \
                patch.object(probe, "_down") as down:
            lab = probe.FixtureLab("x-existing")
            lab.dir.mkdir(parents=True)
            with self.assertRaisesRegex(probe.ProbeFailure, "fresh lab name"), \
                    probe.start_lab(lab, Path("fixture"), probe.Interrupt()):
                self.fail("opened existing lab")
            start.assert_not_called()
            down.assert_not_called()
            self.assertTrue(lab.dir.is_dir())

    def test_reusable_lab_keeps_server_identity_and_explicit_client_env(self):
        lab = probe.FixtureLab("x-launch")
        with patch.object(probe.Lab, "env", return_value={"REX_SERVER": "outside", "REX_RUNTIME_DIR": "private"}), \
                patch.object(probe.Lab, "spawn", side_effect=["server-handle", "client-handle"]):
            self.assertEqual(lab.env(REX_OX_API_REVISION=48, TERM="xterm"),
                             {"REX_RUNTIME_DIR": "private", "REX_OX_API_REVISION": "48", "TERM": "xterm"})
            lab.spawn("server")
            self.assertEqual(lab.spawn("gui"), "client-handle")
            self.assertEqual(lab.server, "server-handle")

    def test_cli_failure_scrubs_exception(self):
        with patch.object(probe, "run", side_effect=OSError(ENDPOINT)), contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(probe.main(["x-offline", "--rex", "fixture", "--revision", "48"]), 1)
        self.assertEqual(json.loads(out.getvalue()), {"phase": "failure", "reason": "lab or wire check failed"})


if __name__ == "__main__":
    unittest.main()
