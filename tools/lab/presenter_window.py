#!/usr/bin/env -S python3 -I -B
"""Check live presenter output, window lifetime, input and shelf restore in isolated labs."""

import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import select
import shlex
import shutil
import signal
import subprocess
import sys
import time
import tty

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from addressed_key_probe import Fixture as ByteFixture, KITTY_QUERY, PRESS, RELEASE
from core import wait_for
from desktop_activation import Trial
from gnome import Gnome
from ownership_audit import identity_tag, workspace_welcomes
from ownership_fixture import Fixture, POLL, publish, read_record
from ownership_gui import GuiLab, fresh_lab
from ownership_probe import ControlPeer, ProbeFailure, dedicated_server, require, single_block, View
from retention_soak import RelayConnections
from smoke import BoundsFile, Failed
from xtest import INT, XID
from terminal_bench import BenchError, Events

WAIT = 20
OPEN, RESTORE, OPEN_LAYER = "ctrl+shift+F8", "ctrl+shift+F9", "ctrl+shift+F10"
LABELS = ("Lab Alpha", "Lab Beta")
MINIMUM = (460, 96)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def emit(case, **facts):
    print(json.dumps({"case": case, **facts}), flush=True)


def read_frames(text):
    """A GPUI paint ID is process-local and is not a compositor window ID."""
    return [(int(ts), role, int(window), state or None) for ts, role, window, state in re.findall(
        r"^(\d+) (workspace|presenter)-frame (\d+)(?: (ready|reconnecting))?$", text, re.M)]


def palette_frames(paints, start, end, main, presenter):
    frames = [(role, wid) for at, role, wid, _ in paints if start <= at < end]
    return {"main": frames.count(("workspace", main)), "presenter": frames.count(("presenter", presenter)),
            "presenter_stage": frames.count(("workspace", presenter))}


def marker_windows(events, token, start):
    events.read()
    trace_token = f"RXBENCH{token:08d}".encode()
    paints = [stamp for stamp in events.marker_history.get(trace_token, ()) if stamp >= start]
    require(all(stamp in events.workspace_frames for stamp in paints), "a marker has no paint window ID")
    return {events.workspace_frames[stamp] for stamp in paints}


def compare(baseline, presented):
    require(baseline.keys() == presented.keys(), "the two runs did not reach the same checkpoints")
    for case in baseline:
        require(baseline[case] == presented[case], f"{case}: one-window baseline {baseline[case]} != {presented[case]}")


def raised_windows(stack, cover, group):
    return group.intersection(stack[stack.index(cover) + 1:]) if cover in stack else set()


