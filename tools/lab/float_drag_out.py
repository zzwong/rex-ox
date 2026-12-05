#!/usr/bin/env -S python3 -I -B
"""Check native float-header drags, pane windows, server bounds and PTY traffic."""

import argparse
from contextlib import suppress
from dataclasses import astuple
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import signal
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from float_tab_gui import FloatLab, painted_bounds_match
from ownership_audit import identity_tag, workspace_welcomes
from ownership_fixture import Fixture
from ownership_gui import fresh_lab
from ownership_probe import ControlPeer, ProbeFailure, View, dedicated_server
from recording import record
from smoke import BoundsFile, Failed
from tab_drag_out import DragCheck, SCREEN, X11_SCALE, emit, geometry, need, read_trace
from terminal_bench import BenchError

BOUNDS = [0.23, 0.23, 0.46, 0.48]
UNDERSIZED = [0.23, 0.23, 0.17, 0.15]
PTY_REQUESTS = {"client.key", "block.method/write", "block.method/resize"}
ESCAPE_CASES = ("escape", "escape-over-tile")
CASES = ("inside", "left", "right", "top", "bottom", "edge", "across-other", "return", *ESCAPE_CASES)
MANAGED_CASES = ("edge", "return", *ESCAPE_CASES)
OUTSIDE_CASES = frozenset(("left", "right", "top", "bottom", "edge", "across-other"))
CLIP_CASES = ("return", "escape", "right")


def opens_pane_window(case, trace_only):
    return not trace_only and case in OUTSIDE_CASES


def check_placement(window, target, screen):
    x, y = target
    width, height = screen
    # The shared work-area policy fits the full window if it can. This
    # check uses the unreserved Xvfb work area and allows for pixel rounding.
    expect_x = min(max(0, x - window.w / 2), max(0, width - window.w))
    bottom = max(0, height - window.h)
    return (abs(window.x - expect_x) <= 4 and 0 <= window.y <= bottom + 4
            and abs(window.y - min(max(0, y - 22.5), bottom)) <= 4)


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


def first_window_grid(trace, source_surface, pane):
    layouts = re.findall(r"^\d+ size-layout (\d+) (\S+) (\d+)x(\d+) ", trace, re.M)
    return next(((int(cols), int(rows)) for surface, block, cols, rows in layouts
                 if int(surface) != source_surface and block == pane), None)


