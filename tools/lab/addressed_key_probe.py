#!/usr/bin/env -S python3 -I
"""Check addressed client.key against five PTYs on a fresh, headless Rex server."""

import argparse
import contextlib
from dataclasses import dataclass
import hashlib
import io
import os
from pathlib import Path
import re
import select
import signal
import sys
import time
import tty

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE))

from float_tab_probe import check_pins, emit  # noqa: E402
from lab import API_MAX_REVISION, API_MIN_REVISION, undo_close_args  # noqa: E402
from ownership_fixture import POLL, publish, read_record  # noqa: E402
from ownership_gui import fresh_lab  # noqa: E402
from ownership_probe import (ControlPeer, ProbeFailure, PTY_STABILITY_WINDOW, View,  # noqa: E402
                             dedicated_server, direct_attachments, identifier, require,
                             single_block, unique_ids)
from resume_audit import block_tag  # noqa: E402
from terminal_bench import BenchError, BenchLab  # noqa: E402
from terminal_link import BenchRelay, TIMEOUT  # noqa: E402

PANES = ("A", "N", "F", "T1", "T2")
BOUNDS = (0.1, 0.1, 0.5, 0.5)
KITTY_QUERY = b"\x1b[?11u"
PRESS, RELEASE = b"\x1b[106u", b"\x1b[106;1:3u"
KEY = "client.key"
ADDRESSED_TARGETS = (("inactive-tab", "T2"), ("unfocused-float", "F"), ("unfocused-tile", "N"))
ROUTING_CASES = tuple(name for name, _ in ADDRESSED_TARGETS) + ("press-release", "unaddressed")


def exit_status(results):
    return int(any(results.get(name) == "FAIL" for name in ROUTING_CASES))


class Mismatch(ProbeFailure):
    """A completed case disagreed with its expected result."""


def expect(condition, message):
    if not condition:
        raise Mismatch(message)


@dataclass(frozen=True)
class Sample:
    data: bytes
    grid: tuple


class Fixture:
    def __init__(self, root, pane):
        self.root = root
        self.request = root / (pane + ".request")
        self.ack = root / (pane + ".ack")
        self.sequence = 0

    def layout(self, pane, home):
        return {"block": {"flavor": "com.superlogical.terminal.shell", "label": pane, "options": {
            "cwd": str(home), "command": [sys.executable, "-I", "-B", str(Path(__file__).resolve()),
                                         "--fixture", str(self.root), pane],
        }}}

    def serve(self):
        tty.setraw(0)
        os.set_blocking(0, False)
        data, kitty = b"", False
        while (self.root / "active").exists():
            request = read_record(self.request)
            fresh = request is not None and request[0] > self.sequence
            if fresh and request[1] and not kitty:
                # Wait for the emulator's answer before measuring key events in the new mode.
                os.write(1, b"\x1b[>11u\x1b[?u")
                deadline = time.monotonic() + TIMEOUT
                reply = b""
                while len(reply) < len(KITTY_QUERY) and time.monotonic() < deadline:
                    if select.select([0], [], [], POLL)[0]:
                        reply += os.read(0, len(KITTY_QUERY) - len(reply))
                require(reply == KITTY_QUERY, "PTY did not confirm kitty keyboard mode")
                kitty = True
            if select.select([0], [], [], 0 if fresh else POLL)[0]:
                while len(data) <= 64:
                    try:
                        chunk = os.read(0, 65 - len(data))
                    except BlockingIOError:
                        break
                    if not chunk:
                        return
                    data += chunk
                require(len(data) <= 64, "PTY received too many bytes")
            if fresh:
                self.sequence = request[0]
                publish(self.ack, [self.sequence, data.hex(), list(os.get_terminal_size(0)), kitty])

    def sample(self, deadline, check, kitty):
        self.sequence += 1
        self.ack.unlink(missing_ok=True)
        publish(self.request, [self.sequence, kitty])
        while time.monotonic() < deadline:
            check()
            row = read_record(self.ack)
            if row is not None and row[0] == self.sequence:
                require(not kitty or row[3] is True, "PTY never entered kitty keyboard mode")
                grid = tuple(row[2])
                require(len(grid) == 2 and all(type(n) is int and n > 0 for n in grid), "invalid PTY grid")
                return Sample(bytes.fromhex(row[1]), grid)
            time.sleep(POLL)
        raise ProbeFailure("no fresh sample from PTY " + self.ack.stem)


