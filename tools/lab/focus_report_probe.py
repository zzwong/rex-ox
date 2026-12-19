#!/usr/bin/env -S python3 -I
"""Compare shared pane selection and addressed focus reports on a private Rex server."""

import argparse
import json
import os
import re
import select
import signal
import subprocess
import sys
import time
import tty
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE))

from lab import API_MAX_REVISION, API_MIN_REVISION  # noqa: E402
from ownership_fixture import POLL, publish, read_record  # noqa: E402
from ownership_probe import (Cancelled, Interrupt, ProbeFailure, ProbeLab, View,  # noqa: E402
                             block_method, dedicated_server, direct_attachments, identifier,
                             private_peers, require, single_block)
from terminal_link import TIMEOUT  # noqa: E402

FOCUS_IN, FOCUS_OUT, STATUS_REPLY = b"\x1b[I", b"\x1b[O", b"\x1b[0n"
REPORTS = {FOCUS_IN: "I", FOCUS_OUT: "O"}
TOKENS = re.compile(b"|".join(re.escape(code) for code in (*REPORTS, STATUS_REPLY)))
OBSERVATION = 0.2
# The hex-encoded sample and its sequence must fit the mailbox record.
INPUT_LIMIT = 224


def reports(data):
    matches = TOKENS.findall(data)
    return {"focus": "".join(REPORTS.get(code, "") for code in matches) or "-",
            "status_replies": matches.count(STATUS_REPLY),
            "other_bytes": len(data) - sum(map(len, matches))}


def matches_step(observed, expected):
    return expected.keys() <= observed.keys() and all(
        sample == {"focus": expected.get(pane, "-"), "status_replies": 1, "other_bytes": 0}
        for pane, sample in observed.items()
    )


class Recorder:
    def __init__(self, mailbox, pane):
        self.mailbox = mailbox
        self.pane = pane
        self.request = mailbox / (pane + ".request")
        self.ack = mailbox / (pane + ".ack")
        self.sequence = 0

    def layout(self, home):
        return {"block": {"flavor": "com.superlogical.terminal.shell", "options": {
            "cwd": str(home), "command": [sys.executable, "-I", "-B", str(Path(__file__).resolve()),
                                         "--record", str(self.mailbox), self.pane],
        }}}

    def serve(self):
        tty.setraw(0)
        os.write(1, b"FocusLabReady")
        sample = bytearray()
        pending = None
        while (self.mailbox / "active").exists():
            request = read_record(self.request)
            if pending is None and request is not None and request[0] > self.sequence:
                self.sequence, mode = request
                command = {True: b"\x1b[?1004h", False: b"\x1b[?1004l", None: b""}[mode]
                pending = len(sample)
                os.write(1, command + b"\x1b[5n")
            if select.select([0], [], [], POLL)[0]:
                data = os.read(0, INPUT_LIMIT + 1)
                if not data:
                    return
                sample.extend(data)
                require(len(sample) <= INPUT_LIMIT, "PTY input exceeded the sample limit")
            if pending is not None and sample.find(STATUS_REPLY, pending) != -1:
                publish(self.ack, [self.sequence, sample.hex()])
                sample.clear()
                pending = None

    def sample(self, check_interrupt, mode=None):
        self.sequence += 1
        publish(self.request, [self.sequence, mode])
        deadline = time.monotonic() + TIMEOUT
        while time.monotonic() < deadline:
            check_interrupt()
            record = read_record(self.ack)
            if record is not None and record[0] == self.sequence:
                return bytes.fromhex(record[1])
            time.sleep(POLL)
        raise ProbeFailure(f"PTY {self.pane} did not return a fresh status reply")


