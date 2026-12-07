"""Separate active link/stream recovery from a passive refresh on another host."""

import ast
import json
import re
import time
from collections import Counter
from itertools import groupby

import lab as kit
from core import is_workspace_title
from lost_reply import one_added
from multi_host import CheckFailed, REMOTE, SESSION, TABS, Target, require
from retention_soak import process_start
from terminal_workload import marker

FRESH = "q920-fresh-tab"
CONTROL = "q920-control-tab"
HOLD_MS = 2500
LOCAL_LIMIT = 5
RETRY_SECONDS = 45
SCHEDULES = {"data": {"data"}, "control": {"control"}, "all": {"control", "data"}}
UI = re.compile(r"(\d+) ui ([-a-z]+) (local|remote) (\d+) ([-a-z]+)")
SOCKET = re.compile(r"conn (\d+) (control|data|other) (opened|closed)")
STALL = re.compile(r"conn (\d+) (control|data) (?:up|down) stalled")
REQUEST = re.compile(r"conn (\d+) control up request ([^ ]+) block=\S+(?: key=(?:present|absent))?")
WELCOME = re.compile(r"conn (\d+) control down welcome r(\d+)")
HOLD = re.compile(rf"conn (\d+) control up holding the reply to session\.view for {HOLD_MS} ms")
RELEASE = re.compile(r"conn (\d+) control down released the held reply at (\d+) ns after (\d+) ns")
TAB_TITLE = ("tab-title", "remote", 1)
TAB_MARK = ("tab-mark", "remote", 1)


def ms(start, end=None):
    return ((time.monotonic_ns() if end is None else end) - start) // 1_000_000


class Rendered:
    def __init__(self, path):
        self.path = path
        self.offset = 0
        self.rows = {}
        self.changes = []

    def read(self):
        with self.path.open() as stream:
            stream.seek(self.offset)
            while line := stream.readline():
                if not line.endswith("\n"):
                    break
                self.offset = stream.tell()
                if match := UI.fullmatch(line.rstrip("\n")):
                    at, kind, role, ordinal, value = match.groups()
                    key = (kind, role, int(ordinal))
                    self.rows[key] = value
                    self.changes.append((int(at), key, value))
        return self.rows


class Relay:
    """All connection IDs and settings are relative to one relay incarnation."""

    def __init__(self, text):
        self.live = {}
        self.opened = {}
        self.stalls = set()
        self.requests = []
        self.welcomes = {}
        self.clients = {}
        self.accepted_at = {}
        self.listening_at = None
        self.settings = {}
        self.holds = []
        self.releases = {}
        for line in text.splitlines(keepends=True):
            if not line.endswith("\n"):
                break
            _, _, event = line.rstrip("\n").partition(" ")  # the relay prefixes wall-clock time
            if m := SOCKET.fullmatch(event):
                conn, kind, action = m.groups()
                if action == "opened":
                    self.opened[conn] = self.live[conn] = kind
                else:
                    self.live.pop(conn, None)
                    self.clients.setdefault(conn, "unidentified")
            elif m := re.fullmatch(r"conn (\d+) awaiting upgrade at (\d+) ns", event):
                self.accepted_at[m[1]] = int(m[2])
            elif m := STALL.fullmatch(event):
                self.stalls.add((m[1], m[2]))
            elif m := REQUEST.fullmatch(event):
                self.requests.append((m[1], m[2]))
            elif m := WELCOME.fullmatch(event):
                self.welcomes[m[1]] = int(m[2])
            elif m := re.fullmatch(r"conn (\d+) control up hello (sidebar|other)", event):
                self.clients[m[1]] = m[2]
            elif m := re.fullmatch(r"listening at (\d+) ns", event):
                self.listening_at = int(m[1])
            elif m := HOLD.fullmatch(event):
                self.holds.append(m[1])
            elif m := RELEASE.fullmatch(event):
                self.releases[m[1]] = (int(m[2]), int(m[3]))
            elif event.startswith("settings "):
                self.settings = ast.literal_eval(event.removeprefix("settings "))

    def connections(self, kind):
        return {c for c, k in self.live.items() if k == kind}

    def replacements(self, old, kind):
        return self.connections(kind) - old.opened.keys()

    def paint_before_reconnect(self, old, painted):
        # A connection can be opened or retired between paint and the driver's poll.
        return all(self.accepted_at[conn] > painted for conn in self.opened.keys() - old.opened.keys())

    def fault_on(self, old, only):
        actual = {kind for conn, kind in self.stalls if conn in old.live}
        require(actual <= SCHEDULES[only], "stall-evidence")
        return actual == SCHEDULES[only]

    def observers_ready(self):
        reads = {"session.attach_all", "session.list", "session.view", "block.method/title",
                 "block.method/process", "block.method/program_status"}
        require(all(kind == "control" for kind in self.opened.values())
                and all(role == "sidebar" for role in self.clients.values())
                and all(method in reads for _, method in self.requests), "wrong-target")
        return bool(self.clients) and self.accepted_at.keys() == self.opened.keys() == self.clients.keys()

    def view_release(self, revision):
        if not self.releases:
            return None
        require(len(self.holds) == 1 and self.listening_at is not None, "stale-tab")
        (conn,) = self.holds
        require(conn in self.accepted_at and self.clients.get(conn) == "sidebar" and self.welcomes.get(conn) == revision
                and (conn, "session.attach_all") in self.requests and (conn, "session.view") in self.requests
                and conn in self.releases, "stale-tab")
        released_at, duration = self.releases[conn]
        require(duration >= HOLD_MS * 1_000_000, "stale-tab")
        opened_at = self.accepted_at[conn]
        require(self.listening_at <= opened_at <= released_at, "stale-tab")
        return self.listening_at, opened_at, released_at


