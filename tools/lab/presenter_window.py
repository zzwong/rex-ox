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
from resume_audit import block_tag
from smoke import BoundsFile, Failed
from xtest import INT, XID
from terminal_bench import BenchError, Events

WAIT = 20
COLD_GRID_WAIT = 3
OPEN, RESTORE, OPEN_LAYER = "ctrl+shift+F8", "ctrl+shift+F9", "ctrl+shift+F10"
LABELS = ("Lab Alpha", "Lab Beta")
MINIMUM = (460, 96)

def build_delayed_clipboard(lab):
    source = Path(__file__).with_name("presenter_clipboard.c")
    binary = lab.dir / "presenter-clipboard"
    flags = shlex.split(subprocess.check_output(["pkg-config", "--cflags", "--libs", "gtk4"], text=True))
    subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", str(source), "-o", str(binary), *flags],
                   check=True, env=lab.env(), timeout=WAIT)
    return binary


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
    for case, before in baseline.items():
        after = presented[case]
        if "presenter_geometry" in after:
            # These grids belong to different native windows. Compare them
            # between presenter runs at the same geometry, not to Main here.
            before = {key: value for key, value in before.items() if key != "grid"}
            after = {key: value for key, value in after.items() if key not in {"grid", "presenter_geometry"}}
        require(before == after, f"{case}: one-window baseline {before} != {after}")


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
        emit("welcome", mode=self.mode, handshake=handshake, revision=welcomes[-1][1], workspace=self.workspace)
        self.stage_sample(label, blank)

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
        main = BoundsFile(self.bounds.path, window=self.workspace_paint_id)
        main.wait("blank stage without terminal controls", lambda b: "presented-close-tab" in b and header not in b)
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

    def wait_for_restored_grid(self, label, expected):
        fixture = self.fixtures_by_name[label]
        deadline = time.monotonic() + COLD_GRID_WAIT
        last = None

        def restored():
            nonlocal last
            last = fixture.sample(deadline, self.lab.check_interrupt).grid
            return last == expected

        try:
            self.lab.wait(restored, COLD_GRID_WAIT, "restored workspace PTY grid", self.child)
        except (BenchError, ValueError) as error:
            actual = "no sample" if last is None else f"{last[0]}×{last[1]}"
            raise ProbeFailure(f"cold-relaunch: expected PTY grid {expected[0]}×{expected[1]}, "
                               f"last observed {actual}: {error}") from error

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
            if self.presenter:
                snap["presenter_geometry"] = list(self.rect(self.presenter)[2:])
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

    def pane_window(self):
        # Pane windows have pane titles, not the tab presenter's title prefix.
        windows = [row[0] for row in self.windows() if row[1] == self.child.pid and row[0] != self.workspace]
        require(len(windows) <= 1, "more than one pane window")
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

    def start_clip(self, seconds=5):
        clip, progress = self.lab.dir / "presenter-clip.mp4", self.lab.dir / "record-progress"
        child = self.lab.spawn("record", ["ffmpeg", "-loglevel", "error", "-nostdin", "-progress",
            str(progress), "-f", "x11grab", "-framerate", "15", "-video_size", "1440x900",
            "-i", self.env["DISPLAY"], "-t", str(seconds), "-an", "-c:v", "libx264", "-preset", "ultrafast",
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
        self.click(self.presenter, f"presenter:{self.surface}:close")
        self.retired()
        self.stage_sample(label)
        expect_preserved()
        emit("title-close", mode=self.mode, status="pass", close_requests=0)

        open_alongside()
        self.stage_sample(label, blank=True)
        idle_width = self.bounds.wait_for(close_button).w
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
        # The first paint can precede the workspace's first PTY resize.
        self.wait_for_restored_grid(LABELS[1], tuple(self.samples["session-switch"]["grid"]))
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
            if mouse and not pointer_mode.exists():
                os.write(1, b"\x1b[?1002l\x1b[?1006l")
                mouse = False
                pointer_mode.with_suffix(".ready").unlink(missing_ok=True)
            paint = self.request.with_suffix(".paint")
            if (record := read_record(paint)) is not None:
                paint.unlink()
                os.write(1, f"\r\nRXBENCH{record[0]:08d} Fresh lab output\r\n".encode())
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
            elif fresh and not request[1] and kitty:
                os.write(1, b"\x1b[<u")
                kitty = False
            if select.select([0], [], [], 0 if fresh else POLL)[0]:
                chunk = os.read(0, 4097 - len(data))
                if not chunk:
                    return
                data += chunk
                require(len(data) <= 4096, "PTY received too many bytes")
                # Display printable fixture bytes, never interpret input as screen control sequences.
                visible = "".join(chr(byte) if 32 <= byte < 127 else "." for byte in data)
                os.write(1, f"\x1b[2K\rReceived {len(data)} bytes: {visible}".encode())
            if fresh:
                self.sequence = request[0]
                publish(self.ack, [self.sequence, data.hex(), list(os.get_terminal_size(0)), kitty])


def paste_race_suffix(actual, expected):
    require(actual.keys() == expected.keys(), "a PTY sample is missing")
    require(actual["F"].startswith(expected["F"]), "deferred Paste changed existing input")
    suffix = actual["F"][len(expected["F"]):]
    require(suffix in (b"", b"\x1b[200~delayed lab paste\x1b[201~"), "deferred Paste was partial or duplicated")
    require(all(actual[p] == data for p, data in expected.items() if p != "F"),
            "deferred Paste reached a different PTY")
    return suffix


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
                           env=dict(self.env, GSETTINGS_BACKEND="keyfile"), check=True, timeout=5)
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
    request_audit = "--audit-size-requests"
    window_of_presenter = PresenterLab.pane_window

    def workspace_start(self, label=None):
        super().workspace_start(label)
        self.main_surface = self.wait(lambda: next((wid for _, role, wid, _ in
            read_frames(self.trace.read_text()) if role == "workspace"), None), "main paint ID")
        self.bounds = BoundsFile(self.bounds.path, window=self.main_surface)

    def fresh_float_paint(self, window, token):
        start = time.monotonic_ns()
        publish(self.inputs["F"].request.with_suffix(".paint"), [token])
        seen = self.wait(lambda: marker_windows(self.events, token, start), "fresh float marker")
        require(seen == {window}, "float marker painted in the wrong window")

    def shelf_phase(self, phase, before, expected, grid, state):
        require(self.wait_grid() == grid, f"{phase}: wrong float PTY grid")
        require(self.shelf_state() == state, f"{phase}: server state or streams changed")
        wire = self.audit.read_text()
        actual = re.findall(r"\brequest-name (.+)$", wire[before:], re.M)
        actual = [line.replace(f"block={block_tag(self.panes['F'])}", "pane=F") for line in actual]
        require(actual == expected, f"{phase}: expected {expected}; saw {actual}")
        emit(phase, status="pass", requests=actual, grid=grid)
        return len(wire)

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
        self.move_resize(self.workspace, 45, 115, 780, 580)
        self.workspace_ready(LABELS[0])
        def main_size():
            if self.wayland:
                return self.wid_eval(self.workspace, "[w.get_frame_rect().width,w.get_frame_rect().height]")
            return self.display.window_size(self.workspace)

        self.wait(lambda: tuple(main_size()) == (780, 580), "fixed Main geometry")
        self.wait_grid("T")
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
        before = len(self.audit.read_text())
        record = self.start_clip() if self.args.clip and not self.wayland else None
        self.open(OPEN_LAYER)
        presenter = BoundsFile(self.bounds.path, window=self.surface)
        pane = "pane-cell:" + self.panes["F"]
        presenter.wait_for(pane)
        self.focus(self.workspace)
        self.bounds.wait_gone(card)
        self.bounds.wait_gone(pane)
        if self.args.case == "shelf-before":
            require(capsule not in self.bounds.read(), "the baseline already draws a capsule")
            self.capture("loan-before")
            if self.args.shelf_overflow:
                self.open_shelf_overflow("overflow-before")
            emit("missing-capsule", status="reproduced")
            return
        self.bounds.wait_for(capsule)
        self.fresh_float_paint(self.surface, 87000001)
        before = self.shelf_phase("shelf-open", before, [], grid, original)

        from presenter_sizing import LAYOUT

        def resized_layout(since):
            for line in reversed(self.trace.read_text().splitlines()):
                if (m := LAYOUT.fullmatch(line)) and int(m[1]) >= since and (int(m[2]), m[3]) == (
                        self.surface, self.panes["F"]):
                    target = int(m[4]), int(m[5])
                    if target != grid:
                        return target

        def resize_request(size):
            return f"block.method/resize pane=F grid={size[0]}x{size[1]}"

        start = time.monotonic_ns()
        self.move_resize(self.presenter, 820, 135, 530, 245)
        resized = self.wait(lambda: resized_layout(start), "new float layout in the pane window")
        self.fresh_float_paint(self.surface, 87000002)
        before = self.shelf_phase("shelf-resize", before, [resize_request(resized)], resized, original)
        self.capture("loan-after")
        x, y, _, _ = self.rect(self.workspace)
        tx, ty = self.bounds.wait_for(capsule).center
        # A Wayland surface can receive pointer enter without a motion event.
        self.display.run([f"move:{x + tx - 10},{y + ty}", f"move:{x + tx},{y + ty}"])
        self.bounds.wait_for("lent-float-tooltip")
        self.capture("tooltip-after")
        admissions = self.trace.read_text().count(f" post-restore-admitted {self.main_surface}\n")
        if self.args.shelf_overflow:
            self.open_shelf_overflow("overflow-after")
            self.click(self.workspace, "palette-row-0")
        else:
            self.click(self.workspace, capsule)
        self.retired()
        self.bounds.wait_gone(capsule)
        self.bounds.wait_for(pane)
        self.wait(lambda: self.bounds.read().get(card) == old_card, "float to return at its original bounds")
        self.wait(lambda: self.trace.read_text().count(f" post-restore-admitted {self.main_surface}\n") > admissions,
                  "Main to admit the ordered Restore view")
        self.fresh_float_paint(self.main_surface, 87000003)
        # The picker refreshes inventory; the Restore view fences subsequent input.
        expected = ["session.list"] if self.args.shelf_overflow else []
        self.shelf_phase("shelf-restore", before, [*expected, "session.view", resize_request(grid)], grid, original)
        self.capture("card-restored")
        if record:
            child, clip = record
            require(child.wait(timeout=WAIT) == 0, "X11 recording did not complete")
            self.lab.forget("record", child.pid)
            shutil.copyfile(clip, self.args.out / "show-and-restore.mp4")
        require(self.focused() == self.workspace, "Restore did not leave Main focused")
        self.display.run(["text:restored"])
        self.delivery("returned-pane-keeps-its-program", F=b"restored")
        emit("capsule-restore", status="pass", grid=list(grid),
             desktop="native-wayland" if self.wayland else "x11", streams=len(self.panes),
             connected_guis=1, direct_gui_attachments=1, same_server_view=True, same_card=True,
             overflow=self.args.shelf_overflow)

    def open_shelf_overflow(self, shot):
        self.click(self.workspace, "minimized-floats-overflow")
        self.bounds.wait_for("palette-row-0")
        self.capture(shot)

    def wait_grid(self, pane="F"):
        previous, since = None, 0

        def settled():
            nonlocal previous, since
            grid = self.sample()[pane].grid
            if grid != previous:
                previous, since = grid, time.monotonic()
            return time.monotonic() - since > 0.6 and grid

        return self.wait(settled, f"{pane} PTY grid to settle")

    def shelf_state(self):
        return (self.peer.call("session.view", session_id=self.sid), self.attached(self.sid), self.gui_clients(),
                self.streams.read(), self.streams.opened.copy())


class PaneWindowLab(KeysLab):
    request_audit = "--audit-ownership"

    def __init__(self, lab, args, enabled, stack):
        super().__init__(lab, args, enabled, stack)
        self.env["REX_LAB_PRESENTER"] = "0"

    def fixtures(self):
        super().fixtures()
        if self.args.case == "pane-window-lifetime":
            self.satellite = GuiLab(self.args.name + "s")
            self.stack.enter_context(fresh_lab(self.satellite, self.args.rex))
            self.satellite_peer = self.stack.enter_context(ControlPeer(
                self.satellite.sock, self.args.revision, "satellite-reader",
                expected_pid=self.satellite.children["server"].pid, check_interrupt=self.lab.check_interrupt))
            self.satellite_input = KeyFixture(self.satellite.dir, "Satellite")
            created = self.satellite_peer.call("session.create", label="Lab Satellite", initial_windows=[
                {"window_label": "Satellite", "layout": self.satellite_input.layout("Satellite", self.satellite.home)}])
            self.satellite_sid = created["session_id"]
            self.satellite_tab = created["initial_windows"][0]["window_id"]
            self.satellite_block = single_block(created["initial_windows"][0])
            self.satellite_peer.call("session.attach", session_id=self.satellite_sid)
            path = self.lab.dir / "config/rex-gui/settings.json"
            settings = json.loads(path.read_text())
            settings.update(toolbar_layout="left", sidebar_width=245, remote_hosts=[{
                "id": "lab-satellite", "name": "Lab Satellite", "address": kit.endpoint(self.satellite, False)}])
            path.write_text(json.dumps(settings))

    def workspace_start(self, label=None):
        super().workspace_start(label)
        self.workspace_surface = self.wait(lambda: next((wid for _, role, wid, _ in
            reversed(read_frames(self.trace.read_text())) if role == "workspace"), None), "main paint ID")
        # The same pane cell ID is reported in both windows as the pane changes surfaces.
        self.bounds = BoundsFile(self.bounds.path, window=self.workspace_surface)

    window_of_presenter = PresenterLab.pane_window

    def at(self, wid, rect, button, *, left=False):
        x, y, _, _ = self.rect(wid)
        tx, ty = rect.center
        if left:
            tx = rect.x + 18
        # Let a newly entered surface receive motion before the press.
        self.display.run([f"move:{x + tx + 4},{y + ty}", "sleep:.12", f"move:{x + tx},{y + ty}",
                          "sleep:.12", f"press:{button}", "sleep:.12", f"release:{button}"])

    def named_click(self, wid, bounds, name):
        self.at(wid, bounds.wait_for(name), 1)

    def palette_row(self, query, row=0):
        self.focus(self.workspace)
        self.display.run(["ctrl+shift+p"])
        self.bounds.wait_for("palette")
        self.display.run(["text:" + query])
        self.click(self.workspace, f"palette-row-{row}")
        self.bounds.wait_gone("palette")

    def restore_count(self):
        return self.trace.read_text().count(f" post-restore-admitted {self.workspace_surface}\n")

    def wait_for_retired_view(self):
        self.wait(lambda: self.restore_count() > self.restore_admissions, "main window admitted the Restore view")

    def expose(self, source):
        self.focus(self.workspace)
        self.restore_admissions = self.restore_count()
        after = time.monotonic_ns()
        if source in {"menu", "header-menu"}:
            if source == "header-menu":
                header = "float-header:" + self.card.removeprefix("float-card:")
                self.at(self.workspace, self.bounds.wait_for(header), 3, left=True)
            else:
                def painted_in_card():
                    rows = self.bounds.read()
                    cell, card = rows.get("pane-cell:" + self.panes["F"]), rows.get(self.card)
                    if cell and card:
                        x, y = cell.center
                        if card.x < x < card.x + card.w and card.y < y < card.y + card.h:
                            return cell
                    return None
                cell = self.wait(painted_in_card, "float's terminal bounds inside its card")
                self.at(self.workspace, cell, 3)
            self.click(self.workspace, "show-pane-window")
        else:
            view = self.view()
            if view.focus.get(view.active) != self.panes["F"]:
                self.select_pane("F")
                time.sleep(.35)
            self.palette_row("Show Pane in Its Own Window")
        self.presenter = self.wait(self.window_of_presenter, f"pane window to map from {source}")
        self.native(self.presenter)
        self.surface = self.wait(lambda: self.read_presenter(after, "ready"), "pane window paint ID")
        self.pane_bounds = BoundsFile(self.bounds.path, window=self.surface)
        self.pane_bounds.wait_for("pane-cell:" + self.panes["F"])
        self.bounds.wait_for(self.capsule)
        self.bounds.wait_gone(self.card)

    def restore(self, source):
        if source == "capsule":
            self.focus(self.workspace)
            self.click(self.workspace, self.capsule)
        elif source == "palette":
            self.palette_row("Restore Pane to This Window")
        else:
            self.focus(self.presenter)
            button = f"presenter:{self.surface}:{source}"
            self.named_click(self.presenter, self.pane_bounds, button)
        self.retired()
        self.bounds.wait_for(self.card)
        self.bounds.wait_gone(self.capsule)
        self.wait_for_retired_view()
        emit("pane-restore", source=source, status="pass")

    def copy_and_find(self):
        self.focus(self.presenter)
        cell = self.pane_bounds.wait_for("pane-cell:" + self.panes["F"])
        x, y, _, _ = self.rect(self.presenter)
        self.display.run([f"move:{x + cell.x + 1},{y + cell.center[1]}", "sleep:.15", "press:1",
                          f"move:{x + cell.x + 3 * cell.w - 1},{y + cell.center[1]}", "sleep:.15", "release:1"])
        self.pane_menu_click(0)
        # Paste the clipboard back into the fixture so neither backend needs an off-focus selection reader.
        self.pane_menu_click(1)
        self.delivery("copied-selection", F=b"\x1b[200~Lab\x1b[201~")
        self.pane_menu_click(2)
        self.display.run(["sleep:.3", "text:input fixture"])
        self.pane_bounds.wait_for("pane-window-find-match")
        self.display.run(["Escape"])
        self.pane_bounds.wait_gone("pane-window-find-match")
        self.delivery("selected-copied-and-found-in-pane-window")

    def pane_menu(self):
        self.focus(self.presenter)
        self.at(self.presenter, self.pane_bounds.wait_for("pane-cell:" + self.panes["F"]), 3)
        self.pane_bounds.wait_for("context-menu")

    def menu_row_visible(self, index):
        rows = self.pane_bounds.read()
        row, menu = rows.get(f"pane-window-menu:{index}"), rows.get("context-menu")
        if row is None or menu is None:
            return False
        _, _, width, height = self.rect(self.presenter)
        return (0 <= row.x and row.x + row.w <= width and 0 <= row.y and row.y + row.h <= height
                and menu.y <= row.y and row.y + row.h <= menu.y + menu.h)

    def pane_menu_click(self, index, *, opened=False):
        if not opened:
            self.pane_menu()
        for _ in range(12):
            if self.menu_row_visible(index):
                break
            menu = self.pane_bounds.wait_for("context-menu")
            x, y, _, _ = self.rect(self.presenter)
            self.display.run([f"move:{x + menu.center[0]},{y + menu.center[1]}", "scroll:1", "sleep:.15"])
        require(self.menu_row_visible(index), f"pane menu row {index} is not pointer reachable")
        self.named_click(self.presenter, self.pane_bounds, f"pane-window-menu:{index}")

    def terminal_menu_controls(self):
        self.pane_menu_click(3)
        self.pane_menu_click(0, opened=True)
        self.delivery("pointer-select-all")
        self.pane_menu_click(3)
        self.pane_menu_click(1, opened=True)
        self.display.run(["ctrl+a", "text:Lab Named Pane", "enter"])
        self.wait(lambda: any(wid == self.presenter and "Lab Named Pane" in title
                  for wid, _, title, _ in self.windows()), "pane rename reflected in the native title")
        self.delivery("pointer-rename")
        for index, action in ((3, "clear"), (4, "reset")):
            self.pane_menu_click(3)
            self.pane_menu_click(index, opened=True)
            self.delivery("pointer-" + action)
        emit("terminal-submenu-pointer", status="pass", actions=["select-all", "rename", "clear", "reset"])

    def chrome_controls(self):
        self.focus(self.presenter)
        original = tuple(self.rect(self.presenter)[2:])
        controls = self.pane_bounds.read()
        maximize = f"presenter:{self.surface}:max"
        minimize = f"presenter:{self.surface}:min"
        actions = []
        if maximize in controls:
            self.named_click(self.presenter, self.pane_bounds, maximize)
            self.wait(lambda: tuple(self.rect(self.presenter)[2:]) != original, "pane window maximized by pointer")
            self.named_click(self.presenter, self.pane_bounds, maximize)
            self.wait(lambda: tuple(self.rect(self.presenter)[2:]) == original, "pane window unmaximized by pointer")
            actions += ["maximize", "unmaximize"]
        if minimize in controls:
            self.named_click(self.presenter, self.pane_bounds, minimize)
            self.wait(lambda: any(wid == self.presenter and minimized for wid, _, _, minimized in self.windows()),
                      "pane window minimized by pointer")
            Trial.focus(self, self.presenter)
            self.wait(lambda: any(wid == self.presenter and not minimized for wid, _, _, minimized in self.windows()),
                      "pane window unminimized")
            actions.append("minimize")
        emit("pane-window-chrome-pointer", status="pass", actions=actions)

    def narrow_title_controls(self, layer, original_bounds, grid, requests):
        self.peer.call("session.resize_layer", session_id=self.sid, layer_id=layer,
                       bounds=[0.25, 0.18, 0.10, 0.48])
        def narrow_card(rows):
            card = rows.get(self.card)
            return card if card and card.w == 80 else None
        card = self.bounds.wait("float at the 80 px drawing floor", narrow_card)
        for returned in ("restore", "close"):
            time.sleep(.65)
            before, seq = grid(), len(requests())
            self.expose("palette")
            time.sleep(.65)
            require(grid() == before and not requests()[seq:], "opening a narrow float resized its terminal")
            prefix = f"presenter:{self.surface}:"
            buttons = {key: self.pane_bounds.wait_for(prefix + key) for key in ("min", "max", "close", "restore")}
            _, _, width, height = self.rect(self.presenter)
            for key, bounds in buttons.items():
                require(0 <= bounds.x < bounds.x + bounds.w <= width
                        and 0 <= bounds.y < bounds.y + bounds.h <= height, f"narrow {key} is clipped")
            left = self.args.buttons_left
            require(all((bounds.center[0] < buttons["restore"].center[0]) == left
                        for key, bounds in buttons.items() if key != "restore"), "unexpected window button placement")
            if returned == "restore":
                self.capture("narrow-title-controls")
                self.chrome_controls()
            self.restore(returned)
            self.wait(lambda: grid() == before, "narrow pane returned at its original grid")
        emit("narrow-title-controls", status="pass", card_width=card.w, button_side="left" if left else "right",
             controls=["minimize", "maximize", "unmaximize", "restore", "close"], opening_preserves_grid=True)
        self.peer.call("session.resize_layer", session_id=self.sid, layer_id=layer, bounds=original_bounds)
        self.bounds.wait("restored float width", lambda rows: (r := rows.get(self.card)) and r.w > card.w)

    def short_menu(self, kind):
        self.pane_menu()
        self.display.run(["End"])
        self.wait(lambda: self.menu_row_visible(7), "keyboard reveal of the last pane menu row")
        self.capture(kind + "-menu-keyboard")
        if kind == "small-float":
            self.display.run(["Escape"])
            self.pane_bounds.wait_gone("context-menu")
            self.pane_menu()
            self.pane_menu_click(6, opened=True)
        else:
            # At this height a full wheel notch can skip an entire row.
            self.display.run(["Up", "Up"])
            self.wait(lambda: self.menu_row_visible(5), "keyboard reveal of Dock Pane")
            self.named_click(self.presenter, self.pane_bounds, "pane-window-menu:5")
        self.retired()
        self.wait_for_retired_view()
        emit(kind + "-menu", status="pass", keyboard_reveal=True,
             pointer_action="minimize" if kind == "small-float" else "dock")

    def mouse_reports(self, arrangement):
        self.focus(self.presenter)
        marker = self.lab.dir / "mouse-F"
        marker.touch()
        self.wait(lambda: marker.with_suffix(".ready").exists(), "mouse fixture ready")
        try:
            time.sleep(.35)
            self.named_click(self.presenter, self.pane_bounds, "pane-cell:" + self.panes["F"])
            self.delivery(f"{arrangement}-mouse", F=b"\x1b[<0;1;1M\x1b[<0;1;1m")
        finally:
            marker.unlink(missing_ok=True)
            self.wait(lambda: not marker.with_suffix(".ready").exists(), "mouse fixture disabled")
            time.sleep(.2)

    def full_input(self):
        for tab, arrangement in (("U", "same-tab"), ("T", "other-tab")):
            self.focus(self.workspace)
            self.click(self.workspace, "pill:" + self.tabs[tab])
            self.bounds.wait_for("pane-cell:" + self.panes[tab])
            self.named_click(self.workspace, self.bounds, "pane-cell:" + self.panes[tab])
            self.wait(lambda: self.view().active == self.tabs[tab]
                      and self.view().focus[self.tabs[tab]] == self.panes[tab], "main tile focused")
            baseline = self.peer_state()
            self.delivery(f"{arrangement}-text-and-paste",
                          **{tab: self.enter(self.workspace, "tile", "main paste"),
                             "F": self.enter(self.presenter, "float", "pane paste")})
            self.kitty = True
            self.delivery(f"{arrangement}-kitty-enabled")
            self.focus(self.presenter)
            self.display.run(["j"])
            self.focus(self.workspace)
            self.display.run(["j"])
            self.delivery(f"{arrangement}-kitty-pairs", **{tab: PRESS + RELEASE, "F": PRESS + RELEASE})
            self.mouse_reports(arrangement)
            require(self.peer_state() == baseline, "pane input changed peer focus, tab or layout")
            self.kitty = False
            self.delivery(f"{arrangement}-complete")
            time.sleep(.2)
            emit("full-input-arrangement", arrangement=arrangement, status="pass",
                 exact_byte_set=["text", "bracketed-paste", "kitty-press-release", "mouse-press-release"],
                 peer_state_unchanged=True)
        self.focus(self.workspace)
        self.click(self.workspace, "pill:" + self.tabs["U"])
        self.bounds.wait_for(self.capsule)

    def peer_state(self):
        view = self.peer.call("session.view", session_id=self.sid)
        view = view.get("view", view)
        return {"active": view["active_window_id"], "tabs": [
            {"id": w["window_id"], "focus": w["focused_block_id"], "layers": [
                {key: layer.get(key) for key in ("layer_id", "bounds", "state", "layout")}
                for layer in w["layers"]]} for w in view["windows"]]}

    def clipboard_restore_race(self):
        self.expose("palette")
        root = self.lab.dir / "clipboard-gate"
        def flag(suffix):
            return root.with_suffix("." + suffix)
        child = self.lab.spawn("delayed-clipboard", [str(build_delayed_clipboard(self.lab)), str(root)],
                               dict(self.env, GDK_BACKEND="wayland" if self.wayland else "x11"))
        try:
            if self.wayland:
                helper = self.window(child.pid, "Lab clipboard gate")
                self.focus(helper)
                x, y, width, height = self.rect(helper)
                self.display.run([f"move:{x + width // 2 - 5},{y + height // 2}", "sleep:.2",
                                  f"move:{x + width // 2},{y + height // 2}", "sleep:.2",
                                  "press:1", "sleep:.15", "release:1"])
            self.lab.wait(lambda: flag("ready").exists(), WAIT, "gated clipboard owner", child)
            self.focus(self.presenter)
            time.sleep(.3)
            prefetched = flag("requested").exists()
            self.pane_menu()
            after = time.monotonic_ns()
            self.pane_menu_click(1, opened=True)
            self.pane_bounds.wait_gone("context-menu")
            self.lab.wait(lambda: flag("requested").exists(), WAIT, "clipboard transfer pending", child)
            # GNOME can request the source before the GUI runs Paste. Require a reservation from the GUI itself.
            def reserved():
                return any(int(line.split()[0]) >= after for line in self.trace.read_text().splitlines()
                           if line.endswith(" handoff-input pane-window-clipboard-pending paste"))
            self.wait(reserved, "GUI pane window reserved an asynchronous clipboard paste")
            self.delivery("public-paste-pending-before-restore")
            require(not flag("sent").exists(), "clipboard bytes escaped the gate")
            self.restore("restore")
            require(not flag("sent").exists(), "clipboard bytes arrived before Restore")
            flag("release").touch()
            self.lab.wait(lambda: flag("sent").exists(), WAIT, "clipboard bytes released after Restore", child)
            time.sleep(.8)
            suffix = paste_race_suffix({p: row.data for p, row in self.sample().items()}, self.expected)
            self.delivery("public-paste-restore-race", F=suffix)
            emit("native-clipboard-race", status="pass", public_dispatch=True, gui_paste_reserved=True,
                 restore_before_bytes=True, result="original-pane" if suffix else "discarded",
                 compositor_prefetched=prefetched)
        finally:
            flag("release").touch()
            self.lab.reap("delayed-clipboard")

    def fresh_output(self, case):
        self.fresh_sequence = getattr(self, "fresh_sequence", 0) + 1
        token = 89000000 + self.fresh_sequence
        after = time.monotonic_ns()
        publish(self.inputs["F"].request.with_suffix(".paint"), [token])
        self.wait(lambda: self.events.painted_after([token], after), "fresh restored PTY output")
        require(marker_windows(self.events, token, after) == {self.workspace_surface},
                "fresh restored output was not painted in the main workspace")
        self.delivery(case)
        emit(case + "-fresh-output", status="pass", painted_in_main=True)

    def setup_float(self, tab="U"):
        self.workspace_start(LABELS[0])
        self.move_resize(self.workspace, 35, 160, 770, 560)
        self.workspace_ready(LABELS[0])
        self.select_pane(tab)
        self.find_card(tab)
        self.focus(self.workspace)
        time.sleep(.7)

    def select_pane(self, pane):
        self.peer.call("session.focus_block", session_id=self.sid, block_id=self.panes[pane])
        self.bounds.wait_for("pane-cell:" + self.panes[pane])

    def tab(self, key):
        reply = self.peer.call("session.view", session_id=self.sid)
        return next(w for w in reply.get("view", reply)["windows"] if w["window_id"] == self.tabs[key])

    def find_card(self, tab="U"):
        layer = next(l for l in self.tab(tab)["layers"] if l["layout"].get("block_id") == self.panes["F"])
        self.card, self.capsule = "float-card:" + layer["layer_id"], "lent-float:" + layer["layer_id"]
        self.bounds.wait_for(self.card)
        return layer

    def grid_routes(self, card, old_grid, grid, requests):
        from presenter_sizing import exact_requests
        for opened in ("menu", "palette"):
            for returned in ("capsule", "restore", "palette", "close"):
                self.select_pane("F")
                time.sleep(.35)
                original_state, seq = self.peer_state(), len(requests())
                self.expose(opened)
                time.sleep(.7)
                require(grid() == old_grid and not requests()[seq:], f"{opened} opening resized the PTY")
                require(self.peer_state() == original_state, "opening changed the peer's layout or focus")
                emit("open-preserves-grid", status="pass", opened=opened, returned=returned, grid=old_grid,
                     resize_requests=0)
                seq = len(requests())
                self.move_resize(self.presenter, 825, 135, 530, 272)
                resized = self.wait(lambda: (g := grid()) != old_grid and g, "resized float PTY")
                time.sleep(.6)
                require(exact_requests(requests()[seq:], {"F": resized}), "wrong size requests on resize")
                require(self.peer_state() == original_state, "resizing changed the peer's layout or focus")
                seq = len(requests())
                self.restore(returned)
                self.wait(lambda: grid() == old_grid, "float returned at its original PTY grid")
                time.sleep(.6)
                require(exact_requests(requests()[seq:], {"F": old_grid}), "wrong size requests on restore")
                require(self.peer_state() == original_state, "restoring changed the peer's layout or focus")
                self.wait(lambda: self.bounds.read().get(self.card) == card, "card returned at its original bounds")
                self.fresh_output(f"{opened}-{returned}-program-survives")
                emit("grid-route", status="pass", opened=opened, returned=returned,
                     initial_grid=old_grid, resized_grid=resized, restored_grid=grid(),
                     resize_requests=1, return_requests=1, peer_state_unchanged=True)
        return resized

    def run_public(self):
        from presenter_sizing import resize_requests
        from resume_audit import block_tag

        self.setup_float()
        layer = self.find_card()
        card = self.bounds.wait_for(self.card)
        self.at(self.workspace, self.bounds.wait_for("pane-cell:" + self.panes["U"]), 3)
        self.bounds.wait_for("show-pane-window")
        self.capture("tiled-menu-disabled")
        self.display.run(["Escape"])
        self.bounds.wait_gone("context-menu")
        tags = {block_tag(block): name for name, block in self.panes.items()}
        requests = lambda: resize_requests(self.audit.read_text(), tags)
        def state():
            w = self.tab("U")
            return w["focused_block_id"], next(l for l in w["layers"] if l["layer_id"] == layer["layer_id"])["bounds"]
        def grid():
            return self.inputs["F"].sample(time.monotonic() + WAIT, self.lab.check_interrupt, self.kitty).grid
        time.sleep(.7)
        baseline, old_grid, seq = state(), grid(), len(requests())
        record = self.start_clip(seconds=8) if self.args.clip and not self.wayland else None
        self.expose("menu")
        time.sleep(.7)
        require(not requests()[seq:] and grid() == old_grid, "opening changed the float grid")
        require(state() == baseline, "opening changed the peer's view or focus")
        self.focus(self.presenter)
        self.capture("pane-window")
        self.focus(self.workspace)
        self.capture("pane-window-capsule")
        self.restore("capsule")
        self.capture("pane-window-restored")
        if record:
            child, clip = record
            require(child.poll() is None, "recording ended before the restored card was captured")
            require(child.wait(timeout=WAIT) == 0, "X11 recording did not finish")
            self.lab.forget("record", child.pid)
            shutil.copyfile(clip, self.args.out / "show-and-restore.mp4")
        self.wait(lambda: grid() == old_grid, "capsule returned the original PTY grid")
        self.peer.call("session.focus_block", session_id=self.sid, block_id=self.panes["F"])
        self.wait(lambda: self.view().focus[self.tabs["U"]] == self.panes["F"], "float selected")
        time.sleep(.25)
        self.expose("palette")
        self.focus(self.workspace)
        self.display.run(["text:dropped"])
        self.delivery("focused-loan-drops-main-keys")
        self.copy_and_find()
        self.full_input()
        self.restore("restore")
        self.clipboard_restore_race()
        resized = self.grid_routes(card, old_grid, grid, requests)
        require(state()[1] == baseline[1], "the peer saw the float bounds change")
        restored = grid()
        self.select_pane("F")
        self.expose("palette")
        self.terminal_menu_controls()
        self.restore("restore")
        self.narrow_title_controls(layer["layer_id"], baseline[1], grid, requests)
        block = self.panes["F"]
        self.peer.call("block.method", session_id=self.sid, block_id=block, method="resize",
                       args={"columns": 38, "rows": 7, "cell_width_px": 8, "cell_height_px": 16})
        self.peer.call("session.own_block", session_id=self.sid, block_ids=[block], mode="take")
        self.wait(lambda: grid() == (38, 7), "peer's remembered PTY size")
        self.expose("header-menu")
        time.sleep(.6)
        require(grid() == (38, 7) and self.view().owners[block] == self.peer.client_id, "opening took the pane from the peer")
        self.restore("capsule")
        time.sleep(.6)
        require(grid() == (38, 7) and self.view().owners[block] == self.peer.client_id, "restoring took the pane from the peer")
        emit("peer-keeps-size-and-ownership", status="pass", grid=grid())
        emit("public-pane-window", status="pass", opened=["menu", "palette", "header-menu"],
             initial_grid=old_grid, resized_grid=resized, restored_grid=restored)


    def second_server_roundtrip(self):
        def row(tab):
            matches = [name for name in self.bounds.read() if name == "w:" + tab or name.endswith(":w:" + tab)]
            require(len(matches) <= 1, "ambiguous host-qualified tab row")
            return matches[0] if matches else None
        self.expose("menu")
        self.focus(self.workspace)
        target = self.wait(lambda: row(self.satellite_tab), "second server's sidebar tab")
        self.click(self.workspace, target)
        self.wait(lambda: any(r["info"]["name"] == "rex-gui" and r["connection_state"] == "connected"
                  for r in self.satellite_peer.call("session.list_clients", session_id=self.satellite_sid)["clients"] or []),
                  "workspace attached to second server")
        self.retired()
        self.bounds.wait_for("pane-cell:" + self.satellite_block)
        self.display.run(["text:satellite"])
        self.wait(lambda: self.satellite_input.sample(time.monotonic() + WAIT, self.lab.check_interrupt, False).data
                  == b"satellite", "second server exact input")
        self.capture("second-server-inline")
        self.click(self.workspace, self.wait(lambda: row(self.tabs["U"]), "original server's sidebar tab"))
        (self.identity,) = self.wait(lambda: self.attached(self.sid), "workspace returned to original server")
        self.find_card()
        require(self.window_of_presenter() is None, "returning to the server reopened the pane window")
        self.fresh_output("second-server-roundtrip")

    def run_lifetime(self):
        self.setup_float()
        layer = self.find_card()
        initial_bounds = layer["bounds"]
        def call(method, **payload):
            return self.peer.call(method, session_id=self.sid, **payload)
        def moved_to(tab):
            call("session.move_block", block_id=self.panes["F"], anchor_block_id=self.panes[tab],
                 direction="horizontal", side="after", ratio=0.5)
        def refloat(tab):
            call("session.float_block", block_id=self.panes["F"], bounds=initial_bounds)
            self.select_pane("F")
            self.find_card(tab)
        def retired(case, *, same_session=True):
            self.retired()
            self.bounds.wait_gone(self.capsule)
            if same_session:
                self.wait_for_retired_view()
            emit(case, status="pass")

        self.expose("menu")
        moved_to("U")
        require(self.tab("U")["layers"][0]["layout"]["split"]["after"]["block_id"] == self.panes["F"],
                "peer did not dock the pane in U")
        retired("peer-dock")
        self.bounds.wait_for("pane-cell:" + self.panes["F"])
        refloat("U")

        self.expose("palette")
        layer = self.capsule.removeprefix("lent-float:")
        call("session.set_layer_state", layer_id=layer, state="minimized")
        retired("peer-minimize")
        self.bounds.wait_for("minimized-float:" + layer)
        call("session.set_layer_state", layer_id=layer, state="normal")
        self.find_card()

        self.expose("menu")
        split = KeyFixture(self.lab.dir, "Sibling")
        added = single_block(call("session.new_split", anchor_id=self.panes["F"], direction="horizontal", side="after",
                                  layout=split.layout("Sibling", self.lab.home), focus=False))
        self.pane_bounds.wait_for("pane-cell:" + added)
        require(self.window_of_presenter() == self.presenter, "peer split replaced the pane window")
        self.bounds.wait_gone("pane-cell:" + added)
        call("block.close", block_id=added)
        self.pane_bounds.wait_gone("pane-cell:" + added)
        self.restore("capsule")
        emit("peer-split", status="pass")
        self.find_card()

        self.expose("menu")
        moved_to("T")
        retired("peer-move-to-tab")
        require(self.panes["F"] in self.view().panes[self.tabs["T"]], "peer did not move the pane to T")
        moved_to("U")
        refloat("U")

        self.expose("palette")
        self.chrome_controls()
        window, surface = self.presenter, self.surface
        after = time.monotonic_ns()
        self.lab.reap("relay")
        require(self.wait(lambda: self.read_presenter(after, "reconnecting"), "pane window suspended") == surface,
                "a different pane window was suspended")
        require(self.window_of_presenter() == window, "the pane window closed on disconnect")
        after = time.monotonic_ns()
        self.relay_up()
        self.wait(lambda: self.read_presenter(after, "ready"), "pane window resumed")
        require(self.window_of_presenter() == window and self.attached(self.sid) == {self.identity},
                "reconnect did not keep the window and client")
        self.focus(self.presenter)
        self.display.run(["text:resumed"])
        self.delivery("pane-window-resumed", F=b"resumed")

        call("block.close", block_id=self.panes["F"], **kit.undo_close_args(self.peer.selected_revision))
        retired("peer-close-pane")
        require(self.panes["F"] not in self.view().panes[self.tabs["U"]], "the peer did not close the pane")
        self.peer.call("client.undo_close")
        self.find_card()
        require(self.window_of_presenter() is None, "peer Undo reopened the pane window")
        self.fresh_output("peer-undo-pane-inline")

        layer_id = self.capsule.removeprefix("lent-float:")
        call("session.resize_layer", layer_id=layer_id, bounds=[0.2, 0.1, 0.5, 0.14])
        self.find_card()
        time.sleep(.8)
        small_grid = self.sample()["F"].grid
        from presenter_sizing import resize_requests
        from resume_audit import block_tag
        tags = {block_tag(block): name for name, block in self.panes.items()}
        before = self.audit.stat().st_size
        self.expose("menu")
        time.sleep(.6)
        require(self.sample()["F"].grid == small_grid
                and not resize_requests(self.audit.read_text()[before:], tags),
                "opening a small float grew its terminal to fit the menu")
        self.short_menu("small-float")
        self.bounds.wait_for("minimized-float:" + layer_id)
        call("session.set_layer_state", layer_id=layer_id, state="normal")
        call("session.resize_layer", layer_id=layer_id, bounds=initial_bounds)
        self.find_card()
        self.expose("palette")
        self.move_resize(self.presenter, 825, 135, 530, 110 if self.wayland else 150)
        time.sleep(.6)
        self.short_menu("shortened-window")
        self.bounds.wait_for("pane-cell:" + self.panes["F"])
        require(self.panes["F"] in self.view().panes[self.tabs["U"]], "Dock moved the pane to another tab")
        refloat("U")
        self.expose("palette")
        self.pane_menu_click(7)
        retired("close-pane-from-its-window")
        require(self.panes["F"] not in self.view().panes[self.tabs["U"]], "the pane was not closed")
        self.palette_row("Undo Close")
        self.find_card()
        require(self.window_of_presenter() is None, "undo reopened the pane window")
        self.fresh_output("undo-pane-inline")

        self.expose("menu")
        other = KeyFixture(self.lab.dir, "Other")
        created = self.peer.call("session.create", label=LABELS[1], initial_windows=[
            {"window_label": "Other", "layout": other.layout("Other", self.lab.home)}])
        other_session = created["session_id"]
        self.peer.call("session.attach", session_id=other_session)
        self.palette_row("Next Session")
        self.wait(lambda: self.attached(other_session) == {self.identity}, "selected second session")
        retired("switch-session", same_session=False)
        self.palette_row("Previous Session")
        self.wait(lambda: self.attached(self.sid) == {self.identity}, "selected original session")
        self.find_card()
        self.second_server_roundtrip()

        self.expose("menu")
        self.close(self.workspace)
        self.exited()
        self.workspace_start(LABELS[0])
        (self.identity,) = self.wait(lambda: self.attached(self.sid), "relaunched workspace attachment")
        self.find_card()
        require(self.window_of_presenter() is None, "relaunch reopened the pane window")
        emit("main-close-and-relaunch", status="pass")

        self.expose("menu")
        call("session.close_window", window_id=self.tabs["U"])
        retired("peer-close-tab")
        self.bounds.wait_for("pane-cell:" + self.panes["T"])
        last = KeyFixture(self.lab.dir, "Last")
        created = call("session.new_layer", window_id=self.tabs["T"], bounds=initial_bounds,
                       layout=last.layout("Last", self.lab.home), focus=True)
        self.panes["F"] = single_block(created)
        self.find_card("T")
        self.expose("menu")
        call("session.destroy")
        retired("peer-destroy-session", same_session=False)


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
                           env=dict(self.env, GSETTINGS_BACKEND="keyfile"), check=True, timeout=5)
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


