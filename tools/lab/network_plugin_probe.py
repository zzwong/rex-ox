#!/usr/bin/env -S python3 -I
"""Compare what a Rex server with network plugins sends at each pinned API revision.

Starts a lab server in a loopback-only network with two copies of one network
plugin: rex-net-lab, which the server listens through at lab://alpha, and
rex-net-beta, which only a dial starts. Each pin reads the same replies and
waits for the plugin events that the dial causes. r72 lists block actions in a
new form, so older replies are rewritten to it before they compare with newer
ones. See docs/lab.md, "Network plugin fixture".

    network_plugin_probe.py NAME --rex PATH --plugin PATH [--revisions 52,53,54,55] [--out FILE]

Each check prints one JSON line with PASS or FAIL. The command exits nonzero
if any check fails.
"""

import argparse
import contextlib
import hashlib
import json
import socket
import sys
import time
import urllib.parse
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import Lab  # noqa: E402
from lab import API_MAX_REVISION, API_MIN_REVISION, down, server_start  # noqa: E402
from terminal_link import ControlSocket  # noqa: E402

# The first revision whose peers see `network_plugins` and `network_plugins_changed`, as seen on 1.0.2-snapshot.3468.
NETWORK_PLUGINS_REVISION = 53
# The first revision that lists every block action in a method's `actions`, as seen on 1.1.0-snapshot.3811.
ACTION_LISTS_REVISION = 72
LISTEN = "lab://alpha"
DIAL_ONLY = "beta://gamma"
HOST_ID = "host:00000000-0000-4000-8000-00000000a1fa"
FORWARDED_FOR = "client:00000000-0000-4000-8000-00000000f0f0"
UPLOAD_REF = "upload:00000000-0000-4000-8000-0000000000{:02d}"
TIMEOUT = 15
EVENT_WAIT = 6


class Failed(Exception):
    pass


class Peer(ControlSocket):
    def __init__(self, path, revision, name):
        super().__init__(path, revision, name)
        self.events = []
        self.next_id = 0

    def accept_welcome(self, message):
        if message.get("type") != "welcome":
            raise Failed("Rex did not welcome the probe")
        self.welcome = message

    def call(self, method, payload=None, **envelope):
        self.next_id += 1
        request_id = str(self.next_id)
        deadline = time.monotonic() + TIMEOUT
        self.send_json({"type": "request", "id": request_id, "method": method, "payload": payload or {}, **envelope},
                       deadline)
        while True:
            message = self.message(deadline)
            if message.get("type") == "response" and message.get("id") == request_id:
                return message
            self.events.append(message)

    def result(self, method, payload=None):
        response = self.call(method, payload)
        if response.get("error"):
            raise Failed(f"{method} failed with {response['error'].get('code')}")
        return response.get("payload")

    def wait_events(self, seconds):
        """Collect events until the time is up. A timed-out socket can't read again, so this ends the peer."""
        deadline = time.monotonic() + seconds
        with contextlib.suppress(TimeoutError, OSError):
            while True:
                self.events.append(self.message(deadline))


def shape(value):
    """The keys and types of a JSON value, so values that differ per connection compare equal."""
    if isinstance(value, dict):
        return {key: shape(item) for key, item in sorted(value.items())}
    if isinstance(value, list):
        return [shape(item) for item in value]
    return type(value).__name__


def without(value, *path):
    if not isinstance(value, dict):
        return value
    head, *rest = path
    copy = dict(value)
    if rest:
        if head in copy:
            copy[head] = without(copy[head], *rest)
    else:
        copy.pop(head, None)
    return copy


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def align_method(name, method, older):
    """A block method with its actions as r72 lists them. Older pins keep a method's own action apart, in `action`."""
    actions = method.get("actions") or []
    if not older:
        # Older pins don't say which actions the command palette leaves out.
        actions = [without(action, "no_palette") for action in actions]
    elif "action" in method:
        own = {"name": name, **method["action"]}
        actions = actions if own in actions else [*actions, own]
        method = without(method, "action")
    return {**method, "actions": sorted(actions, key=digest)}


def align_creators(creators, older):
    """block_creator.list with actions in one form. Older pins repeat an action's title on the keys that run it."""
    rows = []
    for creator in creators["creators"]:
        api = dict(creator["api"])
        api["methods"] = {name: align_method(name, method, older) for name, method in api["methods"].items()}
        if older and "keys" in api:
            api["keys"] = [without(key, "title") for key in api["keys"]]
        rows.append({**creator, "api": api})
    return {**creators, "creators": rows}


def align_help(methods, creators):
    """help.all with each block method's actions replaced by whether block_creator.list has the same at this pin."""
    listed = {(creator["name"], name): method.get("actions")
              for creator in creators["creators"] for name, method in creator["api"]["methods"].items()}
    # Below r72 help.all leaves out the actions that are only in `action`, so its own lists can't match a newer pin's.
    types = [{**block, "methods": [
        {**method, "actions": method.get("actions") == listed.get((block["creator"], method["name"]))}
        for method in block["methods"]]} for block in methods["block_types"]]
    return {**methods, "block_types": types}


