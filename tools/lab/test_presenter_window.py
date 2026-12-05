import unittest

from ownership_probe import ProbeFailure
from presenter_window import check_bytes, compare, raised_windows, read_frames


class PresenterWindowTests(unittest.TestCase):
    def test_paint_ids_and_reconnecting_state_are_window_local(self):
        trace = (
            "101 workspace-frame 1\n101 frame 0 0 42\n101 marker RXBENCH10000001\n"
            "102 presenter-frame 2 ready\n103 presenter-frame 2 reconnecting\n"
            "104 workspace-frame 1\n105 presenter-frame 2 ready\n106 presenter-frame 3 read"
        )
        self.assertEqual(read_frames(trace), [
            (101, "workspace", 1, None), (102, "presenter", 2, "ready"),
            (103, "presenter", 2, "reconnecting"), (104, "workspace", 1, None),
            (105, "presenter", 2, "ready"),
        ])

    def test_compares_the_same_checkpoints_and_each_resource(self):
        resources = {"clients": ["connected"], "attachments": {"Lab Alpha": 1},
                     "streams": 1, "grid": [80, 24], "owner": "workspace"}
        baseline = {"open": resources}
        compare(baseline, {"open": dict(resources)})
        for field, extra in [("clients", ["connected"] * 2), ("streams", 2),
                             ("attachments", {"Lab Alpha": 2}), ("grid", [60, 24]), ("owner", None)]:
            with self.subTest(field=field), self.assertRaisesRegex(ProbeFailure, "one-window baseline"):
                compare(baseline, {"open": dict(resources, **{field: extra})})
        with self.assertRaisesRegex(ProbeFailure, "same checkpoints"):
            compare(baseline, {})

    def test_exact_bytes_do_not_accept_swaps_duplicates_or_extra_input(self):
        expected = {"T": b"text", "U": b"\x1b[A", "F": b""}
        self.assertTrue(check_bytes(expected, expected))
        self.assertFalse(check_bytes(dict(expected, U=b"\x1b["), expected))
        for bad in ({"T": b"text", "U": b"\x1b[A", "F": b"x"},
                    dict(expected, T=b"texttext"), dict(expected, T=expected["U"], U=expected["T"])):
            with self.subTest(wire=bad), self.assertRaises(ProbeFailure):
                check_bytes(bad, expected)
        with self.assertRaisesRegex(ProbeFailure, "missing"):
            check_bytes({"T": b"text", "U": b"\x1b[A"}, expected)

    def test_group_raise_distinguishes_a_single_surface_from_both_windows(self):
        group = {1, 2}
        self.assertEqual(raised_windows([2, 3, 1, 4], 3, group), {1})
        self.assertEqual(raised_windows([3, 2, 1, 4], 3, group), group)
        self.assertEqual(raised_windows([1, 2, 4], 3, group), set())


if __name__ == "__main__":
    unittest.main()
