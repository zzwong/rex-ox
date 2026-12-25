"""The device policy probe's comparisons, without a server."""

import copy
import json
import tempfile
import unittest
from pathlib import Path

from device_policy_probe import event_types, judge, tcp_listeners, write_policy

RULE_ON = {"allowed": True}
RULE_OFF = {"allowed": False, "cause": "key", "key": "allow_network_plugins"}
ANONYMOUS_OFF = {"allowed": False, "cause": "key", "key": "allow_anonymous"}
TICKET = {"error": None, "issued_tickets": [["channel_nonce", "data_ref_id", "expires_in_ms", "subprotocol", "ticket"]]}


def snapshot(pin, rule, later):
    policy = {"managed": True, "managed_by": "Lab Alpha", "anonymous": ANONYMOUS_OFF if later else {"allowed": True}}
    bootstrap = dict(policy, **({"network_plugins": rule} if rule is not None else {}))
    return {"welcome": {"api_revision": pin}, "features": ["device_policy"], "welcome_shape": {"client": "str"},
            "rule": rule, "device_policy": policy, "bootstrap_policy": bootstrap,
            "listeners": ["unix", "unix"] if later else ["unix", "tcp", "unix"], "status": {"pid": "int"},
            "bootstrap": {"sessions": []}, "hosts": {"hosts": []}, "creators": {}, "help": "digest", "view": {},
            "creators_aligned": "digest", "help_aligned": "digest",
            "ticket": {"error": None, "issued_tickets": []}, "forwarded_ticket": copy.deepcopy(TICKET)}


def fixture(pins):
    before = {pin: snapshot(pin, RULE_ON if pin >= 57 else None, False) for pin in pins}
    after = {pin: snapshot(pin, RULE_OFF if pin >= 57 else None, True) for pin in pins}
    return before, after, {pin: ["session_event"] for pin in pins}


class ProbeTests(unittest.TestCase):
    def test_judge_expects_the_network_plugin_rule_only_from_r57(self):
        pins = [55, 56, 57]
        self.assertTrue(all(ok for _, ok, _ in judge(pins, *fixture(pins))))

    def test_judge_fails_a_pin_that_leaks_or_drops_the_rule(self):
        pins = [55, 56, 57]
        for pin, phase, rule in ((56, 0, RULE_ON), (57, 0, None), (57, 1, RULE_ON), (55, 1, RULE_OFF)):
            with self.subTest(pin=pin, phase=phase):
                snapshots = fixture(pins)
                snapshots[phase][pin]["rule"] = rule
                bootstrap = snapshots[phase][pin]["bootstrap_policy"]
                bootstrap.pop("network_plugins", None)
                if rule is not None:
                    bootstrap["network_plugins"] = rule
                failed = {check for check, ok, _ in judge(pins, *snapshots) if not ok}
                self.assertTrue(failed and all(check.startswith(f"r{pin}/") for check in failed), failed)

    def test_judge_fails_a_listener_that_stays_open_or_another_that_closes(self):
        pins = [55, 57]
        for later in (["unix", "tcp", "unix"], ["unix"]):
            with self.subTest(later=later):
                before, after, events = fixture(pins)
                for pin in pins:
                    after[pin]["listeners"] = later
                failed = {check for check, ok, _ in judge(pins, before, after, events) if not ok}
                self.assertEqual(failed, {"r55/tcp listener closed", "r57/tcp listener closed"})

    def test_judge_fails_any_other_difference_from_the_first_pin(self):
        pins = [55, 57]
        before, after, events = fixture(pins)
        before[57]["forwarded_ticket"]["issued_tickets"] = []
        after[57]["device_policy"]["restart_required"] = [{"setting": "allow_anonymous", "name": "127.0.0.1:0"}]
        events[57] = ["session_event", "session_view_changed"]
        failed = sorted(check for check, ok, _ in judge(pins, before, after, events) if not ok)
        self.assertEqual(failed, ["r57/events during the policy change", "r57/forwarded data.connect",
                                  "r57/later device_policy", "r57/later restart_required and disabled",
                                  "r57/later session.bootstrap device_policy"])

    def test_judge_lets_only_the_block_actions_change_at_r72(self):
        pins = [71, 72]
        for key, failed in (("creators", []), ("creators_aligned", ["r72/later creators"]),
                            ("hosts", ["r72/later hosts"])):
            with self.subTest(key=key):
                before, after, events = fixture(pins)
                after[72][key] = {"b": "str"}
                self.assertEqual([check for check, ok, _ in judge(pins, before, after, events) if not ok], failed)

    def test_event_types_drop_process_samples_and_repeats(self):
        events = [{"type": "event", "payload": {"type": name}} for name in ("session_event", "process_changed",
                                                                             "session_event")]
        self.assertEqual(event_types([*events, {"type": "response"}]), ["session_event"])

    def test_tcp_listeners_and_policy_writes(self):
        status = {"listeners": [{"transport": "unix"}, {"transport": "tcp"}]}
        self.assertEqual(tcp_listeners(status), [{"transport": "tcp"}])
        self.assertEqual(tcp_listeners({}), [])
        with tempfile.TemporaryDirectory(prefix="rex-ox-policy-test-") as scratch:
            path = Path(scratch) / "device-policy.jsonc"
            write_policy(path, {"version": 1})
            write_policy(path, {"version": 1, "allow_anonymous": False})
            self.assertEqual(json.loads(path.read_text()), {"version": 1, "allow_anonymous": False})
            self.assertEqual(path.stat().st_mode & 0o777, 0o644)
            self.assertEqual(sorted(p.name for p in Path(scratch).iterdir()), ["device-policy.jsonc"])


if __name__ == "__main__":
    unittest.main()
