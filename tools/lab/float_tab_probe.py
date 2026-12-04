#!/usr/bin/env -S python3 -I
"""Record what an independent client sees while a tab's panes move into a float."""

import argparse
import json
import re
import secrets
import signal
import subprocess
import sys
import time
from contextlib import ExitStack
from dataclasses import asdict, dataclass, replace
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE))

from lab import API_MAX_REVISION, API_MIN_REVISION  # noqa: E402
from ownership_audit import identity_tag  # noqa: E402
from ownership_faults import Gate  # noqa: E402
from ownership_fixture import Fixture  # noqa: E402
from ownership_gui import Actor, GuiLab, fresh_lab  # noqa: E402
from ownership_probe import (ControlPeer, ProbeFailure, dedicated_server, identifier, require,  # noqa: E402
                             single_block, unique_ids)
from resume_audit import block_tag  # noqa: E402
from terminal_bench import BenchError  # noqa: E402
from terminal_link import TIMEOUT  # noqa: E402

MOVE, FLOAT = "session.move_block", "session.float_block"
CLOSES = ("session.close_window", "session.close_layer", "session.close", "session.set_layer_state",
          "session.destroy", "block.close")
FULL = (0, 0, 1, 1)
OLD_FLOAT = (0.04, 0.06, 0.3, 0.32)
NEW_FLOAT = (0.31, 0.31, 0.65, 0.65)
OUTSIDE = (0.8, 0.8, 0.5, 0.5)
DESTINATION = ("vertical", 0.5, "A", "N")
# A tree is a pane alias or (direction, before-ratio, before, after).
SOURCES = {
    "single": "B",
    "split2": ("vertical", 0.3, "B", "C"),
    "split3": ("vertical", 0.3, ("horizontal", 0.6, "B", "C"), "E"),
}
FAULTS = ("none", "refuse", "hold", "cut")
# Ratios and bounds compare at this precision so a server storing f32 still matches.
PLACES = 6


def emit(phase, **facts):
    print(json.dumps({"phase": phase, **facts}), flush=True)


def check_pins(expected, **selected):
    require(all(type(pin) is int and pin == expected for pin in selected.values()),
            "a client negotiated the wrong revision")


def leaves(tree):
    return [tree] if isinstance(tree, str) else leaves(tree[2]) + leaves(tree[3])


@dataclass(frozen=True)
class Step:
    method: str
    block: str
    anchor: str | None = None
    direction: str = "horizontal"
    ratio: float = 0.5
    bounds: tuple | None = None


def plan(source):
    """Move and float the first pane, then rebuild each split around it, one move per pane."""
    first = leaves(source)[0]
    steps = [Step(MOVE, first, "A"), Step(FLOAT, first, bounds=NEW_FLOAT)]

    def build(node):
        if isinstance(node, str):
            return
        direction, ratio, before, after = node
        # Splitting the before subtree's first leaf keeps that subtree's place for the later build(before).
        steps.append(Step(MOVE, leaves(after)[0], leaves(before)[0], direction, ratio))
        build(before)
        build(after)

    build(source)
    return steps


@dataclass(frozen=True)
class Layer:
    id: str
    kind: str
    bounds: tuple
    state: str
    tree: object


@dataclass(frozen=True)
class Tab:
    name: str
    focus: str | None
    layers: tuple


@dataclass(frozen=True)
class Snapshot:
    revision: int
    active: str
    tabs: tuple

    def tab(self, pane):
        return next(tab for tab in self.tabs if any(pane in leaves(layer.tree) for layer in tab.layers))


def without(tree, pane):
    if tree == pane:
        return None
    if isinstance(tree, str):
        return tree
    direction, ratio, before, after = tree
    before, after = without(before, pane), without(after, pane)
    return (direction, ratio, before, after) if before and after else before or after


def beside(tree, anchor, pane, direction, ratio):
    if tree == anchor:
        return (direction, ratio, anchor, pane)
    if tree is None or isinstance(tree, str):
        return tree
    d, r, before, after = tree
    return (d, r, beside(before, anchor, pane, direction, ratio), beside(after, anchor, pane, direction, ratio))