def passive_tab(rows, relay, *, view, a_selected, app_attached):
    """A connection is not a view, and an active visit cannot prove passive recovery."""
    require(a_selected and not app_attached, "wrong-target")
    return relay.observers_ready() and passive_rows(rows, view)


def passive_rows(rows, view):
    require(rows.get(("active-host", "local", 0)) == "online"
            and ("active-host", "remote", 0) not in rows, "wrong-target")
    title = rows.get(TAB_TITLE)
    mark = rows.get(TAB_MARK)
    if view == "held":
        require(title != "fresh", "stale-tab")
        return (title, mark) == ("old", "none")
    return (title, mark) == ("fresh", "blocked") and rows.get(("passive-host", "remote", 0)) == "online"


def fresh_paint(events, token, after):
    paints = events.painted_after([token], after)
    return paints[0] if paints else None


def control_during_data_stall(old, relay, changes, labeled_at):
    if relay.connections("control") != old.connections("control"):
        return False
    for at, key, value in changes:
        if at >= labeled_at and key == ("tab-title", "remote", 0) and value == "control-probe":
            return relay.paint_before_reconnect(old, at)
    return False


def recovery_time(changes, released_at):
    # Changes start at a verified cached frame. Rows with the same timestamp
    # belong to one render, even if the driver first polls after the release.
    tab = {TAB_TITLE: "old", TAB_MARK: "none"}
    first_fresh = None
    for at, frame in groupby(changes, key=lambda change: change[0]):
        for _, key, value in frame:
            if key in tab:
                tab[key] = value
            if key[0] == "active-host":
                require(value == ("online" if key[1] == "local" else "gone"), "wrong-target")
        if at < released_at:
            require((tab[TAB_TITLE], tab[TAB_MARK]) == ("old", "none"), "stale-tab")
        elif first_fresh is None and (tab[TAB_TITLE], tab[TAB_MARK]) == ("fresh", "blocked"):
            first_fresh = at
    require(first_fresh is not None, "stale-tab")
    return first_fresh


