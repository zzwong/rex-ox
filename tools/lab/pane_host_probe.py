#!/usr/bin/env -S python3 -I
"""Measure pane host fields and host-list changes on two private Rex servers."""

import argparse
import contextlib
import hashlib
import io
import json
import os
import shutil
import signal
import subprocess
import sys
import time
from dataclasses import dataclass
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import Lab, prepare_private_directory  # noqa: E402
from lab import _down, _server_start  # noqa: E402
from ownership_probe import (  # noqa: E402
    ControlPeer, Interrupt, ProbeFailure, dedicated_server, identifier, require, single_block,
)
from terminal_link import TIMEOUT  # noqa: E402

# Bind the build label and setup pin to the verified executable rather than its filename.
BUILDS = {
    "302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f": ("1.0.1", 31, 30),
    "9786dd867fad749de2e70900508a49ff1fdc1235a7f58e95362a4231bf3d8d91": ("1.0.2-snapshot.3468", 55, 47),
    "c3aed652fedbb66a292985b7e36a5cacc9cb2525688687046015ccda0439c70f": ("1.1.0-preview.1", 57, 55),
    "807815ed5f26f3657737110d781d8c6bf7b6cf9deb7e94e3fe2e5cb1889ce34e": ("1.1.0-snapshot.3518", 57, 55),
    "8c3fb008752d76eaac2a841d5f1154bab4f2d7f4b33bfd299ff605c5c21759a9": ("1.1.0-preview.4", 69, 69),
    "c7accc3b4a13ba368c887e48937ad37052b9fae63ef89b9b505119df431d33fa": ("1.1.0-snapshot.3811", 73, 69),
    "3ab5f73853bee5d1d8c5005abfe9a950a56aacdb01a6d4d2ba6c20dee40ee9e2": ("1.1.0-snapshot.3842", 74, 73),
    "92a452f3e059402f12632b7c0b1862db677739b53d94057477045632588140dd": ("1.1.0-snapshot.3905", 75, 74),
    "e67bc432109e78af54937375d8805ece2192bc0fa42fb33fda34fc3732eb637d": ("1.1.0-snapshot.3927", 75, 66),
}
HOST_ID = "host:00000000-0000-4000-8000-00000000a1fa"
BETA, GAMMA = "Lab Beta", "Lab Gamma"
READERS = {"gui": "all", "tui-direct": None, "tui-picker": "session", "bootstrap-selected": "all"}
ERROR_CODES = {"bad_request", "block_not_found", "conflict", "forbidden", "internal_error", "not_found",
               "not_supported", "permission_denied", "session_not_found", "unauthorized", "unknown_method",
               "unsupported"}
EVENT_WAIT = 1


def verified_fixture(path, revision):
    rex = dedicated_server(Path(path))
    with rex.open("rb") as stream:
        build = BUILDS.get(hashlib.file_digest(stream, "sha256").hexdigest())
    require(build is not None, "Rex fixture does not match a recorded checksum")
    name, maximum, minimum = build
    require(minimum <= revision <= maximum, "reader pin is outside the fixture's probe matrix")
    return rex, name, maximum


class FixtureLab(Lab):
    server = None

    def env(self, **extra):
        env = {key: value for key, value in super().env().items()
               if not key.startswith("REX_") or key == "REX_RUNTIME_DIR"}
        env.update({key: str(value) for key, value in extra.items()})
        return env

    def spawn(self, role, *args, **kwargs):
        process = super().spawn(role, *args, **kwargs)
        if role == "server":
            self.server = process
        return process


@contextlib.contextmanager
def start_lab(lab, rex, interrupt):
    prepare_private_directory(lab.dir.parent)
    prepare_private_directory(lab.dir.parent / ".locks")
    with lab.try_lock_name() as locked:
        require(locked and not os.path.lexists(lab.dir), "choose a fresh lab name for both servers")
        require(len(os.fsencode(lab.sock)) < 108, "choose a shorter lab name or TMPDIR")
        lab.dir.mkdir(mode=0o700)
        try:
            with contextlib.redirect_stdout(io.StringIO()):
                _server_start(lab, str(rex))
            interrupt.check()
            yield lab
        finally:
            try:
                with contextlib.redirect_stdout(io.StringIO()):
                    clean = _down(lab) == 0
            finally:
                if lab.server is not None:
                    lab.server.wait(timeout=TIMEOUT)
            require(clean, "lab teardown found a remaining process; keep the lab for inspection")
            shutil.rmtree(lab.dir)