def predict(previous, step, next_layer):
    """The layout the reference documents for one uncontended step; None marks an undocumented focus."""
    source = previous.tab(step.block)
    focused = source.focus == step.block
    tabs = []
    for tab in previous.tabs:
        layers = []
        for layer in tab.layers:
            tree = without(layer.tree, step.block)
            if step.method == MOVE:
                tree = beside(tree, step.anchor, step.block, step.direction, step.ratio)
            if tree is not None or layer.kind == "tiled" and tab.layers[1:]:
                layers.append(replace(layer, tree=tree))
        if step.method == FLOAT and tab is source:
            layers.append(Layer(next_layer, "floating", step.bounds, "normal", step.block))
        if not any(layer.tree for layer in layers):
            continue  # Rex closes a tab its last pane left.
        focus = tab.focus
        if step.method == MOVE and focused:
            if any(step.block in leaves(layer.tree) for layer in layers):
                focus = step.block
            elif tab is source:
                focus = None
        tabs.append(Tab(tab.name, focus, tuple(layers)))
    active = previous.active
    if step.method == MOVE and focused:
        active = next(tab.name for tab in tabs if tab.focus == step.block)
    return Snapshot(previous.revision, active, tuple(tabs))


def rounded(values):
    return tuple(round(value, PLACES) for value in values)


class Reader:
    """Turn a session view into aliases and require each running pane exactly once."""

    def __init__(self, session, tabs, panes):
        self.session = session
        self.tabs = {value: name for name, value in tabs.items()}
        self.panes = {value: name for name, value in panes.items()}
        self.layers = {}

    def tree(self, node, seen):
        if "split" not in node:
            pane = node.get("block_id")
            require(pane in self.panes, "an unknown pane is in the layout")
            seen.append(pane)
            return self.panes[pane]
        split = node["split"]
        require(split["direction"] in ("horizontal", "vertical"), "a split has an unknown direction")
        return (split["direction"], round(split["ratio"], PLACES),
                self.tree(split["before"], seen), self.tree(split["after"], seen))

    def read(self, reply):
        view = reply.get("view", reply)
        require(view["session_id"] == self.session, "the view is for a different session")
        revision = view["revision"]
        require(type(revision) is int and revision >= 0, "invalid view revision")
        require(set(unique_ids(tab["window_id"] for tab in view["windows"])) <= set(self.tabs),
                "an unknown tab is in the view")
        everywhere, layer_ids, tabs = [], [], []
        for tab in view["windows"]:
            panes, layers = [], []
            for layer in tab["layers"]:
                seen = []
                tree = self.tree(layer["layout"], seen) if layer.get("layout") else None
                listed = [block["block_id"] for block in layer["blocks"]]
                require(sorted(seen) == sorted(listed), "a layer's tree and pane list disagree")
                lid = identifier(layer["layer_id"])
                layer_ids.append(lid)
                alias = self.layers.setdefault(lid, f"L{len(self.layers) + 1}")
                layers.append(Layer(alias, layer["kind"], rounded(layer["bounds"]), layer.get("state", "normal"), tree))
                panes += seen
            focus = tab["focused_block_id"]
            require(focus in panes, "the focused pane is not in its tab")
            everywhere += panes
            tabs.append(Tab(self.tabs[tab["window_id"]], self.panes[focus], tuple(layers)))
        unique_ids(layer_ids)
        require(len(everywhere) == len(set(everywhere)), "a pane is placed more than once")
        require(set(everywhere) == set(self.panes), "a running pane is missing from the session")
        active = view["active_window_id"]
        require(active in self.tabs, "the active tab is unknown")
        return Snapshot(revision, self.tabs[active], tuple(tabs))


def matches(view, expected):
    """Compare layouts, accepting any focus where Rex documents none."""
    tabs = tuple(replace(tab, focus=None) if want.focus is None and want.name == tab.name else tab
                 for tab, want in zip(view.tabs, expected.tabs))
    return replace(view, revision=0, tabs=tabs) == replace(expected, revision=0)


class Sequence:
    """Admit each step only after the checkpoint of the one before it."""

    def __init__(self, steps):
        self.steps = steps
        self.history = []

    def begin(self, view, expected):
        require(not self.history, "the starting layout was already recorded")
        require(matches(view, expected), "the starting layout is not the seeded one")
        self.history.append(view)

    def admit(self, index, view, acknowledged=None):
        require(self.history and index == len(self.history) - 1 and index < len(self.steps),
                "a layout checkpoint is missing or out of order")
        previous = self.history[-1]
        require(view.revision > previous.revision and (acknowledged is None or view.revision >= acknowledged),
                "the reader has not seen a new enough layout")
        layers = 1 + max(int(layer.id[1:]) for snapshot in self.history for tab in snapshot.tabs
                         for layer in tab.layers)
        require(matches(view, predict(previous, self.steps[index], f"L{layers}")),
                "tab order, focus, layer, bounds or split differs from the expected layout")
        self.history.append(view)

    def unchanged(self, view):
        require(view == self.history[-1], "the layout changed after the writer stopped")

    def finish(self, steps):
        require(len(self.history) == steps + 1, "a layout checkpoint is missing")