class Outage:
    def __init__(self, pair):
        self.p = pair
        self.wait = pair.watchdog.wait
        self.ui = Rendered(pair.events.path)
        self.a, self.b = pair.a, pair.b
        self.a1, self.a2 = self.a.targets
        self.b1, self.b2 = self.b.targets
        self.revision_a, self.revision_b = pair.args.expect_revisions
        self.initial_receipts = pair.receipts()

    def audit(self):
        with self.p.audit.open() as stream:
            stream.seek(self.p.audit_offset)
            return Relay(stream.read())

    def ui_rows(self):
        return {k: v for k, v in self.ui.read().items() if v != "gone"}

    def mark(self, role, i):
        return self.ui_rows().get(("tab-mark", role, i))

    def note(self, role, *, active=False):
        return self.ui_rows().get(("active-host" if active else "passive-host", role, 0))

    @staticmethod
    def clients(host):
        return json.loads(host.cli("client", "list", "--json"))["clients"]

    def attached(self):
        return any(c["info"]["name"] == "rex-gui" and c["connection_state"] == "connected"
                   and self.b.identity.session in c.get("session_ids", []) for c in self.clients(self.b))

    def observer(self):
        return any(c["info"]["name"] == "rex-gui-sidebar" and c["connection_state"] == "connected"
                   for c in self.clients(self.b))

    def pane(self, target):
        return "pane-split-right:" + target.block in self.p.smoke.bounds.read()

    def order(self, host):
        one, two = (self.p.wait_bound(self.p.tab_row(host, target)) for target in host.targets)
        require(one.y < two.y, "wrong-target")

    def stop_relay(self):
        self.b.lab.stop("relay")
        self.b.lab.relay_sock.unlink(missing_ok=self.p.tcp_port is not None)
        self.cut_at = time.monotonic_ns()

    def revision(self, host, target, phase):
        expected = self.revision_a if host is self.a else self.revision_b
        with self.p.step(phase, role=host.role, expected_revision=expected) as facts:
            self.p.revision(host, target, facts)

    def emit(self, host, target, *, state=None, on_key=False, paint=False):
        token = self.p.token() if paint or on_key else None
        fixture = self.p.fixtures[target]
        start = time.monotonic_ns()
        fixture.paint(token, state=state, on_key=on_key)
        self.wait(lambda: fixture.receipt()["sequence"] == fixture.sequence)
        if state is not None:
            def accepted():
                method = {"method": "program_status", "args": {}, "session_id": target.identity.session,
                          "block_id": target.block}
                records = host.api("block.method", method)["records"]
                return next((r for r in records or [] if r.get("state") == state and r.get("updated_at")), None)
            try:
                record = self.wait(accepted)
            except CheckFailed as error:
                if error.args == ("deadline",):
                    raise CheckFailed("server-fixture") from error
                raise
            return token, start, record["updated_at"]
        return token, start, None

    def captured(self, host, target, token):
        try:
            self.wait(lambda: marker(token).decode("ascii") in host.capture(target))
        except CheckFailed as error:
            if error.args == ("deadline",):
                raise CheckFailed("server-fixture") from error
            raise

    def paint(self, host, target, token, start):
        self.captured(host, target, token)
        painted = self.wait(lambda: fresh_paint(self.p.events, token, start))
        self.p.shown(host, target)
        return painted

    def label(self, target, value):
        self.b.api("session.set_window_label", {"session_id": target.identity.session,
                                                 "window_id": target.window, "label": value})
        require(any(w["window_id"] == target.window and w["label"] == value for w in self.b.view()["windows"]),
                "server-fixture")

    def active_relay(self):
        relay = self.audit()
        ctl = relay.connections("control")
        if len(ctl) != 1 or not relay.connections("data"):
            return None
        (conn,) = ctl
        if relay.welcomes.get(conn) == self.revision_b and self.note("remote", active=True) == "online":
            return relay
        return None

    def reset(self):
        # Frozen pumps cannot be thawed. Reopen the path between trials and
        # measure attached recovery without leaving B or pressing Retry.
        with self.p.step("relay-reset", role="B", seconds=35) as facts:
            self.stop_relay()
            self.wait(lambda: self.note("remote", active=True) == "reconnecting")
            token, emitted, _ = self.emit(self.b, self.b2, paint=True)
            self.captured(self.b, self.b2, token)
            require(fresh_paint(self.p.events, token, emitted) is None, "wrong-target")
            restoring = time.monotonic_ns()
            self.p.relay_start()
            painted = self.paint(self.b, self.b2, token, restoring)
            self.wait(self.active_relay)
            facts["paint_ms"] = ms(restoring, painted)

    def stall(self, only):
        with self.p.step(f"stall-{only}", role="B", seconds=130) as facts:
            old = self.wait(self.active_relay)
            self.order(self.b)
            epoch = old.settings.get("stall", 0) + 1
            kit.relay_settings(self.b.lab, stall=epoch, only=only)
            try:
                self.wait(lambda: (settings := self.audit().settings).get("stall") == epoch
                          and settings.get("only") == only)
                if only == "control":
                    self.wait(lambda: self.audit().fault_on(old, only))
                # Direct output triggers the data stall, or proves that the
                # data path still paints while the control pump is frozen.
                token, start, _ = self.emit(self.b, self.b2, paint=True)
                self.captured(self.b, self.b2, token)
                self.wait(lambda: self.audit().fault_on(old, only))
                if only == "data":
                    labeled_at = time.monotonic_ns()
                    self.label(self.b1, CONTROL)
                painted = self.paint(self.b, self.b2, token, start)
                if only == "control":
                    require(self.audit().paint_before_reconnect(old, painted), "stall-evidence")

                def repaired():
                    relay = self.audit()
                    controls = relay.replacements(old, "control")
                    streams = relay.replacements(old, "data")
                    if "control" in SCHEDULES[only] and not any(relay.welcomes.get(c) == self.revision_b for c in controls):
                        return None
                    if "data" in SCHEDULES[only] and not streams:
                        return None
                    return relay, controls, streams

                relay, controls, streams = self.wait(repaired)
            except CheckFailed as error:
                if error.args == ("deadline",):
                    raise CheckFailed("stall-evidence") from error
                raise
            if only == "data":
                self.ui.read()
                require(control_during_data_stall(old, relay, self.ui.changes, labeled_at), "stall-evidence")
            if only == "control":
                # The marker may paint on the live data stream, before control reconnects.
                # Do not require it to be torn down. Check fresh content again below.
                require(not any(kind == "data" for _, kind in relay.stalls), "stall-evidence")
            facts.update(stalls=len(relay.stalls), replacement_control=len(controls), replacement_data=len(streams),
                         paint_ms=ms(start, painted))
            # A fresh request and paint after repair also rule out a stuck old workspace.
            self.p.paint(self.b, self.b2)
            if only != "data":
                # A new title read from B has to reach the same workspace over
                # replaced control, independently of the surviving terminal.
                title = TABS[0] if only == "control" else CONTROL
                self.label(self.b1, title)
                want = "other" if only == "control" else "control-probe"
                self.wait(lambda: self.ui_rows().get(("tab-title", "remote", 0)) == want)

    def key(self, host, target):
        before = self.p.receipts()
        token, _, _ = self.emit(host, target, on_key=True)
        sent = time.monotonic_ns()
        self.p.smoke.keys("x")
        fixture = self.p.fixtures[target]

        def arrived():
            row = fixture.receipt()
            return row if row["received"] > before[target] else None
        receipt = self.wait(arrived)
        painted = self.paint(host, target, token, sent)
        before[target] += 1
        require(self.p.receipts() == before, "wrong-target")
        return ms(sent, receipt["received_ns"]), ms(sent, painted)

    def local_work(self, phase, before):
        with self.p.step(phase, role="A", seconds=LOCAL_LIMIT) as facts:
            start = time.monotonic_ns()
            self.p.select(self.a, self.a1)
            facts["switch_ms"] = ms(start)
            start = time.monotonic_ns()
            self.p.click("toolbar-new-tab")

            def changed():
                tabs = self.a.inventory()
                return tabs if tabs != before else None

            after = self.wait(changed)
            w, b = one_added(before, after)
            self.p.shown(self.a, Target(self.a.identity, w, b))
            facts["new_tab_ms"] = ms(start)
            self.p.select(self.a, self.a1)
            facts["input_ms"], facts["paint_ms"] = self.key(self.a, self.a1)
            require(self.b.inventory() == self.inventory_b, "wrong-target")
        return after, facts

    def attention(self, phase):
        with self.p.step(phase, role="A", seconds=LOCAL_LIMIT) as facts:
            self.p.shown(self.a, self.a1)
            self.order(self.a)
            require(self.mark("local", 1) == "none", "wrong-mark")
            _, _, working = self.emit(self.a, self.a2, state="working")
            self.wait(lambda: self.mark("local", 1) == "working")
            _, started, done = self.emit(self.a, self.a2, state="done")
            require(working != done, "server-fixture")
            self.wait(lambda: self.mark("local", 1) == "done")
            require(self.mark("local", 0) == "none" and self.mark("remote", 1) == "none", "wrong-mark")
            facts["attention_ms"] = ms(started)
            start = time.monotonic_ns()
            self.p.select(self.a, self.a2)
            self.wait(lambda: self.mark("local", 1) == "none")
            facts["ack_ms"] = ms(start)
            self.p.select(self.a, self.a1)
            require(self.mark("local", 1) == "none", "wrong-mark")
        return facts

    def passive(self, view, relay):
        # Continuously guard the shown host and all *new* B transports, not
        # just the final client list (a short active preflight could be gone).
        selected = self.pane(self.a1) and not self.pane(self.b2)
        return passive_tab(self.ui_rows(), relay, view=view, a_selected=selected, app_attached=self.attached())

    def refresh(self):
        with self.p.step("passive-recovery", role="B", seconds=270) as facts:
            self.p.shown(self.a, self.a1)
            self.order(self.b)
            require(passive_rows(self.ui_rows(), "held"), "stale-tab")
            checkpoint = len(self.ui.changes)
            self.p.relay_start(hold={"method": "session.view", "nth": 1, "ms": HOLD_MS})
            signal_at = None
            if self.p.args.routed_path == "hint":
                time.sleep(0.75)
                require(not self.audit().accepted_at, "path-wake")
                signal_at = time.monotonic_ns()
                self.p.routed_change("add")

            def released():
                relay = self.audit()
                require(self.pane(self.a1) and not self.pane(self.b2), "wrong-target")
                return relay.observers_ready() and relay.view_release(self.revision_b)

            path_up, opened_at, released_at = self.wait(released)
            self.wait(lambda: self.observer() and self.passive("fresh", self.audit()))
            self.p.shown(self.a, self.a1)
            self.order(self.b)
            rows = self.ui_rows()
            require(passive_rows(rows, "fresh"), "stale-tab")
            first_fresh = recovery_time(self.ui.changes[checkpoint:], released_at)
            self.p.report.emit(self.p.phase, "observed", role="B", target="B2", view="held")
            require(all(value == "none" for key, value in rows.items()
                        if key[:2] == ("tab-mark", "local")), "wrong-mark")
            metadata = ms(path_up, first_fresh)
            facts.update(outage_ms=ms(self.cut_at, path_up), metadata_ms=metadata,
                         observer_open_ms=ms(path_up, opened_at), view_release_ms=ms(path_up, released_at),
                         view="fresh", welcome_revision=self.revision_b)
            if signal_at is not None:
                facts.update(signal_to_open_ms=ms(signal_at, opened_at),
                             signal_to_fresh_ms=ms(signal_at, first_fresh))
                require(signal_at <= opened_at < signal_at + 2_000_000_000 and facts["signal_to_fresh_ms"] <= 5000,
                        "path-wake")
                # A second kernel event must leave the healthy B observer in place.
                before = self.audit()
                self.p.routed_change("del")
                time.sleep(1.1)
                after = self.audit()
                require(before.accepted_at == after.accepted_at
                        and before.connections("control") == after.connections("control")
                        and self.passive("fresh", after), "path-wake")
            elif self.p.args.routed_path == "timer":
                require(facts["observer_open_ms"] >= 10_000 and metadata <= 20_000, "path-wake")
            elif self.p.args.expect_path_wake:
                require(metadata <= 5000, "path-wake")

    def search(self):
        with self.p.step("passive-search", role="B", target="B2"):
            before = self.audit()
            self.p.smoke.keys("ctrl+shift+o")
            self.p.wait_bound("palette")
            self.p.smoke.keys(f"text:{SESSION} {REMOTE} {TABS[1]}")

            def palette_empty():
                bounds = self.p.smoke.bounds.read()
                return "palette" in bounds and not any(re.fullmatch(r"palette-row-\d+", k) for k in bounds)
            self.wait(palette_empty)
            self.p.smoke.keys("ctrl+a", f"text:{SESSION} {REMOTE} {FRESH}")

            def fresh_result():
                bounds = self.p.smoke.bounds.read()
                rows = self.ui_rows()
                choices = [k for k in bounds if re.fullmatch(r"palette-row-\d+", k)]
                if len(choices) != 1:
                    return False
                n = int(choices[0].rsplit("-", 1)[1])
                return (rows.get(("anything-title", "remote", n)) == "fresh"
                        and rows.get(("anything-note", "remote", n)) == "fresh")

            self.wait(fresh_result)
            require(self.passive("fresh", self.audit()), "stale-tab")
            require(self.audit().accepted_at == before.accepted_at, "wrong-target")

    def long_cut(self, before):
        with self.p.step("cut-remote", role="B", seconds=LOCAL_LIMIT):
            self.stop_relay()
            self.wait(lambda: self.note("remote", active=True) == "reconnecting")
        after, cut_local = self.local_work("escape-local", before)
        with self.p.step("remote-fixture", role="B", target="B2"):
            require(not self.b.lab.relay_sock.exists() and not self.b.lab.running("relay"))
            token, _, _ = self.emit(self.b, self.b2, state="blocked", paint=True)
            self.captured(self.b, self.b2, token)
            self.label(self.b2, FRESH)
        cut_attention = self.attention("cut-local")
        require(ms(self.cut_at) < 15_000, "deadline")
        require(not self.b.lab.relay_sock.exists() and not self.b.lab.running("relay"))
        require(self.note("remote") == "reconnecting" and self.ui_rows().get(("tab-title", "remote", 1)) == "old",
                "stale-tab")
        with self.p.step("observe-offline", role="B", seconds=150) as facts:
            self.p.report.emit(self.p.phase, "observed", role="B", note="reconnecting")
            self.wait(lambda: self.note("remote") == "offline")
            require(ms(self.cut_at) >= RETRY_SECONDS * 1000 and not self.b.lab.relay_sock.exists())
            require(self.ui_rows().get(("tab-title", "remote", 1)) == "old" and self.mark("remote", 1) == "none",
                    "stale-tab")
            facts.update(outage_ms=ms(self.cut_at), note="offline")
            if self.p.args.routed_path == "hint":
                # Exercise the backoff after the fast retry window has ended.
                self.wait(lambda: ms(self.cut_at) >= 100_000)
        self.refresh()
        self.search()
        with self.p.step("select-recovered", role="B", target="B2") as facts:
            start = time.monotonic_ns()
            self.p.smoke.keys("enter")
            self.wait(lambda: "palette" not in self.p.smoke.bounds.read())
            self.p.shown(self.b, self.b2)
            painted = self.paint(self.b, self.b2, token, start)
            facts["paint_ms"] = ms(start, painted)
            facts["input_ms"], _ = self.key(self.b, self.b2)
            facts["bytes"] = 1
        with self.p.step("current-activity", role="B", target="B2"):
            require(self.mark("remote", 1) == "blocked", "wrong-mark")
            self.p.click("toolbar-activity")
            self.wait(lambda: any(k[:2] == ("front-activity", "remote") and v == "blocked"
                                  for k, v in self.ui_rows().items()))
            self.p.click("toolbar-activity")
            self.p.shown(self.b, self.b2)
        return after, cut_local | cut_attention

    def run(self):
        with self.p.step("outage-ready", seconds=25):
            self.inventory_b = self.b.inventory()
            before_a = self.a.inventory()
            self.p.select(self.a, self.a1)
            self.p.paint(self.a, self.a1)
        self.revision(self.a, self.a1, "local-version")
        with self.p.step("outage-ready", seconds=25):
            self.p.select(self.b, self.b2)
            self.p.paint(self.b, self.b2)
            self.wait(self.active_relay)
        self.revision(self.b, self.b2, "remote-version")
        for i, only in enumerate(SCHEDULES):
            if i:
                self.reset()
            self.stall(only)
        healthy_a, local = self.local_work("healthy-local", before_a)
        attention = self.attention("healthy-local")
        with self.p.step("outage-ready"):
            self.p.select(self.b, self.b2)
            self.p.paint(self.b, self.b2)
        after_a, cut = self.long_cut(healthy_a)
        self.revision(self.b, self.b2, "remote-version-after-switch")
        with self.p.step("outage-continuity") as facts:
            self.p.select(self.a, self.a1)
            for key in ("switch", "new_tab", "input", "paint", "attention", "ack"):
                facts[key + "_delta_ms"] = cut[key + "_ms"] - (local | attention)[key + "_ms"]
            expected = Counter(self.initial_receipts)
            expected.update({self.a1: 2, self.b2: 1})
            require(self.p.receipts() == expected)
            for host, initial in ((self.a, after_a), (self.b, self.inventory_b)):
                require(host.identity_now(host.identity.session) == host.identity and host.inventory() == initial)
            require(process_start(self.p.gui.pid) == self.p.gui_start)
            require(sum(map(is_workspace_title, self.p.smoke.windows())) == 1)
        self.revision(self.a, self.a1, "local-version-after-switch")