def deltas(before, after):
    require(before.keys() == after.keys(), "PTY sample is missing a pane")
    require(all(after[p].data.startswith(b.data) for p, b in before.items()), "PTY input history changed")
    return {p: after[p].data[len(b.data):] for p, b in before.items()}


def check_delivery(before, after, expected):
    require(expected.keys() <= before.keys(), "key target has no PTY sample")
    for pane, data in deltas(before, after).items():
        want = expected.get(pane, b"")
        expect(data == want, f"{pane} received {len(data)} bytes; expected {len(want)} exact bytes")


def check_focus(before, after):
    expect(after.active == before.active, "reader saw a different active tab")
    expect(after.focus == before.focus, "reader saw a different tab focus")


def check_wire(trace, expected):
    sent = re.findall(r"control up request client\.key block=(\S+)$", trace, re.M)
    require(sent == expected, "writer relay saw a missing, extra or misaddressed key request")


class Scenario:
    def __init__(self, lab, writer, reader):
        self.lab, self.writer, self.reader = lab, writer, reader
        self.fixtures = {pane: Fixture(lab.dir, pane) for pane in PANES}
        self.peers = {writer.client_id: "W", reader.client_id: "R", None: None}
        self.results = {}
        self.key_targets = []
        self.layers = {}
        self.kitty = False

    def call(self, peer, rpc, **args):
        return peer.call(rpc, session_id=self.sid, **args)

    @staticmethod
    def accepted(peer, rpc, **payload):
        peer.send_request(rpc, **payload)
        return peer.receive_response().get("error") is None

    def layout(self, pane):
        return self.fixtures[pane].layout(pane, self.lab.home)

    def split(self, a, b):
        return {"split": {"direction": "horizontal", "ratio": 0.5,
                          "before": self.layout(a), "after": self.layout(b)}}

    def seed(self):
        w, r = self.writer, self.reader
        require(w.call("session.list")["sessions"] == [], "the new lab was not empty")
        made = w.call("session.create", label="Key lab", initial_windows=[
            {"window_label": "D", "layout": self.split("A", "N")},
            {"window_label": "T", "layout": self.split("T1", "T2")},
        ])
        self.sid = identifier(made["session_id"])
        d, t = made["initial_windows"]
        self.tabs = {"D": d["window_id"], "T": t["window_id"]}
        unique_ids(self.tabs.values())
        self.panes = dict(zip(("A", "N", "T1", "T2"), d["block_ids"] + t["block_ids"], strict=True))
        self.call(w, "session.attach")
        f = self.call(w, "session.new_layer", window_id=self.tabs["D"], bounds=BOUNDS,
                      layout=self.layout("F"), focus=False)
        self.panes["F"] = single_block(f)
        unique_ids(self.panes.values())
        self.call(r, "session.attach")
        self.require_attachments(w, r)
        self.reseed_focus()
        view, locations = self.read()
        require(view.panes == self.members(PANES), "seeded tabs have the wrong panes")
        require({p: locations[self.panes[p]]["kind"] for p in PANES}
                == {p: "floating" if p == "F" else "tiled" for p in PANES}, "seeded layers are wrong")
        self.samples = {p: Sample(b"", ()) for p in PANES}
        self.checkpoint("seed", layout={p: locations[self.panes[p]] for p in PANES})

    def members(self, panes):
        return {self.tabs[tab]: {self.panes[p] for p in panes if p.startswith("T") == (tab == "T")}
                for tab in self.tabs}

    def attached_ids(self):
        rows = self.call(self.reader, "session.list_clients")["clients"]
        return direct_attachments(rows, {self.writer.client_id, self.reader.client_id})

    def require_attachments(self, *peers):
        require(self.attached_ids() == {peer.client_id for peer in peers}, "unexpected set of direct attachments")

    def read(self):
        reply = self.call(self.reader, "session.view")
        view = View.from_reply(reply, self.sid)
        locations = {}
        for tab in reply.get("view", reply)["windows"]:
            for layer in tab["layers"]:
                lid = identifier(layer["layer_id"])
                alias = self.layers.setdefault(lid, f"L{len(self.layers) + 1}")
                for block in layer["blocks"]:
                    locations[block["block_id"]] = {"layer": alias, "kind": layer["kind"]}
        return view, locations

    def reseed_focus(self):
        # An observed routing failure must not change the preconditions of the next case.
        before, _ = self.read()
        for tab, pane in (("T", "T1"), ("D", "A")):
            if before.focus[self.tabs[tab]] != self.panes[pane]:
                self.focus("session.focus_block", block_id=self.panes[pane])
        if self.read()[0].active != self.tabs["D"]:
            self.focus("session.focus_window", window_id=self.tabs["D"])
        view, _ = self.read()
        require(view.active == self.tabs["D"] and view.focus == {self.tabs["D"]: self.panes["A"],
                                                                 self.tabs["T"]: self.panes["T1"]},
                "reader did not see the seeded focus")
        if before.active != view.active or before.focus != view.focus:
            emit("setup-focus", before=self.focus_record(before), after=self.focus_record(view))
        return view

    def focus_record(self, view):
        tabs = {v: k for k, v in self.tabs.items()}
        panes = {v: k for k, v in self.panes.items()}
        return {"view_revision": view.revision, "active": tabs[view.active],
                "focus": {tabs[t]: panes.get(p, "unknown") for t, p in view.focus.items()}}

    def sample(self, before, expected, grids):
        deadline = time.monotonic() + TIMEOUT
        stable_at = None
        while True:
            after = {p: self.fixtures[p].sample(deadline, self.lab.check_interrupt, self.kitty) for p in before}
            received = deltas(before, after)
            now = time.monotonic()
            matched = all(received[p] == expected.get(p, b"") for p in before)
            unexpected = any(not expected.get(p, b"").startswith(received[p]) for p in before)
            if (stable_at is not None and now >= stable_at) or now >= deadline - PTY_STABILITY_WINDOW:
                return after
            if stable_at is None and (unexpected or matched and all(after[p].grid == g for p, g in grids.items())):
                # The control reply is not a barrier for bytes and SIGWINCH reaching a child.
                stable_at = now + PTY_STABILITY_WINDOW

    def observe(self, stage, *, expected=None, grids=None, live=PANES, **facts):
        expected, grids = expected or {}, grids or {}
        before = {p: self.samples[p] for p in live}
        after = self.sample(before, expected, grids)
        view, locations = self.read()
        received = deltas(before, after)
        emit(stage, **self.focus_record(view), bytes={p: len(data) for p, data in received.items()},
             expected_bytes={p: len(expected.get(p, b"")) for p in before},
             exact_bytes=all(data == expected.get(p, b"") for p, data in received.items()),
             grids={p: s.grid for p, s in after.items()},
             owners={p: self.peers.get(view.owners[b], "unknown") for p, b in self.panes.items() if b in view.owners},
             **facts)
        self.samples.update(after)
        require(view.panes == self.members(live), "reader saw a different pane inventory")
        return view, locations, before, after

    def checkpoint(self, stage, **kwargs):
        view, locations, before, after = self.observe(stage, **kwargs)
        check_delivery(before, after, {})
        return view, locations

    def focus(self, method, **target):
        self.call(self.reader, method, **target)

    def key(self, stage, before, *, target=None, delivered=None, action="press", data=b"j"):
        payload = {"key": {"key": "key_j", "mods": "", "consumed_mods": "",
                           "text": "j" if action == "press" else "", "unshifted_codepoint": 106,
                           "composing": False, "action": action}}
        if target is not None:
            payload["block_id"] = self.panes[target]
        self.key_targets.append(block_tag(payload.get("block_id")))
        emit("send-key", stage=stage, target=target, action=action, **self.focus_record(before))
        accepted = self.accepted(self.writer, KEY, session_id=self.sid, **payload)
        expected = {delivered or target: data}
        view, _, prior_samples, samples = self.observe(stage, expected=expected, accepted=accepted)
        expect(accepted, "server refused client.key")
        check_delivery(prior_samples, samples, expected)
        check_focus(before, view)

    def pair(self):
        before = self.reseed_focus()
        self.kitty = True
        self.checkpoint("kitty-ready")
        self.key("pair-press", before, target="F", data=PRESS)
        self.focus("session.focus_window", window_id=self.tabs["T"])
        changed, _ = self.checkpoint("pair-reader-focus")
        require(changed.active == self.tabs["T"] and changed.focus == before.focus,
                "reader did not establish tab T with unchanged pane focus before release")
        self.key("pair-release", changed, target="F", action="release", data=RELEASE)

    def implicit(self):
        before = self.reseed_focus()
        self.key("unaddressed", before, delivered="A", data=PRESS)

    def cross_tab_focus(self):
        before = self.reseed_focus()
        accepted = self.accepted(self.reader, "session.focus_block", session_id=self.sid, block_id=self.panes["T2"])
        after, _, _, _ = self.observe("focus-other-tab", target="T2", before=self.focus_record(before))
        self.record("focus-block", accepted=accepted, **self.focus_record(after))

    def undo(self):
        _, locations, _, _ = self.observe("before-close")
        original = self.panes["F"]
        close_accepted = self.accepted(self.writer, "block.close", session_id=self.sid, block_id=original,
                                       **undo_close_args(self.writer.selected_revision))
        closed, _ = self.read()
        if original in closed.owners:
            self.observe("float-still-open")
            self.record("undo-close", close_accepted=close_accepted, reason="float remained open")
            return True
        live = tuple(p for p in PANES if p != "F")
        closed, _, _, _ = self.observe("float-closed", live=live)
        if not close_accepted:
            self.record("undo-close", close_accepted=False, reason="close was not acknowledged")
            return False
        accepted = self.accepted(self.writer, "client.undo_close")
        restored, placed = self.read()
        ids = restored.panes[self.tabs["D"]] - closed.panes[self.tabs["D"]]
        if len(ids) != 1:
            self.record("undo-close", accepted=accepted, reason="no unique restored pane in D",
                        before=self.focus_record(closed), after=self.focus_record(restored))
            return False
        restored_id = ids.pop()
        self.panes["F"] = restored_id
        before_layer = {"pane": "F", **locations[original]}
        after_layer = {"pane": "F" if original == restored_id else "F-new", **placed[restored_id]}
        after, _, _, _ = self.observe("float-restored", before=before_layer, after=after_layer,
                                      focus_before=self.focus_record(closed))
        self.record("undo-close", accepted=accepted, before=before_layer, after=after_layer,
                    focus_before=self.focus_record(closed), focus_after=self.focus_record(after))
        return True

    def resize(self, peer, grid):
        accepted = self.accepted(peer, "block.method", session_id=self.sid, block_id=self.panes["F"], method="resize",
                                 args=dict(columns=grid[0], rows=grid[1], cell_width_px=8, cell_height_px=16))
        emit("size-request", peer=self.peers[peer.client_id], pane="F", grid=grid, accepted=accepted)

    def take(self, peer):
        return self.accepted(peer, "session.own_block", session_id=self.sid, mode="take", block_ids=[self.panes["F"]])

    def handoff(self, *, prior_claim):
        w, r = self.writer, self.reader
        pane = self.panes["F"]
        grid_w, grid_r = (93, 28), (72, 19)
        if prior_claim:
            # The only reader size request is from detach-resize-only; taking can apply it without a resend.
            accepted = self.take(r)
            view, _, _, _ = self.observe("reader-owns-float", grids={"F": grid_r}, accepted=accepted)
            if view.owners[pane] != r.client_id:
                return {"reason": "reader did not take the float before the handoff"}
            self.call(w, "session.attach")
        self.require_attachments(w, r)
        if not self.take(w):
            return {"reason": "writer's take was refused before detach"}
        self.resize(w, grid_w)
        if not prior_claim:
            self.resize(r, grid_r)
        before, places, _, _ = self.observe("before-detach", grids={"F": grid_w}, prior_claim=prior_claim)
        if before.owners[pane] != w.client_id or places[pane]["kind"] != "floating":
            return {"reason": "writer did not own the float before detach"}
        accepted = self.accepted(w, "session.detach", session_id=self.sid)
        # Only reads and PTY samples follow detach until the checkpoint is complete.
        after, _, _, samples = self.observe("after-detach", grids={"F": grid_r}, prior_claim=prior_claim)
        attached = sorted(self.peers[client] for client in self.attached_ids())
        return {"accepted": accepted, "attached": attached, "owner": self.peers.get(after.owners[pane], "unknown"),
                "grid": samples["F"].grid}

    def handoffs(self, have_pane):
        if not have_pane:
            self.record("detach-resize-only", reason="no float to size after Undo Close")
            self.record("detach-prior-claim", reason="no float to size after Undo Close")
            return
        _, locations = self.read()
        pane = self.panes["F"]
        if locations[pane]["kind"] == "tiled":
            accepted = self.accepted(self.writer, "session.float_block", session_id=self.sid, block_id=pane,
                                     bounds=BOUNDS)
            emit("refloat-for-sizing", accepted=accepted)
        first = self.handoff(prior_claim=False)
        self.record("detach-resize-only", **first)
        if first.get("accepted") and first["attached"] == ["R"]:
            self.record("detach-prior-claim", **self.handoff(prior_claim=True))
        else:
            self.record("detach-prior-claim", reason="first detach not confirmed")

    def case(self, name, run):
        try:
            run()
        except Mismatch as error:
            # A mismatch is a result; an uncertain outcome must stop the run.
            self.results[name] = "FAIL"
            emit("case", name=name, status="FAIL", reason=str(error))
        else:
            self.results[name] = "PASS"
            emit("case", name=name, status="PASS")

    def record(self, name, **facts):
        self.results[name] = "OBSERVED"
        emit("case", name=name, status="OBSERVED", **facts)

    def run(self):
        self.seed()
        for name, pane in ADDRESSED_TARGETS:
            self.case(name, lambda: self.key(name, self.reseed_focus(), target=pane))
        self.case("press-release", self.pair)
        self.case("unaddressed", self.implicit)
        self.cross_tab_focus()
        self.handoffs(self.undo())