class PresenterLab(Trial):
    request_audit = "--audit-ownership"

    def __init__(self, lab, args, enabled, stack):
        super().__init__(lab, args)
        self.enabled = enabled
        self.stack = stack
        self.samples = {}
        self.relay_generation = 0
        self.launches = 0
        self.baseline_streams = None
        self.ranking_peer = None
        self.restarted = False
        self.grid_probe = 0
        self.relay_socket = lab.dir / "route/server.sock"
        self.relay_socket.parent.mkdir(mode=0o700)
        # A socket override makes a launch explicit. Give bare launches a private local endpoint instead.
        self.env.update(REX_RUNTIME_DIR=str(self.relay_socket.parent), REX_LAB_PRESENTER=str(int(enabled)),
                        REX_LAB_PRESENTER_INACTIVE=str(int(enabled and args.case == "commands")),
                        REX_GUI_MOTION="snappy")
        for key in ("REX_GUI_TAP_LOG", "REX_TAB_DRAG_TRACE", "REX_GUI_OPEN_LOG"):
            self.env.pop(key, None)
        self.profile = lab.dir / "state/rex-gui"
        self.presenter = None

    def wait(self, test, what, *, running=True):
        return self.lab.wait(test, WAIT, what, getattr(self, "child", None) if running else None)

    def relay_up(self):
        self.relay_generation += 1
        log = f"relay-{self.relay_generation}.log"
        self.audit = self.lab.dir / "logs" / log
        self.streams = RelayConnections(self.audit)
        self.relay_socket.unlink(missing_ok=True)
        control = self.lab.dir / "relay.json"
        control.write_text("{}\n")
        self.relay = self.lab.spawn("relay", [sys.executable, "-I", "-B", str(Path(kit.__file__).with_name("relay.py")),
                                    str(self.relay_socket), str(self.lab.sock), str(control), self.request_audit],
                                    self.lab.env(), log=log)
        wait_for(self.relay_socket, WAIT, "presenter relay listener")

    def server_peer(self):
        self.peer = self.stack.enter_context(ControlPeer(self.lab.sock, self.args.revision, "presenter",
            expected_pid=self.lab.children["server"].pid, check_interrupt=self.lab.check_interrupt))

    def fixtures(self):
        self.fixtures_by_name, self.sessions, self.blocks = {}, {}, {}
        for index, label in enumerate(LABELS, 1):
            fixture = Fixture(self.lab.dir, str(index), secrets.token_hex(12))
            windows = [{"window_label": label, "layout": fixture.layout(self.lab.home)}]
            if self.args.chrome and index == 1:
                spare = Fixture(self.lab.dir, "3", secrets.token_hex(12))
                windows.append({"window_label": "Lab Spare", "layout": spare.layout(self.lab.home)})
            result = self.peer.call("session.create", label=label, initial_windows=windows)
            tab, *other = result["initial_windows"]
            if other:
                self.tab, self.spare = tab["window_id"], other[0]["window_id"]
            self.fixtures_by_name[label] = fixture
            self.sessions[label] = result["session_id"]
            self.blocks[label] = single_block(tab)
        self.observe_sessions()
        if self.args.chrome:
            self.peer.call("session.focus_window", session_id=self.sessions[LABELS[0]], window_id=self.tab)

    def observe_sessions(self):
        for session in self.sessions.values():
            self.peer.call("session.attach", session_id=session)

    def workspace_start(self, label=None):
        self.launches += 1
        self.bounds = BoundsFile(self.lab.dir / f"bounds-{self.launches}")
        self.trace = self.lab.dir / f"paint-{self.launches}"
        self.trace.touch()
        self.events = Events(self.trace)
        self.child = self.spawn("gui", *([label] if label else []), env=dict(
            self.env, REX_GUI_BOUNDS=str(self.bounds.path), REX_TERM_BENCH_LOG=str(self.trace)))
        self.workspace = self.window(self.child.pid)
        self.focus(self.workspace)
        self.native(self.workspace)
        self.presenter = None

    def wid_eval(self, wid, expr):
        return self.display.result("let w = global.get_window_actors().map(a => a.meta_window)"
                                   f".find(w => w.get_id() === {wid}); JSON.stringify(w ? ({expr}) : null)")

    def native(self, wid):
        if self.wayland:
            require(self.wid_eval(wid, "w.get_client_type() === imports.gi.Meta.WindowClientType.WAYLAND"),
                    "the compositor did not report native Wayland")

    def workspace_ready(self, label, handshake="fresh", *, previous=None, blank=False):
        session = self.sessions[label]
        rows = self.wait(lambda: self.attached(session), "one direct workspace attachment")
        (identity,) = rows
        welcomes = self.wait(lambda: [r for r in workspace_welcomes(self.audit.read_text())
                                       if r[2:4] == (identity_tag(identity), self.child.pid)], "workspace WELCOME")
        require({r[1] for r in welcomes} == {self.args.revision} and welcomes[-1][4] == handshake,
                f"expected a {handshake} r{self.args.revision} WELCOME")
        if previous is not None:
            require((identity == previous) == (handshake == "resumed"), "connection identity did not match WELCOME")
        self.identity = identity
        self.stage_sample(label, blank)
        emit("welcome", mode=self.mode, handshake=handshake, revision=welcomes[-1][1])

    def attached(self, session):
        return {r["client_id"] for r in self.peer.call("session.list_clients", session_id=session)["clients"] or []
                if r["info"]["name"] == "rex-gui" and r["connection_state"] == "connected"}

    @property
    def mode(self):
        return "presenter" if self.enabled else "baseline"

    def gui_clients(self):
        return {r["client_id"]: r["connection_state"] for r in self.peer.call("client.list")["clients"] or []
                if r["info"]["name"] == "rex-gui"}

    def stage_sample(self, label, blank=False):
        header = "pane-split-right:" + self.blocks[label]
        if not blank:
            self.bounds.wait_for(header)
            result = self.paint(label)
            self.workspace_paint_id = result[1]
            return result
        self.bounds.wait("blank stage without terminal controls", lambda b: "presented-close-tab" in b and header not in b)
        start = time.monotonic_ns()
        fixture = self.fixtures_by_name[label]
        sample = fixture.sample(time.monotonic() + WAIT, self.lab.check_interrupt, action="paint")
        time.sleep(0.3)
        require(sample.counts == (0, 0, 0), "the chrome controls sent bytes to the terminal")
        require(self.workspace_paint_id not in marker_windows(self.events, fixture.paint_token, start),
                "the blank stage painted a PTY marker")
        return sample.grid, self.workspace_paint_id

    def paint(self, label):
        if self.restarted:
            # Session Restore reopens the pane with a shell rather than the original fixture program.
            self.wait(lambda: list(self.streams.read().values()).count("data") == 1, "restored terminal stream")
            self.wait(lambda: "lab$" in self.lab.rex("capture", "-s", label, "--trim"), "restored shell prompt")
            self.grid_probe += 1
            token = 99000000 + self.grid_probe
            self.focus(self.workspace)
            start = time.monotonic_ns()
            self.display.run([f"text:printf 'LABGRID{self.grid_probe} '; stty size; printf 'RXBEN''CH{token}\\n'", "enter"])

            def shell_grid():
                captured = self.lab.rex("capture", "-s", label, "--trim")
                if match := re.search(rf"(?m)^LABGRID{self.grid_probe} (\d+)\s+(\d+)$", captured):
                    rows, columns = map(int, match.groups())
                    return columns, rows
            grid = self.wait(shell_grid, "restored shell's PTY grid")
        else:
            start = time.monotonic_ns()
            fixture = self.fixtures_by_name[label]
            sample = fixture.sample(time.monotonic() + WAIT, self.lab.check_interrupt, action="paint")
            require(sample.counts == (0, 0, 0), "the presenter controls sent bytes to the terminal")
            grid, token = sample.grid, fixture.paint_token
        (painted,) = self.wait(lambda: self.events.painted_after([token], start), "PTY marker painted")
        wing = self.events.workspace_frames.get(painted)
        require(wing is not None, "terminal paint did not belong to the workspace")
        return grid, wing

    def stable_grid(self, label):
        previous, since = None, 0

        def settled():
            nonlocal previous, since
            fixture = self.fixtures_by_name[label]
            grid = fixture.sample(time.monotonic() + WAIT, self.lab.check_interrupt).grid
            if grid != previous:
                previous, since = grid, time.monotonic()
            return time.monotonic() - since > 0.5

        self.wait(settled, "workspace PTY to settle after resize")

    def checkpoint(self, case, label=None, *, count=1, relay=True):
        self.wait(lambda: list(self.gui_clients().values()).count("connected") == count,
                  "expected connected GUI client count", running=count > 0)
        clients = self.gui_clients()
        if self.ranking_peer in clients:
            require(clients.pop(self.ranking_peer) == "lost", "the ranking peer still has a live client")
        expected = {key: {self.identity} if key == label else set() for key in self.sessions}
        self.wait(lambda: {key: self.attached(session) for key, session in self.sessions.items()} == expected,
                  "expected direct GUI attachments", running=count > 0)
        snap = {"clients": sorted(clients.values()), "attachments": {key: len(ids) for key, ids in expected.items()}}
        want_streams = int(label is not None)
        if relay:
            self.wait(lambda: list(self.streams.read().values()).count("data") == want_streams,
                      "expected live server-facing terminal streams", running=count > 0)
        snap["streams"] = want_streams
        if label:
            grid, gpui_id = self.stage_sample(label, bool(self.presenter))
            self.wait(lambda: View.read(self.peer, self.sessions[label]).owners == {self.blocks[label]: self.identity},
                      "the active workspace to own the PTY")
            snap.update(grid=list(grid), owner="workspace")
        else:
            gpui_id = None
        self.samples[case] = snap
        emit(case, mode=self.mode, status="pass", resources=snap,
             workspace={"desktop": self.workspace, "paint": gpui_id} if label else None,
             presenter={"desktop": self.presenter, "paint": self.surface} if self.presenter else None)
        if case == "initial":
            self.baseline_streams = self.streams.opened["data"]
        elif case in {"open", "duplicate", "minimum", "restore", "key-restore", "title-close", "warm-relaunch"}:
            require(self.streams.opened["data"] == self.baseline_streams, "an extra terminal stream was opened")

    def read_presenter(self, after, state):
        rows = [win for ts, role, win, detail in read_frames(self.trace.read_text())
                if ts >= after and role == "presenter" and detail == state]
        require(len(set(rows)) <= 1, "unexpected second presenter painted")
        return rows[-1] if rows else None

    def open(self, chord=OPEN):
        if not self.enabled:
            require(not self.window_of_presenter(), "a baseline window opened a presenter")
            return
        after = time.monotonic_ns()
        old = self.presenter
        self.focus(self.workspace)
        if self.wayland:
            # Keep the press current while xdg-activation asks the compositor for a token.
            self.display.run(["keydown:Control_L", "keydown:Shift_L", "keydown:" + chord.split("+")[-1]])
        else:
            self.display.run([chord])
        try:
            self.presenter = self.wait(self.window_of_presenter, "presenter to map")
            self.native(self.presenter)
            if old:
                require(self.presenter == old, "opening the same tab replaced its native presenter")
            else:
                self.surface = self.wait(lambda: self.read_presenter(after, "ready"), "presenter paint ID")
            self.wait_open_focus()
        finally:
            if self.wayland:
                self.display.run(["keyup:" + chord.split("+")[-1], "keyup:Shift_L", "keyup:Control_L"])

    def wait_open_focus(self):
        self.wait(lambda: self.focused() == self.presenter, "the presenter to receive focus")

    def window_of_presenter(self):
        windows = [row[0] for row in self.windows() if row[1] == self.child.pid and row[2].startswith("Presenter — ")]
        require(len(windows) <= 1, "more than one presenter in the shell trial")
        return windows[0] if windows else None

    def retired(self):
        self.wait(lambda: not self.window_of_presenter(), "presenter to retire", running=False)
        self.presenter = None

    def rect(self, wid):
        if self.wayland:
            return self.display.window_buffer_rect(wid)
        return (*self.display.window_place(wid), *self.display.window_size(wid))

    def move_resize(self, wid, x, y, width, height):
        if self.wayland:
            require(self.wid_eval(wid, f"(w.move_resize_frame(true, {x}, {y}, {width}, {height}), true)"),
                    "missing Wayland window to resize")
        else:
            self.display.resize_window(wid, x, y, width, height)

    def click(self, wid, name):
        target = self.bounds.wait_for(name)
        x, y, width, height = self.rect(wid)
        tx, ty = target.center
        require(0 < tx < width and 0 < ty < height, f"{name}: the control is outside the window")
        move = f"move:{x + tx},{y + ty}"
        self.display.run([move, "sleep:.1", move, "sleep:.12", "press:1", "sleep:.18", "release:1"])

    def minimum(self):
        if not self.enabled:
            return
        wid = self.presenter
        independent = (self.wid_eval(wid, "w.get_transient_for() === null") if self.wayland else
                       "not found" in self.xprop("-id", hex(wid), "WM_TRANSIENT_FOR"))
        require(independent, "presenter must be an independent desktop window")
        expected_width, expected_height = MINIMUM
        if not self.wayland:
            hints = self.xprop("-id", hex(wid), "WM_NORMAL_HINTS")
            expected_width, expected_height = (n + 40 for n in MINIMUM)
            require(f"minimum size: {expected_width} by {expected_height}" in hints, "missing X11 shadow allowance")
        after = time.monotonic_ns()
        self.move_resize(wid, 810, 100, 40, 40)
        size = (lambda: self.wid_eval(wid, "[w.get_frame_rect().width,w.get_frame_rect().height]")) if self.wayland else (
            lambda: self.display.window_size(wid))
        self.wait(lambda: tuple(size()) == (expected_width, expected_height), "window manager to enforce presenter minimum")
        self.wait(lambda: self.read_presenter(after, "ready"), "minimum-size presenter paint")
        bounds = self.bounds.read()
        buttons = [name for name in bounds if name.startswith(f"presenter:{self.surface}:")]
        workspace_controls = {"min", "max", "close"} & bounds.keys()
        presenter_controls = {name.rsplit(":", 1)[-1] for name in buttons}
        require("close" in workspace_controls and presenter_controls == workspace_controls | {"restore"},
                f"presenter and workspace controls differ at the minimum: {presenter_controls}, {workspace_controls}")
        if not self.wayland:
            require("min" in presenter_controls, "X11 presenter is missing minimize")
        _, _, width, height = self.rect(wid)
        for name in buttons:
            r = bounds[name]
            require(0 <= r.x < r.x + r.w <= width and 0 <= r.y < r.y + r.h <= height,
                    "minimum-size frame clipped a presenter control")
        emit("minimum-geometry", mode=self.mode, status="pass", frame=list(size()), controls=sorted(buttons),
             independent=independent, screenshot_rects=[self.rect(self.workspace), self.rect(wid)])
        self.capture("presenter")

    def stacking(self):
        if self.wayland:
            return self.display.result("JSON.stringify(global.display.sort_windows_by_stacking("
                "global.get_window_actors().map(a => a.meta_window)).map(w => w.get_id()))")
        return [int(value, 16) for value in re.findall(r"0x[0-9a-f]+", self.xprop("-root", "_NET_CLIENT_LIST_STACKING"))]

    def warm_relaunch(self):
        # Identify the workspace advertisement before opening a competing workspace.
        (source,) = self.lab.run.glob("rex-act1-*/w-*")
        alt = self.spawn("ranking-peer", "-S", kit.endpoint(self.lab, False), LABELS[1])
        other = self.window(alt.pid)
        (other_source,) = self.wait(lambda: list(set(self.lab.run.glob("rex-act1-*/w-*")) - {source}), "peer advertisement")
        self.focus(other)
        self.wait(lambda: other_source.stat().st_mtime_ns > source.stat().st_mtime_ns, "peer to rank first")
        self.focus(self.presenter or self.workspace)
        self.wait(lambda: source.stat().st_mtime_ns > other_source.stat().st_mtime_ns, "focus to rank the first workspace")
        self.wait(lambda: list(self.gui_clients().values()).count("connected") == 2, "competing workspace client")
        before = self.gui_clients()
        (ranking_peer,) = [identity for identity, state in before.items()
                           if identity != self.identity and state == "connected"]
        self.clean_exit("warm-in-front", self.spawn("warm-in-front"))
        require(self.gui_clients() == before, "front relaunch added a client")
        self.launch_button()
        cover = self.fixture
        self.focus(cover)
        group = {self.workspace} | ({self.presenter} if self.presenter else set())

        def covered():
            stack = self.stacking()
            return cover in stack and group <= set(stack[:stack.index(cover)])

        self.wait(covered, "launcher to stack above the workspace group")
        if self.wayland:
            # A Wayland client cannot raise a background toplevel without a legitimate launch context.
            self.display.tap("F8")
            receipt = self.wait(lambda: self.receipt.is_file() and "exit=" in (s := self.receipt.read_text()) and s,
                                "desktop launch handoff")
            require("token=present" in receipt and "exit=0" in receipt, "GNOME launcher did not deliver activation")
        else:
            self.clean_exit("warm", self.spawn("warm"))
        self.wait(lambda: self.focused() in group, "workspace group to be focused")

        def above_cover():
            return raised_windows(self.stacking(), cover, group)

        if self.wayland and self.presenter:
            # The launch token can activate the workspace, not a second independent surface.
            self.wait(lambda: self.workspace in above_cover(), "workspace to rise above the launcher")
            settled = time.monotonic() + 2
            while (raised := above_cover()) != group and time.monotonic() < settled:
                time.sleep(0.1)
        else:
            self.wait(lambda: above_cover() == group, "workspace group to rise above the launcher")
            raised = group
        require(self.gui_clients() == before and len(list(self.lab.run.glob("rex-act1-*/w-*"))) == 2,
                "relaunch added a client or another activation advertisement")
        self.close(other)
        self.clean_exit("ranking-peer", alt)
        self.ranking_peer = ranking_peer
        emit("group-activation", status="pass" if raised == group else "compositor-limited", mode=self.mode,
             workspace=self.workspace, presenter=self.presenter, raised=sorted(raised), new_clients=0)

    def reconnect(self, case, *, fresh=False):
        old = self.identity
        after = time.monotonic_ns()
        self.lab.reap("relay")
        self.relay_socket.unlink(missing_ok=True)
        if self.enabled:
            require(self.wait(lambda: self.read_presenter(after, "reconnecting"), "suspended presenter frame") == self.surface,
                    "a different presenter painted during suspension")
            require(self.window_of_presenter() == self.presenter, "the presenter closed instead of suspending")
        self.checkpoint(case + "-suspended", count=0, relay=False)
        if fresh:
            self.lab.reap("server")
            kit._server_start(self.lab, str(self.args.rex), restore=True)
            self.server_peer()
            self.observe_sessions()
            self.restarted = True
        resumed_after = time.monotonic_ns()
        self.relay_up()
        self.workspace_ready(LABELS[0], "fresh" if fresh else "resumed", previous=old,
                             blank=self.enabled and not fresh)
        if self.enabled:
            if fresh:
                self.retired()
            else:
                require(self.wait(lambda: self.read_presenter(resumed_after, "ready"), "resumed presenter frame") == self.surface,
                        "the resumed paint did not come from the suspended window")
                require(self.window_of_presenter() == self.presenter, "resume replaced the presenter")

    def saved(self):
        saved = {}
        for path in self.profile.glob("*.json"):
            # Workspace focus can change the geometry writer's lease and attention bookkeeping.
            if path.name == "attention.json":
                continue
            record = json.loads(path.read_bytes())
            if path.name == "workspace-window.json":
                record.pop("owner", None)
            saved[path.name] = record
        return saved

    def capture(self, name):
        with ExitStack() as stack:
            if self.wayland:
                # A critical startup banner need not expire. Hide banners only on the private shell
                # while capturing, and wait for the tray to be invisible rather than for it to empty.
                blocked = self.display.result("let tray = Main.messageTray; let blocked = !!tray._bannerBlocked; "
                                              "tray.bannerBlocked = true; JSON.stringify(blocked)")
                if not blocked:
                    stack.callback(self.display.result, "Main.messageTray.bannerBlocked = false; JSON.stringify(true)")
                self.wait(lambda: self.display.result("JSON.stringify(!Main.messageTray.visible)"),
                          "GNOME notification banner to hide")
            shutil.copyfile(kit.shot(self.lab, name, deadline=time.monotonic() + WAIT), self.args.out / f"{name}.png")

    def start_clip(self):
        clip, progress = self.lab.dir / "presenter-clip.mp4", self.lab.dir / "record-progress"
        child = self.lab.spawn("record", ["ffmpeg", "-loglevel", "error", "-nostdin", "-progress",
            str(progress), "-f", "x11grab", "-framerate", "15", "-video_size", "1440x900",
            "-i", self.env["DISPLAY"], "-t", "5", "-an", "-c:v", "libx264", "-preset", "ultrafast",
            "-pix_fmt", "yuv420p", str(clip)], self.env)
        self.lab.wait(lambda: progress.exists() and "frame=" in progress.read_text(), WAIT, "clip started", child)
        return child, clip

    def chrome_case(self):
        label = LABELS[0]
        self.workspace_start(label)
        self.move_resize(self.workspace, 35, 160, 760, 560)
        self.workspace_ready(label)
        self.stable_grid(label)
        close_button = "presented-close-tab"
        restore = f"tab-restore:{self.tab}"
        prefix = "w:" if self.args.chrome == "left" else "pill:"
        close_before = self.close_requests()
        shown = self.sessions[label]

        def view():
            reply = self.peer.call("session.view", session_id=shown)
            return reply.get("view", reply)

        def tabs():
            return [tab["window_id"] for tab in view()["windows"]]

        baseline = view()
        sessions = self.inventory()[1]
        def live_streams():
            return {conn for conn, kind in self.streams.read().items() if kind == "data"}

        streams = live_streams()
        opened = self.streams.opened["data"]
        require(streams, "no baseline terminal stream")

        def expect_preserved():
            require(tabs() == [self.tab, self.spare], "tab order changed")
            require(self.close_requests() == close_before, "a restore sent a tab close")
            require(self.inventory()[1] == sessions and self.attached(shown) == {self.identity},
                    "a presenter changed the session list or direct attachment")
            require(self.gui_clients() == {self.identity: "connected"}, "a presenter added a client")
            require(live_streams() == streams and self.streams.opened["data"] == opened,
                    "a presenter changed the live terminal streams")

        def open_alongside():
            self.open()
            self.move_resize(self.presenter, 820, 160, 570, 220)
            self.focus(self.workspace)

        open_alongside()
        self.capture("presented")
        require(restore in self.bounds.read(), "the presented tab has no Restore to This Window control")
        self.stage_sample(label, blank=True)
        self.display.run(["tab", "sleep:.25"])
        self.capture("close-focus")
        self.display.run(["shift+tab"])
        require(view() == baseline, "showing the tab changed the server's view")
        expect_preserved()

        x, y, _, _ = self.rect(self.workspace)
        tx, ty = self.bounds.wait_for(restore).center
        self.display.run([f"move:{x + tx},{y + ty}", "sleep:.8"])
        self.capture("restore-control")
        self.click(self.workspace, close_button)  # Arm Close, then restore instead of confirming.
        self.capture("confirm-close")
        self.click(self.workspace, restore)
        self.retired()
        self.stage_sample(label)
        self.capture("restored")
        expect_preserved()
        emit("restore-control", status="pass", layout=self.args.chrome, close_requests=0,
             clients=1, attachments=1, streams=len(streams))

        open_alongside()
        self.click(self.workspace, prefix + self.spare)
        self.wait(lambda: view()["active_window_id"] == self.spare and close_button not in self.bounds.read(),
                  "the other tab to appear in the main stage")
        self.click(self.workspace, prefix + self.tab)
        self.wait(lambda: view()["active_window_id"] == self.tab, "presented tab to be selected")
        self.stage_sample(label, blank=True)
        self.click(self.workspace, close_button)
        self.click(self.presenter, f"presenter:{self.surface}:close")
        self.retired()
        self.stage_sample(label)
        expect_preserved()
        emit("title-close", mode=self.mode, status="pass", close_requests=0)

        open_alongside()
        self.stage_sample(label, blank=True)
        idle_width = self.bounds.wait_for(close_button).w
        self.click(self.workspace, close_button)
        require(self.close_requests() == close_before, "a previous assignment's confirmation carried over")
        # Keep the ordered close in preflight long enough to inspect its pending label.
        (self.lab.dir / "relay.json").write_text(json.dumps({"hold": {"method": "session.attach", "nth": 1, "ms": 4000}}))
        self.click(self.workspace, close_button)
        self.wait(lambda: "holding the reply to session.attach" in self.audit.read_text(), "close preflight to pause")
        pending_width = self.bounds.wait("the button to grow to fit Close requested",
                                         lambda b: close_button in b and b[close_button].w > idle_width and b[close_button].w)
        self.capture("close-pending")
        emit("close-pending", status="pass", idle_width=idle_width, pending_width=pending_width)
        self.wait(lambda: tabs() == [self.spare], "Close Tab to remove only the presented tab")
        self.retired()
        require(self.close_requests() == close_before + 1, "Close Tab did not send exactly one ordinary close")
        self.capture("closed")
        self.focus(self.workspace)
        self.display.run(["ctrl+shift+p"])
        self.bounds.wait_for("palette")
        self.display.run(["text:undo close", "sleep:.25", "enter"])
        self.wait(lambda: len(tabs()) == 2 and view()["active_window_id"] != self.spare, "Undo Close to restore the tab")
        self.bounds.wait("an inline terminal after Undo Close", lambda b: close_button not in b and
                         any(name.startswith("pane-split-right:") for name in b))
        require(not self.window_of_presenter(), "Undo Close reopened the presenter")
        self.capture("undo")
        emit("close-and-undo", status="pass", layout=self.args.chrome, close_requests=1, presenter_reopened=False)

    def close_requests(self):
        return len(re.findall(r"control up request session.close_window session=", self.audit.read_text()))

    def run_cases(self):
        self.workspace_start(LABELS[0])
        self.move_resize(self.workspace, 35, 110, 750, 560)
        self.workspace_ready(LABELS[0])
        self.stable_grid(LABELS[0])
        self.checkpoint("initial", LABELS[0])
        saved = self.saved()
        self.open()
        self.checkpoint("open", LABELS[0])
        self.open()
        self.checkpoint("duplicate", LABELS[0])
        self.minimum()
        self.checkpoint("minimum", LABELS[0])
        current = self.saved()
        require(saved == current, f"presenter open or size changed workspace persistence: {saved} -> {current}")
        if self.enabled:
            self.click(self.presenter, f"presenter:{self.surface}:restore")
            self.retired()
        self.checkpoint("restore", LABELS[0])
        self.open()
        if self.enabled:
            self.display.run([RESTORE])
            self.retired()
        self.checkpoint("key-restore", LABELS[0])
        self.open()
        if self.enabled:
            self.click(self.presenter, f"presenter:{self.surface}:close")
            self.retired()
        self.checkpoint("title-close", LABELS[0])
        self.open()
        self.warm_relaunch()
        # The ranking peer was intentional; sample after it has disappeared from the connected set.
        self.checkpoint("warm-relaunch", LABELS[0])
        self.reconnect("resume")
        self.checkpoint("resumed", LABELS[0])
        self.focus(self.workspace)
        self.display.run(["ctrl+shift+p"])
        self.bounds.wait_for("palette")
        self.display.run(["text:next session", "sleep:0.25", "enter"])
        self.wait(lambda: self.attached(self.sessions[LABELS[1]]) == {self.identity}, "switched workspace attachment")
        self.bounds.wait_for("pane-split-right:" + self.blocks[LABELS[1]])
        self.retired()
        self.checkpoint("session-switch", LABELS[1])
        self.open()
        self.focus(self.workspace)
        self.display.run(["ctrl+shift+q"])
        self.exited()
        self.checkpoint("quit", count=0)
        self.workspace_start()
        self.workspace_ready(LABELS[1])
        self.retired()
        self.checkpoint("cold-relaunch", LABELS[1])
        self.open()
        self.close(self.workspace)
        self.exited()
        self.checkpoint("workspace-close", count=0)
        self.workspace_start(LABELS[0])
        self.workspace_ready(LABELS[0])
        self.open()
        self.reconnect("fresh", fresh=True)
        self.checkpoint("fresh-client", LABELS[0])
        return self.samples

    def clean_exit(self, role, child):
        status = child.wait(timeout=WAIT)
        self.lab.forget(role, child.pid)
        require(status == 0, f"{role} did not exit cleanly")

    def exited(self):
        self.clean_exit("gui", self.child)
        self.retired()
        require(not any(row[1] == self.child.pid for row in self.windows()), "a window outlived the workspace process")


