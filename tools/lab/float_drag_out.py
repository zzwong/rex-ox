#!/usr/bin/env -S python3 -I -B
"""Check native float-header drags, pane windows, server bounds and PTY traffic."""

import argparse
from contextlib import closing, contextmanager, suppress
import ctypes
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
from ownership_fixture import Fixture, publish
from ownership_gui import fresh_lab
from ownership_probe import ControlPeer, ProbeFailure, View, dedicated_server
from presenter_window import layout_panes
from recording import record
from resume_audit import block_tag
from smoke import BoundsFile, Failed, Rect
from tab_drag_out import DragCheck, SCREEN, X11_SCALE, emit, geometry, need, read_trace
from terminal_bench import BenchError
from xtest import INT, PTR, X11, XEvent, XID

BOUNDS = [0.23, 0.23, 0.46, 0.48]
UNDERSIZED = [0.23, 0.23, 0.17, 0.15]
PTY_REQUESTS = {"client.key", "block.method/write", "block.method/resize"}
ESCAPE_CASES = ("escape", "escape-over-tile")
CASES = ("inside", "left", "right", "top", "bottom", "edge", "across-other", "return", *ESCAPE_CASES)
MANAGED_CASES = ("edge", "return", *ESCAPE_CASES)
OUTSIDE_CASES = frozenset(("left", "right", "top", "bottom", "edge", "across-other"))
CLIP_CASES = ("return", "escape", "right")
PANEL_HEIGHT = 48
DIVIDER_REPLY_MS = 3000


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


def destination_layouts(trace, source_surface, panes):
    for surface, block, cols, rows in re.findall(r"^\d+ size-layout (\d+) (\S+) (\d+)x(\d+) ", trace, re.M):
        if int(surface) != source_surface and block in panes:
            yield int(surface), block, (int(cols), int(rows))


def first_window_grids(trace, source_surface, panes):
    grids = {}
    for _, block, grid in destination_layouts(trace, source_surface, panes):
        grids.setdefault(block, grid)
    return [grids.get(pane) for pane in panes]


def grids_fit(available, required, *, exact):
    return len(available) == len(required) and all(
        got is not None and (got == grid if exact else got[0] >= grid[0] and got[1] >= grid[1])
        for got, grid in zip(available, required, strict=True))


def reachable_title(window, work_area):
    # Require a useful draggable strip, not just one visible corner.
    return (work_area.y <= window.y <= work_area.y + work_area.h - 28
            and min(window.x + window.w, work_area.x + work_area.w) - max(window.x, work_area.x) >= 120)


def settled_resizes(requests, expected):
    """Match the complete resize sequence, retaining duplicates and unknown leaves."""
    actual = []
    for request in requests:
        if request.startswith("block.method/resize"):
            match = re.fullmatch(r"block.method/resize block=(\S+) grid=(\d+)x(\d+)", request)
            if not match:
                return False
            actual.append((match[1], (int(match[2]), int(match[3]))))
    return len(actual) == len(expected) and dict(actual) == expected


def no_sizing_writes(requests):
    return not (PTY_REQUESTS | {"session.own_block"}).intersection(request.split()[0] for request in requests)


