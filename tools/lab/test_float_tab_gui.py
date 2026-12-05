import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from float_tab_gui import connections, painted_bounds_match, split_prefix
from float_tab_probe import SOURCES, plan, seeded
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

    def test_held_third_reply_checks_the_applied_prefix_not_the_acknowledged_prefix(self):
        source = SOURCES["split3"]
        start = seeded(source)
        steps = plan(source)
        partial = split_prefix(start, steps[:3], "L5")
        self.assertEqual(partial.tab("B").layers[-1].tree, ("vertical", 0.3, "B", "E"))
        self.assertEqual(partial.tab("C").name, "T")
        complete = split_prefix(start, steps, "L5")
        self.assertEqual(complete.tab("B").layers[-1].tree, source)
        self.assertEqual(complete.tab("B").focus, "C")
        self.assertEqual([tab.name for tab in complete.tabs], ["D", "U"])

    def test_stream_continuity_counts_closed_and_reopened_streams(self):
        log = """00:00:00 conn 1 control opened
00:00:01 conn 2 data opened
00:00:02 conn 2 data closed
00:00:03 conn 3 data opened
00:00:04 conn 4 other opened
"""
        self.assertEqual(connections(log), 2)
