#!/usr/bin/env -S python3 -I
"""Qualify two independent rex-gui workspaces on a single private Rex server."""

import argparse
import contextlib
import json
import os
import re
import secrets
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import prepare_private_directory, wait_for
from gnome import Gnome
from lab import API_MAX_REVISION, API_MIN_REVISION, _server_start, backend, gui_start, shot, x11_start
from ownership_fixture import Fixture
from ownership_probe import ControlPeer, ProbeFailure, View, dedicated_server, identifier, require, single_block, unique_ids
from ownership_audit import identity_tag, workspace_welcomes
from resume_audit import block_tag
from smoke import BoundsFile, Failed, tailscale_fixture
from terminal_bench import BenchError, BenchLab, Events, child_exit, guard_socket_paths

TIMEOUT = 15
PANE = "pane-split-right:"


def emit(phase, **facts):
    print(json.dumps({"phase": phase, **facts}), flush=True)


class GuiLab(BenchLab):
    def forget(self, role, pid):
        # The Xvfb readiness check reaps its own failed launch.
        child = self.children.get(role)
        if child and child.pid == pid and child.returncode is not None:
            del self.children[role]
        super().forget(role, pid)

    def env(self, **extra):
        env = super().env(**extra)
        if driver := os.environ.get("VK_DRIVER_FILES"):
            env["VK_DRIVER_FILES"] = driver
        return env


@contextlib.contextmanager
def fresh_lab(lab, rex, *, restore=False, config=None):
    prepare_private_directory(lab.dir.parent)
    prepare_private_directory(lab.dir.parent / ".locks")
    guard_socket_paths(lab)
    with lab.try_lock_name() as locked:
        require(locked and not os.path.lexists(lab.dir), "choose a fresh, unreserved lab name")
        lab.dir.mkdir(mode=0o700)
        active = lab.dir / "active"
        try:
            active.touch()
            if config is not None:
                (lab.dir / "init.lua").write_text(config)
            _server_start(lab, str(rex), restore=restore)
            yield
        finally:
            active.unlink(missing_ok=True)
            require(lab.cleanup() == 0, "lab teardown found a remaining process")
            shutil.rmtree(lab.dir)


def select_workspace(rows, welcomes, revision, pid):
    """Only a direct attachment can distinguish the workspace from its observers."""
    matches = [(row["client_id"], conn) for row in rows if row["connection_state"] == "connected"
               for conn, pin, tag, process in welcomes
               if (pin, tag, process) == (revision, identity_tag(row["client_id"]), pid)]
    require(len(matches) <= 1, "ambiguous directly attached workspace")
    return matches[0] if matches else None


def shown(bounds, blocks, focus):
    # Inactive headers expose their buttons only while hovered.
    headers = {name.removeprefix(PANE) for name in bounds if name.startswith(PANE)}
    return focus in headers and headers <= set(blocks)


def wait_for_paint(lab, events, alias, child, timeout=TIMEOUT):
    return lab.wait(lambda: events.read().frames, timeout,
                    alias + " terminal paint instrumentation (build rex-gui with --features terminal-bench)", child)


