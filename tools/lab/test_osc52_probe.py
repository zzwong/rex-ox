import unittest

from osc52_probe import (
    BEL_QUERY, ST_QUERY, TEST_WRITE, OuterOsc52, Peer, end_marker, markers_pass,
    phase_passes, stream_counts,
)


class Osc52ProbeTests(unittest.TestCase):
    def test_peer_counts_distinguish_query_terminators_and_write(self):
        for phase, osc, counts in (("focused", BEL_QUERY, (1, 0, 0)),
                                   ("background", ST_QUERY, (0, 1, 0)),
                                   ("write", TEST_WRITE, (0, 0, 1))):
            with self.subTest(phase=phase):
                row = stream_counts(b"[" + osc + end_marker(phase), phase, osc)
                self.assertEqual(tuple(row[key] for key in ("bel", "st", "write")), counts)
                self.assertTrue(row["framed"])

    def test_phase_fails_for_duplicate_query_or_extra_wire_record(self):
        phase = "resumed"
        pty = {"a": 0, "b": 0, "bytes": 0}
        events = {"clipboard_written": 0, "other_control": 0}
        good = stream_counts(b"[" + BEL_QUERY + end_marker(phase), phase, BEL_QUERY) | events
        self.assertTrue(phase_passes(pty, [good, good], BEL_QUERY))
        for extra in (BEL_QUERY, b"\x1b_rex1;42;{}\x1b\\"):
            bad = stream_counts(b"[" + extra + BEL_QUERY + end_marker(phase), phase, BEL_QUERY) | events
            self.assertFalse(phase_passes(pty, [good, bad], BEL_QUERY))
        self.assertFalse(phase_passes(pty | {"bytes": 1}, [good, good], BEL_QUERY))
        self.assertFalse(phase_passes(pty, [good, good | {"other_control": 1}], BEL_QUERY))

    def test_write_needs_one_event_on_each_peer_from_the_source(self):
        peer = Peer.__new__(Peer)
        peer.watch("lab-session", "source-pane")

        def block_event(name, block):
            peer.note_event({"payload": {"type": "session_event", "payload": {
                "session_id": "lab-session", "event": {"type": "block_event",
                                                       "payload": {"name": name, "block_id": block}}}}})

        phase = "write"
        raw = stream_counts(b"[" + TEST_WRITE + end_marker(phase), phase, TEST_WRITE)
        pty = {"a": 0, "b": 0, "bytes": 0}
        block_event("process_changed", "source-pane")
        missing = raw | peer.counts
        block_event("clipboard_written", "source-pane")
        good = raw | peer.counts
        self.assertTrue(phase_passes(pty, [good, good], TEST_WRITE))
        self.assertFalse(phase_passes(pty, [good, missing], TEST_WRITE))
        block_event("clipboard_written", "source-pane")
        self.assertFalse(phase_passes(pty, [good, raw | peer.counts], TEST_WRITE))
        peer.watch("lab-session", "source-pane")
        block_event("clipboard_written", "other-pane")
        self.assertFalse(phase_passes(pty, [good, raw | peer.counts], TEST_WRITE))

    def test_marker_check_requires_both_peers_and_no_extra_bytes(self):
        self.assertTrue(markers_pass({"a": 1, "b": 1, "bytes": 2}))
        self.assertFalse(markers_pass({"a": 2, "b": 0, "bytes": 2}))
        self.assertFalse(markers_pass({"a": 1, "b": 1, "bytes": 3}))

    def test_outer_osc52_counter_handles_split_and_adjacent_prefixes(self):
        outer = OuterOsc52()
        for chunk in (b"ordinary", b"\x1b", b"]5", b"2;\x9d52;", b"\x1b]10;?\x07"):
            outer.feed(chunk)
        self.assertEqual(outer.count, 2)
        outer.feed(b"\x9d52;")
        outer.feed(b"?")
        self.assertEqual(outer.count, 3)


if __name__ == "__main__":
    unittest.main()
