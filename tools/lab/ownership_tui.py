#!/usr/bin/env -S python3 -I
"""Check shared ownership with rex-gui and a live rex-tui on a private server."""

import argparse
from contextlib import ExitStack, closing, contextmanager
import json
import os
from pathlib import Path
import re
import secrets
import signal
import subprocess
import sys
import termios
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import wait_for
from gnome import Gnome
from lab import API_MAX_REVISION, API_MIN_REVISION, api_revision_env, backend, display_env, x11_start
from ownership_audit import identity_tag, workspace_welcomes
from ownership_fixture import Fixture, MARKERS, publish
from ownership_gui import Actor, GuiLab, TIMEOUT, emit, fresh_lab, select_workspace, shown
from ownership_probe import ControlPeer, ProbeFailure, View, dedicated_server, identifier, require, single_block, unique_ids
from resume_audit import block_tag
from smoke import Failed
from terminal_bench import BenchError
from tui import Mirror, Pty, TuiError, grid_text, host_modes

NARROW = (64, 20)
WIDE = (76, 26)
MARKER = re.compile(r"RXBENCH[0-9]{8}")
PICKER_ROW = re.compile(r"│\s*>?([1-9]) lab-([SU])(  \(attached\))?\s*(?:\[[0-9a-f]{8}\]\s*)?│")


def screen_matches(grid, size, session, tokens, focus):
    cols, rows = size
    cells = grid["cells"]
    if len(cells) != rows or any(len(row) != cols for row in cells):
        return False
    lines = grid_text(grid)
    if not lines[-1].startswith(f" lab-{session} ") or any(" enter switch" in line for line in lines):
        return False
    found = [(m[0], m.start(), y) for y, row in enumerate(lines) for m in MARKER.finditer(row)]
    if [marker for marker, _, _ in found] != [f"RXBENCH{token:08d}" for token in tokens]:
        return False
    _, x, y = found[focus]
    # Each fixture leaves its cursor at the pane origin after drawing a marker.
    return x == 3 and grid["cursor"] == [x - 3, y - 2]


def picker_choice(grid, current, target):
    lines = grid_text(grid)
    if not any(" enter switch " in line for line in lines):
        return None
    choices = [match.groups() for line in lines for match in PICKER_ROW.finditer(line)]
    require(len(choices) == 2 and {name for _, name, _ in choices} == {current, target}
            and len({digit for digit, _, _ in choices}) == 2
            and [name for _, name, attached in choices if attached] == [current],
            "unexpected TUI session picker entries")
    return next(digit.encode() for digit, name, _ in choices if name == target)


def receipts(samples, expected):
    for name, sample in samples.items():
        a, b, extra = sample.counts
        want_a, want_b = expected[name]
        require(not extra and a <= want_a and b <= want_b, f"wrong or duplicate input in pane {name}")
    return all(sample.counts[:2] == expected[name] for name, sample in samples.items())


