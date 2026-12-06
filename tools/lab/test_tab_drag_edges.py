#!/usr/bin/env -S python3 -I -B
"""Pure geometry and EWMH stacking checks for the private edge driver."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from smoke import Failed
from tab_drag_edges import (above_all, assert_no_repeat_markers, assert_no_stray_markers, edge_targets,
                            opening_request, placement_markers)


POSITIONED = "123 tab-drop-placement true\n"
REQUESTED = "123 tab-drop-requested-bounds -120.5 38.4 640.8 480\n"


class EdgeTargetsTest(unittest.TestCase):
    def test_all_edges_and_corners_stay_on_the_output(self):
        targets = edge_targets((1600, 1050))
        self.assertEqual(len(targets), 8)
        self.assertEqual(targets["top"], (800, 1))
        self.assertEqual(targets["bottom-right"], (1598, 1048))
        self.assertTrue(all(0 <= x < 1600 and 0 <= y < 1050 for x, y in targets.values()))
        self.assertEqual(len(set(targets.values())), 8)

    def test_stacking_is_bottom_to_top_and_requires_all_windows(self):
        self.assertTrue(above_all([10, 20, 30, 40], 30, [10, 20]))
        self.assertFalse(above_all([10, 20, 30, 40], 20, [10, 30]))
        self.assertFalse(above_all([10, 20, 30], 40, [10]))
        self.assertFalse(above_all([10, 20, 30], 30, [40]))


class PlacementMarkerTest(unittest.TestCase):
    def test_matches_by_time_window_and_timestamp(self):
        markers = list(placement_markers("50 other-event\n" + POSITIONED + REQUESTED +
                                         (POSITIONED + REQUESTED).replace("123", "321")))
        self.assertEqual(opening_request(markers, 100, 150), (123, [-120.5, 38.4, 640.8, 480]))
        self.assertEqual(opening_request(markers, 300, 350)[0], 321)
        assert_no_repeat_markers(markers, 151, 299)
        assert_no_stray_markers(markers, [(100, 150), (300, 350)])

    def test_requires_one_of_each_in_the_same_opening(self):
        for text in (POSITIONED, REQUESTED, POSITIONED * 2 + REQUESTED, POSITIONED + REQUESTED * 2,
                     REQUESTED + POSITIONED, POSITIONED + REQUESTED.replace("123", "124"),
                     POSITIONED + REQUESTED.replace("123", "99"), POSITIONED.replace("true", "false") + REQUESTED):
            with self.subTest(text=text), self.assertRaises(Failed):
                opening_request(placement_markers(text), 100, 150)

    def test_rejects_malformed_known_markers(self):
        for text in (POSITIONED.replace("123", "bad"), POSITIONED.replace("true", "maybe"),
                     REQUESTED.replace(" 480", ""), REQUESTED.replace("480", "NaN"),
                     REQUESTED.replace("480", "0"), REQUESTED.replace("480", "1e999"), "tab-drop-placement"):
            with self.subTest(text=text), self.assertRaisesRegex(Failed, "marker"):
                list(placement_markers(text))

    def test_rejects_either_kind_of_repeat_or_stray_marker(self):
        for line in (POSITIONED, REQUESTED):
            with self.subTest(line=line):
                stray = line.replace("123", "75")
                markers = list(placement_markers(stray + POSITIONED + REQUESTED))
                opening_request(markers, 100, 150)
                with self.assertRaisesRegex(Failed, "stray"):
                    assert_no_stray_markers(markers, [(100, 150)])
                with self.assertRaisesRegex(Failed, "repeat drop"):
                    assert_no_repeat_markers(markers, 51, 90)


if __name__ == "__main__":
    unittest.main()