def seeded(source):
    return Snapshot(0, "D", (
        Tab("D", "A", (Layer("L1", "tiled", FULL, "normal", DESTINATION),
                       Layer("L2", "floating", OLD_FLOAT, "normal", "F"))),
        Tab("T", None, (Layer("L3", "tiled", FULL, "normal", source),)),
        Tab("U", "U", (Layer("L4", "tiled", FULL, "normal", "U"),)),
    ))


def written(audit):
    """The writer's placement and close requests, as its relay recorded them.

    Only the writer uses this relay, so a request on any of its connections counts, including one sent after a
    reconnect.
    """
    methods = (MOVE, FLOAT, *CLOSES, "session.new_window")
    return [request for request in re.findall(r"conn \d+ control up request (.+)$", audit, re.M)
            if request.split(" ", 1)[0] in methods]


def check_writes(start, sent, expected):
    require(not start and sent == expected, "the writer sent an unexpected placement, repeat or close")


def request_line(step, payload):
    line = f"{step.method} block={block_tag(payload['block_id'])}"
    return line + (f" anchor={block_tag(payload['anchor_block_id'])}" if step.method == MOVE else "")


class Writer(ControlPeer):
    """Refuse any request after a placement whose outcome the writer did not confirm."""

    stopped = False
    received = b""

    def read(self, size, deadline):
        # A socket file refuses every read after one times out; the raw socket stays usable for the late reply.
        # The relay forwards whole frames, so a deadline never falls inside one.
        while len(self.received) < size:
            self.set_deadline(deadline)
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ValueError("Rex closed the control probe")
            self.received += chunk
        data, self.received = self.received[:size], self.received[size:]
        return data

    def send_request(self, rpc, **payload):
        require(not self.stopped or rpc == "session.view", "the writer sent a request after it stopped")
        super().send_request(rpc, **payload)

    def late_reply(self):
        request_id, _ = self.pending
        deadline = time.monotonic() + TIMEOUT
        while True:
            message = self.message(deadline)
            if message.get("type") == "event":
                self.note_event(message)
            elif message.get("type") == "response" and message.get("id") == request_id:
                return message


class WriterRelay(Actor):
    """The writer's recording relay; it has no GUI child to watch."""

    child = None


