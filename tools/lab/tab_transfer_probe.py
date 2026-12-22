#!/usr/bin/env -S python3 -I
"""Check positioned tab transfers with attached and unattached Rex callers."""

import argparse
import hashlib
import json
import secrets
import signal
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE))

from lab import API_MAX_REVISION  # noqa: E402
from ownership_close import block_locations, observation  # noqa: E402
from ownership_fixture import Fixture  # noqa: E402
from ownership_probe import (TIMEOUT, Cancelled, Interrupt, ProbeFailure, ProbeLab, View, dedicated_server,  # noqa: E402
                             direct_attachments, identifier, private_peers, require, single_block, unique_ids)

TRANSFER = "session.transfer_window"
SOURCE = ("s1", "s2")
DESTINATION = ("d1", "d2", "d3")


def session_view(reply, session):
    view = reply.get("view", reply)
    require(view["session_id"] == session, "Rex returned a different session view")
    return view


def revision(value):
    require(type(value) is int and value >= 0, "invalid revision")
    return value


def windows_state(view):
    if "windows" not in view:
        return "missing"
    if view["windows"] is None:
        return "null"
    require(isinstance(view["windows"], list), "invalid windows field")
    return "nonempty" if view["windows"] else "empty"


def mutate(peer, method, **payload):
    try:
        return observation(peer, method, **payload)
    except Cancelled:
        raise
    except (OSError, ValueError, KeyError, TypeError) as error:
        raise ProbeFailure(f"{method}: outcome unknown; not retried") from error


