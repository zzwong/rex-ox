"""Window selection and activation without a running X server."""

import unittest
from unittest.mock import call, patch

from xtest import X11


class X11WindowTests(unittest.TestCase):
    def test_wait_uses_the_gui_pid_and_retries_until_workspace_is_focusable(self):
        display = X11.__new__(X11)
        settings = [(101, "Settings")]
        workspace = [*settings, (102, "Rex — Lab host")]
        with (patch.object(display, "windows", side_effect=[settings, workspace, workspace]) as windows,
              patch.object(display, "_focus", side_effect=[False, True]) as focus,
              patch("xtest.time.sleep")):
            display.wait_for_window("Rex", 123)
        self.assertEqual(windows.call_args_list, [call(pid=123)] * 3)
        self.assertEqual(focus.call_args_list, [call(102)] * 2)

    def test_swipes_are_rejected_without_injection(self):
        display = X11.__new__(X11)
        for token in ("swipe:4", "swipe-x:-4x24@8"):
            with self.subTest(token=token), patch.object(display, "chord") as chord, \
                 patch.object(display, "button") as button, \
                 self.assertRaisesRegex(SystemExit, "GNOME backend; Xvfb has no precise scroll device"):
                display.run([token], pause=lambda _: None)
            chord.assert_not_called()
            button.assert_not_called()

    def test_activate_raises_without_resizing_and_reports_failure(self):
        display = X11.__new__(X11)
        with patch.object(display, "_focus", side_effect=[True, False]) as focus:
            display.activate(102)
            with self.assertRaisesRegex(SystemExit, "cannot focus X11 window 103"):
                display.activate(103)
        self.assertEqual(focus.call_args_list, [call(102), call(103)])


if __name__ == "__main__":
    unittest.main()
