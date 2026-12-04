"""The expected Close Tab preflight follows window A's own attach reply."""

import unittest

from ownership_audit import identity_tag
from ownership_gui_close import close_preflight
from ownership_probe import ProbeFailure

S, U, TAB, BLOCK = "target-session", "standby-session", "tab", "block"
TABS = f"{identity_tag(TAB)}:{identity_tag(BLOCK)}"


def attach(*, revision=3, session=S, tabs=TABS):
    return f"reply session.attach session={identity_tag(session)} revision={revision} tabs={tabs}"


class ClosePreflightTests(unittest.TestCase):
    def test_takes_the_revision_from_the_attach_reply_of_a_late_resize(self):
        # On X11 the resize reaches A after the observer recorded the view at revision 2,
        # so the preflight's own attach reply is the only record of what A read.
        captured = [attach(revision=3),
                    "reply session.list sessions=" + " ".join(sorted(map(identity_tag, (S, U)))),
                    f"reply session.list_blocks blocks={identity_tag(BLOCK)}:{identity_tag(TAB)}",
                    "reply session.view session=" + identity_tag(S) + " revision=3 tabs=" + TABS]
        revision, view, lines = close_preflight(captured, S, U, TAB, BLOCK)
        self.assertEqual(revision, 3)
        self.assertEqual(view, "session=" + identity_tag(S) + " revision=3 tabs=" + TABS)
        self.assertEqual(lines, captured[:3])

    def test_rejects_another_session_or_another_tab(self):
        for replies in ([], [attach(session=U)], [attach(tabs="other-tab:" + identity_tag(BLOCK))]):
            with self.subTest(replies=replies), self.assertRaisesRegex(ProbeFailure, "attach"):
                close_preflight(replies, S, U, TAB, BLOCK)

    def test_rejects_an_attach_reply_without_a_revision(self):
        for revision in ("-", "", "3x"):
            with self.subTest(revision=revision), self.assertRaisesRegex(ProbeFailure, "revision"):
                close_preflight([attach(revision=revision)], S, U, TAB, BLOCK)


if __name__ == "__main__":
    unittest.main()
