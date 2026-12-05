import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from float_tab_gui import connections, painted_bounds_match
from smoke import Rect


class FloatTabGuiTests(unittest.TestCase):
    def test_rendered_bounds_account_for_stage_origin_and_rounding(self):
        stage = Rect(258, 8, 814, 724)
        card = Rect(381, 95, 570, 521)
        expected = (0.15, 0.12, 0.7, 0.72)
        self.assertTrue(painted_bounds_match(stage, card, expected))
        self.assertFalse(painted_bounds_match(stage, Rect(381, 95, 557, 521), expected))
        self.assertFalse(painted_bounds_match(stage, Rect(125, 87, 570, 521), expected))
        self.assertFalse(painted_bounds_match(stage, None, expected))

    def test_stream_continuity_counts_closed_and_reopened_streams(self):
        log = """00:00:00 conn 1 control opened
00:00:01 conn 2 data opened
00:00:02 conn 2 data closed
00:00:03 conn 3 data opened
00:00:04 conn 4 other opened
"""
        self.assertEqual(connections(log), 2)