def field(obj, key):
    if key not in obj:
        return "absent"
    return {str: "string", bool: "boolean", int: "number", float: "number", list: "array",
            dict: "object", type(None): "null"}[type(obj[key])]


def nonblank(value):
    return isinstance(value, str) and bool(value.strip())


def watermark(obj, key="seq"):
    n = obj.get(key)
    return n if type(n) is int and 0 <= n < 2**64 else None


def reply_summary(reply):
    error = reply.get("error")
    code = error.get("code") if isinstance(error, dict) else None
    return {"seq": watermark(reply),
            "error": None if error is None else code if isinstance(code, str) and code in ERROR_CODES else "other"}


class Peer(ControlPeer):
    def __init__(self, lab, revision, role, interrupt):
        super().__init__(lab.sock, revision, role, expected_pid=lab.server.pid, check_interrupt=interrupt.check)
        self.name = "pane-host-probe-" + role
        self.app = role in READERS
        self.collect_events = self.app or role == "observer"

    def send_json(self, message, deadline):
        if self.app and message.get("type") == "hello":
            message["client"]["kind"] = "app"
        super().send_json(message, deadline)

    def accept_welcome(self, message):
        super().accept_welcome(message)
        self.maximum = watermark(message, "api_server_revision")

    def note_event(self, message):
        if not self.collect_events:
            return
        outer = message.get("payload") or {}
        data = outer.get("payload") or {}
        kind = outer.get("type")
        if kind == "hosts_changed":
            self.events.append((kind, watermark(message), None, data))
        elif kind == "session_event":
            event = data.get("event") or {}
            kind = event.get("type")
            if kind in ("block_created", "session_view_changed"):
                self.events.append((kind, watermark(message), data.get("session_id"), event.get("payload") or {}))
        require(len(self.events) <= 256, "too many queued pane host events")

    def rpc(self, method, **args):
        self.send_request(method, **args)
        return self.receive_response()

    def must(self, method, **args):
        reply = self.rpc(method, **args)
        code = reply_summary(reply)["error"]
        require(code is None, f"{method} rejected: {code}")
        return reply.get("payload")

    def take_events(self):
        events = list(self.events)
        self.events.clear()
        return events


def bootstrap(peer, scope, **selection):
    require(peer.next_request == 0, "bootstrap must be the first request")
    return peer.rpc("session.bootstrap", event_scope=scope, **selection)


def shell(label, slot, **placement):
    return {"block": {"flavor": "com.superlogical.terminal.shell", "label": label, **placement,
                      "options": {"command": ["/bin/sh", "-c", ': > "$HOME/.pane-host-$1"; exec /bin/sh -i',
                                              "pane-host", slot]}}}


def host_put(peer, beta, label):
    return peer.rpc("hosts.put", host={"id": HOST_ID, "label": label, "endpoints": [f"unix://{beta.sock}"]})


@dataclass
class PaneFixture:
    alpha: FixtureLab
    beta: FixtureLab
    setup: Peer
    session: str
    blocks: dict
    observer: Peer | None

    def add_split(self):
        created = self.setup.must("session.new_split", session_id=self.session, anchor_id=self.blocks["local"],
                                  direction="horizontal", side="after", focus=False,
                                  layout=shell("Remote shell", "remote", host=HOST_ID))
        self.blocks["remote"] = single_block(created)

    def verify_shells(self):
        markers = {self.alpha.home: {".pane-host-local"},
                   self.beta.home: {".pane-host-remote"} if "remote" in self.blocks else set()}
        deadline = time.monotonic() + TIMEOUT
        while True:
            seen = {home: {p.name for p in home.glob(".pane-host-*")} for home in markers}
            require(all(seen[home] <= expected for home, expected in markers.items()), "shell ran in the wrong lab")
            if seen == markers:
                return
            self.setup.check_interrupt()
            require(time.monotonic() < deadline, "a shell did not start in its expected lab")
            time.sleep(0.025)