def layout_panes(node):
    if "split" in node:
        return layout_panes(node["split"]["before"]) + layout_panes(node["split"]["after"])
    return [node["block_id"]]


def has_addressed_split(node, anchor, added, direction):
    if split := node.get("split"):
        before, after = split["before"], split["after"]
        return (split["direction"] == direction and before.get("block_id") == anchor and after.get("block_id") == added
                or has_addressed_split(before, anchor, added, direction)
                or has_addressed_split(after, anchor, added, direction))
    return False


class SplitPaneWindowLab(PaneWindowLab):
    def fixtures(self):
        if self.args.split_regression == "last-pane-close":
            return self.last_pane_fixtures()
        self.inputs = {name: KeyFixture(self.lab.dir, name) for name in "TUAVWXY"}
        self.expected = dict.fromkeys(self.inputs, b"")
        self.kitty = False
        def layout(pane):
            return self.inputs[pane].layout(pane, self.lab.home)
        def split(a, b):
            return {"split": {"direction": "horizontal", "ratio": 0.5, "before": layout(a), "after": layout(b)}}
        seed = self.peer.call("session.create", label=LABELS[0], initial_windows=[
            {"window_label": name, "layout": node} for name, node in
            [("U", split("U", "A")), ("T", layout("T")), ("V", layout("V")), ("W", layout("W")), ("S", split("X", "Y"))]
        ])
        self.sid = seed["session_id"]
        self.sessions = {LABELS[0]: self.sid}
        self.observe_sessions()
        self.tabs = {key: tab["window_id"] for key, tab in zip("UTVWS", seed["initial_windows"], strict=True)}
        self.panes = dict(zip("UATVWXY", (block for tab in seed["initial_windows"] for block in tab["block_ids"]), strict=True))
        self.blocks = {LABELS[0]: self.panes["U"]}
        self.call("session.focus_block", block_id=self.panes["U"])
        if self.args.case != "split-pane-window-ordinary":
            self.first_layer = self.seed_float()

    def call(self, method, **payload):
        return self.peer.call(method, session_id=self.sid, **payload)

    def layer_of(self, tab, pane):
        return next((layer for layer in self.tab(tab)["layers"]
                     if layer.get("layout") is not None and self.panes[pane] in layout_panes(layer["layout"])), None)

    def native_windows(self):
        return {row[0] for row in self.windows() if row[1] == self.child.pid}

    def open_surface(self, select):
        old = self.native_windows()
        after = time.monotonic_ns()
        select()
        new = self.wait(lambda: self.native_windows() - old, "one additional desktop window")
        (wid,) = new
        self.native(wid)
        # Older windows can repaint during the open. Only a new paint ID names the new window.
        frames = lambda: read_frames(self.trace.read_text())
        seen = {win for ts, role, win, _ in frames() if ts < after and role == "presenter"}
        surface = self.wait(lambda: {win for ts, role, win, _ in frames() if ts >= after and role == "presenter"} - seen,
                            "new presenter paint ID")
        (surface,) = surface
        return wid, BoundsFile(self.bounds.path, window=surface)

    def open_card(self, layer, pane):
        before = self.view()
        self.focus(self.workspace)
        self.at(self.workspace, self.bounds.wait_for("pane-cell:" + self.panes[pane]), 3)
        self.bounds.wait_for("show-pane-window")
        if pane in "AX":
            self.capture("show-pane-window-" + pane)
        wid, bounds = self.open_surface(lambda: self.click(self.workspace, "show-pane-window"))
        self.bounds.wait_for("lent-float:" + layer)
        self.bounds.wait_gone("float-card:" + layer)
        after = self.view()
        require((after.panes, after.active, after.focus) == (before.panes, before.active, before.focus),
                "opening a window changed the peer's layout or focus")
        require(self.attached(self.sid) == {self.identity}, "opening added a direct GUI attachment")
        return wid, bounds

    def pick_tab(self, tab, shown_pane):
        self.focus(self.workspace)
        self.click(self.workspace, "pill:" + self.tabs[tab])
        self.bounds.wait_for("pane-cell:" + self.panes[shown_pane])

    def click_pane(self, wid, bounds, pane):
        self.focus(wid)
        self.named_click(wid, bounds, "pane-cell:" + self.panes[pane])

    def drag_divider(self, wid, bounds, pane, dx):
        self.focus(wid)
        rect = bounds.wait_for("pane-divider:" + self.panes[pane])
        x, y, _, _ = self.rect(wid)
        sx, sy = rect.center
        self.display.run([f"move:{x + sx},{y + sy}", "sleep:.15", "press:1",
                          f"move:{x + sx + dx},{y + sy}", "sleep:.65", "release:1"])
        divider = "pane-divider:" + self.panes[pane]
        bounds.wait("divider moved", lambda b: divider in b and abs(b[divider].center[0] - sx) > 20)

    def run_ordinary(self):
        self.start_main()
        self.click_pane(self.workspace, self.bounds, "A")
        self.display.run(["text:ordinary-a"])
        self.delivery("ordinary-a", A=b"ordinary-a")
        self.drag_divider(self.workspace, self.bounds, "U", 64)
        self.click_pane(self.workspace, self.bounds, "U")
        self.display.run(["text:ordinary-u"])
        self.delivery("ordinary-u", U=b"ordinary-u")
        require(self.native_windows() == {self.workspace}, "ordinary input opened a second window")
        emit("ordinary-layout", ratio=self.layer_of("U", "U")["layout"]["split"]["ratio"], status="pass")

    def start_main(self):
        self.workspace_start(LABELS[0])
        # Leave room for all five tab pills beside the X11 title buttons and shadows.
        if not self.wayland and self.args.case == "split-pane-window" and not self.args.split_regression:
            self.move_resize(self.workspace, 0, 120, 830, 630)
        else:
            self.move_resize(self.workspace, 22, 120, 750, 590)
        self.workspace_ready(LABELS[0])

    def seed_float(self):
        self.call("session.float_block", block_id=self.panes["A"], bounds=[0.08, 0.08, 0.85, 0.75])
        layer = self.layer_of("U", "A")["layer_id"]
        for name, anchor, direction in [("B", "A", "horizontal"), ("C", "B", "vertical")]:
            self.inputs[name] = KeyFixture(self.lab.dir, name)
            self.expected[name] = b""
            self.panes[name] = single_block(self.call("session.new_split", anchor_id=self.panes[anchor],
                direction=direction, side="after", focus=False, layout=self.inputs[name].layout(name, self.lab.home)))
        return layer

    def split_float_tab(self):
        self.pick_tab("V", "V")
        self.pick_tab("S", "X")
        self.palette_row("Float Tab")
        self.bounds.wait_for("pane-cell:" + self.panes["Y"])
        layer = self.wait(lambda: self.layer_of("V", "X"), "Float Tab built a floating layer")
        require(layer["kind"] == "floating" and layout_panes(layer["layout"]) == [self.panes[p] for p in "XY"],
                "Float Tab did not preserve the original split")
        return layer["layer_id"]

    def race_focus(self, wid, bounds, pane, other, *, tab="U", windows=None):
        from resume_audit import block_tag

        def check_windows():
            if windows is not None:
                require(self.native_windows() == windows, "focus race did not keep all four windows open")
                self.bounds.wait_for("pane-cell:" + self.panes["U"])
                self.bounds.wait_gone("pane-cell:" + self.panes["V"])

        check_windows()
        self.call("session.focus_block", block_id=self.panes[other])
        time.sleep(.25)
        tail = self.hold_reply("session.focus_block", 3000)
        self.click_pane(wid, bounds, pane)
        self.wait(lambda: "holding the reply to session.focus_block" in tail(), "focus reply held")
        require(self.view().focus[self.tabs[tab]] == self.panes[pane], "click did not choose its pane on Rex")
        self.call("session.focus_block", block_id=self.panes[other])
        require(self.view().focus[self.tabs[tab]] == self.panes[other], "peer did not move focus during the hold")
        prefix = "four-windows-" if windows is not None else ""
        self.display.run(["q"])
        self.delivery(prefix + "held-focus-" + pane)
        require("released the held reply" not in tail(), "reply arrived before checking held input")
        self.wait(lambda: "released the held reply" in tail(), "held focus reply released")
        publish(self.lab.dir / "relay.json", {"hold": None})
        self.click_pane(wid, bounds, pane)
        self.wait(lambda: self.view().focus[self.tabs[tab]] == self.panes[pane], "Rex chose the clicked pane again")
        self.display.run(["sleep:.3", pane.lower()])
        self.delivery(prefix + "confirmed-focus-" + pane, **{pane: pane.lower().encode()})
        self.call("session.focus_block", block_id=self.panes[other])
        self.display.run(["sleep:.3", "1"])
        self.delivery(prefix + "peer-cannot-retarget-" + pane, **{pane: b"1"})
        requests = re.findall(r"control up request session\.focus_block block=(\S+)$", tail(), re.M)
        require(requests == [block_tag(self.panes[pane])] * 2, "focus requests did not name only the clicked pane")
        check_windows()

    def click_header(self, wid, bounds, pane, button):
        grid = bounds.wait_for("pane-grid:" + pane)
        x, y, _, _ = self.rect(wid)
        self.display.run([f"move:{x + grid.x + 16},{y + grid.y - 10}", "sleep:.2"])
        self.named_click(wid, bounds, f"pane-{button}:" + pane)

    def split_controls(self, wid, bounds, layer):
        from resume_audit import block_tag

        anchor = self.panes["A"]
        for button, axis in (("split-right", "horizontal"), ("split-down", "vertical")):
            previous = set(layout_panes(self.layer_of("U", "A")["layout"]))
            start = len(self.audit.read_text())
            self.focus(wid)
            self.click_header(wid, bounds, anchor, button)
            added = self.wait(lambda: set(layout_panes(self.layer_of("U", "A")["layout"])) - previous,
                              "header split added a pane inside the same layer")
            (new,) = added
            bounds.wait_for("pane-cell:" + new)
            layout = self.layer_of("U", "A")["layout"]
            require(has_addressed_split(layout, anchor, new, axis), f"Rex did not split the clicked pane on {axis}")
            requests = re.findall(r"control up request session\.new_split anchor=(\S+) axis=(\S+)$",
                                  self.audit.read_text()[start:], re.M)
            require(requests == [(block_tag(anchor), axis)], "header split sent a different anchor or axis")
            self.capture(button)
            self.click_header(wid, bounds, new, "close")
            self.wait(lambda: set(layout_panes(self.layer_of("U", "A")["layout"])) == previous,
                      "header close removed only the new pane")
            bounds.wait_gone("pane-cell:" + new)
        self.capture("close-split-pane")
        require(self.layer_of("U", "A")["layer_id"] == layer, "header controls changed the floating layer ID")
        emit("split-and-close-headers", status="pass", splits=2, closes=2)

    def independent_find(self, windows):
        match = "pane-window-find-match"
        for wid, bounds, pane, text in windows:
            self.focus(wid)
            self.at(wid, bounds.wait_for("pane-cell:" + self.panes[pane]), 3)
            self.named_click(wid, bounds, "pane-window-menu:2")
            self.display.run(["sleep:.3", "text:" + text])
            bounds.wait_for(match)
        self.capture("independent-find")
        for wid, bounds, _, _ in windows:
            require(match in bounds.read(), "another window replaced this Find bar")
            self.focus(wid)
            self.display.run(["Escape"])
            bounds.wait_gone(match)
        self.delivery("find-keeps-pty-bytes")

    def stage_sample(self, label, blank=False):
        if self.args.split_regression == "last-pane-close":
            self.bounds.wait_for("pane-cell:" + self.blocks[label])
            return self.paint(label)
        return super().stage_sample(label, blank)

    def last_pane_fixtures(self):
        self.inputs = {pane: KeyFixture(self.lab.dir, pane) for pane in "TS"}
        self.kitty = False
        layout = lambda pane: self.inputs[pane].layout(pane, self.lab.home)
        tiled = KeyFixture(self.lab.dir, "A").layout("A", self.lab.home)
        split = {"split": {"direction": "horizontal", "ratio": .5, "before": tiled, "after": layout("T")}}
        target = self.peer.call("session.create", label=LABELS[0], initial_windows=[{"layout": split}])
        standby = self.peer.call("session.create", label=LABELS[1], initial_windows=[{"layout": layout("S")}])
        self.sid = target["session_id"]
        self.sessions = dict(zip(LABELS, (self.sid, standby["session_id"]), strict=True))
        tab, = target["initial_windows"]
        anchor, pane = tab["block_ids"]
        self.tabs = {"T": tab["window_id"]}
        self.panes = {"T": pane}
        self.blocks = dict(zip(LABELS, (pane, single_block(standby["initial_windows"][0])), strict=True))
        self.observe_sessions()
        self.call("session.float_block", block_id=pane, bounds=[.1, .1, .8, .8])
        self.call("block.close", block_id=anchor)
        self.call("session.focus_block", block_id=pane)
        layer = self.layer_of("T", "T")
        require(layer["kind"] == "floating" and self.view().panes == {self.tabs["T"]: {pane}},
                "fixture must have one tab with only the floating pane")
        self.first_layer = layer["layer_id"]

    def last_pane_close(self):
        self.start_main()
        wid, bounds = self.workspace, self.bounds
        if self.enabled:
            wid, bounds = self.open_card(self.first_layer, "T")
            self.move_resize(wid, 790, 30, 610, 300)
        self.click_pane(wid, bounds, "T")
        start = len(self.audit.read_text())
        self.display.run(["ctrl+shift+w"])
        close_methods = ("session.destroy", "block.close", "session.close_window")

        def close_requests():
            tail = self.audit.read_text()[start:]
            return {method: tail.count(f"control up request {method} session=") for method in close_methods}

        self.wait(lambda: any(close_requests().values()), "Close Pane request")
        expected = {"session.destroy": 1, "block.close": 0, "session.close_window": 0}
        require(close_requests() == expected, f"Close Pane chose the wrong RPC: {close_requests()}")
        sessions = lambda: {s["session_id"] for s in self.peer.call("session.list")["sessions"]}
        self.wait(lambda: sessions() == {self.sessions[LABELS[1]]}, "only the standby session remains")
        self.wait(lambda: self.native_windows() == {self.workspace}, "only Main remains")
        self.bounds.wait_for("pane-cell:" + self.blocks[LABELS[1]])
        require(close_requests() == expected, "Close Pane sent another mutation")
        emit("last-pane-close", status="pass", presenter=self.enabled, requests=expected, remaining_sessions=1)

    def two_resize_notices(self, wid, bounds):
        layout = lambda pane: KeyFixture(self.lab.dir, pane).layout(pane, self.lab.home)
        second = self.call("session.new_layer", window_id=self.tabs["U"], bounds=[.12, .14, .76, .7], focus=False,
                           layout={"split": {"direction": "horizontal", "ratio": .5,
                                             "before": layout("D"), "after": layout("E")}})
        self.panes["D"] = second["block_ids"][0]
        other, other_bounds = self.open_card(self.layer_of("U", "D")["layer_id"], "D")
        self.move_resize(other, 790, 375, 610, 300)
        notice = "pane-window-notice"
        for window, stage, pane in ((wid, bounds, "A"), (other, other_bounds, "D")):
            tail = self.hold_reply("session.resize_pane", 17000)
            self.drag_divider(window, stage, pane, 65)
            self.wait(lambda: "holding the reply to session.resize_pane" in tail(), "resize reply held")
            stage.wait(f"resize warning for pane {pane}", lambda controls: notice in controls, timeout=WAIT)
            require("toast" not in self.bounds.read(), "pane resize showed a toast in Main")
            if window == wid:
                require(notice not in other_bounds.read(), "pane resize warned in a window that did not resize")
            self.wait(lambda: "released the held reply" in tail(), "resize reply released after the deadline")
            require(tail().count("control up request session.resize_pane") == 1, "unanswered resize was sent again")
            publish(self.lab.dir / "relay.json", {"hold": None})
            self.wait(lambda: "'hold': None" in tail(), "resize hold cleared")
        require(all(notice in stage.read() for stage in (bounds, other_bounds)), "both pane windows must retain their warning")
        emit("two-resize-notices", status="pass", warned_windows=2, main_toasts=0, resize_requests=2)

    def run_regression(self):
        case = self.args.split_regression
        if case == "last-pane-close":
            return self.last_pane_close()
        self.start_main()
        layer = self.first_layer
        wid, bounds = self.open_card(layer, "A")
        self.move_resize(wid, 790, 30, 610, 300)
        if case == "two-resize-notices":
            return self.two_resize_notices(wid, bounds)
        if case == "opening-swap":
            self.focus(wid)
            self.display.run(["a"])
            self.delivery("before-opening-pane-swap", A=b"a")
            self.call("session.swap_blocks", block_id=self.panes["A"], other_block_id=self.panes["U"])
            bounds.wait_for("pane-cell:" + self.panes["U"])
            bounds.wait_gone("pane-cell:" + self.panes["A"])
            self.bounds.wait_for("pane-cell:" + self.panes["A"])
            self.display.run(["z"])
            self.delivery("no-input-after-opening-pane-swap")
            self.call("session.swap_blocks", block_id=self.panes["A"], other_block_id=self.panes["U"])
            bounds.wait_for("pane-cell:" + self.panes["A"])
            self.display.run(["z"])
            self.delivery("returning-opening-pane-still-needs-a-click")
            self.click_pane(wid, bounds, "B")
            self.wait(lambda: self.view().focus[self.tabs["U"]] == self.panes["B"], "explicit pane choice")
            self.display.run(["sleep:.3", "b"])
            self.delivery("explicit-choice-restores-input", B=b"b")
            return
        if case == "confirmed-resume":
            self.click_pane(wid, bounds, "B")
            self.wait(lambda: self.view().focus[self.tabs["U"]] == self.panes["B"], "confirmed choice of B")
            self.display.run(["sleep:.3", "b"])
            self.delivery("confirmed-before-resume", B=b"b")
            after = time.monotonic_ns()
            self.lab.reap("relay")
            surface = self.wait(lambda: self.read_presenter(after, "reconnecting"), "pane window suspended")
            self.call("session.focus_block", block_id=self.panes["C"])
            after = time.monotonic_ns()
            self.relay_up()
            resumed = self.wait(lambda: self.read_presenter(after, "ready"), "pane window resumed")
            require(resumed == surface and wid in self.native_windows() and self.attached(self.sid) == {self.identity},
                    "did not resume the same window and client")
            self.focus(wid)
            self.display.run(["z"])
            self.delivery("confirmed-after-resume-without-a-click", B=b"z")
            return
        if case in {"split-notice", "resize-notice"}:
            self.focus(wid)
            method = "session.new_split" if case == "split-notice" else "session.resize_pane"
            tail = self.hold_reply(method, 17000)
            if case == "split-notice":
                self.click_header(wid, bounds, self.panes["A"], "split-right")
            else:
                self.drag_divider(wid, bounds, "A", 65)
            self.wait(lambda: f"holding the reply to {method}" in tail(), "mutation reply held")
            self.wait(lambda: "released the held reply" in tail(), "mutation reply released after the deadline")
            bounds.wait_for("pane-window-notice")
            require("toast" not in self.bounds.read(), "notice appeared in Main instead")
            emit(case, status="pass")
            return
        if case in {"moved-focus", "moved-close"}:
            self.pick_tab("W", "W")
            tabwid, tabbounds = self.open_surface(lambda: self.display.run([OPEN]))
            self.move_resize(tabwid, 790, 610, 610, 210)
            self.pick_tab("U", "U")
        self.call("session.focus_block", block_id=self.panes["A"])
        tail = self.hold_reply("session.focus_block", 4500)
        self.click_pane(wid, bounds, "C")
        self.wait(lambda: "holding the reply to session.focus_block" in tail(), "ordered worker is waiting")
        if case == "retired-divider":
            ratio = lambda: self.layer_of("U", "A")["layout"]["split"]["ratio"]
            before = ratio()
            self.drag_divider(wid, bounds, "A", 65)
            require(ratio() == before, "resize left the queue before retirement")
            self.call("session.set_layer_state", layer_id=layer, state="minimized")
            self.wait(lambda: wid not in self.native_windows(), "minimized window closed")
            self.call("session.set_layer_state", layer_id=layer, state="normal")
            self.bounds.wait_for("pane-cell:" + self.panes["A"])
            require(ratio() == before and "released the held reply" not in tail(), "focus not held through restore")
            self.wait(lambda: "released the held reply" in tail(), "focus reply released")
            self.delivery("divider-restore-keeps-bytes")
            require(ratio() == before, f"retired divider resized the restored card: {before} -> {ratio()}")
            require("control up request session.resize_pane" not in tail(), "a retired resize reached Rex")
        else:
            if case == "moved-focus":
                self.click_pane(wid, bounds, "B")
            else:
                self.click_header(wid, bounds, self.panes["B"], "close")
            self.call("session.move_block", block_id=self.panes["B"], anchor_block_id=self.panes["W"],
                      direction="horizontal", side="after", ratio=.5)
            bounds.wait_gone("pane-cell:" + self.panes["B"])
            tabbounds.wait_for("pane-cell:" + self.panes["B"])
            self.call("session.focus_block", block_id=self.panes["W"])
            require("released the held reply" not in tail(), "focus not held through move")
            self.wait(lambda: "released the held reply" in tail(), "focus reply released")
            self.focus(tabwid)
            self.display.run(["sleep:.5", "z"])
            require(self.panes["B"] in self.view().panes[self.tabs["W"]], "stale close removed B from the tab window")
            self.delivery("moved-pane-does-not-steal-input", W=b"z")
            require(tail().count("control up request session.focus_block") == 1, "a moved pane's click reached Rex")
            require("control up request block.close" not in tail(), "a moved pane's close reached Rex")
        emit(case, status="pass")

    def hold_reply(self, method, ms):
        start = len(self.audit.read_text())
        hold = {"method": method, "nth": 1, "ms": ms}
        publish(self.lab.dir / "relay.json", {"hold": hold})
        tail = lambda: self.audit.read_text()[start:]
        self.wait(lambda: str(hold) in tail(), "reply delay armed")
        return tail

    def run_split(self):
        from presenter_sizing import exact_requests, resize_requests
        from resume_audit import block_tag

        self.start_main()
        layer = self.first_layer
        self.bounds.wait_for("pane-cell:" + self.panes["C"])
        self.wait(lambda: all(self.view().owners[self.panes[p]] == self.identity for p in "ABC"),
                  "GUI owns the three PTYs before resize")
        if self.args.case == "split-pane-window-before":
            self.at(self.workspace, self.bounds.wait_for("pane-cell:" + self.panes["A"]), 3)
            self.bounds.wait_for("show-pane-window")
            self.capture("split-float-menu-before")
            self.click(self.workspace, "show-pane-window")
            require(self.native_windows() == {self.workspace}, "the baseline already opens a split float")
            self.display.run(["Escape"])
            self.split_float_tab()
            self.capture("float-tab-before")
            emit("split-float-not-offered", status="pass")
            for pane in "BC":
                self.call("block.close", block_id=self.panes[pane])
            self.pick_tab("U", "U")
            self.bounds.wait_for("pane-cell:" + self.panes["A"])
            wid, bounds = self.open_card(layer, "A")
            self.move_resize(wid, 790, 30, 610, 300)
            self.focus(wid)
            grid = bounds.wait_for("pane-grid:" + self.panes["A"])
            x, y, _, _ = self.rect(wid)
            self.display.run([f"move:{x + grid.x + 16},{y + grid.y - 10}"])
            self.capture("single-pane-header-before")
            reply = self.call("session.new_layer", window_id=self.tabs["U"], bounds=[.24, .12, .54, .44],
                              layout=KeyFixture(self.lab.dir, "N").layout("N", self.lab.home), focus=False)
            self.panes["N"] = single_block(reply)
            self.focus(self.workspace)
            self.at(self.workspace, self.bounds.wait_for("pane-cell:" + self.panes["N"]), 3)
            self.bounds.wait_for("show-pane-window")
            self.capture("second-pane-window-before")
            self.click(self.workspace, "show-pane-window")
            require(self.native_windows() == {self.workspace, wid}, "the baseline already opened a second pane window")
            emit("second-pane-window-not-offered", status="pass")
            return
        wid, bounds = self.open_card(layer, "A")
        self.move_resize(wid, 790, 30, 610, 300)
        for pane in "ABC":
            bounds.wait_for("pane-cell:" + self.panes[pane])
            self.bounds.wait_gone("pane-cell:" + self.panes[pane])
        self.capture("split-float-window")
        for pane, other in zip("ABC", "BCA", strict=True):
            self.race_focus(wid, bounds, pane, other)
        self.bounds.wait_for("pane-cell:" + self.panes["U"])
        self.palette_row("Show Pane in Its Own Window")
        require(self.native_windows() == {self.workspace, wid}, "an already open layer got a second window")
        self.wait(lambda: self.focused() == wid, "the existing pane window rose")
        emit("duplicate-keeps-window", status="pass")
        if self.args.clip and not self.wayland:
            record, clip = self.start_clip(seconds=6)
        else:
            record = None
        time.sleep(.6)
        tags = {block_tag(block): pane for pane, block in self.panes.items()}
        requests = lambda: resize_requests(self.audit.read_text(), tags)
        seq = len(requests())
        grids = {p: s.grid for p, s in self.sample().items()}
        self.drag_divider(wid, bounds, "A", 65)
        self.wait(lambda: self.layer_of("U", "A")["layout"]["split"]["ratio"] > .55, "peer sees the new split ratio")
        def settled():
            got = {p: s.grid for p, s in self.sample().items()}
            return got if all(got[p] != grids[p] for p in "ABC") else None
        changed = self.wait(settled, "all three PTYs resized")
        require({p for p in grids if grids[p] != changed[p]} == set("ABC"), "divider moved another window's PTY")
        time.sleep(.6)
        require(exact_requests(requests()[seq:], {p: changed[p] for p in "ABC"}), "one settled request per pane")
        self.delivery("settled-divider")
        emit("divider-requests", status="pass", before={p: grids[p] for p in "ABC"},
             after={p: changed[p] for p in "ABC"}, count=len(requests()[seq:]))
        self.capture("divider-after")
        if record:
            require(record.wait(timeout=WAIT) == 0, "divider recording failed")
            self.lab.forget("record", record.pid)
            shutil.copyfile(clip, self.args.out / "divider-drag.mp4")
        self.split_controls(wid, bounds, layer)
        second = self.split_float_tab()
        self.capture("float-tab-after")
        wid2, bounds2 = self.open_card(second, "X")
        self.move_resize(wid2, 790, 340, 610, 250)
        self.pick_tab("W", "W")
        tabwid, tabbounds = self.open_surface(lambda: self.palette_row("Show Tab in Its Own Window"))
        self.move_resize(tabwid, 790, 610, 610, 210)
        self.pick_tab("U", "U")
        four = {self.workspace, wid, wid2, tabwid}
        self.race_focus(wid, bounds, "A", "B", windows=four)
        self.race_focus(wid2, bounds2, "Y", "X", tab="V", windows=four)
        tabbounds.wait_for("pane-cell:" + self.panes["W"])
        self.click_pane(self.workspace, self.bounds, "U")
        self.wait(lambda: self.view().focus[self.tabs["U"]] == self.panes["U"], "Main deliberately chose U")
        self.call("session.focus_block", block_id=self.panes["V"])
        for win, pane in ((tabwid, "W"), (self.workspace, "U")):
            self.focus(win)
            self.display.run([pane.lower()])
            self.delivery("four-windows-" + pane, **{pane: pane.lower().encode()})
            require(self.view().active == self.tabs["V"], "activating a window changed server focus")
            self.bounds.wait_for("pane-cell:" + self.panes["U"])
        self.independent_find([(wid, bounds, "A", "Lab input"), (wid2, bounds2, "Y", "fixture")])
        self.focus(self.workspace)
        self.display.run(["ctrl+shift+p"])
        self.bounds.wait_for("palette")
        self.display.run(["text:Restore to This Window"])
        self.bounds.wait_for("palette-row-1")
        self.capture("two-pane-windows-and-restore-entries")
        self.display.run(["Escape", "sleep:.25", "Escape"])
        self.bounds.wait_gone("palette")
        self.delivery("palette-keeps-pty-bytes")
        self.bounds.wait_for("lent-float:" + layer)
        self.capture("first-capsule")
        self.pick_tab("V", "V")
        self.bounds.wait_for("lent-float:" + second)
        self.capture("second-capsule")
        self.pick_tab("U", "U")
        self.call("session.swap_blocks", block_id=self.panes["A"], other_block_id=self.panes["U"])
        bounds.wait_for("pane-cell:" + self.panes["U"])
        bounds.wait_gone("pane-cell:" + self.panes["A"])
        self.bounds.wait_for("pane-cell:" + self.panes["A"])
        self.capture("peer-swap")
        self.call("session.set_layer_state", layer_id=layer, state="minimized")
        self.wait(lambda: wid not in self.native_windows(), "minimized layer lost its window")
        self.bounds.wait_for("minimized-float:" + layer)
        require(wid2 in self.native_windows(), "minimizing one layer retired both windows")
        self.capture("peer-minimize")
        for pane in "XY":
            self.call("block.close", block_id=self.panes[pane])
            self.wait(lambda: self.layer_of("V", pane) is None, "peer closed the pane")
        self.wait(lambda: wid2 not in self.native_windows(), "last pane closed its window")
        require(tabwid in self.native_windows(), "closing a layer retired the tab window")
        self.capture("peer-close-layer")
        emit("independent-layer-lifetime", status="pass")
        self.restore_capsules(layer, tabwid)

    def restore_capsules(self, layer, tabwid):
        self.call("session.set_layer_state", layer_id=layer, state="normal")
        self.bounds.wait_for("pane-cell:" + self.panes["U"])
        wid, _ = self.open_card(layer, "U")
        self.move_resize(wid, 790, 30, 610, 300)
        layout = KeyFixture(self.lab.dir, "N").layout("N", self.lab.home)
        reply = self.call("session.new_layer", window_id=self.tabs["U"], layout=layout,
                          bounds=[.24, .12, .54, .44], focus=False)
        self.panes["N"] = single_block(reply)
        second = self.layer_of("U", "N")["layer_id"]
        wid2, _ = self.open_card(second, "N")
        self.move_resize(wid2, 790, 340, 610, 250)
        self.focus(self.workspace)
        self.capture("two-pane-windows-two-capsules")
        for loan, win, other in [(layer, wid, wid2), (second, wid2, tabwid)]:
            self.click(self.workspace, "lent-float:" + loan)
            self.wait(lambda: win not in self.native_windows(), "the named capsule restored its layer")
            require(other in self.native_windows(), "a capsule closed another window")
            self.bounds.wait_gone("lent-float:" + loan)
        self.capture("both-capsules-restored")
        emit("capsules-restore-independently", status="pass", restored=2)
        # Reopen both and close Main with all three children visible.
        self.open_card(layer, "U")
        self.open_card(second, "N")
        self.focus(self.workspace)
        self.click(self.workspace, "close")
        self.exited()
        emit("main-close-retires-all", status="pass", children=3)


