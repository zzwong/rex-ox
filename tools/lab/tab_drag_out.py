#!/usr/bin/env -S python3 -I -B
"""Trace tab drags or check drag-to-window on a private display."""

import argparse
from contextlib import suppress
from copy import deepcopy
import json
import math
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from core import is_installed_rex, wait_for
from gnome import Gnome
from managed_x11 import (ManagedX11Lab, contained, managed_frame, maximize_source, private_x11_backend,
                         reachable_title, source_maximization, start_xfwm, validate_xfwm_args)
from ownership_audit import identity_tag, workspace_welcomes
from ownership_gui import GuiLab, fresh_lab
from ownership_fixture import Fixture
from ownership_probe import ControlPeer, ProbeFailure, View, single_block
from presenter_window import digest, marker_windows, read_frames
from resume_audit import block_tag
from retention_soak import RelayConnections
from smoke import BoundsFile, Failed, Rect, Smoke, tailscale_fixture
from terminal_bench import BenchError, Events

SCREEN = (1600, 1050)
X11_SCALE = 1.25
REORDER_REPLY_MS = 500
CASES = ("below", "right", "across-rex", "across-other", "edge", "quick", "escape", "return", "reorder")
MANAGED_CASES = ("edge", "escape", "return", "reorder")
TAB_WINDOW = " — Tab Window"
# Resize changes the PTY grid, not the shared tab or pane layout.
LOCAL_WINDOW_FOLLOWUPS = frozenset({"session.view", "block.method/resize"})
PRODUCT_LAYOUTS = ("above", "below", "left", "right", "only", "unprimed")
PEER_SESSION = "Rex Lab Peer"
TRANSFER_FOLLOWUPS = frozenset({"session.view", "data.connect", "block.method/set_theme",
                              "block.method/program_status", "block.method/process", "block.method/title"})
TRANSFER_SWITCH = frozenset({"session.focus_window", "session.attach", "session.detach"})
OTHER_TITLE = "Other Lab Window"
GTK_WINDOW = """
import gi
gi.require_version('Gtk', '4.0')
from gi.repository import Gtk
app = Gtk.Application()
def activate(app):
    win = Gtk.ApplicationWindow(application=app, title='Other Lab Window', decorated=False,
                                default_width=440, default_height=280, child=Gtk.Label(label='Other Lab Window'))
    win.present()
app.connect('activate', activate)
app.run([])
"""


def geometry(event):
    coords = [*event["position"], *event["size"]]
    return (len(coords) == 4 and all(type(v) in (int, float) and math.isfinite(v) for v in coords)
            and min(event["size"]) > 0 and type(event.get("outside")) is bool)


def outside(event):
    return geometry(event) and event["outside"]


def classify(events, backend):
    """Do not infer a release from an excursion, a cancellation, or a timeout."""
    ans = {"outcome": "unknown-source", "source_releases": 0, "other_releases": 0, "position": None,
           "position_from": None}
    if not events or events[0]["event"] not in ("press-toolbar", "press-sidebar"):
        return ans
    source = events[0]["surface"]
    releases = [e for e in events if e["event"] == "release"]
    own = [e for e in releases if e["surface"] == source]
    ans.update(source_releases=len(own), other_releases=len(releases) - len(own))
    motion = None
    went_out = escaped_out = lost = False
    for e in events[1:]:
        if e["event"] == "release":
            break
        if e["surface"] != source:
            continue
        if e["event"] == "motion":
            if e["button"] == "Left":
                motion = e
                went_out |= outside(e)
            else:
                lost = True
                motion = None
        elif e["event"] == "escape" and motion is not None and outside(motion):
            escaped_out = True
        elif e["event"] in ("activation-loss", "cancel", "superseded"):
            lost = True

    point = (motion if backend == "gnome" else own[0]) if len(own) == len(releases) == 1 else None
    if point is not None and geometry(point):
        ans.update(position=point["position"], position_from="last-surface-motion" if backend == "gnome" else "release")
    if escaped_out:
        ans["outcome"] = "escape-outside"
    elif lost or (releases and not own):
        ans["outcome"] = "lost-grab" if ans["position"] is None else "cancelled-with-release"
    elif not releases:
        ans["outcome"] = "unobserved-release"
    elif ans["position"] is None:
        ans["outcome"] = "unusable-release"
    elif outside(point):
        ans["outcome"] = "outside-release"
    else:
        ans["outcome"] = "returned-release" if went_out else "inside-release"
    return ans


def read_trace(text):
    events = [json.loads(line.removeprefix("tab-drag ")) for line in text.splitlines() if line.startswith("tab-drag ")]
    if any(e["event"] == "truncated" for e in events):
        raise ValueError("tab drag trace was truncated")
    return events


def compare_requests(baseline, traced, *, ignore=()):
    def relevant(requests):
        return {actor: [name for name in names if name not in ignore] for actor, names in requests.items()}

    return (relevant(baseline) == relevant(traced)
            and all("unknown" not in name.split("/") for names in traced.values() for name in names))


def product_requests(requests, mutation=None):
    source = [name for name in requests["A"] if name not in LOCAL_WINDOW_FOLLOWUPS]
    peer = [name for name in requests["B"] if name not in LOCAL_WINDOW_FOLLOWUPS]
    if mutation is None:
        return not source and not peer
    followups = TRANSFER_FOLLOWUPS if mutation == "session.transfer_window" else frozenset()
    switching = TRANSFER_SWITCH if followups else frozenset()
    return (source.count(mutation) == 1 and all(name == mutation or name in followups | switching for name in source)
            and (not switching or source.count("session.focus_window") == 1
                 and source.index(mutation) < source.index("session.focus_window"))
            and all(name in followups for name in peer))


def unprimed_requests(requests, session, block, grid):
    claim = f"session.own_block session={identity_tag(session)} blocks={block_tag(block)}"
    resize = f"block.method/resize block={block_tag(block)} grid={grid[0]}x{grid[1]}"
    source = [line for line in requests["A"] if line != "session.view"]
    return source == [claim, resize] and all(line == "session.view" for line in requests["B"])


def with_size_owner(view, tab, block, owner):
    expected = deepcopy(view)
    window, = (window for window in expected["windows"] if window["window_id"] == tab)
    pane, = (pane for layer in window["layers"] for pane in layer["blocks"] if pane["block_id"] == block)
    need(pane.get("owner") is None, "the inactive pane was already owned before the drag")
    pane["owner"] = owner
    expected["revision"] += 1
    return expected


def reorder_read_before_reply(audit):
    held = re.search(fr" (conn \d+ control) up holding the reply to session\.move_window for {REORDER_REPLY_MS} ms$",
                     audit, re.M)
    if not held:
        return False
    connection = held[1]
    before, delivered, _ = audit[held.end():].partition(f" {connection} down released the held reply ")
    return bool(delivered and re.search(fr" {connection} up request-name session\.view$", before, re.M))


def need(condition, what):
    if not condition:
        raise Failed(what)


def emit(**row):
    print(json.dumps(row), flush=True)


def rect_values(rect):
    return [rect.x, rect.y, rect.w, rect.h]


class DragLab(ManagedX11Lab, GuiLab):
    pass


