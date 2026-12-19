#!/usr/bin/env -S python3 -I
"""Compare what a Rex server under a device policy sends at each pinned API revision.

Starts a lab server in a loopback-only network under a synthetic device policy,
with an anonymous TCP listener that only the sandbox can reach. Each pin reads
the same replies and asks for a data ticket on behalf of another client. Then
the policy turns off anonymous listeners and network plugins, and each pin
reads the replies again once the server has closed the TCP listener. See
docs/lab.md, "Device policy fixture".

    device_policy_probe.py NAME --rex PATH [--revisions 55,56,57] [--out FILE]

Each check prints one JSON line with PASS or FAIL. The command exits nonzero
if any check fails.
"""

import argparse
import contextlib
import hashlib
import json
import os
import sys
import time
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import Lab  # noqa: E402
from lab import DEVICE_POLICY_DIR, DEVICE_POLICY_FILE, down, server_start  # noqa: E402
from network_plugin_probe import FORWARDED_FOR, Failed, Peer, redact, revisions, shape, without  # noqa: E402

# As seen on 1.1.0-preview.1 and 1.1.0-snapshot.3518.
POLICY_RULE_REVISION = 57
LISTEN = "http://127.0.0.1:0"
START_POLICY = {"version": 1, "managed_by": "Lab Alpha"}
LATER_POLICY = {**START_POLICY, "allow_anonymous": False, "allow_network_plugins": False}
# The server reads the policy about once a minute and acts after a second read that agrees.
APPLY_WAIT = 150
EVENT_SETTLE = 3


def write_policy(path, policy):
    staged = path.with_name(path.name + ".new")
    staged.write_text(json.dumps(policy, indent=1) + "\n")
    staged.chmod(0o644)
    os.replace(staged, path)


def tcp_listeners(status):
    return [entry for entry in status.get("listeners") or [] if entry.get("transport") == "tcp"]


def ticket(peer, session, block, **envelope):
    response = peer.call("data.connect", {"session_id": session, "block_id": block, "data_ref_id": "terminal",
                                          "subprotocol": "rex.data.terminal.v1"}, **envelope)
    return {"error": (response.get("error") or {}).get("code"),
            "issued_tickets": [sorted(entry) for entry in response.get("issued_tickets") or []]}


def snapshot(peer, session, block):
    """The replies a pin compares. Volatile values are compared by shape only."""
    status = peer.result("server.status")
    bootstrap = peer.result("session.bootstrap", {"event_scope": "session", "attach_session_ids": []})
    peer.result("session.attach", {"session_id": session})
    policy = status.get("device_policy") or {}
    welcome = {key: peer.welcome.get(key) for key in ("api_revision", "api_server_revision", "api_min_revision")}
    return {
        "welcome": welcome,
        "features": peer.welcome.get("features"),
        "welcome_shape": shape(without(peer.welcome, "api_revision")),
        "rule": policy.get("network_plugins"),
        "device_policy": without(policy, "network_plugins"),
        "bootstrap_policy": ((bootstrap.get("server_status") or {}).get("device_policy")),
        "listeners": [entry.get("transport") for entry in status.get("listeners") or []],
        "status": shape(without(status, "device_policy")),
        "bootstrap": shape(without(bootstrap, "server_status", "device_policy")),
        "hosts": peer.result("hosts.list"),
        "creators": shape(peer.result("block_creator.list")),
        "help": hashlib.sha256(json.dumps(peer.result("help.all"), sort_keys=True).encode()).hexdigest(),
        "view": shape(peer.result("session.view", {"session_id": session})),
        "ticket": ticket(peer, session, block),
        "forwarded_ticket": ticket(peer, session, block, forwarded_for=FORWARDED_FOR),
    }


def event_types(events):
    return sorted({event.get("payload", {}).get("type") for event in events if event.get("type") == "event"}
                  - {"process_changed"})