class FixtureX11(X11):
    """EWMH access for only this driver's private, managed display."""

    def atom(self, name):
        return self.x.XInternAtom(self.dpy, name.encode(), False)

    def property(self, wid, name):
        kind, fmt, count, remaining = XID(), INT(), XID(), XID()
        data = PTR(ctypes.c_ubyte)()
        with self._trap_window_errors():
            status = self.x.XGetWindowProperty(self.dpy, wid, self.atom(name), 0, 4096, False, 0,
                                               kind, fmt, count, remaining, data)
        try:
            if status == 0 and fmt.value == 32 and not remaining.value:
                return list(ctypes.cast(data, PTR(ctypes.c_ulong))[:count.value])
            return []
        finally:
            if data:
                self.x.XFree(data)

    def set_property(self, wid, name, kind, values):
        self.x.XChangeProperty.argtypes = [ctypes.c_void_p, XID, XID, XID, INT, INT,
                                          ctypes.c_void_p, INT]
        data = (ctypes.c_ulong * len(values))(*values)
        self.x.XChangeProperty(self.dpy, wid, self.atom(name), self.atom(kind), 32, 0, data, len(values))
        self._flush()

    def root(self):
        return self.x.XDefaultRootWindow(self.dpy)

    def message(self, wid, name, values):
        event = XEvent()
        event.client.type = 33
        event.client.display = self.dpy
        event.client.window = wid
        event.client.message_type = self.atom(name)
        event.client.format = 32
        for index, value in enumerate(values):
            event.client.data.l[index] = value
        need(self.x.XSendEvent(self.dpy, self.root(), False, (1 << 19) | (1 << 20), ctypes.byref(event)),
             "could not send a private EWMH request")
        self._flush()

    def _named_windows(self, *, with_pid):
        clients = self.property(self.root(), "_NET_CLIENT_LIST")
        if not clients:
            return super()._named_windows(with_pid=with_pid)
        result = []
        with self._trap_window_errors():
            for wid in clients:
                name = ctypes.c_char_p()
                if self.x.XFetchName(self.dpy, wid, name):
                    try:
                        if name.value:
                            pid = self._window_pid(wid, self.atom("_NET_WM_PID")) if with_pid else None
                            result.append((wid, name.value.decode(errors="replace"), pid))
                    finally:
                        self.x.XFree(name)
        return result

    def panel(self):
        self.x.XCreateSimpleWindow.argtypes = [ctypes.c_void_p, XID, INT, INT, ctypes.c_uint,
                                               ctypes.c_uint, ctypes.c_uint, ctypes.c_ulong, ctypes.c_ulong]
        self.x.XCreateSimpleWindow.restype = XID
        self.x.XMapWindow.argtypes = [ctypes.c_void_p, XID]
        self.x.XDestroyWindow.argtypes = [ctypes.c_void_p, XID]
        wid = self.x.XCreateSimpleWindow(self.dpy, self.root(), 0, 0, SCREEN[0], PANEL_HEIGHT, 0, 0, 0)
        self.set_property(wid, "_NET_WM_WINDOW_TYPE", "ATOM", [self.atom("_NET_WM_WINDOW_TYPE_DOCK")])
        self.set_property(wid, "_NET_WM_STRUT", "CARDINAL", [0, 0, PANEL_HEIGHT, 0])
        self.set_property(wid, "_NET_WM_STRUT_PARTIAL", "CARDINAL",
                          [0, 0, PANEL_HEIGHT, 0, 0, 0, 0, 0, 0, SCREEN[0] - 1, 0, 0])
        self.x.XMapWindow(self.dpy, wid)
        self._flush()
        return wid


@contextmanager
def private_x11_backend(enabled):
    # gui_start also opens short-lived backend connections. Keep those EWMH-aware
    # without changing the shared bare-Xvfb adapter used by other labs.
    original = kit.backend

    @contextmanager
    def backend(lab, **kwargs):
        if lab.load().get("display", {}).get("kind") != "x11":
            with original(lab, **kwargs) as display:
                yield display
            return
        with lab.state_lock():
            state = lab.load()["display"]
            lab.require_xvfb(state)
            display = FixtureX11(state["name"], authority=lab.xauthority)
        with closing(display):
            yield display

    if enabled:
        kit.backend = backend
    try:
        yield
    finally:
        kit.backend = original


class FloatDragLab(FloatLab):
    def env(self, **extra):
        env = super().env(**extra)
        if address := getattr(self, "fixture_bus", None):
            env["DBUS_SESSION_BUS_ADDRESS"] = address
        return env

    def spawn(self, role, argv, env, **kwargs):
        if role == "gui-A":
            env = {**env, "REX_LAB_PRESENTER_SIZES": "1"}
        if role.startswith("relay-"):
            argv = ["--audit-size-requests" if arg == "--audit-requests" else arg for arg in argv]
        return super().spawn(role, argv, env, **kwargs)