class Scenario:
    def __init__(self, lab, mailbox, a, b, emit, check_interrupt):
        self.lab, self.mailbox = lab, mailbox
        self.a, self.b = a, b
        self.emit, self.check_interrupt = emit, check_interrupt
        self.recorders = {}
        self.blocks = {}
        self.steps = 0
        self.failures = 0

    def call(self, peer, method, **args):
        return peer.call(method, session_id=self.session, **args)

    def layout(self, pane):
        self.recorders[pane] = Recorder(self.mailbox, pane)
        return self.recorders[pane].layout(self.lab.home)

    def event(self, peer, action, pane="P"):
        self.call(peer, "block.event", block_id=self.blocks[pane],
                  event={"type": "focus", "payload": {"action": action}})

    def take(self, peer):
        self.call(peer, "session.own_block", mode="take", block_ids=[self.blocks["P"]])

    def detach(self, peer):
        self.call(peer, "session.detach")

    def attach(self, peer):
        self.call(peer, "session.attach")

    def view(self):
        return View.read(self.a, self.session)

    def selection(self, pane):
        view = self.view()
        require(view.focus[view.active] == self.blocks[pane], "Rex selected the wrong pane")

    def attachments(self, peers):
        rows = self.call(self.a, "session.list_clients")["clients"]
        actual = direct_attachments(rows, {self.a.client_id, self.b.client_id})
        require(actual == {peer.client_id for peer in peers}, "unexpected attachment set")

    def sample(self, step, expected, *, mode=None):
        self.check_interrupt()
        time.sleep(OBSERVATION)
        ptys = {pane: reports(rec.sample(self.check_interrupt, mode if pane == "P" else None))
                for pane, rec in self.recorders.items()}
        ok = matches_step(ptys, expected)
        self.steps += 1
        self.failures += not ok
        self.emit(step, "PASS" if ok else "FAIL", ptys=ptys)

    def pane(self, peer, pane):
        self.call(peer, "session.focus_block", block_id=self.blocks[pane])
        self.selection(pane)

    def tab(self, peer, window, pane):
        self.call(peer, "session.focus_window", window_id=window)
        self.selection(pane)

    def seed(self):
        created = self.a.call("session.create", label="Focus lab", initial_windows=[{"layout": self.layout("P")}])
        self.session = identifier(created["session_id"])
        first, = created["initial_windows"]
        self.first_tab = identifier(first["window_id"])
        self.blocks["P"] = single_block(first)
        self.attach(self.a)
        self.attach(self.b)
        self.take(self.a)
        self.attachments((self.a, self.b))
        self.selection("P")
        require(self.view().owners[self.blocks["P"]] == self.a.client_id, "A did not own P")

    def mode_gating(self):
        a, b = self.a, self.b
        self.sample("mode-off", {}, mode=False)
        self.event(a, "out")
        self.event(a, "in")
        self.sample("disabled-A-out-in", {})
        self.sample("mode-on", {}, mode=True)
        self.event(a, "out")
        self.event(a, "in")
        self.sample("enabled-A-out-in", {"P": "OI"})
        self.sample("mode-off-again", {}, mode=False)
        self.event(b, "in")
        self.event(b, "out")
        self.event(a, "in")
        self.event(a, "out")
        self.sample("disabled-B-A-in-out", {})
        self.sample("mode-on-again", {}, mode=True)
        self.event(a, "in")
        self.sample("mode-on-gain", {"P": "I"})

    def switches(self):
        a, b = self.a, self.b
        split = self.call(a, "session.new_split", anchor_id=self.blocks["P"], direction="horizontal",
                          side="after", layout=self.layout("Q"), focus=False)
        require(split["anchor_id"] == self.blocks["P"], "Rex split the wrong pane")
        self.blocks["Q"] = single_block(split)
        created = self.call(a, "session.new_window", layout=self.layout("R"), focus=False)
        self.second_tab = identifier(created["window_id"])
        self.blocks["R"] = single_block(created)
        require(self.view().panes == {self.first_tab: {self.blocks["P"], self.blocks["Q"]},
                                      self.second_tab: {self.blocks["R"]}}, "unexpected pane layout")
        self.selection("P")
        for pane in ("Q", "R"):
            require(reports(self.recorders[pane].sample(self.check_interrupt, True)) == reports(STATUS_REPLY),
                    "unexpected startup input at a new recorder")
        self.sample("three-recorders-ready", {})
        self.pane(b, "Q")
        self.sample("B-selects-Q", {"P": "O", "Q": "I"})
        self.pane(a, "P")
        self.sample("A-selects-P", {"P": "I", "Q": "O"})
        self.tab(a, self.second_tab, "R")
        self.sample("A-selects-second-tab", {"P": "O", "R": "I"})
        self.tab(b, self.first_tab, "P")
        self.sample("B-selects-first-tab", {"P": "I", "R": "O"})
        self.pane(a, "P")
        self.sample("A-reselects-P", {})

    def addressed(self):
        a, b = self.a, self.b
        original = self.view()
        require(original.owners[self.blocks["P"]] == a.client_id, "A did not own P")
        self.event(a, "out")
        self.sample("A-reports-out", {"P": "O"})
        for first, second, order in ((a, b, "AB"), (b, a, "BA")):
            for peer, action, want in ((first, "in", "I"), (second, "in", "-"),
                                       (first, "out", "O"), (second, "out", "-")):
                alias = "A" if peer is a else "B"
                self.event(peer, action)
                self.sample(f"{order}-{alias}-{action}", {"P": want})
                require(self.view() == View.read(b, self.session) == original,
                        "addressed focus changed the sampled view")
        self.event(a, "in")
        self.sample("restore-P-in", {"P": "I"})
        self.event(a, "out")
        self.sample("A-out-before-selection", {"P": "O"})
        self.pane(b, "Q")
        self.sample("B-selects-Q-after-out", {"Q": "I"})
        self.pane(a, "P")
        self.sample("A-selects-P-without-gain", {"P": "I", "Q": "O"})
        self.tab(b, self.second_tab, "R")
        self.sample("B-hides-P", {"P": "O", "R": "I"})
        hidden = self.view()
        self.event(a, "in")
        self.event(a, "out")
        self.sample("A-reports-in-out-to-hidden-P", {"P": "IO"})
        require(self.view() == hidden, "addressed focus changed the hidden pane's sampled view")
        self.tab(a, self.first_tab, "P")
        self.sample("A-returns-to-P", {"P": "I", "R": "O"})

    def lifecycle(self):
        a, b = self.a, self.b
        self.take(b)
        require(self.view().owners[self.blocks["P"]] == b.client_id, "B did not own P")
        self.sample("B-takes-P", {})
        self.detach(b)
        self.attachments((a,))
        self.sample("B-detaches", {})
        self.detach(a)
        self.sample("A-detaches-last", {})
        self.attach(a)
        self.sample("A-reattaches", {})
        self.take(a)
        require(self.view().owners[self.blocks["P"]] == a.client_id, "A did not retake P")
        self.sample("A-retakes-P", {})
        self.event(a, "out")
        self.sample("A-out-before-last-detach", {"P": "O"})
        self.detach(a)
        self.sample("A-detaches-while-out", {})
        self.attach(a)
        self.sample("A-reattaches-while-out", {})
        self.event(a, "in")
        self.sample("A-reports-in-after-reattach", {"P": "I"})
        # Let Rex consider A's prior size request when B leaves.
        block_method(a, self.session, self.blocks["P"], "resize", columns=93, rows=28,
                     cell_width_px=8, cell_height_px=16)
        a.finish_request()
        self.attach(b)
        self.take(b)
        require(self.view().owners[self.blocks["P"]] == b.client_id, "B did not retake P")
        self.sample("B-reattaches-and-retakes-P", {})
        self.event(b, "out")
        self.sample("B-out-before-disconnect", {"P": "O"})
        # Use a normal WebSocket close so the probe does not test resume.
        b.send(8, (1000).to_bytes(2, "big"), time.monotonic() + TIMEOUT)
        b.connections.close()
        deadline = time.monotonic() + TIMEOUT
        while True:
            rows = self.call(a, "session.list_clients")["clients"]
            if not any(row["client_id"] == b.client_id and row["connection_state"] == "connected" for row in rows):
                break
            require(time.monotonic() < deadline, "Rex still lists B as connected")
            time.sleep(POLL)
        self.sample("B-disconnects", {})
        owner = self.view().owners[self.blocks["P"]]
        require(owner in (a.client_id, b.client_id, None), "unknown owner after B disconnected")
        self.emit("owner-after-disconnect", owner={a.client_id: "A", b.client_id: "B", None: "none"}[owner])
        if owner != a.client_id:
            self.take(a)
            self.sample("A-takes-P-after-disconnect", {})
        require(self.view().owners[self.blocks["P"]] == a.client_id, "A did not regain P after B disconnected")
        self.event(a, "in")
        self.sample("A-reports-in-after-disconnect", {"P": "I"})

    def run(self):
        self.seed()
        self.mode_gating()
        self.switches()
        self.addressed()
        self.lifecycle()