def judge(pins, before, after, events):
    base = pins[0]
    verdicts = []
    for pin in pins:
        ruled = pin >= POLICY_RULE_REVISION
        for phase, got, allowed in (("start", before[pin], True), ("later", after[pin], False)):
            rule = got["rule"]
            if ruled:
                ok = rule is not None and rule.get("allowed") is allowed and \
                    (allowed or rule.get("key") == "allow_network_plugins")
            else:
                ok = rule is None
            verdicts.append((f"r{pin}/{phase} device_policy.network_plugins", ok, json.dumps(rule)))
            policy = got["bootstrap_policy"] or {}
            ok = without(policy, "network_plugins") == got["device_policy"] and policy.get("network_plugins") == rule
            verdicts.append((f"r{pin}/{phase} session.bootstrap device_policy", ok,
                             "same as server.status" if ok else "differs"))
            for key in ("device_policy", "listeners", "status", "bootstrap", "hosts", "creators", "help", "view",
                        "welcome_shape", "features", "ticket"):
                ok = got[key] == (before if phase == "start" else after)[base][key]
                verdicts.append((f"r{pin}/{phase} {key}", ok, f"same as r{base}" if ok else f"differs from r{base}"))
            ok = got["welcome"]["api_revision"] == pin
            verdicts.append((f"r{pin}/{phase} welcome", ok, f"selected r{got['welcome']['api_revision']}"))
        anonymous = after[pin]["device_policy"].get("anonymous") or {}
        ok = anonymous.get("allowed") is False and anonymous.get("key") == "allow_anonymous"
        verdicts.append((f"r{pin}/later anonymous rule", ok, json.dumps(anonymous)))
        ok = "tcp" in before[pin]["listeners"] and after[pin]["listeners"] == [
            kind for kind in before[pin]["listeners"] if kind != "tcp"]
        verdicts.append((f"r{pin}/tcp listener closed", ok, f"{before[pin]['listeners']} then {after[pin]['listeners']}"))
        ok = not after[pin]["device_policy"].get("restart_required") and not after[pin]["device_policy"].get("disabled")
        verdicts.append((f"r{pin}/later restart_required and disabled", ok, "empty" if ok else "listed"))
        # These builds list the ticket at every pin, though the server's notes date the list from r56.
        forwarded = before[pin]["forwarded_ticket"]
        ok = forwarded["error"] is None and bool(forwarded["issued_tickets"]) and \
            forwarded == before[base]["forwarded_ticket"]
        verdicts.append((f"r{pin}/forwarded data.connect", ok, f"{len(forwarded['issued_tickets'])} issued tickets"))
        own = before[pin]["ticket"]
        ok = own["error"] is None and not own["issued_tickets"]
        verdicts.append((f"r{pin}/data.connect", ok, f"{len(own['issued_tickets'])} issued tickets"))
        ok = events[pin] == events[base]
        verdicts.append((f"r{pin}/events during the policy change", ok, json.dumps(events[pin])))
    return verdicts


def wait_applied(path, revision):
    deadline = time.monotonic() + APPLY_WAIT
    while time.monotonic() < deadline:
        with Peer(path, revision, "device-policy-probe-wait") as peer:
            status = peer.result("server.status")
        if not tcp_listeners(status):
            return
        time.sleep(2)
    raise Failed(f"the server still listens on {LISTEN} after {APPLY_WAIT} s")


def run(lab, rex, pins, out):
    lab.make()
    fixture = lab.dir / "device-policy-start.jsonc"
    write_policy(fixture, START_POLICY)
    server_start(lab, rex, extra_listen=[LISTEN], allow_anonymous=True, device_policy=fixture)
    path = lab.sock
    top = pins[-1]
    with Peer(path, top, "device-policy-probe-setup") as setup:
        if not tcp_listeners(setup.result("server.status")):
            raise Failed(f"the server did not listen on {LISTEN}")
        created = setup.result("session.create", {"label": "policy-probe", "initial_windows": [
            {"layout": {"block": {"flavor": "com.superlogical.terminal.shell", "options": {"command": ["/bin/sh"]}}}}]})
    session, block = created["session_id"], created["initial_windows"][0]["block_ids"][0]
    before, after = {}, {}
    for pin in pins:
        with Peer(path, pin, f"device-policy-probe-r{pin}") as peer:
            before[pin] = snapshot(peer, session, block)
    with contextlib.ExitStack() as stack:
        listeners = {}
        for pin in pins:
            listeners[pin] = stack.enter_context(Peer(path, pin, f"device-policy-probe-events-r{pin}"))
            listeners[pin].result("session.attach_all", {"event_scope": "session"})
        write_policy(lab.dir / DEVICE_POLICY_DIR / DEVICE_POLICY_FILE, LATER_POLICY)
        wait_applied(path, top)
        for peer in listeners.values():
            peer.wait_events(EVENT_SETTLE)
        events = {pin: event_types(peer.events) for pin, peer in listeners.items()}
    for pin in pins:
        with Peer(path, pin, f"device-policy-probe-later-r{pin}") as peer:
            after[pin] = snapshot(peer, session, block)
    verdicts = judge(pins, before, after, events)
    if out:
        out.write_text(json.dumps(redact({"revisions": pins, "start": before, "later": after, "events": events}),
                                  indent=1) + "\n")
    return verdicts


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("name", help="a new lab name")
    parser.add_argument("--rex", required=True, help="the lab Rex server binary")
    parser.add_argument("--revisions", type=revisions, default=revisions("55,56,57"))
    parser.add_argument("--out", type=Path, help="a new file for the redacted transcript")
    args = parser.parse_args()
    lab = Lab(args.name)
    if lab.dir.exists():
        parser.error(f"lab {args.name} already exists; choose a new name")
    failed = True
    try:
        verdicts = run(lab, args.rex, args.revisions, args.out)
        for check, ok, detail in verdicts:
            print(json.dumps({"check": check, "status": "PASS" if ok else "FAIL", "detail": detail}), flush=True)
        failed = not all(ok for _, ok, _ in verdicts)
    except (Failed, OSError, ValueError, KeyError, TypeError) as error:
        print(json.dumps({"check": "probe", "status": "FAIL", "detail": str(error)}), flush=True)
    finally:
        failed = bool(down(lab)) or failed
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
