"""Run late control replies through one workspace while its peer stays live."""

import re
import time

from lab import display_env
from ownership_audit import identity_tag
from ownership_fixture import ORDER_MARKERS, publish
from ownership_gui import PANE, TIMEOUT, TwoGui, emit, shown
from ownership_probe import View, direct_attachments, require
from resume_audit import block_tag
from smoke import parse_line


class Gate:
    def __init__(self, actor, epoch, selector, *, cut=False, session=None):
        self.actor = actor
        self.config = {"epoch": epoch, "conn": actor.conn, "selector": selector, "action": "cut" if cut else "hold"}
        if session is not None:
            self.config["session"] = identity_tag(session)
        self.start = actor.audit.stat().st_size
        self.path = actor.profile / "relay.json"
        publish(self.path, {"reply_gate": self.config})
        self.wait("armed")

    def lines(self):
        with self.actor.audit.open() as stream:
            stream.seek(self.start)
            return stream.read().splitlines()

    def wait(self, phase):
        prefix = f"conn {self.config['conn']} reply-gate "

        def check():
            phases = [line.split(prefix, 1)[1] for line in self.lines() if prefix in line]
            require(not {"expired", "cancelled"}.intersection(phases), "reply gate cancelled or expired")
            return phase in phases

        self.actor.wait(check, "reply gate " + phase)
        emit("reply-gate", epoch=self.config["epoch"], selector=self.config["selector"], state=phase)

    def captured(self, request):
        self.wait("captured")
        if self.config["action"] == "cut":
            self.wait("cut")
        # The audit records the allowlisted target just before the gate matches it.
        conn = self.config["conn"]
        prefix = f"conn {conn} control up request "
        lines = self.lines()
        matches = [i for i, line in enumerate(lines) if line.endswith(f"conn {conn} reply-gate matched")]
        require(len(matches) == 1, "expected one matching request on the gated workspace")
        earlier = [line.split(prefix, 1)[1] for line in lines[:matches[0]] if prefix in line]
        require(earlier and earlier[-1] == request, "gate matched a different request target")

    def release(self):
        publish(self.path, {"reply_gate": {**self.config, "release": True}})
        self.wait("release")
        self.wait("released")


def input_matches(order, expected):
    """Check each sender's order without requiring an order across senders."""
    for sender in (0, 1):
        actual = [index for index in order if index % 2 == sender]
        wanted = [index for index in expected if index % 2 == sender]
        require(actual == wanted[:len(actual)], "wrong, duplicate or reordered input at a PTY")
    return len(order) == len(expected)


def appeared(path, panes, bounds_offset):
    """Check for a pane that appeared and disappeared between checkpoints."""
    forbidden = {PANE + block for block in panes}
    with path.open() as stream:
        stream.seek(bounds_offset)
        for line in stream:
            parsed = parse_line(line)
            if parsed and parsed[0] == "rect" and parsed[1] in forbidden:
                return True
    return False


def sized(line, block):
    """Whether an audit line is this client's size request for one block."""
    return f"control up request block.method/resize block={block} grid=" in line


def take_for_session(summary, session):
    """Whether a request summary takes blocks in the given session."""
    return summary.startswith(f"session.own_block session={identity_tag(session)} blocks=")


def taken(line, block):
    """Whether an audit line takes ownership of one block."""
    if "control up request session.own_block " not in line:
        return False
    _, _, claimed = line.rpartition(" blocks=")
    return block in claimed.split(",")


def layout(peer, session, tab):
    result = peer.call("session.view", session_id=session)
    view = result.get("view", result)
    require(view["session_id"] == session, "wrong layout session")
    window, = view["windows"]
    layer, = window["layers"]
    require(window["window_id"] == tab and layer["kind"] == "tiled", "wrong tiled layout")
    return layer["layout"]