class Actor:
    def __init__(self, lab, display, args, alias):
        self.lab, self.display, self.args, self.alias = lab, display, args, alias
        self.profile = lab.dir / alias
        self.role = "gui-" + alias
        self.sock = self.profile / "rex" / "server.sock"
        self.sock.parent.mkdir(parents=True)
        self.audit = lab.dir / "logs" / f"relay-{alias}.log"
        control = self.profile / "relay.json"
        control.write_text("{}\n")
        lab.spawn("relay-" + alias, [sys.executable, "-I", str(Path(__file__).with_name("relay.py")),
                                    str(self.sock), str(lab.sock), str(control), "--audit-ownership"], lab.env())
        wait_for(self.sock, TIMEOUT, "the actor's relay")
        self.generation = 0

    def start(self, peer, session, *, startup_command=None, settings_override=None, motion="off", pin=True):
        self.generation += 1
        root = self.profile / f"launch-{self.generation}"
        root.mkdir()
        self.bounds = BoundsFile(root / "bounds")
        self.paint = Events(root / "paint")
        self.paint.path.touch()
        dark = self.alias == "A"
        settings = {"client_label": "lab-" + self.alias, "toolbar_layout": "left", "sidebar_width": 250,
                    "pane_headers": "always", "color_scheme": "dark" if dark else "light",
                    "theme_dark": "Kiln", "theme_light": "Paper"}
        if startup_command is not None:
            settings["startup_command"] = startup_command
        settings.update(settings_override or {})
        self.child, self.window = gui_start(self.lab, self.args.bin, session, False, json.dumps(settings),
                                             False, motion, bounds=self.bounds.path,
                                             api_revision=self.args.revision if pin else None,
                                             terminal_trace=self.paint.path, gui_path=tailscale_fixture(self.lab.dir),
                                             actor=self.alias)

        def identify():
            rows = peer.call("session.list_clients", session_id=session)["clients"]
            welcomes = [welcome[:4] for welcome in self.welcomes() if welcome[4] == "fresh"]
            return select_workspace(rows, welcomes, self.args.revision, self.child.pid)

        self.identity, self.conn = self.wait(identify, "workspace WELCOME and direct attachment")
        wait_for_paint(self.lab, self.paint, self.alias, self.child)

    def welcomes(self):
        return workspace_welcomes(self.audit.read_text())

    def wait(self, read, what):
        return self.lab.wait(read, TIMEOUT, self.alias + " " + what, self.child)

    def requests(self):
        prefix = f"conn {self.conn} control up request "
        return [line.split(prefix, 1)[1] for line in self.audit.read_text().splitlines() if prefix in line]

    def theme_counts(self, blocks):
        # Include sidebar and home-sync sockets on this profile's private endpoint.
        requests = re.findall(r"control up request (.+)$", self.audit.read_text(), re.M)
        return {alias: requests.count("block.method/set_theme block=" + block_tag(block))
                for alias, block in blocks.items()}

    def requested(self, block):
        prefix = "block.method/resize block=" + block_tag(block) + " grid="
        for line in reversed(self.requests()):
            if line.startswith(prefix):
                return tuple(map(int, line[len(prefix):].split("x")))
        return None

    def resize(self, width, height):
        x = 0 if self.alias == "A" else 750
        if self.args.backend == "x11":
            self.display.resize_window(self.window, x, 40, width, height)
        else:
            self.display.result("let w = global.get_window_actors().map(a => a.meta_window)"
                                f".find(w => w.get_id() === {self.window} && w.get_pid() === {self.child.pid});"
                                f"w.move_resize_frame(true, {x}, 40, {width}, {height}); JSON.stringify(true)")

    def origin(self):
        if self.args.backend == "x11":
            return self.display.window_place(self.window)
        return self.display.window_buffer_rect(self.window)[:2]

    def key(self, chord):
        self.display.activate(self.window)
        self.display.run([chord])

    def next_session(self):
        self.key("ctrl+shift+p")
        self.bounds.wait_for("palette")
        self.display.run(["text:next session", "sleep:0.25", "Return"])

    def quit(self):
        self.key("ctrl+shift+q")
        result = self.lab.wait(lambda: child_exit(self.child), TIMEOUT, self.alias + " clean quit")
        require(result.si_code == os.CLD_EXITED and result.si_status == 0, "workspace did not exit successfully")
        self.lab.reap(self.role)


