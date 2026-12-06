"""Native presenter admission and addressed PTY input across both kinds of Back."""

import re
import time

from ownership_audit import identity_tag, workspace_welcomes
from ownership_fixture import read_record
from ownership_probe import require
from presenter_sizing import SizingLab, exact_requests
from presenter_window import LABELS, OPEN, OPEN_LAYER, PresenterLab, emit, marker_windows
from resume_audit import block_tag
from smoke import BoundsFile


def input_targets(wire):
    return re.findall(r"control up request (?:client\.key|block\.method/write) block=(\S+)$", wire, re.M)


class ReconnectLab(SizingLab):
    def welcome(self, state, previous):
        rows = self.wait(lambda: self.attached(self.sid), f"direct attachment after {state} Back")
        (identity,) = rows
        welcome = self.wait(lambda: next((row for row in workspace_welcomes(self.wire())
            if row[2:4] == (identity_tag(identity), self.child.pid)), None), f"{state} WELCOME")
        require(welcome[1] == self.args.revision and welcome[4] == state, f"expected {state} WELCOME at requested pin")
        require((identity == previous) == (state == "resumed"), f"unexpected client identity after {state} Back")
        self.identity = identity
        emit("reconnect-welcome", status="pass", handshake=state, revision=welcome[1], same_client=identity == previous)

    def evidence(self, name, window, phase):
        fixture = self.fixtures_by_name[name]
        start = time.monotonic_ns()
        emit("pty-request", phase=phase, pane=name, sequence=fixture.sequence + 1, action="paint",
             gui_alive=self.child.poll() is None, server_alive=self.lab.children["server"].poll() is None)
        try:
            row = self.sample(name, paint=True)
        except ValueError:
            ack = read_record(fixture.ack)
            emit("pty-ack", status="fail", phase=phase, sequence=fixture.sequence, ack=ack[2] if ack else None)
            raise
        emit("pty-ack", status="pass", phase=phase, sequence=fixture.sequence, grid=row.grid, counts=row.counts)
        token = fixture.paint_token
        seen = self.wait(lambda: marker_windows(self.events, token, start), f"fresh {phase} marker")
        require(seen == {window}, f"{phase} paint reached the wrong window: {seen}")
        emit("reconnect-paint", status="pass", phase=phase, pane=name, surface=window, token=token, grid=row.grid)

    def suspend(self, phase, held, native):
        after = time.monotonic_ns()
        self.lab.reap("relay")
        require(self.wait(lambda: self.read_presenter(after, "reconnecting"), "suspended frame") == self.surface
                and self.window_of_presenter() == native, "suspension replaced the native presenter")
        self.wait(lambda: self.gui_clients().get(self.identity) == "lost", "original GUI connection marked lost")
        self.focus(native)
        self.display.run(["k"])
        self.exact_bytes()
        require(self.kernel(held) == held, "suspended input changed a PTY grid")
        emit("reconnect-suspended", status="pass", phase=phase, desktop=native, surface=self.surface, grids=held)

    def run_reconnect(self):
        layer = self.args.case == "reconnect-float"
        target, presented = ("F", ("F",)) if layer else ("T", ("T", "S"))
        tab = "U" if layer else "T"
        main_panes = ("U", "F") if layer else presented
        self.workspace_start(LABELS[0])
        self.move_resize(self.workspace, 36, 130, 815, 590)
        self.workspace_ready(streams=4)
        self.bounds = BoundsFile(self.bounds.path, window=self.main_surface)
        self.select(tab)
        self.call("session.focus_block", block_id=self.blocks[target])
        self.marker(target, self.main_surface)
        main_grids = {pane: self.grid(pane, self.main_surface) for pane in main_panes}
        self.wait(lambda: self.kernel(main_panes) == main_grids, "fixed Main geometry")

        self.open(OPEN_LAYER if layer else OPEN)
        native, surface = self.presenter, self.surface
        start = time.monotonic_ns()
        self.move_resize(native, 850, 140, 550, 320)
        held = {pane: self.grid(pane, surface, start) for pane in presented}
        require(held[target] != main_grids[target], "Main and presenter need different grids to detect stale sizing")
        self.wait(lambda: self.kernel(presented) == held, "fixed presenter geometry")
        self.evidence(target, surface, "open")
        geometry = self.rect(native)[2:]
        emit("reconnect-open", status="pass", desktop=native, surface=surface, target=target, grids=held,
             presenter_size=geometry, main_size=self.rect(self.workspace)[2:], main_grids=main_grids)

        kernel = self.kernel()
        self.suspend("continuous", kernel, native)
        start = time.monotonic_ns()
        self.relay_up()
        self.welcome("resumed", self.identity)
        require(self.wait(lambda: self.read_presenter(start, "ready"), "admitted presenter frame") == surface
                and self.window_of_presenter() == native and self.rect(native)[2:] == geometry,
                "continuous Back did not readmit the same presenter at the same size")
        emit("reconnect-admitted", status="pass", desktop=native, surface=surface, presenter_size=geometry)
        self.wait(lambda: list(self.streams.read().values()).count("data") == 4, "readmitted followers")
        self.evidence(target, surface, "continuous")
        self.focus(native)
        require(not input_targets(self.wire()), "suspended input replayed on continuous Back")
        self.display.run(["j"])
        self.exact_bytes(**{target: (0,)})
        require(input_targets(self.wire()) == [block_tag(self.blocks[target])], "resumed input was not addressed once")
        # Back starts a new control epoch and offers each shown pane's current grid once.
        current = dict(main_grids, **held)
        requests = self.requests()
        require(exact_requests(requests, current), "continuous Back resized something other than the current stages")
        require(self.kernel() == kernel, "continuous Back changed a PTY grid")
        emit("reconnect-continuous", status="pass", desktop=native, surface=surface, grids=current, target=target,
             addressed=target, new_bytes=1, resizes=requests)

        self.suspend("fresh", kernel, native)
        self.move_resize(native, 850, 140, 470, 240)
        self.wait(lambda: self.rect(native)[2:] != geometry, "offline native resize")
        require(self.kernel() == kernel, "offline native resize reached a PTY")
        emit("reconnect-offline-resize", status="pass", desktop=native, size=self.rect(native)[2:], grids=held)
        before = self.identity
        # Let Rex expire the lost client, not the PTYs. Their input histories then
        # cover both reconnects without comparing different programs after a server restart.
        self.lab.wait(lambda: before not in self.gui_clients(), 90, "Rex to expire the lost GUI client", self.child)
        start = time.monotonic_ns()
        self.relay_up()
        self.welcome("fresh", before)
        PresenterLab.retired(self)
        require(self.window_of_presenter() is None and self.child.poll() is None, "fresh Back did not retire only the presenter")
        emit("reconnect-retired", status="pass", retired_desktop=native, retired_surface=surface, workspace=self.workspace)
        self.bounds.wait_for("pane-cell:" + self.blocks[target])
        self.wait(lambda: self.kernel(main_panes) == main_grids, "restored Main PTY grids")
        self.evidence(target, self.main_surface, "fresh")
        require(not self.read_presenter(start, "ready"), "old presenter readmitted after fresh Back")
        self.exact_bytes()
        self.focus(self.workspace)
        require(not input_targets(self.wire()), "suspended input replayed on fresh Back")
        self.display.run(["j"])
        self.exact_bytes(**{target: (0, 0)})
        require(len(input_targets(self.wire())) == 1, "fresh Back sent extra input requests")
        requests = self.requests()
        require(exact_requests(requests, main_grids), "fresh Back did not size exactly the Main stage")
        require(self.kernel(main_panes) == main_grids, "fresh Back did not keep Main's geometry")
        self.wait(lambda: list(self.streams.read().values()).count("data") == 4, "four fresh followers")
        emit("reconnect-fresh", status="pass", retired_desktop=native, retired_surface=surface, main=self.main_surface,
             target=target, new_bytes=1, resizes=requests, main_grids=main_grids, followers=4)