@contextlib.contextmanager
def pane_fixture(name, rex_path, revision, interrupt, *, observe_creation=False):
    """Yield the live lab profiles, setup peer, session and block IDs for client checks."""
    rex, build, maximum = verified_fixture(rex_path, revision)
    alpha, beta = (FixtureLab(f"{name}-{suffix}") for suffix in ("a", "b"))
    with contextlib.ExitStack() as stack:
        for lab in (alpha, beta):
            stack.enter_context(start_lab(lab, rex, interrupt))
        setup = stack.enter_context(Peer(alpha, maximum, "setup", interrupt))
        with Peer(beta, maximum, "beta", interrupt) as remote:
            require(setup.maximum == remote.maximum == maximum, "unexpected server maximum in WELCOME")
        require(setup.must("session.list").get("sessions") == [], "the new lab was not empty")
        if maximum >= 48:
            reply = reply_summary(host_put(setup, beta, BETA))
            require(reply["error"] is None, f"hosts.put rejected: {reply['error']}")
            # Rex reaches a new record asynchronously; the put reply only confirms the edit.
            time.sleep(EVENT_WAIT)
        observer = None
        if observe_creation:
            observer = stack.enter_context(Peer(alpha, revision, "observer", interrupt))
            reply = reply_summary(bootstrap(observer, "all", attach_session_ids=[]))
            require(reply["error"] is None, f"observer bootstrap rejected: {reply['error']}")
        made = setup.must("session.create", label="Pane host lab",
                          initial_windows=[{"layout": shell("Local shell", "local")}])
        session = identifier(made["session_id"])
        setup.must("session.attach", session_id=session)
        fixture = PaneFixture(alpha, beta, setup, session, {"local": single_block(made["initial_windows"][0])}, observer)
        if maximum >= 48:
            fixture.add_split()
        fixture.verify_shells()
        yield fixture, build


def row_summary(row, listed_ids):
    host = row.get("host")
    return {"host": field(row, "host"), "matches_fixture_id": host == HOST_ID,
            "matches_list_id": (nonblank(host) and host in listed_ids) if listed_ids is not None else None}


def describe_rows(rows, blocks, ids):
    by_id = {identifier(row.get("block_id")): row for row in rows}
    require(len(by_id) == len(rows), "ambiguous pane IDs")
    return {"count": len(rows), "panes": {alias: row_summary(by_id[block], ids) if block in by_id else None
                                         for alias, block in blocks.items()}}


def describe_view(view, session, blocks, ids):
    require(view.get("session_id") == session, "view named the wrong session")
    revision = watermark(view, "revision")
    require(revision is not None, "view had no revision")
    layers = [layer for window in view["windows"] for layer in window["layers"]]
    rows = [row for layer in layers for row in layer["blocks"]]
    minimized = [row["block_id"] for layer in layers if layer.get("state") == "minimized" for row in layer["blocks"]]
    return {**describe_rows(rows, blocks, ids), "revision": revision,
            "minimized": [alias for alias, block in blocks.items() if block in minimized]}


def unpack_view(payload):
    return payload.get("view", payload)


def describe_list(reply, endpoint):
    body = reply.get("payload") or {}
    items = body.get("hosts")
    records = items if isinstance(items, list) else []
    record = [r for r in records if isinstance(r, dict) and r.get("id") == HOST_ID]
    out = {**reply_summary(reply), "hosts": field(body, "hosts"), "hash": field(body, "hash"),
           "hash_nonblank": nonblank(body.get("hash")), "count": len(records), "matching_records": len(record),
           "other_fields": len(body.keys() - {"hosts", "hash"}), "record": None}
    if len(record) == 1:
        r = record[0]
        out["record"] = {
            **{key: field(r, key) for key in ("id", "endpoints", "host_id", "updated_at")},
            "label": field(r, "label"), "synthetic_label": r.get("label") if r.get("label") in (BETA, GAMMA) else None,
            "endpoint_matches": r.get("endpoints") == [endpoint],
        }
    ids = {r["id"] for r in records if isinstance(r, dict) and nonblank(r.get("id"))}
    return out, ids if out["error"] is None and out["hosts"] in ("array", "null") else None