class Scenario:
    def __init__(self, lab, args, writer, reader, relay):
        self.lab, self.args, self.writer, self.reader, self.relay = lab, args, writer, reader, relay
        self.source = SOURCES[args.source]
        self.steps = plan(self.source)
        epoch = secrets.token_hex(16)
        self.fixtures = {alias: Fixture(lab.dir, str(slot), epoch) for slot, alias in enumerate(leaves(self.source), 1)}
        self.sequence = Sequence(self.steps)

    def layout(self, alias):
        if alias in self.fixtures:
            block = self.fixtures[alias].layout(self.lab.home)["block"]
        else:
            block = {"flavor": "com.superlogical.terminal.shell", "options": {
                "cwd": str(self.lab.home),
                "command": ["/bin/sh", "-c", 'printf "%s\\n" "$1"; exec sleep infinity', "lab", "pane " + alias]}}
        return {"block": {**block, "label": "Pane " + alias}}

    def tree_layout(self, tree):
        if isinstance(tree, str):
            return self.layout(tree)
        direction, ratio, before, after = tree
        return {"split": {"direction": direction, "ratio": ratio,
                          "before": self.tree_layout(before), "after": self.tree_layout(after)}}

    def call(self, peer, rpc, **args):
        return peer.call(rpc, session_id=self.sid, **args)

    def seed(self):
        made = self.writer.call("session.create", label="Float lab", initial_windows=[
            {"window_label": label, "layout": self.tree_layout(tree)} for label, tree in
            (("Destination", DESTINATION), ("Source", self.source), ("Other", "U"))])
        self.sid = identifier(made["session_id"])
        self.call(self.writer, "session.attach")
        d, t, u = made["initial_windows"]
        self.tabs = {alias: identifier(tab["window_id"]) for alias, tab in zip("DTU", (d, t, u))}
        f = self.call(self.writer, "session.new_layer", window_id=self.tabs["D"], bounds=OLD_FLOAT,
                      layout=self.layout("F"), focus=False)
        self.panes = dict(zip(["A", "N", *leaves(self.source)], [*d["block_ids"], *t["block_ids"]], strict=True))
        self.panes.update(U=single_block(u), F=single_block(f))
        unique_ids(self.panes.values())
        self.call(self.writer, "session.focus_window", window_id=self.tabs["D"])
        self.call(self.reader, "session.attach")
        rows = self.call(self.reader, "session.list_clients")["clients"]
        require({row["client_id"] for row in rows if row["connection_state"] == "connected"}
                == unique_ids((self.writer.client_id, self.reader.client_id)), "the peers did not attach independently")
        self.view = Reader(self.sid, self.tabs, self.panes)

    def fresh_markers(self):
        """Each source PTY paints a new numbered marker that the reader must find in its screen."""
        markers = {}
        for alias, fixture in self.fixtures.items():
            sample = fixture.sample(time.monotonic() + TIMEOUT, self.lab.check_interrupt, action="paint")
            require(sample.counts == (0, 0, 0), "a synthetic terminal received unexpected input")
            token = f"RXBENCH{fixture.paint_token:08d}"
            self.lab.wait(lambda: token in self.call(
                self.reader, "block.method", block_id=self.panes[alias], method="format", args={})["content"],
                TIMEOUT, "fresh output from pane " + alias)
            markers[alias] = fixture.paint_token
        return markers

    def observe(self, stage, *, minimum=None, writer=True):
        """Read after the reader's own view event, record what it saw, and only then judge it."""
        if minimum is not None:
            self.reader.changed(self.sid, minimum)
        reply = self.call(self.reader, "session.view")
        view = self.view.read(reply)
        same = reply == self.call(self.writer, "session.view") if writer else None
        inventory = unique_ids(block["block_id"] for block in self.call(self.reader, "session.list_blocks")["blocks"])
        emit(stage, **asdict(view), writer_agrees=same, inventory=sorted(self.view.panes[b] for b in inventory
                                                                          if b in self.view.panes),
             markers=self.fresh_markers())
        require(same is not False, "the writer and the reader returned different views")
        require(inventory == set(self.panes.values()), "the running pane inventory changed")
        return view

    def payload(self, step, refuse):
        if step.method == FLOAT:
            return {"block_id": self.panes[step.block], "bounds": OUTSIDE if refuse else step.bounds}
        # A self-anchored move is a request Rex documents as bad_request.
        anchor = step.block if refuse else step.anchor
        return {"block_id": self.panes[step.block], "anchor_block_id": self.panes[anchor],
                "direction": step.direction, "side": "after", "ratio": step.ratio}

    def perform(self, index, fault):
        step = self.steps[index]
        payload = self.payload(step, fault == "refuse")
        stage = f"step-{index + 1}"
        if fault == "refuse":
            before = self.call(self.reader, "session.view")
            require(before == self.call(self.writer, "session.view"), "the peers disagreed before the refusal")
            self.writer.send_request(step.method, session_id=self.sid, **payload)
            response = self.writer.receive_response()
            self.writer.stopped = True
            code = (response.get("error") or {}).get("code")
            after = self.call(self.reader, "session.view")
            unchanged = after == before
            emit("refused", step=index + 1, method=step.method, code=code,
                 reader_unchanged=unchanged, markers=self.fresh_markers())
            require(code == "bad_request", "Rex did not refuse the invalid placement")
            require(unchanged, "a refused placement changed the reader's view")
            require(after == self.call(self.writer, "session.view"), "a refused placement changed the writer's view")
            self.sequence.unchanged(self.view.read(after))
            return False
        gate = Gate(self.relay, 1, step.method, cut=fault == "cut") if fault != "none" else None
        self.writer.send_request(step.method, session_id=self.sid, **payload)
        if gate is None:
            response = self.writer.receive_response()
            require(response.get("error") is None, "Rex refused a valid placement")
            acknowledged = response["payload"]["revision"]
            require(type(acknowledged) is int, "the placement reply has no revision")
            view = self.observe(stage, minimum=max(acknowledged, self.sequence.history[-1].revision + 1))
            self.sequence.admit(index, view, acknowledged)
            return True
        # The server applied the request and replied; the relay holds or cuts that reply.
        gate.captured(request_line(step, payload))
        view = self.observe(stage, minimum=self.sequence.history[-1].revision + 1, writer=False)
        self.sequence.admit(index, view)
        late = None
        try:
            self.writer.receive_response()
        except TimeoutError:
            require(fault == "hold", "the cut did not close the writer's connection")
            self.writer.stopped = True
            gate.release()
            reply = self.writer.late_reply()
            late = {"ok": reply.get("error") is None, "revision": (reply.get("payload") or {}).get("revision")}
        except ValueError as error:
            require(fault == "cut" and str(error) == "Rex closed the control probe",
                    "the writer did not see the expected disconnect")
            self.writer.stopped = True
        else:
            raise ProbeFailure("the faulted placement returned its reply in time")
        settled = self.view.read(self.call(self.reader, "session.view"))
        emit("stopped", step=index + 1, method=step.method, fault=fault, late_reply=late,
             reader_unchanged=settled == view, markers=self.fresh_markers())
        require(late is None or late == {"ok": True, "revision": view.revision},
                "the late reply does not match the change the reader saw")
        self.sequence.unchanged(settled)
        return False

    def run(self):
        self.seed()
        selected = {"writer": self.writer.selected_revision, "reader": self.reader.selected_revision}
        emit("welcome", selected=selected, source=self.args.source, fault=self.args.fault, step=self.args.step,
             plan=[asdict(step) for step in self.steps])
        check_pins(self.args.revision, **selected)
        view = self.observe("before")
        self.sequence.begin(view, seeded(self.source))
        start = written(self.relay.audit.read_text())
        last = len(self.steps)
        for index in range(len(self.steps)):
            fault = self.args.fault if index + 1 == self.args.step else "none"
            if not self.perform(index, fault):
                last = index + 1
                break
        self.sequence.finish(last if self.args.fault in ("none", "hold", "cut") else last - 1)
        sent = written(self.relay.audit.read_text())[len(start):]
        expected = [request_line(step, self.payload(step, self.args.fault == "refuse" and i + 1 == self.args.step))
                    for i, step in enumerate(self.steps[:last])]
        emit("writes", count=len(sent), methods=[line.split(" ", 1)[0] for line in sent])
        check_writes(start, sent, expected)
        if self.args.fault == "none":
            final = self.sequence.history[-1]
            floats = [layer for layer in final.tabs[0].layers if layer.bounds == rounded(NEW_FLOAT)]
            rebuilt = floats[0].tree if len(floats) == 1 else None
            emit("rebuilt", original=self.source, float=rebuilt, matches=rebuilt == self.source,
                 source_tab_open=any(tab.name == "T" for tab in final.tabs))
            require(rebuilt == self.source, "the float does not reproduce the source tab's split")


