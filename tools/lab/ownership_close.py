#!/usr/bin/env -S python3 -I
"""Measure the last-tab Close Tab interleavings on a fresh Rex lab server."""

import argparse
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

from lab import API_MAX_REVISION, API_MIN_REVISION, undo_close_args  # noqa: E402
from ownership_fixture import Fixture  # noqa: E402
from ownership_probe import (TIMEOUT, Cancelled, Interrupt, ProbeFailure, ProbeLab, View, dedicated_server,  # noqa: E402
                             direct_attachments, identifier, private_peers, require, single_block, unique_ids)


def block_locations(reply):
    rows = reply["blocks"]
    require(rows is None or isinstance(rows, list), "invalid block inventory")
    rows = [] if rows is None else rows
    unique_ids(row["block_id"] for row in rows)
    locations = {}
    for row in rows:
        tab = row.get("window_id")
        if tab is None:
            require(row.get("placement") == "detached", "block without a tab is not detached")
        locations[row["block_id"]] = identifier(tab) if tab is not None else None
    return locations


def observation(peer, method, **payload):
    peer.send_request(method, **payload)
    response = peer.receive_response()
    error = response.get("error")
    if error is not None:
        require(isinstance(error, dict), "malformed Rex error")
        return None, identifier(error.get("code"))
    return response.get("payload"), None


