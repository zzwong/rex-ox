import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from addressed_key_probe import (PANES, PRESS, RELEASE, ROUTING_CASES, Mismatch, Sample, Scenario,  # noqa: E402
                                 check_delivery, check_focus, check_pins, check_wire, exit_status, main)
from ownership_probe import ControlPeer, ProbeFailure, View  # noqa: E402
from terminal_link import PROTOCOL  # noqa: E402


class AddressedKeyTest(unittest.TestCase):
    def samples(self, **data):
        return {p: Sample(data.get(p, b""), (80, 24)) for p in PANES}

    def view(self, active="D", focus=None):
        return View(1, active, {"D": "A", "T": "T1"} if focus is None else focus, {}, {})

    def test_each_key_is_counted_only_in_its_target(self):
        check_delivery(self.samples(), self.samples(T2=b"j"), {"T2": b"j"})
        check_delivery(self.samples(T2=b"j"), self.samples(T2=b"j", F=b"j"), {"F": b"j"})
        with self.assertRaisesRegex(ProbeFailure, "A received 1 bytes; expected 0"):
            check_delivery(self.samples(), self.samples(T2=b"j", A=b"j"), {"T2": b"j"})
        with self.assertRaisesRegex(ProbeFailure, "F received 1 bytes; expected 1 exact bytes"):
            check_delivery(self.samples(), self.samples(F=b"k"), {"F": b"j"})

    def test_dropped_pty_or_lost_history_cannot_pass(self):
        missing = self.samples()
        del missing["N"]
        with self.assertRaisesRegex(ProbeFailure, "sample is missing"):
            check_delivery(self.samples(), missing, {})
        with self.assertRaisesRegex(ProbeFailure, "input history changed"):
            check_delivery(self.samples(F=b"j"), self.samples(), {})

    def test_focus_does_not_follow_the_key_target(self):
        check_focus(self.view(), self.view())
        with self.assertRaisesRegex(ProbeFailure, "different active tab"):
            check_focus(self.view(), self.view(active="T"))
        with self.assertRaisesRegex(ProbeFailure, "different tab focus"):
            check_focus(self.view(), self.view(focus={"D": "A", "T": "T2"}))

    def test_a_release_must_deliver_its_own_bytes(self):
        pressed = self.samples(F=PRESS)
        check_delivery(self.samples(), pressed, {"F": PRESS})
        check_delivery(pressed, self.samples(F=PRESS + RELEASE), {"F": RELEASE})
        with self.assertRaisesRegex(ProbeFailure, "F received 0 bytes"):
            check_delivery(pressed, pressed, {"F": RELEASE})
        with self.assertRaisesRegex(ProbeFailure, "F received 6 bytes"):
            check_delivery(pressed, self.samples(F=PRESS + PRESS), {"F": RELEASE})

    def test_relay_detects_missing_or_extra_requests_and_wrong_targets(self):
        addressed = "conn 1 control up request client.key block=0123456789ab\n"
        focused = "conn 1 control up request client.key block=-\n"
        expected = ["0123456789ab", "0123456789ab", "-"]
        check_wire(addressed + addressed + focused, expected)
        for trace in (addressed + focused, addressed * 3 + focused, addressed + focused * 2):
            with self.subTest(trace=trace), self.assertRaisesRegex(ProbeFailure, "key request"):
                check_wire(trace, expected)

    def test_welcomes_must_select_the_exact_pin(self):
        check_pins(30, writer=30, reader=30)
        with self.assertRaisesRegex(ProbeFailure, "wrong revision"):
            check_pins(30, writer=31, reader=30)
        with self.assertRaisesRegex(ProbeFailure, "wrong revision"):
            check_pins(30, writer=30, reader=31)
        peer = ControlPeer(Path("unused"), 30, "writer")
        welcome = {"type": "welcome", "protocol": PROTOCOL, "client": {"id": "synthetic"}}
        with self.assertRaisesRegex(ProbeFailure, "wrong API revision"):
            peer.accept_welcome({**welcome, "api_revision": 31})
        self.assertIsNone(peer.selected_revision)
        peer.accept_welcome({**welcome, "api_revision": 30})
        self.assertEqual(peer.selected_revision, 30)

    def scenario(self):
        return Scenario(SimpleNamespace(dir=Path("unused")), SimpleNamespace(client_id="writer"),
                        SimpleNamespace(client_id="reader"))

    def test_only_routing_cases_gate_exit_status(self):
        observations = {"focus-block": "OBSERVED", "undo-close": "OBSERVED",
                        "detach-resize-only": "OBSERVED", "detach-prior-claim": "OBSERVED"}
        results = {**observations, **dict.fromkeys(ROUTING_CASES, "PASS")}
        self.assertEqual(exit_status(observations), 0)
        self.assertEqual(exit_status(results), 0)
        for name in ROUTING_CASES:
            with self.subTest(name=name):
                self.assertEqual(exit_status({**results, name: "FAIL"}), 1)
        self.assertEqual(exit_status({**results, "detach-resize-only": "FAIL"}), 0)

    def test_case_records_routing_mismatch_and_continues_to_observation(self):
        scenario = self.scenario()

        def mismatch():
            raise Mismatch("wrong PTY")

        with patch("addressed_key_probe.emit") as emit:
            scenario.case("inactive-tab", mismatch)
            emit.assert_called_once_with("case", name="inactive-tab", status="FAIL", reason="wrong PTY")
            scenario.case("unfocused-float", lambda: None)
            scenario.record("detach-resize-only", owner=None, grid=(93, 28))
            emit.assert_called_with("case", name="detach-resize-only", status="OBSERVED", owner=None, grid=(93, 28))
        self.assertEqual(scenario.results, {"inactive-tab": "FAIL", "unfocused-float": "PASS",
                                            "detach-resize-only": "OBSERVED"})
        self.assertEqual(exit_status(scenario.results), 1)

    def test_setup_failure_leaves_no_completed_case(self):
        scenario = self.scenario()

        def fail_setup():
            raise ProbeFailure("PTY unavailable")

        with (patch.object(sys, "argv", ["probe", "test", "--rex", "unused", "--revision", "30"]),
              patch("addressed_key_probe.signal.signal"),
              patch("addressed_key_probe.BenchLab", return_value=SimpleNamespace(interrupted=None, interrupt=None)),
              patch("addressed_key_probe.run", side_effect=lambda *_: scenario.case("inactive-tab", fail_setup)),
              patch("addressed_key_probe.emit") as emit):
            self.assertEqual(main(), 1)
            emit.assert_called_once_with("error", status="FAIL", reason="PTY unavailable")
        self.assertEqual(scenario.results, {})

    def test_reader_failing_to_switch_tabs_is_not_a_key_mismatch(self):
        scenario = self.scenario()
        scenario.tabs = {"T": "T"}
        before = self.view()
        with (patch.object(scenario, "reseed_focus", return_value=before),
              patch.object(scenario, "checkpoint", return_value=(before, {})),
              patch.object(scenario, "focus"), patch.object(scenario, "key") as key):
            with self.assertRaisesRegex(ProbeFailure, "before release") as error:
                scenario.case("press-release", scenario.pair)
        self.assertNotIsInstance(error.exception, Mismatch)
        self.assertEqual(scenario.results, {})
        key.assert_called_once_with("pair-press", before, target="F", data=PRESS)