class DragCheck(Smoke):
    def __init__(self, lab, args):
        super().__init__(lab, str(args.bin.resolve()), str(args.rex.resolve()),
                         backend=args.backend, api_revision=args.api_revision)
        self.args = args
        self.audits = {actor: lab.dir / "logs" / f"relay-{actor}.log" for actor in ("A", "B")}
        self.trace = lab.dir / "logs/gui-A.log"
        self.recording = False

    def start_display(self):
        dims = "x".join(map(str, SCREEN))
        if self.backend == "gnome":
            Gnome(self.lab).start(dims, private_system_bus=True)
        else:
            kit.x11_start(self.lab, None, dims)
        self.display = self.display_connection.enter_context(kit.backend(self.lab))
        if self.backend == "x11":
            self.display_connection.callback(self.display.release_held)
        self.gui_path = tailscale_fixture(self.lab.dir)

        for actor, audit in self.audits.items():
            sock = self.lab.dir / actor / "rex/server.sock"
            sock.parent.mkdir(parents=True)
            need(len(os.fsencode(sock)) < 108, "choose a shorter lab name or scratch path for the relay socket")
            config = sock.with_name("relay.json")
            config.write_text("{}\n")
            self.lab.spawn("relay-" + actor, [sys.executable, "-I", "-B", str(Path(kit.__file__).with_name("relay.py")),
                                              str(sock), str(self.lab.sock), str(config),
                                              "--audit-size-requests" if self.args.product else "--audit-requests"],
                           self.lab.env(), log=audit.name)
            wait_for(sock, 10, "private relay socket")

        self.cli(["new", PEER_SESSION, "-c", str(self.lab.home), "--", "/bin/sh", "-i"])
        self.peer, _ = self.launch("B", PEER_SESSION, "above", False)
        self.peer_session = next(s["session_id"] for s in self.sessions() if s["label"] == PEER_SESSION)
        # Leave room for the peer's minimum workspace size on GNOME.
        self.place_window(self.peer, 825, 95, 750, 550)
        env = self.lab.env(**kit.display_env(self.lab), GDK_BACKEND="wayland" if self.backend == "gnome" else "x11")
        gtk = self.lab.spawn("drag-gtk", [sys.executable, "-I", "-B", "-c", GTK_WINDOW], env)
        self.other = self.display.wait_for_window(OTHER_TITLE, gtk.pid)
        self.native(self.other)
        self.place_window(self.other, 1040, 690, 455, 290)

    def native(self, wid):
        if self.backend == "gnome":
            native = self.window_eval(wid, "w.get_client_type() === imports.gi.Meta.WindowClientType.WAYLAND")
            need(native, "the lab window did not use native Wayland")

    def launch(self, actor, session, layout, traced, terminal_trace=None):
        start_xfwm(self, SCREEN, emit)
        bounds = BoundsFile(self.lab.dir / f"bounds-{actor}")
        bounds.path.unlink(missing_ok=True)
        settings = {"toolbar_layout": layout, "sidebar_width": 320, "color_scheme": "light"}
        proc, wid = kit.gui_start(self.lab, self.binary, session, False, json.dumps(settings), False, "snappy",
                                  bounds=bounds.path, gui_path=self.gui_path, api_revision=self.api_revision,
                                  actor=actor, tab_drag_trace=traced, terminal_trace=terminal_trace)
        self.native(wid)
        if actor == "A":
            self.source_pid = proc.pid
        sid = next(s["session_id"] for s in self.sessions() if s["label"] == session)

        def attached():
            return any(c["info"]["name"] == "rex-gui" and sid in c.get("session_ids", [])
                       for c in self.clients())

        self.lab.wait(attached, 15, "GUI attached to the fixture session", proc)
        revisions = {rev for _, rev, _, pid, state in workspace_welcomes(self.audits[actor].read_text())
                     if pid == proc.pid and state == "fresh"}
        need(revisions == {self.args.revision}, f"expected r{self.args.revision}, saw {sorted(revisions)}")
        return wid, bounds

    def tab_window(self):
        if self.backend == "x11":
            windows = self.display.windows(pid=self.source_pid)
        else:
            windows = self.display.windows()
        matches = [wid for wid, title in windows if title and title.endswith(TAB_WINDOW)]
        need(len(matches) <= 1, "more than one tab window")
        return next(iter(matches), None)

    def close_tab_window(self, wid):
        if self.backend == "x11":
            self.display.request_window_close(wid)
        else:
            self.display.activate(wid)
            self.keys("alt+F4")
        self.wait_for("only the tab window to close", lambda: self.tab_window() is None and self.buffer(self.source))

    def window_eval(self, wid, expr):
        return self.display.result("let w = global.get_window_actors().map(a => a.meta_window)"
                                   f".find(w => w.get_id() === {wid}); JSON.stringify(w ? ({expr}) : null)")

    def place_window(self, wid, x, y, w, h):
        if self.backend == "x11":
            self.display.resize_window(wid, x, y, w, h)
        else:
            need(self.window_eval(wid, f"(w.move_resize_frame(true, {x}, {y}, {w}, {h}), true)"), "lab window absent")
        time.sleep(0.35)

    def set_window_state(self):
        state = self.args.window_state
        if state == "floating":
            return
        if self.args.xfwm:
            maximize_source(self)
            return
        self.display.activate(self.source)
        self.keys("super+Up" if state == "maximized" else "super+Left")
        self.wait_for(state + " source window", lambda: self.window_eval(
            self.source, "w.is_maximized()" if state == "maximized"
            else "w.maximized_vertically && !w.maximized_horizontally"))
        time.sleep(0.35)
        frame = self.frame(self.source)
        need(frame.y >= 2, "there must be room above the frame on the private display")
        need(frame.y == self.buffer(self.source).y, "expected no shadow inset on the top edge")

    def buffer(self, wid):
        if self.backend == "x11":
            return Rect(*self.display.window_place(wid), *self.display.window_size(wid))
        return Rect(*self.display.window_buffer_rect(wid))

    def frame(self, wid):
        if self.backend == "x11":
            rect = self.buffer(wid)
            return managed_frame(self.display, rect, wid) if self.args.xfwm else rect
        return Rect(*self.window_eval(wid, "[w.get_frame_rect().x, w.get_frame_rect().y,"
                                          "w.get_frame_rect().width, w.get_frame_rect().height]"))

    def snapshot(self):
        view = self.inspect()
        clients = {c["client_id"]: sorted(c.get("session_ids", [])) for c in self.clients()
                   if c["info"]["name"] == "rex-gui" and c["connection_state"] == "connected"}
        return ({s["session_id"] for s in self.sessions()}, clients,
                [tab["window_id"] for tab in view["windows"]], view.get("active_window_id"))

    def show_cached_tab(self, session, tab):
        self.surface = self.buffer(self.source)
        row = f"cached:{len(session)}:{session}:{tab}"
        self.bounds.wait_for(row)
        self.move(self.center(row))
        self.keys("click:1")
        self.bounds.wait_for("w:" + tab)

    def center(self, suffix):
        x, y = self.bounds.find(suffix=suffix)[1].center
        # The bounds file already applies the window's scale.
        return self.surface.x + x, self.surface.y + y

    def shot(self, lane, name):
        if self.args.shots:
            stem = f"{self.lab.name}-{lane}-{name}"
            shutil.copyfile(kit.shot(self.lab, stem), self.args.shots / f"{stem}.png")

    def move(self, target):
        self.keys(f"move:{target[0]},{target[1]}")

    def drag_motion(self, start, target, *, slow=False):
        distance = max(abs(b - a) for a, b in zip(start, target))
        steps = (distance + 3) // 4 if slow else 10 if self.recording else 1
        for step in range(1, steps):
            self.move(tuple(a + (b - a) * step // steps for a, b in zip(start, target)))
            time.sleep(0.04)
        self.move(target)
        if slow:
            time.sleep(0.04)

    # These gestures depend on backend internals to inject uninterrupted input and hide the source.
    def release(self):
        if self.backend == "gnome":
            self.display._button(1, False)
        else:
            self.keys("release:1")

    def quick_drag(self, point):
        x, y = point
        if self.backend == "x11":
            self.display._button(1, True)
            self.display.t.XTestFakeMotionEvent(self.display.dpy, -1, x, y, 0)
            self.display._button(1, False)
            self.display._flush()
        else:
            self.display.result("let t = imports.gi.GLib.get_monotonic_time();"
                                "let b = imports.gi.Clutter.ButtonState;"
                                "global._labPt.notify_button(t, 1, b.PRESSED);"
                                f"global._labPt.notify_absolute_motion(t + 1000, {x}, {y});"
                                "global._labPt.notify_button(t + 2000, 1, b.RELEASED); JSON.stringify(true)")

    def hide_source(self):
        if self.backend == "x11":
            from ctypes import c_ulong, c_void_p
            unmap = self.display.x.XUnmapWindow
            unmap.argtypes = [c_void_p, c_ulong]
            unmap(self.display.dpy, self.source)
            self.display._flush(0.3)
        else:
            need(self.window_eval(self.source, "(w.minimize(), true)"), "could not hide the source window")
            time.sleep(0.3)

    def drag(self, lane, case, start, neighbor, traced):
        x, y = start
        r = self.surface
        frame = self.frame(self.source)
        below = (x, r.y + r.h + 18)
        right = (r.x + r.w + 18, y)
        crossing = self.frame(self.peer if case in ("across-rex", "lost") else self.other)
        crossed = (max(crossing.center[0], r.x + r.w + 8), crossing.center[1])
        edge = (frame.x + frame.w + 2, y)
        if self.args.window_state != "floating":
            # The panel leaves room past the top, even on a maximized window.
            away = edge = (x, frame.y - 2)
        else:
            if case == "edge" and self.backend == "gnome":
                need(edge[0] < r.x + r.w, "the edge must be beyond the visible GNOME frame but within the surface")
            away = right if lane == "toolbar" else below
        target = {"below": below, "right": right, "edge": edge, "escape": away, "return": away,
                  "quick": away, "lost": crossed, "across-rex": crossed, "across-other": crossed,
                  "reorder": neighbor, "transfer": neighbor}[case]
        need(all(0 <= p < n for p, n in zip(target, SCREEN)), "drag target did not fit the private display")
        if case in ("across-rex", "across-other", "lost"):
            need(target[0] < crossing.x + crossing.w, f"the target window {crossing} is not clear of the source {r}")
        if case == "quick":
            self.quick_drag(target)
            return target
        released = False
        try:
            self.keys("press:1")
            if case in ("across-rex", "across-other", "lost"):
                self.move((r.x + r.w - 50, target[1]))
            if case == "return" and self.args.window_state != "floating":
                self.move((x, frame.y + 2))
            self.drag_motion(start, target, slow=case == "transfer")
            if case == "return":
                self.drag_motion(target, neighbor)
            elif case == "escape":
                self.keys("esc")
            elif case == "lost":
                self.display.activate(self.peer)
                self.hide_source()
            elif case == "reorder":
                # The quick-release control is separate from a drop in the painted lane.
                time.sleep(0.35)
            if case in ("across-rex", "across-other", "escape", "return", "edge"):
                if traced:
                    self.shot(lane, case + "-held")
                elif self.args.shots:
                    time.sleep(0.4)
            self.release()
            released = True
        finally:
            if not released:
                with suppress(Exception, SystemExit):
                    self.release()
        return target

    def requests(self, positions, *, details=False):
        pattern = r" control up request-name (.+)$" if details else r" control up request-name (\S+)(?: .*)?$"
        return {actor: re.findall(pattern, path.read_text()[positions[actor]:], re.M)
                for actor, path in self.audits.items()}

    def hold_reorder_reply(self, hold):
        # Give the notification-driven read the same head start in both modes.
        audit = self.audits["A"]
        offset = len(audit.read_text())
        change = {"method": "session.move_window", "ms": REORDER_REPLY_MS} if hold else None
        config = self.lab.dir / "A/rex/relay.json"
        config.write_text(json.dumps({"hold": change}))
        self.wait_for("the relay to load the reply delay", lambda: f"'hold': {change!r}" in audit.read_text()[offset:])

    def run_case(self, lane, case, tabs, traced):
        self.lab.check_interrupt()
        self.display.activate(self.source)
        self.surface = self.buffer(self.source)
        prefix = "pill:" if lane == "toolbar" else "w:"
        start = self.center(prefix + tabs[0])
        neighbor = start
        peer_tabs = None
        if case in ("return", "reorder", "transfer"):
            neighbor = self.center(prefix + tabs[1])
        if case == "transfer":
            start, neighbor = neighbor, self.center("s:" + self.peer_session)
            peer_tabs = self.peer_tabs()
        self.move(start)
        self.move(start)
        if traced and case == "return":
            self.shot(lane, "before-return")
        before = self.snapshot()
        if case == "reorder":
            self.hold_reorder_reply(True)
        pos = {actor: len(path.read_text()) for actor, path in self.audits.items()}
        trace_pos = self.trace.stat().st_size
        target = self.drag(lane, case, start, neighbor, traced)
        if case == "reorder":
            def delayed_reply():
                audit = self.audits["A"].read_text()[pos["A"]:]
                return audit if " down released the held reply " in audit else None

            audit = self.wait_for("the held reorder reply to be released", delayed_reply)
            need(reorder_read_before_reply(audit), "the view notification did not cause a read before the delayed reorder reply")
            self.hold_reorder_reply(False)
        time.sleep(0.6)
        if case == "transfer":
            self.bounds.wait_for("w:" + tabs[1])
        after = self.snapshot()
        requests = self.requests(pos)
        reordered = [tabs[1], tabs[0], tabs[2]]
        transferred = [tabs[0], tabs[2]]
        expected_before = {"transfer": reordered, "lost": transferred if lane == "sidebar" else reordered}.get(case, tabs)
        expected_after = {"reorder": reordered, "transfer": transferred}.get(case, expected_before)
        same_sessions, same_clients = before[0] == after[0], before[1] == after[1]
        same_selection = before[3] == after[3] == tabs[0]
        clients_ok = same_clients
        if peer_tabs is not None:
            source = self.inspect()["session_id"]
            expected_clients = {client: [self.peer_session] if source in sessions else sessions
                                for client, sessions in before[1].items()}
            clients_ok = self.wait_for("the transfer to switch attachments", lambda: self.snapshot()[1] == expected_clients)
        state_ok = (same_sessions and clients_ok and same_selection and len(after[1]) == 2
                    and before[2] == expected_before and after[2] == expected_after)
        if peer_tabs is not None:
            target = self.json(["session", "inspect", PEER_SESSION])
            state_ok &= (target["active_window_id"] == tabs[1]
                         and [tab["window_id"] for tab in target["windows"]] == [*peer_tabs, tabs[1]])
        request_names = [name for names in requests.values() for name in names]
        moves = request_names.count("session.move_window")
        transfers = request_names.count("session.transfer_window")
        outside_case = case not in ("reorder", "transfer", "escape", "return", "lost")
        requests_ok = (moves == (case == "reorder") and transfers == (case == "transfer")
                       and (case in ("reorder", "transfer") or not request_names
                            or (outside_case and product_requests(requests))))
        case_result = {"requests": requests, "server_state_as_expected": state_ok,
                       "sessions_unchanged": same_sessions, "clients_unchanged": same_clients,
                       "selection_unchanged": same_selection, "attached_gui_clients": len(after[1]),
                       "order_before": [tabs.index(tab) for tab in before[2]],
                       "order_after": [tabs.index(tab) for tab in after[2]]}
        if case == "reorder":
            case_result["reorder_read_before_reply"] = True
        with self.trace.open() as log:
            log.seek(trace_pos)
            events = read_trace(log.read())
        if traced:
            need(events and events[0]["event"] == "press-" + lane, "no tab press trace; use a terminal-bench build")
            need(len({e["gesture"] for e in events}) == 1 and
                 [e["sequence"] for e in events] == sorted({e["sequence"] for e in events}),
                 "expected one ordered gesture")
            if self.backend == "x11":
                need(events[0]["scale"] == X11_SCALE, "the X11 test did not use the requested scale")
            if case == "return" and self.args.window_state != "floating":
                inner_top = [start[0] - self.surface.x, self.frame(self.source).y + 2 - self.surface.y]
                need(any(e["event"] == "motion" and e["surface"] == events[0]["surface"] and e["button"] == "Left"
                         and geometry(e) and all(abs(p * e["scale"] - want) <= 1.5
                                                for p, want in zip(e["position"], inner_top, strict=True))
                         and e["outside"] is False for e in events),
                     "the motion two pixels inside the managed top edge was not reported as inside")
                case_result["inner_top_reported_inside"] = True
            proof = classify(events, self.backend)
            blocked = proof["source_releases"] != 1 or proof["position"] is None
            case_result.update(trace=events, proof=proof, blocked=blocked,
                               target_relative_to_buffer=[target[0] - self.surface.x, target[1] - self.surface.y])
            if self.backend == "gnome" and case == "edge":
                frame = self.frame(self.source)
                case_result["frame_in_buffer"] = [frame.x - self.surface.x, frame.y - self.surface.y, frame.w, frame.h]
            self.shot(lane, case + "-after")
        else:
            need(not events, "the untraced run produced trace events")
        emit(phase="gesture", backend=self.backend, revision=self.args.revision, window_state=self.args.window_state,
             lane=lane, case=case, traced=traced, **case_result)
        need(state_ok and requests_ok, f"unexpected server state or requests after {lane} {case}")
        if wid := self.tab_window():
            # Keep the trace runs comparable with binaries that act on the drop
            # and those that only recognize it. Restore outside the measured gesture.
            self.close_tab_window(wid)
            time.sleep(0.6)
        if case == "transfer":
            self.show_cached_tab(self.inspect()["session_id"], tabs[0])
        return case_result

    def peer_tabs(self):
        return [tab["window_id"] for tab in self.json(["session", "inspect", PEER_SESSION])["windows"]]

    def cases(self, lane):
        floating = self.args.window_state == "floating"
        return (*(CASES if floating else MANAGED_CASES),
                *(("transfer",) if lane == "sidebar" else ()),
                *(("lost",) if floating else ()))

    def lane(self, lane, traced):
        self.SESSION = f"Drag {lane.title()} {'B' if traced else 'A'}"
        self.cli(["new", self.SESSION, "-c", str(self.lab.home), "--", "/bin/sh", "-i"])
        # Keep two draggable tabs in the source after testing a transfer.
        self.cli(["window", "new", "-s", self.SESSION])
        self.cli(["window", "new", "-s", self.SESSION])
        tabs = self.wait_tabs(3)
        for tab, label in zip(tabs, ("Alpha", "Beta", "Gamma")):
            self.cli(["window", "rename", "-s", self.SESSION, tab, label])
        self.cli(["window", "focus", "-s", self.SESSION, tabs[0]])
        self.wait_active(tabs[0])
        self.source, self.bounds = self.launch("A", self.SESSION, "above" if lane == "toolbar" else "left", traced)
        try:
            self.place_window(self.source, 90, 90, 840, 670)
            self.set_window_state()
            self.display.activate(self.source)
            self.surface = self.buffer(self.source)
            self.move(self.surface.center)
            self.keys("click")
            time.sleep(0.8)
            results = {case: self.run_case(lane, case, tabs, traced) for case in self.cases(lane)}
        finally:
            self.lab.stop("gui-A")
        # Previous fixtures would push the next lane below the sidebar viewport.
        self.cli(["session", "kill", self.SESSION])
        return results

    def run(self):
        self.start_display()
        unchanged, observed = True, True
        for lane in ("toolbar", "sidebar"):
            traced = self.lane(lane, True)
            baseline = self.lane(lane, False)
            for case in self.cases(lane):
                result = traced[case]
                expected = {"return": "returned-release", "escape": "escape-outside", "lost": "lost-grab",
                            "reorder": "inside-release", "transfer": "inside-release"}.get(case, "outside-release")
                # Asynchronous view and size follow-ups can vary with paint timing.
                ignore = (TRANSFER_FOLLOWUPS | TRANSFER_SWITCH if case == "transfer" else
                          LOCAL_WINDOW_FOLLOWUPS if expected == "outside-release" else ())
                equal = compare_requests(baseline[case]["requests"], result["requests"], ignore=ignore)
                unchanged &= equal
                outcome = result["proof"]["outcome"]
                outcome_ok = outcome == expected or (case == "lost" and outcome == "cancelled-with-release")
                observed &= outcome_ok and (not result["blocked"] or case == "lost")
                emit(phase="comparison", backend=self.backend, revision=self.args.revision,
                     window_state=self.args.window_state, lane=lane, case=case,
                     requests_unchanged=equal, outcome_as_expected=outcome_ok, blocked=result["blocked"])
        return 0 if unchanged and observed else 1


class ProductDrag(DragCheck):
    def view(self, sid):
        result = self.observer.call("session.view", session_id=sid)
        return result.get("view", result)

    def resources(self):
        inventory = self.observer.call("session.list")["sessions"]
        sessions = sorted((s["session_id"], s["label"]) for s in inventory)
        clients = {c["client_id"] for c in self.observer.call("client.list")["clients"]
                   if c["connection_state"] == "connected"}
        attachments = {
            sid: {c["client_id"] for c in self.observer.call("session.list_clients", session_id=sid)["clients"] or []
                  if c["connection_state"] == "connected"}
            for sid, _ in sessions
        }
        streams = {conn for conn, kind in self.streams.read().items() if kind == "data"}
        return sessions, clients, attachments, streams, self.streams.opened["data"]

    def assert_unchanged(self, before, resources, step):
        after = self.view(self.sid)
        changed = sorted(key for key in before.keys() | after.keys() if before.get(key) != after.get(key))
        need(not changed, f"{step} changed the peer view: {changed}, revisions {before['revision']} → {after['revision']}")
        need(self.resources() == resources, f"{step} changed the clients, attachments or streams")

    def mark(self, tab, surface):
        fixture = self.fixtures[tab]
        start = time.monotonic_ns()
        sample = fixture.sample(time.monotonic() + 8, self.lab.check_interrupt, action="paint")
        need(sample.counts == (0, 0, 0), "the drag sent terminal input")
        windows = self.wait_for("fresh PTY marker to paint", lambda: marker_windows(self.events, fixture.paint_token, start))
        need(windows == {surface}, "a PTY marker painted in the wrong window")
        return sample.grid

    def observe_maximized_source(self, observations, step):
        frame = self.frame(self.source)
        flags = source_maximization(self)
        snapshot = {"frame": rect_values(frame), "flags": flags}
        observations[step] = snapshot
        need(frame == self.work_area and all(flags.values()) and snapshot == observations["before_press"],
             f"Main did not retain its maximized frame and flags at {step}: {observations}")

    def placement_request(self, start, end):
        positions = re.findall(r"^(\d+) tab-drop-placement (true|false)$", self.paint.read_text(), re.M)
        requests = [value for when, value in positions if start <= int(when) <= end]
        need(requests == ["true" if self.backend == "x11" else "false"],
             f"wrong number or kind of placement requests: {requests}")
        return {}

    def placement(self, wid, target, tab_bounds, prefix):
        if self.args.xfwm:
            need(self.display.property(self.display.root(), "_NET_WORKAREA")[:4]
                 == [self.work_area.x, self.work_area.y, self.work_area.w, self.work_area.h],
                 "the reserved panel work area changed")
            self.wait_for("tab window's reachable title strip", lambda: reachable_title(self.frame(wid), self.work_area))
        placed = self.buffer(wid)
        initial = self.surface
        if self.backend == "x11" and not self.args.xfwm:
            x, y = target
            # Bare Xvfb does not advertise client-side shadows.
            want_x = min(max(x - placed.w / 2, 0), SCREEN[0] - placed.w)
            want_y = min(max(y - 18 * X11_SCALE, 0), SCREEN[1] - placed.h)
            need(abs(placed.x - want_x) <= 4 and abs(placed.y - want_y) <= 4,
                 f"X11 did not place the tab near the drop: {placed} vs {(want_x, want_y)}")
            need(abs(placed.w - initial.w) <= 2 and abs(placed.h - initial.h) <= 2,
                 "X11 did not preserve the source size")
        frame = self.frame(wid)
        need(abs(frame.w - initial.w) <= 64 and abs(frame.h - initial.h) <= 64,
             "the tab window did not ask for a size close to the source")
        info = {"initial_bounds": rect_values(placed), "visible_frame": rect_values(frame)}
        if self.args.xfwm:
            ids = [f"{prefix}:{name}" for name in ("restore", "min", "max", "close")]
            controls = tab_bounds.wait("all managed tab window controls", lambda state:
                                       {key: state[key] for key in ids} if all(key in state for key in ids) else None)
            hit_rects = {}
            for key, button in controls.items():
                hit = Rect(placed.x + button.x, placed.y + button.y, button.w, button.h)
                need(contained(hit, self.work_area) and contained(hit, frame),
                     f"managed tab window control {key} has an unusable hit rectangle: {hit}")
                hit_rects[key] = rect_values(hit)
            info["control_hit_rects"] = hit_rects
        else:
            tab_bounds.wait_for(prefix + ":restore")
            for key, button in tab_bounds.read().items():
                if key.startswith(prefix + ":"):
                    x, y = placed.x + button.center[0], placed.y + button.center[1]
                    need(0 <= x < SCREEN[0] and 0 <= y < SCREEN[1], "a tab window control is outside the screen")
        return info

    def move_to_control(self, target):
        self.move(target)
        if self.backend == "gnome":
            # Verify that GNOME's virtual input reached the intended chip; a
            # newly created device can first land in the overview's hot corner.
            for _ in range(3):
                if self.display.result("JSON.stringify(global.get_pointer().slice(0, 2))") == list(target):
                    break
                self.move((target[0] + 1, target[1]))
                self.move(target)
            else:
                raise Failed("the GNOME pointer did not reach the control")
        time.sleep(0.15)

    def product_case(self, layout, case, tab, neighbor=None, *, existing=None, capture=None, unprimed=None,
                     slot=None):
        lane = "sidebar" if layout in ("left", "right") else "toolbar"
        self.display.activate(self.source)
        self.surface = self.buffer(self.source)
        prefix = "w:" if lane == "sidebar" else "pill:"
        start = self.center(prefix + tab)
        self.move_to_control(start)
        before, resources = self.view(self.sid), self.resources()
        revisions = [before["revision"]]
        expected = None
        if case == "reorder":
            expected = "session.move_window"
        elif case == "transfer":
            expected = "session.transfer_window"
            destination = self.view(self.peer_session)
        pos = {actor: len(path.read_text()) for actor, path in self.audits.items()}
        if capture:
            self.shot(layout, "before-drag")
        maximized = {} if self.args.xfwm and self.args.window_state == "maximized" else None
        if maximized is not None:
            self.observe_maximized_source(maximized, "before_press")
        paint_start, trace_pos = time.monotonic_ns(), self.trace.stat().st_size
        target = self.drag(lane, case, start, neighbor or start, False)
        time.sleep(0.35)
        opens = case not in ("escape", "return", "lost", "transfer", "reorder")
        with self.trace.open() as log:
            log.seek(trace_pos)
            events = read_trace(log.read())
        proof = classify(events, self.backend)
        want = {"escape": "escape-outside", "return": "returned-release", "lost": "lost-grab",
                "transfer": "inside-release", "reorder": "inside-release"}.get(case, "outside-release")
        need(proof["outcome"] == want,
             f"{layout} {case} from {start} to {target} (source {self.surface}): unexpected gesture: {events}")
        info = {"gesture": proof["outcome"]}
        if maximized is not None:
            info["maximized_source"] = maximized
        if opens:
            wid = self.wait_for("outside release to open a tab window", self.tab_window)
            self.native(wid)
            if maximized is not None:
                self.observe_maximized_source(maximized, "after_open")
            surface = self.wait_for("presenter stage to paint", lambda: next((wid for ts, role, wid, detail in
                read_frames(self.paint.read_text()) if ts >= paint_start and role == "presenter" and detail == "ready"), None))
            info.update(self.placement_request(paint_start, time.monotonic_ns()))
            tab_bounds = BoundsFile(self.bounds.path, window=surface)
            prefix = f"presenter:{surface}"
            info.update(self.placement(wid, target, tab_bounds, prefix), release=list(target))
            if before["active_window_id"] == tab:
                self.bounds.wait_for("presented-close-tab")
            restore = "tab-restore:" + tab
            self.bounds.wait_for(restore)
            if capture:
                self.shot(layout, "after-release")
            info["presenter_grid"] = list(self.mark(tab, surface))
            if before["active_window_id"] != tab:
                info["main_grid"] = list(self.mark(before["active_window_id"], self.main_surface))
            if unprimed:
                owner, block = unprimed
                need(before["active_window_id"] != tab, "the unprimed case must drag an inactive tab")
                after = self.view(self.sid)
                revisions.append(after["revision"])
                expected_view = with_size_owner(before, tab, block, owner)
                need(after == expected_view, "the unprimed drop changed more than the pane's size owner and revision")
                need(self.resources() == resources, "the unprimed drop changed clients, attachments or streams")
                before = expected_view
            else:
                self.assert_unchanged(before, resources, "opening the tab")
            if existing:
                # Keep the source's chips reachable without moving the pointer on its behalf.
                self.place_window(wid, 840, 530, 730, 490)
                self.check_existing(case, tab, existing, wid)
            source_frame = self.frame(self.source) if maximized is None else None
            # The unprimed audit must not count resizes made to uncover the chip.
            close_to_restore = unprimed or self.args.window_state != "floating"
            if not close_to_restore:
                self.place_window(wid, 840, 530, 730, 490)
            self.display.activate(self.source)
            self.surface = self.buffer(self.source)
            if capture:
                self.shot(layout, "dimmed-tab")
            if maximized is not None:
                self.observe_maximized_source(maximized, "before_restore")
            restore_start = time.monotonic_ns()
            if close_to_restore:
                self.close_tab_window(wid)
            else:
                self.move_to_control(self.center(restore))
                self.keys("click:1")
                self.wait_for("chip Restore to close the tab window", lambda: self.tab_window() is None)
            self.bounds.wait_gone(restore)
            self.wait_for("Main to admit the restored stage", lambda: any(
                int(stamp) >= restore_start for stamp in re.findall(
                    fr"^(\d+) post-restore-admitted {self.main_surface}$", self.paint.read_text(), re.M)))
            if maximized is not None:
                self.observe_maximized_source(maximized, "after_restore")
            else:
                self.wait_for("Main to keep its frame on Restore", lambda: self.frame(self.source) == source_frame)
        elif case == "lost":
            time.sleep(0.45)
            need(self.tab_window() is None, "a lost release opened a tab window")
        elif expected:
            order = [item["window_id"] for item in before["windows"]]
            order.remove(tab)
            if case == "reorder":
                order.insert(0, tab)
            self.wait_for("the inside drop to change the tab order", lambda:
                          [item["window_id"] for item in self.view(self.sid)["windows"]] == order)
            if case == "transfer":
                landed = [item["window_id"] for item in destination["windows"]]
                landed.insert(len(landed) if slot is None else slot, tab)
                self.wait_for("transfer to the session label or slot", lambda: [item["window_id"] for item in
                              self.view(self.peer_session)["windows"]] == landed)
                info["slot"] = slot
        else:
            time.sleep(0.45)
            need(self.tab_window() is None, "a cancelled drag opened a tab window")
            if maximized is not None:
                self.observe_maximized_source(maximized, "after_cancel")
        if case == "transfer":
            self.bounds.wait_for("w:" + tab)
            self.wait_for("the moved tab to be active", lambda: self.view(self.peer_session)["active_window_id"] == tab)
        if not expected:
            self.assert_unchanged(before, resources, "drag and restore")
        requests = self.requests(pos, details=bool(unprimed))
        if unprimed:
            need(unprimed_requests(requests, self.sid, block, info["presenter_grid"]),
                 f"expected only one claim and one matching PTY resize on the dragged pane plus reads: {requests}")
            info["view_revisions"] = revisions
        else:
            need(product_requests(requests, expected), f"unexpected requests after {layout} {case}: {requests}")
        emit(phase="product", backend=self.backend, revision=self.args.revision, window_state=self.args.window_state,
             layout=layout, case=case, status="pass", opened=opens, revision_unchanged=not (expected or unprimed),
             placement=("managed-x11" if self.args.xfwm else
                        "x11-root" if self.backend == "x11" else "compositor") if opens else None,
             clients=len(resources[1]), attachments=len(resources[2][self.sid]), streams=len(resources[3]),
             requests=requests, **info)
        if case == "transfer":
            self.show_cached_tab(self.sid, before["active_window_id"])

    def slot_drops(self, layout, tab, before):
        """Drop at the top, middle and end of the peer's rows, putting the tab back each time."""
        if len(self.peer_tabs()) < 2:
            self.cli(["window", "new", "-s", PEER_SESSION])
            self.wait_for("a second peer tab", lambda: len(self.peer_tabs()) == 2)
            time.sleep(0.6)
        peers = self.peer_tabs()
        for slot, row, part in ((0, 0, 0.25), (1, 1, 0.25), (len(peers), -1, 0.75)):
            self.surface = self.buffer(self.source)
            rect = self.bounds.wait_for(f"cached:{len(self.peer_session)}:{self.peer_session}:{peers[row]}")
            target = self.surface.x + rect.center[0], self.surface.y + rect.y + int(rect.h * part)
            self.product_case(layout, "transfer", tab, target, slot=slot)
            sample = self.fixtures[tab].sample(time.monotonic() + 8, self.lab.check_interrupt)
            need(sample.counts == (0, 0, 0), "the slot drop sent terminal input")
            self.bounds.wait_gone("w:" + tab)
            self.observer.call("session.transfer_window", session_id=self.peer_session, window_id=tab,
                               to_session_id=self.sid, before_window_id=before, focus=False)
            self.bounds.wait_for("w:" + tab)
            time.sleep(0.6)

    def hidden_drops(self, layout, tab, before):
        """Move the same running tab from hidden to hidden, then into the shown session."""
        def terminal_state(session, pane):
            process = self.observer.call("block.method", session_id=session, block_id=pane, method="process", args={})
            return process["child"]["pid"], self.cli(["capture", "-s", session, "-b", pane, "--trim"])

        label = "Lab Transit"
        self.cli(["new", label, "-c", str(self.lab.home), "--", "/bin/sh", "-i"])
        transit = next(s["session_id"] for s in self.sessions() if s["label"] == label)
        self.observer.call("session.attach", session_id=transit)
        try:
            for source, destination, anchor in ((self.peer_session, transit, None), (transit, self.sid, before)):
                self.surface = self.buffer(self.source)
                if anchor is None:
                    target = self.center("s:" + destination)
                else:
                    rect = self.bounds.wait_for("w:" + anchor)
                    target = self.surface.x + rect.center[0], self.surface.y + rect.y + rect.h // 4
                start = self.center(f"cached:{len(source)}:{source}:{tab}")
                self.move_to_control(start)
                attached = self.resources()[2][source]
                origin = View.read(self.observer, source)
                active = {sid: self.view(sid)["active_window_id"] for sid in (source, destination, self.sid)}
                order = [row["window_id"] for row in self.view(destination)["windows"]]
                order.insert(len(order) if anchor is None else order.index(anchor), tab)
                fixture = self.fixtures[tab]
                sample = fixture.sample(time.monotonic() + 8, self.lab.check_interrupt)
                (pane,) = origin.panes[tab]
                pid, output = terminal_state(source, pane)
                need(pid > 0 and output.strip(), "missing process or output before the hidden drop")
                positions = {actor: len(path.read_text()) for actor, path in self.audits.items()}
                self.drag("sidebar", "transfer", start, target, False)
                self.wait_for("the hidden tab to land", lambda:
                              [row["window_id"] for row in self.view(destination)["windows"]] == order)
                self.wait_for("the temporary attachment to go away", lambda: self.resources()[2][source] == attached)
                self.bounds.wait_gone(f"cached:{len(source)}:{source}:{tab}")
                self.bounds.wait_for("w:" + tab)
                self.wait_for("the hidden move to select the moved tab", lambda:
                              self.view(destination)["active_window_id"] == tab)
                need(all(self.view(sid)["active_window_id"] == wid for sid, wid in active.items() if sid != destination),
                     "the drop changed another session's active tab")
                landed = View.read(self.observer, destination)
                need(landed.panes[tab] == origin.panes[tab], "the drop changed the moved tab's panes")
                need(terminal_state(destination, pane) == (pid, output), "the drop changed the pane's process or output")
                after = fixture.sample(time.monotonic() + 8, self.lab.check_interrupt)
                need(after.counts == sample.counts == (0, 0, 0), "the hidden drop sent terminal input")
                requests = self.requests(positions)
                source_requests = requests["A"]
                mutations = [name for name in source_requests if name not in TRANSFER_FOLLOWUPS | LOCAL_WINDOW_FOLLOWUPS]
                need(mutations[:4] == ["session.attach", "session.transfer_window", "session.detach", "session.focus_window"]
                     and all(name in TRANSFER_SWITCH - {"session.focus_window"} for name in mutations[4:]),
                     f"unexpected hidden drop requests: {requests}")
                emit(phase="product", backend=self.backend, revision=self.args.revision, layout=layout,
                     case="hidden-to-hidden" if anchor is None else "hidden-to-shown", status="pass", requests=requests)
                if destination != self.sid:
                    self.show_cached_tab(self.sid, active[self.sid])
        finally:
            self.observer.call("session.destroy", session_id=transit)

    def check_existing(self, case, tab, other, wid):
        lane = "sidebar" if self.layout in ("left", "right") else "toolbar"
        prefix = "w:" if lane == "sidebar" else "pill:"
        for name, candidate in (("already-out", tab), ("second-tab-refused", other)):
            self.bounds.wait_gone("toast")
            self.bounds.wait_gone("tab-window-refusal-toast")
            self.display.activate(self.source)
            self.surface = self.buffer(self.source)
            start = self.center(prefix + candidate)
            self.move_to_control(start)
            observer = self.x11_activation_observer(wid) if name == "already-out" and self.backend == "x11" else None
            offset = self.trace.stat().st_size
            self.drag(lane, case, start, start, False)
            time.sleep(0.4)
            def log_since_drag():
                with self.trace.open() as log:
                    log.seek(offset)
                    return log.read()

            events = read_trace(log_since_drag())
            need(classify(events, self.backend)["outcome"] == "outside-release", f"{name}: {events}")
            need(self.tab_window() == wid, "dropping with an open tab replaced the window")
            result = {}
            if name == "already-out":
                if observer:
                    self.wait_for("the X11 window activation request", observer)
                else:
                    self.wait_for("the Wayland activation request", lambda:
                                  re.search(r"xdg_activation_v1#\d+\.activate\(", log_since_drag()))
                    result["compositor_granted_focus"] = self.window_eval(wid, "w === global.display.focus_window")
            else:
                self.bounds.wait_for("tab-window-refusal-toast")
            emit(phase="product", backend=self.backend, revision=self.args.revision, layout=self.layout,
                 case=name, status="pass", **result)

    def x11_activation_observer(self, wid):
        # Bare Xvfb has no WM to honor _NET_ACTIVE_WINDOW. Observe the request
        # on the private root rather than giving the tab window focus ourselves.
        import ctypes
        from xtest import DISPLAY, XEvent, XID
        x, d = self.display.x, self.display.dpy
        x.XSelectInput.argtypes = [DISPLAY, XID, ctypes.c_long]
        x.XCheckTypedEvent.argtypes = [DISPLAY, ctypes.c_int, ctypes.POINTER(XEvent)]
        x.XSelectInput(d, x.XDefaultRootWindow(d), 1 << 19)  # SubstructureNotifyMask
        atom = x.XInternAtom(d, b"_NET_ACTIVE_WINDOW", False)
        event = XEvent()

        def requested():
            while x.XCheckTypedEvent(d, 33, ctypes.byref(event)):
                if event.client.window == wid and event.client.message_type == atom:
                    return True
            return False

        requested()  # Discard requests made before the new drag.
        return requested

    def record_clip(self, tab, neighbor):
        clip = self.lab.dir / "drag-out.mp4"
        progress = self.lab.dir / "record-progress"
        env = self.lab.env(**kit.display_env(self.lab))
        child = self.lab.spawn("record", ["ffmpeg", "-loglevel", "error", "-nostdin", "-progress", str(progress),
            "-f", "x11grab", "-framerate", "15", "-video_size", "x".join(map(str, SCREEN)), "-i", env["DISPLAY"],
            "-t", "10", "-an", "-c:v", "libx264", "-threads", "2", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
            str(clip)], env)
        self.lab.wait(lambda: progress.exists() and "frame=" in progress.read_text(), 10, "recording to start", child)
        self.recording = True
        try:
            self.product_case("above", "return", tab, neighbor)
            self.product_case("above", "below", tab)
        finally:
            self.recording = False
        need(child.wait(timeout=15) == 0, "drag recording did not finish")
        self.lab.forget("record", child.pid)
        shutil.copyfile(clip, self.args.shots / f"{self.lab.name}-drag-out-and-back.mp4")

    def product_lane(self, layout):
        self.layout = layout
        self.SESSION = "Lab Tabs"
        labels = {"only": ("Alpha",), "unprimed": ("Alpha", "Beta")}.get(layout, ("Alpha", "Beta", "Gamma"))
        epoch = secrets.token_hex(12)
        fixtures = [Fixture(self.lab.dir, str(index), epoch) for index in range(1, len(labels) + 1)]
        created = self.observer.call("session.create", label=self.SESSION, initial_windows=[
            {"window_label": label, "layout": fixture.layout(self.lab.home)} for label, fixture in zip(labels, fixtures)
        ])
        self.sid = created["session_id"]
        tabs = [row["window_id"] for row in created["initial_windows"]]
        alpha, *others = tabs
        self.fixtures = dict(zip(tabs, fixtures, strict=True))
        self.observer.call("session.attach", session_id=self.sid)
        self.observer.call("session.focus_window", session_id=self.sid, window_id=alpha)
        self.paint = self.lab.dir / f"{layout}-paint.log"
        self.paint.touch()
        self.events = Events(self.paint)
        self.streams = RelayConnections(self.audits["A"])
        # The compositor may refuse activation even when the app asks. Only
        # this fixture needs to observe the protocol, and its raw log stays in the lab.
        debug = os.environ.get("WAYLAND_DEBUG")
        if self.backend == "gnome" and layout == "above" and self.args.window_state == "floating":
            os.environ["WAYLAND_DEBUG"] = "client"
        try:
            self.source, self.bounds = self.launch("A", self.SESSION, "above" if layout in ("only", "unprimed") else layout,
                                                   True, self.paint)
        finally:
            if debug is None:
                os.environ.pop("WAYLAND_DEBUG", None)
            else:
                os.environ["WAYLAND_DEBUG"] = debug
        try:
            self.place_window(self.source, 90, 90, 840, 670)
            self.set_window_state()
            self.main_surface = self.wait_for("Main to paint", lambda: next((wid for _, role, wid, _ in
                read_frames(self.paint.read_text()) if role == "workspace"), None))
            self.wait_for("one stream per tab before any drop",
                          lambda: list(self.streams.read().values()).count("data") == len(tabs))
            (owner,) = [c["client_id"] for c in self.observer.call("session.list_clients", session_id=self.sid)["clients"]
                        if c["info"]["name"] == "rex-gui" and c["connection_state"] == "connected"]
            if layout == "unprimed":
                alpha_block, beta_block = map(single_block, created["initial_windows"])
                self.wait_for("the workspace to size the initial tab",
                              lambda: View.read(self.observer, self.sid).owners[alpha_block] == owner)
                self.mark(alpha, self.main_surface)
                time.sleep(0.6)
                self.product_case(layout, "below", others[0], unprimed=(owner, beta_block))
            else:
                self.primed_lane(layout, tabs, owner)
        finally:
            self.lab.stop("gui-A")
        self.observer.call("session.destroy", session_id=self.sid)

    def prime_tabs(self, tabs, owner):
        # Finish on the initial tab with every pane already sized by Main.
        for tab in [*tabs[1:], tabs[0]]:
            if self.view(self.sid)["active_window_id"] != tab:
                self.keys(f"ctrl+shift+{tabs.index(tab) + 1}")
            self.wait_for("fixture tab to be active", lambda: self.view(self.sid)["active_window_id"] == tab)
            self.mark(tab, self.main_surface)
        self.wait_for("the workspace to own all panes",
                      lambda: set(View.read(self.observer, self.sid).owners.values()) == {owner})
        time.sleep(0.6)

    def primed_lane(self, layout, tabs, owner):
        self.prime_tabs(tabs, owner)
        alpha, *others = tabs
        if layout == "only":
            self.product_case(layout, "below", alpha)
        elif self.args.window_state != "floating":
            for case in ("edge", "return", "escape"):
                self.surface = self.buffer(self.source)
                self.product_case(layout, case, others[0], self.center("pill:" + alpha))
        else:
            prefix = "w:" if layout in ("left", "right") else "pill:"
            beta = others[0]
            if self.args.clip and layout == "above":
                self.surface = self.buffer(self.source)
                self.record_clip(beta, self.center(prefix + alpha))
            for case in ("below", "right", "edge", "return", "escape", "across-other"):
                self.surface = self.buffer(self.source)
                self.product_case(layout, case, beta, self.center(prefix + alpha),
                                  existing=alpha if case == "below" and layout == "above" else None,
                                  capture=case == "below" and layout in ("above", "left"))
            self.product_case(layout, "below", alpha)
            self.surface = self.buffer(self.source)
            self.product_case(layout, "reorder", beta, self.center(prefix + alpha))
            if layout in ("left", "right"):
                self.slot_drops(layout, beta, alpha)
                self.surface = self.buffer(self.source)
                self.product_case(layout, "transfer", beta, self.center("s:" + self.peer_session))
                self.hidden_drops(layout, beta, alpha)
            if self.backend == "x11" and layout == "above":
                self.product_case(layout, "lost", beta)

    def run(self):
        self.start_display()
        if self.backend == "gnome":
            # Keep the private shell's activation banner from covering the chip's Restore button.
            self.display.result("Main.messageTray.bannerBlocked = true; JSON.stringify(true)")
        with ControlPeer(self.lab.sock, self.args.revision, "tab-drag",
                         expected_pid=self.lab.children["server"].pid, check_interrupt=self.lab.check_interrupt) as peer:
            self.observer = peer
            peer.call("session.attach", session_id=self.peer_session)
            layouts = self.args.layout or (("above",) if self.args.window_state != "floating" else PRODUCT_LAYOUTS)
            for layout in layouts:
                self.product_lane(layout)
        return 0


def validate_fixture_args(parser, args):
    validate_xfwm_args(parser, args)
    if args.clip and (not args.shots or not args.product or args.backend != "x11"
                      or args.window_state != "floating" or (args.layout and "above" not in args.layout)):
        parser.error("a clip needs the floating X11 above-layout product case and --shots")
    if args.layout and (not args.product or (args.window_state != "floating" and args.layout != ["above"])):
        parser.error("layout selection is for the product case; non-floating windows use above")
    if args.backend == "x11" and args.window_state != "floating" and not args.xfwm:
        parser.error("maximized windows require GNOME or --xfwm; tiled windows require GNOME")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("name")
    p.add_argument("--bin", required=True, type=Path)
    p.add_argument("--rex", required=True, type=Path)
    p.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    p.add_argument("--product", action="store_true", help="qualify drag-to-open instead of tracing release delivery")
    p.add_argument("--layout", choices=PRODUCT_LAYOUTS, action="append", help="limit the product run to a layout")
    p.add_argument("--window-state", choices=("floating", "maximized", "tiled"), default="floating",
                   help="test managed states with GNOME, or maximized X11 with --xfwm")
    p.add_argument("--xfwm", type=Path, help="private Xfwm executable for managed X11 with a synthetic panel strut")
    p.add_argument("--revision", required=True, type=kit.api_revision, help="expected GUI revision")
    p.add_argument("--api-revision", type=kit.api_revision, help="optional GUI revision cap")
    p.add_argument("--shots", type=Path, help="save screenshots in this existing directory outside the lab")
    p.add_argument("--clip", action="store_true", help="also save a silent X11 product clip in --shots")
    args = p.parse_args()
    validate_fixture_args(p, args)
    if not args.bin.is_file() or not os.access(args.bin, os.X_OK):
        p.error("use a built rex-gui binary")
    if not args.rex.is_file() or not os.access(args.rex, os.X_OK) or is_installed_rex(args.rex):
        p.error("use a separate Rex server fixture")
    lab = DragLab(args.name)
    if args.shots and (not args.shots.is_dir() or args.shots.resolve().is_relative_to(lab.dir)):
        p.error("put screenshots in an existing directory outside the lab")
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    if args.backend == "x11":
        os.environ["GPUI_X11_SCALE_FACTOR"] = str(X11_SCALE)
    check = (ProductDrag if args.product else DragCheck)(lab, args)
    if args.product:
        emit(phase="binary", backend=args.backend, revision=args.revision, sha256=digest(args.bin))
    with private_x11_backend(bool(args.xfwm)), fresh_lab(lab, args.rex), check.display_connection:
        status = check.run()
    emit(phase="teardown", processes_remaining=0)
    return status


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (Failed, ProbeFailure, BenchError, ValueError) as error:
        sys.exit(f"FAIL {error}")