class CloseRace:
    def __init__(self, a, b, mailbox, home, emit, interrupt):
        self.a, self.b = a, b
        self.home = home
        self.emit = emit
        self.interrupt = interrupt
        epoch = secrets.token_hex(16)
        self.fixtures = {pane: Fixture(mailbox, slot, epoch) for pane, slot in (("P", "1"), ("Q", "2"), ("R", "3"))}

    def sample(self, pane):
        fixture = self.fixtures[pane]
        sample = fixture.sample(time.monotonic() + TIMEOUT, self.interrupt.check)
        require(sample.counts == (0, 0, 0), "unexpected input in the close fixture")
        return {"sample": fixture.sequence, "columns": sample.columns, "rows": sample.rows}

    def create_session(self, pane):
        created = self.a.call("session.create", initial_windows=[{"layout": self.fixtures[pane].layout(self.home)}])
        windows = created["initial_windows"]
        require(len(windows) == 1, "expected one initial tab")
        window = windows[0]
        return identifier(created["session_id"]), identifier(window["window_id"]), single_block(window)

    def run(self, case):
        a, b, emit = self.a, self.b, self.emit
        require(case in ("late-tab", "detached-block"), "unknown close interleaving")
        status = a.call("server.status")
        require(status["pid"] == a.expected_pid and status["tailscale"]["state"] == "disabled",
                "expected the private lab server")
        require(a.call("session.list")["sessions"] == [], "the new lab was not empty")
        target, tab, original = self.create_session("P")
        standby, standby_tab, standby_block = self.create_session("R")
        unique_ids((target, standby))
        unique_ids((tab, standby_tab))
        unique_ids((original, standby_block))
        boot = b.call("session.bootstrap", event_scope="all", attach_session_ids=[])
        require(boot["client_id"] == b.client_id and boot["selected_session"] is None,
                "the standby reader did not bootstrap as B without an attachment")
        standby_view = View.read(b, standby)
        require(standby_view.panes == {standby_tab: {standby_block}}, "wrong standby tree")
        emit("standby-before", session="U", revision=standby_view.revision, pty=self.sample("R"))

        b.call("session.attach", session_id=target)
        attached = View.from_reply(a.call("session.attach", session_id=target), target)
        require(attached.panes == {tab: {original}}, "attach did not show the sole target tab")
        clients = {a.client_id, b.client_id}
        rows = b.call("session.list_clients", session_id=target)["clients"]
        require(direct_attachments(rows, clients) == clients, "both peers must be directly attached")
        emit("attach", actor="A", attached=["A", "B"], session="S", tree={"T": ["P"]},
             revision=attached.revision, pty=self.sample("P"))

        sessions = unique_ids(row["session_id"] for row in a.call("session.list")["sessions"])
        require(sessions == {target, standby}, "expected the target and the unrelated standby session")
        emit("list", actor="A", sessions=["S", "U"])
        inventory = block_locations(a.call("session.list_blocks", session_id=target))
        require(inventory == {original: tab}, "preflight inventory must contain only the target tab's block")
        emit("inventory", actor="A", blocks={"P": "T"})

        peer_tab = None
        if case == "detached-block":
            shell = self.fixtures["Q"].layout(self.home)["block"]
            peer_block = identifier(b.call("session.new_block", session_id=target, **shell)["block_id"])
            unique_ids((original, standby_block, peer_block))
            require(block_locations(b.call("session.list_blocks", session_id=target)) == {original: tab, peer_block: None},
                    "B's detached block was missing or the inventory changed unexpectedly")
            emit("peer-create", actor="B", method="session.new_block", blocks={"P": "T", "Q": None}, pty=self.sample("Q"))

        final = View.read(a, target)
        require(final.panes == {tab: {original}} and final.revision >= attached.revision,
                "the final view did not confirm the sole target tab")
        emit("final-view", actor="A", tree={"T": ["P"]}, revision=final.revision)
        if final.revision != attached.revision:
            emit("result", status="CHANGED", reason="the view revision advanced before destroy")
            return

        if case == "late-tab":
            created = b.call("session.new_window", session_id=target, layout=self.fixtures["Q"].layout(self.home))
            peer_tab, peer_block = identifier(created["window_id"]), single_block(created)
            unique_ids((tab, standby_tab, peer_tab))
            unique_ids((original, standby_block, peer_block))
            newer = View.read(b, target)
            require(newer.panes == {tab: {original}, peer_tab: {peer_block}} and newer.revision > final.revision,
                    "B's new tab was not confirmed at a newer revision")
            emit("peer-create", actor="B", method="session.new_window", tree={"T": ["P"], "V": ["Q"]},
                 revision=newer.revision, pty=self.sample("Q"))

        # A uses the completed preflight without incorporating B's diagnostic reads.
        emit("destroy", actor="A", method="session.destroy", session="S", undoable=True)
        _, error = observation(a, "session.destroy", session_id=target, **undo_close_args(a.selected_revision))
        sessions = unique_ids(row["session_id"] for row in b.call("session.list")["sessions"])
        require(sessions in ({standby}, {target, standby}), "standby missing or unexpected session after destroy")
        reply, inventory_error = observation(b, "session.list_blocks", session_id=target)
        require(inventory_error is None or (target not in sessions and inventory_error in ("session_not_found", "not_found")),
                "could not inspect the target inventory after destroy")
        after = block_locations(reply) if inventory_error is None else {}
        require(after.items() <= {original: tab, peer_block: peer_tab}.items(), "unexpected block or tab after destroy")
        require(View.read(b, standby) == standby_view, "the standby view changed during destroy")
        require(block_locations(b.call("session.list_blocks", session_id=standby)) == {standby_block: standby_tab},
                "the standby block inventory changed during destroy")
        emit("standby-after", session="U", revision=standby_view.revision, pty=self.sample("R"))

        reproduced = error is None and target not in sessions and not after
        emit("result", status="REPRODUCED" if reproduced else "CHANGED", destroy="accepted" if error is None else "rejected",
             sessions=["S", "U"] if target in sessions else ["U"],
             target_inventory=inventory_error or "available",
             target_blocks=[alias for block, alias in ((original, "P"), (peer_block, "Q")) if block in after])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", metavar="NAME")
    parser.add_argument("--rex", type=Path, required=True, help="dedicated lab server binary")
    parser.add_argument("--revision", type=int, required=True, choices=range(API_MIN_REVISION, API_MAX_REVISION + 1),
                        help="exact revision in both welcomes")
    parser.add_argument("--case", required=True, choices=("late-tab", "detached-block"))
    args = parser.parse_args()
    interrupt = Interrupt()
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupt.request)
    phase = "startup"

    def emit(name, *, status="PASS", **actual):
        nonlocal phase
        phase = name
        print(json.dumps({"case": args.case, "phase": name, "status": status, **actual}), flush=True)

    try:
        rex = dedicated_server(args.rex)
        lab = ProbeLab(args.name)
        with private_peers(lab, rex, args.revision, interrupt) as (a, b, mailbox):
            emit("welcome", selected={"A": a.selected_revision, "B": b.selected_revision})
            interrupt.check()
            CloseRace(a, b, mailbox, lab.home, emit, interrupt).run(args.case)
        interrupt.check()
        emit("teardown")
    except (OSError, ValueError, TypeError, KeyError, AttributeError, subprocess.SubprocessError, SystemExit) as error:
        reason = str(error) if type(error) in (ProbeFailure, Cancelled) else "lab, control connection or PTY failed"
        print(json.dumps({"case": args.case, "after": phase, "status": "FAIL", "reason": reason}),
              file=sys.stderr, flush=True)
        return 128 + interrupt.signum if interrupt.signum else 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
