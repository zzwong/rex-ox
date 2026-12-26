"""Lab frontends that cap the client offer the whole qualified revision range."""

import argparse
import importlib
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

LAB = Path(__file__).resolve().parent
sys.path[:0] = [str(LAB), str(LAB / "hardware")]

from close_gate import undo_note  # noqa: E402
from lab import API_MAX_REVISION, API_MIN_REVISION, undo_close_args  # noqa: E402
from osc52_probe import FIXTURES as OSC52_FIXTURES  # noqa: E402
from pane_host_probe import BUILDS as PANE_HOST_BUILDS  # noqa: E402

FRONTENDS = ("tui_redraw", "renderer_startup", "ownership_gui", "ownership_probe", "ownership_close", "run")


class RevisionChoiceTests(unittest.TestCase):
    def revision_action(self, name):
        """Return the parser action for the revision cap without running the tool."""
        seen = {}

        def capture(parser, *_args, **_kwargs):
            seen["parser"] = parser
            raise SystemExit(0)

        with patch.object(argparse.ArgumentParser, "parse_args", capture), self.assertRaises(SystemExit):
            importlib.import_module(name).main()
        return next(action for action in seen["parser"]._actions
                    if "--revision" in action.option_strings or "--api-revision" in action.option_strings)

    def test_every_frontend_accepts_the_qualified_range_and_rejects_outside_it(self):
        for name in FRONTENDS:
            with self.subTest(frontend=name):
                action = self.revision_action(name)
                self.assertEqual(tuple(action.choices), tuple(range(API_MIN_REVISION, API_MAX_REVISION + 1)))
                self.assertIn(73, action.choices)
                self.assertIn(74, action.choices)
                self.assertNotIn(75, action.choices)

    def test_r74_probes_agree_on_each_snapshot_and_its_pins(self):
        for build in ("1.1.0-snapshot.3842", "1.1.0-snapshot.3872"):
            with self.subTest(build=build):
                cap, selected, digest = OSC52_FIXTURES[build]
                self.assertEqual((cap, selected), (API_MAX_REVISION, 74))
                self.assertEqual(PANE_HOST_BUILDS[digest], (build, 74, 73))

    def test_hardware_help_shows_the_qualified_range(self):
        self.assertEqual(self.revision_action("run").metavar, f"{API_MIN_REVISION}..{API_MAX_REVISION}")


class UndoCloseArgumentTests(unittest.TestCase):
    def test_the_close_argument_follows_the_selected_revision(self):
        for revision in (20, 31, 32):
            self.assertEqual(undo_close_args(revision), {"undoable": True})
        for revision in (33, 36, API_MAX_REVISION):
            self.assertEqual(undo_close_args(revision), {"undoable_for_secs": 60})
        for revision in (19, API_MAX_REVISION + 1):
            with self.assertRaises(ValueError):
                undo_close_args(revision)

    def test_the_gate_names_the_argument_the_selected_revision_expects(self):
        self.assertEqual(undo_note(undo_close_args(32)), "undoable=True")
        self.assertEqual(undo_note(undo_close_args(33)), "undoable_for_secs=60")
        self.assertEqual(undo_note({"undoable": False}), "undoable=False")
        self.assertEqual(undo_note({}), "undoable=None")
        self.assertNotEqual(undo_note({"undoable": True}), undo_note(undo_close_args(API_MAX_REVISION)))