def action_lists(peer):
    """The two replies that list block actions, as sent and aligned so that they compare across r72."""
    creators, methods = peer.result("block_creator.list"), peer.result("help.all")
    older = peer.revision < ACTION_LISTS_REVISION
    return {"creators": shape(creators), "creators_aligned": digest(align_creators(creators, older)),
            "help": digest(methods), "help_aligned": digest(align_help(methods, creators))}


def compare(snapshots, pins, pin, key):
    """Whether a pin's reply matches the first pin's. Block actions must also match, as sent, on each side of r72."""
    got, base, near = snapshots[pin], pins[0], pins[0]
    if key in ("creators", "help"):
        near = next(p for p in pins if (p < ACTION_LISTS_REVISION) == (pin < ACTION_LISTS_REVISION))
    if got[key] != snapshots[near][key]:
        return False, f"differs from r{near}"
    if near == base:
        return True, f"same as r{base}"
    ok = got[f"{key}_aligned"] == snapshots[base][f"{key}_aligned"]
    return ok, f"{'same as' if ok else 'differs from'} r{base} with block actions in one form"


def redact(value):
    """Messages and links can name lab paths; keep only that they were there."""
    if isinstance(value, dict):
        return {key: "<text>" if key in ("error", "message", "auth_url") and isinstance(item, str) else redact(item)
                for key, item in value.items()}
    if isinstance(value, list):
        return [redact(item) for item in value]
    return value


def plugin_events(events):
    return [event["payload"]["payload"] for event in events
            if event.get("type") == "event" and event.get("payload", {}).get("type") == "network_plugins_changed"]


def net_dial(path, address, *, upgrade=True):
    query = urllib.parse.quote(address, safe="")
    request = f"GET /api/net/dial?address={query} HTTP/1.1\r\nHost: localhost\r\n"
    if upgrade:
        request += "Connection: Upgrade\r\nUpgrade: rex.bytes.v1\r\n"
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(TIMEOUT + 15)
        sock.connect(str(path))
        sock.sendall((request + "\r\n").encode())
        reply = b""
        while b"\r\n\r\n" not in reply and len(reply) < 65536:
            chunk = sock.recv(4096)
            if not chunk:
                break
            reply += chunk
        return parse_dial_reply(reply, sock)


def parse_dial_reply(reply, sock=None):
    head, _, body = reply.partition(b"\r\n\r\n")
    lines = head.decode("latin-1").split("\r\n")
    status = int(lines[0].split()[1])
    headers = {key.strip().lower(): value.strip() for key, _, value in (line.partition(":") for line in lines[1:])}
    length = int(headers.get("content-length", len(body)))
    while sock is not None and len(body) < length:
        chunk = sock.recv(length - len(body))
        if not chunk:
            break
        body += chunk
    try:
        code = json.loads(body[:length]).get("code")
    except (ValueError, AttributeError):
        code = None
    return {"status": status, "code": code}


def snapshot(peer, session, block):
    """The replies a pin compares. Volatile values are compared by shape only."""
    status = peer.result("server.status")
    bootstrap = peer.result("session.bootstrap", {"event_scope": "session", "attach_session_ids": []})
    peer.result("session.attach", {"session_id": session})
    upload = peer.call("com.superlogical.terminal.upload_begin", {
        "session_id": session, "block_id": block,
        "args": {"ref": UPLOAD_REF.format(peer.revision), "name": "note.txt", "size": 3},
    }, forwarded_for=FORWARDED_FOR)
    welcome = {key: peer.welcome.get(key) for key in ("api_revision", "api_server_revision", "api_min_revision")}
    return {
        "welcome": welcome,
        "welcome_shape": shape(without(peer.welcome, "api_revision")),
        "network_plugins": status.get("network_plugins"),
        "status": shape(without(status, "network_plugins")),
        "bootstrap_network_plugins": (bootstrap.get("server_status") or {}).get("network_plugins"),
        "bootstrap": shape(without(bootstrap, "server_status", "network_plugins")),
        "hosts": peer.result("hosts.list"),
        **action_lists(peer),
        "view": shape(peer.result("session.view", {"session_id": session})),
        "issued_tickets": [sorted(ticket) for ticket in upload.get("issued_tickets", [])],
        "upload_error": (upload.get("error") or {}).get("code"),
    }


