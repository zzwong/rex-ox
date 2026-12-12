"""Exact per-window size, ownership and byte checks for the presenter lab."""

import re
import secrets
import shutil
import time

from lab import undo_close_args
from ownership_fixture import Fixture
from ownership_probe import ProbeFailure, View, require, single_block
from presenter_window import LABELS, OPEN_LAYER, RESTORE, WAIT, KeysLab, LiveLab, PresenterLab, emit, marker_windows
from resume_audit import block_tag


RESIZE = re.compile(r"control up request block\.method/resize block=(\S+)(?: grid=(\d+)x(\d+))?$")
LAYOUT = re.compile(r"(\d+) size-layout (\d+) (\S+) (\d+)x(\d+) (\S+)x(\S+) (\S+)$")


def first_changed_layout(lines, window, block, since, previous_grid):
    for line in lines:
        if (m := LAYOUT.fullmatch(line)) and int(m[1]) >= since and (int(m[2]), m[3]) == (window, block):
            grid = (int(m[4]), int(m[5]))
            if grid != previous_grid:
                return int(m[1]), grid


def size_event(lines, kind, window, block, grid, since):
    target = f"size-{kind} {window} {block} {grid[0]}x{grid[1]}"
    for line in lines:
        stamp, _, event = line.partition(" ")
        if event == target and int(stamp) >= since:
            return True
    return False


def resize_requests(text, aliases):
    requests = []
    for line in text.splitlines():
        if match := RESIZE.search(line):
            tag, cols, rows = match.groups()
            require(tag in aliases and cols is not None, "resize has an unexpected block or no grid")
            requests.append((aliases[tag], (int(cols), int(rows))))
    return requests


def exact_requests(actual, expected):
    # Don't collapse repeats or discard requests to non-target blocks.
    require(all(expected.get(block) == grid for block, grid in actual) and len(dict(actual)) == len(actual),
            f"unexpected or duplicate resize: {actual}; expected {expected}")
    return dict(actual) == expected