class TerminalActor:
    alias = "B"

    def __init__(self, lab, args):
        self.lab, self.args = lab, args
        self.profile = lab.dir / "B"
        self.profile.mkdir()
        self.sock = self.profile / "server.sock"
        self.config = self.profile / "relay.json"
        self.config.write_text("{}\n")
        self.audit = lab.dir / "logs" / "relay-B.log"
        lab.spawn("relay-B", [sys.executable, "-I", str(Path(__file__).with_name("relay.py")),
                              str(self.sock), str(lab.sock), str(self.config), "--audit-ownership"], lab.env())
        wait_for(self.sock, TIMEOUT, "the TUI relay")

    def start(self, stack, peer, session, *, size=NARROW, cap_revision=True):
        self.size = size
        private = {}
        for var, name in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
                          ("XDG_STATE_HOME", "state"), ("XDG_CACHE_HOME", "cache")):
            folder = self.profile / name
            folder.mkdir(exist_ok=True)
            private[var] = folder
        revision = self.args.revision if cap_revision else None
        env = self.lab.env(TERM="xterm-256color", **api_revision_env(revision), **private)
        mirror = stack.enter_context(closing(Mirror(self.args.grid_bin, env, "legacy", *self.size)))
        self.initial_modes = host_modes(mirror.call(b"grid", time.monotonic() + TIMEOUT))
        self.pty = stack.enter_context(closing(Pty(
            [str(self.args.tui), "-S", f"unix://{self.sock}", session], env, *self.size, mirror)))

        def identify(_):
            rows = peer.call("session.list_clients", session_id=session)["clients"]
            welcomes = [welcome[:4] for welcome in workspace_welcomes(self.audit.read_text()) if welcome[4] == "fresh"]
            return select_workspace(rows, welcomes, self.args.revision, self.pty.pid)

        self.identity, self.conn = self.wait(identify, "TUI WELCOME and direct attachment")

    def check(self):
        self.lab.check_interrupt()
        require(self.pty.poll() is None and not self.pty.eof, "TUI exited before detaching")

    def wait(self, predicate, what, timeout=TIMEOUT):
        result = None

        def ready(deadline):
            nonlocal result
            self.check()
            result = predicate(deadline)
            self.check()
            return bool(result)

        try:
            self.pty.wait(ready, time.monotonic() + timeout)
        except TuiError as error:
            raise ProbeFailure(f"{what}: {error}") from None
        return result

    def send(self, data):
        self.check()
        self.pty.send(data, time.monotonic() + TIMEOUT)

    def paste(self):
        self.send(b"\x1b[200~" + MARKERS[1] + b"\x1b[201~")

    def resize(self, size):
        deadline = time.monotonic() + TIMEOUT
        self.pty.drain(deadline)
        self.pty.resize(*size, deadline)
        self.size = size

    def switch(self, current, target):
        self.send(b"\x1ds")
        choice = self.wait(lambda end: picker_choice(self.pty.grid(end), current, target), "TUI session picker")
        self.send(choice)

    def resize_requests(self, block):
        pattern = rf"conn {self.conn} control up request block\.method/resize block={block_tag(block)} grid=(\d+)x(\d+)$"
        return [tuple(map(int, sample)) for sample in re.findall(pattern, self.audit.read_text(), re.M)]

    def requested(self, block):
        samples = self.resize_requests(block)
        return samples[-1] if samples else None

    @contextmanager
    def offline(self):
        offset = self.audit.stat().st_size
        publish(self.config, {"drop_reply": {"method": "session.focus_next_pane", "arm": secrets.token_hex(8)}})
        self.wait(lambda _: "drop-reply armed" in self.audit.read_text()[offset:], "relay cut armed")
        hidden = self.sock.with_suffix(".hidden")
        self.sock.rename(hidden)
        try:
            self.send(b"\x1do")
            self.wait(lambda _: f"conn {self.conn} control down drop-reply cut" in self.audit.read_text()[offset:],
                      "workspace connection cut")
            self.wait(lambda end: self.reconnecting(end), "reconnecting status")
            yield
        finally:
            hidden.rename(self.sock)

    def reconnecting(self, deadline):
        return any("reconnecting:" in row for row in grid_text(self.pty.grid(deadline)))

    def resumed(self):
        previous = self.conn

        def welcome(_):
            return next((conn for conn, pin, tag, pid, state in workspace_welcomes(self.audit.read_text())
                         if conn > previous and (pin, tag, pid, state) == (
                             self.args.revision, identity_tag(self.identity), self.pty.pid, "resumed")), None)

        self.conn = self.wait(welcome, "same client resumed at the selected revision")
        self.wait(lambda _: f"conn {self.conn} control up request session.view " in self.audit.read_text(),
                  "view read after resume")
        self.wait(lambda end: not self.reconnecting(end), "paint after resume")

    def screen(self, session, tokens, focus, *, stale=None):
        stale_after = time.monotonic() + TIMEOUT

        def ready(end):
            grid = self.pty.grid(end)
            if screen_matches(grid, self.size, session, tokens, focus):
                return "fresh"
            # Report the specific old frame only when fresh paint has had its full wait.
            if stale and time.monotonic() >= stale_after and screen_matches(grid, self.size, session, stale, focus):
                return "stale"
            return None

        return self.wait(ready, "TUI live grid and cursor", TIMEOUT + 1 if stale else TIMEOUT)

    def opened_streams(self):
        return len(re.findall(r"conn \d+ data opened$", self.audit.read_text(), re.M))

    def detach(self):
        self.send(b"\x1dd")
        deadline = time.monotonic() + TIMEOUT
        self.pty.expect_exit(0, deadline)
        require(termios.tcgetattr(self.pty.fd) == self.pty.before, "TUI did not restore outer termios")
        require(host_modes(self.pty.grid(deadline)) == self.initial_modes, "TUI did not restore outer terminal modes")


