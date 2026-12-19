from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from ownership_audit import OwnershipAudit
from ownership_fixture import grid_marker
from ownership_probe import ProbeFailure
from presenter_public import PublicTabLab
from presenter_reconnect import input_targets
from presenter_sizing import exact_requests, resize_requests
from presenter_window import (LiveLab, PaneWindowLab, PresenterLab, check_bytes, compare, has_addressed_split,
                              layout_panes, marker_windows, palette_frames, paste_race_suffix, raised_windows, read_frames)
from resume_audit import block_tag
from smoke import Rect
from terminal_bench import BenchError, Events


class PresenterWindowTests(unittest.TestCase):
    def test_paint_ids_and_reconnecting_state_are_window_local(self):
        trace = (
            "101 workspace-frame 1\n101 frame 0 0 42\n101 marker RXBENCH10000001\n"
            "102 presenter-frame 2 ready\n103 presenter-frame 2 reconnecting\n"
            "104 workspace-frame 1\n105 presenter-frame 2 ready\n106 presenter-frame 3 read"
        )
        self.assertEqual(read_frames(trace), [
            (101, "workspace", 1, None), (102, "presenter", 2, "ready"),
            (103, "presenter", 2, "reconnecting"), (104, "workspace", 1, None),
            (105, "presenter", 2, "ready"),
        ])

    def test_public_pane_window_is_found_without_a_title_prefix(self):
        app = SimpleNamespace(child=SimpleNamespace(pid=5), workspace=1)
        workspace = (1, 5, "Rex Ox", False)
        app.windows = lambda: [workspace, (2, 5, "Fixture pane title", False), (3, 7, "Other", False)]
        self.assertEqual(PaneWindowLab.window_of_presenter(app), 2)
        app.windows = lambda: [workspace, (3, 7, "Other", False)]
        self.assertIsNone(PaneWindowLab.window_of_presenter(app))
        app.windows = lambda: [workspace, (2, 5, "First", False), (3, 5, "Second", False)]
        with self.assertRaisesRegex(ProbeFailure, "more than one pane window"):
            PaneWindowLab.window_of_presenter(app)

    def test_live_marker_keeps_all_fresh_paint_window_ids(self):
        with TemporaryDirectory() as root:
            trace = Path(root) / "paint"
            trace.write_text("100 workspace-frame 1\n100 marker RXBENCH10000001\n"
                             "101 workspace-frame 2\n101 marker RXBENCH10000001\n"
                             "102 workspace-frame 1\n102 marker RXBENCH20000001\n")
            events = Events(trace)
            self.assertEqual(marker_windows(events, 10000001, 100), {1, 2})
            self.assertEqual(marker_windows(events, 10000001, 101), {2})
            self.assertEqual(marker_windows(events, 10000001, 102), set())
            self.assertEqual(marker_windows(events, 20000001, 101), {1})
            with trace.open("a") as output:
                output.write("103 marker RXBENCH10000002\n")
            with self.assertRaisesRegex(ProbeFailure, "no paint window ID"):
                marker_windows(events, 10000002, 101)

    def test_compares_the_same_checkpoints_and_each_resource(self):
        resources = {"clients": ["connected"], "attachments": {"Lab Alpha": 1},
                     "streams": 1, "grid": [80, 24], "owner": "workspace"}
        baseline = {"open": resources}
        compare(baseline, {"open": dict(resources)})
        for field, extra in [("clients", ["connected"] * 2), ("streams", 2),
                             ("attachments", {"Lab Alpha": 2}), ("grid", [60, 24]), ("owner", None)]:
            with self.subTest(field=field), self.assertRaisesRegex(ProbeFailure, "one-window baseline"):
                compare(baseline, {"open": dict(resources, **{field: extra})})
        with self.assertRaisesRegex(ProbeFailure, "same checkpoints"):
            compare(baseline, {})

    def test_compares_resources_but_not_grids_from_different_windows(self):
        baseline = {"open": {"streams": 1, "grid": [85, 21]}}
        presented = {"open": {"streams": 1, "grid": [61, 4], "presenter_geometry": [530, 180]}}
        compare(baseline, presented)
        presented["open"]["streams"] = 2
        with self.assertRaisesRegex(ProbeFailure, "one-window baseline"):
            compare(baseline, presented)

    def test_reconnect_audit_distinguishes_addressed_and_unaddressed_input(self):
        audit = OwnershipAudit(1)
        addressed = {"type": "request", "method": "client.key", "payload": {"block_id": "pane-1", "key": "j"}}
        focused = dict(addressed, payload={"key": "k"})
        wire = "\n".join("conn 1 control up " + audit(request, True) for request in (addressed, focused))
        self.assertEqual(input_targets(wire), [block_tag("pane-1"), "-"])
        self.assertNotIn("key=j", wire)

    def test_grid_marker_fits_a_two_row_presenter(self):
        self.assertEqual(grid_marker(56, 2, 10000025),
                         b"\x1b[2J\x1b[1;4HRXBENCH\x1b[2;1H\x1b[2K\x1b[9999;9999H\x1b[1A\x1b[45D10000025\x1b[H")
        self.assertIn(b"\x1b[3;4HRXBENCH\x1b[23;1H\x1b[2K\x1b[9999;9999H\x1b[20A", grid_marker(90, 23, 10000024))

    def test_cold_relaunch_requires_the_pre_quit_workspace_grid(self):
        app = object.__new__(PresenterLab)
        fixture = Mock()
        app.fixtures_by_name = {"Lab Beta": fixture}
        app.lab, app.child = Mock(), Mock()

        def wait(restored, timeout, what, child):
            self.assertEqual(timeout, 3)
            self.assertIs(child, app.child)
            self.assertFalse(restored())
            if not restored():
                raise BenchError(f"timed out waiting for {what}")

        app.lab.wait.side_effect = wait
        small, workspace = SimpleNamespace(grid=(56, 2)), SimpleNamespace(grid=(89, 23))
        fixture.sample.side_effect = [small, workspace]
        app.wait_for_restored_grid("Lab Beta", workspace.grid)
        fixture.sample.side_effect = [small, small]
        with self.assertRaisesRegex(ProbeFailure, "expected PTY grid 89×23, last observed 56×2"):
            app.wait_for_restored_grid("Lab Beta", workspace.grid)

    def test_split_window_checks_walk_the_current_tree_in_paint_order(self):
        def leaf(block):
            return {"block_id": block}
        def split(before, after):
            return {"split": {"before": before, "after": after}}
        tree = split(leaf("a"), split(leaf("b"), leaf("c")))
        self.assertEqual(layout_panes(tree), ["a", "b", "c"])
        tree["split"]["before"] = leaf("swapped")
        self.assertEqual(layout_panes(tree), ["swapped", "b", "c"])

    def test_split_checks_require_the_anchor_axis_and_side(self):
        def leaf(block):
            return {"block_id": block}
        tree = {"split": {"direction": "horizontal", "before": leaf("peer"), "after": {
            "split": {"direction": "vertical", "before": leaf("clicked"), "after": leaf("new")},
        }}}
        self.assertTrue(has_addressed_split(tree, "clicked", "new", "vertical"))
        self.assertFalse(has_addressed_split(tree, "clicked", "new", "horizontal"))
        self.assertFalse(has_addressed_split(tree, "peer", "new", "vertical"))
        self.assertFalse(has_addressed_split(tree, "new", "clicked", "vertical"))

    def test_sizing_checks_do_not_hide_duplicates_or_cross_window_requests(self):
        line = "conn 2 control up request block.method/resize block=tag grid=88x21\n"
        parse = lambda text: resize_requests(text, {"tag": "T", "other": "U"})
        expected = {"T": (88, 21)}
        self.assertFalse(exact_requests([], expected))
        self.assertTrue(exact_requests(parse(line), expected))
        for text in (line + line, line.replace("88x21", "89x21"), line.replace("=tag", "=other")):
            with self.subTest(text=text), self.assertRaisesRegex(ProbeFailure, "unexpected or duplicate"):
                exact_requests(parse(text), expected)
        for text in (line.replace("=tag", "=unknown"), line.replace(" grid=88x21", "")):
            with self.subTest(text=text), self.assertRaisesRegex(ProbeFailure, "unexpected block or no grid"):
                parse(text)

    def test_exact_bytes_do_not_accept_swaps_duplicates_or_extra_input(self):
        expected = {"T": b"text", "U": b"\x1b[A", "F": b""}
        self.assertTrue(check_bytes(expected, expected))
        self.assertFalse(check_bytes(dict(expected, U=b"\x1b["), expected))
        for bad in ({"T": b"text", "U": b"\x1b[A", "F": b"x"},
                    dict(expected, T=b"texttext"), dict(expected, T=expected["U"], U=expected["T"])):
            with self.subTest(wire=bad), self.assertRaises(ProbeFailure):
                check_bytes(bad, expected)
        with self.assertRaisesRegex(ProbeFailure, "missing"):
            check_bytes({"T": b"text", "U": b"\x1b[A"}, expected)

    def test_native_paste_race_accepts_only_original_pane_or_no_delivery(self):
        baseline = {"F": b"before", "T": b"main", "U": b""}
        paste = b"\x1b[200~delayed lab paste\x1b[201~"
        self.assertEqual(paste_race_suffix(baseline, baseline), b"")
        self.assertEqual(paste_race_suffix(dict(baseline, F=b"before" + paste), baseline), paste)
        for actual in (dict(baseline, F=paste), dict(baseline, F=b"before" + paste * 2),
                       dict(baseline, F=b"before" + paste[:4]), dict(baseline, T=b"main" + paste),
                       {"F": b"before", "T": b"main"}):
            with self.subTest(actual=actual), self.assertRaises(ProbeFailure):
                paste_race_suffix(actual, baseline)

    def test_short_menu_reachability_rejects_clipped_rows(self):
        app = object.__new__(PaneWindowLab)
        app.presenter = 5
        app.rect = lambda _wid: (800, 100, 530, 150)
        app.pane_bounds = Mock()
        menu = Rect(5, 45, 320, 95)
        for row, expected in ((Rect(10, 50, 310, 24), True), (Rect(10, 138, 310, 24), False),
                              (Rect(10, 30, 310, 24), False), (Rect(525, 50, 20, 24), False)):
            with self.subTest(row=row):
                app.pane_bounds.read.return_value = {"context-menu": menu, "pane-window-menu:7": row}
                self.assertEqual(app.menu_row_visible(7), expected)
        app.pane_bounds.read.return_value = {"context-menu": menu}
        self.assertFalse(app.menu_row_visible(7))

    def test_full_input_repeats_each_byte_type_in_both_tab_arrangements(self):
        app = object.__new__(PaneWindowLab)
        app.workspace, app.presenter, app.capsule = 1, 2, "capsule"
        app.tabs, app.panes = {"T": "tab-t", "U": "tab-u"}, {"T": "tile-t", "U": "tile-u", "F": "float"}
        app.display, app.bounds = Mock(), Mock()
        app.focus, app.click, app.named_click, app.wait = Mock(), Mock(), Mock(), Mock()
        app.peer_state = lambda: {"active": "unchanged", "layout": "unchanged"}
        app.enter = Mock(side_effect=lambda window, _text, _paste: b"main" if window == 1 else b"float")
        app.delivery, app.mouse_reports = Mock(), Mock()
        with patch("presenter_window.time.sleep"), patch("presenter_window.emit"):
            app.full_input()
        calls = {call.args[0]: call.kwargs for call in app.delivery.call_args_list}
        for arrangement, target in (("same-tab", "U"), ("other-tab", "T")):
            self.assertEqual(calls[arrangement + "-text-and-paste"], {target: b"main", "F": b"float"})
            self.assertEqual(calls[arrangement + "-kitty-pairs"],
                             {target: b"\x1b[106u\x1b[106;1:3u", "F": b"\x1b[106u\x1b[106;1:3u"})
            self.assertIn(arrangement + "-complete", calls)
        self.assertEqual([call.args for call in app.mouse_reports.call_args_list], [("same-tab",), ("other-tab",)])
        self.assertFalse(app.kitty)

    def test_grid_routes_measure_both_opens_and_all_returns_without_hiding_extra_resizes(self):
        def fixture():
            app = object.__new__(PaneWindowLab)
            app.presenter, app.card = 2, "card"
            app.bounds = SimpleNamespace(read=lambda: {"card": "rect"})
            app.peer_state = lambda: "same-layout-and-focus"
            app.select_pane, app.fresh_output, app.expose = Mock(), Mock(), Mock()
            current, wire = [(44, 10)], []
            def resize(*_args):
                current[0] = (61, 9)
                wire.append(("F", current[0]))
            def restore(_source):
                current[0] = (44, 10)
                wire.append(("F", current[0]))
            app.move_resize, app.restore = Mock(side_effect=resize), Mock(side_effect=restore)
            def wait(predicate, _description):
                value = predicate()
                self.assertTrue(value)
                return value
            app.wait = wait
            return app, current, wire
        app, current, wire = fixture()
        with patch("presenter_window.time.sleep"), patch("presenter_window.emit") as emit:
            self.assertEqual(app.grid_routes("rect", (44, 10), lambda: current[0], lambda: wire), (61, 9))
        rows = [call.kwargs for call in emit.call_args_list if call.args == ("grid-route",)]
        self.assertEqual({(r["opened"], r["returned"]) for r in rows},
                         {(o, r) for o in ("menu", "palette") for r in ("capsule", "restore", "palette", "close")})
        self.assertEqual(len(rows), 8)
        self.assertEqual(len(wire), 16)
        self.assertEqual(app.fresh_output.call_count, 8)
        for bad in ("open-grid", "open-request", "duplicate-return", "other-pane-return"):
            app, current, wire = fixture()
            if bad == "open-grid":
                app.expose.side_effect = lambda _source: current.__setitem__(0, (45, 10))
            elif bad == "open-request":
                app.expose.side_effect = lambda _source: wire.append(("F", (44, 10)))
            else:
                restore = app.restore.side_effect
                def extra(source):
                    restore(source)
                    wire.append(("F" if bad == "duplicate-return" else "T", (44, 10)))
                app.restore.side_effect = extra
            with self.subTest(bad=bad), patch("presenter_window.time.sleep"), patch("presenter_window.emit"), \
                    self.assertRaises(ProbeFailure):
                app.grid_routes("rect", (44, 10), lambda: current[0], lambda: wire)

    def test_fresh_undo_output_must_be_painted_in_the_main_window(self):
        app = object.__new__(PaneWindowLab)
        app.inputs = {"F": SimpleNamespace(request=Path("fixture.request"))}
        app.events, app.wait, app.delivery = Mock(), Mock(), Mock()
        app.workspace_surface = 1
        with patch("presenter_window.publish") as publish, patch("presenter_window.emit"), \
                patch("presenter_window.marker_windows", return_value={1}) as windows:
            app.fresh_output("undo")
            self.assertEqual(publish.call_args.args, (Path("fixture.paint"), [89000001]))
            self.assertEqual(windows.call_args.args[1], 89000001)
            app.delivery.assert_called_once_with("undo")
        with patch("presenter_window.publish"), patch("presenter_window.marker_windows", return_value={2}), \
                self.assertRaisesRegex(ProbeFailure, "not painted in the main"):
            app.fresh_output("undo")

    def test_gnome_capture_waits_until_the_banner_is_hidden(self):
        with TemporaryDirectory() as root:
            out = Path(root)
            source = out / "shot.png"
            source.write_bytes(b"fixture")
            display = Mock()
            display.result.side_effect = [False, False, True, True]
            app = SimpleNamespace(lab=object(), display=display, wayland=True, args=SimpleNamespace(out=out))

            def wait(predicate, _description):
                self.assertFalse(predicate(), "the banner should still be visible at the first poll")
                self.assertTrue(predicate())
            app.wait = wait

            def shot(*_args, **_kwargs):
                self.assertEqual(display.result.call_count, 3, "the screenshot must wait for the banner")
                return source

            with patch("presenter_window.kit.shot", side_effect=shot):
                PresenterLab.capture(app, "presenter")
            self.assertEqual((out / "presenter.png").read_bytes(), b"fixture")
            calls = [item.args[0] for item in display.result.call_args_list]
            self.assertIn("bannerBlocked = true", calls[0])
            self.assertIn("bannerBlocked = false", calls[-1])

    def test_palette_probe_counts_presenter_window_and_stage_paints_separately(self):
        trace = read_frames("10 workspace-frame 1\n11 presenter-frame 2 ready\n12 workspace-frame 2\n"
                            "13 workspace-frame 1\n14 presenter-frame 2 ready\n")
        self.assertEqual(palette_frames(trace, 10, 14, 1, 2), {"main": 2, "presenter": 1, "presenter_stage": 1})
        self.assertEqual(palette_frames(trace, 13, 14, 1, 2), {"main": 1, "presenter": 0, "presenter_stage": 0})

    def test_live_retirement_waits_for_a_new_restore_admission(self):
        with TemporaryDirectory() as root:
            trace = Path(root) / "paint"
            prior = "100 post-restore-admitted 1\n101 post-restore-admitted 2\n"
            trace.write_text(prior)
            app = object.__new__(LiveLab)
            app.main_surface, app.presenter, app.trace = 1, 3, trace
            app.restore_admissions = 1
            waits = []

            def wait(predicate, description, **_options):
                waits.append(description)
                if len(waits) == 1:
                    self.assertTrue(predicate(), "the presenter is already gone")
                else:
                    self.assertFalse(predicate(), "a previous admission cannot clear this cycle")
                    trace.write_text(prior + "102 post-restore-admitted 1\n")
                    self.assertTrue(predicate())

            app.wait = wait
            app.windows = lambda: []
            app.retired()
            self.assertEqual(len(waits), 2, "native retirement is not a Restore admission")

    def test_public_window_identity_survives_suspension_but_rejects_duplicates(self):
        app = object.__new__(PublicTabLab)
        app.child = SimpleNamespace(pid=8)
        rows = [(1, 8, "Rex Ox", False), (2, 7, "Other — Tab Window", False)]
        app.windows = lambda: rows
        self.assertIsNone(app.find_presenter())
        rows.append((3, 8, "Lab Presented — Tab Window — Reconnecting…", False))
        self.assertEqual(app.find_presenter(), 3)
        rows.append((4, 8, "Lab Main — Tab Window", False))
        with self.assertRaisesRegex(ProbeFailure, "more than one tab window"):
            app.find_presenter()

    def test_public_close_session_from_main_requires_native_focus_and_retirement(self):
        def fixture(*, duplicate=False, stale_window=False, reopened=False):
            app = object.__new__(PublicTabLab)
            app.workspace, app.presenter, app.sid, app.standby_pane = 1, 2, "session", "standby"
            app.requests = Mock(side_effect=[{"session.destroy": 3}, {"session.destroy": 5 if duplicate else 4}])
            app.open_palette, app.focus, app.display, app.bounds, app.peer = Mock(), Mock(), Mock(), Mock(), Mock()
            app.find_presenter = Mock(side_effect=[2, 2 if reopened else None])
            app.focused = lambda: 1
            app.windows = lambda: [(1, 7, "Main", False)] + ([(2, 7, "Old presenter", False)] if stale_window else [])
            app.inventory = Mock(side_effect=[({}, set()), ({}, {"session"})])
            app.retired, app.palette_click, app.inline = Mock(), Mock(), Mock()
            app.wait = lambda predicate, description: self.assertTrue(predicate(), description)
            return app

        app = fixture()
        with patch("presenter_public.emit") as emit:
            app.close_session_and_undo("main-window")
        app.open_palette.assert_called_once_with()
        app.focus.assert_called_once_with(1)
        app.display.run.assert_called_once_with(["ctrl+shift+F6"])
        app.retired.assert_called_once_with()
        app.bounds.wait_for.assert_called_once_with("pane-split-right:standby")
        app.palette_click.assert_called_once_with("Undo Close")
        app.peer.call.assert_called_once_with("session.attach", session_id="session")
        app.inline.assert_called_once_with()
        self.assertEqual(emit.call_args.kwargs["source"], "main-window")
        self.assertTrue(emit.call_args.kwargs["presenter_retired"])
        for bad in ("duplicate", "stale_window", "reopened", "focus", "no_presenter", "session_live"):
            app = fixture(**{bad: True} if bad in {"duplicate", "stale_window", "reopened"} else {})
            if bad == "focus":
                app.focused = lambda: 2
            elif bad == "no_presenter":
                app.find_presenter = lambda: None
            elif bad == "session_live":
                app.inventory = lambda: ({}, {"session"})
            with self.subTest(bad=bad), patch("presenter_public.emit") as emit, self.assertRaises((ProbeFailure, AssertionError)):
                app.close_session_and_undo("main-window")
            emit.assert_not_called()
            if bad in {"focus", "no_presenter"}:
                app.display.run.assert_not_called()

    def test_group_raise_distinguishes_a_single_surface_from_both_windows(self):
        group = {1, 2}
        self.assertEqual(raised_windows([2, 3, 1, 4], 3, group), {1})
        self.assertEqual(raised_windows([3, 2, 1, 4], 3, group), group)
        self.assertEqual(raised_windows([1, 2, 4], 3, group), set())


if __name__ == "__main__":
    unittest.main()