def emit(phase, status="PASS", **fields):
    print(json.dumps({"phase": phase, "status": status, **fields}), flush=True)


def run(lab, rex, revision, interrupt):
    with private_peers(lab, rex, revision, interrupt) as (a, b, mailbox):
        version = subprocess.check_output([str(rex), "version"], env=lab.env(), stderr=subprocess.DEVNULL,
                                          timeout=TIMEOUT)
        build = re.match(rb"rex ([0-9]+\.[0-9]+\.[0-9]+(?:-(?:snapshot|preview)\.[0-9]+)?)\n", version)
        require(build is not None, "unrecognized Rex build version")
        emit("welcome", build=build[1].decode("ascii"), revisions={"A": a.selected_revision, "B": b.selected_revision})
        scenario = Scenario(lab, mailbox, a, b, emit, interrupt.check)
        scenario.run()
    interrupt.check()
    emit("teardown")
    emit("summary", "FAIL" if scenario.failures else "PASS", steps=scenario.steps, failures=scenario.failures)
    return int(bool(scenario.failures))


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
    try:
        try:
            return run(ProbeLab(args.name), dedicated_server(args.rex), args.revision, interrupt)
        except (OSError, ValueError, TypeError, KeyError, AttributeError, subprocess.SubprocessError,
                SystemExit) as error:
            if isinstance(error, BrokenPipeError):
                raise
            # Peer errors and process output can contain private paths and identities.
            emit("error", "FAIL", reason=str(error) if type(error) in (ProbeFailure, Cancelled)
                 else "lab, control connection or PTY failed")
            return 128 + interrupt.signum if interrupt.signum else 1
    except BrokenPipeError:
        # A closed reader gets no traceback, which would print source paths.
        os.dup2(os.open(os.devnull, os.O_WRONLY), sys.stdout.fileno())
        return 1


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--record" and sys.argv[3] in ("P", "Q", "R"):
        Recorder(Path(sys.argv[2]), sys.argv[3]).serve()
    else:
        sys.exit(main())