class MixedHandoff:
    def __init__(self, lab, display, args, peer):
        self.lab, self.display, self.args, self.peer = lab, display, args, peer
        self.a = Actor(lab, display, argparse.Namespace(bin=args.gui, backend=args.backend, revision=args.revision), "A")
        self.b = TerminalActor(lab, args)
        self.fixtures = {name: Fixture(lab.dir, str(i), secrets.token_hex(12))
                         for i, name in enumerate(("P", "Q", "U"), 1)}
        self.sessions, self.tabs, self.blocks, self.revisions = {}, {}, {}, {}
        self.expected_counts = dict.fromkeys(self.fixtures, (0, 0))
        self.paint_tokens = {}
        self.stale_restores = set()

    def create(self, session, pane):
        created = self.peer.call("session.create", label="lab-" + session, initial_windows=[{
            "layout": self.fixtures[pane].layout(self.lab.home)}])
        self.sessions[session] = identifier(created["session_id"])
        tab, = created["initial_windows"]
        self.tabs[session] = identifier(tab["window_id"])
        self.blocks[pane] = single_block(tab)

    def clients(self):
        rows = self.peer.call("client.list")["clients"]
        unique_ids(row["client_id"] for row in rows)
        return {row["client_id"]: row["connection_state"] for row in rows}

    def attachments(self, session):
        return self.peer.call("session.list_clients", session_id=self.sessions[session])["clients"]

    def sample(self, panes, *, paint=False):
        deadline = time.monotonic() + TIMEOUT
        return {pane: self.fixtures[pane].sample(deadline, self.lab.check_interrupt, action="paint" if paint else None)
                for pane in panes}

    def checkpoint(self, phase, session, attached, owners, focus, *, restored=None):
        sid, tab = self.sessions[session], self.tabs[session]
        ids = {p: self.blocks[p] for p in owners}
        expected_owners = {ids[p]: actor.identity for p, actor in owners.items()}

        def observe():
            if self.a in attached:
                self.lab.check_process(self.a.child, phase)
            if self.b in attached:
                self.b.check()
            rows = self.attachments(session)
            if (unique_ids(row["client_id"] for row in rows) != {actor.identity for actor in attached}
                    or any(row["connection_state"] != "connected" for row in rows)):
                return None
            view = View.read(self.peer, sid)
            if (view.owners == expected_owners and view.active == tab and view.focus[tab] == ids[focus]
                    and view.panes == {tab: set(ids.values())}):
                return view
            return None

        view = self.lab.wait(observe, TIMEOUT, phase + " attachments, ownership, active tab and focus")
        require(view.revision >= self.revisions.get(session, 0), "shared view revision went backwards")
        self.revisions[session] = view.revision

        def grids(*, paint=False):
            if self.b in attached:
                self.b.check()
            samples = self.sample(ids, paint=paint)
            require(receipts(samples, self.expected_counts), "a previously acknowledged input count changed")
            actual = {p: sample.grid for p, sample in samples.items()}
            return actual if all(actual[p] == owners[p].requested(block) for p, block in ids.items()) else None

        # Wait through intermediate window-layout and PTY resizes before publishing markers.
        last, since = None, 0

        def settled():
            nonlocal last, since
            current = grids()
            if current != last:
                last, since = current, time.monotonic()
            return current if time.monotonic() - since >= 0.35 else None

        actual = self.lab.wait(settled, TIMEOUT, phase + " stable owner sizes")
        start = time.monotonic_ns()
        require(grids(paint=True) == actual, "PTY changed while publishing markers")
        current = {p: self.fixtures[p].paint_token for p in ids}
        tokens = list(current.values())
        painted = []
        if self.a in attached:
            self.a.wait(lambda: shown(self.a.bounds.read(), ids.values(), ids[focus]), phase + " visible panes")
            self.a.wait(lambda: self.a.paint.painted_after(tokens, start), phase + " fresh paint")
            painted.append("A")
        if self.b in attached:
            stale = [self.paint_tokens[p] if p == restored else current[p] for p in ids] if restored else None
            result = self.b.screen(session, tokens, list(ids).index(focus), stale=stale)
            if result == "fresh":
                painted.append("B")
            else:
                self.stale_restores.add(phase)
            if all(owner is self.b for owner in owners.values()):
                cols, rows = self.b.size
                # The fixture uses one pane or two equal panes stacked vertically.
                pane_size = (cols, (rows - len(actual)) // len(actual))
                require(all(grid == pane_size for grid in actual.values()),
                        f"expected each inner PTY to be {pane_size}, got {actual}")
        require(grids() == actual and observe() == view, "workspace or PTY changed during the checkpoint")
        self.paint_tokens.update(current)
        emit(phase, session=session, attached=[a.alias for a in attached], owners={p: a.alias for p, a in owners.items()},
             revision=view.revision, focus=focus, ptys=actual, painted=painted,
             result="pass" if len(painted) == len(attached) else "fail",
             outer=self.b.size if self.b in attached else None,
             counts={p: self.expected_counts[p] for p in ids},
             requests={a.alias: {p: a.requested(block) for p, block in ids.items()} for a in attached})
        return actual

    def prepare_clipboard(self):
        text = MARKERS[0].decode("ascii")
        if self.args.backend == "gnome":
            self.display.set_clipboard_text(text)
            return
        # The hidden selection owner stays alive on this Xvfb until lab teardown.
        script = """imports.gi.versions.Gtk = '4.0';
imports.gi.versions.Gdk = '4.0';
const {Gtk, Gdk, GLib} = imports.gi;
Gtk.init();
const display = Gdk.Display.get_default();
if (!display.get_clipboard().set_content(Gdk.ContentProvider.new_for_value(ARGV[0])))
    throw new Error('could not own the private clipboard');
display.sync();
print('clipboard ready');
new GLib.MainLoop(null, false).run();"""
        child = self.lab.spawn("clipboard", ["gjs", "-c", script, text], self.lab.env(**display_env(self.lab)))
        log = self.lab.dir / "logs" / "clipboard.log"
        self.lab.wait(lambda: "clipboard ready" in log.read_text().splitlines(), TIMEOUT, "private clipboard", child)

    def expect_inputs(self, **increments):
        for pane, (ga, tb) in increments.items():
            a, b = self.expected_counts[pane]
            self.expected_counts[pane] = (a + ga, b + tb)
        self.lab.wait(lambda: receipts(self.sample(("P", "Q", "U")), self.expected_counts), TIMEOUT, "addressed paste receipts")

    def overlapping_paste(self):
        a, b = self.a, self.b
        panes = ("P", "Q")
        require(receipts(self.sample(panes, paint=True), self.expected_counts), "input changed before the paste check")
        tokens = [self.fixtures[p].paint_token for p in panes]
        b.screen("S", tokens, 0)
        offset = b.audit.stat().st_size
        sid, tab = self.sessions["S"], self.tabs["S"]
        pause = {"conn": b.conn, "session": identity_tag(sid), "after": self.revisions["S"]}
        publish(b.config, {"pause_view": pause})

        def trace():
            with b.audit.open("rb") as stream:
                stream.seek(offset)
                return stream.read().decode()

        b.wait(lambda _: f"'pause_view': {pause}" in trace(), "relay pause armed")
        a.key("ctrl+shift+Down")
        paused = rf"conn {b.conn} control down paused view revision=(\d+)$"
        match = b.wait(lambda _: re.search(paused, trace(), re.M), "TUI's pending focus notification")
        revision = int(match[1])
        prefix = f"conn {b.conn} control down "
        released = f"{prefix}released paused view revision={revision}"
        view = View.read(self.peer, sid)
        require(view.revision == revision and view.focus[tab] == self.blocks["Q"], "held notification is not the focus change")
        a.wait(lambda: shown(a.bounds.read(), [self.blocks[p] for p in panes], self.blocks["Q"]), "focus on Q")
        b.screen("S", tokens, 0)
        a.key("ctrl+shift+v")
        b.paste()
        self.expect_inputs(P=(0, 1), Q=(1, 0))
        log = trace()
        require(released not in log and f"{prefix}pause-view timed out" not in log,
                "paste receipts arrived after the view gate ended")
        emit("paste-during-focus-refresh", server_focus="Q", tui_cursor="P", deliveries={"A": "Q", "B": "P"})
        publish(b.config, {"pause_view": None})
        b.wait(lambda _: released in trace(), "focus notification release")

    def hidden_tab(self):
        self.create("S", "P")
        s = self.sessions["S"]
        p = self.blocks["P"]
        self.peer.call("session.attach", session_id=s)
        hidden = self.peer.call("session.new_window", session_id=s, focus=False,
                                layout=self.fixtures["Q"].layout(self.lab.home))
        q = self.blocks["Q"] = single_block(hidden)

        def resize_hidden(columns, rows):
            self.peer.call("block.method", session_id=s, block_id=q, method="resize",
                           args={"columns": columns, "rows": rows, "cell_width_px": 8, "cell_height_px": 16})
            self.lab.wait(lambda: self.sample(("Q",))["Q"].grid == (columns, rows), TIMEOUT, "peer's hidden PTY size")

        def wait_for_size(actor, pane):
            block = self.blocks[pane]

            def sized():
                grid = actor.requested(block)
                return (grid and View.read(self.peer, s).owners[block] == actor.identity
                        and self.sample((pane,))[pane].grid == grid)

            self.lab.wait(sized, TIMEOUT, f"{actor.alias} owns and sizes pane {pane}")

        for actor in (self.a, self.b):
            self.peer.call("session.focus_window", session_id=s, window_id=self.tabs["S"])
            self.peer.call("session.own_block", session_id=s, mode="take", block_ids=[p, q])
            resize_hidden(102, 31)
            with ExitStack() as stack:
                if actor is self.a:
                    actor.start(self.peer, s)
                else:
                    actor.start(stack, self.peer, s)
                wait_for_size(actor, "P")
                require(not actor.requested(q) and View.read(self.peer, s).owners[q] == self.peer.client_id,
                        "the client took or sized a hidden pane")
                resize_hidden(95, 26)
                self.peer.call("session.focus_window", session_id=s, window_id=hidden["window_id"])
                wait_for_size(actor, "Q")
                actor.quit() if actor is self.a else actor.detach()
            emit("hidden-tab", client="gui" if actor is self.a else "tui", peer_grid=[95, 26], result="pass")
        return True

    def resume_without_ownership(self):
        self.create("S", "P")
        self.peer.call("session.bootstrap", event_scope="all", attach_session_ids=[])
        a, b = self.a, self.b
        session, block = self.sessions["S"], self.blocks["P"]
        with ExitStack() as stack:
            # Leave room for the reconnect notice without truncating the session label.
            b.start(stack, self.peer, session, size=(128, 20))
            self.checkpoint("tui-alone", "S", [b], {"P": b}, "P")
            a.start(self.peer, session)
            a.resize(850, 600)
            before = self.checkpoint("gui-takes-pane", "S", [a, b], {"P": a}, "P")
            require(before["P"] != b.requested(block), "GUI and TUI need distinct sizes")
            with b.offline():
                pass
            b.resumed()
            b.wait(lambda _: b.requested(block), "non-owner size request after resume")
            after = self.checkpoint("tui-resumed", "S", [a, b], {"P": a}, "P")
            require(before == after, "non-owning TUI changed the PTY grid after resume")
            require(b.resize_requests(block) == [(b.size[0], b.size[1] - 1)], "expected one resumed TUI resize")
            require(f"conn {b.conn} control up request session.own_block" not in b.audit.read_text(),
                    "resumed TUI tried to take the GUI's pane")
            b.detach()
            a.quit()
        require(not self.attachments("S"), "a direct attachment survived both exits")
        return True

    def close_and_restore(self, owner):
        a, b = self.a, self.b
        client = "gui" if owner is a else "tui"
        if owner is a:
            a.key("ctrl+shift+w")
        else:
            b.send(b"\x1dx")
        self.checkpoint(client + "-closes-pane", "S", [a, b], {"P": owner}, "P")
        streams = b.opened_streams()
        if owner is a:
            a.key("ctrl+alt+shift+t")
        else:
            b.send(b"\x1dU")
        phase = client + "-restores-pane"
        self.checkpoint(phase, "S", [a, b], {"P": owner, "Q": owner}, "Q", restored="Q")
        if phase in self.stale_restores:
            emit("stale-restored-pane", pane="Q", checkpoint=phase, result="fail",
                 new_tui_data_connections=b.opened_streams() - streams)
        a.key("ctrl+shift+v")
        b.paste()
        self.expect_inputs(Q=(1, 1))

    def run(self):
        a, b = self.a, self.b
        self.create("S", "P")
        self.create("U", "U")
        s = self.sessions["S"]
        bootstrap = self.peer.call("session.bootstrap", event_scope="all", attach_session_ids=[])
        require(bootstrap["selected_session"] is None, "observer selected a session")
        baseline = self.clients()
        require(baseline == {self.peer.client_id: "connected"}, "unexpected initial control clients")
        a.start(self.peer, s)
        a.resize(1150, 720)
        a_only = self.checkpoint("gui-alone", "S", [a], {"P": a}, "P")["P"]
        made = self.peer.call("session.new_split", session_id=s, anchor_id=self.blocks["P"], direction="vertical",
                              side="after", layout=self.fixtures["Q"].layout(self.lab.home), focus=False)
        self.blocks["Q"] = single_block(made)
        unique_ids(self.blocks.values())
        pair_a, pair_b = dict.fromkeys(("P", "Q"), a), dict.fromkeys(("P", "Q"), b)
        self.checkpoint("gui-split", "S", [a], pair_a, "P")
        with ExitStack() as stack:
            b.start(stack, self.peer, s)
            require(b.identity != a.identity, "GUI and TUI identities collided")
            emit("welcome", selected={"A": self.args.revision, "B": self.args.revision})
            first = self.checkpoint("tui-joins", "S", [a, b], pair_b, "P")
            require(first["P"][0] < a_only[0], "GUI and TUI need asymmetric widths")
            old_a = {p: a.requested(self.blocks[p]) for p in first}
            a.resize(1060, 675)
            a.wait(lambda: all(a.requested(self.blocks[p]) not in (None, old_a[p], first[p]) for p in first),
                   "GUI non-owner resize sent for both panes")
            require(self.checkpoint("gui-resize", "S", [a, b], pair_b, "P") == first, "non-owner changed the PTY grid")
            b.resize(WIDE)
            b.wait(lambda _: all((grid := b.requested(self.blocks[p])) and grid[0] == WIDE[0] for p in first),
                   "TUI owner resize sent for both panes")
            self.checkpoint("tui-resize", "S", [a, b], pair_b, "P")
            b.send(b"\x1do")
            self.checkpoint("tui-focus", "S", [a, b], pair_b, "Q")
            b.switch("S", "U")
            self.checkpoint("tui-switch-away", "S", [a], pair_a, "Q")
            self.checkpoint("tui-shows-standby", "U", [b], {"U": b}, "U")
            b.switch("U", "S")
            self.checkpoint("tui-switch-back", "S", [a, b], pair_b, "Q")
            self.lab.wait(lambda: not self.attachments("U"), TIMEOUT, "standby attachment released")
            old_a = a.identity
            a.quit()
            self.checkpoint("gui-detached", "S", [b], pair_b, "Q")
            a.start(self.peer, s)
            require(a.identity not in (old_a, b.identity), "GUI relaunch did not get a fresh identity")
            self.checkpoint("gui-rejoined", "S", [a, b], pair_a, "Q")
            a.key("ctrl+shift+Up")
            self.checkpoint("gui-focus", "S", [a, b], pair_a, "P")
            self.prepare_clipboard()
            self.overlapping_paste()
            self.checkpoint("focus-converged", "S", [a, b], pair_a, "Q")

            self.close_and_restore(a)
            old_b = b.identity
            b.detach()
            self.checkpoint("tui-detaches-first", "S", [a], pair_a, "Q")
            a.key("ctrl+shift+v")
            self.expect_inputs(Q=(1, 0))
            self.checkpoint("gui-accepts-paste", "S", [a], pair_a, "Q")

        with ExitStack() as stack:
            b.start(stack, self.peer, s)
            require(b.identity not in (old_b, a.identity), "TUI relaunch did not get a fresh identity")
            self.checkpoint("tui-rejoined", "S", [a, b], pair_b, "Q")
            self.close_and_restore(b)
            a.quit()
            self.checkpoint("gui-exits-first", "S", [b], pair_b, "Q")
            b.paste()
            self.expect_inputs(Q=(0, 1))
            self.checkpoint("tui-accepts-paste", "S", [b], pair_b, "Q")
            b.detach()
        require(not self.attachments("S") and not self.attachments("U"), "a direct attachment survived both exits")
        # Disconnected identities can remain resumable briefly after their sockets close.
        self.lab.wait(lambda: self.clients() == baseline, 70, "original control client baseline")
        emit("clean-quit", connections=len(baseline), direct=0, tty_restored=True)
        return not self.stale_restores


def executable(path):
    path = path.resolve()
    require(path.is_file() and os.access(path, os.X_OK), "a client or lab_grid binary is missing or not executable")
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name")
    for name in ("gui", "tui", "rex"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--grid-bin", type=Path)
    parser.add_argument("--revision", type=int, choices=range(API_MIN_REVISION, API_MAX_REVISION + 1), required=True)
    parser.add_argument("--backend", choices=("x11", "gnome"), required=True)
    parser.add_argument("--case", choices=("handoff", "hidden-tab", "resume"), default="handoff")
    args = parser.parse_args()
    args.gui, args.tui = executable(args.gui), executable(args.tui)
    args.grid_bin = executable(args.grid_bin or args.tui.parent / "examples" / "lab_grid")
    lab = GuiLab(args.name)
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    with fresh_lab(lab, dedicated_server(args.rex)):
        if args.backend == "gnome":
            Gnome(lab).start("1600x900")
        else:
            x11_start(lab, f":{200 + secrets.randbelow(30000)}", "1600x900")
        with backend(lab) as display, ControlPeer(lab.sock, args.revision, "observer",
                expected_pid=lab.children["server"].pid, check_interrupt=lab.check_interrupt) as peer:
            scenario = MixedHandoff(lab, display, args, peer)
            run_case = {"handoff": scenario.run, "hidden-tab": scenario.hidden_tab,
                        "resume": scenario.resume_without_ownership}
            restore_fresh = run_case[args.case]()
    emit("teardown", backend=args.backend, revision=args.revision)
    require(restore_fresh, "TUI drew the pre-close frame after Undo Close")


if __name__ == "__main__":
    try:
        main()
    except (BenchError, ProbeFailure, Failed, TuiError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
