"""Window selection and activation without a running X server."""

import unittest
from unittest.mock import call, patch

from xtest import X11


class X11WindowTests(unittest.TestCase):
    def test_wait_uses_the_gui_pid_and_retries_until_workspace_is_focusable(self):
        display = X11.__new__(X11)
        other = [(101, "Settings"), (103, "Rex — Lab host"), (104, "Rex Ox Diagnostics")]
        workspace = [*other, (102, "Rex Ox — Lab host")]
        with (patch.object(display, "windows", side_effect=[other, workspace, workspace]) as windows,
              patch.object(display, "_focus", side_effect=[False, True]) as focus,
              patch("xtest.time.sleep")):
            display.wait_for_window("Rex Ox", 123)
        self.assertEqual(windows.call_args_list, [call(pid=123)] * 3)
        self.assertEqual(focus.call_args_list, [call(102)] * 2)

    def test_wait_can_allow_both_workspace_titles_without_accepting_auxiliary_windows(self):
        display = X11.__new__(X11)
        others = [(103, "Rex Diagnostics"), (104, "Rex Ox Diagnostics")]
        for title in ("Rex", "Rex — Lab host", "Rex Ox", "Rex Ox — Lab host"):
            with (self.subTest(title=title), patch.object(display, "windows", return_value=[*others, (102, title)]),
                  patch.object(display, "_focus", return_value=True) as focus):
                self.assertEqual(display.wait_for_window(("Rex Ox", "Rex"), 123), 102)
            focus.assert_called_once_with(102)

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
