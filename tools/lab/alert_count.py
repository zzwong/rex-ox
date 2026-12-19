#!/usr/bin/env -S python3 -I
"""Count the desktop alerts that one event in a shared session causes.

Starts a lab with a private session bus, a stand-in notification daemon (on
Xvfb) or headless GNOME's own, and a recorder that logs every Notify call,
portal notification, launcher badge update and sound command. It then raises
events in one or two rex-gui processes and prints how many of each the event
caused. See docs/lab.md, "Count desktop alerts".

    alert_count.py NAME --rex PATH --gui PATH [--backend x11|gnome] [--network-plugin PATH] SCENARIO...

Each scenario ends with a line `RESULT scenario outcome notifications=N ...`.
The command exits nonzero if a scenario's count differs from what it expects.
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import Lab, is_workspace_title
from lab import _server_start, backend, display_env, down, gui_start, rex_cli, rex_command, server_start, x11_start
from network_plugin_probe import DIAL_ONLY, LISTEN, net_dial

SYSTEM_PYTHON = "/usr/bin/python3"
SESSION = "alerts"
OSC = "\\033]7501;state={state}\\033\\\\"


class Failed(Exception):
    pass


def until(what, fn, timeout=10.0, step=0.05):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if value := fn():
            return value
        time.sleep(step)
    raise Failed(f"timed out waiting for {what}")


class Counts:
    """What the recorder saw between two marks."""

    def __init__(self, records, sounds):
        self.records = records
        self.sounds = sounds

    @property
    def notifications(self):
        return [r for r in self.records if r["kind"] in ("notify", "portal")]

    @property
    def badges(self):
        return [r for r in self.records if r["kind"] == "badge"]

    def summary(self):
        senders = {r["sender"] for r in self.notifications}
        return (f"notifications={len(self.notifications)} sounds={len(self.sounds)} badge_updates={len(self.badges)} "
                f"senders={len(senders)}")


class Bench:
    def __init__(self, args):
        self.args = args
        self.lab = Lab(args.name)
        self.log = self.lab.dir / "alerts.jsonl"
        self.sound_log = self.lab.dir / "sounds.log"
        self.control = self.lab.dir / "alerts.control"
        self.shims = self.lab.dir / "shims"
        self.processes = {}
        self.failures = []
        self.wayland = args.backend == "gnome"

    # Setup and teardown -------------------------------------------------

    def start(self):
        lab = self.lab
        lab.make()
        (lab.dir / "init.lua").write_text("-- alert count lab\n")
        plugins = [("lab", self.args.network_plugin), ("beta", self.args.network_plugin)] if self.args.network_plugin else []
        server_start(lab, self.args.rex, restore=True, extra_listen=[LISTEN] if plugins else [], net_plugins=plugins)
        self.shims.mkdir(exist_ok=True)
        for name in ("canberra-gtk-play", "pw-play"):
            shim = self.shims / name
            shim.write_text(f'#!/bin/sh\nprintf \'%s %s %s\\n\' "$(/usr/bin/date +%s.%N)" "{name}" "$*" >> {self.sound_log}\n')
            shim.chmod(0o755)
        self.sound_log.touch()
        for path in (self.log, self.control):
            path.touch()
        if self.wayland:
            from gnome import Gnome
            Gnome(lab).start("1400x900", private_system_bus=True)
        else:
            x11_start(lab, self.args.display, "1400x900")
            address = lab.dir / "logs" / "dbus-address"
            with address.open("wb") as out:
                lab.spawn("dbus", ["dbus-daemon", "--session", "--nofork", "--print-address=1",
                                   f"--address=unix:path={lab.run}/bus"], lab.env(), stdout=out)
            bus = until("the private bus", lambda: address.read_text().strip())
            with lab.edit_state() as state:
                state["dbus"] = bus
        bus = lab.load()["dbus"]
        argv = [SYSTEM_PYTHON, "-I", "-B", str(Path(__file__).with_name("alert_bus.py")), "--log", str(self.log),
                "--control", str(self.control)]
        if not self.wayland:
            argv.append("--serve")
        lab.spawn("alerts", argv, lab.env(DBUS_SESSION_BUS_ADDRESS=bus, XDG_RUNTIME_DIR=lab.run))
        until("the recorder", lambda: "READY" in (lab.dir / "logs" / "alerts.log").read_text(), 15)
        self.rex(["new", SESSION, "-c", str(lab.home)])

    def stop(self):
        for role in ("alerts", "server-b"):
            self.lab.stop(role)

    def rex(self, args, check=True, host="A"):
        argv = rex_command(self.lab, args)
        argv[2] = self.endpoint(host)
        result = subprocess.run(argv, env=self.lab.env(), capture_output=True, text=True,
                                timeout=30)
        if check and result.returncode:
            raise Failed(f"rex {' '.join(args)}: {result.stderr.strip()}")
        return result.stdout

    # Clients ------------------------------------------------------------

    def launch(self, role, settings=None, host="A"):
        """Start one rex-gui process on the shared session and name its role."""
        lab = self.lab
        merged = {"toolbar_layout": "left", "show_system_notifications": True, **(settings or {})}
        gui_start(lab, self.args.gui, SESSION, False, json.dumps(merged), False, "off", False,
                  x11_session_bus=not self.wayland, gui_path=self.shims, api_revision=self.args.api_revision,
                  server=self.endpoint(host))
        # gui_start records every process as `gui`; keep each under its own role.
        with lab.edit_state() as state:
            state["procs"][role] = state["procs"].pop("gui")
        self.processes[role] = state["procs"][role]["pid"]
        return self.processes[role]

    def windows(self, pid=None):
        with backend(self.lab) as display:
            if self.wayland:
                rows = display.result("JSON.stringify(global.get_window_actors().map(a => a.meta_window)"
                                      ".map(w => [w.get_id(), w.get_title(), w.get_pid()]))")
                return [(wid, title) for wid, title, owner in rows
                        if is_workspace_title(title) and (pid is None or owner == pid)]
            return [(wid, title) for wid, title in display.windows(pid=pid) if is_workspace_title(title)]

    def endpoint(self, host):
        return f"unix://{self.lab.sock}" if host == "A" else f"unix://{self.lab.dir / 'host-b.sock'}"

    def start_second_host(self):
        lab = self.lab
        sock = lab.dir / "host-b.sock"
        (lab.dir / "init-b.lua").write_text("-- second lab host\n")
        lab.spawn("server-b", [lab.load()["rex"], "server", "run", "--listen", f"unix://{sock}", "--state-dir",
                               str(lab.dir / "server-b-state"), "--restore=false", "--config",
                               str(lab.dir / "init-b.lua")], lab.env())
        until("the second host's socket", sock.exists, 20)
        self.rex(["new", SESSION, "-c", str(lab.home)], host="B")

    def second_window(self, pid):
        """A second window in this process, on the shared session."""
        before = {wid for wid, _ in self.windows(pid)}
        self.focus(next(iter(before)))
        self.keys("ctrl+shift+p", "sleep:0.5", "text:New Window", "sleep:0.5", "enter")
        new = until("the second window", lambda: {wid for wid, _ in self.windows(pid)} - before, 15)
        self.focus(next(iter(new)))
        self.keys("ctrl+shift+p", "sleep:0.5", f"text:{SESSION}", "sleep:0.8", "enter", "sleep:1.5")

    def keys(self, *tokens):
        with backend(self.lab) as display:
            display.run(list(tokens))

    def focus(self, wid):
        with backend(self.lab) as display:
            display.activate(wid)

    def unfocus(self):
        """Leave no rex-gui window with the keyboard."""
        with backend(self.lab) as display:
            if self.wayland:
                # A minimized window cannot be active, and with every window minimized none has the keys.
                display.eval("global.get_window_actors().forEach(a => a.meta_window.minimize())",
                             operation="unfocus")
            else:
                display.x.XSetInputFocus(display.dpy, 0, 0, 0)
                display.x.XSync(display.dpy, False)

    # Events -------------------------------------------------------------

    def block(self):
        out = self.rex(["block", "ls", "-s", SESSION])
        return out

    def emit(self, kind, host="A", block=None):
        """What a program in the pane prints: an agent finishing, or an OSC 9 alert."""
        working, done = OSC.format(state="working"), OSC.format(state="done")
        command = {"done": f"printf '{working}'; sleep 0.3; printf '{done}'",
                   "osc9": "printf '\\033]9;Lab Alpha build\\007'"}[kind]
        self.rex(["send", "-s", SESSION, *(["-b", block] if block else []), command + "\r"], host=host)

    def stop_clients(self):
        for role in list(self.processes):
            self.lab.stop(role)
        self.processes.clear()
        self.lab.stop("server-b")
        time.sleep(0.5)

    def mute(self, pid):
        self.focus(self.windows(pid)[0][0])
        self.keys("ctrl+shift+p", "sleep:0.5", "text:Mute Tab", "sleep:0.5", "enter", "sleep:1")

    def result(self, name, counts, records, events, expected):
        verdict = "PASS"
        if expected["notifications"] is not None and len(counts.notifications) != expected["notifications"]:
            verdict = "FAIL"
        if expected["sounds"] is not None and len(counts.sounds) != expected["sounds"]:
            verdict = "FAIL"
        if len(counts.notifications) > events or len(counts.sounds) > events:
            verdict = "FAIL"
        print(f"RESULT {name} {verdict} events={events} {counts.summary()}", flush=True)
        if self.args.out:
            with (self.args.out / "results.jsonl").open("a") as out:
                out.write(json.dumps({"case": name, "verdict": verdict, "events": events,
                                      "notifications": len(counts.notifications), "sounds": len(counts.sounds),
                                      "badge_updates": len(counts.badges), "backend": self.args.backend,
                                      "records": records, "sound_lines": counts.sounds}) + "\n")
        if verdict != "PASS":
            self.failures.append(name)
        return verdict

    # Recording ----------------------------------------------------------

    def mark(self):
        return (len(self.log.read_text().splitlines()), len(self.sound_log.read_text().splitlines()))

    def since(self, mark, settle=1.5):
        time.sleep(settle)
        everything = [json.loads(line) for line in self.log.read_text().splitlines()]
        pids = {r["sender"]: r["pid"] for r in everything if r["kind"] == "peer"}
        records = everything[mark[0]:]
        sounds = self.sound_log.read_text().splitlines()[mark[1]:]
        # Headless GNOME's shell re-sends each notification it receives. Count what the clients sent.
        ours = set(self.processes.values())
        counted = [r for r in records if r["kind"] not in ("peer", "other") and pids.get(r["sender"]) in ours]
        return Counts(counted, sounds), records


class Rig:
    """The windows, processes and hosts one case runs on."""

    def __init__(self, bench, topology):
        self.bench, self.topology = bench, topology
        self.hosts = ["A"]
        self.pids = []

    def build(self, settings=None):
        bench = self.bench
        first = bench.launch("gui-1", settings)
        self.pids.append(first)
        if self.topology == "windows":
            bench.second_window(first)
        elif self.topology == "processes":
            self.pids.append(bench.launch("gui-2", settings))
        elif self.topology == "hosts":
            bench.start_second_host()
            self.hosts.append("B")
            self.pids.append(bench.launch("gui-2", settings, host="B"))
        elif self.topology != "single":
            raise ValueError(self.topology)

    def focus(self, state):
        """`outside` leaves no rex-gui window with the keyboard; `inside` gives the first process's first window."""
        if state == "outside":
            self.bench.unfocus()
        else:
            self.bench.focus(self.bench.windows(self.pids[0])[0][0])