class KeyFixture(ByteFixture):
    def layout(self, pane, home):
        layout = super().layout(pane, home)
        layout["block"]["options"]["command"][3] = str(Path(__file__).resolve())
        return layout

    def serve(self):
        tty.setraw(0)
        os.set_blocking(0, False)
        data, kitty = b"", False
        pointer_mode = self.root / f"mouse-{self.request.stem}"
        mouse = False
        working = self.request.with_suffix(".working")
        os.write(1, b"\x1b[?2004hLab input fixture.\r\n")
        if (self.root / "pointer-fixture").exists():
            os.write(1, b"RXBENCH87654321 Lab scrollback\r\n" * 30 + b"\r\n" * 26
                     + b"Fixture selection\r\nhttps://example.invalid/lab\r\n")
        while (self.root / "active").exists():
            if not mouse and pointer_mode.exists():
                os.write(1, b"\x1b[?1002h\x1b[?1006hMouse ready\r\n")
                mouse = True
                pointer_mode.with_suffix(".ready").touch()
            if working.exists():
                working.unlink()
                os.write(1, b"\x1b]7501;state=working\x1b\\")
            request = read_record(self.request)
            fresh = request is not None and request[0] > self.sequence
            if fresh and request[1] and not kitty:
                os.write(1, b"\x1b[>11u\x1b[?u")
                reply = b""
                deadline = time.monotonic() + WAIT
                while len(reply) < len(KITTY_QUERY) and time.monotonic() < deadline:
                    if select.select([0], [], [], POLL)[0]:
                        reply += os.read(0, len(KITTY_QUERY) - len(reply))
                require(reply == KITTY_QUERY, "PTY did not confirm kitty keyboard mode")
                kitty = True
            if select.select([0], [], [], 0 if fresh else POLL)[0]:
                chunk = os.read(0, 513 - len(data))
                if not chunk:
                    return
                data += chunk
                require(len(data) <= 512, "PTY received too many bytes")
                # Display printable fixture bytes, never interpret input as screen control sequences.
                visible = "".join(chr(byte) if 32 <= byte < 127 else "." for byte in data)
                os.write(1, f"\x1b[2K\rReceived {len(data)} bytes: {visible}".encode())
            if fresh:
                self.sequence = request[0]
                publish(self.ack, [self.sequence, data.hex(), list(os.get_terminal_size(0)), kitty])


def check_bytes(actual, expected):
    require(actual.keys() == expected.keys(), "a PTY sample is missing")
    for pane, data in actual.items():
        require(expected[pane].startswith(data),
                f"{pane} received {data.hex()}; expected prefix of {expected[pane].hex()}")
    return actual == expected


