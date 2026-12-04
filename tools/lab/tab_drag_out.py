#!/usr/bin/env -S python3 -I -B
"""Compare tab drags with and without the lab trace on a private display."""

import argparse
from contextlib import suppress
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
from core import is_installed_rex, wait_for
from gnome import Gnome
from ownership_audit import workspace_welcomes
from ownership_gui import GuiLab, fresh_lab
from ownership_probe import ProbeFailure
from smoke import BoundsFile, Failed, Rect, Smoke, tailscale_fixture
from terminal_bench import BenchError

SCREEN = (1600, 1050)
X11_SCALE = 1.25
CASES = ("below", "right", "across-rex", "across-other", "edge", "quick", "escape", "return", "lost")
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
            and min(event["size"]) > 0)


def outside(event):
    if not geometry(event):
        return None
    return any(not 0 <= p < n for p, n in zip(event["position"], event["size"]))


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
                went_out |= outside(e) is True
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


def compare_requests(baseline, traced):
    return baseline == traced and all("unknown" not in name.split("/") for names in traced.values() for name in names)


def need(condition, what):
    if not condition:
        raise Failed(what)


def emit(**row):
    print(json.dumps(row), flush=True)


class DragCheck(Smoke):
    def __init__(self, lab, args):
        super().__init__(lab, str(args.bin.resolve()), str(args.rex.resolve()),
                         backend=args.backend, api_revision=args.api_revision)
        self.args = args
        self.audits = {actor: lab.dir / "logs" / f"relay-{actor}.log" for actor in ("A", "B")}
        self.relay_controls = {actor: lab.dir / actor / "rex/relay.json" for actor in self.audits}
        self.trace = lab.dir / "logs/gui-A.log"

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
            config = self.relay_controls[actor]
            config.write_text("{}\n")
            self.lab.spawn("relay-" + actor, [sys.executable, "-I", "-B", str(Path(kit.__file__).with_name("relay.py")),
                                              str(sock), str(self.lab.sock), str(config), "--audit-requests"],
                           self.lab.env(), log=audit.name)
            wait_for(sock, 10, "private relay socket")

        self.cli(["new", "Rex Lab Peer", "-c", str(self.lab.home), "--", "/bin/sh", "-i"])
        self.peer, _ = self.launch("B", "Rex Lab Peer", "above", False)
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

    def launch(self, actor, session, layout, traced):
        bounds = BoundsFile(self.lab.dir / f"bounds-{actor}")
        bounds.path.unlink(missing_ok=True)
        settings = {"toolbar_layout": layout, "sidebar_width": 320, "color_scheme": "light"}
        proc, wid = kit.gui_start(self.lab, self.binary, session, False, json.dumps(settings), False, "snappy",
                                  bounds=bounds.path, gui_path=self.gui_path, api_revision=self.api_revision,
                                  actor=actor, tab_drag_trace=traced)
        self.native(wid)
        sid = next(s["session_id"] for s in self.sessions() if s["label"] == session)

        def attached():
            return any(c["info"]["name"] == "rex-gui" and sid in c.get("session_ids", [])
                       for c in self.clients())

        self.lab.wait(attached, 15, "GUI attached to the fixture session", proc)
        revisions = {rev for _, rev, _, pid, state in workspace_welcomes(self.audits[actor].read_text())
                     if pid == proc.pid and state == "fresh"}
        need(revisions == {self.args.revision}, f"expected r{self.args.revision}, saw {sorted(revisions)}")
        return wid, bounds

    def window_eval(self, wid, expr):
        return self.display.result("let w = global.get_window_actors().map(a => a.meta_window)"
                                   f".find(w => w.get_id() === {wid}); JSON.stringify(w ? ({expr}) : null)")

    def place_window(self, wid, x, y, w, h):
        if self.backend == "x11":
            self.display.resize_window(wid, x, y, w, h)
        else:
            need(self.window_eval(wid, f"(w.move_resize_frame(true, {x}, {y}, {w}, {h}), true)"), "lab window absent")
        time.sleep(0.35)

    def buffer(self, wid):
        if self.backend == "x11":
            return Rect(*self.display.window_place(wid), *self.display.window_size(wid))
        return Rect(*self.display.window_buffer_rect(wid))

    def frame(self, wid):
        if self.backend == "x11":
            return self.buffer(wid)
        return Rect(*self.window_eval(wid, "[w.get_frame_rect().x, w.get_frame_rect().y,"
                                          "w.get_frame_rect().width, w.get_frame_rect().height]"))

    def snapshot(self):
        view = self.inspect()
        clients = {c["client_id"]: sorted(c.get("session_ids", [])) for c in self.clients()
                   if c["info"]["name"] == "rex-gui" and c["connection_state"] == "connected"}
        return ({s["session_id"] for s in self.sessions()}, clients,
                [tab["window_id"] for tab in view["windows"]], view.get("active_window_id"))

    def tab_center(self, lane, tab):
        suffix = ("pill:" if lane == "toolbar" else "w:") + tab
        x, y = self.bounds.find(suffix=suffix)[1].center
        # The bounds file already applies the window's scale.
        return self.surface.x + x, self.surface.y + y

    def shot(self, lane, name):
        if self.args.shots:
            stem = f"{self.lab.name}-{lane}-{name}"
            shutil.copyfile(kit.shot(self.lab, stem), self.args.shots / f"{stem}.png")

    def move(self, target):
        self.keys(f"move:{target[0]},{target[1]}")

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
        if case == "edge" and self.backend == "gnome":
            need(edge[0] < r.x + r.w, "the edge must be beyond the visible GNOME frame but within the surface")
        away = right if lane == "toolbar" else below
        target = {"below": below, "right": right, "edge": edge, "escape": away, "return": away,
                  "quick": away, "lost": crossed, "across-rex": crossed, "across-other": crossed}[case]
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
            self.move(target)
            if case == "return":
                self.move(neighbor)
            elif case == "escape":
                self.keys("esc")
            elif case == "lost":
                self.display.activate(self.peer)
                self.hide_source()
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

    def requests(self, positions):
        return {actor: re.findall(r" control up request-name (\S+)$", path.read_text()[positions[actor]:], re.M)
                for actor, path in self.audits.items()}

    def hold_reorder_reply(self, hold):
        # A view notification can race the reorder reply. Give the normal
        # notification-driven read the same head start in both modes.
        audit = self.audits["A"]
        offset = len(audit.read_text())
        change = {"method": "session.move_window", "ms": 500} if hold else None
        self.relay_controls["A"].write_text(json.dumps({"hold": change}))
        self.wait_for("the relay to load the reply delay", lambda: f"'hold': {change!r}" in audit.read_text()[offset:])

    def run_case(self, lane, case, tabs, traced):
        self.lab.check_interrupt()
        self.display.activate(self.source)
        self.surface = self.buffer(self.source)
        start, neighbor = [self.tab_center(lane, tab) for tab in tabs]
        self.move(start)
        self.move(start)
        if traced and case == CASES[0]:
            self.shot(lane, "before")
        if case == "return":
            self.hold_reorder_reply(True)
        before = self.snapshot()
        pos = {actor: len(path.read_text()) for actor, path in self.audits.items()}
        trace_pos = self.trace.stat().st_size
        target = self.drag(lane, case, start, neighbor, traced)
        time.sleep(0.85 if case == "return" else 0.6)
        after = self.snapshot()
        requests = self.requests(pos)
        if case == "return":
            segment = self.audits["A"].read_text()[pos["A"]:]
            before_reply, released, _ = segment.partition("released the held reply")
            need(released and "holding the reply to session.move_window for 500 ms" in before_reply
                 and "control up request-name session.view" in before_reply,
                 "the view notification did not cause a read before the delayed reorder reply")
            self.hold_reorder_reply(False)
        expected_before = tabs[::-1] if case == "lost" else tabs
        expected_after = tabs[::-1] if case in ("return", "lost") else tabs
        same_sessions, same_clients = before[0] == after[0], before[1] == after[1]
        same_selection = before[3] == after[3] == tabs[0]
        state_ok = (same_sessions and same_clients and same_selection and len(after[1]) == 2
                    and before[2] == expected_before and after[2] == expected_after)
        moves = sum(names.count("session.move_window") for names in requests.values())
        case_result = {"requests": requests, "reorder_reply_delayed": case == "return", "server_state_as_expected": state_ok,
                       "sessions_unchanged": same_sessions, "clients_unchanged": same_clients,
                       "selection_unchanged": same_selection, "attached_gui_clients": len(after[1]),
                       "order_before": [tabs.index(tab) for tab in before[2]],
                       "order_after": [tabs.index(tab) for tab in after[2]]}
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
            proof = classify(events, self.backend)
            blocked = proof["source_releases"] != 1 or proof["position"] is None
            case_result.update(trace=events, proof=proof, blocked=blocked,
                               target_relative_to_buffer=[target[0] - self.surface.x, target[1] - self.surface.y])
            if self.backend == "gnome" and case == "edge":
                frame = self.frame(self.source)
                case_result["frame_right_in_buffer"] = frame.x + frame.w - self.surface.x
            self.shot(lane, case + "-after")
        else:
            need(not events, "the untraced run produced trace events")
        emit(phase="gesture", backend=self.backend, revision=self.args.revision,
             lane=lane, case=case, traced=traced, **case_result)
        need(state_ok and moves == (1 if case == "return" else 0), f"unexpected server state after {lane} {case}")
        return case_result

    def lane(self, lane, traced):
        self.SESSION = f"Drag {lane.title()} {'B' if traced else 'A'}"
        self.cli(["new", self.SESSION, "-c", str(self.lab.home), "--", "/bin/sh", "-i"])
        self.cli(["window", "new", "-s", self.SESSION])
        tabs = self.wait_tabs(2)
        for tab, label in zip(tabs, ("Alpha", "Beta")):
            self.cli(["window", "rename", "-s", self.SESSION, tab, label])
        self.cli(["window", "focus", "-s", self.SESSION, tabs[0]])
        self.wait_active(tabs[0])
        self.source, self.bounds = self.launch("A", self.SESSION, "above" if lane == "toolbar" else "left", traced)
        try:
            self.place_window(self.source, 90, 90, 840, 670)
            self.display.activate(self.source)
            self.surface = self.buffer(self.source)
            self.move((self.surface.x + self.surface.w // 2, self.surface.y + self.surface.h // 2))
            self.keys("click")
            time.sleep(0.8)
            return {case: self.run_case(lane, case, tabs, traced) for case in CASES}
        finally:
            self.lab.stop("gui-A")

    def run(self):
        self.start_display()
        unchanged, observed = True, True
        for lane in ("toolbar", "sidebar"):
            traced = self.lane(lane, True)
            baseline = self.lane(lane, False)
            for case in CASES:
                result = traced[case]
                equal = compare_requests(baseline[case]["requests"], result["requests"])
                unchanged &= equal
                expected = {"return": "returned-release", "escape": "escape-outside",
                            "lost": "lost-grab", "edge": "inside-release" if self.backend == "gnome"
                            else "outside-release"}.get(case, "outside-release")
                outcome = result["proof"]["outcome"]
                outcome_ok = outcome == expected or (case == "lost" and outcome == "cancelled-with-release")
                observed &= outcome_ok and (not result["blocked"] or case == "lost")
                emit(phase="comparison", backend=self.backend, revision=self.args.revision, lane=lane, case=case,
                     requests_unchanged=equal, outcome_as_expected=outcome_ok, blocked=result["blocked"])
        return 0 if unchanged and observed else 1


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("name")
    p.add_argument("--bin", required=True, type=Path)
    p.add_argument("--rex", required=True, type=Path)
    p.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    p.add_argument("--revision", required=True, type=kit.api_revision, help="expected GUI revision")
    p.add_argument("--api-revision", type=kit.api_revision, help="optional GUI revision cap")
    p.add_argument("--shots", type=Path, help="save screenshots in this existing directory outside the lab")
    args = p.parse_args()
    if not args.bin.is_file() or not os.access(args.bin, os.X_OK):
        p.error("use a built rex-gui binary")
    if not args.rex.is_file() or not os.access(args.rex, os.X_OK) or is_installed_rex(args.rex):
        p.error("use a separate Rex server fixture")
    lab = GuiLab(args.name)
    if args.shots and (not args.shots.is_dir() or args.shots.resolve().is_relative_to(lab.dir)):
        p.error("put screenshots in an existing directory outside the lab")
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    if args.backend == "x11":
        os.environ["GPUI_X11_SCALE_FACTOR"] = str(X11_SCALE)
    check = DragCheck(lab, args)
    with fresh_lab(lab, args.rex), check.display_connection:
        status = check.run()
    emit(phase="teardown", processes_remaining=0)
    return status


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (Failed, ProbeFailure, BenchError, ValueError) as error:
        sys.exit(f"FAIL {error}")
