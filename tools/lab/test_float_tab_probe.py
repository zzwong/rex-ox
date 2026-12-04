"""Check that the float-tab checker rejects misplaced, duplicated and missing panes."""

import unittest
from dataclasses import replace

from float_tab_probe import (FLOAT, MOVE, NEW_FLOAT, SOURCES, Layer, Reader, Sequence, Step, Tab, check_pins,
                             check_writes, leaves, plan, predict, request_line, seeded, written)
from ownership_audit import OwnershipAudit, identity_tag
from ownership_probe import ProbeFailure
from resume_audit import block_tag

PANES = ("A", "N", "F", "U", "B", "C", "E")
BLOCKS = {alias: f"block:00000000-0000-4000-8000-00000000000{i}" for i, alias in enumerate(PANES)}
TABS = {alias: "window-" + alias for alias in "DTU"}


def node(tree):
    if isinstance(tree, str):
        return {"block_id": BLOCKS[tree]}
    direction, ratio, before, after = tree
    return {"split": {"direction": direction, "ratio": ratio, "before": node(before), "after": node(after)}}


def raw(snapshot):
    """The session view Rex would return for a snapshot, with synthetic IDs."""
    return {"view": {"session_id": "S", "revision": snapshot.revision, "active_window_id": TABS[snapshot.active],
                     "windows": [{"window_id": TABS[tab.name], "focused_block_id": BLOCKS[tab.focus], "layers": [
                         {"layer_id": "layer-" + layer.id, "kind": layer.kind, "bounds": list(layer.bounds),
                          "state": layer.state, "layout": node(layer.tree),
                          "blocks": [{"block_id": BLOCKS[pane]} for pane in leaves(layer.tree)]}
                         for layer in tab.layers]} for tab in snapshot.tabs]}}


def start(source):
    view = seeded(source)
    first = leaves(source)[0]
    return replace(view, revision=5, tabs=tuple(replace(tab, focus=tab.focus or first) for tab in view.tabs))


def reader(source):
    panes = {alias: BLOCKS[alias] for alias in ("A", "N", "F", "U", *leaves(source))}
    return Reader("S", TABS, panes)


def served(previous, step, revision, layer):
    """What the lab servers returned: the documented step, with the source tab focusing its first remaining pane."""
    view = predict(previous, step, layer)
    tabs = tuple(replace(tab, focus=tab.focus or leaves(tab.layers[0].tree)[0]) for tab in view.tabs)
    return replace(view, revision=revision, tabs=tabs)


