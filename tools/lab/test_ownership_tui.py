"""Current-grid, address and PTY cleanup checks for the mixed ownership lab."""

from contextlib import ExitStack, closing
from pathlib import Path
import sys
import time
import unittest

from ownership_fixture import Sample
from ownership_probe import ProbeFailure
from ownership_tui import TerminalActor, picker_choice, receipts, screen_matches
from tui import Pty


def screen(*lines, cursor=None, width=76):
    return {"cells": [list(line.ljust(width)) for line in lines], "cursor": cursor}


class MixedOwnershipTests(unittest.TestCase):
    def test_requires_current_tokens_pane_order_focus_and_status(self):
        lines = ("", "", "   RXBENCH10000002", "", "────────", "", "", "   RXBENCH20000002", " lab-S  1:Shell ")
        current = screen(*lines, cursor=[0, 5])
        tokens = [10000002, 20000002]
        self.assertTrue(screen_matches(current, (76, 9), "S", tokens, 1))
        self.assertFalse(screen_matches(current, (76, 9), "S", [10000001, 20000002], 1))
        pre_close = screen(*lines[:7], "   RXBENCH20000001", lines[-1], cursor=[0, 5])
        self.assertTrue(screen_matches(pre_close, (76, 9), "S", [10000002, 20000001], 1))
        self.assertFalse(screen_matches(pre_close, (76, 9), "S", tokens, 1))
        self.assertFalse(screen_matches(current, (76, 9), "S", tokens[::-1], 1))
        self.assertFalse(screen_matches(current, (76, 9), "S", tokens, 0))
        self.assertFalse(screen_matches(current, (76, 9), "U", tokens, 1))
        self.assertFalse(screen_matches(current, (75, 9), "S", tokens, 1))
        self.assertFalse(screen_matches(current, (76, 9), "S", tokens[:1], 0))
        covered = screen(*lines[:-1], " lab-S    enter switch ", cursor=[0, 5])
        self.assertFalse(screen_matches(covered, (76, 9), "S", tokens, 1))

    def test_selects_standby_from_the_visible_picker_and_rejects_ambiguity(self):
        rows = ("╭─ sessions ─╮", "│ 1 lab-U   │", "│ 2 lab-S  (attached) │", "╰ enter switch · n new ╯")
        self.assertEqual(picker_choice(screen(*rows), "S", "U"), b"1")
        self.assertIsNone(picker_choice(screen(*rows[:-1]), "S", "U"))
        with self.assertRaisesRegex(ProbeFailure, "unexpected TUI session picker"):
            picker_choice(screen("│ 1 lab-S │", *rows), "S", "U")
        with self.assertRaisesRegex(ProbeFailure, "unexpected TUI session picker"):
            picker_choice(screen(*rows), "U", "S")

    def test_selects_session_with_a_cursor_and_visible_id_suffixes(self):
        rows = ("│ 1 lab-U                    [a1b2c3d4] │",
                "│>2 lab-S  (attached)        [e5f60718] │",
                "╰ enter switch · / search ╯")
        self.assertEqual(picker_choice(screen(*rows), "S", "U"), b"1")

    def test_checks_all_panes_for_missing_misdirected_duplicate_and_extra_input(self):
        expected = {"P": (0, 1), "Q": (1, 0), "U": (0, 0)}
        actual = {"P": Sample(60, 20, 0, 1, 0), "Q": Sample(60, 20, 1, 0, 0), "U": Sample(60, 20, 0, 0, 0)}
        self.assertTrue(receipts(actual, expected))
        self.assertFalse(receipts({**actual, "Q": Sample(60, 20, 0, 0, 0)}, expected))
        for sample in (Sample(60, 20, 1, 0, 0), Sample(60, 20, 0, 2, 0), Sample(60, 20, 0, 1, 1)):
            with self.subTest(counts=sample.counts), self.assertRaisesRegex(ProbeFailure, "pane P"):
                receipts({**actual, "P": sample}, expected)
        with self.assertRaisesRegex(ProbeFailure, "pane U"):
            receipts({**actual, "U": actual["P"]}, expected)

    def test_actor_death_rejects_old_state_and_partial_start_reaps_pty(self):
        actor = TerminalActor.__new__(TerminalActor)
        actor.lab = type("Lab", (), {"check_interrupt": lambda _: None})()
        with self.assertRaisesRegex(ProbeFailure, "TUI exited"), ExitStack() as stack:
            actor.pty = stack.enter_context(closing(Pty([sys.executable, "-I", "-c", "pass"], {}, 40, 10, None)))
            actor.pty.expect_exit(0, time.monotonic() + 2)
            actor.wait(lambda _: True, "cached state")
        self.assertEqual(actor.pty.status, 0)
        self.assertFalse(Path(f"/proc/self/fd/{actor.pty.fd}").exists())