class TransferProbe:
    def __init__(self, a, b, mailbox, home, emit, interrupt):
        self.a, self.b = a, b
        self.home, self.emit, self.interrupt = home, emit, interrupt
        epoch = secrets.token_hex(16)
        self.fixtures = {tab: Fixture(mailbox, str(slot), epoch)
                         for slot, tab in enumerate(SOURCE + DESTINATION, 1)}
        self.tabs = {}
        self.blocks = {}
        self.sessions = {}

    def create(self, session, tabs):
        result = self.b.call("session.create", label=f"Lab {session}",
                             initial_windows=[{"layout": self.fixtures[tab].layout(self.home)} for tab in tabs])
        self.sessions[session] = identifier(result["session_id"])
        windows = result["initial_windows"]
        require(len(windows) == len(tabs), "create did not return all requested tabs")
        for tab, window in zip(tabs, windows, strict=True):
            self.tabs[tab] = identifier(window["window_id"])
            self.blocks[tab] = single_block(window)

    def check_attachments(self):
        clients = {self.a.client_id, self.b.client_id}
        for session in self.sessions.values():
            rows = self.b.call("session.list_clients", session_id=session)["clients"]
            require(direct_attachments(rows, clients) == self.attached, "unexpected caller attachment")

    def listed(self):
        return unique_ids(row["session_id"] for row in self.b.call("session.list")["sessions"])

    def view(self, session):
        sid = self.sessions[session]
        return session_view(self.b.call("session.view", session_id=sid), sid)

    def inventory(self, session):
        return block_locations(self.b.call("session.list_blocks", session_id=self.sessions[session]))

    def snapshot(self):
        return {session: (self.view(session), self.inventory(session)) for session in self.sessions}

    def alias(self, window):
        return next((tab for tab, value in self.tabs.items() if window == value), None if window is None else "unknown")

    def blocks_match(self, session, snapshot, tabs):
        view, inventory = snapshot
        return (View.from_reply(view, self.sessions[session]).panes == {self.tabs[tab]: {self.blocks[tab]} for tab in tabs}
                and inventory == {self.blocks[tab]: self.tabs[tab] for tab in tabs})

    def layout_matches(self, session, snapshot, tabs):
        return self.order(snapshot[0]) == list(tabs) and self.blocks_match(session, snapshot, tabs)

    def order(self, view):
        return [self.alias(window["window_id"]) for window in view["windows"]]

    def paint(self, tab):
        fixture = self.fixtures[tab]
        # The PTY writes before acknowledging; a restarted child cannot answer the next sequence.
        sample = fixture.sample(time.monotonic() + TIMEOUT, self.interrupt.check, action="paint")
        require(sample.counts == (0, 0, 0), "unexpected input in the transfer fixture")
        return {"sample": fixture.sequence, "paint": fixture.paint_token}

    def transfer(self, tab, before):
        self.check_attachments()
        return mutate(self.a, TRANSFER, session_id=self.sessions["S"], window_id=self.tabs[tab],
                      to_session_id=self.sessions["D"], before_window_id=self.tabs[before], focus=False)

    def reject(self, phase, tab, before):
        baseline = self.snapshot()
        _, error = self.transfer(tab, before)
        now = self.snapshot()
        unchanged = {session: baseline[session] == now[session] for session in baseline}
        self.emit(phase, status="PASS" if error == "not_found" and all(unchanged.values()) else "FAIL",
                  tab=tab, before=before, error=error, unchanged=unchanged,
                  orders={session: self.order(view) if windows_state(view) == "nonempty" else []
                          for session, (view, _) in now.items()})
        require(all(unchanged.values()), f"{phase}: invalid anchor did not leave both sessions unchanged")
        return error == "not_found"

    def move_first(self, baseline):
        pty_before = self.paint("s1")
        reply, error = self.transfer("s1", "d2")
        now = self.snapshot()
        source, destination = now["S"][0], now["D"][0]
        orders = {"S": self.order(source), "D": self.order(destination)}
        if error is not None:
            unchanged = now == baseline
            self.emit("move-first", status="FAIL", error=error, orders=orders, unchanged=unchanged)
            require(unchanged, "move-first: refusal did not leave both sessions unchanged")
            return False

        expected = ("d1", "s1", "d2", "d3")
        exact_order = orders == {"S": ["s2"], "D": list(expected)}
        blocks_intact = self.blocks_match("S", now["S"], ("s2",)) and self.blocks_match("D", now["D"], expected)
        active = self.alias(destination["active_window_id"])
        self.emit("move-first", status="PASS" if exact_order and blocks_intact and active == "d1" else "FAIL",
                  orders=orders, active=active, exact_order=exact_order, blocks_intact=blocks_intact,
                  pty_before=pty_before, pty_after=self.paint("s1"), reply_revision=revision(reply["revision"]))
        require(exact_order, "move-first: wrong tab order; Rex may have ignored before_window_id")
        require(blocks_intact, "move-first: tab or block IDs changed")
        require(active == "d1", "move-first: Rex changed the destination active tab despite focus=false")
        return True

    def close(self, session, tab, expected):
        _, error = mutate(self.b, "session.close_window", session_id=self.sessions[session], window_id=self.tabs[tab])
        require(error is None, f"close {tab}: Rex replied {error}")
        require(self.layout_matches(session, (self.view(session), self.inventory(session)), expected),
                f"close {tab}: unexpected tab order or block IDs")
        self.emit("close-tab", session=session, tab=tab, order=list(expected))

    def move_last(self, destination_before):
        baseline = self.snapshot()
        require(self.layout_matches("S", baseline["S"], ("s2",)), "move-last: s2 is not the sole source tab")
        pty_before = self.paint("s2")
        reply, error = self.transfer("s2", "d1")
        listed = self.listed()
        sid = self.sessions["S"]
        read, view_error = observation(self.b, "session.view", session_id=sid)
        source = session_view(read, sid) if view_error is None else None
        windows = windows_state(source) if source is not None else None
        source_revision = revision(source["revision"]) if source is not None else None
        reply_revision = revision(reply["revision"]) if error is None else None
        same_revision = source_revision == reply_revision if source_revision is not None and reply_revision is not None else None
        kept = sid in listed
        destination = self.view("D")
        destination_state = (destination, self.inventory("D"))
        active = self.alias(destination["active_window_id"])
        expected = ("s2", *destination_before)
        exact_order = self.order(destination) == list(expected)
        blocks_intact = self.blocks_match("D", destination_state, expected)
        unchanged = None
        if error is not None:
            unchanged = {"S": kept and (source, self.inventory("S")) == baseline["S"],
                         "D": destination_state == baseline["D"]}
        passed = (error is None and kept and windows in ("null", "empty") and same_revision
                  and exact_order and blocks_intact and active == "d1")
        self.emit("move-last", status="PASS" if passed else "FAIL", error=error, source_listed=kept,
                  windows=windows, view_error=view_error, view_revision=source_revision, reply_revision=reply_revision,
                  same_revision=same_revision, order=self.order(destination), active=active,
                  exact_order=exact_order, blocks_intact=blocks_intact, unchanged=unchanged,
                  pty_before=pty_before, pty_after=self.paint("s2") if error is None else None)
        if error is not None:
            require(all(unchanged.values()), "move-last: refusal did not leave both sessions unchanged")
            raise ProbeFailure(f"move-last: Rex replied {error}")
        require(exact_order, "move-last: wrong tab order; Rex may have ignored before_window_id")
        require(blocks_intact, "move-last: tab or block IDs changed")
        require(active == "d1", "move-last: Rex changed the destination active tab despite focus=false")
        require(kept and windows in ("null", "empty") and same_revision,
                f"move-last: expected listed source with null or empty windows at reply revision; windows={windows}")

    def run(self, attached):
        status = self.b.call("server.status")
        require(status["pid"] == self.b.expected_pid and status["tailscale"]["state"] == "disabled",
                "expected the private lab server")
        require(not self.listed(), "the new lab was not empty")
        self.create("S", SOURCE)
        self.create("D", DESTINATION)
        unique_ids(self.sessions.values())
        unique_ids(self.tabs.values())
        unique_ids(self.blocks.values())
        self.attached = {self.a.client_id, self.b.client_id} if attached else {self.b.client_id}
        for session in self.sessions.values():
            self.b.call("session.attach", session_id=session)
            if attached:
                self.a.call("session.attach", session_id=session)
        self.check_attachments()
        self.b.call("session.focus_window", session_id=self.sessions["D"], window_id=self.tabs["d1"])
        initial = self.snapshot()
        require(self.layout_matches("S", initial["S"], SOURCE) and self.layout_matches("D", initial["D"], DESTINATION),
                "setup did not establish the initial tab order and block IDs")
        require(initial["D"][0]["active_window_id"] == self.tabs["d1"], "setup did not focus d1")
        self.emit("setup", orders={"S": list(SOURCE), "D": list(DESTINATION)}, active="d1",
                  attached=["A", "B"] if attached else ["B"])

        source_anchor_rejected = self.reject("source-anchor", "s1", "s2")
        moved = self.move_first(initial)
        destination = ("d1", "s1", "d2") if moved else ("d1", "d2")
        self.close("D", "d3", destination)
        require(self.tabs["d3"] not in [window["window_id"] for window in self.view("S")["windows"]],
                "close-anchor: d3 still exists in the source")
        stale_anchor_rejected = self.reject("stale-anchor", "s2", "d3")
        if not moved:
            # After a confirmed refusal, prepare a sole tab without resending the move.
            self.close("S", "s1", ("s2",))
        self.move_last(destination)
        require(moved and source_anchor_rejected and stale_anchor_rejected, "an earlier transfer check failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", metavar="NAME", help="fresh lab name stem beginning with ttp-")
    parser.add_argument("--rex", type=Path, required=True, help="dedicated lab server binary")
    parser.add_argument("--revision", type=int, required=True, choices=range(22, API_MAX_REVISION + 1),
                        help="exact revision in both welcomes")
    args = parser.parse_args()
    if not args.name.startswith("ttp-"):
        parser.error("NAME must begin with ttp-")
    interrupt = Interrupt()
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupt.request)
    try:
        rex = dedicated_server(args.rex)
        with rex.open("rb") as stream:
            print(json.dumps({"phase": "fixture", "sha256": hashlib.file_digest(stream, "sha256").hexdigest(),
                              "revision": args.revision}), flush=True)
    except (OSError, ValueError):
        parser.error("expected a readable, dedicated lab server executable")

    failed = False
    for caller, suffix in (("attached", "a"), ("unattached", "u")):
        phase = "startup"

        def emit(name, *, status="PASS", **actual):
            nonlocal phase
            phase = name
            print(json.dumps({"caller": caller, "phase": name, "status": status, **actual}), flush=True)

        try:
            lab = ProbeLab(f"{args.name}-{suffix}")
            try:
                with private_peers(lab, rex, args.revision, interrupt) as (a, b, mailbox):
                    emit("welcome", selected={"A": a.selected_revision, "B": b.selected_revision})
                    TransferProbe(a, b, mailbox, lab.home, emit, interrupt).run(caller == "attached")
            finally:
                if lab.server is not None and not lab.dir.exists():
                    print(json.dumps({"caller": caller, "phase": "teardown", "status": "PASS"}), flush=True)
        except (OSError, ValueError, TypeError, KeyError, AttributeError, subprocess.SubprocessError, SystemExit) as error:
            reason = str(error) if isinstance(error, ProbeFailure) else "lab, control connection or PTY failed"
            print(json.dumps({"caller": caller, "after": phase, "status": "FAIL", "reason": reason}), flush=True)
            failed = True
        # An unknown outcome must not trigger another attempt on the same fixture state.
        if interrupt.signum:
            return 128 + interrupt.signum
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
