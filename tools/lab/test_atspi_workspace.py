"""Test the workspace probe predicates without importing libatspi."""

from pathlib import Path
import sys
from types import SimpleNamespace
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from atspi_workspace import disclosure_states, expansion_details, session_matches


class DisclosureTests(unittest.TestCase):
    def test_optional_disclosure_states(self):
        self.assertEqual(disclosure_states(None), set())
        self.assertEqual(disclosure_states(False), {"expandable", "collapsed"})
        self.assertEqual(disclosure_states(True), {"expandable", "expanded"})

    def test_session_requires_same_identity_name_role_selection_and_visible_tabs(self):
        app = SimpleNamespace(bus_name=":1.2")
        row = SimpleNamespace(app=app, path="/session", get_name=lambda: "lab session",
                              get_role_name=lambda: "tree item")
        states = {"selected", "expandable", "expanded", "enabled"}
        tabs = {"lab tab"}

        def matches(current=states, visible=tabs):
            return session_matches(row, (":1.2", "/session"), "lab session", current, True, visible, tabs)

        self.assertTrue(matches())
        for flag in ("selected", "expandable", "expanded"):
            with self.subTest(missing=flag):
                self.assertFalse(matches(states - {flag}))
        self.assertFalse(matches(states | {"collapsed"}))
        self.assertFalse(matches(visible=set()))
        for field, other in (("get_name", lambda: "other"), ("get_role_name", lambda: "button"),
                             ("app", SimpleNamespace(bus_name=":1.9")), ("path", "/other")):
            with self.subTest(field=field):
                original = getattr(row, field)
                setattr(row, field, other)
                try:
                    self.assertFalse(matches())
                finally:
                    setattr(row, field, original)

    def test_expanded_events_keep_order_and_require_same_bus_and_path(self):
        row = (":1.2", "/session")
        events = [((":1.3", "/session"), 1), (row, 0), ((":1.2", "/other"), 0), (row, 1)]
        self.assertEqual(expansion_details(events, row), [0, 1])
        self.assertEqual(expansion_details([], row), [])
        self.assertEqual(expansion_details(events + [(row, 1)], row), [0, 1, 1])