class FloatCheck(DragCheck):
    SESSION = "Float Header Lab"

    def launch(self, *args, **kwargs):
        if self.args.xfwm and "xfwm" not in self.lab.children:
            bus_log = self.lab.dir / "logs/xfwm-bus-address"
            with bus_log.open("wb") as output:
                bus = self.lab.spawn("xfwm-bus", ["dbus-daemon", "--session", "--nofork", "--print-address=1",
                                                  f"--address=unix:path={self.lab.run}/xfwm-bus"],
                                     self.lab.env(), stdout=output)
            address = self.lab.wait(lambda: bus_log.read_text().strip(), 10, "private Xfwm bus", bus)
            self.lab.fixture_bus = address
            env = self.lab.env(**kit.display_env(self.lab))
            self.lab.spawn("xfwm", [str(self.args.xfwm.resolve()), "--compositor=off"], env)
            self.wait_for("private Xfwm EWMH support", lambda: self.display.property(
                self.display.root(), "_NET_SUPPORTING_WM_CHECK"))
            need(self.display.atom("_GTK_FRAME_EXTENTS") in self.display.property(self.display.root(), "_NET_SUPPORTED"),
                 "private Xfwm must advertise client-side decorations")
            panel = self.display.panel()
            self.display_connection.callback(self.display.x.XDestroyWindow, self.display.dpy, panel)
            expected = [0, PANEL_HEIGHT, SCREEN[0], SCREEN[1] - PANEL_HEIGHT]
            self.wait_for("the synthetic panel work area", lambda: self.display.property(
                self.display.root(), "_NET_WORKAREA")[:4] == expected)
            self.work_area = Rect(*expected)
            emit(phase="managed-x11", work_area=expected, panel_strut=PANEL_HEIGHT, wm="xfwm")
        return super().launch(*args, **kwargs)

    def set_window_state(self):
        if not self.args.xfwm or self.args.window_state == "floating":
            return super().set_window_state()
        states = [self.display.atom("_NET_WM_STATE_MAXIMIZED_HORZ"),
                  self.display.atom("_NET_WM_STATE_MAXIMIZED_VERT")]
        self.display.message(self.source, "_NET_WM_STATE", [1, *states, 1])
        self.wait_for("Xfwm maximized source", lambda: set(states) <= set(self.display.property(
            self.source, "_NET_WM_STATE")))
        self.wait_for("maximized source at the panel work area", lambda: self.frame(self.source) == self.work_area)
        need(self.frame(self.source).y >= PANEL_HEIGHT, "maximized source overlaps the panel")

    def frame(self, wid):
        rect = super().frame(wid)
        if self.args.xfwm:
            shadow = self.display.property(wid, "_GTK_FRAME_EXTENTS")
            if len(shadow) == 4:
                left, right, top, bottom = shadow
                return Rect(rect.x + left, rect.y + top, rect.w - left - right, rect.h - top - bottom)
            extents = self.display.property(wid, "_NET_FRAME_EXTENTS")
            if len(extents) == 4:
                left, right, top, bottom = extents
                return Rect(rect.x - left, rect.y - top, rect.w + left + right, rect.h + top + bottom)
        return rect

    def call(self, method, **payload):
        return self.reader.call(method, session_id=self.sid, **payload)

    def seed(self):
        self.fixtures = [Fixture(self.lab.dir, str(i), "float-drag") for i in range(1, 5 if self.args.split else 3)]
        tile, card, *split = [fixture.layout(self.lab.home) for fixture in self.fixtures]
        session = self.reader.call("session.create", label=self.SESSION,
                                   initial_windows=[{"window_label": "Float Header", "layout": tile}])
        self.sid = session["session_id"]
        self.call("session.attach")
        self.tab = session["initial_windows"][0]["window_id"]
        def branch(direction, before, after):
            return {"split": {"direction": direction, "ratio": 0.5, "before": before, "after": after}}

        layout = branch("horizontal", card, branch("vertical", *split)) if split else card
        self.start_bounds = UNDERSIZED if self.args.undersized else BOUNDS
        layer = self.call("session.new_layer", window_id=self.tab, bounds=self.start_bounds, layout=layout,
                          focus=self.args.trace_only)
        self.layer = layer["layer_id"]
        view = self.view()["windows"][0]
        self.tiled_block = next(f["layout"]["block_id"] for f in view["layers"] if f["kind"] == "tiled")
        self.card_blocks = layout_panes(next(f["layout"] for f in view["layers"] if f["layer_id"] == self.layer))
        self.card_block = self.card_blocks[0]
        self.size_trace = self.lab.dir / "sizes"
        self.size_trace.touch()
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
        if self.args.xfwm:
            need(self.display.property(self.display.root(), "_NET_WORKAREA")[:4] == list(astuple(self.work_area)),
                 "the reserved panel work area changed")
            self.wait_for("pane window's reachable title strip", lambda: reachable_title(self.frame(wid), self.work_area))
            frame = self.frame(wid)
            emit(phase="managed-placement", pane_window=astuple(frame), work_area=astuple(self.work_area),
                 reachable_title=True)
        elif self.backend == "x11":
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
        initial_window_grids = None
        if opens:
            with self.size_trace.open() as log:
                log.seek(size_offset)
                initial_window_grids = first_window_grids(log.read(), int(self.source_surface), self.card_blocks)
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
                  and (not opens or grids_fit(initial_window_grids, [s.grid for s in samples[1:]],
                                              exact=not self.args.split))
                  and not (PTY_REQUESTS | {"session.own_block"}).intersection(request_names))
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
             initial_window_grids=initial_window_grids,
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

    def check_split_input(self, case):
        self.display.activate(self.source)
        self.call("session.focus_block", block_id=self.tiled_block)
        start = self.start_at()
        target, _ = self.targets(start, case)
        prior = self.samples()
        windows = self.window_ids()
        pos = {actor: len(path.read_text()) for actor, path in self.audits.items()}
        size_offset = self.size_trace.stat().st_size
        self.move(start)
        self.keys("press:1")
        try:
            self.move(target)
        finally:
            self.release()
        wid, _ = self.detached(windows, target)
        time.sleep(0.65)

        def surface_id():
            with self.size_trace.open() as log:
                log.seek(size_offset)
                return next((surface for surface, _, _ in destination_layouts(
                    log.read(), int(self.source_surface), self.card_blocks)), None)

        surface = self.wait_for("a destination layout marker", surface_id)
        bounds = BoundsFile(self.bounds.path, window=surface)
        delta = [[0, 0, 0] for _ in prior]
        self.display.activate(wid)
        for i, block in enumerate(self.card_blocks, 1):
            # A pane header may overlay the first cell, especially while the window opens.
            pane = bounds.wait_for("pane-grid:" + block)
            rect = self.buffer(wid)
            x, y = pane.center
            self.move((rect.x + x, rect.y + y))
            self.keys("click:1")
            self.wait_for(f"click focus on split pane {i}",
                          lambda: self.view()["windows"][0]["focused_block_id"] == block)
            time.sleep(0.25)
            self.call("session.focus_block", block_id=self.tiled_block)
            self.wait_for("peer focus", lambda: self.view()["windows"][0]["focused_block_id"] == self.tiled_block)
            time.sleep(0.25)
            self.keys("j", "k")
            delta[i] = [1, 1, 0]

            def seen_input():
                after = self.samples()
                need([s.grid for s in after] == [s.grid for s in prior], "input changed a PTY grid during the hold")
                counts = [[n - o for n, o in zip(new.counts, old.counts, strict=True)]
                          for new, old in zip(after, prior, strict=True)]
                need(not any(n > expected for got, want in zip(counts, delta, strict=True)
                             for n, expected in zip(got, want, strict=True)), "input reached the wrong PTY")
                return counts == delta

            self.wait_for("exact input on the chosen pane", seen_input)
        requests = self.requests(pos)["A"]
        need(not {"session.own_block", "session.resize_layer", "block.method/resize"}.intersection(requests),
             "the held split sent a size or ownership request")
        self.restore(wid)
        emit(phase="split-input", backend=self.backend, revision=self.reader.selected_revision,
             passed=True, pty_input=delta, pty_grids=[s.grid for s in prior], requests=requests)

    def check_divider_after_drop(self, case):
        self.display.activate(self.source)
        self.call("session.focus_block", block_id=self.tiled_block)
        start = self.start_at()
        target, _ = self.targets(start, case)
        prior = self.samples()
        windows = self.window_ids()
        clients = self.attachments()
        before = self.view()
        pos = {actor: len(path.read_text()) for actor, path in self.audits.items()}
        size_offset = self.size_trace.stat().st_size
        self.move(start)
        self.keys("press:1")
        try:
            self.move(target)
        finally:
            self.release()
        wid, _ = self.detached(windows, target)
        time.sleep(.65)
        need(self.samples() == prior and self.view() == before, "drop changed the held split or its PTYs")
        need(no_sizing_writes(self.requests(pos, details=True)["A"]), "drop wrote size, ownership or input")

        def destination_surface():
            with self.size_trace.open() as log:
                log.seek(size_offset)
                return next((surface for surface, _, _ in destination_layouts(
                    log.read(), int(self.source_surface), self.card_blocks)), None)

        surface = self.wait_for("the held split's destination surface", destination_surface)
        bounds = BoundsFile(self.bounds.path, window=surface)
        divider = "pane-divider:" + self.card_block
        self.display.activate(wid)
        rect = bounds.wait_for(divider)
        origin = self.buffer(wid)
        sx, sy = rect.center
        hold = {"method": "session.resize_pane", "nth": 1, "ms": DIVIDER_REPLY_MS}
        control = self.lab.dir / "A/rex/relay.json"
        publish(control, {"hold": hold})
        audit = lambda: self.audits["A"].read_text()[pos["A"]:]
        self.wait_for("divider reply delay to arm", lambda: str(hold) in audit())
        self.move((origin.x + sx, origin.y + sy))
        self.keys("press:1")
        try:
            self.move((origin.x + sx + 65, origin.y + sy))
            time.sleep(.65)
            # Rex can receive ratio updates during the drag, but the preview must not size any PTY.
            need(self.samples() == prior, "divider preview resized a PTY")
            need(no_sizing_writes(self.requests(pos, details=True)["A"]), "divider preview wrote sizing or input")
        finally:
            self.release()
        self.wait_for("the divider reply to be captured", lambda: "captured the held reply" in audit())
        release_marker = "released the held reply"
        need(release_marker not in audit(), "missed the unconfirmed divider interval")
        self.wait_for("peer admission of the split ratio", lambda: self.layer_ratio() > .55)
        need(self.samples() == prior, "an unconfirmed divider resized a PTY")
        need(no_sizing_writes(self.requests(pos, details=True)["A"]), "unconfirmed divider wrote sizing or input")
        self.wait_for("the divider confirmation", lambda: release_marker in audit())

        def resized():
            got = self.samples()
            return got if all(a.grid != b.grid for a, b in zip(got[1:], prior[1:], strict=True)) else None

        changed = self.wait_for("one settled PTY grid on every changed leaf", resized)
        time.sleep(.8)
        changed = self.samples()
        need(wid in self.window_ids() and self.window_ids() == windows | {wid}, "divider retired the pane window")
        need(self.attachments() == clients, "divider changed client attachments")
        need(changed[0] == prior[0], "divider changed the tiled PTY")
        need([sample.counts for sample in changed] == [sample.counts for sample in prior], "divider sent PTY input")
        expected = {block_tag(block): sample.grid for block, old, sample in
                    zip(self.card_blocks, prior[1:], changed[1:], strict=True) if old.grid != sample.grid}
        need(len(expected) == len(self.card_blocks), "the fixture must change all three leaf grids")
        details = self.requests(pos, details=True)["A"]
        names = self.requests(pos)["A"]
        need(settled_resizes(details, expected), "expected exactly one settled resize per changed leaf")
        need("session.resize_pane" in names, "expected a divider mutation")
        need(not {"session.own_block", "session.resize_layer", "client.key", "block.method/write"}.intersection(names),
             "divider wrote ownership, float bounds or input")
        unconfirmed = audit().split(release_marker, 1)[0]
        need(no_sizing_writes(re.findall(r" control up request-name (.+)$", unconfirmed, re.M)),
             "sizing escaped before the divider reply was delivered")
        with self.size_trace.open() as log:
            log.seek(size_offset)
            layouts = {block: grid for _, block, grid in destination_layouts(
                log.read(), int(self.source_surface), self.card_blocks)}
        need(all(layouts.get(block) == sample.grid for block, sample in zip(self.card_blocks, changed[1:], strict=True)),
             "settled PTY grids do not match the destination layout")
        need(self.bounds.read().get("lent-float:" + self.layer) is not None, "Restore capsule disappeared")
        self.shot("float", "divider-after-drop")
        emit(phase="divider-after-drop", backend=self.backend, revision=self.reader.selected_revision,
             passed=True, no_writes_before_confirm=True, pty_grids_before=[s.grid for s in prior],
             pty_grids_after=[s.grid for s in changed], resize_requests=expected, requests=details)
        publish(control, {"hold": None})
        self.restore(wid)

    def layer_ratio(self):
        tab = next(tab for tab in self.view()["windows"] if tab["window_id"] == self.tab)
        layer = next(layer for layer in tab["layers"] if layer["layer_id"] == self.layer)
        return layer["layout"]["split"]["ratio"]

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
                 reader_revision=reader.selected_revision, server=reader.call("server.version")["rex_version"],
                 native_wayland=self.backend == "gnome")
            cases = self.args.case or (CASES if self.args.window_state == "floating" else MANAGED_CASES)
            results = {case: self.check_case(case) for case in cases}
            if self.args.split:
                input_case = next((case for case in ("right", *cases)
                                   if results.get(case) and opens_pane_window(case, self.args.trace_only)), None)
                if input_case:
                    self.check_split_input(input_case)
            if self.args.divider_after_drop:
                divider_case = next((case for case in cases if results.get(case) and opens_pane_window(
                    case, self.args.trace_only)), None)
                need(divider_case is not None, "divider-after-drop needs a passing outside release")
                self.check_divider_after_drop(divider_case)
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


