from contextlib import contextmanager
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from diagnostic_receipt import (
    CANARIES, MAX_BYTES, Clipboard, Phase, absent, active_controls, input_dropped, ordered, parse_receipt, recovery,
)
from multi_host_outage import Relay
from smoke import Failed


def receipt(*rows):
    return b"receipt v1\nW1 H1\n" + b"".join(row + b"\n" for row in rows)


class ReceiptTests(unittest.TestCase):
    def parse(self, *rows, scope="active"):
        return parse_receipt(receipt(*rows), scope=scope)

    def test_active_schema_preserves_phase_names_and_aliases(self):
        rows = self.parse(
            b"0 connected C1", b"10 S1 data transport silent", b"10 S1 resume attempted", b"10 S1 resumed",
            b"11 S4294967295 retry scheduled 5000 ms", b"12 control lost C1",
            b"13 back C2 handshake fresh", b"13 A1 recovery start", b"14 A1 attach replied",
            b"14 A1 lease confirmed", b"15 A1 view installed", b"5999"
            + b" input outcome unknown (deadline) C2",
        )
        recovery(rows)
        ordered(rows, "stream", "data transport silent", "resume attempted", "resumed", same_alias=True)
        self.assertEqual(rows[-1], Phase("input", "input outcome unknown (deadline)", 2))

    def test_terminal_route_is_a_closed_vocabulary(self):
        self.parse(b"0 connected C1", b"0 S1 route: pane host (guest)",
                   b"1 S1 guest unavailable; trying workspace server", b"2 S1 route: workspace server")
        with self.assertRaises(Failed):
            self.parse(b"0 connected C1", b"0 S1 route: example.invalid")

    def test_observer_format_has_no_active_rows(self):
        rows = self.parse(
            b"0 observer connected", b"2 observer retry scheduled 15 s", b"150 observer retrying",
            b"151 observer offline/backoff, retry scheduled 240 s", b"999 observer connected",
            scope="observer",
        )
        ordered(rows, "observer", "retry scheduled 15 s", "offline/backoff, retry scheduled 240 s", "connected")
        absent(rows, "control")
        for scope, row in (("observer", b"2 S1 resumed"), ("active", b"2 observer connected")):
            baseline = b"0 observer connected" if scope == "observer" else b"0 connected C1"
            with self.assertRaisesRegex(Failed, "mixed receipt scope"):
                self.parse(baseline, row, scope=scope)

    def test_exact_bytes_and_bounded_numeric_fields(self):
        for data in (
            b"", b"x" * (MAX_BYTES + 1), b"receipt v2\nW1 H1\n0 connecting\n",
            receipt(b"0 connecting")[:-1], receipt(b"0 connecting").replace(b"\n", b"\r\n"),
            receipt(b"0 connecting\x00"), receipt(b"0 connecting\x80"), receipt(b"0 connecting", b""),
            receipt(b"0 connecting ", b"5 disconnected"), receipt(b"0  connecting"),
        ):
            with self.assertRaises(Failed):
                parse_receipt(data, scope="active")
        for row in (
            b"1 connected C0", b"1 connected C01", b"1 connected C4294967296", b"6000 disconnected",
            b"01 disconnected", b"-1 disconnected", b"1 back C2", b"1 gone C1 handshake resumed",
            b"1 S1 retry scheduled 2500 ms", b"1 observer retry scheduled 14 s", b"0 view installed",
            b"1 A1 attach replied {}", b"1 control lost C1\t",
        ):
            with self.assertRaises(Failed):
                self.parse(b"0 connected C1", row)
        with self.assertRaisesRegex(Failed, "relative time"):
            self.parse(b"0 connected C1", b"6 control lost C1", b"5 back C2 handshake resumed")

    def test_ring_accepts_whole_rows_and_saturated_omission_count(self):
        rows = [b"10 S1 resume attempted"] * 128
        self.assertEqual(len(self.parse(b"earlier rows omitted: 4294967295", *rows)), 128)
        for omission in (b"0", b"01", b"4294967296"):
            with self.assertRaises(Failed):
                self.parse(b"earlier rows omitted: " + omission, *rows)
        with self.assertRaisesRegex(Failed, "omission count"):
            self.parse(b"earlier rows omitted: 1", *rows[:-1])
        with self.assertRaisesRegex(Failed, "row limit"):
            self.parse(b"0 connecting", *rows)

    def test_each_private_marker_is_detected_without_echoing_it(self):
        for field, canary in CANARIES.items():
            with self.assertRaises(Failed) as caught:
                self.parse(b"0 connected C1", f'1 disconnected\n"{canary}\\\"\n10 control lost C1'.encode())
            self.assertEqual(str(caught.exception), f"receipt contains {field} canary")

    def test_allowlist_rejects_unknown_data_even_without_canaries(self):
        with self.assertRaises(Failed) as caught:
            self.parse(b"0 connected C1", b'0 control lost C1 {"error":"arbitrary text"}')
        self.assertEqual(str(caught.exception), "receipt row grammar")

    def test_copy_requires_a_clipboard_write_at_every_checkpoint(self):
        valid = receipt(b"0 connected C1")

        class Selection(Clipboard):
            def __init__(self):
                self.data = valid

            @contextmanager
            def seed(self, value):
                self.data = value.encode("ascii")
                yield

            def read(self):
                return self.data

        clipboard = Selection()

        def copy():
            clipboard.data = valid

        self.assertEqual(clipboard.capture(copy), valid)
        with self.assertRaisesRegex(Failed, "copy did not replace the clipboard"):
            clipboard.capture(lambda: None)
        self.assertEqual(clipboard.capture(copy), valid)

    def test_subsequence_keeps_per_producer_order_without_global_order(self):
        phases = self.parse(
            b"0 connected C1", b"1 S1 data transport silent", b"1 A1 recovery start",
            b"2 control lost C1", b"3 back C2 handshake resumed", b"4 S2 resumed", b"4 A1 view installed",
            b"5 S1 resume attempted", b"6 S1 snapshot stream opened",
        )
        recovery(phases)
        ordered(phases, "stream", "data transport silent", "resume attempted", "snapshot stream opened",
                same_alias=True)
        with self.assertRaises(Failed):
            ordered(phases, "stream", "data transport silent", "resumed", same_alias=True)
        with self.assertRaises(Failed):
            ordered(phases, "stream", "snapshot stream opened", "resume attempted")
        with self.assertRaises(Failed):
            absent(phases, "stream", "resumed")

    def test_input_typed_behind_a_lost_create_is_entirely_a_local_drop(self):
        tail = (b"2 control lost C1", b"3 back C2 handshake fresh", b"3 A1 recovery start")
        for wording in (b"input not submitted", b"waiting input discarded"):
            input_dropped(self.parse(b"0 connected C1", b"1 " + wording + b" C1", *tail), 1)
        input_dropped(self.parse(b"0 connected C1", b"1 input not submitted C1",
                                 b"1 waiting input discarded C1", *tail), 1)
        for rows in (
            (b"0 connected C1",),
            (b"0 connected C1", b"1 input not submitted C2"),
            (b"0 connected C1", b"1 input outcome unknown (deadline) C1"),
        ):
            with self.assertRaisesRegex(Failed, "did not account for input"):
                input_dropped(self.parse(*rows), 1)

    def test_workspace_welcome_excludes_inventory_and_the_frozen_predecessor(self):
        relay = Relay(
            "00:00:00 conn 9 control opened\n"
            "00:00:00 conn 9 control down welcome r25\n"
            "00:00:00 conn 9 control up request client.keymap block=-\n"
            "00:00:01 conn 9 control up stalled\n"
            "00:01:00 conn 10 control opened\n"
            "00:01:00 conn 10 control down welcome r25\n"
            "00:01:00 conn 10 control up request client.keymap block=-\n"
            "00:01:02 conn 11 control opened\n"
            "00:01:02 conn 11 control down welcome r25\n"
            "00:01:02 conn 11 control up request session.list block=-\n"
        )
        self.assertEqual(relay.connections("control"), {"9", "10", "11"})
        self.assertEqual(active_controls(relay), {"10"})


if __name__ == "__main__":
    unittest.main()
