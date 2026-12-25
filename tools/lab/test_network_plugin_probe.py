"""The network plugin probe's comparisons, without a server."""

import argparse
import unittest

from network_plugin_probe import judge, parse_dial_reply, plugin_events, redact, revisions, shape, unmoved, without

LAB = {"network": "lab", "addresses": ["lab://alpha"], "state": "needs_login"}
BETA = {"network": "beta", "addresses": [], "state": "needs_login"}


def snapshot(pin, plugins):
    return {"welcome": {"api_revision": pin}, "welcome_shape": {"client": {"id": "str"}},
            "network_plugins": plugins, "status": {"pid": "int"}, "bootstrap_network_plugins": plugins,
            "bootstrap": {"sessions": []}, "hosts": {"hosts": []}, "creators": {}, "help": "digest", "view": {},
            "creators_unmoved": {}, "help_unmoved": "digest",
            "issued_tickets": [["channel_nonce", "ticket"]], "upload_error": None}


def changed(*plugins):
    return {"type": "event", "seq": 1, "payload": {"type": "network_plugins_changed",
                                                   "payload": {"network_plugins": list(plugins)}}}


class ProbeTests(unittest.TestCase):
    def test_shape_keeps_keys_and_types_but_not_values(self):
        self.assertEqual(shape({"b": [1, "x"], "a": {"c": None}}), {"a": {"c": "NoneType"}, "b": ["int", "str"]})
        self.assertEqual(shape({"id": "client:1"}), shape({"id": "client:2"}))

    def test_without_removes_one_nested_member_and_leaves_the_original(self):
        value = {"server_status": {"network_plugins": [LAB], "pid": 1}}
        self.assertEqual(without(value, "server_status", "network_plugins"), {"server_status": {"pid": 1}})
        self.assertIn("network_plugins", value["server_status"])
        self.assertEqual(without({"pid": 1}, "server_status", "network_plugins"), {"pid": 1})

    def test_redact_hides_messages_and_links(self):
        value = {"error": "lab:// needs rex-net-lab. Rex looked in /var/tmp/example", "plugins": [
            {"auth_url": "https://login.example.invalid/a", "state": "needs_login"}]}
        self.assertEqual(redact(value), {"error": "<text>", "plugins": [{"auth_url": "<text>", "state": "needs_login"}]})

    def test_dial_reply_reads_the_status_and_code(self):
        reply = b'HTTP/1.1 409 Conflict\r\nContent-Length: 39\r\n\r\n{"error":"x","code":"needs_login"}     '
        self.assertEqual(parse_dial_reply(reply), {"status": 409, "code": "needs_login"})
        self.assertEqual(parse_dial_reply(b"HTTP/1.1 400 Bad Request\r\n\r\nno upgrade"), {"status": 400, "code": None})

    def test_plugin_events_keep_only_network_plugin_changes(self):
        other = {"type": "event", "seq": 2, "payload": {"type": "session_created", "payload": {}}}
        self.assertEqual(plugin_events([other, changed(LAB)]), [{"network_plugins": [LAB]}])

    def test_judge_expects_plugins_only_from_r53(self):
        pins = [52, 53, 54, 55]
        snapshots = {pin: snapshot(pin, None if pin < 53 else [LAB]) for pin in pins}
        events = {pin: [] if pin < 53 else [changed(LAB, BETA)] for pin in pins}
        self.assertTrue(all(ok for _, ok, _ in judge(pins, snapshots, events)))

    def test_judge_fails_a_pin_that_leaks_or_drops_plugins(self):
        pins = [52, 53, 54, 55]
        for pin, plugins, pin_events in ((52, [LAB], []), (54, None, [changed(LAB)]), (55, [LAB], [])):
            with self.subTest(pin=pin):
                snapshots = {p: snapshot(p, None if p < 53 else [LAB]) for p in pins}
                events = {p: [] if p < 53 else [changed(LAB)] for p in pins}
                snapshots[pin] = snapshot(pin, plugins)
                events[pin] = pin_events
                failed = {check for check, ok, _ in judge(pins, snapshots, events) if not ok}
                self.assertTrue(failed and all(check.startswith(f"r{pin}/") for check in failed), failed)

    def test_judge_fails_any_other_difference_from_the_first_pin(self):
        pins = [52, 55]
        snapshots = {52: snapshot(52, None), 55: snapshot(55, [LAB])}
        snapshots[55]["issued_tickets"] = []
        events = {52: [], 55: [changed(LAB)]}
        failed = [check for check, ok, _ in judge(pins, snapshots, events) if not ok]
        self.assertEqual(failed, ["r55/forwarded upload_begin", "r55/issued_tickets"])

    def test_unmoved_drops_only_what_r72_moves(self):
        older = {"methods": {"step": {"description": "x", "action": {"title": "Step"}}},
                 "keys": [{"key": "j", "action": "step", "title": "Step"}]}
        newer = {"methods": {"step": {"description": "x", "actions": [{"name": "step", "title": "Step"}]}},
                 "keys": [{"key": "j", "action": "step"}]}
        rest = {"methods": {"step": {"description": "x"}}, "keys": [{"key": "j", "action": "step"}]}
        self.assertEqual(unmoved(older), rest)
        self.assertEqual(unmoved(newer), rest)

    def test_judge_lets_only_the_block_actions_change_at_r72(self):
        pins = [70, 71, 72, 73]
        events = {pin: [changed(LAB)] for pin in pins}
        for pin, key, value, failed in (
                (None, None, None, []),
                (71, "creators", {"b": "str"}, ["r71/creators"]),
                (73, "help", "digest", ["r73/help"]),
                (73, "help_unmoved", "other", ["r73/help"]),
                (72, "view", {"b": "str"}, ["r72/view"])):
            with self.subTest(pin=pin, key=key):
                snapshots = {p: snapshot(p, [LAB]) for p in pins}
                for moved in (72, 73):
                    snapshots[moved].update(creators={"actions": ["str"]}, help="moved")
                if pin:
                    snapshots[pin][key] = value
                self.assertEqual([check for check, ok, _ in judge(pins, snapshots, events) if not ok], failed)

    def test_revisions_must_be_offered_by_the_clients(self):
        self.assertEqual(revisions("73,55,52,53"), [52, 53, 55, 73])
        for value in ("19", "74", "52,", ""):
            with self.subTest(value=value), self.assertRaises((argparse.ArgumentTypeError, ValueError)):
                revisions(value)


if __name__ == "__main__":
    unittest.main()