class KeysLab(PresenterLab):
    def fixtures(self):
        self.inputs = {name: KeyFixture(self.lab.dir, name) for name in ("T", "U", "F")}
        self.expected = {name: b"" for name in self.inputs}
        self.kitty = False
        label = LABELS[0]
        seed = self.peer.call("session.create", label=label, initial_windows=[
            {"window_label": pane, "layout": self.inputs[pane].layout(pane, self.lab.home)} for pane in ("T", "U")
        ])
        self.sid = seed["session_id"]
        self.sessions = {label: self.sid}
        self.observe_sessions()
        t, u = seed["initial_windows"]
        self.tabs = {"T": t["window_id"], "U": u["window_id"]}
        f = self.peer.call("session.new_layer", session_id=self.sid, window_id=self.tabs["U"],
                           bounds=[0.2, 0.1, 0.5, 0.5], layout=self.inputs["F"].layout("F", self.lab.home), focus=False)
        self.panes = {pane: single_block(reply) for pane, reply in zip(("T", "U", "F"), (t, u, f), strict=True)}
        self.blocks = {label: self.panes["T"]}
        for pane in ("U", "T"):
            self.peer.call("session.focus_block", session_id=self.sid, block_id=self.panes[pane])
        require(self.view().active == self.tabs["T"], "tab T is not active in the fixture")

    def focus(self, wid):
        if self.wayland:
            super().focus(wid)
        else:
            self.display.activate(wid)

    def wait_open_focus(self):
        if not self.wayland:
            self.focus(self.presenter)
        super().wait_open_focus()

    def focused(self):
        if self.wayland:
            return super().focused()
        focus, revert = XID(), INT()
        self.display.x.XGetInputFocus(self.display.dpy, focus, revert)
        return focus.value

    def paint(self, _label):
        # The input fixture reports its independently measured kernel grid.
        return self.sample()["T"].grid, None

    def sample(self):
        return {pane: fixture.sample(time.monotonic() + WAIT, self.lab.check_interrupt, self.kitty)
                for pane, fixture in self.inputs.items()}

    def view(self):
        return View.read(self.peer, self.sid)

    def delivery(self, case, **addition):
        for pane, data in addition.items():
            self.expected[pane] += data

        def read():
            report = self.sample()
            actual = {p: v.data for p, v in report.items()}
            return report if check_bytes(actual, self.expected) else None

        try:
            rows = self.wait(read, case + " exact bytes")
        except BenchError:
            emit(case, actual={p: v.data.hex() for p, v in self.sample().items()},
                 expected={p: v.hex() for p, v in self.expected.items()})
            raise
        until = time.monotonic() + 0.35
        while time.monotonic() < until:
            require(read() is not None, "PTY bytes changed after the expected input arrived")
        view = self.view()
        owners = {pane: "workspace" if view.owners[self.panes[pane]] == self.identity else "other"
                  for pane in self.panes}
        require(self.attached(self.sid) == {self.identity}, "input changed direct GUI attachments")
        emit(case, status="pass", bytes={p: v.data.hex() for p, v in rows.items()},
             new_bytes={p: len(addition.get(p, b"")) for p in rows}, grids={p: list(v.grid) for p, v in rows.items()}, owners=owners,
             direct_gui_attachments=1, connected_guis=list(self.gui_clients().values()).count("connected"))

    def clipboard(self, text):
        if self.wayland:
            self.display.set_clipboard_text(text)
            return
        self.lab.reap("clipboard")
        log = self.lab.dir / "logs/clipboard.log"
        log.unlink(missing_ok=True)
        script = """imports.gi.versions.Gtk = '4.0';
const {Gdk, GLib, Gtk} = imports.gi;
Gtk.init();
if (!Gdk.Display.get_default().get_clipboard().set_content(Gdk.ContentProvider.new_for_value(ARGV[0])))
    throw new Error('could not set the lab clipboard');
print('ready');
new GLib.MainLoop(null, false).run();"""
        child = self.lab.spawn("clipboard", ["gjs", "-c", script, text], dict(self.env, GDK_BACKEND="x11"))
        self.lab.wait(lambda: "ready" in log.read_text().splitlines(), WAIT, "clipboard ready", child)

    def enter(self, window, text, paste):
        self.focus(window)
        self.display.run(["text:" + text])
        self.clipboard(paste)
        self.display.run(["ctrl+shift+v"])
        return text.encode() + b"\x1b[200~" + paste.encode() + b"\x1b[201~"

    def start_windows(self):
        self.workspace_start(LABELS[0])
        self.move_resize(self.workspace, 40, 120, 720, 530)
        self.workspace_ready(LABELS[0])
        self.open()
        self.move_resize(self.presenter, 820, 135, 530, 180)

    def run_before(self):
        self.start_windows()
        self.focus(self.presenter)
        self.display.run(["text:presenter"])
        self.delivery("baseline-presenter-ignores-text")
        self.capture("presenter-before")
        self.focus(self.workspace)
        self.display.run(["text:blocked"])
        self.delivery("baseline-main-reaches-lent-pane", T=b"blocked")
        self.capture("blocked-before")
        self.focus(self.presenter)
        self.display.run([RESTORE])
        self.retired()
        self.peer.call("session.focus_block", session_id=self.sid, block_id=self.panes["F"])
        self.bounds.wait_for("pane-close:" + self.panes["F"], timeout=WAIT)
        # The parent can only open the focused float's whole tab, not the float itself.
        self.open()
        self.move_resize(self.presenter, 820, 135, 530, 180)
        self.focus(self.workspace)
        self.display.run(["text:blocked"])
        self.delivery("baseline-main-reaches-focused-float", F=b"blocked")
        self.capture("blocked-float-before")

    def run_keys(self):
        self.start_windows()
        self.focus(self.presenter)
        self.display.run(["text:presenter"])
        self.delivery("presenter-types-into-its-pane", T=b"presenter")
        self.capture("presenter-after")
        self.focus(self.workspace)
        if self.args.clip and not self.wayland:
            clip = self.lab.dir / "blocked.mp4"
            progress = self.lab.dir / "record-progress"
            child = self.lab.spawn("record", ["ffmpeg", "-loglevel", "error", "-nostdin", "-progress",
                str(progress), "-f", "x11grab", "-framerate", "15", "-video_size", "1440x900",
                "-i", self.env["DISPLAY"], "-t", "4", "-an", "-c:v", "libx264", "-preset", "ultrafast",
                "-pix_fmt", "yuv420p", str(clip)], self.env)
            self.lab.wait(lambda: progress.exists() and "frame=" in progress.read_text(), WAIT, "clip started", child)
            self.display.run(["text:blocked"])
            self.capture("blocked-after")
            require(child.wait(timeout=WAIT) == 0, "X11 recording did not complete")
            self.lab.forget("record", child.pid)
            shutil.copyfile(clip, self.args.out / clip.name)
        else:
            self.display.run(["text:blocked"])
            self.capture("blocked-after")
        self.delivery("blocked-whole-tab")
        self.click(self.workspace, "pill:" + self.tabs["U"])
        self.wait(lambda: self.view().active == self.tabs["U"], "tab U selected on the server")
        self.bounds.wait_for("pane-split-right:" + self.panes["U"], timeout=WAIT)
        self.delivery("text-and-bracketed-paste", U=self.enter(self.workspace, "main", "paste-main"),
                      T=self.enter(self.presenter, "tab", "paste-tab"))
        self.focus(self.workspace)
        self.click(self.workspace, "pill:" + self.tabs["T"])
        self.wait(lambda: self.view().active == self.tabs["T"], "tab T selected on the server")
        self.bounds.wait_for("presented-close-tab", timeout=WAIT)
        # Retain the GUI's tab-selection reply while another client changes the active tab.
        hold = {"method": "session.focus_window", "nth": 1, "ms": 10000}

        # A long held key during the reply gate must still be exactly one press and release.
        if self.wayland:
            subprocess.run(["gsettings", "set", "org.gnome.desktop.peripherals.keyboard", "repeat", "false"],
                           env=self.env, check=True, timeout=5)
        else:
            x = self.display.x
            x.XAutoRepeatOff.argtypes = x.XFlush.argtypes
            x.XAutoRepeatOff(self.display.dpy)
            x.XFlush(self.display.dpy)
        self.kitty = True
        self.delivery("kitty-mode")
        publish(self.lab.dir / "relay.json", {"hold": hold})
        self.wait(lambda: str(hold) in self.audit.read_text(), "focus reply delay to arm")
        self.click(self.workspace, "pill:" + self.tabs["U"])
        self.wait(lambda: "holding the reply to session.focus_window" in self.audit.read_text()
                  and "captured the held reply" in self.audit.read_text(), "native tab selection reply held")
        self.wait(lambda: self.view().active == self.tabs["U"], "tab U selected on the server")
        self.focus(self.presenter)
        self.display.run(["keydown:j"])
        try:
            self.delivery("press-in-presenter", T=PRESS)
            self.peer.call("session.focus_window", session_id=self.sid, window_id=self.tabs["T"])
            require(self.view().active == self.tabs["T"], "peer did not change the active tab")
            require("released the held reply" not in self.audit.read_text(), "focus reply arrived before the peer switched tabs")
        finally:
            self.display.run(["keyup:j"])
        self.delivery("release-after-peer-focus", T=RELEASE)
        self.wait(lambda: "released the held reply" in self.audit.read_text(), "held focus reply released")
        emit("delayed-focus", status="pass", hold_ms=hold["ms"], peer_switched=True)
        self.peer.call("session.focus_block", session_id=self.sid, block_id=self.panes["U"])
        self.wait(lambda: self.view().active == self.tabs["U"], "main tab restored")
        self.bounds.wait_for("pane-split-right:" + self.panes["U"], timeout=WAIT)
        self.focus(self.workspace)
        self.display.run(["j"])
        self.delivery("main-kitty-pair", U=PRESS + RELEASE)
        self.focus(self.presenter)
        self.display.run([RESTORE])
        self.retired()
        self.peer.call("session.focus_block", session_id=self.sid, block_id=self.panes["F"])
        self.wait(lambda: self.view().focus[self.tabs["U"]] == self.panes["F"], "float focused")
        self.bounds.wait_for("pane-close:" + self.panes["F"], timeout=WAIT)
        self.open(OPEN_LAYER)
        self.move_resize(self.presenter, 820, 135, 530, 180)
        require(self.view().focus[self.tabs["U"]] == self.panes["F"], "presenter activation changed server focus")
        self.focus(self.workspace)
        self.display.run(["text:blocked", "ctrl+shift+v"])
        self.delivery("lent-float-zero-new-bytes")
        self.capture("blocked-float-after")
        self.peer.call("session.focus_block", session_id=self.sid, block_id=self.panes["U"])
        self.wait(lambda: self.view().focus[self.tabs["U"]] == self.panes["U"], "tile focused beside the loan")
        self.bounds.wait_for("pane-split-right:" + self.panes["U"], timeout=WAIT)
        self.display.run(["j"])
        self.focus(self.presenter)
        self.display.run(["j"])
        self.delivery("layer-window-has-only-its-float", U=PRESS + RELEASE, F=PRESS + RELEASE)


class ShelfLab(KeysLab):
    request_audit = "--audit-requests"

    def fixtures(self):
        super().fixtures()
        # Check that ordinary minimized panes keep their controls beside the loan.
        for i in range(14 if self.args.shelf_overflow else 1):
            name = f"Minimized {i + 1}"
            fixture = KeyFixture(self.lab.dir, name)
            created = self.peer.call("session.new_layer", session_id=self.sid, window_id=self.tabs["U"],
                                     bounds=[0.1, 0.1, 0.5, 0.5], layout=fixture.layout(name, self.lab.home), focus=False)
            self.peer.call("session.set_layer_state", session_id=self.sid, layer_id=created["layer_id"], state="minimized")
            self.panes[name] = single_block(created)
            self.inputs[name] = fixture
            self.expected[name] = b""

    def run_shelf(self):
        self.workspace_start(LABELS[0])
        self.move_resize(self.workspace, 45, 115, 730, 530)
        self.workspace_ready(LABELS[0])
        self.peer.call("session.focus_block", session_id=self.sid, block_id=self.panes["F"])
        self.wait(lambda: self.view().focus[self.tabs["U"]] == self.panes["F"], "focused float")
        reply = self.peer.call("session.view", session_id=self.sid)
        tab = next(w for w in reply.get("view", reply)["windows"] if w["window_id"] == self.tabs["U"])
        layer = next(l for l in tab["layers"] if l["layout"].get("block_id") == self.panes["F"])["layer_id"]
        capsule, card = "lent-float:" + layer, "float-card:" + layer
        self.bounds.wait_for(card)
        self.wait(lambda: list(self.streams.read().values()).count("data") == len(self.panes),
                  "one terminal stream per pane")
        grid = self.wait_grid()
        old_card = self.bounds.wait_for(card)
        self.capture("card-before")
        original = self.shelf_state()
        before = self.audit.stat().st_size
        record = self.start_clip() if self.args.clip and not self.wayland else None
        self.open(OPEN_LAYER)
        self.move_resize(self.presenter, 820, 135, 530, 180)
        self.focus(self.workspace)
        self.bounds.wait_gone(card)
        if self.args.case == "shelf-before":
            require(capsule not in self.bounds.read(), "the baseline already draws a capsule")
            self.capture("loan-before")
            if self.args.shelf_overflow:
                self.open_shelf_overflow("overflow-before")
            emit("missing-capsule", status="reproduced")
            return
        self.bounds.wait_for(capsule)
        require(self.shelf_state() == original, "lending changed server state or streams")
        self.capture("loan-after")
        x, y, _, _ = self.rect(self.workspace)
        tx, ty = self.bounds.wait_for(capsule).center
        # A Wayland surface can receive pointer enter without a motion event.
        self.display.run([f"move:{x + tx - 10},{y + ty}", f"move:{x + tx},{y + ty}"])
        self.bounds.wait_for("lent-float-tooltip")
        self.capture("tooltip-after")
        if self.args.shelf_overflow:
            self.open_shelf_overflow("overflow-after")
            self.click(self.workspace, "palette-row-0")
        else:
            self.click(self.workspace, capsule)
        self.retired()
        self.bounds.wait_gone(capsule)
        self.bounds.wait_for(card)
        try:
            self.wait(lambda: self.bounds.read().get(card) == old_card, "float to return at its original bounds")
        except BenchError:
            emit("card-bounds", before=str(old_card), after=str(self.bounds.read().get(card)))
            raise
        require(self.shelf_state() == original, "restoring changed server state or streams")
        requests = re.findall(r"\brequest-name (\S+)", self.audit.read_text()[before:])
        # Opening a picker refreshes the session list, even before a row is selected.
        inventory_reads = requests.count("session.list") if self.args.shelf_overflow else 0
        require(len(requests) == inventory_reads, f"open or restore sent unexpected requests: {requests}")
        self.capture("card-restored")
        require(self.sample()["F"].grid == grid, "restoring changed the float PTY grid")
        if record:
            child, clip = record
            require(child.wait(timeout=WAIT) == 0, "X11 recording did not complete")
            self.lab.forget("record", child.pid)
            shutil.copyfile(clip, self.args.out / "show-and-restore.mp4")
        self.display.run(["text:restored"])
        self.delivery("returned-pane-keeps-its-program", F=b"restored")
        emit("capsule-restore", status="pass", requests=len(requests), inventory_reads=inventory_reads, grid=list(grid),
             desktop="native-wayland" if self.wayland else "x11", streams=len(self.panes),
             connected_guis=1, direct_gui_attachments=1, same_server_view=True, same_card=True,
             overflow=self.args.shelf_overflow)

    def open_shelf_overflow(self, shot):
        self.click(self.workspace, "minimized-floats-overflow")
        self.bounds.wait_for("palette-row-0")
        self.capture(shot)

    def wait_grid(self):
        previous, since = None, 0

        def settled():
            nonlocal previous, since
            grid = self.sample()["F"].grid
            if grid != previous:
                previous, since = grid, time.monotonic()
            return time.monotonic() - since > 0.6 and grid

        return self.wait(settled, "float PTY grid to settle")

    def shelf_state(self):
        return (self.peer.call("session.view", session_id=self.sid), self.attached(self.sid), self.gui_clients(),
                self.streams.read(), self.streams.opened.copy())


