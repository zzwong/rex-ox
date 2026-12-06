from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import tab_drag_out as drag
import x11_second_output as fixture
from smoke import Failed, Rect


INVENTORY = """Monitors: 2
 0: +*LabLeft 1600/423x1050/278+0+0  screen
 1: LabRight 1600/423x1050/278+1600+0
"""


class SecondOutputTests(unittest.TestCase):
    def test_parse_active_monitor_geometry(self):
        self.assertEqual(fixture.monitor_rects(INVENTORY), fixture.MONITORS)

    def test_rejects_partial_or_duplicate_inventory(self):
        for text in ("", "Monitors: 2\n", INVENTORY.replace("LabRight", "LabLeft"),
                     INVENTORY.replace("1600/423x1050/278+1600+0", "invalid")):
            with self.subTest(text=text), self.assertRaises(Failed):
                fixture.monitor_rects(text)

    def test_single_screen_is_not_two_monitors(self):
        check = object.__new__(fixture.SecondOutputDrag)
        check.randr = Mock(return_value="Monitors: 1\n 0: +screen 3200/847x1050/278+0+0  screen\n")
        with self.assertRaisesRegex(Failed, "two active"):
            check.inventory()

    def test_both_inventory_views_must_match(self):
        check = object.__new__(fixture.SecondOutputDrag)
        check.randr = Mock(return_value=INVENTORY)
        check.inventory()
        self.assertEqual(check.randr.call_args_list, [unittest.mock.call("--listmonitors"),
                                                     unittest.mock.call("--listactivemonitors")])

    def test_starts_wm_before_subdividing_and_gui_after_inventory_check(self):
        check = object.__new__(fixture.SecondOutputDrag)
        order = []
        def randr(*args):
            order.append(args[0])
            return "screen connected 3200x1050+0+0\n"

        check.randr = Mock(side_effect=randr)
        check.inventory = Mock(side_effect=lambda: order.append("inventory"))
        with patch.object(fixture, "start_xfwm", side_effect=lambda *args: order.append("wm")) as start, \
                patch.object(drag.ProductDrag, "launch", side_effect=lambda *args, **kw: order.append("gui")):
            check.launch("B", "Lab Peer", "above", False)
            check.launch("A", "Lab Tabs", "above", True)
        self.assertEqual(order, ["wm", "--query", "--setmonitor", "--setmonitor", "inventory", "gui",
                                 "inventory", "gui", "inventory"])
        start.assert_called_once_with(check, fixture.SCREEN, drag.emit)

    def test_clear_error_for_an_incompatible_xvfb_output(self):
        check = object.__new__(fixture.SecondOutputDrag)
        check.randr = Mock(return_value="Other connected 3200x1050+0+0\n")
        with patch.object(fixture, "start_xfwm"), self.assertRaisesRegex(Failed, "Xvfb output named 'screen'"):
            check.launch("B", "Lab Peer", "above", False)
        check.randr.assert_called_once_with("--query")

    def test_wide_screen_is_scoped_even_on_failure(self):
        original = drag.SCREEN
        with self.assertRaises(ValueError):
            with fixture.wide_screen():
                self.assertEqual(drag.SCREEN, fixture.SCREEN)
                raise ValueError()
        self.assertEqual(drag.SCREEN, original)

    def test_whole_frame_must_fit_second_work_area(self):
        area = Rect(1600, 48, 1600, 1002)
        self.assertTrue(fixture.contained(Rect(1600, 48, 840, 670), area))
        for frame in (Rect(1599, 48, 840, 670), Rect(1600, 47, 840, 670),
                      Rect(2400, 48, 840, 670), Rect(1600, 400, 840, 670)):
            with self.subTest(frame=frame):
                self.assertFalse(fixture.contained(frame, area))

    def test_placement_rejects_window_on_first_output(self):
        check = object.__new__(fixture.SecondOutputDrag)
        check.inventory = Mock()
        mapped = {"initial_bounds": [100, 90, 840, 670], "visible_frame": [100, 90, 840, 670]}
        with patch.object(drag.ProductDrag, "placement", return_value=mapped), \
                patch.object(drag, "emit"), self.assertRaisesRegex(Failed, "second output work area"):
            check.placement(42, (2400, 500), Mock(), "presenter:42")

    def test_randr_uses_only_private_environment(self):
        check = object.__new__(fixture.SecondOutputDrag)
        check.lab = Mock()
        check.lab.env.return_value = {"DISPLAY": ":synthetic", "XAUTHORITY": "synthetic/authority"}
        with patch.object(drag.kit, "display_env", return_value=check.lab.env.return_value), \
                patch.object(fixture.subprocess, "run") as run:
            run.return_value = SimpleNamespace(returncode=0, stdout=INVENTORY, stderr="")
            self.assertEqual(check.randr("--listmonitors"), INVENTORY)
            run.assert_called_once_with(["xrandr", "--listmonitors"], env=check.lab.env.return_value,
                                        text=True, capture_output=True, timeout=10)


if __name__ == "__main__":
    unittest.main()
