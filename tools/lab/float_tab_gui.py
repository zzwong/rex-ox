#!/usr/bin/env -S python3 -I
"""Check Float Tab with native input, an independent reader and a recording relay."""

import argparse
import re
import secrets
import shutil
import signal
import sys
import time
from dataclasses import asdict, replace
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from float_tab_probe import (FLOAT, MOVE, SOURCES, Reader, Sequence, Step, check_pins, leaves, matches, plan,
                             predict, request_line, written)
from gnome import Gnome
from lab import API_MAX_REVISION, API_MIN_REVISION, backend, shot, x11_start
from ownership_faults import Gate
from ownership_fixture import Fixture, publish
from ownership_gui import Actor, GuiLab, emit, fresh_lab
from ownership_probe import ControlPeer, ProbeFailure, View, dedicated_server, require, single_block
from recording import record
from smoke import Failed
from terminal_bench import BenchError

BOUNDS = (0.15, 0.12, 0.7, 0.72)
SHORTCUT = "ctrl+shift+F9"
TIMEOUT = 22


def painted_bounds_match(stage, card, bounds):
    if not stage or not card:
        return False
    x, y, w, h = bounds
    expected = (stage.x + x * stage.w, stage.y + y * stage.h, w * stage.w, h * stage.h)
    return all(abs(got - want) <= 2 for got, want in zip((card.x, card.y, card.w, card.h), expected, strict=True))


def connections(text):
    """Count opens, not just live streams: reopening a stream is not continuity."""
    return len(re.findall(r"conn \d+ data opened$", text, re.M))


def split_prefix(start, steps, float_id):
    expected = replace(start, active="D")
    for step in steps:
        if step.method == MOVE and expected.tab(step.block).focus is None:
            # If B or E took focus across, the fixture has C focused in the source.
            expected = replace(expected, tabs=tuple(replace(tab, focus="C") if tab.name == "T" else tab
                                                     for tab in expected.tabs))
        expected = predict(expected, step, float_id)
    return expected


class FloatLab(GuiLab):
    def spawn(self, role, argv, env, *, state_fields=None, **kw):
        # The recorder's progress journal is for a separate lab.py down.
        # Bench labs instead retain and reap the recorder's child handle.
        return super().spawn(role, argv, env, **kw)


class RefusedFloat(Gate):
    def __init__(self, actor):
        self.actor = actor
        self.config = {"epoch": 1, "conn": actor.conn, "selector": FLOAT, "action": "refuse-float"}
        self.start = actor.audit.stat().st_size
        self.path = actor.profile / "relay.json"
        publish(self.path, {"reply_gate": self.config})
        self.wait("armed")