class LateReplies(TwoGui):
    def __init__(self, lab, display, args, peer):
        super().__init__(lab, display, args, peer, fixture_mode="ordered")
        self.expected = {pane: [] for pane in self.fixtures}
        self.live = set()
        self.epoch = 0

    def arm(self, selector, *, cut=False):
        self.epoch += 1
        return Gate(self.a, self.epoch, selector, cut=cut)

    def read_pty(self, pane, *, paint=False):
        result = self.fixtures[pane].sample(time.monotonic() + TIMEOUT, self.lab.check_interrupt,
                                            action="paint" if paint else None)
        require(result.unexpected == 0, "unexpected terminal input")
        return result

    def sample(self, pane, *, paint=False):
        result = self.read_pty(pane, paint=paint)
        require(input_matches(result.order, self.expected[pane]), "missing terminal input")
        return result.grid

    def verify_input(self, phase):
        def read():
            reports = {pane: self.read_pty(pane) for pane in sorted(self.live)}
            matches = [input_matches(report.order, self.expected[pane])
                       for pane, report in reports.items()]
            return reports if all(matches) else None

        counts = self.lab.wait(read, TIMEOUT, phase + " addressed input")
        until = time.monotonic() + 0.25
        while time.monotonic() < until:
            counts = read()
            require(counts is not None, "input count changed after convergence")
        emit(phase, input={pane: report.counts for pane, report in counts.items()},
             ordered=True)

    def clipboard(self, index):
        actor = self.a
        if actor.args.backend == "gnome":
            byte = ORDER_MARKERS[index]
            actor.display.result("const {GLib, Meta} = imports.gi;"
                                 "let selection = global.display.get_selection();"
                                 f"let bytes = new GLib.Bytes(new Uint8Array([{byte}]));"
                                 "let source = Meta.SelectionSourceMemory.new('text/plain;charset=utf-8', bytes);"
                                 "selection.set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, source);"
                                 "JSON.stringify(true)")
            return

        # Keep a foreground owner on the private Xvfb clipboard until the next
        # injection. Only the fixture index is needed in the process journal.
        self.lab.reap("clipboard")
        log = self.lab.dir / "logs" / "clipboard.log"
        log.unlink(missing_ok=True)
        script = """imports.gi.versions.Gtk = '4.0';
const {Gdk, GLib, Gtk} = imports.gi;
Gtk.init();
const clipboard = Gdk.Display.get_default().get_clipboard();
if (!clipboard.set_content(Gdk.ContentProvider.new_for_value('jkJK'[Number(ARGV[0])])))
    throw new Error('could not own the lab clipboard');
print('ready');
new GLib.MainLoop(null, false).run();"""
        child = self.lab.spawn("clipboard", ["gjs", "-c", script, str(index)],
                               self.lab.env(**display_env(self.lab), GDK_BACKEND="x11"))
        self.lab.wait(lambda: "ready" in log.read_text().splitlines(), TIMEOUT, "private clipboard", child)

    def paste(self, actor, pane, index):
        actor.wait(lambda: shown(actor.bounds.read(), self.blocks.values(), self.blocks[pane]), "paste focus")
        self.clipboard(index)
        actor.key("ctrl+shift+v")

    def attest_focus(self, actor, pane, direction):
        actor.key("ctrl+shift+" + direction)
        session = self.sessions["S"]
        actor.wait(lambda: View.read(self.peer, session).focus[self.tabs["S"]] == self.blocks[pane],
                   "server pane focus")
        actor.wait(lambda: PANE + self.blocks[pane] in actor.bounds.read(), "focused pane bounds")

    def superseded_attach(self):
        a, b = self.a, self.b
        s = self.sessions["S"]
        before = View.read(self.peer, s).revision
        gate = self.arm("session.attach")
        a.next_session()
        gate.captured("session.attach session=" + identity_tag(s))
        # Selecting the already displayed session supersedes the in-flight
        # navigation without introducing a third session or a side channel.
        a.key("ctrl+shift+o")
        a.bounds.wait_for("palette")
        a.display.run(["text:lab-U", "sleep:0.25", "Return"])
        a.bounds.wait_gone("palette")
        self.attest_focus(b, "P", "Up")
        self.checkpoint("superseded-peer-focus", "S", [a, b], {"P": b, "Q": b}, "P", [b])
        require(self.revisions["S"] > before, "peer focus did not advance the view")
        tokens = [self.painted_tokens[p] for p in ("P", "Q")]
        offset, released_at = a.bounds.path.stat().st_size, time.monotonic_ns()
        gate.release()
        self.checkpoint("superseded-A-stays-U", "U", [a], {"U": a}, "U", [a])
        self.checkpoint("superseded-A-leaves-S", "S", [b], {"P": b, "Q": b}, "P", [b])
        require(not appeared(a.bounds.path, (self.blocks["P"], self.blocks["Q"]), offset)
                and not any(a.paint.painted_after([token], released_at) for token in tokens),
                "superseded session appeared on A")
        require(not any("control up request session.own_block session=" + identity_tag(s) in line
                        for line in gate.lines()), "A claimed the superseded session")
        # Plain keys use the server's stable focus. Addressed paste checks follow.
        a.key("j")
        self.expected["U"].append(0)
        self.verify_input("stable-focus-key")

    def wanted_attach(self):
        a, b = self.a, self.b
        s = self.sessions["S"]
        self.attest_focus(b, "Q", "Down")
        before = View.read(self.peer, s).revision
        u_grid = self.checkpoint("before-wanted-attach", "U", [a], {"U": a}, "U", [a])
        gate = self.arm("session.attach")
        a.next_session()
        gate.captured("session.attach session=" + identity_tag(s))
        b.key("ctrl+shift+w")
        self.live.remove("Q")
        grid = self.checkpoint("wanted-peer-closes-Q", "S", [a, b], {"P": b}, "P", [b])
        require(self.revisions["S"] > before, "peer close did not advance the view")
        require(shown(a.bounds.read(), [self.blocks["U"]], self.blocks["U"]), "A stopped showing U before release")
        require(not any(take_for_session(summary, s) for summary in a.requests()),
                "A claimed S before accepting the switch")
        q_token = self.painted_tokens["Q"]
        offset, released_at = a.bounds.path.stat().st_size, time.monotonic_ns()
        gate.release()
        adopted = self.checkpoint("wanted-A-adopts-P", "S", [a, b], {"P": a}, "P", [a, b])
        require(adopted != grid and adopted["P"][0] == u_grid["U"][0], "PTY did not follow the new owner")
        self.paste(a, "P", 0)
        self.expected["P"].append(0)
        self.verify_input("wanted-A-pastes-to-P")
        require(not appeared(a.bounds.path, [self.blocks["Q"]], offset)
                and not a.paint.painted_after([q_token], released_at), "A showed Q after the held attach reply")
        self.restore_q("B-restores-Q")

    def restore_q(self, phase):
        a, b = self.a, self.b
        # Rex keeps a restored pane with the client that ran Undo Close, so the
        # peer showing the same tab must size the pane without taking it.
        offset = a.audit.stat().st_size
        b.key("ctrl+alt+shift+t")
        self.live.add("Q")
        q = block_tag(self.blocks["Q"])

        def since_undo():
            with a.audit.open() as stream:
                stream.seek(offset)
                return stream.read().splitlines()

        a.wait(lambda: any(sized(line, q) for line in since_undo()), phase + " peer size request")
        require(not any(taken(line, q) for line in since_undo()), "A took the pane B restored")
        grids = self.checkpoint(phase, "S", [a, b], {"P": a, "Q": b}, "Q", [a, b])
        # The peer's fresh size request is now its last one for the restored pane.
        other_grid = a.requested(self.blocks["Q"])
        require(other_grid != grids["Q"], "the two workspaces must request different grids for the restored pane")

    def concurrent_paste(self, *, shared):
        a, b = self.a, self.b
        target = "P" if shared else "Q"
        a_index, b_index = (2, 3) if shared else (0, 1)
        self.attest_focus(a, "P", "Up")
        gate = self.arm("block.method/write")
        self.paste(a, "P", a_index)
        gate.captured("block.method/write block=" + block_tag(self.blocks["P"]))
        self.expected["P"].append(a_index)
        if not shared:
            self.attest_focus(b, target, "Down")
        self.paste(b, target, b_index)
        self.expected[target].append(b_index)
        name = "same-pane" if shared else "different-panes"
        self.verify_input(name + "-while-A-held")
        if shared:
            self.paste(b, target, 1)
            self.expected[target].append(1)
            self.verify_input("same-pane-B-second")
            self.paste(a, "P", 0)
            self.verify_input("same-pane-A-still-held")
        gate.release()
        if shared:
            self.expected["P"].append(0)
        self.verify_input(name + "-after-release")

    def closed_paste_target(self):
        a, b = self.a, self.b
        self.attest_focus(b, "Q", "Down")
        gate = self.arm("block.method/write")
        self.paste(a, "Q", 0)
        gate.captured("block.method/write block=" + block_tag(self.blocks["Q"]))
        self.expected["Q"].append(0)
        # Palette dismissal acknowledges the paste action in the same UI event
        # that queues it, before the peer can close the target.
        self.clipboard(2)
        a.key("ctrl+shift+p")
        a.bounds.wait_for("palette")
        a.display.run(["text:paste into pane", "sleep:0.25", "Return"])
        a.bounds.wait_gone("palette")
        self.verify_input("closed-target-A-still-held")
        b.key("ctrl+shift+w")
        self.live.remove("Q")
        self.checkpoint("paste-peer-closes-Q", "S", [a, b], {"P": a}, "P", [a, b])
        gate.release()
        self.verify_input("closed-target-no-fallback")
        self.restore_q("restore-target-after-paste")
        # This focus request follows any pending pane paste. Keep its
        # clipboard in place until the queue has reached the focus change.
        self.attest_focus(a, "P", "Up")
        self.verify_input("closed-target-no-delayed-write")
        require(sum("control up request block.method/write " in line for line in gate.lines()) == 1,
                "A sent a write for the paste queued before Q closed")
        self.paste(a, "P", 0)
        self.expected["P"].append(0)
        self.verify_input("closed-target-fresh-paste")

    def drag(self, actor):
        actor.display.activate(actor.window)
        x, y = actor.origin()
        header = actor.bounds.wait_for(PANE + self.blocks["Q"])
        # The focused bottom pane's header buttons are vertically centered in
        # its 28 px header. The divider is at the middle of the 6 px gap above.
        # Grab to the left of the area where the peer's window overlaps.
        cx, cy = x + header.center[0] - 300, y + header.center[1] - 14 - 3
        grab = f"move:{cx},{cy}"

        def moved():
            current = actor.bounds.read().get(PANE + self.blocks["Q"])
            return current is not None and current.y > header.y + 40

        display = actor.display
        display.run([grab, grab])
        if actor.args.backend == "gnome":
            pointer = display.result("JSON.stringify(global.get_pointer())")
            require(pointer[:2] == [cx, cy], "GNOME pointer did not reach the divider")
            # Give the seat time to deliver the enter and motion before
            # pressing. A Shell.Eval reply can precede Wayland dispatch.
            time.sleep(0.45)
            try:
                display._button(1, True)
                time.sleep(0.2)
                display.eval("global._labPt.notify_absolute_motion("
                             f"imports.gi.GLib.get_monotonic_time(), {cx}, {cy + 75})",
                             operation="GNOME divider motion")
                actor.wait(moved, "local divider preview")
            finally:
                display._button(1, False)
            return
        try:
            display.run(["press:1", "sleep:0.16", f"move:{cx},{cy + 75}"])
            actor.wait(moved, "local divider preview")
        finally:
            display.run(["release:1"])

    def divider_reply(self):
        a, b = self.a, self.b
        s, tab = self.sessions["S"], self.tabs["S"]
        self.attest_focus(b, "Q", "Down")
        self.checkpoint("before-divider-drag", "S", [a, b], {"P": a, "Q": b}, "Q", [a, b])
        q_token = self.painted_tokens["Q"]
        initial = layout(self.peer, s, tab)["split"]["ratio"]
        before = View.read(self.peer, s).revision
        start = len(a.requests())
        gate = self.arm("session.resize_pane")
        self.drag(a)
        gate.captured("session.resize_pane before=" + block_tag(self.blocks["P"])
                      + " after=" + block_tag(self.blocks["Q"]))
        changed = layout(self.peer, s, tab)["split"]["ratio"]
        require(abs(changed - initial) > 0.02, "divider request did not change the server ratio")
        b.key("ctrl+shift+w")
        self.live.remove("Q")
        p_only = self.checkpoint("divider-peer-removes-Q", "S", [a, b], {"P": a}, "P", [a, b])
        require(self.revisions["S"] > before and "split" not in layout(self.peer, s, tab),
                "peer close did not remove the split")
        offset = a.bounds.path.stat().st_size
        released_at = time.monotonic_ns()
        gate.release()
        require(self.checkpoint("divider-stays-removed", "S", [a, b], {"P": a}, "P", [a, b]) == p_only
                and "split" not in layout(self.peer, s, tab), "late divider reply changed the surviving layout")
        require(not appeared(a.bounds.path, [self.blocks["Q"]], offset)
                and not a.paint.painted_after([q_token], released_at), "late divider reply repainted Q")
        require(sum(line.startswith("session.resize_pane ") for line in a.requests()[start:]) == 1,
                "one drag sent more than one divider resize")
        emit("divider-ratio", before=initial, applied=changed, after=None)

    def reconnect(self):
        a, b = self.a, self.b
        s, u = self.sessions["S"], self.sessions["U"]
        a.next_session()
        self.checkpoint("before-cut-A-on-U", "U", [a], {"U": a}, "U", [a])
        self.checkpoint("before-cut-B-on-S", "S", [b], {"P": b}, "P", [b])
        old_id, old_conn = a.identity, a.conn
        b_offset = b.audit.stat().st_size
        gate = self.arm("session.attach", cut=True)
        a.next_session()
        gate.captured("session.attach session=" + identity_tag(s))

        def resumed():
            matches = [(conn, pin, state) for conn, pin, tag, pid, state in a.welcomes()
                       if conn > old_conn and tag == identity_tag(old_id) and pid == a.child.pid]
            require(len(matches) <= 1, "ambiguous resumed WELCOME")
            if matches:
                conn, pin, state = matches[0]
                require(pin == a.args.revision and state == "resumed", "wrong resumed workspace WELCOME")
                return conn
            return None

        a.conn = a.wait(resumed, "same workspace identity resumed")
        self.checkpoint("resumed-A-stays-U", "U", [a], {"U": a}, "U", [a])
        rows = self.peer.call("session.list_clients", session_id=s)["clients"]
        attached = direct_attachments(rows, {a.identity, b.identity})
        require(attached == {a.identity, b.identity}, "unanswered attach did not survive resume")
        self.checkpoint("resumed-B-stays-S", "S", [a, b], {"P": b}, "P", [b])
        self.paste(a, "U", 2)
        self.expected["U"].append(2)
        self.verify_input("resumed-A-input")
        emit("resume", identity="same", revision=a.args.revision, hidden_attachment=True)
        a.quit()
        tag = identity_tag(s)
        requests = gate.lines()
        require(sum(line.endswith("control up request session.attach session=" + tag) for line in requests) == 1
                and not any("control up request session.own_block session=" + tag in line for line in requests),
                "A replayed or claimed the unanswered switch")
        self.checkpoint("B-survives-A-exit", "S", [b], {"P": b}, "P", [b])
        a.start(self.peer, u)
        require(a.identity not in (old_id, b.identity), "A relaunch did not establish a fresh identity")
        self.checkpoint("fresh-A-on-U", "U", [a], {"U": a}, "U", [a])
        self.paste(a, "U", 0)
        self.expected["U"].append(0)
        self.verify_input("fresh-A-input")
        with b.audit.open() as stream:
            stream.seek(b_offset)
            require(not re.search(r"conn \d+ (?:control|data) closed$", stream.read(), re.M),
                    "B lost a control or data connection during A's recovery")
        emit("relaunch", identity="fresh", revision=a.args.revision)

    def run(self):
        a, b = self.a, self.b
        baseline = self.setup()
        s, u = self.sessions["S"], self.sessions["U"]
        self.live = {"P", "Q", "U"}
        a.start(self.peer, u)
        a.resize(1100, 700)
        large = self.checkpoint("A-alone-on-U", "U", [a], {"U": a}, "U", [a])["U"]
        b.start(self.peer, s)
        b.resize(765, 585)
        require(a.identity != b.identity, "workspace identities collided")
        emit("welcome", selected={"A": a.args.revision, "B": b.args.revision})
        narrow = self.checkpoint("B-alone-on-S", "S", [b], {"P": b}, "P", [b])["P"]
        require(all(x > y for x, y in zip(large, narrow)), "solo grids must differ in both dimensions")
        self.split(focus=True)
        self.checkpoint("B-split", "S", [b], {"P": b, "Q": b}, "Q", [b])
        self.superseded_attach()
        self.wanted_attach()
        self.concurrent_paste(shared=False)
        self.concurrent_paste(shared=True)
        self.closed_paste_target()
        self.divider_reply()
        self.reconnect()
        self.clean_quit(baseline)