def view_summary(reply, fixture, ids):
    result = reply_summary(reply)
    return {**result, "view": describe_view(unpack_view(reply["payload"]), fixture.session, fixture.blocks, ids)
            if result["error"] is None else None}


def view_request(peer, fixture):
    return peer.rpc("session.view", session_id=fixture.session)


def inventory_matches(reply, field_name, session):
    rows = (reply or {}).get(field_name)
    return isinstance(rows, list) and len(rows) == 1 and rows[0].get("session_id") == session


def start_reader(peer, role, session):
    if role == "bootstrap-selected":
        initial = bootstrap(peer, READERS[role], preferred_session_id=session)
        body = initial.get("payload") or {}
        selected = body.get("selected_session") or {}
        return {**reply_summary(initial), "exact_session": (selected.get("session") or {}).get("session_id") == session}, selected.get("view")
    if role == "tui-direct":
        initial = peer.rpc("session.list")
        inventory = initial.get("payload")
    else:
        initial = bootstrap(peer, READERS[role], attach_session_ids=[])
        inventory = (initial.get("payload") or {}).get("attach_all")
    result = {**reply_summary(initial), "exact_session": inventory_matches(inventory, "sessions", session)}
    attach = peer.rpc("session.attach", session_id=session)
    result["attach"] = reply_summary(attach)
    return result, (attach.get("payload") or {}).get("view")


def initial_reads(peer, role, fixture, endpoint):
    session, blocks = fixture.session, fixture.blocks
    launch, embedded = start_reader(peer, role, session)
    view = view_request(peer, fixture)
    hosts, ids = describe_list(peer.rpc("hosts.list"), endpoint)
    listed = peer.rpc("session.list_blocks", session_id=session)
    listed_body = listed.get("payload") or {}
    described = {}
    for alias, block in blocks.items():
        reply = peer.rpc("session.describe_block", session_id=session, block_id=block)
        row = (reply.get("payload") or {}).get("block")
        described[alias] = {**reply_summary(reply), "pane": row_summary(row, ids)
                            if isinstance(row, dict) and row.get("block_id") == block else None}
    return {"launch": launch,
            "embedded_view": describe_view(embedded, session, blocks, ids) if embedded is not None else None,
            "session.view": view_summary(view, fixture, ids), "hosts.list": hosts,
            "session.list_blocks": {**reply_summary(listed),
                                    **describe_rows(listed_body.get("blocks") or [], blocks, ids),
                                    "truncated": listed_body.get("truncated") is True},
            "session.describe_block": described}


def event_summary(events, session, blocks, ids, list_hash):
    aliases = {value: key for key, value in blocks.items()}
    hosts, views, creates = [], [], []
    for kind, seq, sid, payload in events:
        if kind == "hosts_changed":
            hosts.append({"seq": seq, "hash": field(payload, "hash"),
                          "matches_list_hash": nonblank(list_hash) and payload.get("hash") == list_hash})
        elif sid == session and kind == "session_view_changed":
            views.append({"seq": seq, "revision": watermark(payload, "revision")})
        elif sid == session and kind == "block_created":
            alias = aliases.get(payload.get("block_id"))
            creates.append({"seq": seq, "pane": alias, **row_summary(payload, ids)})
    return {"hosts_changed": hosts, "session_view_changed": views, "block_created": creates}


def expected_rows(summary, expected, *, listed=True):
    return (summary is not None and summary["count"] == len(expected)
            and all(matches_field(summary["panes"][alias], field_type, listed=listed)
                    for alias, field_type in expected.items()))


