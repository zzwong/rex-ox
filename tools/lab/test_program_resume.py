"""Offline checks for the Program Resume lab fixture and metadata audit."""

import asyncio
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import AsyncMock, Mock, call, patch

from relay import held_delay, note_request, pump
from resume_audit import RECORDS, block_tag, summary

BLOCK = "block:00000000-0000-7000-8000-000000000001"
TAG = block_tag(BLOCK)
PRIVATE = "fixture-sensitive-value"


class ResumeAuditTests(unittest.TestCase):
    def test_counts_requests_without_dumping_arguments_or_unrecognized_methods(self):
        request = {"type": "request", "payload": {"block_id": BLOCK, "args": [PRIVATE]}}
        for method in ("client.key", "hosts.put", RECORDS, "session.create", "com.superlogical.fs.download_begin",
                       "com.superlogical.fs.upload_begin", "com.superlogical.terminal.drop"):
            self.assertEqual(summary({**request, "method": method}, True), f"request {method} block={TAG}")
        for method in ("write", "program_resume_records", "resize", PRIVATE):
            request["payload"]["method"] = method
            label = method if method != PRIVATE else "other"
            self.assertEqual(summary({**request, "method": "block.method"}, True),
                             f"request block.method/{label} block={TAG}")
        self.assertEqual(summary({**request, "method": PRIVATE}, True), f"request other block={TAG}")
        self.assertEqual(summary({"type": "response", "payload": {"records": [PRIVATE]}}, False),
                         "records_reply records=1 chosen=0 trusted=0 commands=0 env=0")
        self.assertEqual(summary({"type": "welcome", "api_revision": 24, "resume_token": PRIVATE}, False), "welcome r24")

    def test_stable_fixture_direct_and_action_replies_only_report_counts(self):
        path = Path(__file__).resolve().parents[2] / "crates/core/tests/fixtures/program_resume/stable-1.0.1-r31.json"
        fixture = json.loads(path.read_text())
        for key in ("direct_reply", "action_reply"):
            self.assertEqual(summary({"type": "response", "id": PRIVATE, "payload": fixture[key]}, False),
                             "records_reply records=1 chosen=1 trusted=1 commands=1 env=1")
        self.assertEqual(summary(fixture["live_event"], False),
                         f"program_resume_changed report block={TAG} records=1 chosen=1 trusted=1 commands=0 env=0")
        request = json.loads(r'{"type":"request","method":"client.action","payload":'
                             r'{"action":"com.superlogical.terminal.program_resume_\u0072ecords"}}')
        self.assertEqual(summary(request, True), f"request client.action/{RECORDS} block=-")

    def test_action_aliases_are_fixed_labels_and_do_not_match_unrelated_substrings(self):
        for wrapper, field in (("client.action", "action"), ("block.method", "method")):
            for name in (RECORDS, "program_resume_records"):
                for spelling in (name, f"  {name.upper()}\t"):
                    request = {"type": "request", "method": f" {wrapper.upper()} ", "payload": {
                        field: spelling, "block_id": BLOCK, "args": {"env": PRIVATE},
                    }}
                    self.assertEqual(summary(request, True), f"request {wrapper}/{name} block={TAG}")
            for name in (PRIVATE, f"prefix.{RECORDS}", f"{RECORDS}.suffix", None, [RECORDS]):
                request = {"type": "request", "method": wrapper, "payload": {
                    field: name, "block_id": BLOCK, "args": PRIVATE,
                }}
                self.assertEqual(summary(request, True), f"request {wrapper}/other block={TAG}")
        for name in (RECORDS, "program_resume_records"):
            self.assertEqual(summary({"type": "request", "method": f" {name.upper()} "}, True),
                             f"request {name} block=-")

    def test_replies_count_env_fields_without_reading_names_values_or_members(self):
        record = {"program": "resume-demo", "chosen": True, "trusted": True,
                  "command": ["resume-demo", "-I", "fixture.py", "--restored"],
                  "env": ["LAB_FAKE_TOKEN=sk-test-SYNTHETIC-0000", "LAB_ALPHA=lab=only"]}
        for env in (record["env"], None, [], PRIVATE, {PRIVATE: [PRIVATE]}, 17):
            records = [{**record, "env": env}, {"env": None}, {"future": {"env": PRIVATE}}, PRIVATE]
            for payload in ({"records": records}, {"client_actions": [], "result": {"records": records}}):
                with self.subTest(env=type(env).__name__, wrapper="result" in payload):
                    line = summary({"type": "response", "id": PRIVATE, "payload": payload}, False)
                    self.assertEqual(line, "records_reply records=4 chosen=1 trusted=1 commands=1 env=2")
                    for private in (PRIVATE, "LAB_FAKE_TOKEN", "sk-test-SYNTHETIC-0000", "LAB_ALPHA", "lab=only",
                                    "resume-demo", "fixture.py", "--restored"):
                        self.assertNotIn(private, line)
        for payload in ({"records": PRIVATE}, {"result": {"records": None}}, {"error": {"message": PRIVATE}}):
            self.assertIsNone(summary({"type": "response", "payload": payload}, False))
        self.assertIsNone(summary({"type": "error", "payload": {"message": PRIVATE}}, False))

    def test_handoff_audit_keeps_only_create_key_presence_and_question_message_kinds(self):
        request = {"type": "request", "method": "session.new_window", "id": PRIVATE,
                   "payload": {"idempotency_key": PRIVATE, "session_id": PRIVATE}}
        self.assertEqual(summary(request, True), "request session.new_window block=- key=present")
        del request["payload"]["idempotency_key"]
        self.assertEqual(summary(request, True), "request session.new_window block=- key=absent")
        request.update(method="client.reply", payload={"call_id": PRIVATE, "result": {"text": PRIVATE}})
        self.assertEqual(summary(request, True), "request client.reply block=-")
        event = {"type": "event", "payload": {"type": "client_prompt_requested",
                 "payload": {"call_id": PRIVATE, "prompt": {"title": PRIVATE, "value": PRIVATE}}}}
        self.assertEqual(summary(event, False), "client_prompt_requested")

    def test_report_clear_and_close_identify_only_a_block_tag_and_fixed_metadata(self):
        self.assertNotIn(BLOCK, TAG)
        self.assertNotEqual(TAG, block_tag(BLOCK[:-1] + "2"))
        self.assertEqual(block_tag(PRIVATE), "-")
        block = {"block_id": BLOCK, "creator_name": "com.superlogical.terminal", "name": "program_resume_changed"}
        inner = {"type": "block_event", "payload": block}
        event = {"type": "event", "payload": {"type": "session_event", "payload": {"event": inner}}}
        record = dict.fromkeys(("program", "owner", "cwd", "command"), PRIVATE)
        block["payload"] = {"reason": "report", "records": [{**record, "chosen": True, "trusted": True}]}
        self.assertEqual(summary(event, False),
                         f"program_resume_changed report block={TAG} records=1 chosen=1 trusted=1 commands=1 env=0")
        block["payload"] = {"reason": "detected", "records": [
            {"command": PRIVATE, "reported_command": PRIVATE, "env": [PRIVATE]},
            {"reported_command": PRIVATE, "env": {PRIVATE: PRIVATE}}, {"source": PRIVATE},
        ]}
        self.assertEqual(summary(event, False),
                         f"program_resume_changed detected block={TAG} records=3 chosen=0 trusted=0 commands=2 env=2")
        for reason in ("clear", PRIVATE):
            block["payload"] = {"reason": reason, "records": []}
            label = reason if reason != PRIVATE else "other"
            self.assertEqual(summary(event, False),
                             f"program_resume_changed {label} block={TAG} records=0 chosen=0 trusted=0 commands=0 env=0")
        inner["type"] = "block_closed"
        self.assertEqual(summary(event, False), f"block_closed block={TAG}")