def run(lab, args):
    with fresh_lab(lab, dedicated_server(args.rex)), ExitStack() as stack:
        relay = WriterRelay(lab, None, args, "W")
        writer = stack.enter_context(Writer(relay.sock, args.revision, "writer",
                                            expected_pid=lab.children["relay-W"].pid,
                                            check_interrupt=lab.check_interrupt))
        reader = stack.enter_context(ControlPeer(lab.sock, args.revision, "reader",
                                                 expected_pid=lab.children["server"].pid,
                                                 check_interrupt=lab.check_interrupt))
        relay.conn = next(conn for conn, _, tag, _, _ in relay.welcomes() if tag == identity_tag(writer.client_id))
        Scenario(lab, args, writer, reader, relay).run()
    emit("teardown", status="PASS")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", metavar="NAME")
    parser.add_argument("--rex", type=Path, required=True, help="dedicated lab server binary")
    parser.add_argument("--revision", type=int, required=True, choices=range(API_MIN_REVISION, API_MAX_REVISION + 1),
                        help="exact revision both clients must select")
    parser.add_argument("--source", choices=SOURCES, default="single", help="the source tab's layout")
    parser.add_argument("--fault", choices=FAULTS, default="none",
                        help="refuse, hold the reply to, or cut the connection after --step")
    parser.add_argument("--step", type=int, default=0, help="1-based write that gets the fault")
    args = parser.parse_args()
    steps = len(plan(SOURCES[args.source]))
    if (args.fault == "none") != (args.step == 0) or not 0 <= args.step <= steps:
        parser.error(f"--fault and --step go together; this source has steps 1 to {steps}")
    lab = GuiLab(args.name)
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    try:
        run(lab, args)
    except (OSError, ValueError, TypeError, KeyError, AttributeError, BenchError, subprocess.SubprocessError,
            SystemExit) as error:
        # Keep peer messages, raw IDs and local paths out of the record.
        reason = str(error) if isinstance(error, (ProbeFailure, BenchError)) else type(error).__name__
        print(json.dumps({"status": "FAIL", "reason": reason}), file=sys.stderr, flush=True)
        return 128 + lab.interrupted if lab.interrupted else 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
