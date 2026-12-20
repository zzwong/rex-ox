#!/usr/bin/env -S python3 -I
"""Record where session.focus_direction lands across floating panes, wraps and zoom."""

import argparse
import contextlib
import json
import signal
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE))

from lab import API_MAX_REVISION, API_MIN_REVISION  # noqa: E402
from ownership_probe import (Cancelled, ControlPeer, Interrupt, ProbeFailure, ProbeLab, dedicated_server,  # noqa: E402
                             identifier, private_server, require, single_block, unique_ids)

# A tree is a pane alias or (direction, before-ratio, before, after); "horizontal" puts panes side by side.
ABC = ("vertical", 0.5, ("horizontal", 0.5, "a", "b"), "c")
STACK = ("vertical", 1 / 3, "o", ("vertical", 0.5, "n", "f"))
ROW3 = ("horizontal", 1 / 3, "a", ("horizontal", 0.5, "b", "c"))
ROW4 = ("horizontal", 0.25, "a", ("horizontal", 1 / 3, "b", ("horizontal", 0.5, "c", "d")))
HALVES = ("horizontal", 0.5, "l", "r")
TALL_RIGHT = ("horizontal", 0.5, ("vertical", 0.5, "b", "c"), "a")
TALL_LEFT = ("horizontal", 0.5, "a", ("vertical", 0.5, "b", "c"))
SIDES = ("horizontal", 1 / 3, ("vertical", 0.5, "a", "c"), ("horizontal", 0.5, "b", ("vertical", 0.5, "d", "e")))
UNEVEN = ("horizontal", 0.1, "a", ("horizontal", 5 / 9, "b", "c"))
UNEVEN_RIGHT = ("horizontal", 0.4, "a", ("horizontal", 5 / 6, "b", "c"))
OVER_THREE = ("vertical", 0.5, "o", ROW3)
GRID = ("vertical", 0.5, ("horizontal", 0.5, "tl", "tr"), ("horizontal", 0.5, "bl", "br"))


@dataclass(frozen=True)
class Case:
    name: str
    tree: object
    order: tuple
    direction: str
    wrap: bool = True
    floats: tuple = ()
    minimized: tuple = ()
    zoom: str | None = None
    fullscreen: bool = False
    origin: str | None = None

    @property
    def start(self):
        return self.origin or self.order[-1]


def variants(name, tree, origin, direction, others, **extra):
    """The same move after visiting the other panes in order and in reverse order."""
    return [Case(f"{name}-{tag}", tree, (*seen, origin), direction, **extra)
            for tag, seen in (("forward", others), ("reverse", others[::-1]))]