class TwoGui:
    def __init__(self, lab, display, args, peer, *, fixture_mode="counts"):
        self.lab, self.args, self.peer = lab, args, peer
        self.a, self.b = [Actor(lab, display, args, alias) for alias in ("A", "B")]
        self.sessions, self.tabs, self.blocks = {}, {}, {}
        self.fixtures = {name: Fixture(lab.dir, str(i), secrets.token_hex(12), mode=fixture_mode)
                         for i, name in enumerate(("P", "Q", "U"), 1)}
        self.revisions = {}
        self.painted_tokens = {}

    def create(self, session, pane):
        made = self.peer.call("session.create", label="lab-" + session, initial_windows=[{
            "layout": self.fixtures[pane].layout(self.lab.home)}])
        self.sessions[session] = identifier(made["session_id"])
        tab, = made["initial_windows"]
        self.tabs[session] = identifier(tab["window_id"])
        self.blocks[pane] = single_block(tab)

    def split(self, *, focus):
        made = self.peer.call("session.new_split", session_id=self.sessions["S"], anchor_id=self.blocks["P"],
                              direction="vertical", side="after", layout=self.fixtures["Q"].layout(self.lab.home),
                              focus=focus)
        self.blocks["Q"] = single_block(made)
        unique_ids(self.blocks.values())

    def clients(self):
        rows = self.peer.call("client.list")["clients"]
        unique_ids(row["client_id"] for row in rows)
        return {row["client_id"]: row["connection_state"] for row in rows}

    def sample(self, pane, *, paint=False):
        sample = self.fixtures[pane].sample(time.monotonic() + TIMEOUT, self.lab.check_interrupt,
                                          action="paint" if paint else None)
        require(sample.counts == (0, 0, 0), "unexpected terminal input")
        return sample.grid

    def checkpoint(self, phase, session, attached, owners, focus, screens):
        sid, tab = self.sessions[session], self.tabs[session]
        blocks = {p: self.blocks[p] for p in owners}
        expected = {blocks[p]: actor.identity for p, actor in owners.items()}

        def observe():
            rows = self.peer.call("session.list_clients", session_id=sid)["clients"]
            if any(row["connection_state"] != "connected" for row in rows):
                return None
            view = View.read(self.peer, sid)
            if (unique_ids(r["client_id"] for r in rows) == {a.identity for a in attached}
                    and view.owners == expected and view.active == tab and view.focus[tab] == blocks[focus]
                    and view.panes == {tab: set(blocks.values())}):
                return view
            return None

        view = self.lab.wait(observe, TIMEOUT, phase + " attachments, tree, focus and owners")
        require(view.revision >= self.revisions.get(session, 0), "session view revision went backwards")
        self.revisions[session] = view.revision
        for actor in screens:
            actor.wait(lambda: shown(actor.bounds.read(), blocks.values(), blocks[focus]), phase + " visible panes")

        def grids():
            actual = {p: self.sample(p) for p in blocks}
            return actual if all(actual[p] == owners[p].requested(block) for p, block in blocks.items()) else None

        # Layout can publish an intermediate request which the PTY genuinely reaches.
        last, since = None, 0

        def settled():
            nonlocal last, since
            current = grids()
            if current != last:
                last, since = current, time.monotonic()
            return current if time.monotonic() - since >= 0.35 else None

        actual = self.lab.wait(settled, TIMEOUT, phase + " stable PTYs at owning workspace's requested size")
        start = time.monotonic_ns()
        for p in blocks:
            require(self.sample(p, paint=True) == actual[p], "PTY changed while publishing a paint marker")
            self.painted_tokens[p] = self.fixtures[p].paint_token
        tokens = [self.painted_tokens[p] for p in blocks]
        for actor in screens:
            actor.wait(lambda: actor.paint.painted_after(tokens, start), phase + " fresh paint")
        until = time.monotonic() + 0.25
        while time.monotonic() < until:
            require(grids() == actual, "PTY did not retain the owner's size")
        require(observe() == view, "workspace view changed during the checkpoint")
        emit(phase, session=session, attached=[a.alias for a in attached], owners={p: a.alias for p, a in owners.items()},
             revision=view.revision, focus=focus, ptys=actual, painted=[a.alias for a in screens],
             requests={a.alias: {p: a.requested(block) for p, block in blocks.items()} for a in screens})
        return actual

    def setup(self):
        self.create("S", "P")
        self.create("U", "U")
        bootstrap = self.peer.call("session.bootstrap", event_scope="all", attach_session_ids=[])
        require(bootstrap["selected_session"] is None, "observer selected a session")
        baseline = self.clients()
        require(baseline == {self.peer.client_id: "connected"}, "unexpected initial control clients")
        self.peer.events.clear()
        return baseline

    def clean_quit(self, baseline):
        self.a.quit()
        self.b.quit()
        self.lab.wait(lambda: self.clients() == baseline, 70, "original client IDs and connection states")
        for sid in self.sessions.values():
            self.lab.wait(lambda: not self.peer.call("session.list_clients", session_id=sid)["clients"],
                          70, "final direct attachment release")
        emit("clean-quit", connections=len(baseline), direct=0)