def case(bench, topology, focus, kind, rounds=1, *, mute=False, name=None):
    """Raise `rounds` events per host and count what reached the desktop."""
    name = name or f"{topology}/{focus}/{kind}x{rounds}" + ("/muted" if mute else "")
    rig = Rig(bench, topology)
    try:
        rig.build()
        rig.focus(focus)
        if mute:
            bench.mute(rig.pids[0])
            rig.focus(focus)
        time.sleep(1)
        mark = bench.mark()
        events = 0
        for _ in range(rounds):
            for host in rig.hosts:
                bench.emit(kind, host)
                events += 1
                time.sleep(1.2)
        counts, records = bench.since(mark)
        sounds = events if kind == "done" else 0
        if mute:
            # Only the first host's tab is muted.
            left = events - rounds
            expected = dict(notifications=left, sounds=left if kind == "done" else 0)
        elif focus == "outside":
            expected = dict(notifications=events, sounds=sounds)
        else:
            expected = dict(notifications=None, sounds=None)
        if mute:
            # The mark outlives the process, so later cases would inherit it.
            bench.mute(rig.pids[0])
        return bench.result(name, counts, records, events, expected)
    finally:
        bench.stop_clients()


def window_state(bench):
    state = json.loads(bench.rex(["window", "ls", "-s", SESSION, "--json"]))
    windows = {w["window_id"]: w for w in state["windows"]}
    return state["active_window_id"], windows


