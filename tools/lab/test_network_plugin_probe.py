"""The network plugin probe's comparisons, without a server."""

import argparse
import json
import unittest
from types import SimpleNamespace

from network_plugin_probe import (
    action_lists, compare, judge, parse_dial_reply, plugin_events, redact, revisions, shape, without)

LAB = {"network": "lab", "addresses": ["lab://alpha"], "state": "needs_login"}
BETA = {"network": "beta", "addresses": [], "state": "needs_login"}


def snapshot(pin, plugins):
    return {"welcome": {"api_revision": pin}, "welcome_shape": {"client": {"id": "str"}},
            "network_plugins": plugins, "status": {"pid": "int"}, "bootstrap_network_plugins": plugins,
            "bootstrap": {"sessions": []}, "hosts": {"hosts": []}, "creators": {}, "help": "digest", "view": {},
            "creators_aligned": "digest", "help_aligned": "digest",
            "issued_tickets": [["channel_nonce", "ticket"]], "upload_error": None}


def changed(*plugins):
    return {"type": "event", "seq": 1, "payload": {"type": "network_plugins_changed",
                                                   "payload": {"network_plugins": list(plugins)}}}


def listing(pin):
    """block_creator.list and help.all for one block at a pin. Below r72 `actions` holds only `clear`."""
    clear = {"title": "Clear Terminal", "description": "Clear the screen."}
    step = {"title": "Next Item", "description": "Select the next item.", "repeats": True}
    methods = {"clear": {"description": "Clear the screen.", "actions": [{"name": "clear", **clear}]},
               "select_next": {"description": "Select the next item."},
               "shortcuts": {"output_schema": {"properties": {"actions": {"type": "array"}}}}}
    key = {"key": "arrow_down", "action": "select_next"}
    if pin < 72:
        methods["clear"]["action"], methods["select_next"]["action"], key["title"] = clear, step, step["title"]
    else:
        methods["select_next"]["actions"] = [{"name": "select_next", **step, "no_palette": True}]
    described = [{"name": name, "actions": method["actions"]} if "actions" in method else {"name": name}
                 for name, method in methods.items()]
    client = {"client.action": {"action": {"type": "string"}, "args": {}},
              "client.key": {"key": {"properties": {"action": {"enum": ["press", "release", "repeat"]}}}}}
    creator = "com.superlogical.terminal"
    return json.loads(json.dumps({
        "block_creator.list": {"creators": [{"name": creator, "api": {"methods": methods, "keys": [key]}}]},
        "help.all": {"methods": [{"name": name, "input_schema": {"properties": arguments}}
                                 for name, arguments in client.items()],
                     "block_types": [{"creator": creator, "methods": described}]}}))


class ActionListTests(unittest.TestCase):
    PINS = [69, 70, 71, 72, 73]

    def differing(self, damage=None, pins=(72, 73)):
        """The comparisons that fail after `damage` to the block's API, its help and the client methods' arguments."""
        snapshots = {}
        for pin in self.PINS:
            sent = listing(pin)
            if damage and pin in pins:
                described = sent["help.all"]
                damage(sent["block_creator.list"]["creators"][0]["api"], described["block_types"][0]["methods"],
                       {method["name"]: method["input_schema"]["properties"] for method in described["methods"]})
            snapshots[pin] = action_lists(SimpleNamespace(revision=pin, result=sent.get))
        return [f"r{pin}/{key}" for pin in self.PINS for key in ("creators", "help")
                if not compare(snapshots, self.PINS, pin, key)[0]]

    def test_the_two_forms_of_the_same_actions_match(self):
        self.assertEqual(self.differing(), [])

    def test_no_actions_at_all_from_r72_differ(self):
        def damage(api, described, _):
            for method in (*api["methods"].values(), *described):
                method.pop("actions", None)
        self.assertEqual(self.differing(damage), ["r72/creators", "r73/creators"])

    def test_one_action_missing_from_r72_differs(self):
        def damage(api, described, _):
            del api["methods"]["clear"]["actions"], described[0]["actions"]
        self.assertEqual(self.differing(damage), ["r72/creators", "r73/creators"])

    def test_actions_without_titles_from_r72_differ(self):
        def damage(api, described, _):
            for method in (*api["methods"].values(), *described):
                for action in method.get("actions", []):
                    del action["title"]
        self.assertEqual(self.differing(damage), ["r72/creators", "r73/creators"])

    def test_the_older_form_from_r72_differs(self):
        def damage(api, described, _):
            older = listing(71)
            api.update(older["block_creator.list"]["creators"][0]["api"])
            described[:] = older["help.all"]["block_types"][0]["methods"]
        self.assertEqual(self.differing(damage), ["r72/creators", "r73/creators"])

    def test_client_action_without_its_action_argument_from_r72_differs(self):
        self.assertEqual(self.differing(lambda api, described, client: client["client.action"].pop("action")),
                         ["r72/help", "r73/help"])

    def test_client_key_that_allows_only_press_from_r72_differs(self):
        def damage(api, described, client):
            client["client.key"]["key"]["properties"]["action"]["enum"] = ["press"]
        self.assertEqual(self.differing(damage), ["r72/help", "r73/help"])

    def test_help_that_leaves_out_an_action_from_r72_differs(self):
        self.assertEqual(self.differing(lambda api, described, client: described[1].pop("actions")),
                         ["r72/help", "r73/help"])

    def test_a_missing_method_from_r72_differs(self):
        self.assertEqual(self.differing(lambda api, described, client: api["methods"].pop("shortcuts")),
                         ["r72/creators", "r73/creators"])

    def test_a_missing_block_key_from_r72_differs(self):
        self.assertEqual(self.differing(lambda api, described, client: api["keys"].clear()),
                         ["r72/creators", "r73/creators"])

    def test_the_newer_form_at_r71_differs(self):
        def damage(api, described, _):
            newer = listing(72)
            api.update(newer["block_creator.list"]["creators"][0]["api"])
            described[:] = newer["help.all"]["block_types"][0]["methods"]
        self.assertEqual(self.differing(damage, [71]), ["r71/creators", "r71/help"])

    def test_one_action_missing_at_r73_alone_differs(self):
        def damage(api, described, _):
            del api["methods"]["clear"]["actions"], described[0]["actions"]
        self.assertEqual(self.differing(damage, [73]), ["r73/creators", "r73/help"])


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

    def test_judge_lets_only_the_block_actions_change_at_r72(self):
        pins = [70, 71, 72, 73]
        events = {pin: [changed(LAB)] for pin in pins}
        for pin, key, value, failed in (
                (None, None, None, []),
                (71, "creators", {"b": "str"}, ["r71/creators"]),
                (72, "creators_aligned", "other", ["r72/creators"]),
                (73, "help", "digest", ["r73/help"]),
                (73, "help_aligned", "other", ["r73/help"]),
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
