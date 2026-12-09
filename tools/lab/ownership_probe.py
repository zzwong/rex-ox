#!/usr/bin/env -S python3 -I
"""Check two persistent wire peers and their PTYs on a fresh Rex lab server."""

import argparse
import contextlib
import io
import json
import os
import secrets
import shutil
import signal
import subprocess
import sys
import time
from collections import deque
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE))

from core import Lab, is_installed_rex, prepare_private_directory  # noqa: E402
from lab import API_MAX_REVISION, API_MIN_REVISION, _down, _server_start, undo_close_args  # noqa: E402
from ownership_fixture import Fixture, MARKERS, SLOTS  # noqa: E402
from terminal_link import ControlSocket, PROTOCOL, TIMEOUT  # noqa: E402

EVENT_LIMIT = 256
PTY_STABILITY_WINDOW = 0.2


class ProbeFailure(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise ProbeFailure(message)


def identifier(value):
    require(isinstance(value, str) and value.strip(), "missing or invalid object identity")
    return value


def unique_ids(values):
    ids = [identifier(value) for value in values]
    require(len(ids) == len(set(ids)), "ambiguous object identity")
    return set(ids)


def welcome_identity(message, revision):
    require(message.get("type") == "welcome" and message.get("protocol") == PROTOCOL,
            "expected a Rex control welcome")
    selected = message.get("api_revision")
    require(type(selected) is int and selected == revision, "Rex selected the wrong API revision")
    client = message.get("client")
    require(isinstance(client, dict) and client.get("resumed", False) is False, "expected a fresh client identity")
    return identifier(client.get("id"))


class ControlPeer(ControlSocket):
    def __init__(self, path, revision, alias, *, expected_pid=None, check_interrupt=lambda: None):
        super().__init__(path, revision, "ownership-probe-" + alias, expected_pid=expected_pid)
        self.check_interrupt = check_interrupt
        self.client_id = None
        self.selected_revision = None
        self.next_request = 0
        self.pending = None
        self.events = deque()

    def accept_welcome(self, message):
        self.client_id = welcome_identity(message, self.revision)
        self.selected_revision = message["api_revision"]

    def set_deadline(self, deadline):
        self.check_interrupt()
        super().set_deadline(deadline)

    def send_request(self, rpc, **payload):
        require(self.pending is None, "a control request is already pending")
        self.next_request += 1
        request_id = str(self.next_request)
        deadline = time.monotonic() + TIMEOUT
        self.pending = (request_id, deadline)
        self.send_json({"type": "request", "id": request_id, "method": rpc, "payload": payload}, deadline)

    def note_event(self, message):
        outer = message["payload"]
        if outer["type"] != "session_event":
            return
        payload = outer["payload"]
        if payload["event"]["type"] == "session_view_changed":
            revision = payload["event"]["payload"]["revision"]
            require(type(revision) is int and revision >= 0, "invalid view event revision")
            require(len(self.events) < EVENT_LIMIT, "too many queued view events")
            self.events.append((identifier(payload["session_id"]), revision))

    def receive_response(self):
        request_id, deadline = self.pending
        while True:
            message = self.message(deadline)
            if message.get("type") == "event":
                self.note_event(message)
            elif message.get("type") == "response" and message.get("id") == request_id:
                self.pending = None
                return message

    def finish_request(self, *, not_found=False):
        message = self.receive_response()
        error = message.get("error")
        if not_found:
            require(isinstance(error, dict) and error.get("code") == "not_found",
                    "empty undo history did not return not_found")
        else:
            require(error is None, "Rex rejected the request")
        return message.get("payload")

    def call(self, rpc, **payload):
        self.send_request(rpc, **payload)
        return self.finish_request()

    def changed(self, session, minimum_revision):
        """Use the subscribed view event, not a polling read, to trigger refresh."""
        deadline = time.monotonic() + TIMEOUT
        while True:
            while self.events:
                event_session, revision = self.events.popleft()
                require(event_session == session, "view event came from an unexpected session")
                if revision >= minimum_revision:
                    return revision
            message = self.message(deadline)
            if message.get("type") == "event":
                self.note_event(message)


def direct_attachments(rows, clients):
    ids = unique_ids(row["client_id"] for row in rows)
    require(ids <= clients and all(row["connection_state"] == "connected" for row in rows),
            "unexpected attached client identity or connection state")
    return ids


def require_owners(actual, expected):
    require(actual == expected, "view block owner differs from the expected peer")


class ProbeLab(Lab):
    """Retain the lab server handle until down has stopped its group."""

    server = None

    def env(self):
        return {key: value for key, value in super().env().items()
                if not key.startswith("REX_") or key == "REX_RUNTIME_DIR"}

    def spawn(self, *args, **kwargs):
        self.server = super().spawn(*args, **kwargs)
        return self.server


class Cancelled(ProbeFailure):
    pass


class Interrupt:
    signum = None

    def request(self, signum, _frame):
        # Launch must finish registering its child before teardown can start.
        self.signum = signum

    def check(self):
        if self.signum is not None:
            raise Cancelled("probe cancelled")


@contextlib.contextmanager
def private_server(lab, rex, interrupt):
    root = lab.dir.parent
    try:
        prepare_private_directory(root)
        prepare_private_directory(root / ".locks")
    except ValueError:
        raise ProbeFailure("choose a lab scratch directory you own that others cannot replace") from None
    with lab.try_lock_name() as locked:
        require(locked and not os.path.lexists(lab.dir), "choose a fresh, unreserved lab name")
        require(len(os.fsencode(lab.sock)) < 108, "the lab socket path is too long; choose a shorter lab name or scratch path")
        # Create the private root before Lab.make() creates its children.
        lab.dir.mkdir(mode=0o700)
        mailbox = lab.dir / "ownership"
        try:
            mailbox.mkdir(mode=0o700)
            (mailbox / "active").touch()
            with contextlib.redirect_stdout(io.StringIO()):
                _server_start(lab, str(rex))
            interrupt.check()
            yield mailbox
        finally:
            (mailbox / "active").unlink(missing_ok=True)
            # The standard lab down path checks for escaped PTY children as well.
            try:
                with contextlib.redirect_stdout(io.StringIO()):
                    clean = _down(lab) == 0
            finally:
                if lab.server is not None:
                    lab.server.wait(timeout=TIMEOUT)
            require(clean, "lab teardown found a remaining process; keep the lab for inspection")
            shutil.rmtree(lab.dir)


@dataclass(frozen=True)
class View:
    revision: int
    active: str
    focus: dict
    panes: dict
    owners: dict

    @classmethod
    def read(cls, peer, session):
        return cls.from_reply(peer.call("session.view", session_id=session), session)

    @classmethod
    def from_reply(cls, result, session):
        view = result.get("view", result)
        require(view["session_id"] == session, "Rex returned a different session view")
        revision = view["revision"]
        require(type(revision) is int and revision >= 0, "invalid view revision")
        windows = view["windows"]
        active = identifier(view["active_window_id"])
        require(active in unique_ids(window["window_id"] for window in windows), "active tab is not in the view")
        focus, panes, owners = {}, {}, {}
        for window in windows:
            tab = window["window_id"]
            blocks = [block for layer in window["layers"] for block in layer["blocks"]]
            ids = unique_ids(block["block_id"] for block in blocks)
            require(ids.isdisjoint(owners), "ambiguous block identity across tabs")
            focus[tab] = identifier(window["focused_block_id"])
            require(focus[tab] in ids, "focused pane is not in its tab")
            panes[tab] = ids
            for block in blocks:
                value = block.get("owner")
                owners[block["block_id"]] = identifier(value) if value is not None else None
        return cls(revision, active, focus, panes, owners)


def single_block(created):
    ids = unique_ids(created["block_ids"])
    require(len(ids) == 1, "create did not return exactly one block identity")
    return next(iter(ids))


def block_method(peer, session, block, method, **args):
    peer.send_request("block.method", session_id=session, block_id=block, method=method, args=args)


class Scenario:
    def __init__(self, a, b, clients, mailbox, home, emit, check_interrupt):
        self.a = a
        self.b = b
        self.clients = clients
        self.home = home
        self.emit = emit
        self.check_interrupt = check_interrupt
        self.actors = {a.client_id: "A", b.client_id: "B", None: None}
        epoch = secrets.token_hex(16)
        self.fixtures = {"P" + slot: Fixture(mailbox, slot, epoch) for slot in SLOTS}
        self.tabs = {}
        self.blocks = {}
        self.revision = -1
        self.counts = {name: (0, 0, 0) for name in self.fixtures}

    def call(self, peer, rpc, **args):
        return peer.call(rpc, session_id=self.session, **args)

    def take(self, peer):
        self.call(peer, "session.own_block", mode="take", block_ids=[self.blocks["P1"]])

    def resize(self, peer, grid):
        columns, rows = grid
        block_method(peer, self.session, self.blocks["P1"], "resize", columns=columns, rows=rows,
                     cell_width_px=8, cell_height_px=16)
        peer.finish_request()

    def sample(self, pane, grid, *, settle):
        fixture = self.fixtures[pane]
        deadline = time.monotonic() + TIMEOUT
        expected = self.counts[pane]
        while True:
            actual = fixture.sample(deadline, self.check_interrupt)
            require(all(got <= want for got, want in zip(actual.counts, expected)),
                    f"unexpected, duplicate or misrouted input at {pane}")
            if actual.counts == expected and (grid is None or actual.grid == grid):
                return {"sample": fixture.sequence, "columns": actual.columns, "rows": actual.rows,
                        "counts": list(actual.counts)}
            require(settle and time.monotonic() < deadline, f"PTY grid or input counts did not match at {pane}")

    def checkpoint(self, phase, *, attached, tree, owners, active=None, focused=None, refresh=None,
                   grid=None, settle=False, watch_input=False):
        first, second = (self.b, self.a) if refresh is self.a else (self.a, self.b)
        view = View.read(first, self.session)
        event = None
        if refresh is not None:
            require(view.revision > self.revision, "the mutation did not advance the view revision")
            # An event can be newer than the last checkpoint and still predate the mutation.
            event = refresh.changed(self.session, view.revision)
        require(view == View.read(second, self.session), "the two peers read different views")
        require(view.revision >= self.revision and (event is None or view.revision >= event),
                "a refreshed view is older than the expected revision")
        self.revision = view.revision
        require(view.panes == {self.tabs[tab]: {self.blocks[pane] for pane in panes} for tab, panes in tree.items()},
                "the view has unexpected tab or pane identities")
        require_owners(view.owners, {self.blocks[pane]: peer.client_id for pane, peer in owners.items()})
        if active is not None:
            require(view.active == self.tabs[active], "the peers read the wrong active tab")
        if focused is not None:
            require(view.focus[view.active] == self.blocks[focused], "the peers read the wrong focused pane")
        expected = {peer.client_id for peer in attached}
        for peer in (first, second):
            rows = self.call(peer, "session.list_clients")["clients"]
            require(direct_attachments(rows, self.clients) == expected, "unexpected direct attachment set")
        blocks = self.call(first, "session.list_blocks")["blocks"]
        require(unique_ids(block["block_id"] for block in blocks) == view.owners.keys(),
                "the full inventory has unexpected block identities")
        tab_alias = {value: key for key, value in self.tabs.items()}
        pane_alias = {value: key for key, value in self.blocks.items()}
        samples = self.sample_ptys(owners, grid, settle=settle, watch_input=watch_input)
        self.emit(phase, attached=sorted(self.actors[client] for client in expected), revision=view.revision,
                  active=tab_alias[view.active], focus={tab_alias[k]: pane_alias[v] for k, v in view.focus.items()},
                  event_revision=event, tree={tab_alias[k]: sorted(pane_alias[p] for p in v) for k, v in view.panes.items()},
                  inventory=sorted(pane_alias[b["block_id"]] for b in blocks),
                  owners={pane_alias[k]: self.actors[v] for k, v in view.owners.items()}, ptys=samples)

    def sample_ptys(self, panes, grid, *, settle, watch_input):
        stable = grid is not None or watch_input
        until = None
        while True:
            samples = {pane: self.sample(pane, grid if pane == "P1" else None, settle=settle) for pane in sorted(panes)}
            now = time.monotonic()
            if not stable or (until is not None and now >= until):
                return samples
            if until is None:
                # A queued resize or write can reach the PTY after its control reply.
                until = now + PTY_STABILITY_WINDOW
                settle = False

    def create(self):
        a, b = self.a, self.b
        require(a.call("session.list")["sessions"] == [], "the new lab was not empty")
        created = a.call("session.create", label="ownership", initial_windows=[{
            "layout": self.fixtures["P1"].layout(self.home),
        }])
        self.session = identifier(created["session_id"])
        windows = created["initial_windows"]
        require(len(windows) == 1, "create did not return exactly one initial tab")
        self.tabs["T1"] = identifier(windows[0]["window_id"])
        self.blocks["P1"] = single_block(windows[0])
        self.call(a, "session.attach")
        self.take(a)
        self.resize(a, (93, 28))
        boot = b.call("session.bootstrap", event_scope="all", attach_session_ids=[])
        require(boot["client_id"] == b.client_id, "the observer had a different client identity")
        require(boot["selected_session"] is None, "the observer selected a session")
        status = boot["server_status"]
        require(status["pid"] == b.expected_pid, "the observer reported a different server")
        require(status["tailscale"]["state"] == "disabled", "the lab server did not report private-only operation")
        sessions = boot["attach_all"]["sessions"]
        require(unique_ids(row["session_id"] for row in sessions) == {self.session}, "the observer saw unexpected sessions")

    def handoff(self):
        a, b = self.a, self.b
        large, narrow = (93, 28), (72, 19)
        single = {"T1": ("P1",)}
        self.checkpoint("observe", attached=(a,), tree=single, owners={"P1": a}, grid=large, settle=True)
        self.call(b, "session.attach")
        self.checkpoint("attach", attached=(a, b), tree=single, owners={"P1": a}, grid=large)
        self.resize(b, narrow)
        self.checkpoint("non-owner-resize", attached=(a, b), tree=single, owners={"P1": a}, grid=large)
        self.take(b)
        self.checkpoint("take-without-resize", attached=(a, b), tree=single, owners={"P1": b}, grid=narrow, settle=True)
        self.call(b, "session.detach")
        self.checkpoint("detach", attached=(a,), tree=single, owners={"P1": a}, grid=large, settle=True)

    def run(self):
        self.create()
        self.handoff()
        a, b = self.a, self.b
        self.call(b, "session.attach")
        created = self.call(a, "session.new_window", layout=self.fixtures["P2"].layout(self.home), focus=False)
        self.tabs["T2"] = identifier(created["window_id"])
        self.blocks["P2"] = single_block(created)
        created = self.call(a, "session.new_split", anchor_id=self.blocks["P1"], direction="horizontal", side="after",
                            layout=self.fixtures["P3"].layout(self.home), focus=False)
        require(created["anchor_id"] == self.blocks["P1"], "the split used the wrong pane identity")
        self.blocks["P3"] = single_block(created)
        unique_ids(self.tabs.values())
        unique_ids(self.blocks.values())
        tree = {"T1": ("P1", "P3"), "T2": ("P2",)}
        owners = {pane: a for pane in self.blocks}
        pair = dict(attached=(a, b), tree=tree, owners=owners)
        self.checkpoint("two-tabs-three-panes", **pair, active="T1", focused="P1")
        self.call(b, "session.focus_window", window_id=self.tabs["T2"])
        self.checkpoint("focus-second-tab", **pair, active="T2", focused="P2", refresh=a)
        self.call(a, "session.focus_window", window_id=self.tabs["T1"])
        self.checkpoint("focus-first-tab", **pair, active="T1", focused="P1", refresh=b)
        self.call(b, "session.focus_block", block_id=self.blocks["P3"])
        self.checkpoint("focus-split", **pair, active="T1", focused="P3", refresh=a)
        self.call(a, "session.focus_block", block_id=self.blocks["P1"])
        self.checkpoint("focus-original-pane", **pair, active="T1", focused="P1", refresh=b)

        for peer, pane, marker in zip((a, b), ("P1", "P2"), MARKERS):
            block_method(peer, self.session, self.blocks[pane], "write", data=marker.decode("ascii"))
        # Both writes are in flight before waiting for either acknowledgment.
        a.finish_request()
        b.finish_request()
        self.counts.update(P1=(1, 0, 0), P2=(0, 1, 0))
        self.checkpoint("addressed-writes", **pair, active="T1", focused="P1", settle=True, watch_input=True)

        self.call(a, "session.close_window", window_id=self.tabs["T2"], **undo_close_args(a.selected_revision))
        closed = dict(attached=(a, b), tree={"T1": tree["T1"]}, owners={"P1": a, "P3": a})
        self.checkpoint("close-tab", **closed, refresh=b)
        self.undo(b, not_found=True)
        self.checkpoint("tab-undo-empty-for-B", **closed)
        self.undo(a)
        self.checkpoint("restore-tab-for-A", **pair, refresh=b)

        self.call(a, "block.close", block_id=self.blocks["P3"], **undo_close_args(a.selected_revision))
        closed = dict(attached=(a, b), tree={"T1": ("P1",), "T2": tree["T2"]}, owners={"P1": a, "P2": a})
        self.checkpoint("close-pane", **closed, refresh=b)
        self.undo(b, not_found=True)
        self.checkpoint("pane-undo-empty-for-B", **closed)
        self.undo(a)
        self.checkpoint("restore-pane-for-A", **pair, refresh=b)

        self.take(b)
        self.checkpoint("take-one-of-three", attached=(a, b), tree=tree, owners={**owners, "P1": b})

    @staticmethod
    def undo(peer, *, not_found=False):
        peer.send_request("client.undo_close")
        peer.finish_request(not_found=not_found)


@contextlib.contextmanager
def private_peers(lab, rex, revision, interrupt):
    with private_server(lab, rex, interrupt) as mailbox, contextlib.ExitStack() as peers:
        pid = lab.server.pid
        a, b = (peers.enter_context(ControlPeer(lab.sock, revision, alias, expected_pid=pid,
                                               check_interrupt=interrupt.check)) for alias in ("A", "B"))
        unique_ids((a.client_id, b.client_id))
        yield a, b, mailbox


def run(lab, rex, revision, emit, interrupt):
    with private_peers(lab, rex, revision, interrupt) as (a, b, mailbox):
        emit("welcome", selected={"A": a.selected_revision, "B": b.selected_revision})
        interrupt.check()
        Scenario(a, b, {a.client_id, b.client_id}, mailbox, lab.home, emit, interrupt.check).run()


def dedicated_server(path):
    rex = path.resolve(strict=True)
    require(rex.is_file() and os.access(rex, os.X_OK) and not is_installed_rex(rex),
            "choose a dedicated lab server executable")
    return rex


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", metavar="NAME")
    parser.add_argument("--rex", type=Path, required=True, help="dedicated lab server binary")
    parser.add_argument("--revision", type=int, required=True, choices=range(API_MIN_REVISION, API_MAX_REVISION + 1),
                        help="exact revision in both welcomes")
    args = parser.parse_args()
    interrupt = Interrupt()
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupt.request)
    phase = "startup"

    def emit(name, **actual):
        nonlocal phase
        phase = name
        print(json.dumps({"phase": name, "status": "PASS", **actual}), flush=True)

    try:
        rex = dedicated_server(args.rex)
        run(ProbeLab(args.name), rex, args.revision, emit, interrupt)
        interrupt.check()
        emit("teardown")
    except (OSError, ValueError, TypeError, KeyError, AttributeError, subprocess.SubprocessError, SystemExit) as error:
        # Discard peer error messages, process output, raw IDs and local paths.
        reason = str(error) if type(error) in (ProbeFailure, Cancelled) else "lab, control connection or PTY failed"
        print(json.dumps({"after": phase, "status": "FAIL", "reason": reason}), file=sys.stderr, flush=True)
        return 128 + interrupt.signum if interrupt.signum else 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