class LiveLab(PresenterLab):
    request_audit = "--audit-requests"

    def fixtures(self):
        self.fixtures_by_name = {tab: Fixture(self.lab.dir, str(index), secrets.token_hex(12))
                                 for index, tab in enumerate(("T", "U"), 1)}
        created = self.peer.call("session.create", label=LABELS[0], initial_windows=[
            {"window_label": tab, "layout": fixture.layout(self.lab.home)}
            for tab, fixture in self.fixtures_by_name.items()
        ])
        self.sid = created["session_id"]
        self.sessions = {LABELS[0]: self.sid}
        self.tabs = dict(zip(("T", "U"), (w["window_id"] for w in created["initial_windows"]), strict=True))
        self.blocks = dict(zip(("T", "U"), map(single_block, created["initial_windows"]), strict=True))
        self.observe_sessions()
        self.peer.call("session.focus_window", session_id=self.sid, window_id=self.tabs["T"])

    def workspace_ready(self, streams=2):
        (self.identity,) = self.wait(lambda: self.attached(self.sid), "one direct GUI attachment")
        welcomes = self.wait(lambda: [row for row in workspace_welcomes(self.audit.read_text())
                                      if row[2:4] == (identity_tag(self.identity), self.child.pid)], "GUI WELCOME")
        require({row[1] for row in welcomes} == {self.args.revision}, "GUI negotiated the wrong revision")
        emit("welcome", revision=welcomes[-1][1], native="wayland" if self.wayland else "x11")
        self.wait(lambda: list(self.streams.read().values()).count("data") == streams, "one stream for each PTY")
        self.main_surface = self.wait(lambda: next((wid for _, role, wid, _ in read_frames(self.trace.read_text())
                                                   if role == "workspace"), None), "main window paint ID")

    def restore_admission_count(self):
        event = ["post-restore-admitted", str(self.main_surface)]
        return sum(line.split()[1:] == event for line in self.trace.read_text().splitlines())

    def open(self, chord=OPEN):
        self.restore_admissions = self.restore_admission_count()
        super().open(chord)

    def retired(self):
        super().retired()
        self.wait(lambda: self.restore_admission_count() > self.restore_admissions, "Main to admit the Restore view")

    def select(self, tab):
        self.focus(self.workspace)
        if View.read(self.peer, self.sid).active != self.tabs[tab]:
            self.display.run(["ctrl+pagedown" if tab == "U" else "ctrl+pageup"])
        self.wait(lambda: View.read(self.peer, self.sid).active == self.tabs[tab], f"tab {tab} selected on the server")
        self.bounds.wait_for("pane-split-right:" + self.blocks[tab], timeout=WAIT)

    def sample(self, tab, *, paint=False):
        return self.fixtures_by_name[tab].sample(time.monotonic() + WAIT, self.lab.check_interrupt,
                                                action="paint" if paint else None)

    def check_marker(self, tab, window=None):
        def marker_fits():
            cols, rows = self.sample(tab).grid
            return cols >= 20 and rows >= 4

        self.wait(marker_fits, f"a grid large enough for tab {tab}'s marker")
        start = time.monotonic_ns()
        sample = self.sample(tab, paint=True)
        require(sample.counts == (0, 0, 0), "window controls reached a fixture PTY")
        token = self.fixtures_by_name[tab].paint_token
        windows = self.wait(lambda: marker_windows(self.events, token, start), f"tab {tab} marker painted")
        require(len(windows) == 1 and (window is None or windows == {window}),
                f"tab {tab} painted in the wrong window: {sorted(windows)}")
        return next(iter(windows)), token

    def resources(self):
        wire = self.audit.read_text()
        connections = self.streams.read()
        return {
            "clients": self.gui_clients(), "attachments": self.attached(self.sid),
            "streams": {conn for conn, kind in connections.items() if kind == "data"},
            "opened": self.streams.opened["data"], "tickets": wire.count("request-name data.connect\n"),
            "resizes": wire.count("request-name block.method/resize\n"),
            "owners": View.read(self.peer, self.sid).owners,
            "grids": {tab: self.sample(tab).grid for tab in self.tabs},
        }

    def assert_resources(self, case, baseline):
        actual = self.resources()
        # This case checks painting and lifetime; the sizing case checks every grid.
        changed = [name for name, value in actual.items() if name not in {"resizes", "grids"} and baseline[name] != value]
        require(not changed, f"{case}: changed since baseline: {', '.join(changed)}")
        emit(case, status="pass", clients=len(actual["clients"]), attachments=len(actual["attachments"]),
             streams=len(actual["streams"]), opened=actual["opened"], tickets=actual["tickets"],
             resizes=actual["resizes"], grids=actual["grids"],
             owners={tab: "workspace" if actual["owners"][block] == self.identity else "other"
                     for tab, block in self.blocks.items()})

    def arrange(self):
        self.open()
        self.move_resize(self.presenter, 820, 160, 570, 320)
        self.focus(self.workspace)
        self.stable_grid("T")

    def run_live(self):
        self.workspace_start(LABELS[0])
        self.move_resize(self.workspace, 35, 160, 760, 560)
        self.workspace_ready()
        self.select("U")
        main, _ = self.check_marker("U")
        self.select("T")
        self.check_marker("T", main)
        self.wait(lambda: all(owner == self.identity for owner in View.read(self.peer, self.sid).owners.values()),
                  "workspace ownership of both panes")
        time.sleep(0.6)  # Let the last ordinary Main size settle before recording the baseline.
        baseline = self.resources()
        require(baseline["clients"] == {self.identity: "connected"} and baseline["attachments"] == {self.identity}
                and baseline["tickets"] == baseline["opened"] == 2
                and baseline["owners"] == dict.fromkeys(self.blocks.values(), self.identity),
                "the baseline did not have one attached GUI and one ticket and owner per block")
        self.assert_resources("one-window-baseline", baseline)
        self.arrange()
        self.bounds.wait_for("presented-close-tab", timeout=WAIT)
        if self.args.case == "live-before":
            self.select("U")
            self.check_marker("U", main)
            start = time.monotonic_ns()
            self.sample("T", paint=True)
            time.sleep(0.6)
            require(not marker_windows(self.events, self.fixtures_by_name["T"].paint_token, start),
                    "the original presenter already paints fresh PTY output")
            self.capture("live-before")
            emit("missing-live-stage", status="reproduced", main=main, presenter=self.surface)
            return

        self.check_marker("T", self.surface)
        self.capture("blank-main")
        record = self.start_clip() if self.args.clip and not self.wayland else None
        self.select("U")
        for active, tab, target in [(self.workspace, "T", self.surface), (self.presenter, "U", main)]:
            self.focus(active)
            _, token = self.check_marker(tab, target)
            require(self.focused() == active, "output changed which window was active")
            emit("inactive-output", status="pass", tab=tab, token=token, window=target)
        self.capture("live-after")
        if record:
            child, clip = record
            require(child.wait(timeout=WAIT) == 0, "X11 recording did not complete")
            self.lab.forget("record", child.pid)
            shutil.copyfile(clip, self.args.out / "live-stage.mp4")
        self.assert_resources("during-presentation", baseline)
        start = time.monotonic_ns()
        time.sleep(10)
        idle = [(role, window) for stamp, role, window, _ in read_frames(self.trace.read_text()) if stamp >= start]
        require(not idle, f"idle windows painted {len(idle)} frames")
        emit("idle", status="pass", seconds=10, frames={"main": 0, "presenter": 0})

        if self.wayland:
            require(self.wid_eval(self.workspace, "(w.minimize(), true)"), "missing main window")
        else:
            iconify = self.display.x.XIconifyWindow
            iconify.argtypes = [*self.display.x.XFlush.argtypes, XID, INT]
            require(iconify(self.display.dpy, self.workspace, 0), "X11 did not send the minimize request")
            self.display.x.XFlush(self.display.dpy)
        self.wait(lambda: any(row[0] == self.workspace and row[3] for row in self.windows()), "Main minimized")
        _, token = self.check_marker("T", self.surface)
        self.capture("minimized-main")
        emit("minimized-output", status="pass", tab="T", token=token, window=self.surface)

        self.close(self.presenter)
        self.retired()
        self.focus(self.workspace)
        self.assert_resources("after-close", baseline)
        cycles = 20
        for _ in range(cycles):
            self.select("T")
            self.arrange()
            self.check_marker("T", self.surface)
            self.close(self.presenter)
            self.retired()
        self.select("U")
        require([row[0] for row in self.windows() if row[1] == self.child.pid] == [self.workspace],
                "a native presenter window leaked")
        self.assert_resources("after-20-cycles", baseline)
        emit("cycles", status="pass", opened=cycles, closed=cycles, windows=1)


class MainTabLab(KeysLab):
    def workspace_start(self, label=None):
        super().workspace_start(label)
        if self.enabled:
            main = self.wait(lambda: next((wid for _, role, wid, _ in read_frames(self.trace.read_text())
                                          if role == "workspace"), None), "main window paint ID")
            self.main_surface = main
            self.bounds = BoundsFile(self.bounds.path, window=main)

    def fixtures(self):
        self.inputs = {pane: KeyFixture(self.lab.dir, pane) for pane in ("T", "B", "U", "F")}
        if self.args.case == "main-close-panes":
            self.inputs["S"] = KeyFixture(self.lab.dir, "S")
        self.expected = dict.fromkeys(self.inputs, b"")
        self.kitty = False

        def layout(pane):
            return self.inputs[pane].layout(pane, self.lab.home)

        def split(left, right):
            return {"split": {"direction": "horizontal", "ratio": 0.5,
                              "before": layout(left), "after": layout(right)}}

        main = split("U", "S") if "S" in self.inputs else layout("U")
        seed = self.peer.call("session.create", label=LABELS[0], initial_windows=[
            {"window_label": "Presenter tab", "layout": split("T", "B")},
            {"window_label": "Main tab", "layout": main},
            {"window_label": "Peer tab", "layout": layout("F")},
        ])
        self.sid = seed["session_id"]
        self.sessions = {LABELS[0]: self.sid}
        self.observe_sessions()
        t, u, f = seed["initial_windows"]
        self.tabs = {name: tab["window_id"] for name, tab in zip(("T", "U", "F"), (t, u, f), strict=True)}
        names = ("T", "B", "U", "S", "F") if "S" in self.inputs else ("T", "B", "U", "F")
        self.panes = dict(zip(names, t["block_ids"] + u["block_ids"] + f["block_ids"], strict=True))
        self.blocks = {LABELS[0]: self.panes["T"]}
        self.peer.call("session.own_block", session_id=self.sid, block_ids=[self.panes["F"]])
        self.choose_pane("U")
        self.choose_pane("T")

    def choose_pane(self, pane):
        self.peer.call("session.focus_block", session_id=self.sid, block_id=self.panes[pane])

    def peer_focus(self, pane, tab):
        self.choose_pane(pane)
        view = self.view()
        require(view.active == self.tabs[tab] and view.focus[view.active] == self.panes[pane],
                "peer focus did not reach the server")
        self.wait(lambda: re.search(rf"view session={identity_tag(self.sid)} revision={view.revision}$",
                                   self.audit.read_text(), re.M), "peer focus announced to the GUI")
        # The announcement schedules a view read. It doesn't itself carry the focus.
        time.sleep(0.75)
        return view

    def showing(self, pane):
        self.bounds.wait_for("pane-split-right:" + self.panes[pane], timeout=WAIT)

    def check_main_tab(self, pane):
        target = self.panes[pane]
        expected = next(blocks for blocks in self.view().panes.values() if target in blocks)
        def shown(bounds):
            painted = {block for block in self.panes.values() if "pane-split-right:" + block in bounds}
            return target in painted and painted <= expected
        self.bounds.wait(f"main window to show only panes in {pane}'s tab", shown, timeout=WAIT)

    def palette_command(self, name):
        self.display.run(["ctrl+shift+p"])
        self.bounds.wait_for("palette")
        self.display.run([f"text:{name}", "sleep:0.25", "enter"])

    def run_main_action(self):
        self.start_windows()
        self.focus(self.workspace)
        self.click(self.workspace, "pill:" + self.tabs["U"])
        self.showing("U")
        self.peer_focus("F", "F")
        self.check_main_tab("U")
        if self.args.case == "main-close-panes":
            self.palette_command("Close Other Panes")
            self.bounds.wait_for("palette-row-1")
            self.peer_focus("S", "U")
            self.display.run(["enter"])
            self.wait(lambda: self.panes["S"] not in self.view().owners, "bulk pane close applied")
            require(self.view().owners.keys() == set(self.panes.values()) - {self.panes["S"]},
                    "bulk pane close changed a pane outside the captured targets")
            self.showing("U")
            self.check_main_tab("U")
            emit("close-other-panes-keeps-captured-pane", status="pass")
            return
        if self.args.case == "main-close-others":
            self.palette_command("Close Other Tabs")
            self.bounds.wait_for("palette-row-1")
            self.peer_focus("B", "T")
            self.display.run(["enter"])
            self.wait(lambda: len(self.view().focus) == 1, "bulk close applied")
            require(set(self.view().focus) == {self.tabs["U"]}, "bulk close did not keep the main tab")
            self.check_main_tab("U")
            emit("close-other-tabs-keeps-captured-tab", status="pass")
            return
        self.palette_command("New Tab")
        def new_tab():
            view = self.view()
            return next(iter(view.focus.keys() - self.tabs.values()), None)

        self.tabs["N"] = self.wait(new_tab, "new tab created on server")
        self.panes["N"] = self.view().focus[self.tabs["N"]]
        self.inputs["N"] = KeyFixture(self.lab.dir, "N")
        self.expected["N"] = b""
        self.showing("N")
        # The fixture switches the PTY to raw mode before it acknowledges a sample.
        self.delivery("new-pty-ready")
        self.display.run(["x"])
        self.delivery("new-tab-receives-next-key", N=b"x")
        self.check_main_tab("N")

    def run_main_tab(self):
        self.start_windows()
        self.focus(self.workspace)
        hold = {"method": "session.focus_window", "nth": 1, "ms": 10000}
        publish(self.lab.dir / "relay.json", {"hold": hold})
        self.wait(lambda: str(hold) in self.audit.read_text(), "tab selection reply delay to arm")
        recording = None
        if self.args.clip and not self.wayland:
            clip = self.lab.dir / "keep-main-tab.mp4"
            progress = self.lab.dir / "record-progress"
            recording = self.lab.spawn("record", ["ffmpeg", "-loglevel", "error", "-nostdin", "-progress",
                str(progress), "-f", "x11grab", "-framerate", "12", "-video_size", "1440x900",
                "-i", self.env["DISPLAY"], "-t", "6", "-an", "-c:v", "libx264", "-preset", "ultrafast",
                "-pix_fmt", "yuv420p", str(clip)], self.env)
            self.lab.wait(lambda: progress.exists() and "frame=" in progress.read_text(), WAIT, "clip started", recording)
        self.click(self.workspace, ("w:" if self.args.sidebar else "pill:") + self.tabs["U"])
        self.wait(lambda: "captured the held reply" in self.audit.read_text(), "main tab selection reply held")
        require(self.view().active == self.tabs["U"], "main tab selection did not reach the server")
        self.showing("U")
        self.check_main_tab("U")
        self.capture("main-tab-chosen")
        view = self.peer_focus("F", "F")
        require(view.owners[self.panes["F"]] == self.peer.client_id, "peer does not own its pane")
        attached = self.peer.call("session.list_clients", session_id=self.sid)["clients"]
        require({client["client_id"] for client in attached if client["connection_state"] == "connected"}
                == {self.identity, self.peer.client_id}, "expected one GUI and one peer attachment")
        self.capture("peer-tab-active")
        try:
            self.check_main_tab("U")
        except ProbeFailure:
            # Preserve both wrong screens without typing into the pane the peer chose.
            self.peer_focus("B", "T")
            self.capture("presenter-tab-active")
            raise
        self.display.run(["text:main"])
        self.delivery("main-input-while-peer-tab-active", U=b"main")
        require("released the held reply" not in self.audit.read_text(), "tab selection reply arrived too early")
        if recording:
            require(recording.wait(timeout=WAIT) == 0, "X11 recording did not complete")
            self.lab.forget("record", recording.pid)
            shutil.copyfile(clip, self.args.out / clip.name)
        self.wait(lambda: "released the held reply" in self.audit.read_text(), "held reply released")
        self.peer_focus("B", "T")
        self.focus(self.presenter)
        self.display.run(["text:other"])
        self.delivery("presenter-input-after-peer-focus", B=b"other")
        self.focus(self.workspace)
        self.check_main_tab("U")
        self.display.run(["text:still"])
        self.delivery("main-input-while-presenter-tab-active", U=b"still")
        self.capture("presenter-tab-active")
        self.choose_pane("F")
        self.peer.call("session.close_window", session_id=self.sid, window_id=self.tabs["U"])
        self.showing("F")
        self.check_main_tab("F")
        self.capture("main-tab-closed")
        emit("main-tab-fallback", status="pass", active="F")
        self.focus(self.presenter)
        self.display.run([RESTORE])
        self.retired()
        self.choose_pane("T")
        self.showing("T")
        emit("main-follows-server-after-restore", status="pass")