def matches_field(row, field_type, *, listed=True):
    return (row is not None and row["host"] == field_type
            and (field_type != "string" or (row["matches_fixture_id"] and row["matches_list_id"] is listed)))


def usable_list(hosts, label):
    expected = int(label is not None)
    return (hosts["error"] is None and hosts["hosts"] == "array" and hosts["hash_nonblank"]
            and hosts["count"] == hosts["matching_records"] == expected
            and (not expected or (hosts["record"]["synthetic_label"] == label and hosts["record"]["endpoint_matches"])))


def launch_matches(launch):
    return launch["error"] is None and launch["exact_session"] and launch.get("attach", {}).get("error") is None


def initial_matches(report, expected, label):
    listed = report["session.list_blocks"]
    described = report["session.describe_block"]
    return (launch_matches(report["launch"])
            and expected_rows(report["embedded_view"], expected)
            and expected_rows(report["session.view"]["view"], expected)
            and not listed["truncated"] and listed["error"] is None and expected_rows(listed, expected)
            and all(matches_field(described[alias]["pane"], value) for alias, value in expected.items())
            and usable_list(report["hosts.list"], label))


def change_reads(peer, fixture, endpoint, previous):
    before = view_request(peer, fixture)
    reply = peer.rpc("hosts.list")
    after = view_request(peer, fixture)
    hosts, ids = describe_list(reply, endpoint)
    events = event_summary(peer.take_events(), fixture.session, fixture.blocks, ids, (reply.get("payload") or {}).get("hash"))
    before, after = view_summary(before, fixture, ids), view_summary(after, fixture, ids)
    return {"events": events, "previous_view_revision": previous, "before_list": before,
            "hosts.list": hosts, "after_list": after}


def check_creation(fixture, expected, endpoint, emit):
    peer = fixture.observer
    view_request(peer, fixture)
    _, ids = describe_list(peer.rpc("hosts.list"), endpoint)
    events = event_summary(peer.take_events(), fixture.session, fixture.blocks, ids, None)
    created = events["block_created"]
    if "remote" in expected:
        matches = (len(created) == 1 and created[0]["pane"] == "remote"
                   and matches_field(created[0], expected["remote"]))
    else:
        matches = not created
    emit("creation", reader="observer", selected_revision=peer.selected_revision, matches=matches, events=events)
    return matches


def check_minimized(fixture, revision, interrupt, expected, endpoint, emit):
    setup, session, blocks = fixture.setup, fixture.session, fixture.blocks
    floated = setup.must("session.float_block", session_id=session, block_id=blocks["remote"],
                         bounds=[0.1, 0.1, 0.6, 0.6])
    setup.must("session.set_layer_state", session_id=session, layer_id=identifier(floated["layer_id"]), state="minimized")
    ok = True
    for role in READERS:
        with Peer(fixture.alpha, revision, role, interrupt) as peer:
            launch, embedded = start_reader(peer, role, session)
            view = view_request(peer, fixture)
            _, ids = describe_list(peer.rpc("hosts.list"), endpoint)
            embedded = describe_view(embedded, session, blocks, ids) if embedded is not None else None
            fresh = view_summary(view, fixture, ids)
            matches = (launch_matches(launch) and all(expected_rows(v, expected) and v["minimized"] == ["remote"]
                                                      for v in (embedded, fresh["view"])))
            emit("minimized", reader=role, selected_revision=peer.selected_revision, launch=launch,
                 embedded_view=embedded, matches=matches, **{"session.view": fresh})
            ok &= matches
    setup.must("session.move_block", session_id=session, block_id=blocks["remote"], anchor_block_id=blocks["local"],
               direction="horizontal", side="after")
    return ok


def change_matches(report, expected, label):
    hosts, events = report["hosts.list"], report["events"]
    notices = events["hosts_changed"]
    previous = report["previous_view_revision"]
    advanced = [e for e in events["session_view_changed"]
                if e["revision"] is None or previous is None or e["revision"] > previous]
    if not usable_list(hosts, label) or len(notices) != 1 or advanced:
        return False
    notice = notices[0]
    if not notice["matches_list_hash"] or notice["seq"] is None or hosts["seq"] is None:
        return False
    if hosts["seq"] < notice["seq"]:
        return False
    return all(expected_rows(view, expected, listed=label is not None)
               and view["revision"] == report["previous_view_revision"]
               for view in (report["before_list"]["view"], report["after_list"]["view"]))


