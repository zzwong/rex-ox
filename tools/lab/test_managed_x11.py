from contextlib import nullcontext
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import managed_x11 as fixture
from smoke import Failed, Rect


class PrivateXfwmTests(unittest.TestCase):
    def test_start_is_once_per_lab_and_registers_panel_cleanup(self):
        with tempfile.TemporaryDirectory() as scratch:
            lab = Mock()
            lab.dir = Path(scratch)
            (lab.dir / "logs").mkdir()
            lab.run = lab.dir / "run"
            lab.children = {}
            lab.env.return_value = {"HOME": "synthetic/home", "DISPLAY": ":synthetic"}

            def spawn(role, argv, env, **kwargs):
                lab.children[role] = Mock()
                if role == "xfwm-bus":
                    kwargs["stdout"].write(b"unix:path=synthetic/bus\n")
                    kwargs["stdout"].flush()
                return lab.children[role]

            lab.spawn.side_effect = spawn
            lab.wait.side_effect = lambda predicate, *_args: predicate()
            check = Mock()
            check.lab = lab
            check.args = SimpleNamespace(xfwm=Path("synthetic/xfwm4"))
            check.display.atom.return_value = 31
            check.display.panel.return_value = 101
            check.display.property.side_effect = lambda _wid, name: {
                "_NET_SUPPORTING_WM_CHECK": [22], "_NET_SUPPORTED": [31],
                "_NET_WORKAREA": [0, 48, 1600, 1002],
            }[name]
            check.wait_for.side_effect = lambda _what, predicate: self.assertTrue(predicate())
            emit = Mock()
            with patch.object(fixture.kit, "display_env", return_value={"DISPLAY": ":synthetic"}):
                fixture.start_xfwm(check, (1600, 1050), emit)
                fixture.start_xfwm(check, (1600, 1050), emit)
            self.assertEqual(lab.spawn.call_count, 2)
            self.assertEqual(lab.fixture_bus, "unix:path=synthetic/bus")
            self.assertEqual(lab.spawn.call_args.args[0], "xfwm")
            self.assertEqual(lab.spawn.call_args.args[1][-1], "--compositor=off")
            self.assertEqual(check.work_area, Rect(0, 48, 1600, 1002))
            check.display.panel.assert_called_once_with(1600)
            check.display_connection.callback.assert_called_once_with(
                check.display.x.XDestroyWindow, check.display.dpy, 101)
            emit.assert_called_once_with(phase="managed-x11", work_area=[0, 48, 1600, 1002],
                                         panel_strut=48, wm="xfwm")

    def test_disabled_fixture_does_not_spawn_or_touch_the_display(self):
        check = Mock()
        check.args = SimpleNamespace(xfwm=None)
        fixture.start_xfwm(check, (1600, 1050), Mock())
        check.lab.spawn.assert_not_called()
        check.display.property.assert_not_called()

    def test_managed_adapter_requires_the_labs_authenticated_xvfb(self):
        lab = Mock()
        state = {"kind": "x11", "name": ":synthetic"}
        lab.load.return_value = {"display": state}
        lab.state_lock.return_value = nullcontext()
        lab.xauthority = Path("synthetic/authority")
        with patch.object(fixture, "FixtureX11") as display:
            with fixture.private_x11_backend(True):
                with fixture.kit.backend(lab) as connection:
                    self.assertIs(connection, display.return_value)
            lab.require_xvfb.assert_called_once_with(state)
            display.assert_called_once_with(":synthetic", authority=lab.xauthority)
            display.return_value.close.assert_called_once_with()

    def test_untrusted_display_is_rejected_before_connecting(self):
        lab = Mock()
        lab.load.return_value = {"display": {"kind": "x11", "name": ":synthetic"}}
        lab.state_lock.return_value = nullcontext()
        lab.require_xvfb.side_effect = Failed("not a private Xvfb")
        original = fixture.kit.backend
        with patch.object(fixture, "FixtureX11") as display:
            with self.assertRaisesRegex(Failed, "not a private Xvfb"):
                with fixture.private_x11_backend(True):
                    with fixture.kit.backend(lab):
                        self.fail("untrusted connection")
            display.assert_not_called()
        self.assertIs(fixture.kit.backend, original)


if __name__ == "__main__":
    unittest.main()
