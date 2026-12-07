"""Measure repeated handoffs with the same two servers and terminal fixtures."""

import json
import math
import time
from collections import Counter
from pathlib import Path

from core import is_workspace_title
from lost_reply import one_added
from multi_host import SOAK_SECONDS, Target, require, row_id
from multi_host_outage import CONTROL, Outage, ms
from retention_soak import RelayConnections, TRANSFER_STAGING_PREFIX, proc_sample, process_start
from terminal_bench import child_exit
from terminal_workload import marker

SETTLE_SECONDS = 1
IDLE_SECONDS = 30
KINDS = ("control", "data", "other")
MEMORY = ("Rss", "Pss", "Anonymous")
ROLES = {
    "rex-gui": "workspace",
    "rex-gui-sidebar": "observer",
    "rex-gui-tailscale": "local_background",
}
STATES = {"connected": "connected", "lost": "reserved", "disconnected": "reserved"}
TITLE = ("tab-title", "remote", 0)
SOAK_TITLE = "q920-soak-tab"


class RelayLifetime:
    """Track live IDs per process, and account separately for exits without close records."""

    def __init__(self, path, offset):
        self.segment = RelayConnections(path)
        self.segment.offset = offset
        self.retired = Counter()
        self.prior_opened = Counter()
        self.prior_closed = Counter()
        self.incarnation = 1

    def restart(self, offset):
        # The caller has reaped the old relay. Only then are unlogged closes known.
        self.retired.update(self.segment.read().values())
        self.prior_opened.update(self.segment.opened)
        self.prior_closed.update(self.segment.closed)
        path = self.segment.path
        require(offset == path.stat().st_size, "soak-resources")
        self.segment = RelayConnections(path)
        self.segment.offset = offset
        self.incarnation += 1

    def sample(self):
        live = Counter(self.segment.read().values())
        opened = self.prior_opened + self.segment.opened
        closed = self.prior_closed + self.segment.closed
        require(all(opened[k] == closed[k] + self.retired[k] + live[k] for k in KINDS), "soak-resources")
        return {k: {"opened": opened[k], "closed": closed[k], "retired": self.retired[k], "live": live[k]}
                for k in KINDS}


def client_counts(rows, session):
    counts = {role: {state: {"clients": 0, "anchor": 0} for state in ("connected", "reserved")}
              for role in (*ROLES.values(), "other")}
    for client in rows:
        name = client["info"]["name"]
        # client list can include its own short-lived measuring connection.
        if name == "rex" and client["info"].get("kind") == "cli":
            continue
        state = client.get("connection_state")
        sessions = client.get("session_ids") or []
        require(state in STATES, "soak-resources")
        require(not (set(sessions) - {session}), "soak-topology")
        group = counts[ROLES.get(name, "other")][STATES[state]]
        group["clients"] += 1
        group["anchor"] += int(session in sessions)
    return counts


def resource_counts(pid, roots):
    raw = proc_sample(pid)
    require(all(metric in raw["memory_kib"] for metric in MEMORY), "soak-resources")
    return {
        **{name: raw[name] for name in ("fd_count", "socket_fd_count", "thread_count")},
        "memory_kib": {name: raw["memory_kib"][name] for name in MEMORY},
        "staging_files": sum(p.is_file() for root in roots for p in root.rglob(TRANSFER_STAGING_PREFIX + "*")),
    }


def anchoring(clients):
    return clients["workspace"]["connected"]["anchor"]


def passive_ready(a_selected, clients, data):
    require(a_selected and not anchoring(clients), "wrong-target")
    return data == 0 and clients["observer"]["connected"]["clients"] > 0


def distribution(values):
    ordered = sorted(values)
    if not ordered:
        return {"samples": 0}
    return {"samples": len(ordered), "p50": ordered[math.ceil(len(ordered) * .50) - 1],
            "p95": ordered[math.ceil(len(ordered) * .95) - 1], "max": ordered[-1]}


def numeric_leaves(row, prefix=""):
    for key, value in row.items():
        name = f"{prefix}.{key}" if prefix else key
        if isinstance(value, dict):
            yield from numeric_leaves(value, name)
        elif type(value) is int:
            yield name, value


def ranges(checkpoints):
    rows = [dict(numeric_leaves(row["resources"])) for row in checkpoints]
    result = {}
    for key in rows[0]:
        values = [row[key] for row in rows]
        result[key] = {"min": min(values), "max": max(values), "last_minus_first": values[-1] - values[0]}
    return result