def check_changes(fixture, peers, endpoint, expected, emit):
    ok = True
    for phase in ("rename", "remove"):
        previous = {}
        for role, peer in peers.items():
            view = view_request(peer, fixture)
            previous[role] = (view_summary(view, fixture, None)["view"] or {}).get("revision")
            peer.take_events()
        reply = (host_put(fixture.setup, fixture.beta, GAMMA) if phase == "rename"
                 else fixture.setup.rpc("hosts.remove", id=HOST_ID))
        body = reply.get("payload") or {}
        result = {**reply_summary(reply), "hash": field(body, "hash")}
        if phase == "remove":
            result["removed"] = body.get("removed") if type(body.get("removed")) is bool else None
        matches = result["error"] is None and (phase == "rename" or result["removed"] is True)
        emit(phase + "-mutation", matches=matches, **result)
        ok &= matches
        # Give asynchronous notices one shared window without polling or timing out any reader.
        time.sleep(EVENT_WAIT)
        for role, peer in peers.items():
            changed = change_reads(peer, fixture, endpoint, previous[role])
            matches = change_matches(changed, expected, GAMMA if phase == "rename" else None)
            emit(phase, reader=role, matches=matches, **changed)
            ok &= matches
    return ok


def run(name, rex, revision, interrupt, emit):
    with pane_fixture(name, rex, revision, interrupt, observe_creation=True) as (fixture, build):
        remote = "remote" in fixture.blocks
        expected = {alias: "string" if alias == "remote" and revision >= 48 else "absent" for alias in fixture.blocks}
        endpoint = f"unix://{fixture.beta.sock}"
        emit("fixture", build=build, reader_revision=revision, setup_revision=fixture.setup.selected_revision,
             shell_count=len(fixture.blocks))
        ok = check_creation(fixture, expected, endpoint, emit)
        with contextlib.ExitStack() as stack:
            peers = {role: stack.enter_context(Peer(fixture.alpha, revision, role, interrupt)) for role in READERS}
            for role, peer in peers.items():
                reads = initial_reads(peer, role, fixture, endpoint)
                matches = initial_matches(reads, expected, BETA if remote else None)
                emit("initial", reader=role, selected_revision=peer.selected_revision, matches=matches, **reads)
                ok &= matches
            if remote:
                ok &= check_minimized(fixture, revision, interrupt, expected, endpoint, emit)
                ok &= check_changes(fixture, peers, endpoint, expected, emit)
        return ok


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", metavar="NAME", help="fresh lab name stem (creates NAME-a and NAME-b)")
    parser.add_argument("--rex", required=True, type=Path, help="dedicated verified Rex server fixture")
    parser.add_argument("--revision", required=True, type=int, help="exact reader revision in WELCOME")
    args = parser.parse_args(argv)
    interrupt = Interrupt()

    def emit(phase, **data):
        print(json.dumps({"phase": phase, **data}, sort_keys=True), flush=True)

    signals = {sig: signal.signal(sig, interrupt.request) for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)}
    try:
        passed = run(args.name, args.rex, args.revision, interrupt, emit)
        interrupt.check()
        emit("result", matches=passed, teardown="clean")
        return int(not passed)
    except (OSError, ValueError, TypeError, KeyError, AttributeError, IndexError, subprocess.SubprocessError, SystemExit) as error:
        # Raw replies, exceptions and server logs can carry local paths and identities.
        emit("failure", reason=str(error) if isinstance(error, ProbeFailure) else "lab or wire check failed")
        return 128 + interrupt.signum if interrupt.signum else 1
    finally:
        for sig, handler in signals.items():
            signal.signal(sig, handler)


if __name__ == "__main__":
    sys.exit(main())