TIE_FLOAT = (("f", (0.5, 0.1, 0.3, 0.3)),)
COVER = (("f", (0.5, 0.0, 0.5, 1.0)),)
CASES = [
    *variants("tie-up", ABC, "c", "up", ("a", "b")),
    Case("nearer-beats-recent", STACK, ("f", "o"), "down", wrap=False),
    Case("column-wrap", STACK, ("o", "n", "f"), "down"),
    *variants("row3-wrap-b", ROW3, "b", "down", ("a", "c")),
    *variants("wrapped-tie", ABC, "c", "down", ("a", "b")),
    *variants("row4-wrap-b", ROW4, "b", "down", ("a", "c", "d")),
    *variants("row4-wrap-c", ROW4, "c", "down", ("a", "b", "d")),
    Case("row4-no-wrap-b", ROW4, ("a", "c", "d", "b"), "down", wrap=False),
    Case("row4-wrap-up-b", ROW4, ("a", "c", "d", "b"), "up"),
    Case("row4-wrap-d", ROW4, ("a", "b", "c", "d"), "down"),
    Case("row4-wrap-a", ROW4, ("b", "c", "d", "a"), "down"),
    *variants("sides-wrap-b", SIDES, "b", "down", ("a", "c", "d", "e")),
    *variants("uneven-wrap-b", UNEVEN, "b", "down", ("a", "c")),
    *variants("uneven-right-wrap-b", UNEVEN_RIGHT, "b", "down", ("a", "c")),
    Case("unvisited-tie", OVER_THREE, ("o",), "down"),
    Case("start-before-cross-wrap", HALVES, ("l", "g", "r"), "down", floats=(("g", (0.4, 0.6, 0.05, 0.1)),)),
    *variants("row3-float-wrap-b", ROW3, "b", "down", ("a", "c", "g"), floats=(("g", (0.0, 0.0, 1 / 3, 0.2)),)),
    Case("stack-wrap-right-n", STACK, ("o", "f", "n"), "right"),
    Case("stack-wrap-left-n", STACK, ("o", "f", "n"), "left"),
    *variants("tall-right-up", TALL_RIGHT, "a", "up", ("b", "c")),
    *variants("tall-right-down", TALL_RIGHT, "a", "down", ("b", "c")),
    *variants("tall-left-up", TALL_LEFT, "a", "up", ("b", "c")),
    *variants("tall-left-down", TALL_LEFT, "a", "down", ("b", "c")),
    *variants("float-tie", HALVES, "l", "right", ("r", "f"), floats=TIE_FLOAT),
    Case("float-to-tiled", HALVES, ("l", "r", "f"), "left", floats=(("f", (0.6, 0.1, 0.2, 0.3)),)),
    Case("float-straddle", HALVES, ("f", "r", "l"), "right", floats=(("f", (0.4, 0.1, 0.2, 0.3)),)),
    Case("float-to-float", "t", ("t", "g", "f"), "right",
         floats=(("f", (0.1, 0.1, 0.2, 0.2)), ("g", (0.6, 0.1, 0.2, 0.2)))),
    Case("float-inside-wrap", "t", ("f", "t"), "right", floats=(("f", (0.1, 0.1, 0.2, 0.2)),)),
    Case("float-up-wrap", HALVES, ("l", "r", "f"), "up", floats=(("f", (0.6, 0.4, 0.2, 0.2)),)),
    *variants("minimized-float", HALVES, "l", "right", ("r", "f"), floats=TIE_FLOAT, minimized=("f",)),
    *variants("cover-from-tiled", HALVES, "l", "right", ("r", "f"), floats=COVER),
    Case("cover-from-float", HALVES, ("l", "r", "f"), "left", floats=COVER),
    Case("cover-from-covered", HALVES, ("l", "f", "r"), "left", floats=COVER),
    Case("cover-float-wrap", HALVES, ("l", "r", "f"), "right", floats=COVER),
    Case("zoom-from-tiled", HALVES, ("r", "f", "l"), "right", floats=(("f", (0.6, 0.1, 0.2, 0.3)),), zoom="l"),
    Case("zoom-from-float", HALVES, ("r", "l", "f"), "left", floats=(("f", (0.6, 0.1, 0.2, 0.3)),), zoom="l"),
    Case("fullscreen-zoom-from-float", HALVES, ("r", "l", "f"), "left",
         floats=(("f", (0.6, 0.1, 0.2, 0.3)),), zoom="f", fullscreen=True),
    Case("grid-right-no-wrap", GRID, ("tl",), "right", wrap=False),
    Case("grid-right-wrap", GRID, ("tl",), "right"),
]


def leaves(tree):
    return [tree] if isinstance(tree, str) else leaves(tree[2]) + leaves(tree[3])


def rects(tree, x=0.0, y=0.0, w=1.0, h=1.0):
    """Each tiled pane's rectangle as fractions of the tab."""
    if isinstance(tree, str):
        return {tree: (x, y, w, h)}
    direction, ratio, before, after = tree
    if direction == "horizontal":
        return {**rects(before, x, y, w * ratio, h), **rects(after, x + w * ratio, y, w * (1 - ratio), h)}
    return {**rects(before, x, y, w, h * ratio), **rects(after, x, y + h * ratio, w, h * (1 - ratio))}


def geometry(case):
    return {alias: [round(v, 6) for v in bounds] for alias, bounds in {**rects(case.tree), **dict(case.floats)}.items()}


def zoom_state(window):
    tiled = window.get("tiled_zoomed_block_id")
    fullscreen = window.get("zoomed_block_id")
    if fullscreen and fullscreen != tiled:
        return "fullscreen", fullscreen
    return ("tiled", tiled) if tiled else (None, None)


class FocusPeer(ControlPeer):
    def note_event(self, message):
        # The probe reads views itself, so a long run must not fill the event queue.
        pass