class RelayHoldTests(unittest.TestCase):
    def test_hold_is_connection_scoped_and_keeps_its_delay_without_logging_the_wire_id(self):
        a, b = {}, {}
        hold = {"hold": {"method": RECORDS, "nth": 1, "ms": 4000}}
        request = {"type": "request", "id": PRIVATE, "method": RECORDS}
        reply = {"type": "response", "id": PRIVATE}
        with patch("relay.settings", hold), patch("relay.hold_seen", 0), patch("relay.log") as log:
            note_request("conn 1 control up", request, a)
            note_request("conn 2 control up", request, b)
            self.assertIsNone(held_delay(reply, b))
            hold["hold"] = None
            self.assertEqual(held_delay(reply, a), 4000)
            self.assertIsNone(held_delay(reply, a))
        log.assert_called_once_with(f"conn 1 control up holding the reply to {RECORDS} for 4000 ms")


class RelayPumpTests(unittest.IsolatedAsyncioTestCase):
    async def test_eof_drops_a_held_reply_even_if_the_writer_is_not_closing(self):
        head = b"HTTP/1.1 101 Switching Protocols\r\n\r\n"
        reply = b'{"type":"response","id":"fixture-id"}'
        reader = asyncio.StreamReader()
        reader.feed_data(head + bytes((0x81, len(reply))) + reply)
        reader.feed_eof()
        writer = Mock(drain=AsyncMock(), **{"can_write_eof.return_value": True, "is_closing.return_value": False})
        dropped = asyncio.Event()
        with patch("relay.log", side_effect=lambda line: "dropped" in line and dropped.set()) as log:
            await pump("conn 1 control down", reader, writer, "control", 0, False, {"fixture-id": 20}, False, set())
            await asyncio.wait_for(dropped.wait(), timeout=1)
        writer.write.assert_called_once_with(head)
        writer.write_eof.assert_called_once_with()
        self.assertEqual(log.call_args_list, [
            call("conn 1 control down captured the held reply"),
            call("conn 1 control down dropped the held reply after disconnect"),
        ])


class ResumeFixtureTests(unittest.TestCase):
    def test_restored_fixture_only_appends_a_count_in_a_prepared_workspace(self):
        fixture = Path(__file__).with_name("program_resume_fixture.py").resolve()
        argv = [sys.executable, "-I", "-B", str(fixture), "--restored"]
        with tempfile.TemporaryDirectory(prefix="resume-fixture-", dir=os.environ.get("TMPDIR", "/var/tmp")) as directory:
            work = Path(directory)
            self.assertNotEqual(subprocess.run(argv, cwd=work, capture_output=True).returncode, 0)
            self.assertEqual(list(work.iterdir()), [])
            guard = work / ".resume-demo-workspace"
            guard.touch()
            for _ in range(2):
                result = subprocess.run(argv, cwd=work, capture_output=True, check=True)
                self.assertEqual((result.stdout, result.stderr), (b"", b""))
            marker = work / "restored.count"
            self.assertEqual(marker.read_text(), "1\n1\n")
            self.assertEqual(set(work.iterdir()), {guard, marker})
