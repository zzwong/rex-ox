"""Drive both last-tab Close Tab interleavings through rex-gui."""

import shlex
import shutil
import time

from close_gate import CLOSE, undo_note
from lab import API_MAX_REVISION, shot, undo_close_args
from ownership_audit import identity_tag
from ownership_close import block_locations, observation
from ownership_faults import Gate
from ownership_gui import PANE, TIMEOUT, TwoGui, emit, shown
from ownership_probe import View, block_method, direct_attachments, require, unique_ids

CLOSE_REQUESTS = frozenset((*CLOSE, "block.close", "session.close", "session.close_layer"))
CLOSE_REPLIES = tuple(f"reply {method} " for method in CLOSE)


def close_attach(replies, session, tab, original):
    # A can resize after the observer's read. The held snapshot is what the close reads.
    tabs = f"{identity_tag(tab)}:{identity_tag(original)}"
    prefix = f"reply session.attach session={identity_tag(session)} revision="
    require(replies and replies[0].startswith(prefix), "the captured reply did not identify the Close Tab attach")
    revision, separator, layout = replies[0][len(prefix):].partition(" tabs=")
    require(separator and layout == tabs, "the captured attach reply showed a different tab or pane")
    require(revision.isdigit(), "the captured attach reply did not report a view revision")
    return int(revision), f"session={identity_tag(session)} revision={revision} tabs={tabs}"


def close_preflight(replies, session, other_session, tab, original):
    revision, view = close_attach(replies, session, tab, original)
    sessions = " ".join(sorted(map(identity_tag, (session, other_session))))
    lines = [f"reply session.attach {view}", f"reply session.list sessions={sessions}",
             f"reply session.list_blocks blocks={identity_tag(original)}:{identity_tag(tab)}"]
    return revision, view, lines


def close_requests(lines):
    for line in lines:
        _, sep, request = line.partition(" control up request ")
        if sep and request.split(" ", 1)[0] in CLOSE_REQUESTS:
            yield request


def close_result(notes, preflight, tab, revision, *, target_only):
    require(len(notes) == len(preflight) + 2 and notes[:-2] == preflight,
            "the Close Tab preflight changed before the close")
    request, reply = notes[-2:]
    method = next((m for m in CLOSE if reply in (f"reply {m} accepted", f"reply {m} rejected")), None)
    require(method is not None, "expected a reply to the actual GUI close")
    window = identity_tag(tab) if method == "session.close_window" else "-"
    require(request == f"request {method} {undo_note(undo_close_args(revision))} tab={window}",
            f"expected one close of the original target that Undo Close can restore at r{revision}")
    accepted = reply.endswith(" accepted")
    if target_only:
        require(accepted and method == "session.close_window", "Keep session did not accept an addressed tab close")
    return method, accepted


def input_increased(before, after):
    expected = (before[0] + 1, *before[1:])
    require(after in (before, expected), "unexpected or duplicate input in peer pane Q")
    return after == expected


class CloseGate(Gate):
    def preflight(self):
        prefix = f"conn {self.actor.conn} close-preflight "
        return [line.split(prefix, 1)[1] for line in self.lines() if prefix in line]

    def check_release_order(self):
        marker = f"conn {self.actor.conn} reply-gate release"
        before_release = []
        for line in self.lines():
            if line.endswith(marker):
                break
            before_release.append(line)
        else:
            require(False, "the relay did not record release")
        require(not list(close_requests(before_release)), "A sent a close before the relay released the reply")