class FloatDragLab(FloatLab):
    def spawn(self, role, argv, env, **kwargs):
        if role == "gui-A":
            env = {**env, "REX_LAB_PRESENTER_SIZES": "1"}
        return super().spawn(role, argv, env, **kwargs)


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
        self.start_bounds = UNDERSIZED if self.args.undersized else BOUNDS
        layer = self.call("session.new_layer", window_id=self.tab, bounds=self.start_bounds, layout=layout,
                          focus=self.args.trace_only)
        self.layer = layer["layer_id"]
        view = self.view()["windows"][0]
        self.tiled_block = next(f["layout"]["block_id"] for f in view["layers"] if f["kind"] == "tiled")
        self.card_block = next(f["layout"].get("block_id") for f in view["layers"] if f["layer_id"] == self.layer)
        self.size_trace = self.lab.dir / "sizes"
        self.source, self.bounds = self.launch("A", self.SESSION, "above", True, terminal_trace=self.size_trace)
        self.place_window(self.source, 90, 90, 840, 670)
        self.set_window_state()
        self.display.activate(self.source)
        self.surface = self.buffer(self.source)
        self.move(self.surface.center)
        if self.backend == "gnome":
            # The private shell can show a startup notice over the first gesture.
            time.sleep(4)
        if not (self.args.split or self.args.undersized):
            for fixture in self.fixtures:
                fixture.sample(time.monotonic() + 10, self.lab.check_interrupt, action="paint")
        self.painted(self.start_bounds)
        # The presenter can report controls with the same IDs as Main.
        lines = self.bounds.path.read_text().rpartition("\n")[0].splitlines()
        source_windows = {row["window"] for line in lines if (row := json.loads(line))["id"] == "float-card:" + self.layer}
        need(len(source_windows) == 1, "expected one source surface in the bounds log")
        self.source_surface = next(iter(source_windows))
        self.bounds = BoundsFile(self.bounds.path, window=self.source_surface)
        time.sleep(0.65)
        if not self.args.trace_only:
            own_tags = {tag for _, _, tag, _, state in workspace_welcomes(self.audits["A"].read_text())
                        if state == "fresh"}
            def owns_fixtures():
                owners = View.read(self.reader, self.sid).owners
                return len(owners) == len(self.fixtures) and all(identity_tag(owner) in own_tags for owner in owners.values())

            self.wait_for("workspace to own the fixture PTYs", owns_fixtures)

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
        self.painted(self.start_bounds)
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

    def window_ids(self):
        return {wid for wid, _ in self.display.windows()}

    def detached(self, previous, target):
        extra = self.wait_for("the pane window", lambda: self.window_ids() - previous)
        need(len(extra) == 1 and self.window_ids() == previous | extra, "only the pane window should be added")
        wid = next(iter(extra))
        self.native(wid)
        self.bounds.wait_for("lent-float:" + self.layer)
        self.bounds.wait_gone("float-card:" + self.layer)
        frame = self.frame(wid)
        if self.backend == "x11":
            need(check_placement(frame, target, SCREEN), f"pane window {frame} is not near the release {target}")
        return wid, frame

    def restore(self, wid):
        self.display.activate(self.source)
        self.move(self.center("lent-float:" + self.layer))
        self.keys("click:1")
        self.wait_for("the pane window to close", lambda: wid not in self.window_ids())
        self.bounds.wait_gone("lent-float:" + self.layer)
        self.painted(self.start_bounds)

    def track_tile(self, action):
        self.fixtures[0].sample(time.monotonic() + 10, self.lab.check_interrupt, action=action)

    def tile_body(self):
        stage = self.bounds.read()["float-stage"]
        # The lower band is clear of the restored card, which ends at 71% of the stage height.
        return (self.surface.x + stage.x + stage.w // 2,
                self.surface.y + stage.y + int(stage.h * 0.85))

    def check_case(self, case):
        self.display.activate(self.source)
        opens = opens_pane_window(case, self.args.trace_only)
        focus = self.tiled_block if opens else self.card_block
        if focus and self.view()["windows"][0]["focused_block_id"] != focus:
            self.call("session.focus_block", block_id=focus)
            time.sleep(0.65)
        start = self.start_at()
        target, drop = self.targets(start, case)
        self.move(start)
        self.move(start)
        escaping = case in ESCAPE_CASES
        tracking = case == "escape-over-tile"
        if tracking:
            self.track_tile("mouse-on")
        before_view = self.view()
        revision = before_view["revision"]
        need(not opens or before_view["windows"][0]["focused_block_id"] == self.tiled_block,
             "outside drop fixture must start with the tiled pane focused")
        before, model = self.split_view(before_view)
        need(before == self.start_bounds, "float did not start at the fixture's bounds")
        windows = self.window_ids()
        clients = self.attachments()
        samples = self.samples()
        pos = {actor: len(path.read_text()) for actor, path in self.audits.items()}
        offset = self.trace.stat().st_size
        size_offset = self.size_trace.stat().st_size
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
            held_view = self.view()
            held_revision = held_view["revision"]
            held_bounds, _ = self.split_view(held_view)
            if self.args.undersized:
                need(held_card.w > initial_card.w or held_card.h > initial_card.h,
                     "the undersized card must paint a larger held preview")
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
        presenter, frame = self.detached(windows, drop) if opens else (None, None)
        time.sleep(0.65)
        after_view = self.view()
        after_revision = after_view["revision"]
        after, after_model = self.split_view(after_view)
        request_names = self.requests(pos)["A"]
        resize_count = request_names.count("session.resize_layer")
        after_samples = self.samples()
        with self.trace.open() as log:
            log.seek(offset)
            events = read_trace(log.read())
        initial_window_grid = None
        if opens:
            with self.size_trace.open() as log:
                log.seek(size_offset)
                initial_window_grid = first_window_grid(log.read(), int(self.source_surface), self.card_block)
        need(events and len({e["gesture"] for e in events}) == 1 and
             [e["sequence"] for e in events] == sorted({e["sequence"] for e in events}),
             f"expected one ordered float gesture, got {[(e['gesture'], e['event']) for e in events]}")
        if self.backend == "x11":
            need(events[0]["scale"] == X11_SCALE, "the X11 test did not use the requested scale")
        relative = (drop[0] - self.surface.x, drop[1] - self.surface.y)
        proof = classify(events, relative)
        outcome = {"escape": "escape-outside", "escape-over-tile": "escape-returned",
                   "return": "returned-release", "inside": "inside-release"}.get(case, "outside-release")
        same_view = model == after_model
        same_clients = clients == self.attachments()
        expected_windows = windows | ({presenter} if opens else set())
        state = self.bounds.read()
        final_card = self.card(state)
        if opens:
            paint_ok = final_card is None and "lent-float:" + self.layer in state and after == before
        else:
            paint_ok = painted_bounds_match(state.get("float-stage"), final_card, after)
            if escaping:
                paint_ok = paint_ok and initial_card == escaped_card == final_card and after == before
            else:
                paint_ok = paint_ok and final_card == held_card and after != before
        windows_ok = expected_windows == self.window_ids()
        state_ok = (paint_ok and held_bounds == before and after[2:] == before[2:]
                    and same_view and same_clients and windows_ok)
        def input_bytes(before, after):
            return [sum(new.counts) - sum(old.counts) for old, new in zip(before, after, strict=True)]

        pty_ok = (samples == after_samples and (held_samples is None or samples == held_samples)
                  and (not opens or initial_window_grid == samples[1].grid)
                  and not PTY_REQUESTS.intersection(request_names))
        resumed_bytes = None
        resumes = True
        if tracking:
            self.move((drop[0] + 40, drop[1]))
            time.sleep(0.35)
            resumed = self.samples()
            resumed_bytes = input_bytes(after_samples, resumed)
            resumes = resumed_bytes[0] > 0 and not any(resumed_bytes[1:])
            self.track_tile("mouse-off")
        requests_ok = held_requests == 0 and resize_count == (0 if escaping or opens else 1)
        restored = restored_revision = focus_requests = None
        if opens:
            if case in ("right", "edge"):
                self.shot("float", case + "-pane-window")
            self.restore(presenter)
            time.sleep(0.65)
            restored_view = self.view()
            restored_revision = restored_view["revision"]
            all_requests = self.requests(pos)["A"]
            focus_requests = [method for method in all_requests
                              if method.startswith(("session.focus_", "session.set_active_"))]
            restored = (revision == held_revision == after_revision == restored_revision and not focus_requests
                        and self.split_view(restored_view) == (before, model) and self.attachments() == clients
                        and self.samples() == samples and self.window_ids() == windows
                        and self.card(self.bounds.read()) == initial_card
                        and not (PTY_REQUESTS | {"session.own_block", "session.resize_layer"}).intersection(all_requests))
        passed = state_ok and pty_ok and resumes and requests_ok and restored is not False and proof["outcome"] == outcome
        emit(phase="gesture", backend=self.backend, revision=self.reader.selected_revision, case=case,
             window_state=self.args.window_state, split=self.args.split, passed=passed, proof=proof, trace=events,
             target_relative_to_buffer=relative, bounds_before=before, bounds_held=held_bounds, bounds_after=after,
             painted_before=astuple(initial_card), painted_held=astuple(held_card),
             painted_after=astuple(final_card) if final_card else None,
             pane_window=astuple(frame) if frame else None, restored=restored, focus_requests=focus_requests,
             revision_before=revision, revision_held=held_revision, revision_after=after_revision,
             revision_restored=restored_revision, pty_grids_before=[s.grid for s in samples],
             initial_window_grid=initial_window_grid,
             painted_after_escape=astuple(escaped_card) if escaped_card else None,
             requests=request_names, resize_while_held=held_requests, resize_after_release=resize_count - held_requests,
             resize_after_escape=resize_count - escape_requests if escaping else None,
             state_ok=state_ok, same_view=same_view, same_clients=same_clients, windows_ok=windows_ok,
             pty_ok=pty_ok, pty_grids=[s.grid for s in after_samples], pty_input_after_release=resumed_bytes,
             pty_input_while_held=input_bytes(samples, held_samples) if held_samples is not None else None,
             pty_input_bytes=input_bytes(samples, after_samples))
        if case in ("edge", "return"):
            self.shot("float", case + "-after")
        if after != before:
            self.call("session.resize_layer", layer_id=self.layer, bounds=self.start_bounds)
        return passed

    def clip(self, case):
        start = self.start_at()
        away, back = self.targets(start, "return")
        move = lambda at: f"move:{at[0]},{at[1]}"
        tokens = [move(start), "sleep:0.55", "press:1", move(away), "sleep:0.65"]
        if case == "escape":
            tokens += ["esc", "sleep:0.65", move((away[0], away[1] + 40))]
        elif case == "return":
            tokens.append(move(back))
        tokens += ["sleep:0.65", "release:1", "sleep:0.8"]
        suffix = {"escape": "escape", "return": "out-and-back", "right": "drag-out"}[case]
        name = f"{self.lab.name}-{suffix}.mp4"
        out = record(self.lab, name, 5, 12, None, tokens)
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
                for case in CLIP_CASES:
                    if results.get(case) and (case != "right" or opens_pane_window(case, self.args.trace_only)):
                        before = self.window_ids()
                        self.clip(case)
                        current = self.window_ids() - before
                        if current:
                            need(len(current) == 1, "expected one recorded pane window")
                            self.restore(next(iter(current)))
                        if case == "return":
                            self.call("session.resize_layer", layer_id=self.layer, bounds=self.start_bounds)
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
    p.add_argument("--trace-only", action="store_true", help="expect an outside release to move the card, not open a window")
    p.add_argument("--split", action="store_true", help="seed a split float for a trace-only baseline")
    p.add_argument("--undersized", action="store_true", help="check an outside drop whose held preview grows")
    p.add_argument("--shots", type=Path)
    p.add_argument("--clip", action="store_true", help="record passing X11 drag-out, return or Escape cases in --shots")
    p.set_defaults(product=False)
    args = p.parse_args()
    if not args.bin.is_file() or not os.access(args.bin, os.X_OK):
        p.error("use a rex-gui binary built with terminal-bench")
    clip_cases = CLIP_CASES[:-1] if args.trace_only else CLIP_CASES
    if args.clip and (args.backend != "x11" or not args.shots or (args.case and not set(clip_cases) & set(args.case))):
        p.error("--clip requires X11, --shots and a recordable case")
    if args.split and not args.trace_only:
        p.error("--split currently needs --trace-only")
    if args.undersized and (args.trace_only or args.case != ["right"] or args.window_state != "floating"):
        p.error("--undersized requires a floating window and --case right")
    if args.window_state != "floating" and (args.backend != "gnome" or set(args.case or ()) - set(MANAGED_CASES)):
        p.error("managed windows need GNOME and can only use: " + ", ".join(MANAGED_CASES))
    lab = FloatDragLab(args.name)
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
