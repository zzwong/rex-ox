#!/usr/bin/env -S python3 -I -B
"""Trace native float-header drags without enabling a drag-out action."""

import argparse
from contextlib import suppress
from dataclasses import astuple
import hashlib
import math
import os
from pathlib import Path
import shutil
import signal
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from float_tab_gui import FloatLab, painted_bounds_match
from ownership_fixture import Fixture
from ownership_gui import fresh_lab
from ownership_probe import ControlPeer, ProbeFailure, dedicated_server
from recording import record
from smoke import Failed
from tab_drag_out import DragCheck, SCREEN, X11_SCALE, emit, geometry, need, read_trace
from terminal_bench import BenchError

BOUNDS = [0.23, 0.23, 0.46, 0.48]
ESCAPE_CASES = ("escape", "escape-over-tile")
CASES = ("inside", "left", "right", "top", "bottom", "edge", "across-other", "return", *ESCAPE_CASES)
MANAGED_CASES = ("edge", "return", *ESCAPE_CASES)


def classify(events, target):
    """Require one source release at the injected point; never borrow a motion's position."""
    ans = {"outcome": "unknown-source", "source_releases": 0, "other_releases": 0, "position": None}
    if not events or events[0]["event"] != "press-float-header":
        return ans
    press = events[0]
    source = press["surface"]
    releases = [e for e in events if e["event"] == "release"]
    own = [e for e in releases if e["surface"] == source]
    ans.update(source_releases=len(own), other_releases=len(releases) - len(own))
    if not releases:
        return {**ans, "outcome": "unobserved-release"}
    if len(own) != 1 or len(releases) != 1:
        return {**ans, "outcome": "unusable-release"}
    release = own[0]
    scale = press["scale"]
    if (not geometry(release) or len(release["position"]) != 2 or release["button"] != "Left"
            or not math.isfinite(scale) or scale <= 0 or scale != release["scale"] or press["size"] != release["size"]):
        return {**ans, "outcome": "unusable-release"}
    ans["position"] = release["position"]
    def at_target(event):
        return all(abs(got * scale - want) <= 1.5 for got, want in zip(event["position"], target, strict=True))

    if not at_target(release):
        return {**ans, "outcome": "wrong-release-position"}
    before_release = [e for e in events[1:events.index(release)] if e["surface"] == source]
    held = [(i, e) for i, e in enumerate(before_release)
            if e["event"] == "motion" and e["button"] == "Left" and geometry(e)]
    left_source = any(e["outside"] for _, e in held)
    cancelled = {e["event"] for e in before_release} & {"escape", "activation-loss", "superseded", "cancel"}
    decision = release.get("float_release")
    if decision == "ignored":
        escape = next((i for i, e in enumerate(before_release) if e["event"] == "escape"), None)
        if escape is not None and any(i < escape and e["outside"] for i, e in held):
            if release["outside"]:
                return {**ans, "outcome": "escape-outside"}
            if any(i > escape and not e["outside"] and len(e["position"]) == 2 and at_target(e) for i, e in held):
                return {**ans, "outcome": "escape-returned"}
        return {**ans, "outcome": "ignored-release"}
    if cancelled or decision != ("outside" if release["outside"] else "inside"):
        return {**ans, "outcome": "decision-mismatch"}
    if release["outside"]:
        return {**ans, "outcome": "outside-release"}
    return {**ans, "outcome": "returned-release" if left_source else "inside-release"}


def relative_layout(tree, bounds):
    # Rex returns layout rectangles in tab coordinates even for floating leaves.
    result = {key: relative_layout(value, bounds) if isinstance(value, dict) else value
              for key, value in tree.items()}
    if "rect" in tree:
        x, y, w, h = tree["rect"]
        result["rect"] = [round(x - bounds[0], 10), round(y - bounds[1], 10), w, h]
    return result


