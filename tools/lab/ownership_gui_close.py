"""Drive both last-tab Close Tab interleavings through rex-gui."""

import shlex
import shutil
import time

from close_gate import CLOSE
from lab import shot
from ownership_audit import identity_tag
from ownership_close import block_locations, observation
from ownership_faults import Gate
from ownership_gui import TwoGui, emit, shown
from ownership_probe import View, direct_attachments, require, unique_ids


def close_preflight(replies, session, other_session, tab, original):
    """Name the Close Tab preflight A reports, using the revision in its own attach reply.

    Window A can apply its resize after the observer records the starting view, so the
    observer's revision can be older than the one the preflight reads.
    """
    tabs = f"{identity_tag(tab)}:{identity_tag(original)}"
    prefix = f"reply session.attach session={identity_tag(session)} revision="
    require(replies and replies[0].startswith(prefix), "the captured reply did not identify the Close Tab attach")
    revision, separator, layout = replies[0][len(prefix):].partition(" tabs=")
    require(separator and layout == tabs, "the captured attach reply showed a different tab or pane")
    require(revision.isdigit(), "the captured attach reply did not report a view revision")
    view = f"session={identity_tag(session)} revision={revision} tabs={tabs}"
    sessions = " ".join(sorted(map(identity_tag, (session, other_session))))
    lines = [f"reply session.attach {view}", f"reply session.list sessions={sessions}",
             f"reply session.list_blocks blocks={identity_tag(original)}:{identity_tag(tab)}"]
    return int(revision), view, lines


class CloseGate(Gate):
    def preflight(self):
        prefix = f"conn {self.actor.conn} close-preflight "
        return [line.split(prefix, 1)[1] for line in self.lines() if prefix in line]

    def closes(self, session):
        requests = {f"{method} session={identity_tag(session)}" for method in (*CLOSE, "block.close")}
        return [request for request in self.actor.requests() if request in requests]


class GuiClose(TwoGui):
    def screenshot(self, phase):
        if self.args.shots is not None:
            name = f"{self.args.backend}-r{self.args.revision}-{self.args.case}-{phase}"
            out = self.args.shots / f"{name}.png"
            with shot(self.lab, name).open("rb") as source, out.open("xb") as stream:
                shutil.copyfileobj(source, stream)

    def verify_paint(self, pane, actors):
        block = self.blocks[pane]
        start = time.monotonic_ns()
        grid = self.sample(pane, paint=True)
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

    def run(self):
        a, b, peer = self.a, self.b, self.peer
        late_tab = self.args.case == "close-late-tab"
        self.setup()
        s, u = self.sessions["S"], self.sessions["U"]
        tab, original, standby = self.tabs["S"], self.blocks["P"], self.blocks["U"]
        a.start(peer, s)
        command = self.fixtures["Q"].layout(self.lab.home)["block"]["options"]["command"]
        b.start(peer, s, startup_command=shlex.join(command) if late_tab else None)
        a.resize(740, 560)
        b.resize(740, 560)
        clients = unique_ids((a.identity, b.identity))
        rows = peer.call("session.list_clients", session_id=s)["clients"]
        require(direct_attachments(rows, clients) == clients, "both GUIs must be directly attached")
        before = View.read(peer, s)
        require(before.panes == {tab: {original}}, "expected the sole target tab")
        require(block_locations(peer.call("session.list_blocks", session_id=s)) == {original: tab},
                "unexpected preflight inventory")
        emit("before", backend=self.args.backend, revision=self.args.revision, case=self.args.case,
             welcomed={"A": self.args.revision, "B": self.args.revision}, view_revision=before.revision,
             attached=["A", "B"], ptys={"P": self.verify_paint("P", (a, b)), "U": self.sample("U")})
        self.screenshot("before")
        a.key("ctrl+shift+p")
        a.bounds.wait_for("palette")
        a.display.run(["text:close tab"])
        selector = "close-tab/final-view" if late_tab else "close-tab/inventory"
        gate = CloseGate(a, 1, selector, session=s)
        a.display.run(["Return"])
        gate.wait("captured")
        revision, view, preflight = close_preflight(gate.preflight(), s, u, tab, original)
        final_view = f"reply session.view {view}"
        if late_tab:
            preflight.append(final_view)
        require(gate.preflight() == preflight, "the captured reply did not identify the Close Tab preflight")
        emit("held-preflight", checks=["attach", "sessions", "inventory"] + (["final-view"] if late_tab else []),
             sessions=["S", "U"], blocks={"P": "T"}, revision=revision, recorded_revision=before.revision)

        if late_tab:
            new_tab = self.peer_tab(s, tab, revision)
        else:
            self.detached_block(s, tab, revision)
            new_tab = None
        unique_ids(self.blocks.values())
        self.screenshot("peer-created")
        require(not gate.closes(s), "A sent a close while its preflight reply was still held")
        gate.release()
        if not late_tab:
            preflight.append(final_view)
        a.wait(lambda: len(gate.preflight()) > len(preflight) + 1, "Close Tab mutation and reply")
        *prefix, request, reply = gate.preflight()
        require(prefix == preflight, "the Close Tab preflight changed before the close")
        method = next((method for method in CLOSE if reply in (f"reply {method} accepted", f"reply {method} rejected")), None)
        require(method is not None, "expected a reply to the actual GUI close")
        window = identity_tag(tab) if method == "session.close_window" else "-"
        require(request == f"request {method} undoable=True tab={window}"
                and gate.closes(s) == [f"{method} session={identity_tag(s)}"],
                "expected exactly one undoable close of the original target")
        if not late_tab:
            emit("final-view", actor="A", tree={"T": ["P"]}, revision=revision)
        accepted = reply.endswith(" accepted")
        emit("close", actor="A", method=method, accepted=accepted, undoable=True)

        sessions = unique_ids(row["session_id"] for row in peer.call("session.list")["sessions"])
        require(sessions in ({u}, {s, u}), "unexpected session after Close Tab")
        inventory, error = observation(peer, "session.list_blocks", session_id=s)
        if sessions == {u}:
            require(error == "session_not_found" and method == "session.destroy" and accepted,
                    "target disappeared without an accepted destroy")
            emit("result", status="REPRODUCED", sessions=["U"], target_inventory="session_not_found")
            emit("standby-paint", pty=self.verify_paint("U", (a, b)), painted=["A", "B"])
            rows = peer.call("session.list_clients", session_id=u)["clients"]
            require(direct_attachments(rows, clients) == clients, "the two workspaces did not attach to standby")
        else:
            require(error is None, "could not inspect the retained session inventory")
            locations = block_locations(inventory)
            require(locations.items() <= {original: tab, self.blocks["Q"]: new_tab}.items(),
                    "unexpected block or tab after Close Tab")
            emit("result", status="CHANGED", sessions=["S", "U"],
                 target_blocks=[p for p in ("P", "Q") if self.blocks[p] in locations])
        require(View.read(peer, u).panes == {self.tabs["U"]: {standby}}, "standby tree changed")
        require(block_locations(peer.call("session.list_blocks", session_id=u)) == {standby: self.tabs["U"]},
                "standby inventory changed")
        self.screenshot("after")