def run_reconnect(bench, topology="windows"):
    """A server restart makes every client reconnect. It must not replay an old alert."""
    name = f"{topology}/reconnect"
    rig = Rig(bench, topology)
    try:
        rig.build()
        rig.focus("outside")
        bench.emit("done")
        time.sleep(2)
        mark = bench.mark()
        bench.lab.stop("server")
        bench.lab.sock.unlink(missing_ok=True)
        _server_start(bench.lab, bench.args.rex, restore=True)
        time.sleep(12)
        counts, records = bench.since(mark, 1)
        bench.result(name + "/replay", counts, records, 0, dict(notifications=0, sounds=0))
        rig.focus("outside")
        mark = bench.mark()
        bench.emit("done")
        counts, records = bench.since(mark)
        bench.result(name + "/next-event", counts, records, 1, dict(notifications=1, sounds=1))
    finally:
        bench.stop_clients()


def run_close(bench, topology="windows"):
    """Closing one window or process leaves the other to deliver, once."""
    name = f"{topology}/close-one"
    rig = Rig(bench, topology)
    try:
        rig.build()
        if topology == "windows":
            first = bench.windows(rig.pids[0])[0][0]
            bench.focus(first)
            bench.keys("ctrl+shift+p", "sleep:0.5", "text:Close Window", "sleep:0.5", "enter", "sleep:1.5")
            until("one window left", lambda: len(bench.windows(rig.pids[0])) == 1)
        else:
            bench.lab.stop("gui-2")
            time.sleep(1)
        rig.focus("outside")
        mark = bench.mark()
        bench.emit("done")
        counts, records = bench.since(mark)
        bench.result(name, counts, records, 1, dict(notifications=1, sounds=1))
    finally:
        bench.stop_clients()


