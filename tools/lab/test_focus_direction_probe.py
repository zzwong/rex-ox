import unittest

from focus_direction_probe import CASES, Case, geometry, leaves, rects, variants, zoom_state


class FocusDirectionProbeChecks(unittest.TestCase):
    def test_split_fractions_become_rectangles_in_pane_order(self):
        tree = ("vertical", 0.5, ("horizontal", 0.25, "a", "b"), "c")
        self.assertEqual(list(rects(tree)), leaves(tree))
        self.assertEqual(rects(tree), {"a": (0.0, 0.0, 0.25, 0.5), "b": (0.25, 0.0, 0.75, 0.5),
                                       "c": (0.0, 0.5, 1.0, 0.5)})

    def test_floats_follow_the_tiles_and_the_origin_is_focused_last(self):
        case = Case("x", ("horizontal", 0.5, "l", "r"), ("r", "l"), "right", floats=(("f", (0.5, 0.1, 0.3, 0.3)),))
        self.assertEqual(list(geometry(case)), ["l", "r", "f"])
        self.assertEqual(case.start, "l")
        forward, reverse = variants("v", "t", "o", "up", ("a", "b"))
        self.assertEqual((forward.order, reverse.order), (("a", "b", "o"), ("b", "a", "o")))

    def test_zoom_kind_distinguishes_fullscreen_from_the_tiled_zoom_alias(self):
        self.assertEqual(zoom_state({}), (None, None))
        self.assertEqual(zoom_state({"zoomed_block_id": "f"}), ("fullscreen", "f"))
        self.assertEqual(zoom_state({"tiled_zoomed_block_id": "l", "zoomed_block_id": "l"}), ("tiled", "l"))
        self.assertEqual(zoom_state({"tiled_zoomed_block_id": "l", "zoomed_block_id": "f"}), ("fullscreen", "f"))

    def test_every_case_has_a_unique_name_and_known_panes(self):
        self.assertEqual(len({case.name for case in CASES}), len(CASES))
        for case in CASES:
            panes = set(leaves(case.tree)) | {alias for alias, _ in case.floats}
            self.assertLessEqual(set(case.order) | set(case.minimized) | {case.zoom or case.start}, panes, case.name)


if __name__ == "__main__":
    unittest.main()
