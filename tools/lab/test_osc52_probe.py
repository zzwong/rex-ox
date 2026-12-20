import io
import os
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from osc52_probe import (
    HERE, BEL_QUERY, ST_QUERY, TEST_WRITE, TUI_DRAINED, TUI_PAINT, TUI_READY,
    OuterOsc52, Peer, continuous_tui_stream, count_input, create_session, dispatch,
    end_marker, marker_tag, markers_pass, phase_passes, stream_counts,
)

PRIVATE_PATH = "/private/lab/fixture"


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

    def test_data_restart_or_reconnect_invalidates_the_tui_sample(self):
        pid = 42
        trace = "10:00:00 conn 2 data opened\n10:00:00 conn 2 data down perf data welcome peer=pid:42\n"
        for value in (TUI_READY, TUI_PAINT, TUI_DRAINED):
            trace += f"10:00:01 conn 2 data down perf data marker={marker_tag(value)} peer=pid:42\n"
        self.assertTrue(continuous_tui_stream(trace, pid))
        self.assertFalse(continuous_tui_stream(trace, 43))
        self.assertFalse(continuous_tui_stream(trace.replace(marker_tag(TUI_DRAINED), "missing"), pid))
        for event in ("2 data closed", "3 data opened"):
            self.assertFalse(continuous_tui_stream(trace + f"10:00:02 conn {event}\n", pid))

    def test_delayed_reader_drains_queued_input_even_if_stop_already_exists(self):
        with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR") or "/var/tmp") as path:
            stop, ack = (Path(path) / name for name in ("stop", "started"))
            stop.touch()
            incoming, writer = os.pipe()
            try:
                os.write(writer, b"XY")
                actual = count_input(0.5, stop=stop, started=ack, fd=incoming)
            finally:
                os.close(incoming)
                os.close(writer)
            self.assertTrue(ack.exists())
            self.assertEqual(actual, {"a": 1, "b": 1, "bytes": 2})

    def test_argument_errors_do_not_echo_paths(self):
        for argv in (("fixtures", PRIVATE_PATH), ("--fixture", PRIVATE_PATH, "invalid")):
            with self.subTest(argv=argv):
                result = subprocess.run([sys.executable, "-IB", str(HERE), *argv], capture_output=True, timeout=5)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(result.stdout, b"")
                self.assertEqual(result.stderr, b"osc52_probe: invalid arguments; see --help\n")

    def test_closed_stdout_has_no_traceback_on_error_or_help(self):
        for arg in (PRIVATE_PATH, "--help"):
            with self.subTest(arg=arg):
                reader, writer = os.pipe()
                os.close(reader)
                try:
                    result = subprocess.run([sys.executable, "-IB", str(HERE), arg], stdout=writer,
                                            stderr=subprocess.PIPE, timeout=5)
                finally:
                    os.close(writer)
                self.assertEqual(result.returncode, 1)
                self.assertEqual(result.stderr, b"")

    def test_empty_initial_windows_is_a_sanitized_probe_error(self):
        peer = Mock()
        peer.call.return_value = {"session_id": "lab-session", "initial_windows": []}
        with patch("osc52_probe.signal.signal"), redirect_stdout(io.StringIO()) as out, redirect_stderr(io.StringIO()) as err:
            with patch("osc52_probe.verified_fixture", side_effect=lambda *_: create_session(
                    peer, SimpleNamespace(home=PRIVATE_PATH), [])):
                self.assertEqual(dispatch([PRIVATE_PATH]), 1)
        self.assertEqual(err.getvalue(), "")
        self.assertIn("expected exactly one initial window", out.getvalue())
        self.assertNotIn(PRIVATE_PATH, out.getvalue())

    def test_unexpected_fixture_error_has_no_traceback_or_paths(self):
        with patch("osc52_probe.fixture", side_effect=IndexError(PRIVATE_PATH)):
            with redirect_stdout(io.StringIO()) as out, redirect_stderr(io.StringIO()) as err:
                self.assertEqual(dispatch(["--fixture", PRIVATE_PATH, "tui"]), 1)
        self.assertEqual((out.getvalue(), err.getvalue()), ("", ""))


if __name__ == "__main__":
    unittest.main()