def run_activate(bench, topology="windows"):
    """Clicking the notification selects the pane that raised it, in a tab that is not shown."""
    name = f"{topology}/activate"
    if bench.wayland:
        # The shell owns the notification daemon, so there is no stand-in to click.
        print(f"SKIP {name}: headless GNOME's own daemon cannot be clicked from here", flush=True)
        return
    bench.rex(["window", "new", "-s", SESSION])
    first, windows = window_state(bench)
    ids = sorted(windows)
    shown, other = ids[0], ids[1]
    bench.rex(["window", "focus", "-s", SESSION, other[len("window:"):][-6:]])
    bench.rex(["split", "-s", SESSION, "-w", other[len("window:"):][-6:]], check=False)
    active, windows = window_state(bench)
    blocks = [b for layer in windows[other]["layers"] for b in layer.get("blocks", [])]
    print("tab blocks", [b.get("block_id") for b in blocks], "focused", windows[other]["focused_block_id"])
    bench.rex(["window", "focus", "-s", SESSION, shown[len("window:"):][-6:]])
    rig = Rig(bench, topology)
    try:
        rig.build()
        rig.focus("outside")
        target = next(b["block_id"] for b in blocks if b["block_id"] != windows[other]["focused_block_id"])
        mark = bench.mark()
        bench.emit("done", block=target[-6:])
        counts, records = bench.since(mark)
        bench.result(name + "/notify", counts, records, 1, dict(notifications=1, sounds=1))
        # The stand-in numbers notifications from 1 for the life of the lab.
        sent = sum(json.loads(line)["kind"] == "notify" for line in bench.log.read_text().splitlines())
        bench.control.write_text(bench.control.read_text() + f"activate {sent}\n")
        time.sleep(3)
        active, windows = window_state(bench)
        selected = active == other and windows[other]["focused_block_id"] == target
        print(f"ACTIVATION active tab is the notifying tab: {active == other}; "
              f"focused pane is the notifying pane: {windows[other]['focused_block_id'] == target}")
        if not selected:
            bench.failures.append(name + "/activation")
    finally:
        bench.stop_clients()