class PointerLab(MainTabLab):
    def workspace_start(self, label=None):
        self.env["REX_GUI_OPEN_LOG"] = str(self.lab.dir / "opened-links")
        super().workspace_start(label)

    def fixtures(self):
        (self.lab.dir / "pointer-fixture").touch()
        super().fixtures()

    def start_pointer(self):
        self.workspace_start(LABELS[0])
        self.move_resize(self.workspace, 35, 120, 680, 475)
        self.workspace_ready(LABELS[0])

        def main_stage_matches_window():
            stage = self.bounds.read().get("float-stage")
            _, _, w, h = self.rect(self.workspace)
            return stage is not None and 0 <= w - stage.w < 90 and 0 <= h - stage.h < 100
        self.wait(main_stage_matches_window, "main stage painted at the native window's size")

        def split_grids_fit():
            rows = self.sample()
            return all(rows[pane].grid[0] <= 45 and rows[pane].grid[1] <= 21 for pane in ("T", "B"))

        # The presenter keeps the grids it inherits. Wait for the real PTYs to fit
        # the test window before lending them, not just for the resize animation.
        self.wait(split_grids_fit, "both PTY grids to fit the fixture stage")
        if self.enabled:
            self.open()
            self.move_resize(self.presenter, 745, 120, 650, 475)
            self.focus(self.workspace)
            self.click(self.workspace, "pill:" + self.tabs["U"])
            self.showing("U")
            self.wait(lambda: self.view().active == self.tabs["U"], "main tab selected on the server")
            self.pointer_bounds = BoundsFile(self.bounds.path, window=self.surface)
        else:
            self.pointer_bounds = self.bounds
        self.delivery("pointer-ready")

    def pane_point(self, pane, dx=0, dy=100):
        rect = self.pointer_bounds.wait_for("float-stage")
        return self.move_at(rect.x + rect.w * (3 if pane == 'B' else 1) // 4 + dx, rect.y + dy)

    def move_at(self, tx, ty):
        x, y, width, height = self.rect(self.presenter or self.workspace)
        require(0 < tx < width and 0 < ty < height, "pointer position left the window")
        return f"move:{x + tx},{y + ty}"

    def cell(self, pane, col, row):
        rect = self.pointer_bounds.wait_for("pane-cell:" + self.panes[pane])
        return self.move_at(rect.x + int(rect.w * (col + 0.5)), rect.y + int(rect.h * (row + 0.5)))

    def check_unsupported_header_buttons(self):
        stage = self.pointer_bounds.wait_for("float-stage")
        header = self.move_at(stage.x + stage.w * 3 // 4 - 85, stage.y + 15)
        for button in (3, 2):
            self.display.run([header, "sleep:.25", f"click:{button}"])
            self.delivery(f"unsupported-header-button-{button}")
            view = self.view()
            require(view.active == self.tabs["U"] and view.focus[self.tabs["T"]] == self.panes["T"],
                    f"unsupported presenter header button {button} changed shared focus")

    def check_same_tab_peer_choice(self):
        hold = {"method": "session.focus_block", "nth": 1, "ms": 6000}
        publish(self.lab.dir / "relay.json", {"hold": hold})
        self.wait(lambda: str(hold) in self.audit.read_text(), "same-tab focus reply delay to arm")
        audit_start = self.audit.stat().st_size

        def audit_contains(text):
            return text in self.audit.read_text()[audit_start:]

        self.display.run([self.pane_point("B"), "click:1"])
        self.wait(lambda: audit_contains("captured the held reply"), "click B reply held")
        require(self.view().focus[self.tabs["T"]] == self.panes["B"], "Rex did not apply the click to B")
        self.peer_focus("T", "T")
        self.display.run(["x"])
        self.delivery("same-tab-peer-choice-during-hold")
        require(not audit_contains("released the held reply"), "the key did not run while the reply was held")
        self.wait(lambda: audit_contains("released the held reply"), "held B focus reply released")
        self.display.run(["sleep:.3", "z"])
        self.delivery("same-tab-peer-choice-after-release")
        self.check_main_tab("U")

    def run_pointer(self):
        self.start_pointer()
        wid = self.presenter or self.workspace
        self.focus(wid)
        if self.enabled:
            self.check_unsupported_header_buttons()
            self.check_same_tab_peer_choice()
        self.display.run([self.pane_point("B"), "sleep:.25", "press:1", "sleep:.1", "release:1"])
        self.capture("pointer-click")
        if self.enabled:
            self.wait(lambda: self.view().active == self.tabs["T"] and self.view().focus[self.tabs["T"]] == self.panes["B"],
                      "click to focus pane B and activate its tab")
            chosen = "B"
        else:
            # In the parity run, record which pane the ordinary client chose.
            # This is compared with the other build, not used as a presenter assertion.
            view = self.view()
            require(view.active == self.tabs["T"], "ordinary click changed tabs")
            chosen = next((pane for pane in ("T", "B") if view.focus[self.tabs["T"]] == self.panes[pane]), None)
            require(chosen is not None, "ordinary click has no known input pane")
            emit("ordinary-click-choice", pane=chosen)
        self.display.run(["b"])
        self.delivery("click-B", **{chosen: b"b"})
        if self.enabled:
            self.focus(self.workspace)
            self.display.run(["u"])
            self.delivery("main-while-presenter-tab-active", U=b"u")
            self.check_main_tab("U")
            self.focus(wid)
            hold = {"method": "session.focus_block", "nth": 1, "ms": 6500}
            publish(self.lab.dir / "relay.json", {"hold": hold})
            self.wait(lambda: str(hold) in self.audit.read_text(), "pane focus reply delay to arm")
            audit_start = self.audit.stat().st_size

            def audit_contains(text):
                return text in self.audit.read_text()[audit_start:]
        self.display.run([self.pane_point("T"), "click:1"])
        self.wait(lambda: self.view().focus[self.tabs["T"]] == self.panes["T"], "click to focus pane T")
        if self.enabled:
            self.wait(lambda: audit_contains("captured the held reply"), "native pane focus reply held")
            self.peer_focus("F", "F")
            self.display.run(["x"])
            self.delivery("key-while-click-reply-held")
            require(not audit_contains("released the held reply"), "the key did not run while the reply was held")
            self.wait(lambda: audit_contains("released the held reply"), "held pane focus reply released")
            self.check_main_tab("U")
        self.display.run(["t"])
        self.delivery("click-T", T=b"t")
        if self.enabled:
            self.check_pointer_gestures(wid)
            self.check_main_tab("U")
        else:
            self.run_ordinary_mouse()

    def run_ordinary_mouse(self):
        self.mouse_mode()
        self.display.run([self.pane_point("T", dx=1), "click:1", "scroll:1"])
        pattern = rb"\x1b\[<0;([0-9]+);([0-9]+)M"
        def reports():
            data = self.sample()["T"].data
            tail = data[len(self.expected["T"]):]
            if match := re.match(pattern, tail):
                at = b";".join(match.groups())
                return b"\x1b[<0;" + at + b"M\x1b[<0;" + at + b"m" + (b"\x1b[<65;" + at + b"M") * 3
        self.delivery("ordinary-mouse-reports", T=self.wait(reports, "mouse press report"))
        self.clipboard("ordinary")
        self.display.run(["ctrl+shift+v"])
        self.delivery("ordinary-bracketed-paste", T=b"\x1b[200~ordinary\x1b[201~")
        self.kitty = True
        self.delivery("ordinary-kitty-ready")
        self.display.run(["j"])
        self.delivery("ordinary-kitty-key", T=PRESS + RELEASE)

    def check_pointer_gestures(self, wid):
        # Find the fixture's visible text via grid coordinates, not through a shell running in the desktop profile.
        rows = self.sample()["T"].grid[1]
        start = time.monotonic_ns()
        self.display.run([self.pane_point("T", dx=1), "scroll:-16"])
        self.capture("pointer-scrollback")
        self.wait(lambda: self.surface in marker_windows(self.events, 87654321, start),
                  "scrollback marker painted after wheel")
        self.display.run(["scroll:20"])
        # The fixture's initial lines end in two text rows and the input counter is on the next line.
        self.display.run([self.cell("T", 1, rows - 2), "keydown:Control_L", "click:1", "keyup:Control_L"])
        log = self.lab.dir / "opened-links"
        self.wait(lambda: log.exists() and log.read_text().splitlines() == ["https://example.invalid/lab"],
                  "terminal link handed to the lab open log")
        self.capture("pointer-link")
        if self.args.clip and not self.wayland:
            recording, clip = self.start_clip()
        else:
            recording = None
        self.display.run([self.cell("T", 0, rows - 3), "press:1", self.cell("T", 8, rows - 3), "release:1"])
        self.capture("pointer-selection")
        self.display.run(["ctrl+shift+v"])
        self.delivery("pointer-selection-pasted", T=b"\x1b[200~Fixture s\x1b[201~")
        divider = "pane-divider:" + self.panes["T"]
        x, y = self.pointer_bounds.wait_for(divider).center
        self.display.run([self.move_at(x, y), "press:1", self.move_at(x - 70, y), "release:1"])
        self.pointer_bounds.wait("divider moved left", lambda b: divider in b and b[divider].center[0] < x - 50)
        def ratio():
            result = self.peer.call("session.view", session_id=self.sid)
            raw = result.get("view", result)
            tab = next(tab for tab in raw["windows"] if tab["window_id"] == self.tabs["T"])
            return tab["layers"][0]["layout"]["split"]["ratio"]
        self.wait(lambda: ratio() < 0.45, "Rex admitted the divider drag in the presented tab")
        emit("presenter-split-ratio", value=ratio())
        self.capture("pointer-divider")
        if recording:
            require(recording.wait(timeout=WAIT) == 0, "X11 recording did not complete")
            self.lab.forget("record", recording.pid)
            shutil.copyfile(clip, self.args.out / "pointer-selection-divider.mp4")
        if self.enabled:
            bounds, self.bounds = self.bounds, self.pointer_bounds
            try:
                self.click(wid, "pane-zoom:" + self.panes["T"])
                self.pointer_bounds.wait_for("pane-zoomed:" + self.panes["T"])
                self.capture("pointer-header-zoom")
                self.click(wid, "pane-zoom:" + self.panes["T"])
                self.pointer_bounds.wait_for("pane-grid:" + self.panes["B"])
            finally:
                self.bounds = bounds
        self.mouse_mode()
        self.display.run([self.cell("T", 2, 2), "click:1", "scroll:1"])
        self.delivery("mouse-reports", T=b"\x1b[<0;3;3M\x1b[<0;3;3m" + b"\x1b[<65;3;3M" * 3)
        self.capture("pointer-mouse-reports")

    def run_pointer_before(self):
        self.start_pointer()
        self.focus(self.presenter)
        stage = self.pointer_bounds.wait_for("float-stage")
        self.display.run([self.pane_point("B"), "click:1"])
        self.capture("pointer-click")
        self.display.run([self.pane_point("T"), "scroll:-16"])
        self.capture("pointer-scrollback")
        row_y = stage.y + stage.h - 61
        left = stage.x + 13
        self.display.run([self.move_at(left, row_y), "press:1", self.move_at(left + 64, row_y), "release:1"])
        self.capture("pointer-selection")
        self.display.run([self.move_at(left, row_y + 20), "keydown:Control_L", "click:1", "keyup:Control_L"])
        self.capture("pointer-link")
        x, y = stage.center
        self.display.run([self.move_at(x, y), "press:1", self.move_at(x - 70, y), "release:1"])
        self.capture("pointer-divider")
        self.display.run([self.move_at(stage.x + 130, stage.y + 12)])
        bounds, self.bounds = self.bounds, self.pointer_bounds
        try:
            self.click(self.presenter, "pane-zoom:" + self.panes["T"])
        finally:
            self.bounds = bounds
        self.capture("pointer-header-zoom")
        self.mouse_mode()
        self.display.run([self.pane_point("T"), "click:1", "scroll:1"])
        self.delivery("presenter-pointer-before")
        self.capture("pointer-mouse-reports")

    def mouse_mode(self):
        (self.lab.dir / "mouse-T").touch()
        self.wait(lambda: (self.lab.dir / "mouse-T.ready").exists(), "mouse fixture ready")
        time.sleep(0.35)

    def run_animation(self):
        self.start_pointer()
        self.focus(self.workspace)
        time.sleep(1)
        start = time.monotonic_ns()
        self.display.run(["ctrl+shift+p"])
        self.bounds.wait_for("palette")
        self.capture("main-palette")
        close = time.monotonic_ns()
        self.display.run(["Escape"])
        self.bounds.wait("palette closed", lambda bounds: "palette" not in bounds)
        time.sleep(0.6)
        paints = read_frames(self.trace.read_text())
        counts = []
        for phase, lo, hi in (("open", start, close), ("close", close, time.monotonic_ns())):
            frames = palette_frames(paints, lo, hi, self.main_surface, self.surface)
            emit("palette-frames", phase=phase, **frames)
            counts.append(frames)
        require(all(c["main"] > 2 for c in counts), "Main did not animate opening and closing the palette")
        require(all(c["presenter"] == c["presenter_stage"] == 0 for c in counts),
                "Main's palette repainted the idle presenter")

        self.display.run(["move:10,860"])
        self.inputs["U"].request.with_suffix(".working").touch()
        self.wait(lambda: "working" in json.dumps(self.peer.call(
            "block.method", session_id=self.sid, block_id=self.panes["U"], method="program_status", args={})),
            "Main's PTY reports Working")
        time.sleep(0.65)
        start = time.monotonic_ns()
        time.sleep(3)
        frames = palette_frames(read_frames(self.trace.read_text()), start, time.monotonic_ns(),
                                self.main_surface, self.surface)
        emit("main-working-frames", **frames)
        require(frames["main"] > 2, "Main did not animate its Working status")
        require(frames["presenter"] == frames["presenter_stage"] == 0,
                "Main's Working status repainted the idle presenter")

    def run_release(self):
        self.start_pointer()
        self.kitty = True
        self.delivery("kitty-ready")
        if self.wayland:
            subprocess.run(["gsettings", "set", "org.gnome.desktop.peripherals.keyboard", "repeat", "false"],
                           env=self.env, check=True, timeout=5)
        else:
            self.display.x.XAutoRepeatOff.argtypes = self.display.x.XFlush.argtypes
            self.display.x.XAutoRepeatOff(self.display.dpy)
            self.display.x.XFlush(self.display.dpy)
        self.focus(self.workspace)
        self.display.run(["keydown:j"])
        try:
            self.delivery("press-before-retirement", U=PRESS)
            self.peer.call("session.close_window", session_id=self.sid, window_id=self.tabs["T"])
            self.retired()
            self.wait(lambda: "post-restore-admitted" in self.trace.read_text(), "Restore view admitted")
            for pane in ("T", "B"):
                self.inputs.pop(pane)
                self.panes.pop(pane)
                self.expected.pop(pane)
        finally:
            self.display.run(["keyup:j"])
        self.wait(lambda: len(self.sample()["U"].data) >= len(PRESS), "PTY release sample")
        self.capture("release-after-retirement")
        self.delivery("release-after-retirement", U=RELEASE)

    def run_repeat(self):
        self.start_pointer()
        self.focus(self.workspace)
        self.display.run(["keydown:F6", "sleep:1.2", "keyup:F6"])
        rows = self.sample()
        byte_counts = {pane: len(row.data) for pane, row in rows.items()}
        self.capture("held-local-send-key")
        emit("held-local-send-key", bytes=byte_counts)
        require(all(not rows[pane].data for pane in ("T", "B", "F")), "repeat reached an unintended PTY")
        require(len(rows["U"].data) > 1 and set(rows["U"].data) == {ord("j")}, "local Send Key did not repeat")


class CommandsLab(MainTabLab):
    request_audit = "--audit-requests"

    def fixtures(self):
        self.inputs = {pane: KeyFixture(self.lab.dir, pane) for pane in ("T", "B", "U")}
        self.expected = dict.fromkeys(self.inputs, b"")
        self.kitty = False

        def layout(pane):
            return self.inputs[pane].layout(pane, self.lab.home)

        seed = self.peer.call("session.create", label=LABELS[0], initial_windows=[
            {"window_label": "Lab Main", "layout": layout("U")},
            {"window_label": "Lab Presented", "layout": {"split": {
                "direction": "horizontal", "ratio": 0.5, "before": layout("T"), "after": layout("B")}}},
        ])
        self.sid = seed["session_id"]
        self.sessions = {LABELS[0]: self.sid}
        self.observe_sessions()
        u, t = seed["initial_windows"]
        self.tabs = {"U": u["window_id"], "T": t["window_id"]}
        self.panes = dict(zip(self.inputs, t["block_ids"] + u["block_ids"], strict=True))
        self.blocks = {LABELS[0]: self.panes["U"]}
        self.choose_pane("T")
        self.choose_pane("U")

    def requests(self):
        from collections import Counter
        return Counter(re.findall(r"\bconn \d+ control up request-name (\S+)$", self.audit.read_text(), re.M))

    def tabs_raw(self):
        view = self.peer.call("session.view", session_id=self.sid)
        return view.get("view", view)["windows"]

    def structure(self):
        return self.inventory()[1], [(tab["window_id"], [
            (layer.get("layer_id"), layer["kind"], layer["layout"], [b["block_id"] for b in layer["blocks"]])
            for layer in tab["layers"]]) for tab in self.tabs_raw()]

    def zoomed(self):
        tab = next(t for t in self.tabs_raw() if t["window_id"] == self.tabs["T"])
        return tab.get("tiled_zoomed_block_id") or tab.get("zoomed_block_id")

    def run_commands(self):
        zoom, find, denied, rename = "ctrl+shift+Return", "ctrl+shift+f", "ctrl+shift+t", "ctrl+shift+F6"
        self.workspace_start(LABELS[0])
        self.move_resize(self.workspace, 35, 105, 745, 620)
        self.workspace_ready(LABELS[0])
        self.wait(lambda: list(self.streams.read().values()).count("data") == 3, "one stream per PTY")
        self.click(self.workspace, "w:" + self.tabs["T"])
        self.showing("T")
        self.wait(lambda: self.view().active == self.tabs["T"], "tab T selected")
        self.wait(lambda: all(o == self.identity for o in self.view().owners.values()), "all PTYs owned by GUI")
        before = self.structure()
        streams = self.streams.read()
        if self.enabled and self.args.command_regression != "single-tab-f7":
            if self.args.commands_before:
                self.open()
            else:
                self.click(self.workspace, "w:" + self.tabs["U"])
                self.showing("U")
                self.wait(lambda: self.view().active == self.tabs["U"], "main tab selected before opening the inactive tab")
                prior = self.view()
                self.open("ctrl+shift+F7")
                after_open = self.view()
                require(after_open.active == prior.active and after_open.focus == prior.focus,
                        "opening the inactive tab changed server focus")
                self.showing("U")
                self.focus(self.workspace)
                self.click(self.workspace, "w:" + self.tabs["T"])
            self.move_resize(self.presenter, 805, 145, 595, 325)
            self.wait(lambda: self.bounds.read().get("presented-close-tab"), "blank main stage")
            self.focus(self.workspace)
            self.capture("blank-and-sidebar")
            self.click(self.workspace, "w:" + self.tabs["U"])
            self.showing("U")
            self.focus(self.presenter)
        else:
            self.focus(self.workspace)
        window = self.presenter or self.workspace
        self.wait(lambda: self.focused() == window, "terminal window focused")
        if self.args.command_regression:
            return self.check_command_regression(self.args.command_regression)
        self.capture("before-shortcut")
        if self.args.commands_before:
            self.display.run([find, "sleep:.4"])
            self.capture("find-unhandled")
            self.display.run([rename, "sleep:.3"])
            self.capture("rename-unhandled")
            require(self.requests()["session.zoom_block"] == 0, "unexpected zoom before testing the shortcut")
            self.display.run([zoom, "sleep:.3"])
            require(self.requests()["session.zoom_block"] == 0, "baseline already handles the zoom shortcut")
            emit("missing-presenter-command", status="reproduced", zoom_requests=0)
            return
        if self.enabled:
            time.sleep(0.6)  # Let both windows settle their PTY sizes before the zero-request check.
            mark = self.requests()
            self.display.run([denied, "sleep:.3"])
            require(self.requests() == mark, "disallowed New Tab sent a request")
            self.delivery("disallowed-shortcut-is-silent")
        record = self.start_clip() if self.args.clip and not self.wayland else None
        if self.enabled:
            self.display.run([find, "sleep:.4", "text:fixture", "sleep:.3"])
            self.capture("find-opens-in-presenter")
            self.display.run(["Escape"])
        start = self.requests()
        self.display.run(["text:alpha"])
        self.delivery("first-split-pane", T=b"alpha")
        self.display.run([zoom])
        self.wait(lambda: self.requests()["session.zoom_block"] == start["session.zoom_block"] + 1, "one zoom request")
        self.wait(lambda: self.zoomed() == self.panes["T"], "presented pane zoomed")
        self.capture("zoomed")
        self.display.run([zoom])
        self.wait(lambda: self.zoomed() is None, "presented pane unzoomed")
        self.display.run(["ctrl+shift+Right"])
        self.wait(lambda: self.view().focus[self.tabs["T"]] == self.panes["B"], "direction focus reached second pane")
        time.sleep(0.6)
        self.display.run(["text:beta"])
        self.delivery("second-split-pane", B=b"beta")
        if not self.enabled:
            self.click(self.workspace, "w:" + self.tabs["U"])
        self.focus(self.workspace)
        self.showing("U")
        self.display.run(["text:gamma"])
        self.delivery("main-pane", U=b"gamma")
        self.capture("exact-input")
        if record:
            child, clip = record
            require(child.wait(timeout=WAIT) == 0, "X11 recording did not complete")
            self.lab.forget("record", child.pid)
            shutil.copyfile(clip, self.args.out / "presenter-commands.mp4")
        counts = self.requests() - start
        require(counts["client.key"] == 14 and counts["session.zoom_block"] == 2, f"unexpected requests: {counts}")
        after = self.structure()
        require(before == after, "session list, tab order or layers changed")
        require(self.streams.read() == streams and self.streams.opened["data"] == 3, "terminal streams changed")
        require(self.gui_clients() == {self.identity: "connected"} and self.attached(self.sid) == {self.identity},
                "expected one GUI client and one direct GUI attachment")
        emit("commands", status="pass", presenter=self.enabled, exact_bytes={p: len(b) for p, b in self.expected.items()},
             requests=dict(sorted(counts.items())), streams=3, gui_clients=1, direct_gui_attachments=1,
             unchanged_structure=True)
        if self.enabled:
            self.focus(self.presenter)
            self.display.run([rename, "sleep:.4"])
            self.capture("rename-opens-in-presenter")
            self.display.run(["text:Lab Renamed", "Return"])
            self.wait(lambda: any(b["block_id"] == self.panes["B"] and b["label"] == "Lab Renamed"
                      for t in self.tabs_raw() for layer in t["layers"] for b in layer["blocks"]),
                      "the second split pane to be renamed")
            self.delivery("rename-keeps-pty-bytes")
            self.capture("renamed")
            start = self.requests()
            prior = self.view()
            self.display.run([RESTORE])
            self.retired()
            self.capture("restored")
            require(self.view().focus == prior.focus and self.view().active == prior.active, "Restore changed server focus")
            requests = self.requests() - start
            require(not any(requests[m] for m in ("session.close_window", "block.close", "session.destroy")),
                    "Restore sent a close request")
            emit("restore", status="pass", close_requests=0)

    def check_command_regression(self, case):
        if case == "single-tab-f7":
            self.peer.call("session.close_window", session_id=self.sid, window_id=self.tabs["U"])
            self.wait(lambda: len(self.view().focus) == 1, "one remaining tab")
            time.sleep(0.8)
            start = self.requests()
            self.display.run(["ctrl+shift+F7", "sleep:.5"])
            require((self.requests() - start)["session.zoom_block"] == 1, "F7 did not reach the configured Zoom shortcut")
            require(self.zoomed() == self.panes["T"], "F7 did not zoom the focused pane")
            require(len(self.windows()) == 1, "F7 opened an extra window")
        elif case == "moved-split":
            hold = {"method": "com.superlogical.terminal.process", "nth": 1, "ms": 3000}
            publish(self.lab.dir / "relay.json", {"hold": hold})
            self.wait(lambda: str(hold) in self.audit.read_text(), "cwd hold armed")
            start = self.requests()
            self.display.run(["ctrl+shift+F4"])
            self.wait(lambda: "captured the held reply" in self.audit.read_text(), "cwd reply held")
            require((self.requests() - start)["session.new_split"] == 0, "split sent before the peer move")
            self.peer.call("session.move_block", session_id=self.sid, block_id=self.panes["T"],
                           anchor_block_id=self.panes["U"], direction="horizontal", side="after", ratio=0.5)
            self.wait(lambda: self.panes["T"] in self.view().panes[self.tabs["U"]], "anchor moved to main tab")
            revision = self.view().revision
            self.wait(lambda: re.search(rf"view session={identity_tag(self.sid)} revision={revision}$",
                                        self.audit.read_text(), re.M), "move announced to client")
            require((self.requests() - start)["session.new_split"] == 0, "split sent before the anchor left the tab")
            time.sleep(3.3)
            require((self.requests() - start)["session.new_split"] == 0, "split sent after the anchor moved")
            require(self.bounds.read().get("toast"), "no failure toast for the cancelled split")
            view = self.view()
            require(set(view.panes[self.tabs["U"]]) == {self.panes["U"], self.panes["T"]} and
                    set(view.panes[self.tabs["T"]]) == {self.panes["B"]}, "a shell was created after the anchor moved")
            emit(case, status="pass", split_requests=0, main_panes=2, presenter_panes=1, failure_toast=True)
            self.wait(lambda: self.view().focus[self.tabs["T"]] == self.panes["B"], "remaining presenter pane focused")
            self.display.run(["ctrl+shift+F4"])
            self.wait(lambda: len(self.view().panes[self.tabs["T"]]) == 2, "new split in the presenter")
            require((self.requests() - start)["session.new_split"] == 1, "expected one split for the new anchor")
            require(set(self.view().panes[self.tabs["U"]]) == {self.panes["U"], self.panes["T"]},
                    "the valid presenter split changed the main tab")
            case = "split-at-current-anchor"
        else:
            self.focus(self.workspace)
            self.display.run(["ctrl+shift+p"])
            self.bounds.wait_for("palette")
            self.display.run(["text:Close Other Tabs", "sleep:.25", "Return"])
            self.bounds.wait_for("palette-row-1")
            hold = {"method": "session.attach", "nth": 1, "ms": 4000}
            publish(self.lab.dir / "relay.json", {"hold": hold})
            self.wait(lambda: str(hold) in self.audit.read_text(), "preflight hold armed")
            start = self.requests()
            self.display.run(["Return"])
            self.wait(lambda: "captured the held reply" in self.audit.read_text(), "bulk close preflight held")
            self.focus(self.presenter)
            self.display.run(["ctrl+shift+F5"])
            self.wait(lambda: self.tabs["T"] not in self.view().focus, "bulk close applied")
            time.sleep(0.7)
            require((self.requests() - start)["session.close_window"] == 1, "bulk and single close both sent")
            require(set(self.view().focus) == {self.tabs["U"]}, "bulk close removed the tab to keep")
        emit(case, status="pass", requests=dict(self.requests() - start))


def trial(args, enabled):
    lab = GuiLab(args.name + ("p" if enabled else "b"))
    for sig in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, lab.interrupt)
    config = 'rex.bind("F6", "pane.send_key", { key = "j" })\n' if args.case == "pointer-repeat" else None
    with fresh_lab(lab, args.rex, restore=True, config=config), ExitStack() as stack:
        if args.backend == "gnome":
            Gnome(lab).start("1440x900", private_system_bus=True, setup_timeout=WAIT)
        else:
            kit.x11_start(lab, f":{200 + secrets.randbelow(30000)}", "1440x900", handle_signals=False)
        path = lab.dir / "config/rex-gui/settings.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        settings = {"onboarded": True, "color_scheme": "light", "pane_headers": "always"}
        pointer = args.case.startswith("pointer")
        if args.case in {"live", "live-before", "sizing"} or pointer:
            settings.update(blink_speed="off", toolbar_layout="above")
        if pointer:
            settings.update(copy_on_select=True, smooth_scrolling=False, link_handling="ctrl_click")
        if args.case == "commands":
            shortcuts = {"pane.rename": ["Ctrl+Shift+F6"]}
            binding = {"moved-split": ("pane.split_right", "Ctrl+Shift+F4"),
                       "bulk-single-close": ("tab.close", "Ctrl+Shift+F5"),
                       "single-tab-f7": ("pane.zoom", "Ctrl+Shift+F7")}.get(args.command_regression)
            if binding:
                shortcuts[binding[0]] = [binding[1]]
            settings.update(toolbar_layout="left", sidebar_width=220, blink_speed="off", shortcuts=shortcuts)
        public = args.case in {"public", "public-before"}
        if public:
            settings.update(blink_speed="off", shortcuts={"tab.close": ["Ctrl+Shift+F5"],
                                                         "session.close": ["Ctrl+Shift+F6"]})
            if enabled:
                second_host = GuiLab(args.name + "h")
                stack.enter_context(fresh_lab(second_host, args.rex))
                settings["remote_hosts"] = [{"id": "lab-satellite", "name": "Lab Satellite",
                                             "address": kit.endpoint(second_host, False)}]
        if args.chrome:
            settings.update(toolbar_layout=args.chrome, sidebar_width=250)
        elif args.sidebar:
            settings.update(toolbar_layout="left")
        if args.case == "main-new-tab":
            fixture = KeyFixture(lab.dir, "N")
            settings["startup_command"] = shlex.join(fixture.layout("N", lab.home)["block"]["options"]["command"])
        path.write_text(json.dumps(settings))
        shelf = args.case in {"shelf", "shelf-before"}
        live = args.case in {"live", "live-before", "sizing"}
        keys = args.case != "lifetime" and not live
        driver = {"main-tab": MainTabLab, "main-new-tab": MainTabLab, "main-close-others": MainTabLab,
                  "main-close-panes": MainTabLab, "shelf": ShelfLab, "shelf-before": ShelfLab, "lifetime": PresenterLab,
                  "live": LiveLab, "live-before": LiveLab, "commands": CommandsLab}
        if args.case == "sizing":
            from presenter_sizing import SizingLab
            driver["sizing"] = SizingLab
        if public:
            from presenter_public import PublicTabLab
            driver[args.case] = PublicTabLab
        app = (PointerLab if pointer else driver.get(args.case, KeysLab))(lab, args, enabled, stack)
        if public and enabled:
            app.second_host = second_host
        if args.case == "pointer-animation" and app.wayland:
            subprocess.run(["gsettings", "set", "org.gnome.desktop.interface", "enable-animations", "true"],
                           env=app.env, check=True, timeout=5)
        if not app.wayland:
            bus_log = lab.dir / "logs/dbus-address"
            with bus_log.open("wb") as output:
                bus = lab.spawn("dbus", ["dbus-daemon", "--session", "--nofork", "--print-address=1",
                                        f"--address=unix:path={lab.run}/bus"], lab.env(), stdout=output)
            app.env["DBUS_SESSION_BUS_ADDRESS"] = lab.wait(lambda: bus_log.read_text().strip(), WAIT, "private bus", bus)
            if not keys or public:
                wm = lab.spawn("wm", [args.wm], app.env)
                lab.wait(lambda: "_GTK_FRAME_EXTENTS" in app.xprop("-root", "_NET_SUPPORTED"), WAIT,
                         "X11 window manager advertising client-side decorations", wm)
        app.display = stack.enter_context(kit.backend(lab, gnome_timeout=8))
        if not app.wayland:
            stack.callback(app.display.release_held)
        app.server_peer()
        emit("server", mode=app.mode, version=app.peer.call("server.version")["rex_version"],
             revision=app.peer.selected_revision)
        app.fixtures()
        app.relay_up()
        if public:
            return app.run_public()
        if live:
            return app.run_live()
        if shelf:
            return app.run_shelf()
        if pointer:
            return {"pointer-animation": app.run_animation, "pointer-release": app.run_release,
                    "pointer-repeat": app.run_repeat, "pointer-before": app.run_pointer_before}.get(args.case, app.run_pointer)()
        if args.case == "main-tab":
            return app.run_main_tab()
        if args.case == "commands":
            return app.run_commands()
        if args.case in {"main-new-tab", "main-close-others", "main-close-panes"}:
            return app.run_main_action()
        if keys:
            return app.run_before() if args.case == "keys-before" else app.run_keys()
        return app.chrome_case() if args.chrome else app.run_cases()


def main():
    if len(sys.argv) == 4 and sys.argv[1] == "--fixture":
        KeyFixture(Path(sys.argv[2]), sys.argv[3]).serve()
        return 0
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="short unused lab name")
    parser.add_argument("--bin", type=lambda p: Path(p).resolve(strict=True), required=True)
    parser.add_argument("--rex", type=Path, required=True)
    parser.add_argument("--backend", choices=("x11", "gnome"), required=True)
    parser.add_argument("--revision", type=int, choices=range(kit.API_MIN_REVISION, kit.API_MAX_REVISION + 1), required=True)
    parser.add_argument("--api-revision", type=kit.api_revision, help="optional revision cap; omit for default negotiation")
    parser.add_argument("--clip", action="store_true", help="record the interaction on X11")
    parser.add_argument("--shelf-overflow", action="store_true", help="check the shelf's overflow list")
    parser.add_argument("--sidebar", action="store_true", help="choose the main tab from the sidebar instead of the toolbar")
    parser.add_argument("--case", choices=("lifetime", "keys", "keys-before", "shelf", "shelf-before", "main-tab",
                                           "main-new-tab", "main-close-others", "main-close-panes", "live", "live-before",
                                           "sizing", "pointer", "pointer-before", "pointer-ordinary", "pointer-animation",
                                           "pointer-release", "pointer-repeat", "commands", "public", "public-before"),
                        default="lifetime")
    command_modes = parser.add_mutually_exclusive_group()
    command_modes.add_argument("--commands-before", action="store_true", help="reproduce missing presenter commands")
    command_modes.add_argument("--no-presenter", action="store_true", help="run the commands in one ordinary window")
    command_modes.add_argument("--command-regression", choices=("moved-split", "bulk-single-close", "single-tab-f7"),
                               help="check one presenter command regression")
    parser.add_argument("--wm", default="xfwm4", help="X11 window manager with CSD support for private Xvfb")
    parser.add_argument("--chrome", choices=("above", "below", "left"), help="check presented tab controls in this layout")
    parser.add_argument("--out", type=lambda p: Path(p).resolve(), required=True, help="fresh evidence directory")
    args = parser.parse_args()
    if (args.commands_before or args.no_presenter or args.command_regression) and args.case != "commands":
        parser.error("command modes require --case commands")
    if args.chrome and args.case not in {"lifetime", "public", "public-before"}:
        parser.error("--chrome requires a lifetime or public action case")
    if args.case in {"public", "public-before"} and not args.chrome:
        args.chrome = "above"
    if args.shelf_overflow and args.case not in {"shelf", "shelf-before"}:
        parser.error("--shelf-overflow requires a shelf case")
    if args.sidebar and args.case != "main-tab":
        parser.error("--sidebar requires --case main-tab")
    try:
        args.rex = dedicated_server(args.rex)
        binary = args.bin.read_bytes()
        require(all(key in binary for key in (b"REX_RUNTIME_DIR", b"REX_LAB_PRESENTER")),
                "use a rex-gui build with --features terminal-bench")
        require(not args.out.is_relative_to(GuiLab(args.name).dir.parent), "evidence must be outside the lab")
        args.out.mkdir(parents=True, exist_ok=False)
        emit("run", backend=args.backend, binary_sha256=digest(args.bin), expected_revision=args.revision,
             driver="lavapipe")
        if args.case == "lifetime" and not args.chrome:
            baseline = trial(args, False)
            presented = trial(args, True)
            compare(baseline, presented)
            emit("baseline-comparison", status="pass", checkpoints=list(baseline))
        else:
            trial(args, args.case not in {"pointer-ordinary", "public-before"} and not args.no_presenter)
        emit("teardown", status="pass")
    except (BenchError, Failed, ProbeFailure, OSError, subprocess.SubprocessError, ValueError) as error:
        emit("failure", status="fail", error=str(error))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