class PaneChromeLab(GuiLab):
    def __init__(self, name, buttons_left):
        super().__init__(name)
        self.buttons_left = buttons_left

    def spawn(self, role, argv, env, **kwargs):
        if role == "gnome-shell":
            # Own the Settings portal before Shell can activate the desktop portal.
            layout = self.dir / "button-layout"
            layout.write_text("minimize,maximize,close:" if self.buttons_left else ":minimize,maximize,close")
            portal = super().spawn("portal", [sys.executable, "-I", "-B",
                                   str(Path(__file__).with_name("titlebar_portal.py")), str(layout)], env)
            ready = self.dir / "logs/portal.log"
            self.wait(lambda: ready.exists() and "READY\n" in ready.read_text(), WAIT, "private Settings portal", portal)
        return super().spawn(role, argv, env, **kwargs)


def trial(args, enabled):
    name = args.name + ("p" if enabled else "b")
    pane_chrome = args.backend == "gnome" and args.case in {"pane-window", "pane-window-lifetime"}
    lab = PaneChromeLab(name, args.buttons_left) if pane_chrome else GuiLab(name)
    for sig in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, lab.interrupt)
    split_window = args.case.startswith("split-pane-window")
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
        reconnect = args.case in {"reconnect-tab", "reconnect-float"}
        if args.case in {"live", "live-before", "sizing"} or pointer or reconnect:
            settings.update(blink_speed="off", toolbar_layout="above")
        if pointer:
            settings.update(copy_on_select=True, smooth_scrolling=False, link_handling="ctrl_click")
        if split_window:
            settings.update(toolbar_layout="above", blink_speed="off", smooth_terminal_resizing=False,
                            startup_command="/bin/sh -c 'printf New-pane; sleep 90'")
        if args.case == "commands":
            shortcuts = {"pane.rename": ["Ctrl+Shift+F6"]}
            binding = {"moved-split": ("pane.split_right", "Ctrl+Shift+F4"),
                       "bulk-single-close": ("tab.close", "Ctrl+Shift+F5"),
                       "single-tab-f7": ("pane.zoom", "Ctrl+Shift+F7")}.get(args.command_regression)
            if binding:
                shortcuts[binding[0]] = [binding[1]]
            settings.update(toolbar_layout="left", sidebar_width=220, blink_speed="off", shortcuts=shortcuts)
        public = args.case in {"public", "public-before", "public-close-session-main"}
        if public:
            settings.update(blink_speed="off", shortcuts={"tab.close": ["Ctrl+Shift+F5"],
                                                         "session.close": ["Ctrl+Shift+F6"]})
            if enabled and args.case != "public-close-session-main":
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
        keys = args.case != "lifetime" and not (live or reconnect)
        driver = {"main-tab": MainTabLab, "main-new-tab": MainTabLab, "main-close-others": MainTabLab,
                  "main-close-panes": MainTabLab, "shelf": ShelfLab, "shelf-before": ShelfLab, "lifetime": PresenterLab,
                  "live": LiveLab, "live-before": LiveLab, "commands": CommandsLab,
                  "pane-window": PaneWindowLab, "pane-window-lifetime": PaneWindowLab}
        if args.case == "sizing":
            from presenter_sizing import SizingLab
            driver["sizing"] = SizingLab
        if reconnect:
            from presenter_reconnect import ReconnectLab
            driver[args.case] = ReconnectLab
        if public:
            from presenter_public import PublicTabLab
            driver[args.case] = PublicTabLab
        cls = SplitPaneWindowLab if split_window else PointerLab if pointer else driver.get(args.case, KeysLab)
        app = cls(lab, args, enabled, stack)
        if shelf:
            app.env["REX_LAB_PRESENTER_SIZES"] = "1"
        if split_window:
            app.env["REX_LAB_PRESENTER"] = str(int(args.case == "split-pane-window"))
        if public and enabled and args.case != "public-close-session-main":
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
            native_chrome = args.case == "split-pane-window" and not args.split_regression
            if not keys or shelf or public or native_chrome or args.case in {"pane-window", "pane-window-lifetime"}:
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
        if split_window:
            if args.split_regression:
                return app.run_regression()
            return app.run_ordinary() if args.case == "split-pane-window-ordinary" else app.run_split()
        if args.case == "pane-window":
            return app.run_public()
        if args.case == "pane-window-lifetime":
            return app.run_lifetime()
        if live:
            return app.run_live()
        if reconnect:
            return app.run_reconnect()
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
                                           "sizing", "reconnect-tab", "reconnect-float", "pointer", "pointer-before",
                                           "pointer-ordinary", "pointer-animation",
                                           "pointer-release", "pointer-repeat", "commands", "public", "public-before",
                                           "public-close-session-main",
                                           "pane-window", "pane-window-lifetime", "split-pane-window", "split-pane-window-before",
                                           "split-pane-window-ordinary"),
                        default="lifetime")
    command_modes = parser.add_mutually_exclusive_group()
    command_modes.add_argument("--commands-before", action="store_true", help="reproduce missing presenter commands")
    command_modes.add_argument("--no-presenter", action="store_true", help="run the commands in one ordinary window")
    command_modes.add_argument("--command-regression", choices=("moved-split", "bulk-single-close", "single-tab-f7"),
                               help="check one presenter command regression")
    parser.add_argument("--split-regression", choices=("opening-swap", "moved-focus", "moved-close",
                        "retired-divider", "confirmed-resume", "split-notice", "resize-notice", "last-pane-close",
                        "two-resize-notices"), help="run one split pane-window regression")
    parser.add_argument("--wm", default="xfwm4", help="X11 window manager with CSD support for private Xvfb")
    parser.add_argument("--buttons-left", action="store_true", help="check pane title controls with buttons on the left; "
                        "on X11, also supply a window manager fixture with that layout")
    parser.add_argument("--chrome", choices=("above", "below", "left"), help="check presented tab controls in this layout")
    parser.add_argument("--out", type=lambda p: Path(p).resolve(), required=True, help="fresh evidence directory")
    args = parser.parse_args()
    if (args.commands_before or args.command_regression) and args.case != "commands":
        parser.error("command modes require --case commands")
    if args.split_regression and args.case != "split-pane-window":
        parser.error("--split-regression requires --case split-pane-window")
    if args.no_presenter and args.case != "commands" and args.split_regression != "last-pane-close":
        parser.error("--no-presenter requires --case commands or --split-regression last-pane-close")
    if args.chrome and args.case not in {"lifetime", "public", "public-before", "public-close-session-main"}:
        parser.error("--chrome requires a lifetime or public action case")
    if args.case in {"public", "public-before", "public-close-session-main"} and not args.chrome:
        args.chrome = "above"
    if args.shelf_overflow and args.case not in {"shelf", "shelf-before"}:
        parser.error("--shelf-overflow requires a shelf case")
    if args.sidebar and args.case != "main-tab":
        parser.error("--sidebar requires --case main-tab")
    if args.buttons_left and args.case not in {"pane-window", "pane-window-lifetime"}:
        parser.error("--buttons-left requires a pane window case")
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
