import tempfile
import unittest
from pathlib import Path

import lab
from multi_host import CheckFailed, evidence_row
from multi_host_outage import (TAB_MARK, TAB_TITLE, Relay, Rendered, control_during_data_stall, fresh_paint,
                               passive_tab, recovery_time)
from resume_audit import summary
from terminal_bench import Events


def relay(*entries):
    return Relay("".join(f"12:00:00 {entry}\n" for entry in entries))


class OutageTests(unittest.TestCase):
    def test_both_cases_run_by_default_and_can_be_selected(self):
        args = ["pair", "multi-host", "--bin", "gui", "--local-rex", "a", "--remote-rex", "b",
                "--expect-revisions", "24,27", "--out", "out"]
        self.assertEqual(lab.parser().parse_args(args).case, "all")
        self.assertEqual(lab.parser().parse_args(args + ["--case", "outage"]).case, "outage")

    def test_relay_poll_ignores_an_unfinished_line(self):
        audit = Relay("12:00:00 conn 1 control opened\n12:00:00 settings {'sta")
        self.assertEqual(audit.connections("control"), {"1"})
        self.assertEqual(audit.settings, {})

    def test_settings_and_fresh_sockets_are_not_stall_evidence(self):
        old = relay("conn 1 control opened", "conn 2 data opened")
        new = relay("conn 3 control opened", "conn 4 data opened",
                    "settings {'stall': 1, 'only': 'all'}", "conn 4 data down stalled")
        self.assertFalse(new.fault_on(old, "all"))
        self.assertEqual(new.replacements(old, "data"), {"4"})
        self.assertEqual(new.replacements(old, "control"), {"3"})

    def test_only_the_targeted_pump_can_be_stalled(self):
        old = relay("conn 1 control opened", "conn 2 data opened")
        self.assertTrue(relay("conn 2 data down stalled").fault_on(old, "data"))
        with self.assertRaisesRegex(CheckFailed, "stall-evidence"):
            relay("conn 1 control up stalled", "conn 2 data down stalled").fault_on(old, "data")

    def test_control_stall_uses_connections_at_paint_even_if_driver_polls_after_repair(self):
        old = relay("conn 1 control opened", "conn 2 data opened")
        for kind in ("control", "data"):
            audit = relay("conn 1 control opened", "conn 2 data opened", "conn 3 awaiting upgrade at 200 ns",
                          f"conn 3 {kind} opened", f"conn 3 {kind} closed", "conn 2 data closed")
            with self.subTest(kind=kind):
                self.assertTrue(audit.paint_before_reconnect(old, 199))
                self.assertFalse(audit.paint_before_reconnect(old, 201))

    def test_data_stall_requires_a_new_control_title_while_the_stream_is_stalled(self):
        original = ("conn 1 control opened", "conn 2 data opened")
        old = relay(*original)
        repaired = relay(*original, "conn 2 data down stalled", "conn 3 awaiting upgrade at 200 ns",
                         "conn 3 data opened")
        title = (("tab-title", "remote", 0), "control-probe")
        self.assertTrue(control_during_data_stall(old, repaired, [(199, *title)], labeled_at=100))
        self.assertFalse(control_during_data_stall(old, repaired, [(90, *title), (201, *title)], labeled_at=100))

    def test_content_from_before_the_fault_or_the_other_pane_is_not_fresh(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "trace"
            path.write_text("100 marker RXBENCH00000001\n300 marker RXBENCH00000002\n")
            events = Events(path)
            self.assertIsNone(fresh_paint(events, 1, 200))
            self.assertEqual(fresh_paint(events, 2, 200), 300)

    def setUp(self):
        self.visible = {
            ("active-host", "local", 0): "online",
            ("passive-host", "remote", 0): "online",
            ("tab-title", "remote", 1): "old",
            ("tab-mark", "remote", 1): "none",
        }
        self.observer = relay("conn 1 awaiting upgrade at 10 ns", "conn 1 control opened", "conn 1 control up hello sidebar",
                              "conn 1 control up request session.attach_all block=-")

    def passive(self, view, *, selected=True, attached=False, audit=None):
        return passive_tab(self.visible, audit or self.observer, view=view, a_selected=selected,
                           app_attached=attached)

    def fresh(self):
        self.visible[("tab-title", "remote", 1)] = "fresh"
        self.visible[("tab-mark", "remote", 1)] = "blocked"

    def test_connected_with_a_cached_row_is_not_fresh(self):
        self.assertTrue(self.passive("held"))
        self.assertFalse(self.passive("fresh"))
        self.fresh()
        self.assertTrue(self.passive("fresh"))
        with self.assertRaisesRegex(CheckFailed, "stale-tab"):
            self.passive("held")

    def test_local_mark_cannot_pass_for_the_remote_one(self):
        self.fresh()
        self.visible[("tab-mark", "local", 1)] = "blocked"
        self.visible[("tab-mark", "remote", 1)] = "none"
        self.assertFalse(self.passive("fresh"))

    def test_fresh_tab_still_needs_a_recovered_host_header(self):
        self.fresh()
        for note in ("offline", "reconnecting", "gone"):
            self.visible[("passive-host", "remote", 0)] = note
            with self.subTest(note=note):
                self.assertFalse(self.passive("fresh"))

    def test_visiting_b_cannot_wake_the_passive_checkpoint(self):
        self.fresh()
        with self.assertRaisesRegex(CheckFailed, "wrong-target"):
            self.passive("fresh", selected=False)
        with self.assertRaisesRegex(CheckFailed, "wrong-target"):
            self.passive("fresh", attached=True)
        # A click can start and close a preflight between samples.
        for audit in (
            relay("conn 2 control opened", "conn 2 control up request session.attach block=-", "conn 2 control closed"),
            relay("conn 3 data opened", "conn 3 data closed"),
            relay("conn 4 other opened", "conn 4 other closed"),
            relay("conn 5 control opened", "conn 5 control closed"),
        ):
            with self.assertRaisesRegex(CheckFailed, "wrong-target"):
                self.passive("fresh", audit=audit)

    def test_in_progress_control_upgrade_cannot_certify_passive_recovery(self):
        self.fresh()
        self.assertFalse(self.passive("fresh", audit=relay("conn 2 control opened")))
        observer = ("conn 2 awaiting upgrade at 100 ns", "conn 2 control opened", "conn 2 control up hello sidebar")
        self.assertTrue(self.passive("fresh", audit=relay(*observer)))
        self.assertFalse(self.passive("fresh", audit=relay(*observer, "conn 3 awaiting upgrade at 200 ns")))

    def test_identified_observer_cannot_send_input_during_passive_recovery(self):
        self.fresh()
        audit = relay("conn 1 awaiting upgrade at 100 ns", "conn 1 control opened", "conn 1 control up hello sidebar",
                      "conn 1 control up request client.key block=-")
        with self.assertRaisesRegex(CheckFailed, "wrong-target"):
            self.passive("fresh", audit=audit)

    def test_control_client_is_identified_even_if_it_closes_before_attaching(self):
        for name, kind, observer in (("rex-gui-sidebar", "other", True), ("rex-gui", "app", False),
                                     ("private", "other", False)):
            hello = summary({"type": "hello", "client": {"name": name, "kind": kind}}, True)
            audit = relay("conn 2 awaiting upgrade at 100 ns", "conn 2 control opened",
                          f"conn 2 control up {hello}", "conn 2 control closed")
            if observer:
                self.assertTrue(audit.observers_ready())
            else:
                with self.assertRaisesRegex(CheckFailed, "wrong-target"):
                    audit.observers_ready()
            self.assertNotIn(name, hello)

    def test_delayed_poll_times_the_first_frame_with_both_fresh_fields(self):
        audit = relay("listening at 100 ns", "conn 1 awaiting upgrade at 150 ns",
                      "conn 1 control opened", "conn 1 control up hello sidebar",
                      "conn 1 control down welcome r27", "conn 1 control up request session.attach_all block=-",
                      "conn 1 control up request session.view block=-",
                      "conn 1 control up holding the reply to session.view for 2500 ms",
                      "conn 1 control down released the held reply at 2500000200 ns after 2500000000 ns")
        path_up, opened, released = audit.view_release(27)
        self.assertEqual((path_up, opened, released), (100, 150, 2_500_000_200))
        changes = [(released + 1, TAB_TITLE, "fresh"), (released + 2, TAB_MARK, "blocked"),
                   (released + 2, TAB_TITLE, "old"), (released + 20, TAB_TITLE, "fresh")]
        self.assertEqual(recovery_time(changes, released), released + 20)
        audit.releases["1"] = (released, 1_000_000)
        with self.assertRaisesRegex(CheckFailed, "stale-tab"):
            audit.view_release(27)

    def test_transient_pre_release_title_or_activity_fails(self):
        for key, early, cached in ((TAB_TITLE, "fresh", "old"), (TAB_MARK, "blocked", "none")):
            changes = [(190, key, early), (195, key, cached), (200, TAB_TITLE, "fresh"), (210, TAB_MARK, "blocked")]
            with self.subTest(key=key), self.assertRaisesRegex(CheckFailed, "stale-tab"):
                recovery_time(changes, 200)

    def test_render_trace_tracks_changed_rows_without_retaining_a_partial_line(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "trace"
            path.write_text("99 ui tab-title remote 1 old\n100 ui tab-title remote 1 f")
            trace = Rendered(path)
            self.assertEqual(trace.read(), {("tab-title", "remote", 1): "old"})
            with path.open("a") as stream:
                stream.write("resh\n")
            self.assertEqual(trace.read(), {("tab-title", "remote", 1): "fresh"})
            self.assertEqual(len(trace.changes), 2)

    def test_evidence_rejects_arbitrary_ui_text(self):
        with self.assertRaises(CheckFailed):
            evidence_row("passive-recovery", "observed", view="Some tab's name")
        with self.assertRaises(CheckFailed):
            evidence_row("passive-search", "pass", path="a private path")
        self.assertEqual(evidence_row("outage-continuity", "pass", paint_delta_ms=-1)["paint_delta_ms"], -1)


if __name__ == "__main__":
    unittest.main()