def judge(pins, snapshots, events):
    verdicts = []
    newer = [pin for pin in pins if pin >= NETWORK_PLUGINS_REVISION]
    for pin in pins:
        got = snapshots[pin]
        visible = pin >= NETWORK_PLUGINS_REVISION
        listed = got["network_plugins"]
        expected = snapshots[newer[0]]["network_plugins"] if visible and newer else None
        ok = (listed == expected and any(p.get("addresses") == [LISTEN] for p in listed or [])) if visible \
            else listed is None
        verdicts.append((f"r{pin}/server.status network_plugins", ok, "listed" if listed else "absent"))
        ok = got["bootstrap_network_plugins"] == (listed if visible else None)
        verdicts.append((f"r{pin}/session.bootstrap network_plugins", ok, "same as server.status" if ok else "differs"))
        changes = plugin_events(events[pin])
        expected_changes = plugin_events(events[newer[0]]) if visible and newer else []
        ok = changes == expected_changes and (not visible or bool(changes))
        verdicts.append((f"r{pin}/network_plugins_changed", ok, f"{len(changes)} events"))
        ok = got["welcome"]["api_revision"] == pin
        verdicts.append((f"r{pin}/welcome", ok, f"selected r{got['welcome']['api_revision']}"))
        ok = got["upload_error"] is None and bool(got["issued_tickets"])
        verdicts.append((f"r{pin}/forwarded upload_begin", ok, f"{len(got['issued_tickets'])} issued tickets"))
        for key in ("welcome_shape", "status", "bootstrap", "hosts", "creators", "help", "view", "issued_tickets"):
            verdicts.append((f"r{pin}/{key}", *compare(snapshots, pins, pin, key)))
    return verdicts


def revisions(value):
    pins = sorted({int(part) for part in value.split(",")})
    if not pins or any(not API_MIN_REVISION <= pin <= API_MAX_REVISION for pin in pins):
        raise argparse.ArgumentTypeError(f"choose revisions from {API_MIN_REVISION} to {API_MAX_REVISION}")
    return pins


def wait_settled(path, revision):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        with Peer(path, revision, "network-plugin-probe-wait") as peer:
            listed = peer.result("server.status").get("network_plugins") or []
        if any(p.get("addresses") == [LISTEN] and p.get("state") not in (None, "starting") for p in listed):
            return listed
        time.sleep(0.5)
    raise Failed(f"{LISTEN} never left starting")


def run(lab, rex, plugin, pins, out):
    server_start(lab, rex, extra_listen=[LISTEN], net_plugins=[("lab", plugin), ("beta", plugin)])
    path = lab.sock
    top = max(pins[-1], NETWORK_PLUGINS_REVISION)
    wait_settled(path, top)
    with Peer(path, top, "network-plugin-probe-setup") as setup:
        setup.result("hosts.put", {"host": {"id": HOST_ID, "label": "lab-alpha", "endpoints": [LISTEN]}})
        created = setup.result("session.create", {"label": "plugin-probe", "initial_windows": [
            {"layout": {"block": {"flavor": "com.superlogical.terminal.shell", "options": {"command": ["/bin/sh"]}}}}]})
    session, block = created["session_id"], created["initial_windows"][0]["block_ids"][0]
    snapshots = {}
    for pin in pins:
        with Peer(path, pin, f"network-plugin-probe-r{pin}") as peer:
            snapshots[pin] = snapshot(peer, session, block)
    with contextlib.ExitStack() as stack:
        listeners = {}
        for pin in pins:
            listeners[pin] = stack.enter_context(Peer(path, pin, f"network-plugin-probe-events-r{pin}"))
            listeners[pin].result("session.attach_all", {"event_scope": "session"})
        dials = {"no upgrade": net_dial(path, LISTEN, upgrade=False), "listened": net_dial(path, LISTEN),
                 "dial only": net_dial(path, DIAL_ONLY), "not installed": net_dial(path, "zzz://delta"),
                 "no scheme": net_dial(path, "delta")}
        for peer in listeners.values():
            peer.wait_events(EVENT_WAIT)
        events = {pin: peer.events for pin, peer in listeners.items()}
    with Peer(path, top, "network-plugin-probe-after") as peer:
        after = peer.result("server.status").get("network_plugins")
    verdicts = judge(pins, snapshots, events)
    if out:
        out.write_text(json.dumps(redact({"revisions": pins, "snapshots": snapshots, "dials": dials, "after": after,
                                          "events": {pin: plugin_events(evs) for pin, evs in events.items()}}),
                                  indent=1) + "\n")
    return verdicts, dials, after


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("name", help="a new lab name")
    parser.add_argument("--rex", required=True, help="the lab Rex server binary")
    parser.add_argument("--plugin", required=True, help="a network plugin to install as rex-net-lab and rex-net-beta")
    parser.add_argument("--revisions", type=revisions, default=revisions("52,53,54,55"))
    parser.add_argument("--out", type=Path, help="a new file for the redacted transcript")
    args = parser.parse_args()
    lab = Lab(args.name)
    if lab.dir.exists():
        parser.error(f"lab {args.name} already exists; choose a new name")
    failed = True
    try:
        verdicts, dials, after = run(lab, args.rex, args.plugin, args.revisions, args.out)
        for check, ok, detail in verdicts:
            print(json.dumps({"check": check, "status": "PASS" if ok else "FAIL", "detail": detail}), flush=True)
        print(json.dumps({"check": "net/dial", "status": "INFO", "detail": dials}), flush=True)
        print(json.dumps({"check": "plugins after the dial", "status": "INFO",
                          "detail": [(p.get("network"), p.get("state")) for p in after or []]}), flush=True)
        failed = not all(ok for _, ok, _ in verdicts)
    except (Failed, OSError, ValueError, KeyError, TypeError) as error:
        print(json.dumps({"check": "probe", "status": "FAIL", "detail": str(error)}), flush=True)
    finally:
        failed = bool(down(lab)) or failed
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