def validate_fixture_args(parser, args):
    if args.xfwm and (args.backend != "x11" or not args.xfwm.is_file() or not os.access(args.xfwm, os.X_OK)):
        parser.error("--xfwm requires X11 and an executable private Xfwm path")
    if args.window_state != "floating" and (
            (args.backend != "gnome" and not args.xfwm) or set(args.case or ()) - set(MANAGED_CASES)):
        parser.error("managed windows need GNOME or --xfwm and can only use: " + ", ".join(MANAGED_CASES))
    cases = args.case or (CASES if args.window_state == "floating" else MANAGED_CASES)
    if args.divider_after_drop and (not args.split or args.trace_only or args.clip
                                    or not any(case in OUTSIDE_CASES for case in cases)):
        parser.error("--divider-after-drop requires --split, an outside case, no --trace-only and no --clip")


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
    p.add_argument("--xfwm", type=Path, help="private Xfwm executable for managed X11 with a synthetic panel strut")
    p.add_argument("--divider-after-drop", action="store_true",
                   help="with --split, drag a divider after drag-out and count confirmed settled PTY resizes")
    p.add_argument("--trace-only", action="store_true", help="expect an outside release to move the card, not open a window")
    p.add_argument("--split", action="store_true", help="seed a three-pane float with two dividers")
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
    if args.undersized and (args.trace_only or args.case != ["right"] or args.window_state != "floating"):
        p.error("--undersized requires a floating window and --case right")
    validate_fixture_args(p, args)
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
    with private_x11_backend(bool(args.xfwm)), fresh_lab(lab, dedicated_server(args.rex)), check.display_connection:
        status = check.run()
    emit(phase="teardown", processes_remaining=0)
    return status


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (Failed, ProbeFailure, BenchError, ValueError) as error:
        sys.exit(f"FAIL {error}")