def run(lab, args):
    rex = dedicated_server(args.rex)
    with rex.open("rb") as binary:
        sha = hashlib.file_digest(binary, "sha256").hexdigest()
    with contextlib.ExitStack() as stack:
        with contextlib.redirect_stdout(io.StringIO()):
            stack.enter_context(fresh_lab(lab, rex))
        BenchRelay(lab, audit=True).start()
        w, r = (stack.enter_context(ControlPeer(sock, args.revision, alias, expected_pid=lab.children[role].pid,
                                              check_interrupt=lab.check_interrupt))
                for alias, sock, role in (("writer", lab.relay_sock, "relay"), ("reader", lab.sock, "server")))
        pins = {"writer": w.selected_revision, "reader": r.selected_revision}
        check_pins(args.revision, **pins)
        version = r.call("server.version")["rex_version"]
        require(isinstance(version, str) and re.fullmatch(r"[\w.+-]+", version, re.ASCII), "invalid server version")
        emit("welcome", backend="headless", server=version, sha256=sha, selected=pins)
        unique_ids((w.client_id, r.client_id))
        scenario = Scenario(lab, w, r)
        scenario.run()
        check_wire((lab.dir / "logs/relay.log").read_text(), scenario.key_targets)
        emit("relay", key_requests=len(scenario.key_targets), status="PASS")
    emit("teardown", status="PASS")
    emit("summary", revision=args.revision, cases=scenario.results)
    return exit_status(scenario.results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", metavar="NAME")
    parser.add_argument("--rex", type=Path, required=True, help="dedicated lab server binary")
    parser.add_argument("--revision", type=int, required=True, choices=range(API_MIN_REVISION, API_MAX_REVISION + 1),
                        help="exact revision both clients must select")
    args = parser.parse_args()
    lab = BenchLab(args.name)
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lab.interrupt)
    try:
        return run(lab, args)
    except (OSError, ValueError, TypeError, KeyError, BenchError, SystemExit) as error:
        # The JSON record contains only fixture aliases, not peer messages, local paths or raw IDs.
        reason = str(error) if isinstance(error, ProbeFailure) else type(error).__name__
        emit("error", status="FAIL", reason=reason)
        return 128 + lab.interrupted if lab.interrupted else 1


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--fixture" and sys.argv[3] in PANES:
        Fixture(Path(sys.argv[2]), sys.argv[3]).serve()
    else:
        sys.exit(main())