def run_focused(bench, topology="processes"):
    """A focused window's own tab and another tab, with two processes."""
    name = f"{topology}/focused"
    bench.rex(["window", "new", "-s", SESSION])
    active, windows = window_state(bench)
    other = next(wid for wid in sorted(windows) if wid != active)

    def first_block(wid):
        return next(b["block_id"] for layer in windows[wid]["layers"] for b in layer.get("blocks", []))

    active_block, other_block = first_block(active), first_block(other)
    rig = Rig(bench, topology)
    try:
        rig.build()
        rig.focus("inside")
        time.sleep(1)
        for case_name, block in (("focused_in_view", active_block), ("focused_other_tab", other_block)):
            rig.focus("inside")
            mark = bench.mark()
            bench.emit("done", block=block[-6:])
            counts, records = bench.since(mark)
            bench.result(f"{name}/{case_name}", counts, records, 1, dict(notifications=1, sounds=1))
    finally:
        bench.stop_clients()


def tailscale_state(bench):
    return (json.loads(bench.rex(["api", "call", "server.status"])).get("tailscale") or {}).get("state")


def run_tailscale(bench):
    """Built-in Tailscale alerts once per state entry while network plugins change beside it."""
    if not bench.args.network_plugin:
        raise Failed("the tailscale scenario needs --network-plugin")
    rig = Rig(bench, "single")
    try:
        rig.build()
        rig.focus("outside")
        # The watcher reads its baseline after it connects; an earlier change would be part of it.
        time.sleep(3)
        mark = bench.mark()
        net_dial(bench.lab.sock, DIAL_ONLY)
        counts, records = bench.since(mark, 3)
        bench.result("tailscale/plugin-only", counts, records, 0, dict(notifications=0, sounds=0))
        for entry in (1, 2):
            mark = bench.mark()
            bench.rex(["api", "call", "server.tailscale.enable"])
            until("Tailscale to need a sign-in", lambda: tailscale_state(bench) == "needs_login", 60, 0.5)
            net_dial(bench.lab.sock, DIAL_ONLY)
            counts, records = bench.since(mark, 3)
            bench.result(f"tailscale/needs-login-{entry}", counts, records, 1, dict(notifications=1, sounds=0))
            bench.rex(["api", "call", "server.tailscale.disable"])
            until("Tailscale to stop", lambda: tailscale_state(bench) in (None, "disabled"), 30, 0.5)
    finally:
        bench.stop_clients()


def run_matrix(bench):
    for topology in bench.args.topology or ("single", "windows", "processes", "hosts"):
        for focus in ("outside", "inside"):
            case(bench, topology, focus, "done")
        case(bench, topology, "outside", "done", 2, name=f"{topology}/outside/same-text-twice")
        case(bench, topology, "outside", "osc9")
        case(bench, topology, "outside", "done", mute=True)


def run_probe(bench):
    case(bench, "processes", "outside", "done")


def each(fn, *topologies):
    return lambda bench: [fn(bench, topology) for topology in topologies]


SCENARIOS = {"matrix": run_matrix, "probe": run_probe,
             "reconnect": each(run_reconnect, "single", "windows", "processes"),
             "close": each(run_close, "windows", "processes"),
             "activate": each(run_activate, "single", "windows", "processes"),
             "focused": each(run_focused, "processes"), "tailscale": run_tailscale}


def parser():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("name", help="a new lab name")
    p.add_argument("--rex", required=True, help="the lab Rex server binary")
    p.add_argument("--gui", required=True, help="the rex-gui binary under test")
    p.add_argument("--backend", choices=("x11", "gnome"), default="x11")
    p.add_argument("--display")
    p.add_argument("--api-revision", type=int)
    p.add_argument("--topology", action="append", choices=("single", "windows", "processes", "hosts"),
                   help="limit the matrix to this topology; repeat for several")
    p.add_argument("--out", type=Path, help="a new directory for results.jsonl")
    p.add_argument("--network-plugin", help="run the server with this network plugin as rex-net-lab and rex-net-beta")
    p.add_argument("scenarios", nargs="+", choices=sorted(SCENARIOS))
    return p


def main():
    args = parser().parse_args()
    if args.out:
        args.out.mkdir(parents=True)
    bench = Bench(args)
    status = 0
    try:
        bench.start()
        for name in args.scenarios:
            try:
                SCENARIOS[name](bench)
            except Failed as error:
                print(f"FAIL {name}: {error}")
                status = 1
    finally:
        bench.stop()
        status = down(bench.lab) or status
    return 1 if bench.failures else status


if __name__ == "__main__":
    sys.exit(main())