class FloatTabChecker(unittest.TestCase):
    def test_nested_source_rebuilds_with_one_move_per_remaining_pane(self):
        self.assertEqual(plan(SOURCES["split3"]), [
            Step(MOVE, "B", "A"), Step(FLOAT, "B", bounds=NEW_FLOAT),
            Step(MOVE, "E", "B", "vertical", 0.3), Step(MOVE, "C", "B", "horizontal", 0.6)])

    def test_every_source_passes_and_the_float_matches_the_original_split(self):
        for name, source in SOURCES.items():
            with self.subTest(source=name):
                read = reader(source)
                sequence = Sequence(plan(source))
                view = read.read(raw(start(source)))
                sequence.begin(view, seeded(source))
                for index, step in enumerate(sequence.steps):
                    view = read.read(raw(served(view, step, view.revision + 1, "L5")))
                    sequence.admit(index, view, view.revision)
                sequence.finish(len(sequence.steps))
                destination, = view.tabs[:1]
                self.assertEqual([tab.name for tab in view.tabs], ["D", "U"])
                self.assertEqual(destination.layers[-1], Layer("L5", "floating", NEW_FLOAT, "normal", source))
                self.assertEqual(destination.layers[0].tree, ("vertical", 0.5, "A", "N"))

    def test_a_pane_placed_twice_or_missing_fails(self):
        source = SOURCES["split2"]
        before = start(source)
        d, t, u = before.tabs
        extra = Layer("L9", "floating", NEW_FLOAT, "normal", "B")
        twice = replace(before, tabs=(replace(d, layers=d.layers + (extra,)), t, u))
        missing = replace(before, tabs=(d, replace(t, layers=(replace(t.layers[0], tree="B"),)), u))
        for view, message in ((twice, "more than once"), (missing, "missing")):
            with self.subTest(message=message), self.assertRaisesRegex(ProbeFailure, message):
                reader(source).read(raw(view))

    def test_unknown_pane_and_disagreeing_pane_list_fail(self):
        source = SOURCES["single"]
        reply = raw(start(source))
        reply["view"]["windows"][1]["layers"][0]["blocks"].append({"block_id": BLOCKS["A"]})
        with self.assertRaisesRegex(ProbeFailure, "disagree"):
            reader(source).read(reply)
        reply = raw(start(source))
        reply["view"]["windows"][1]["layers"][0]["layout"] = {"block_id": BLOCKS["E"]}
        with self.assertRaisesRegex(ProbeFailure, "unknown pane"):
            reader(source).read(reply)

    def test_wrong_layer_kind_bounds_or_tab_fails(self):
        source = SOURCES["single"]
        moved = served(start(source), plan(source)[0], 6, "L5")
        floated = served(moved, plan(source)[1], 7, "L5")
        d = floated.tabs[0]
        still_tiled = replace(floated, tabs=(replace(d, layers=(replace(d.layers[0], tree=moved.tabs[0].layers[0].tree),
                                                                 d.layers[1])),) + floated.tabs[1:])
        wrong_bounds = replace(floated, tabs=(replace(d, layers=d.layers[:2] + (
            replace(d.layers[2], bounds=(0.3, 0.3, 0.65, 0.65)),)),) + floated.tabs[1:])
        old_float = replace(floated, tabs=(replace(d, layers=(d.layers[0], replace(d.layers[1], tree="F")) + (
            replace(d.layers[2], kind="tiled"),)),) + floated.tabs[1:])
        source_kept = replace(floated, tabs=floated.tabs[:1] + (Tab("T", "B", ()),) + floated.tabs[1:])
        for name, view in (("still tiled", still_tiled), ("bounds", wrong_bounds), ("kind", old_float),
                           ("source tab kept", source_kept)):
            with self.subTest(name):
                sequence = Sequence(plan(source))
                sequence.begin(start(source), seeded(source))
                sequence.admit(0, moved)
                with self.assertRaisesRegex(ProbeFailure, "expected layout"):
                    sequence.admit(1, view)

    def test_moved_focus_must_follow_the_pane(self):
        source = SOURCES["single"]
        moved = served(start(source), plan(source)[0], 6, "L5")
        stale = replace(moved, tabs=(replace(moved.tabs[0], focus="A"),) + moved.tabs[1:])
        sequence = Sequence(plan(source))
        sequence.begin(start(source), seeded(source))
        with self.assertRaisesRegex(ProbeFailure, "expected layout"):
            sequence.admit(0, stale)

    def test_missing_or_stale_intermediate_checkpoint_fails(self):
        source = SOURCES["split2"]
        moved = served(start(source), plan(source)[0], 6, "L5")
        floated = served(moved, plan(source)[1], 7, "L5")
        sequence = Sequence(plan(source))
        with self.assertRaisesRegex(ProbeFailure, "missing or out of order"):
            sequence.admit(0, moved)
        sequence.begin(start(source), seeded(source))
        with self.assertRaisesRegex(ProbeFailure, "missing or out of order"):
            sequence.admit(1, floated)
        with self.assertRaisesRegex(ProbeFailure, "new enough"):
            sequence.admit(0, moved, acknowledged=7)
        sequence.admit(0, moved, acknowledged=6)
        with self.assertRaisesRegex(ProbeFailure, "checkpoint is missing"):
            sequence.finish(2)
        with self.assertRaisesRegex(ProbeFailure, "changed after"):
            sequence.unchanged(floated)

    def test_wrong_negotiated_revision_fails(self):
        check_pins(30, writer=30, reader=30)
        for selected in ({"writer": 31, "reader": 30}, {"writer": 30, "reader": None}, {"writer": True}):
            with self.subTest(selected=selected), self.assertRaisesRegex(ProbeFailure, "wrong revision"):
                check_pins(30 if "reader" in selected else 1, **selected)

    def test_single_precision_ratios_compare_equal(self):
        reply = raw(start(SOURCES["split2"]))
        reply["view"]["windows"][1]["layers"][0]["layout"]["split"]["ratio"] = 0.30000001192092896
        view = reader(SOURCES["split2"]).read(reply)
        self.assertEqual(view.tabs[1].layers[0].tree, SOURCES["split2"])

    def test_writes_on_every_writer_connection_count_and_reads_do_not(self):
        step = plan(SOURCES["single"])[0]
        payload = {"block_id": BLOCKS["B"], "anchor_block_id": BLOCKS["A"]}
        line = request_line(step, payload)
        self.assertEqual(line, f"{MOVE} block={block_tag(BLOCKS['B'])} anchor={block_tag(BLOCKS['A'])}")
        audit = "\n".join((f"12:00:00 conn 2 control up request {line}",
                           "12:00:00 conn 2 control up request session.view session=abc",
                           f"12:00:01 conn 3 control up request {line}",
                           "12:00:01 conn 3 control up request block.close session=abc"))
        self.assertEqual(written(audit), [line, line, "block.close session=abc"])

    def test_a_layer_or_session_close_from_the_writer_fails_the_write_check(self):
        source = SOURCES["single"]
        planned = [request_line(step, {"block_id": BLOCKS["B"], "anchor_block_id": BLOCKS["A"]})
                   for step in plan(source)]
        for method in ("session.close_layer", "session.close", "session.set_layer_state"):
            message = {"type": "request", "id": "9", "method": method,
                       "payload": {"session_id": "S", "layer_id": "layer-L5", "state": "minimized"}}
            closed = OwnershipAudit(1)(message, True)
            with self.subTest(method=method):
                self.assertEqual(closed, f"request {method} session={identity_tag('S')}")
                audit = "\n".join(f"12:00:00 conn 2 control up {line}"
                                   for line in [*("request " + p for p in planned), closed])
                sent = written(audit)
                self.assertEqual(sent, [*planned, closed.removeprefix("request ")])
                check_writes([], sent[:-1], planned)
                with self.assertRaisesRegex(ProbeFailure, "unexpected placement, repeat or close"):
                    check_writes([], sent, planned)

    def test_the_relay_records_placements_as_the_gate_expects(self):
        for step in plan(SOURCES["split2"]):
            payload = {"block_id": BLOCKS["C"], "anchor_block_id": BLOCKS["B"], "bounds": [0, 0, 1, 1]}
            message = {"type": "request", "id": "7", "method": step.method, "payload": payload}
            with self.subTest(method=step.method):
                self.assertEqual(OwnershipAudit(1)(message, True), "request " + request_line(step, payload))


if __name__ == "__main__":
    unittest.main()