class FloatCheck(DragCheck):
    SESSION = "Float Header Lab"

    def call(self, method, **payload):
        return self.reader.call(method, session_id=self.sid, **payload)

    def seed(self):
        self.fixtures = [Fixture(self.lab.dir, str(i), "float-drag") for i in range(1, 4 if self.args.split else 3)]
        tile, card, *split = [fixture.layout(self.lab.home) for fixture in self.fixtures]
        session = self.reader.call("session.create", label=self.SESSION,
                                   initial_windows=[{"window_label": "Float Header", "layout": tile}])
        self.sid = session["session_id"]
        self.call("session.attach")
        self.tab = session["initial_windows"][0]["window_id"]
        layout = ({"split": {"direction": "horizontal", "ratio": 0.5, "before": card, "after": split[0]}}
                  if split else card)
        layer = self.call("session.new_layer", window_id=self.tab, bounds=BOUNDS, layout=layout, focus=True)
        self.layer = layer["layer_id"]
        self.source, self.bounds = self.launch("A", self.SESSION, "above", True)
        self.place_window(self.source, 90, 90, 840, 670)
        self.set_window_state()
        self.display.activate(self.source)
        self.surface = self.buffer(self.source)
        self.move(self.surface.center)
        if self.backend == "gnome":
            # The private shell can show a startup notice over the first gesture.
            time.sleep(4)
        if not self.args.split:
            for fixture in self.fixtures:
                fixture.sample(time.monotonic() + 10, self.lab.check_interrupt, action="paint")
        self.painted(BOUNDS)
        time.sleep(0.65)

    def view(self):
        reply = self.call("session.view")
        return reply.get("view", reply)

    def split_view(self, view):
        view.pop("revision", None)
        tab = next(w for w in view["windows"] if w["window_id"] == self.tab)
        layer = next(f for f in tab["layers"] if f["layer_id"] == self.layer)
        bounds = layer.pop("bounds")
        layer["layout"] = relative_layout(layer["layout"], bounds)
        return bounds, view

    def card(self, state):
        return state.get("float-card:" + self.layer)

    def painted(self, bounds):
        self.bounds.wait("float card at the server bounds", lambda state: painted_bounds_match(
            state.get("float-stage"), self.card(state), bounds))

    def moved_card(self, previous):
        return self.bounds.wait("float card to move while held", lambda state: (
            card if (card := self.card(state)) != previous else None))

    def start_at(self):
        self.painted(BOUNDS)
        return self.center("float-header:" + self.layer)

    def targets(self, start, case):
        x, y = start
        r = self.surface
        frame = self.frame(self.source)
        across = self.frame(self.other).center
        far = {"left": (r.x - 18, y), "right": (r.x + r.w + 18, y),
               "top": (x, r.y - 18), "bottom": (x, r.y + r.h + 18), "across-other": across}
        edge = (frame.x + frame.w + 2, y) if self.args.window_state == "floating" else (x, frame.y - 2)
        if case == "edge" and self.backend == "gnome" and self.args.window_state == "floating":
            need(edge[0] < r.x + r.w, "expected to release inside the GNOME shadow")
        if case == "across-other":
            need(not r.x <= across[0] < r.x + r.w, "the target window must be clear of the source")
        inside = (x + 48, y + 24)
        away = far["right"] if self.args.window_state == "floating" else edge
        target = {**far, "edge": edge, "inside": inside, "return": away,
                  **dict.fromkeys(ESCAPE_CASES, away)}[case]
        need(all(0 <= v < limit for v, limit in zip(target, SCREEN, strict=True)), "target left the private display")
        return target, inside if case == "return" else target

    def samples(self):
        return [fixture.sample(time.monotonic() + 10, self.lab.check_interrupt) for fixture in self.fixtures]

    def attachments(self):
        return {c["client_id"]: c["connection_state"] for c in self.call("session.list_clients")["clients"]}

    def track_tile(self, action):
        self.fixtures[0].sample(time.monotonic() + 10, self.lab.check_interrupt, action=action)

    def tile_body(self):
        stage = self.bounds.read()["float-stage"]
        # The lower band is clear of the restored card, which ends at 71% of the stage height.
        return (self.surface.x + stage.x + stage.w // 2,
                self.surface.y + stage.y + int(stage.h * 0.85))

    def check_case(self, case):
        self.display.activate(self.source)
        start = self.start_at()
        target, drop = self.targets(start, case)
        self.move(start)
        self.move(start)
        escaping = case in ESCAPE_CASES
        tracking = case == "escape-over-tile"
        if tracking:
            self.track_tile("mouse-on")
        before, model = self.split_view(self.view())
        need(before == BOUNDS, "float did not start at the fixture's bounds")
        windows = {wid for wid, _ in self.display.windows()}
        clients = self.attachments()
        samples = self.samples()
        pos = {actor: len(path.read_text()) for actor, path in self.audits.items()}
        offset = self.trace.stat().st_size
        initial_card = self.card(self.bounds.read())
        escaped_card = None
        escape_requests = 0
        held_samples = None

        try:
            self.keys("press:1")
            self.move(target)
            held_card = self.moved_card(initial_card)
            if case == "return":
                self.move(drop)
                held_card = self.moved_card(held_card)
            held_bounds, _ = self.split_view(self.view())
            if escaping:
                self.shot("float", "before-" + case)
                self.keys("esc")
                time.sleep(0.35)
                escaped_card = self.card(self.bounds.read())
                self.shot("float", "after-" + case)
                escape_requests = self.requests(pos)["A"].count("session.resize_layer")
                if tracking:
                    drop = self.tile_body()
                else:
                    x, y = drop
                    drop = (x, y + 40) if self.args.window_state == "floating" else (x + 40, y)
                self.move(drop)
                if tracking:
                    time.sleep(0.35)
                    held_samples = self.samples()
            if case in ("edge", "return"):
                self.shot("float", case + "-held")
            held_requests = self.requests(pos)["A"].count("session.resize_layer")
        except BaseException:
            with suppress(Exception, SystemExit):
                self.release()
            raise
        self.release()
        time.sleep(0.65)
        after, after_model = self.split_view(self.view())
        request_names = self.requests(pos)["A"]
        resize_count = request_names.count("session.resize_layer")
        after_samples = self.samples()
        with self.trace.open() as log:
            log.seek(offset)
            events = read_trace(log.read())
        need(events and len({e["gesture"] for e in events}) == 1 and
             [e["sequence"] for e in events] == sorted({e["sequence"] for e in events}), "expected one ordered float gesture")
        if self.backend == "x11":
            need(events[0]["scale"] == X11_SCALE, "the X11 test did not use the requested scale")
        relative = (drop[0] - self.surface.x, drop[1] - self.surface.y)
        proof = classify(events, relative)
        outcome = {"escape": "escape-outside", "escape-over-tile": "escape-returned",
                   "return": "returned-release", "inside": "inside-release"}.get(case, "outside-release")
        same_view = model == after_model
        same_clients = clients == self.attachments()
        same_windows = windows == {wid for wid, _ in self.display.windows()}
        state = self.bounds.read()
        final_card = self.card(state)
        paint_ok = painted_bounds_match(state.get("float-stage"), final_card, after)
        if escaping:
            paint_ok = paint_ok and initial_card == escaped_card == final_card and after == before
        else:
            paint_ok = paint_ok and final_card == held_card and after != before
        state_ok = (paint_ok and held_bounds == before and after[2:] == before[2:]
                    and same_view and same_clients and same_windows)
        def input_bytes(before, after):
            return [sum(new.counts) - sum(old.counts) for old, new in zip(before, after, strict=True)]

        pty_ok = (samples == after_samples and (held_samples is None or samples == held_samples)
                  and not {"client.key", "block.method/write", "block.method/resize"}.intersection(request_names))
        resumed_bytes = None
        resumes = True
        if tracking:
            self.move((drop[0] + 40, drop[1]))
            time.sleep(0.35)
            resumed = self.samples()
            resumed_bytes = input_bytes(after_samples, resumed)
            resumes = resumed_bytes[0] > 0 and not any(resumed_bytes[1:])
            self.track_tile("mouse-off")
        requests_ok = held_requests == 0 and resize_count == (0 if escaping else 1)
        passed = state_ok and pty_ok and resumes and requests_ok and proof["outcome"] == outcome
        emit(phase="gesture", backend=self.backend, revision=self.reader.selected_revision, case=case,
             window_state=self.args.window_state, split=self.args.split, passed=passed, proof=proof, trace=events,
             target_relative_to_buffer=relative, bounds_before=before, bounds_held=held_bounds, bounds_after=after,
             painted_before=astuple(initial_card), painted_held=astuple(held_card), painted_after=astuple(final_card),
             painted_after_escape=astuple(escaped_card) if escaped_card else None,
             requests=request_names, resize_while_held=held_requests, resize_after_release=resize_count - held_requests,
             resize_after_escape=resize_count - escape_requests if escaping else None,
             state_ok=state_ok, same_view=same_view, same_clients=same_clients, same_windows=same_windows,
             pty_ok=pty_ok, pty_grids=[s.grid for s in after_samples], pty_input_after_release=resumed_bytes,
             pty_input_while_held=input_bytes(samples, held_samples) if held_samples is not None else None,
             pty_input_bytes=input_bytes(samples, after_samples))
        if case in ("edge", "return"):
            self.shot("float", case + "-after")
        if after != before:
            self.call("session.resize_layer", layer_id=self.layer, bounds=BOUNDS)
        return passed

    def clip(self, case):
        start = self.start_at()
        away, back = self.targets(start, "return")
        move = lambda at: f"move:{at[0]},{at[1]}"
        tokens = [move(start), "sleep:0.55", "press:1", move(away), "sleep:0.65"]
        if case == "escape":
            tokens += ["esc", "sleep:0.65", move((away[0], away[1] + 40))]
        else:
            tokens.append(move(back))
        tokens += ["sleep:0.65", "release:1", "sleep:0.8"]
        name = f"{self.lab.name}-{'escape' if case == 'escape' else 'out-and-back'}.mp4"
        seconds = 5 if case == "escape" else 4
        out = record(self.lab, name, seconds, 12, (1100, 800, 0, 0), tokens)
        shutil.copyfile(out, self.args.shots / name)

    def run(self):
        self.start_display()
        with ControlPeer(self.lab.sock, self.args.revision, "float-reader",
                         expected_pid=self.lab.children["server"].pid, check_interrupt=self.lab.check_interrupt) as reader:
            self.reader = reader
            self.seed()
            emit(phase="welcome", backend=self.backend, gui_revision=self.args.revision,
                 reader_revision=reader.selected_revision, native_wayland=self.backend == "gnome")
            cases = self.args.case or (CASES if self.args.window_state == "floating" else MANAGED_CASES)
            results = {case: self.check_case(case) for case in cases}
            if self.args.clip:
                for case in ("return", "escape"):
                    if results.get(case):
                        self.clip(case)
        return 0 if all(results.values()) else 1


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("name")
    p.add_argument("--bin", type=Path, required=True)
    p.add_argument("--rex", type=Path, required=True)
    p.add_argument("--backend", choices=("x11", "gnome"), required=True)
    p.add_argument("--revision", type=kit.api_revision, required=True)
    p.add_argument("--api-revision", type=kit.api_revision)
    p.add_argument("--case", choices=CASES, action="append")
    p.add_argument("--window-state", choices=("floating", "maximized"), default="floating")
    p.add_argument("--split", action="store_true")
    p.add_argument("--shots", type=Path)
    p.add_argument("--clip", action="store_true", help="record passing X11 return or Escape cases in --shots")
    args = p.parse_args()
    if not args.bin.is_file() or not os.access(args.bin, os.X_OK):
        p.error("use a rex-gui binary built with terminal-bench")
    if args.clip and (args.backend != "x11" or not args.shots or (args.case and not {"return", "escape"} & set(args.case))):
        p.error("--clip requires X11, --shots and the return or Escape case")
    if args.window_state != "floating" and (args.backend != "gnome" or set(args.case or ()) - set(MANAGED_CASES)):
        p.error("managed windows need GNOME and can only use: " + ", ".join(MANAGED_CASES))
    lab = FloatLab(args.name)
    if args.shots and (not args.shots.is_dir() or args.shots.resolve().is_relative_to(lab.dir)):
        p.error("put screenshots in an existing directory outside the lab")
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    if args.backend == "x11":
        os.environ["GPUI_X11_SCALE_FACTOR"] = str(X11_SCALE)
    with args.bin.open("rb") as binary:
        emit(phase="binary", sha256=hashlib.file_digest(binary, "sha256").hexdigest())
    check = FloatCheck(lab, args)
    with fresh_lab(lab, dedicated_server(args.rex)), check.display_connection:
        status = check.run()
    emit(phase="teardown", processes_remaining=0)
    return status


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (Failed, ProbeFailure, BenchError, ValueError) as error:
        sys.exit(f"FAIL {error}")