class Handoff(TwoGui):
    def run(self):
        a, b = self.a, self.b
        baseline = self.setup()
        s, u = self.sessions["S"], self.sessions["U"]
        a.start(self.peer, s)
        a.resize(1150, 720)
        large = self.checkpoint("A-alone", "S", [a], {"P": a}, "P", [a])["P"]
        b.start(self.peer, u)
        require(a.identity != b.identity, "workspace identities collided")
        b.resize(745, 510)
        narrow = self.checkpoint("B-alone", "U", [b], {"U": b}, "U", [b])["U"]
        require(all(x > y for x, y in zip(large, narrow)), "solo grids must differ in both dimensions")
        b.bounds.find(suffix="s:" + s)
        before_split = View.read(self.peer, s).revision
        self.split(focus=False)
        pair_a, pair_b = dict.fromkeys(("P", "Q"), a), dict.fromkeys(("P", "Q"), b)
        self.checkpoint("B-observes-S", "S", [a], pair_a, "P", [a])
        pattern = rf"control down view session={identity_tag(s)} revision=(\d+)$"
        b.wait(lambda: any(int(r) > before_split for r in re.findall(pattern, b.audit.read_text(), re.M)),
               "passive notification of S split")
        require(shown(b.bounds.read(), [self.blocks["U"]], self.blocks["U"]), "observer left its workspace")
        self.checkpoint("unrelated-U", "U", [b], {"U": b}, "U", [b])
        themes = b.theme_counts(self.blocks)
        require(themes["P"] == themes["Q"] == 0, "observer themed S")
        require(a.theme_counts(self.blocks)["U"] == 0, "observer themed U")

        b.next_session()
        first = self.checkpoint("B-joins-S", "S", [a, b], pair_b, "P", [a, b])
        a.display.activate(a.window)
        self.checkpoint("activate-A", "S", [a, b], pair_b, "P", [a, b])
        old_a = {p: a.requested(self.blocks[p]) for p in first}
        a.resize(1060, 675)
        a.wait(lambda: all(a.requested(self.blocks[p]) not in (None, old_a[p], first[p]) for p in first),
               "non-owner resize sent for both panes")
        require(self.checkpoint("resize-A", "S", [a, b], pair_b, "P", [a, b]) == first, "non-owner resized PTY")
        b.display.activate(b.window)
        b.resize(815, 580)
        b.wait(lambda: all(b.requested(self.blocks[p]) not in (None, first[p]) for p in first),
               "owner resize sent for both panes")
        second = self.checkpoint("resize-B", "S", [a, b], pair_b, "P", [a, b])
        require(all(second[p] != first[p] for p in first), "owner resize did not change both PTYs")
        b.key("ctrl+shift+Down")
        self.checkpoint("focus-Q", "S", [a, b], pair_b, "Q", [a, b])
        b.next_session()
        self.checkpoint("B-leaves-S", "S", [a], pair_a, "Q", [a])
        self.checkpoint("B-returns-U", "U", [b], {"U": b}, "U", [b])
        b.next_session()
        self.checkpoint("B-rejoins-S", "S", [a, b], pair_b, "Q", [a, b])

        a.key("ctrl+shift+w")
        self.checkpoint("A-closes-Q", "S", [a, b], {"P": b}, "P", [a, b])
        b.key("ctrl+alt+shift+t")
        b.wait(lambda: f"conn {b.conn} control down undo not_found" in b.audit.read_text(), "empty Undo Close reply")
        self.checkpoint("B-empty-undo", "S", [a, b], {"P": b}, "P", [a, b])
        a.next_session()
        self.checkpoint("A-shows-U", "U", [a], {"U": a}, "U", [a])
        self.checkpoint("A-hidden-hold", "S", [a, b], {"P": b}, "P", [b])
        a.key("ctrl+alt+shift+t")
        self.checkpoint("A-restores-Q", "S", [a, b], pair_a, "Q", [a, b])
        self.palette_control()
        a.next_session()
        self.checkpoint("A-returns-U", "U", [a], {"U": a}, "U", [a])
        self.checkpoint("A-disowns-S", "S", [a, b], pair_b, "Q", [b])
        self.lab.wait(lambda: len(self.peer.call("session.list_clients", session_id=s)["clients"]) == 1,
                      70, "hidden undo lease expiry")
        self.checkpoint("A-detaches-S", "S", [b], pair_b, "Q", [b])
        old_a = a.identity
        a.quit()
        self.checkpoint("B-survives-A-quit", "S", [b], pair_b, "Q", [b])
        a.start(self.peer, s)
        require(a.identity not in (old_a, b.identity), "relaunched workspace did not get a fresh identity")
        self.checkpoint("fresh-A", "S", [a, b], pair_a, "Q", [a, b])
        self.clean_quit(baseline)

    def palette_control(self):
        background = self.fixtures["Q"].sample(time.monotonic() + TIMEOUT, self.lab.check_interrupt, action="background")
        require(background.counts == (0, 0, 0), "unexpected input during terminal background query")
        emit("PTY-default", pane="Q", background=background.background)
        require(background.background == "17140f", "restored PTY did not report Kiln's background")
        # Sample the sidebar and the blank terminal below the pane header separately.
        for actor in (self.a, self.b):
            actor.display.activate(actor.window)
            x, y = actor.origin()
            header = actor.bounds.wait_for(PANE + self.blocks["Q"])
            coords = [(x + 90, y + 360), (x + header.center[0], y + header.center[1] + 50)]
            path = shot(self.lab, "palette-" + actor.alias)
            colors = []
            for px, py in coords:
                rgb = subprocess.check_output(["magick", str(path), "-crop", f"1x1+{px}+{py}", "+repage",
                                               "-depth", "8", "rgb:-"], env=self.lab.env(), timeout=10)
                require(len(rgb) == 3, "missing palette sample")
                colors.append(rgb.hex())

            require(colors == (["0f0d0a", "17140f"] if actor is self.a else ["ebe4d6", "faf6ee"]),
                    "wrong chrome or terminal default background")
            emit("palette-" + actor.alias, chrome=colors[0], terminal=colors[1], set_theme=actor.theme_counts(self.blocks))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("name")
    p.add_argument("--bin", type=Path, required=True, help="rex-gui built with --features terminal-bench")
    p.add_argument("--rex", type=Path, required=True)
    p.add_argument("--revision", type=int, choices=range(API_MIN_REVISION, API_MAX_REVISION + 1), required=True)
    p.add_argument("--backend", choices=("x11", "gnome"), required=True)
    p.add_argument("--case", choices=("handoff", "late", "close-late-tab", "close-detached-block"), required=True)
    p.add_argument("--target-only", action="store_true",
                   help="verify that Keep session preserves peer work in a Close Tab case")
    p.add_argument("--shots", type=Path, help="save Close Tab screenshot candidates to this existing directory")
    args = p.parse_args()
    if args.target_only and not args.case.startswith("close-"):
        p.error("--target-only requires a Close Tab case")
    if not args.bin.is_file():
        p.error("--bin requires an existing rex-gui binary")
    lab = GuiLab(args.name)
    if args.shots is not None:
        args.shots = args.shots.resolve()
        if not args.case.startswith("close-") or not args.shots.is_dir() or args.shots.is_relative_to(lab.dir):
            p.error("--shots requires a Close Tab case and an existing directory outside the lab")
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    with fresh_lab(lab, dedicated_server(args.rex)):
        if args.backend == "gnome":
            Gnome(lab).start("1600x900")
        else:
            x11_start(lab, f":{200 + secrets.randbelow(30000)}", "1600x900")
        with backend(lab) as display, ControlPeer(lab.sock, args.revision, "observer",
                expected_pid=lab.children["server"].pid, check_interrupt=lab.check_interrupt) as peer:
            if args.case == "late":
                from ownership_faults import LateReplies

                LateReplies(lab, display, args, peer).run()
            elif args.case == "handoff":
                Handoff(lab, display, args, peer).run()
            else:
                from ownership_gui_close import GuiClose

                GuiClose(lab, display, args, peer).run()
    emit("teardown", backend=args.backend, revision=args.revision)


if __name__ == "__main__":
    try:
        main()
    except (BenchError, ProbeFailure, Failed) as error:
        sys.exit(str(error))