class GuiClose(TwoGui):
    def screenshot(self, phase):
        if self.args.shots is not None:
            name = f"{self.lab.name}-{phase}"
            out = self.args.shots / f"{name}.png"
            with shot(self.lab, name).open("rb") as source, out.open("xb") as stream:
                shutil.copyfileobj(source, stream)
            emit("screenshot-candidate", checkpoint=phase, file=out.name)

    def closes(self):
        # Include both actor relays and any replacement socket, not just A's gated connection.
        return [request for actor in (self.a, self.b)
                for request in close_requests(actor.audit.read_text().splitlines())]

    def read_pty(self, pane, *, paint=False):
        return self.fixtures[pane].sample(time.monotonic() + TIMEOUT, self.lab.check_interrupt,
                                          action="paint" if paint else None)

    def verify_paint(self, pane, actors, *, counts=(0, 0, 0)):
        block = self.blocks[pane]
        start = time.monotonic_ns()
        sample = self.read_pty(pane, paint=True)
        require(sample.counts == counts, "unexpected terminal input at paint checkpoint")
        grid = sample.grid
        token = self.fixtures[pane].paint_token
        for actor in actors:
            actor.wait(lambda: shown(actor.bounds.read(), [block], block)
                       and actor.paint.painted_after([token], start), f"fresh paint of {pane}")
        return grid

    def peer_tab(self, s, tab, revision):
        b = self.b
        before = b.requests().count("session.new_window session=" + identity_tag(s))
        b.key("ctrl+shift+t")

        def added():
            view = View.read(self.peer, s)
            if view.revision <= revision or len(view.panes) != 2:
                return None
            require(view.panes.get(tab) == {self.blocks["P"]}, "B's New Tab changed the original pane")
            peer_tab, = view.panes.keys() - {tab}
            peer_block, = view.panes[peer_tab]
            require(view.active == peer_tab, "B's tab did not become active")
            return view.revision, peer_tab, peer_block

        newer, peer_tab, self.blocks["Q"] = b.wait(added, "new tab in the authoritative view")
        require(b.requests().count("session.new_window session=" + identity_tag(s)) == before + 1,
                "expected one New Tab from workspace B")
        require(block_locations(self.peer.call("session.list_blocks", session_id=s))
                == {self.blocks["P"]: tab, self.blocks["Q"]: peer_tab}, "B's new tab is missing from inventory")
        grid = self.verify_paint("Q", (self.a, b))
        emit("peer-create", actor="B", method="session.new_window", tree={"T": ["P"], "V": ["Q"]},
             revision=newer, pty=grid, painted=["A", "B"])
        return peer_tab

    def detached_block(self, s, tab, revision):
        shell = self.fixtures["Q"].layout(self.lab.home)["block"]
        # A GUI tab action cannot create a detached block.
        self.blocks["Q"] = self.peer.call("session.new_block", session_id=s, **shell)["block_id"]
        require(block_locations(self.peer.call("session.list_blocks", session_id=s))
                == {self.blocks["P"]: tab, self.blocks["Q"]: None}, "detached pane is missing from inventory")
        view = View.read(self.peer, s)
        require(view.revision == revision and view.panes == {tab: {self.blocks["P"]}},
                "creating the detached pane changed the tab or view revision")
        emit("peer-create", actor="peer", method="session.new_block", blocks={"P": "T", "Q": None},
             revision=view.revision, pty=self.sample("Q"))

    def settle_target(self, s, tab, pane):
        last, since = None, 0
        block = self.blocks[pane]

        def settled():
            nonlocal last, since
            view = View.read(self.peer, s)
            require(view.panes == {tab: {block}}, "expected one tab with the addressed pane")
            grid = self.sample(pane)
            owner = next((actor for actor in (self.a, self.b) if actor.identity == view.owners[block]), None)
            current = (view, grid) if owner and owner.requested(block) == grid else None
            now = time.monotonic()
            if current != last:
                last, since = current, now
            return current and now - since >= 0.35

        self.lab.wait(settled, TIMEOUT, "stable target view and PTY at the owning GUI's requested size")

    def verify_input(self, s, new_tab):
        before = self.read_pty("Q").counts
        require(before == (0, 0, 0), "unexpected input in Q before the fresh key")
        if new_tab is None:
            block_method(self.peer, s, self.blocks["Q"], "write", data="j")
            self.peer.finish_request()
        else:
            self.b.key("j")
        self.b.wait(lambda: input_increased(before, self.read_pty("Q").counts), "fresh input in peer pane Q")
        if new_tab is not None:
            self.verify_paint("Q", (self.a, self.b), counts=(1, 0, 0))
        until = time.monotonic() + 0.25
        while time.monotonic() < until:
            require(input_increased(before, self.read_pty("Q").counts), "Q did not retain the fresh key")
        emit("peer-input", pane="Q", actor="peer" if new_tab is None else "B", j=1,
             painted=[] if new_tab is None else ["A", "B"])

    def verify_preserved(self, s, u, clients, new_tab):
        peer = self.peer
        q = self.blocks["Q"]
        sessions = unique_ids(row["session_id"] for row in peer.call("session.list")["sessions"])
        require(sessions == {s, u}, "Keep session did not preserve both sessions")
        require(block_locations(peer.call("session.list_blocks", session_id=s)) == {q: new_tab},
                "Keep session did not remove P and preserve Q at its original placement")
        rows = peer.call("session.list_clients", session_id=s)["clients"]
        require(direct_attachments(rows, clients) == clients, "the clients did not stay attached to S")
        require(not peer.call("session.list_clients", session_id=u)["clients"], "a client moved to standby")
        if new_tab is not None:
            view = View.read(peer, s)
            require(view.panes == {new_tab: {q}} and view.active == new_tab, "B's new tab is not the only live tab")
            self.b.wait(lambda: shown(self.b.bounds.read(), [q], q), "Q shown for fresh input")
        else:
            result = peer.call("session.view", session_id=s)
            view = result.get("view", result)
            require(view["session_id"] == s and view.get("windows") in ([], None)
                    and view.get("active_window_id") is None, "S did not become a zero-tab session")
            for actor in (self.a, self.b):
                def empty_workspace():
                    bounds = actor.bounds.read()
                    # The bounds report drops controls that are absent after a frame.
                    return ({"empty-session-new-tab", "empty-session-close"} <= bounds.keys()
                            and "palette" not in bounds and not any(key.startswith(PANE) for key in bounds))

                actor.wait(empty_workspace, "fresh empty stage with New Tab and Close Session")
            emit("empty-workspace", session="S", windows=0, panes_drawn={"A": 0, "B": 0})
        self.verify_input(s, new_tab)

    def run(self):
        a, b, peer = self.a, self.b, self.peer
        late_tab = self.args.case == "close-late-tab"
        self.setup()
        s, u = self.sessions["S"], self.sessions["U"]
        tab, original, standby = self.tabs["S"], self.blocks["P"], self.blocks["U"]
        target_only = self.args.target_only
        attach_peer = target_only and not late_tab
        if attach_peer:
            peer.call("session.attach", session_id=s)
        settings = {"last_tab_closing": "keep_session"} if target_only else None
        # Uncapped, a newer server would select a revision above the one asked for.
        pin = self.args.revision != API_MAX_REVISION
        a.start(peer, s, settings_override=settings, pin=pin)
        command = self.fixtures["Q"].layout(self.lab.home)["block"]["options"]["command"]
        b.start(peer, s, startup_command=shlex.join(command) if late_tab else None,
                settings_override=settings, pin=pin)
        a.resize(740, 560)
        b.resize(740, 560)
        attached = ["A", "B"] + (["peer"] if attach_peer else [])
        clients = unique_ids([a.identity, b.identity] + ([peer.client_id] if attach_peer else []))
        rows = peer.call("session.list_clients", session_id=s)["clients"]
        require(direct_attachments(rows, clients) == clients, "expected each client to be directly attached")
        before = View.read(peer, s)
        require(before.panes == {tab: {original}}, "expected the sole target tab")
        require(block_locations(peer.call("session.list_blocks", session_id=s)) == {original: tab},
                "unexpected preflight inventory")
        self.settle_target(s, tab, "P")
        emit("before", backend=self.args.backend, revision=self.args.revision, case=self.args.case,
             policy="keep_session" if target_only else "close_session", gui_cap=self.args.revision if pin else None,
             welcomed={"A": self.args.revision, "B": self.args.revision}, view_revision=before.revision,
             attached=attached, ptys={"P": self.verify_paint("P", (a, b)), "U": self.sample("U")})
        self.screenshot("before")
        a.key("ctrl+shift+p")
        a.bounds.wait_for("palette")
        a.display.run(["text:close tab"])
        selector = "close-tab/attach" if target_only else ("close-tab/final-view" if late_tab else "close-tab/inventory")
        gate = CloseGate(a, 1, selector, session=s)
        a.display.run(["Return"])
        gate.wait("captured")
        notes = gate.preflight()
        if target_only:
            revision, view = close_attach(notes, s, tab, original)
            preflight, checks = [f"reply session.attach {view}"], ["attach"]
        else:
            revision, view, preflight = close_preflight(notes, s, u, tab, original)
            checks = ["attach", "sessions", "inventory"]
            if late_tab:
                checks.append("final-view")
                preflight.append(f"reply session.view {view}")
        require(notes == preflight, "the captured reply did not identify the Close Tab preflight")
        emit("held-preflight", checks=checks, sessions=["S", "U"], blocks={"P": "T"}, revision=revision,
             recorded_revision=before.revision)

        if late_tab:
            new_tab = self.peer_tab(s, tab, revision)
        else:
            self.detached_block(s, tab, revision)
            new_tab = None
        unique_ids(self.blocks.values())
        if not target_only:
            self.screenshot("peer-created")
        require(not self.closes(), "a client sent a close while the reply was still held")
        gate.release()
        gate.check_release_order()
        if not late_tab and not target_only:
            preflight.append(f"reply session.view {view}")
        a.wait(lambda: any(note.startswith(CLOSE_REPLIES) for note in gate.preflight()),
               "Close Tab mutation and reply")
        method, accepted = close_result(gate.preflight(), preflight, tab, self.args.revision,
                                        target_only=target_only)
        expected_close = [f"{method} session={identity_tag(s)}"]
        require(self.closes() == expected_close, "expected exactly one close of the original target")
        if not late_tab and not target_only:
            emit("final-view", actor="A", tree={"T": ["P"]}, revision=revision)
        emit("close", actor="A", method=method, accepted=accepted, undo=undo_note(undo_close_args(self.args.revision)))

        if target_only:
            self.verify_preserved(s, u, clients, new_tab)
            result = dict(status="PRESERVED", sessions=["S", "U"], target_blocks=["Q"],
                          peer_placement="detached" if new_tab is None else "V")
        else:
            result = self.verify_reproduction(s, u, clients, method, accepted, tab, original, new_tab)
        require(View.read(peer, u).panes == {self.tabs["U"]: {standby}}, "standby tree changed")
        require(block_locations(peer.call("session.list_blocks", session_id=u)) == {standby: self.tabs["U"]},
                "standby inventory changed")
        self.screenshot("after")
        require(self.closes() == expected_close, "a client sent another close after the original close")
        emit("result", **result)

    def verify_reproduction(self, s, u, clients, method, accepted, tab, original, new_tab):
        a, b, peer = self.a, self.b, self.peer
        sessions = unique_ids(row["session_id"] for row in peer.call("session.list")["sessions"])
        require(sessions in ({u}, {s, u}), "unexpected session after Close Tab")
        inventory, error = observation(peer, "session.list_blocks", session_id=s)
        if sessions == {u}:
            require(error == "session_not_found" and method == "session.destroy" and accepted,
                    "target disappeared without an accepted destroy")
            standby = self.blocks["U"]
            for actor in (a, b):
                actor.wait(lambda: shown(actor.bounds.read(), [standby], standby), "standby pane after handover")
            rows = peer.call("session.list_clients", session_id=u)["clients"]
            require(direct_attachments(rows, clients) == clients, "the two workspaces did not attach to standby")
            self.settle_target(u, self.tabs["U"], "U")
            emit("standby-paint", pty=self.verify_paint("U", (a, b)), painted=["A", "B"])
            return dict(status="REPRODUCED", sessions=["U"], target_inventory="session_not_found")
        require(error is None, "could not inspect the retained session inventory")
        locations = block_locations(inventory)
        require(locations.items() <= {original: tab, self.blocks["Q"]: new_tab}.items(),
                "unexpected block or tab after Close Tab")
        return dict(status="CHANGED", sessions=["S", "U"],
                    target_blocks=[p for p in ("P", "Q") if self.blocks[p] in locations])