class Scenario:
    def __init__(self, peer, home, emit):
        self.peer, self.home, self.emit = peer, home, emit

    def layout(self, alias):
        return {"block": {"flavor": "com.superlogical.terminal.shell", "label": "Pane " + alias, "options": {
            "cwd": str(self.home),
            "command": ["/bin/sh", "-c", 'printf "%s\\n" "$1"; exec sleep infinity', "lab", "pane " + alias]}}}

    def tree_layout(self, tree):
        if isinstance(tree, str):
            return self.layout(tree)
        direction, ratio, before, after = tree
        return {"split": {"direction": direction, "ratio": ratio,
                          "before": self.tree_layout(before), "after": self.tree_layout(after)}}

    def call(self, rpc, **args):
        return self.peer.call(rpc, session_id=self.sid, **args)

    def view(self):
        reply = self.call("session.view")
        view = reply.get("view", reply)
        require(view["session_id"] == self.sid and len(view["windows"]) == 1, "unexpected session view")
        return view["windows"][0]

    def layer_of(self, window, pane):
        return next(identifier(layer["layer_id"]) for layer in window["layers"]
                    if any(block["block_id"] == pane for block in layer["blocks"]))

    def run_case(self, case):
        made = self.peer.call("session.create", label="Focus lab", initial_windows=[
            {"window_label": "Focus", "layout": self.tree_layout(case.tree)}])
        self.sid = identifier(made["session_id"])
        self.call("session.attach")
        tab = made["initial_windows"][0]
        panes = dict(zip(leaves(case.tree), tab["block_ids"], strict=True))
        for alias, bounds in case.floats:
            made = self.call("session.new_layer", window_id=identifier(tab["window_id"]), bounds=list(bounds),
                             layout=self.layout(alias), focus=False)
            panes[alias] = single_block(made)
        unique_ids(panes.values())
        names = {value: key for key, value in panes.items()}
        initial = names[self.view()["focused_block_id"]]
        for alias in case.order:
            self.call("session.focus_block", block_id=panes[alias])
        if case.zoom:
            self.call("session.zoom_block", block_id=panes[case.zoom])
            self.call("session.focus_block", block_id=panes[case.start])
        window = self.view()
        for alias in case.minimized:
            self.call("session.set_layer_state", layer_id=self.layer_of(window, panes[alias]), state="minimized")
            self.call("session.focus_block", block_id=panes[case.start])
            window = self.view()
        before = window
        require(before["focused_block_id"] == panes[case.start], "the probe could not focus the origin")
        zoom_kind, zoomed = zoom_state(before)
        if case.fullscreen:
            require(zoom_kind == "fullscreen" and zoomed == panes[case.zoom], "the probe could not set fullscreen zoom")
        self.peer.send_request("session.focus_direction", session_id=self.sid, direction=case.direction, wrap=case.wrap)
        error = self.peer.receive_response().get("error")
        after = self.view()
        moved = after["focused_block_id"]
        _, zoomed_after = zoom_state(after)
        self.emit("case", case=case.name, initial=initial, order=list(case.order), origin=case.start, direction=case.direction,
                  wrap=case.wrap, panes=geometry(case), floating=[alias for alias, _ in case.floats],
                  minimized=list(case.minimized), zoomed=names.get(zoomed), zoom_kind=zoom_kind,
                  zoomed_after=names.get(zoomed_after),
                  result=names[moved] if moved != panes[case.start] else None,
                  error=(error or {}).get("code"))
        self.peer.call("session.destroy", session_id=self.sid)


def run(lab, rex, revision, emit, interrupt, selected):
    with private_server(lab, rex, interrupt), contextlib.ExitStack() as stack:
        peer = stack.enter_context(FocusPeer(lab.sock, revision, "focus", expected_pid=lab.server.pid,
                                               check_interrupt=interrupt.check))
        emit("welcome", selected=peer.selected_revision)
        scenario = Scenario(peer, lab.home, emit)
        for case in CASES:
            if selected and case.name not in selected:
                continue
            interrupt.check()
            scenario.run_case(case)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", metavar="NAME")
    parser.add_argument("--rex", type=Path, required=True, help="dedicated lab server binary")
    parser.add_argument("--revision", type=int, required=True, choices=range(API_MIN_REVISION, API_MAX_REVISION + 1),
                        help="exact revision in the welcome")
    parser.add_argument("--case", action="append", default=[], choices=[case.name for case in CASES],
                        help="run only this case; repeat for more")
    args = parser.parse_args()
    interrupt = Interrupt()
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupt.request)
    phase = "startup"

    def emit(name, **actual):
        nonlocal phase
        phase = name
        print(json.dumps({"phase": name, **actual}), flush=True)

    try:
        run(ProbeLab(args.name), dedicated_server(args.rex), args.revision, emit, interrupt, set(args.case))
        interrupt.check()
        emit("teardown", status="PASS")
    except (OSError, ValueError, TypeError, KeyError, AttributeError, subprocess.SubprocessError, SystemExit) as error:
        # Discard peer error messages, raw IDs and local paths.
        reason = str(error) if type(error) in (ProbeFailure, Cancelled) else "lab or control connection failed"
        print(json.dumps({"after": phase, "status": "FAIL", "reason": reason}), file=sys.stderr, flush=True)
        return 128 + interrupt.signum if interrupt.signum else 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