class SizingLab(LiveLab):
    request_audit = "--audit-ownership"
    window_of_presenter = PresenterLab.pane_window

    def __init__(self, lab, args, enabled, stack):
        super().__init__(lab, args, enabled, stack)
        self.env["REX_LAB_PRESENTER_SIZES"] = "1"
        self.input_bytes = {}

    def focus(self, wid):
        if self.wayland:
            super().focus(wid)
        else:
            self.display.activate(wid)

    def focused(self):
        return super().focused() if self.wayland else KeysLab.focused(self)

    def wait_open_focus(self):
        if not self.wayland:
            self.focus(self.presenter)
        super().wait_open_focus()

    def fixtures(self):
        self.fixtures_by_name = {name: Fixture(self.lab.dir, str(index), secrets.token_hex(12), mode="ordered")
                                 for index, name in enumerate(("T", "U", "S", "F"), 1)}
        created = self.peer.call("session.create", label=LABELS[0], initial_windows=[
            {"window_label": tab, "layout": self.layout(tab)} for tab in ("T", "U")
        ])
        self.sid = created["session_id"]
        self.sessions = {LABELS[0]: self.sid}
        self.tabs = dict(zip(("T", "U"), (w["window_id"] for w in created["initial_windows"]), strict=True))
        self.blocks = dict(zip(("T", "U"), map(single_block, created["initial_windows"]), strict=True))
        self.observe_sessions()
        self.blocks["S"] = single_block(self.call("session.new_split", anchor_id=self.blocks["T"],
            direction="horizontal", side="after", layout=self.layout("S"), focus=False))
        card = self.call("session.new_layer", window_id=self.tabs["U"], bounds=[0.18, 0.19, 0.60, 0.58],
                         layout=self.layout("F"), focus=False)
        self.blocks["F"] = single_block(card)
        self.card = "float-card:" + card["layer_id"]
        self.capsule = "lent-float:" + card["layer_id"]
        self.call("session.focus_window", window_id=self.tabs["T"])
        self.detach_to_observe()
        self.tags = {block_tag(block): key for key, block in self.blocks.items()}

    def detach_to_observe(self):
        self.call("session.detach")
        state = self.peer.call("session.bootstrap", event_scope="all", attach_session_ids=[])
        require(state["client_id"] == self.peer.client_id and state["selected_session"] is None,
                "detached peer could not resume observing")

    def layout(self, key):
        return self.fixtures_by_name[key].layout(self.lab.home)

    def call(self, rpc, **payload):
        try:
            return self.peer.call(rpc, session_id=self.sid, **payload)
        except ProbeFailure as error:
            raise ProbeFailure(f"{rpc}: {error}") from error

    def select(self, tab):
        self.focus(self.workspace)
        if self.view().active != self.tabs[tab]:
            self.display.run(["ctrl+pagedown" if tab == "U" else "ctrl+pageup"])
        self.wait(lambda: self.view().active == self.tabs[tab], f"tab {tab} selected")

    def view(self):
        return View.read(self.peer, self.sid)

    def wire(self):
        return self.audit.read_text()

    def requests(self):
        return resize_requests(self.wire(), self.tags)

    def kernel(self, names=None):
        return {name: self.sample(name).grid for name in (self.blocks if names is None else names)}

    def sample_layout(self, name, window, since=0):
        block = self.blocks[name]
        for line in reversed(self.trace.read_text().splitlines()):
            if (m := LAYOUT.fullmatch(line)) and int(m[1]) >= since and (int(m[2]), m[3]) == (window, block):
                return (int(m[4]), int(m[5])), (float(m[6]), float(m[7])), float(m[8])

    def grid(self, name, window, since=0):
        return self.wait(lambda: self.sample_layout(name, window, since), f"presented grid for {name}")[0]

    def marker(self, name, window=None):
        start = time.monotonic_ns()
        self.sample(name, paint=True)
        token = self.fixtures_by_name[name].paint_token
        windows = self.wait(lambda: marker_windows(self.events, token, start), f"fresh paint for {name}")
        require(len(windows) == 1 and (window is None or windows == {window}), f"{name} painted in the wrong window")
        return next(iter(windows))

    def exact_bytes(self, **expected):
        self.input_bytes.update(expected)
        target = {name: self.input_bytes.get(name, ()) for name in self.blocks}

        def read():
            rows = {name: self.sample(name) for name in self.blocks}
            actual = {name: row.order for name, row in rows.items()}
            require(all(row.unexpected == 0 and row.order == target[name][:len(row.order)]
                        for name, row in rows.items()), "unexpected PTY input bytes")
            return actual if actual == target else None

        exact = self.wait(read, "exact PTY input bytes")
        time.sleep(0.2)
        require(read() == exact, "delayed extra PTY input bytes")
        emit("bytes", status="pass", counts={name: len(value) for name, value in exact.items()})

    def check(self, case, index, requested, kernel, owners=None):
        self.wait(lambda: exact_requests(self.requests()[index:], requested), case + " resize requests")
        self.wait(lambda: self.kernel(kernel) == kernel, case + " exact PTY sizes")
        owners = owners or dict.fromkeys(kernel, self.identity)
        self.wait(lambda: all(self.view().owners.get(self.blocks[name]) == owner for name, owner in owners.items()),
                  case + " owners")
        time.sleep(0.25)
        require(exact_requests(self.requests()[index:], requested) and self.kernel(kernel) == kernel,
                case + " did not stay settled")
        emit(case, status="pass", requests=requested, ptys=kernel,
             owners={name: "workspace" if owner == self.identity else "peer" for name, owner in owners.items()})

    def resize_each(self, name, window, paint, dimensions, kernel, owned=True, extra=()):
        panes = (name, *extra)
        old = {pane: self.grid(pane, paint) for pane in panes}
        index, start = len(self.requests()), time.monotonic_ns()
        original = self.rect(window)
        self.move_resize(window, *dimensions)
        self.wait(lambda: self.rect(window)[2:] != original[2:], "new native window dimensions")

        def changed():
            sizes = {pane: self.sample_layout(pane, paint, start) for pane in panes}
            return {pane: value[0] for pane, value in sizes.items()} if all(
                value and value[0] != old[pane] for pane, value in sizes.items()) else None

        expected = self.wait(changed, "exact new presenting grids")
        kernel.update({pane: grid for pane, grid in expected.items() if owned or pane != name})
        self.check(f"resize-{name}", index, expected, kernel,
                   {**dict.fromkeys(kernel, self.identity), name: self.peer.client_id} if not owned else None)
        return expected[name]

    def attachments(self, resources, count=1):
        rows = self.call("session.list_clients")["clients"] or []
        expected = {self.identity} if count == 1 else {self.identity, self.peer.client_id}
        require({row["client_id"] for row in rows if row["connection_state"] == "connected"} == expected,
                "unexpected direct session attachments")
        require(self.gui_clients() == {self.identity: "connected"} and self.attached(self.sid) == {self.identity},
                "a second GUI client or attachment appeared")
        require(self.stream_state() == resources, "terminal streams changed")

    def stream_state(self):
        return {ident for ident, kind in self.streams.read().items() if kind == "data"}, self.streams.opened["data"]

    def peer_resize(self, name, grid):
        self.call("block.method", block_id=self.blocks[name], method="resize",
                  args=dict(zip(("columns", "rows"), grid), cell_width_px=8, cell_height_px=16))

    def take(self, name):
        self.call("session.own_block", block_ids=[self.blocks[name]], mode="take")

    def peer_case(self, kernel, resources):
        self.call("session.attach")
        self.attachments(resources, 2)
        index = len(self.requests())
        peer_grid = (37, 9)
        self.peer_resize("T", peer_grid)
        self.check("peer-request-is-remembered", index, {}, kernel)
        self.take("T")
        kernel["T"] = peer_grid
        self.check("peer-take-applies-its-size", index, {}, kernel, {"T": self.peer.client_id})
        # Do not resize either side after the detach. Rex must apply the remembered GUI request.
        remembered = self.resize_each("T", self.presenter, self.surface, (840, 193, 570, 358), kernel,
                                     owned=False, extra=("S",))
        index = len(self.requests())
        self.detach_to_observe()
        kernel["T"] = remembered
        self.check("peer-detach-applies-presenter-size", index, {}, kernel)
        self.attachments(resources)

        self.call("session.attach")
        self.take("S")
        index, start = len(self.requests()), time.monotonic_ns()
        self.call("block.close", block_id=self.blocks["S"], **undo_close_args(self.peer.selected_revision))
        self.wait(lambda: self.blocks["S"] not in self.view().owners, "peer closed the split pane")

        def expanded_grid():
            layout = self.sample_layout("T", self.surface, start)
            return layout[0] if layout and layout[0] != kernel["T"] else None

        expanded = self.wait(expanded_grid, "remaining split expanded")
        self.check("peer-closed-split", index, {"T": expanded}, {**{k: v for k, v in kernel.items() if k != "S"}, "T": expanded})
        start = time.monotonic_ns()
        index = len(self.requests())
        takes = self.wire().count("request session.own_block ")
        self.peer.call("client.undo_close")
        self.wait(lambda: self.view().owners.get(self.blocks["S"]) == self.peer.client_id, "Undo kept its restoring owner")
        self.peer_resize("S", peer_grid)
        shown = {pane: kernel[pane] for pane in ("T", "S")}
        for pane, expected in shown.items():
            self.wait(lambda: (layout := self.sample_layout(pane, self.surface, start)) and layout[0] == expected,
                      f"restored split grid for {pane}")
        kernel.update(S=peer_grid)
        self.check("peer-undo-into-presenter-tab", index, shown, kernel,
                   {**dict.fromkeys(kernel, self.identity), "S": self.peer.client_id})
        require(self.wire().count("request session.own_block ") == takes, "GUI took a peer's restored pane")
        self.marker("S", self.surface)
        self.detach_to_observe()
        self.wait(lambda: self.view().owners.get(self.blocks["S"]) == self.identity, "GUI owns the restored split after peer left")

    def run_live(self):
        self.workspace_start(LABELS[0])
        self.move_resize(self.workspace, 36, 130, 760, 560)
        self.workspace_ready(streams=4)
        main = self.marker("T")
        self.select("U")
        self.marker("F", main)
        self.select("T")
        self.marker("T", main)
        self.wait(lambda: self.view().owners == dict.fromkeys(self.blocks.values(), self.identity), "GUI owns each PTY")
        time.sleep(0.35)
        kernel = self.kernel()
        streams = self.stream_state()
        self.attachments(streams)
        require(len(streams[0]) == streams[1] == 4, "expected four live streams")

        start, index = time.monotonic_ns(), len(self.requests())
        self.open()
        received = {pane: self.grid(pane, self.surface, start) for pane in ("T", "S")}
        kernel.update(received)
        self.check("tab-handoff", index, received, kernel)
        self.select("U")
        self.marker("U", main)
        self.resize_each("T", self.presenter, self.surface, (810, 158, 540, 288), kernel, extra=("S",))
        self.marker("T", self.surface)
        self.capture("01-presented-tab")
        # Xfwm clamps both the initial size and a smaller target to Main's minimum.
        main_size = (721, 511) if self.wayland else (810, 615)
        self.resize_each("U", self.workspace, main, (43, 129, *main_size), kernel, extra=("F",))
        self.capture("02-unequal-grids")
        index = len(self.requests())
        self.focus(self.workspace)
        self.display.run(["j"])
        self.exact_bytes(U=(0,))
        self.focus(self.presenter)
        self.display.run(["k"])
        self.exact_bytes(T=(1,))
        self.check("alternating-activation", index, {}, kernel)
        self.attachments(streams)
        self.peer_case(kernel, streams)
        self.select("T")
        self.focus(self.presenter)
        self.display.run([RESTORE])
        self.retired()
        self.marker("T", main)

        self.select("U")
        self.call("session.focus_block", block_id=self.blocks["F"])
        self.marker("F", main)
        kernel = self.kernel()
        card_grid, card_size, card_inset = self.sample_layout("F", main)
        self.capture("03-floating-card")
        before = self.view().revision
        streams = self.stream_state()
        require(len(streams[0]) == 4, "expected four live streams after Undo")
        index, start = len(self.requests()), time.monotonic_ns()
        self.open(OPEN_LAYER)
        self.bounds.wait_for(self.capsule)
        self.wait(lambda: self.sample_layout("F", self.surface, start), "float presented layout")
        opening_grid, opening_size, opening_inset = self.sample_layout("F", self.surface, start)
        require(opening_grid == card_grid and abs(opening_size[0] - card_size[0]) < 1
                and abs(opening_size[1] - opening_inset - (card_size[1] - card_inset)) < 1,
                f"float did not open at its drawn size: {card_size}/{card_grid} -> {opening_size}/{opening_grid}")
        self.check("lend-without-resize", index, {}, kernel)
        self.attachments(streams)
        require(self.view().revision == before, "lending the float changed the server view")
        emit("float-opening", card_size=card_size, stage_size=opening_size, grid=card_grid)
        self.capture("04-float-open")
        self.focus(self.workspace)
        self.display.run(["j"])
        self.exact_bytes()
        self.select("T")
        self.marker("F", self.surface)
        self.resize_each("F", self.presenter, self.surface, (810, 155, 580, 362), kernel)
        self.capture("05-float-resized")
        self.focus(self.presenter)
        self.display.run(["k"])
        self.exact_bytes(F=(1,))
        index = len(self.requests())
        time.sleep(10)
        self.check("ten-idle-seconds", index, {}, kernel)
        self.select("U")
        self.bounds.wait_for(self.capsule)
        self.focus(self.presenter)
        self.capture("06-before-return")
        clip = self.start_clip() if self.args.clip and not self.wayland else None
        before_return = self.view().revision
        # The first change after a pause goes straight to the PTY. Return the
        # card while the next grid in the same drag is still a candidate.
        surface, block = self.surface, self.blocks["F"]
        index, start = len(self.requests()), time.monotonic_ns()
        self.move_resize(self.presenter, 820, 155, 560, 336)
        first = self.wait(lambda: self.requests()[index:], "first resize in the drag")
        lines = self.trace.read_text().splitlines()
        layout = first_changed_layout(lines, surface, block, start, kernel["F"])
        require(layout and first == [("F", layout[1])], "unexpected leading resize")
        first_grid = layout[1]
        require(not size_event(lines, "waiting", surface, block, first_grid, start),
                "first resize was queued instead of leading")
        require(size_event(lines, "leading", surface, block, first_grid, start), "missing leading resize trace")
        index += 1
        start = time.monotonic_ns()
        self.move_resize(self.presenter, 820, 155, 535, 310)
        end = time.monotonic() + WAIT
        second = None
        while time.monotonic() < end:
            lines = self.trace.read_text().splitlines()
            if second := first_changed_layout(lines, surface, block, start, first_grid):
                second_at, second_grid = second
                if size_event(lines, "waiting", surface, block, second_grid, second_at):
                    break
                # Bounds callbacks can precede layout. Use the GUI's burst
                # classification rather than timing the driver's two calls.
                require(not size_event(lines, "leading", surface, block, second_grid, second_at),
                        "inter-resize interval expired: the second resize started a new burst")
            time.sleep(0.002)
        else:
            require(second, "no changed grid after the second resize")
            require(False, "no candidate queued in the old float presenter")
        self.display.run([RESTORE])
        self.retired()
        returned = self.grid("F", main, start)
        kernel["F"] = returned
        require(returned == card_grid, "return did not use the card's original grid")
        self.check("return-with-settle-pending", index, {"F": returned}, kernel)
        self.exact_bytes()
        self.marker("F", main)
        self.capture("07-returned-card")
        self.attachments(streams)
        require(self.view().revision == before_return, "returning the float changed the server view")
        if clip:
            child, path = clip
            require(child.wait(timeout=WAIT) == 0, "X11 recording did not complete")
            self.lab.forget("record", child.pid)
            shutil.copyfile(path, self.args.out / "return-to-card.mp4")
        emit("complete", status="pass", gui_clients=1, direct_attachments=1, live_streams=len(streams[0]),
             lend_revision=before, return_revision=before_return)