class Soak(Outage):
    def __init__(self, pair, original):
        super().__init__(pair)
        self.original = original
        self.relay = RelayLifetime(pair.audit, pair.audit_offset)
        self.server_starts = {host.role: self.server_start(host) for host in (self.a, self.b)}
        self.expected_receipts = pair.receipts()
        self.samples = []

    @staticmethod
    def server_start(host):
        child = host.lab.children["server"]
        require(child_exit(child) is None, "soak-topology")
        return child.pid, process_start(child.pid)

    def counts(self, host):
        return client_counts(self.clients(host), host.identity.session)

    def remote_attached(self):
        relay = self.active_relay()
        if relay is None:
            return False
        (control,) = relay.connections("control")
        return relay.clients.get(control) == "other" and (control, "session.attach") in relay.requests

    def passive_ready(self):
        relay = self.relay.sample()
        return passive_ready(self.pane(self.a1) and not self.pane(self.b2), self.counts(self.b), relay["data"]["live"])

    def check_fixtures(self):
        for fixture in self.p.fixtures.values():
            fixture.paint(None)
        self.wait(lambda: all(f.receipt()["sequence"] == f.sequence for f in self.p.fixtures.values()))
        require(self.p.receipts() == self.expected_receipts, "soak-topology")

    def checkpoint(self, phase, number, kind=None, timings=None):
        settling = IDLE_SECONDS if phase == "soak-idle" else SETTLE_SECONDS
        facts = {"cycle_kind": kind} if kind else {}
        with self.p.step(phase, seconds=settling + 12, cycle=number, **facts):
            time.sleep(settling)
            self.p.shown(self.a, self.a1)
            self.wait(self.passive_ready)
            hosts = {}
            for host in (self.a, self.b):
                require(self.server_start(host) == self.server_starts[host.role]
                        and host.identity_now(host.identity.session) == host.identity
                        and host.inventory() == self.original[host.role], "soak-topology")
                hosts[host.role] = self.counts(host)
            require(anchoring(hosts["A"]) == 1 and anchoring(hosts["B"]) == 0, "soak-topology")
            self.check_fixtures()
            require(child_exit(self.p.gui) is None and process_start(self.p.gui.pid) == self.p.gui_start,
                    "soak-topology")
            require(sum(map(is_workspace_title, self.p.smoke.windows())) == 1,
                    "soak-topology")
            usage = resource_counts(self.p.gui.pid, (self.a.lab.dir, self.b.lab.dir))
            require(usage["socket_fd_count"] > 0, "soak-resources")
            relay = self.relay.sample()
            require(relay["data"]["live"] == 0 and relay["control"]["live"] > 0, "soak-topology")
            row = {
                "phase": phase, "cycle": number, "elapsed_ms": ms(self.started),
                "resources": {**usage, "clients": hosts, "relay": relay,
                              "relay_incarnation": self.relay.incarnation,
                              # The A view has one attached workspace and one visible pane.
                              "a_visible_streams_inferred": 1,
                              "ssh": "n/a"},
            }
            if timings is not None:
                row.update(cycle_kind=kind, timings_ms=timings)
            print(json.dumps(row, sort_keys=True), file=self.checkpoints, flush=True)
            return row

    def close_tab(self, target):
        a = self.a
        self.p.smoke.hover(self.p.wait_bound(self.p.tab_row(a, target)))
        self.p.smoke.click_close(row_id(a.lab, False, "close", f"{target.identity.session}:{target.window}"))

    def exercise_local(self, recovering, facts):
        a, b = self.a, self.b
        start = time.monotonic_ns()
        self.p.select(a, self.a1)
        facts["switch_ms"] = ms(start)
        start = time.monotonic_ns()
        self.p.click("toolbar-new-tab")
        before = self.original["A"]

        def changed():
            tabs = a.inventory()
            return tabs if tabs != before else None

        window, block = one_added(before, self.wait(changed))
        temporary = Target(a.identity, window, block)
        self.p.shown(a, temporary)
        facts["new_tab_ms"] = ms(start)
        self.p.select(a, self.a1)
        facts["input_ms"], facts["paint_ms"] = self.key(a, self.a1)
        self.expected_receipts[self.a1] += 1
        self.close_tab(temporary)
        self.wait(lambda: a.inventory() == before)
        require(b.inventory() == self.original["B"], "soak-topology")
        if recovering:
            require(not b.lab.relay_sock.exists() and not b.lab.running("relay"), "soak-topology")

    def observer_refresh(self, recovering, old):
        b, a = self.b, self.a
        self.p.shown(a, self.a1)
        require(self.ui_rows().get(TITLE) == old, "stale-tab")
        # The trace groups all unrecognized titles as "other".
        label, want = (SOAK_TITLE, "soak-probe") if old == "control-probe" else (CONTROL, "control-probe")
        if not recovering:
            self.wait(self.passive_ready)
            before = self.audit()
            start = time.monotonic_ns()
            self.label(self.b1, label)
        else:
            self.label(self.b1, label)
            require(self.ui_rows().get(TITLE) == old, "stale-tab")
            self.relay.restart(self.p.audit.stat().st_size)
            self.p.relay_start()
            before = None
            start = self.wait(lambda: self.audit().listening_at)

        def refreshed():
            rows = self.ui_rows()
            require(self.pane(self.a1) and not self.pane(self.b2), "wrong-target")
            return rows.get(TITLE) == want and self.note("remote") == "online" and self.passive_ready()

        self.wait(refreshed)
        audit = self.audit()
        if recovering:
            require(audit.observers_ready(), "wrong-target")
        else:
            relevant = before.live.keys() | (audit.opened.keys() - before.opened.keys())
            require(audit.accepted_at.keys() == audit.opened.keys()
                    and all(audit.opened[c] == "control" and audit.clients.get(c) == "sidebar" for c in relevant),
                    "wrong-target")
        matches = [at for at, key, value in self.ui.changes if key == TITLE and value == want and at >= start]
        require(matches, "stale-tab")
        return start, ms(start, matches[0])

    def cycle(self, number, kind):
        info = {"cycle": number, "cycle_kind": kind}
        recovering = kind == "recovery"
        with self.p.step("soak-ready", seconds=15, **info):
            self.p.select(self.b, self.b2)
            self.wait(self.remote_attached)
            old = self.ui_rows().get(TITLE)
            require(old in ("other", "control-probe", "soak-probe"), "stale-tab")
        if recovering:
            with self.p.step("soak-cut", seconds=10, **info):
                self.stop_relay()
                self.wait(lambda: self.note("remote", active=True) == "reconnecting")
        with self.p.step("soak-local", seconds=10, **info) as facts:
            self.exercise_local(recovering, facts)
            timings = {"a_key_to_paint": facts["paint_ms"], "a_key_to_pty": facts["input_ms"],
                       "a_switch": facts["switch_ms"], "a_new_tab": facts["new_tab_ms"]}
        with self.p.step("soak-observer", seconds=65, **info) as facts:
            observed_from, timings["b_observer"] = self.observer_refresh(recovering, old)
            facts["metadata_ms"] = timings["b_observer"]
            if recovering:
                timings["b_path_outage"] = facts["outage_ms"] = ms(self.cut_at, observed_from)
        with self.p.step("soak-return", seconds=15, **info) as facts:
            token, _, _ = self.emit(self.b, self.b2, paint=True)
            self.captured(self.b, self.b2, token)
            require(self.passive_ready(), "wrong-target")
            start = time.monotonic_ns()
            require(not self.p.events.painted_after([token], 0), "wrong-target")
            self.p.select(self.b, self.b2)
            painted = self.paint(self.b, self.b2, token, start)
            timings["b_select_to_paint"] = facts["paint_ms"] = ms(start, painted)
            if recovering:
                timings["b_restore_to_paint"] = ms(observed_from, painted)
            self.wait(self.remote_attached)
            self.p.select(self.a, self.a1)
        return self.checkpoint("soak-settled", number, kind, timings)

    def summary(self, baseline, idle, cycle_loop_ms):
        timings = {}
        for kind in ("recovery", "healthy"):
            series = [row["timings_ms"] for row in self.samples if row["cycle_kind"] == kind]
            timings[kind] = {name: distribution([sample[name] for sample in series])
                             for name in series[0]} if series else {}
        return {
            "backend": self.p.args.backend, "revisions": list(self.p.args.expect_revisions),
            "cycles": len(self.samples), "cycle_loop_ms": cycle_loop_ms, "elapsed_ms": idle["elapsed_ms"],
            "baseline": baseline, "idle": idle, "latency_ms": timings,
            "settled_ranges": ranges(self.samples),
        }

    def run(self):
        with self.p.step("soak-ready"):
            if self.p.args.case == "all" and self.p.args.backend == "gnome":
                # Handoff leaves a paste fixture owned by the private shell.
                self.p.smoke.display.set_clipboard_text("")
            self.p.select(self.b, self.b2)
            self.p.paint(self.b, self.b2)
            self.order(self.b)
            self.wait(self.remote_attached)
        self.revision(self.b, self.b2, "remote-version")
        with self.p.step("soak-ready"):
            self.p.select(self.a, self.a1)
            self.p.paint(self.a, self.a1)
        self.revision(self.a, self.a1, "local-version")
        # In a combined run, retain the tabs created by earlier cases and use
        # that fixed topology for every soak checkpoint.
        with self.p.step("soak-ready"):
            for host in (self.a, self.b):
                current = host.inventory()
                require(all(current.get(tab) == panes for tab, panes in self.original[host.role].items()),
                        "soak-topology")
                self.original[host.role] = current
        out = Path(self.p.report.file.name).parent
        self.started = time.monotonic_ns()
        with (out / "soak-checkpoints.jsonl").open("x") as self.checkpoints:
            baseline = self.checkpoint("soak-baseline", 0)
            args = self.p.args
            start = time.monotonic_ns()
            seconds = args.seconds or SOAK_SECONDS
            while True:
                number = len(self.samples) + 1
                kind = "healthy" if args.no_fault or number % 2 == 0 else "recovery"
                self.samples.append(self.cycle(number, kind))
                if number == args.cycles or (args.cycles is None and ms(start) >= seconds * 1000):
                    break
            cycle_loop_ms = ms(start)
            self.revision(self.a, self.a1, "local-version-after-switch")
            idle = self.checkpoint("soak-idle", number)
        with (out / "soak-summary.json").open("x") as stream:
            print(json.dumps(self.summary(baseline, idle, cycle_loop_ms), indent=2, sort_keys=True), file=stream)