class FloatCheck:
    def __init__(self, lab, display, args, peer):
        self.lab, self.display, self.args, self.peer = lab, display, args, peer
        self.gui = Actor(lab, display, args, "A")
        self.source = SOURCES[args.source]
        self.source_panes = leaves(self.source)
        self.fixtures = {name: Fixture(lab.dir, str(slot), secrets.token_hex(12))
                         for slot, name in enumerate(("A", "N", *self.source_panes, "U"), 1)}
        self.closed = None
        self.captures = []

    def pane(self, name):
        if name in self.fixtures:
            block = self.fixtures[name].layout(self.lab.home)["block"]
        else:
            block = {"flavor": "com.superlogical.terminal.shell", "options": {
                "cwd": str(self.lab.home), "command": ["/bin/sh", "-c", "echo Spare pane; exec sleep infinity"]}}
        return {"block": {**block, "label": "Pane " + name}}

    def tree_layout(self, tree):
        if isinstance(tree, str):
            return self.pane(tree)
        direction, ratio, before, after = tree
        return {"split": {"direction": direction, "ratio": ratio,
                          "before": self.tree_layout(before), "after": self.tree_layout(after)}}

    def seed(self):
        only = self.args.case == "only"
        layout = self.pane("A") if only else {"split": {
            "direction": "vertical", "ratio": 0.4, "before": self.pane("A"), "after": self.pane("N")}}
        windows = [("Destination", layout)]
        if not only:
            windows.extend([("Spare", self.pane("U")), ("Source", self.tree_layout(self.source))])
        result = self.peer.call("session.create", label="Float lab", initial_windows=[
            {"window_label": label, "layout": layout} for label, layout in windows])
        self.sid = result["session_id"]
        d, *rest = result["initial_windows"]
        self.tabs = {"D": d["window_id"]}
        self.panes = {"A": d["block_ids"][0]}
        if not only:
            u, t = rest
            self.tabs.update(U=u["window_id"], T=t["window_id"])
            self.panes.update(N=d["block_ids"][1], U=single_block(u))
            self.panes.update(zip(self.source_panes, t["block_ids"], strict=True))
        self.call("session.attach")
        if self.args.source == "split3" and self.args.case == "palette":
            # Exercise a source whose focus moves only after the float exists.
            self.call("session.focus_block", block_id=self.panes["E"])
        if not only and self.args.source == "single" and self.args.case == "menu":
            # A source with its own float is still ineligible.
            extra = self.call("session.new_layer", window_id=self.tabs["D"], bounds=[0.07, 0.05, 0.27, 0.3],
                              layout=self.pane("F"), focus=False)
            self.panes["F"] = single_block(extra)
        self.call("session.focus_window", window_id=self.tabs["D"])
        self.gui.start(self.peer, self.sid, settings_override={"autobalance_splits": self.args.case == "menu",
                       "shortcuts": {"client.tab.float": ["Ctrl+Shift+F9"]}}, motion="snappy",
                       pin=self.args.pin)
        if self.args.backend == "gnome":
            native = self.display.result("let w = global.get_window_actors().map(a => a.meta_window)"
                                         f".find(w => w.get_id() === {self.gui.window});"
                                         "JSON.stringify(w.get_client_type() === imports.gi.Meta.WindowClientType.WAYLAND)")
            require(native, "the GUI was not a native Wayland window")
        self.gui.resize(1080, 740)
        self.display.activate(self.gui.window)
        self.move((780, 480))
        self.move((780, 480))
        pin = next(rev for conn, rev, *_ in self.gui.welcomes() if conn == self.gui.conn)
        check_pins(self.args.revision, gui=pin, reader=self.peer.selected_revision)
        emit("welcome", gui=pin, reader=self.peer.selected_revision, backend=self.args.backend, case=self.args.case,
             gui_cap=self.args.revision if self.args.pin else None, autobalance=self.args.case == "menu",
             source=self.args.source, native_wayland=self.args.backend == "gnome")
        self.expect_shown("D")
        if self.args.backend == "gnome":
            # Let the private shell's startup notice clear before pointer input or capture.
            time.sleep(4)

    def call(self, rpc, **payload):
        return self.peer.call(rpc, session_id=self.sid, **payload)

    def raw(self):
        reply = self.call("session.view")
        return reply.get("view", reply)

    def active(self):
        return self.raw()["active_window_id"]

    def expect_shown(self, tab):
        def focused():
            view = self.raw()
            if view["active_window_id"] != self.tabs[tab]:
                return None
            return next(t["focused_block_id"] for t in view["windows"] if t["window_id"] == self.tabs[tab])

        pane = self.gui.wait(focused, f"tab {tab} active in Rex")
        self.gui.bounds.wait_for("pane-split-right:" + pane)

    def tokens(self, *tokens):
        self.display.run(list(tokens))

    def move(self, point):
        self.tokens(f"move:{point[0]},{point[1]}")

    def target(self, name=None, *, suffix=None):
        rect = self.gui.bounds.find(name, suffix=suffix)[1]
        x, y = self.gui.origin()
        return rect.center[0] + x, rect.center[1] + y

    def click(self, name=None, *, suffix=None, button="click"):
        self.move(self.target(name, suffix=suffix))
        self.tokens(button)

    def go(self, tab):
        self.click(suffix="w:" + self.tabs[tab])
        self.expect_shown(tab)

    def menu(self, tab):
        self.click(suffix="w:" + self.tabs[tab], button="rclick")
        if not self.args.before:
            self.gui.bounds.wait_for("tab-menu-float")

    def palette(self, text):
        self.gui.key("ctrl+shift+p")
        self.gui.bounds.wait_for("palette")
        self.tokens("text:" + text, "sleep:0.35")
        if not self.args.before or text != "Float Tab":
            self.gui.bounds.wait_for("palette-row-0")

    def save(self, name):
        if self.args.shots:
            name = f"r{self.args.revision}-{self.args.backend}-{self.args.source}-{self.args.case}-{name}"
            out = shot(self.lab, name)
            shutil.copyfile(out, self.args.shots / out.name)
            self.captures.append(out.name)

    def writes(self):
        return written(self.gui.audit.read_text())

    def identity_snapshot(self):
        return ({s["session_id"] for s in self.peer.call("session.list")["sessions"]},
                {c["client_id"]: c["connection_state"] for c in self.peer.call("client.list")["clients"]},
                {c["client_id"]: c["connection_state"] for c in self.call("session.list_clients")["clients"]},
                connections(self.gui.audit.read_text()))

    def marker(self, pane, *, painted):
        fixture = self.fixtures[pane]
        start = time.monotonic_ns()
        result = fixture.sample(time.monotonic() + TIMEOUT, self.lab.check_interrupt, action="paint")
        require(result.counts == (0, 0, 0), "unexpected PTY input")
        token = f"RXBENCH{fixture.paint_token:08d}"
        block = self.panes[pane]
        self.gui.wait(lambda: token in self.call("block.method", block_id=block, method="format", args={})["content"],
                      "independent reader saw a fresh PTY marker")
        if painted:
            self.gui.wait(lambda: self.gui.paint.painted_after([fixture.paint_token], start), "GUI painted fresh marker")
        return {"marker": fixture.paint_token, "grid": result.grid}

    def disabled(self, tab):
        before = self.writes()
        self.menu(tab)
        self.save("before-menu" if self.args.before else "disabled-menu")
        if not self.args.before:
            self.click("tab-menu-float")
            self.gui.bounds.wait_for("tab-menu-float")
        self.tokens("Escape", "sleep:0.35")
        self.palette("Float Tab")
        self.save("before-palette" if self.args.before else "disabled-palette")
        if not self.args.before:
            self.click("palette-row-0")
            self.gui.bounds.wait_for("palette")
        self.tokens("Escape", "sleep:0.15", "Escape")
        self.gui.bounds.wait_gone("palette")
        require(self.writes() == before, "a disabled row sent a placement or close request")
        emit("disabled", tab=tab)

    def close_for_undo(self):
        self.palette("Close Pane")
        raw = self.raw()
        dest = next(t for t in raw["windows"] if t["window_id"] == self.tabs["D"])
        self.closed = next(pane for pane in ("A", "N") if self.panes[pane] == dest["focused_block_id"])
        self.click("palette-row-0")
        self.gui.wait(lambda: self.panes[self.closed] not in self.inventory(), "undoable pane close")
        self.gui.bounds.wait_gone("palette")

    def check_undo(self):
        self.palette("Undo Close")
        self.click("palette-row-0")
        self.gui.wait(lambda: self.inventory() == set(self.panes.values()), "Undo Close restored the original pane only")
        marker = self.marker(self.closed, painted=True)
        self.save("undo-close")
        emit("undo-close", pane=self.closed, **marker)

    def inventory(self):
        return {b["block_id"] for b in self.call("session.list_blocks")["blocks"]}

    def layer(self, want="floating", state="normal"):
        for tab in self.raw()["windows"]:
            for layer in tab["layers"]:
                if (layer["kind"] == want and layer.get("state", "normal") == state
                        and any(b["block_id"] == self.panes["B"] for b in layer["blocks"])):
                    return layer
        return None

    def check_paint_bounds(self, layer):
        key = "float-card:" + layer["layer_id"]

        def matches():
            shapes = self.gui.bounds.read()
            card, stage = shapes.get(key), shapes.get("float-stage")
            return (card, stage) if painted_bounds_match(stage, card, layer["bounds"]) else None

        card, stage = self.gui.wait(matches, "rendered float bounds match Rex")
        return {"gui_card": asdict(card), "gui_stage": asdict(stage), "rex_bounds": layer["bounds"]}

    def drag(self, control, dx, dy):
        x, y = self.target(control)
        self.tokens(f"move:{x},{y}", "press:1", f"move:{x + dx // 2},{y + dy // 2}",
                    f"move:{x + dx},{y + dy}", "sleep:0.2", "release:1")

    def float_controls(self):
        layer = self.layer()
        lid = layer["layer_id"]
        self.click("pane-minimize:" + self.panes["B"])
        self.gui.wait(lambda: self.layer(state="minimized"), "float minimized in Rex")
        self.gui.bounds.wait_gone("float-card:" + lid)
        self.save("minimized")
        self.click("minimized-float:" + lid)
        self.gui.wait(self.layer, "float restored in Rex")
        self.check_paint_bounds(layer)
        self.drag("float-header:" + lid, 42, 28)
        moved = self.gui.wait(lambda: (now := self.layer()) and now["bounds"][:2] != layer["bounds"][:2] and now,
                              "float moved in Rex")
        self.check_paint_bounds(moved)
        self.drag("float-resize:" + lid, 34, 26)
        resized = self.gui.wait(lambda: (now := self.layer()) and now["bounds"][2:] != moved["bounds"][2:] and now,
                                "float resized in Rex")
        size = self.check_paint_bounds(resized)
        self.save("moved-resized")
        self.palette("Float Pane")
        self.click("palette-row-0")
        self.gui.wait(lambda: self.layer(want="tiled"), "float docked in Rex")
        self.gui.bounds.wait_gone("float-card:" + lid)
        self.save("docked")
        emit("float-controls", minimized=True, restored=True, moved=moved["bounds"], resized=size, docked=True)

    def run_split(self):
        case = self.args.case
        shown = case == "palette"
        reader = Reader(self.sid, self.tabs, self.panes)
        self.go("T")
        before_markers = {pane: self.marker(pane, painted=True) for pane in self.source_panes}
        self.move((1030, 600))
        self.save("before")
        if not shown:
            self.go("D")
        baseline = self.identity_snapshot()
        require(baseline[2] == {self.peer.client_id: "connected", self.gui.identity: "connected"},
                "reader and GUI did not attach independently")
        start = reader.read(self.raw())
        dest = next(tab for tab in start.tabs if tab.name == "D")
        source = next(tab for tab in start.tabs if tab.name == "T")
        original = source.layers[0].tree
        require(original == self.source, "initial split differs from the fixture")
        steps = [replace(step, anchor=dest.focus) if i == 0 else replace(step, bounds=BOUNDS) if i == 1 else step
                 for i, step in enumerate(plan(original))]
        prefix = steps[:3] if case == "hold-third" else steps
        requests = [request_line(step, {"block_id": self.panes[step.block],
                                 **({"anchor_block_id": self.panes[step.anchor]} if step.anchor else {})})
                    for step in prefix]
        sent = self.writes()
        audit_at_start = len(self.gui.requests())
        if shown:
            self.palette("Float Tab")
            control = "palette-row-0"
        else:
            self.menu("T")
            control = "tab-menu-float"
        self.save("action")
        held = case == "hold-third"
        if held:
            # The manual gate expires before Rex's 15-second reply deadline.
            publish(self.gui.profile / "relay.json", {"hold": {"method": MOVE, "nth": 2, "ms": 17800}})
            self.gui.wait(lambda: "'ms': 17800" in self.gui.audit.read_text(), "late split move reply armed")
        if self.args.clip:
            x, y = self.target(control)
            name = f"r{self.args.revision}-x11-{self.args.source}-float.mp4"
            out = record(self.lab, name, 4, 24, None, [f"move:{x},{y}", "sleep:1", "click"])
            shutil.copyfile(out, self.args.shots / out.name)
            self.captures.append(out.name)
        else:
            self.click(control)
        if held:
            self.gui.wait(lambda: f"conn {self.gui.conn} control down captured the held reply" in self.gui.audit.read_text(),
                          "Rex answered the second move but the GUI has not received it")
            emit("third-reply-held", duration_ms=17800)
        self.peer.changed(self.sid, start.revision + len(prefix) + int(shown))
        if not held:
            self.gui.wait(lambda: all(tab["window_id"] != self.tabs["T"] for tab in self.raw()["windows"]),
                          "the emptied source tab left the strip")
        result = reader.read(self.raw())
        float_layer = self.layer()
        require(float_layer is not None, "Rex did not report the float")
        float_id = reader.layers[float_layer["layer_id"]]
        require(matches(result, split_prefix(start, prefix, float_id)), "the reader's final layout or focus differs from the expected prefix")
        float_tree = next(layer.tree for tab in result.tabs for layer in tab.layers if layer.id == float_id)
        require(held or float_tree == original, "the float does not reproduce the original tree")
        bounds = self.check_paint_bounds(float_layer)
        if held:
            self.gui.bounds.wait_for("toast", timeout=TIMEOUT)
            # Capture after the notice finishes its entrance animation.
            time.sleep(0.4)
            require(self.writes() == sent + requests, "the job sent another placement while waiting or after timeout")
        self.save("result")
        if held:
            self.gui.wait(lambda: "released the held reply at" in self.gui.audit.read_text(), "release of the third reply")
            time.sleep(0.6)
            require(matches(reader.read(self.raw()), result), "the late reply changed the server layout")
            self.check_paint_bounds(float_layer)
        fresh = {pane: self.marker(pane, painted=pane in leaves(float_tree) or pane in ("A", "N"))
                 for pane in self.panes}
        require(all(fresh[pane]["marker"] > before_markers[pane]["marker"] for pane in self.source_panes),
                "a source PTY did not advance its marker")
        view = View.read(self.peer, self.sid)
        owners = {}
        for pane in self.panes:
            owner = view.owners[self.panes[pane]]
            owners[pane] = "GUI" if owner == self.gui.identity else "reader" if owner == self.peer.client_id else None
            require(owner is None or owners[pane] is not None, "an unknown client owns a test pane")
            if pane in leaves(float_tree) or pane in ("A", "N"):
                require(owners[pane] == "GUI", "the GUI doesn't own a visible PTY")
                require(tuple(fresh[pane]["grid"]) == self.gui.requested(self.panes[pane]),
                        "a visible PTY grid differs from the GUI request")
        require(self.inventory() == set(self.panes.values()), "the running pane inventory changed")
        require(self.identity_snapshot() == baseline, "the sessions, clients, attachments or terminal streams changed")
        require(self.writes() == sent + requests, "the writer sent an unexpected placement, repeat or close")
        balance = [line for line in self.gui.requests()[audit_at_start:] if line.startswith("session.resize_pane ")]
        require(not balance, "Float Tab autobalanced one of its splits")
        emit("result", **asdict(result), original_tree=original, float_tree=float_tree, bounds=bounds,
             before_markers=before_markers, fresh=fresh, owners=owners, clients=len(baseline[1]),
             attachments=len(baseline[2]), streams=baseline[3],
             writes=[step.method for step in prefix], autobalance_writes=len(balance),
             outcome="timeout; applied prefix unchanged after release" if held else "confirmed")

    def run(self):
        self.seed()
        if self.args.source != "single":
            self.run_split()
            return
        case = self.args.case
        if case in ("menu", "only"):
            self.disabled("D")
        if case == "only":
            return
        shown = case != "menu"
        if case == "palette":
            self.close_for_undo()
        if shown:
            # D isn't adjacent to T in the strip. Visiting D then T checks history, not the fallback.
            self.go("U")
            self.go("D")
            self.go("T")
        pane_set = {name: block for name, block in self.panes.items() if name != self.closed}
        reader = Reader(self.sid, self.tabs, pane_set)
        start = reader.read(self.raw())
        dest = next(tab for tab in start.tabs if tab.name == "D")
        steps = [Step(MOVE, "B", dest.focus), Step(FLOAT, "B", bounds=BOUNDS)]
        sequence = Sequence(steps)
        sequence.begin(replace(start, active="D"), replace(start, active="D"))
        require([tab.name for tab in start.tabs] == ["D", "U", "T"], "unexpected original tab order")
        baseline = self.identity_snapshot()
        require(baseline[2] == {self.peer.client_id: "connected", self.gui.identity: "connected"},
                "reader and GUI did not attach independently")
        original = self.marker("B", painted=shown)
        sent = self.writes()
        requests = [request_line(steps[0], {"block_id": self.panes["B"], "anchor_block_id": self.panes[dest.focus]}),
                    request_line(steps[1], {"block_id": self.panes["B"]})]
        audit_at_start = len(self.gui.requests())
        if case == "menu":
            self.menu("T")
            self.save("before-enabled-menu" if self.args.before else "enabled-menu")
        elif case != "key":
            self.palette("Float Tab")
            self.save("before-enabled-palette" if self.args.before else "enabled-palette")
        if self.args.before:
            return
        gate = None
        if case == "menu":
            gate = Gate(self.gui, 1, MOVE)
            self.click("tab-menu-float")
            gate.captured(requests[0])
            self.peer.changed(self.sid, start.revision + 1)
            sequence.admit(0, reader.read(self.raw()))
            require(self.writes() == sent + requests[:1], "float was sent before Rex answered the move")
            self.gui.bounds.wait_for("pane-split-right:" + self.panes["B"])
            self.save("intermediate-tile")
            emit("intermediate", **asdict(sequence.history[-1]))
            gate.release()
        elif case == "refuse":
            gate = RefusedFloat(self.gui)
            self.click("palette-row-0")
            gate.captured(requests[1])
            gate.wait("refused")
        elif case == "lost":
            publish(self.gui.profile / "relay.json", {"hold": {"method": FLOAT, "ms": 17800}})
            self.gui.wait(lambda: "'ms': 17800" in self.gui.audit.read_text(), "late float reply armed")
            self.click("palette-row-0")
            self.gui.wait(lambda: f"conn {self.gui.conn} control down captured the held reply" in self.gui.audit.read_text(),
                          "Rex answered the float but the GUI has not received it")
            emit("float-reply-held", duration_ms=17800)
        elif case == "key":
            self.gui.key(SHORTCUT)
        elif self.args.clip:
            x, y = self.target("palette-row-0")
            out = record(self.lab, "float-shown-tab.mp4", 4, 24, None,
                         [f"move:{x},{y}", "sleep:1", "click"])
            shutil.copyfile(out, self.args.shots / out.name)
        else:
            self.click("palette-row-0")

        floated = case != "refuse"
        self.gui.wait(lambda: self.layer(want="floating" if floated else "tiled") and self.active() == self.tabs["D"],
                      "destination and pane placement in Rex")
        self.gui.bounds.wait("removed source tab", lambda state: not any(k.endswith("w:" + self.tabs["T"]) for k in state))
        if case in ("refuse", "lost"):
            self.gui.bounds.wait_for("toast", timeout=TIMEOUT)
        result = reader.read(self.raw())
        expected = sequence.history[-1]
        if case != "menu":
            expected = predict(expected, steps[0], "unused")
        if floated:
            wire = self.layer()
            require(wire is not None, "missing float")
            expected = predict(expected, steps[1], reader.layers[wire["layer_id"]])
            bounds = self.check_paint_bounds(wire)
        else:
            self.gui.bounds.wait_for("pane-split-right:" + self.panes["B"])
            bounds = None
        require(matches(result, expected), "Rex reported an unexpected final layout")
        self.save("result")
        if case == "lost":
            self.gui.wait(lambda: "released the held reply at" in self.gui.audit.read_text(), "release of late reply")
            time.sleep(0.6)
            require(matches(reader.read(self.raw()), result), "the late reply changed the server layout")
            self.check_paint_bounds(wire)
            emit("float-reply-released", layout_unchanged=True)
        fresh = self.marker("B", painted=True)
        view = View.read(self.peer, self.sid)
        require(view.owners[self.panes["B"]] == self.gui.identity, "the GUI doesn't own the moved PTY")
        require(tuple(fresh["grid"]) == self.gui.requested(self.panes["B"]), "the PTY grid didn't reach the GUI request")
        require(fresh["marker"] > original["marker"], "the original PTY did not advance its marker")
        require(self.inventory() == set(pane_set.values()), "the running pane inventory changed")
        require(self.identity_snapshot() == baseline, "the sessions, clients, attachments or terminal streams changed")
        require(self.writes() == sent + requests, "Float Tab sent an unexpected placement, repeat or close")
        balance = [line for line in self.gui.requests()[audit_at_start:] if line.startswith("session.resize_pane ")]
        require(not balance, "Float Tab autobalanced its intermediate tiled tree")
        emit("result", **asdict(result), bounds=bounds, original=original, fresh=fresh,
             sessions=len(baseline[0]), clients=len(baseline[1]), attachments=len(baseline[2]), streams=baseline[3],
             writes=[MOVE, FLOAT], owner="GUI", autobalance_writes=len(balance),
             outcome={"refuse": "refused", "lost": "unknown"}.get(case, "confirmed"))
        if case == "menu":
            self.float_controls()
        if case == "palette":
            self.check_undo()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name")
    parser.add_argument("--bin", type=Path, required=True, help="rex-gui built with --features terminal-bench")
    parser.add_argument("--rex", type=Path, required=True)
    parser.add_argument("--revision", type=int, choices=range(API_MIN_REVISION, API_MAX_REVISION + 1), required=True)
    parser.add_argument("--pin", action="store_true", help="cap the GUI at --revision instead of letting it negotiate")
    parser.add_argument("--backend", choices=("x11", "gnome"), required=True)
    parser.add_argument("--case", choices=("menu", "palette", "key", "refuse", "lost", "only", "hold-third"), required=True)
    parser.add_argument("--source", choices=SOURCES, default="single", help="source tab's tiled layout")
    parser.add_argument("--shots", type=Path, help="save captures to this existing directory outside the lab")
    parser.add_argument("--before", action="store_true", help="capture the same UI on a build without Float Tab")
    parser.add_argument("--clip", action="store_true", help="record the X11 palette interaction")
    args = parser.parse_args()
    lab = FloatLab(args.name)
    if (args.source != "single" and (args.case not in ("menu", "palette", "hold-third") or args.before)
            or args.case == "hold-third" and args.source != "split3"):
        parser.error("split tabs support menu and palette; hold-third requires split3")
    if not args.bin.is_file():
        parser.error("--bin needs an existing rex-gui binary")
    if args.shots and (not args.shots.is_dir() or args.shots.resolve().is_relative_to(lab.dir)):
        parser.error("--shots needs an existing directory outside the lab")
    if args.clip and (args.before or args.case != "palette" or args.backend != "x11" or not args.shots):
        parser.error("--clip requires the X11 palette case and --shots")
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    with fresh_lab(lab, dedicated_server(args.rex)):
        if args.backend == "gnome":
            Gnome(lab).start("1280x840", private_system_bus=True)
        else:
            x11_start(lab, f":{200 + secrets.randbelow(30000)}", "1280x840")
        with backend(lab) as display, ControlPeer(lab.sock, args.revision, "reader",
                expected_pid=lab.children["server"].pid, check_interrupt=lab.check_interrupt) as peer:
            test = FloatCheck(lab, display, args, peer)
            test.run()
            emit("captures", files=test.captures)
    emit("teardown", backend=args.backend, revision=args.revision, status="PASS")


if __name__ == "__main__":
    try:
        main()
    except (BenchError, Failed, ProbeFailure) as error:
        sys.exit(str(error))
