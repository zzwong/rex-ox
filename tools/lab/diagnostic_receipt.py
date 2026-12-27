#!/usr/bin/env -S python3 -I -B
"""Compare a real Copy Receipt with independent observations in private Rex labs."""

import argparse
from collections import Counter
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
import lost_reply
from core import prepare_private_directory
from multi_host import row_id
from multi_host_outage import Relay
from retention_soak import RelayConnections, proc_sample
from smoke import BoundsFile, Failed, Smoke

HEADER = [b"receipt v1", b"W1 H1"]
MAX_BYTES = 16 * 1024
MAX_ROWS = 128
UINT32 = 2**32 - 1
NAT = rb"(?:0|[1-9][0-9]{0,9})"
ALIAS = rb"[1-9][0-9]{0,9}"
STREAM_DELAY = rb"(?:250|500|1000|2000|4000|5000)"
OBSERVER_DELAY = rb"(?:15|30|60|120|240)"
STREAM = (
    rb"data transport silent|link dropped \(reason unknown\)|resume attempted|resumed|resume refused|"
    rb"resume window elapsed|snapshot stream opened|snapshot stream refused|stream restart requested|"
    rb"guest snapshot stream opened|guest unavailable; trying workspace server|"
    rb"route: pane host \(guest\)|route: workspace server|"
    rb"waiting for control|ended|retry scheduled " + STREAM_DELAY + rb" ms"
)
ATTACH = (
    rb"(?:startup|session switch|recovery|host preflight) start|attach replied|attach explicitly refused|"
    rb"attach no reply: (?:deadline|connection lost)|local attempt failed|target missing|superseded locally|"
    rb"lease (?:confirmed|unconfirmed)|view (?:installed|unavailable)"
)
INPUT = (
    rb"input (?:not submitted|refused|outcome unknown \((?:deadline|reply lost)\)|failure unclassified)|"
    rb"waiting input discarded"
)
ROW = re.compile(
    rb"(?P<tick>" + NAT + rb") (?:(?P<plain>connecting|disconnected)"
    rb"|(?P<control>connected|control lost|gone|back|" + INPUT + rb") C(?P<conn>" + ALIAS + rb")"
    rb"(?: handshake (?P<handshake>fresh|resumed))?"
    rb"|S(?P<stream>" + ALIAS + rb") (?P<data>" + STREAM + rb")"
    rb"|A(?P<attempt>" + ALIAS + rb") (?P<attach>" + ATTACH + rb")"
    rb"|observer (?P<observer>connected|retrying|retry scheduled " + OBSERVER_DELAY + rb" s"
    rb"|(?:not connected|offline/backoff)(?:, retry scheduled " + OBSERVER_DELAY + rb" s)?))"
)
OMITTED = re.compile(rb"earlier rows omitted: (" + ALIAS + rb")")
CANARIES = {
    field: f"rx922-{field}-canary" for field in (
        "endpoint", "userinfo", "path", "token", "host", "session", "pane", "wire-id",
        "error", "close", "command", "env", "request", "reply", "typed", "pasted",
        "output", "question", "resume",
    )
}
CLIPBOARD_PROBE = b"rx922 clipboard preflight\nwith a trailing newline\n"
CLIPBOARD_UNCOPIED = "rx922 clipboard has not been copied"
CLIPBOARD_READER = "Receipt clipboard check"
CLIPBOARD_OWNER = "Receipt clipboard owner"


def require(ok, check):
    if not ok:
        raise Failed(check)


@dataclass(frozen=True)
class Phase:
    kind: str
    label: str
    alias: int | None = None


def parse_receipt(data, *, scope, canaries=None):
    """Return only allowlisted phase names and capture-local aliases."""
    require(scope in ("active", "observer"), "unknown receipt scope")
    require(0 < len(data) <= MAX_BYTES, "receipt byte limit")
    for field, value in (CANARIES if canaries is None else canaries).items():
        require(value.encode() not in data, f"receipt contains {field} canary")
    require(data.endswith(b"\n"), "receipt final newline")
    lines = data[:-1].split(b"\n")
    require(lines[:2] == HEADER, "receipt header")
    rows = lines[2:]
    omitted = OMITTED.fullmatch(rows[0]) if rows else None
    if omitted:
        require(int(omitted[1]) <= UINT32 and len(rows) == MAX_ROWS + 1, "receipt omission count")
        rows = rows[1:]
    require(1 <= len(rows) <= MAX_ROWS, "receipt row limit")

    phases = []
    previous = 0
    for row in rows:
        match = ROW.fullmatch(row)
        require(match, "receipt row grammar")
        tick = int(match["tick"])
        require(previous <= tick <= 5999, "receipt relative time")
        previous = tick
        if match["observer"]:
            phase = Phase("observer", match["observer"].decode("ascii"))
        elif match["plain"]:
            phase = Phase("control", match["plain"].decode("ascii"))
        elif match["control"]:
            label = match["control"]
            handshake = match["handshake"]
            require((label == b"back") == bool(handshake), "receipt handshake field")
            if handshake:
                label += b" handshake " + handshake
            kind = "input" if re.fullmatch(INPUT, label) else "control"
            phase = Phase(kind, label.decode("ascii"), int(match["conn"]))
        elif match["stream"]:
            phase = Phase("stream", match["data"].decode("ascii"), int(match["stream"]))
        else:
            phase = Phase("attachment", match["attach"].decode("ascii"), int(match["attempt"]))
        require(phase.alias is None or phase.alias <= UINT32, "receipt alias range")
        require((phase.kind == "observer") == (scope == "observer"), "mixed receipt scope")
        if not omitted and not phases:
            require(tick == 0 and (scope == "observer" or phase in (
                Phase("control", "connected", 1), Phase("control", "connecting"),
                Phase("control", "disconnected"),
            )), "receipt baseline")
        phases.append(phase)
    return phases


def contains_order(phases, kind, labels, *, same_alias):
    """Find an ordered subsequence within one producer, optionally one alias."""
    aliases = {row.alias for row in phases if row.kind == kind} if same_alias else {None}
    for alias in aliases:
        pending = iter(labels)
        expected = next(pending, None)
        for row in phases:
            if row.kind == kind and (not same_alias or row.alias == alias) and row.label == expected:
                expected = next(pending, None)
        if expected is None:
            return True
    return False


def ordered(phases, kind, *labels, same_alias=False):
    require(contains_order(phases, kind, labels, same_alias=same_alias),
            f"receipt missing ordered {kind} phases: {', '.join(labels)}")


# Input typed while a create is pending never leaves the client. The loss can
# catch a key still in its lane or one the lane has just dispatched onto the
# connection that is already gone, so the client has two wordings for a local
# drop. Neither one is an unanswered request the server may still apply.
LOCAL_INPUT_DROP = ("input not submitted", "waiting input discarded")


def input_dropped(phases, alias):
    """Require input on `alias` to be present and entirely dropped locally."""
    rows = [row for row in phases if row.kind == "input"]
    require(rows and all(row.alias == alias and row.label in LOCAL_INPUT_DROP for row in rows),
            "receipt did not account for input queued behind the lost create")


def absent(phases, kind, *labels):
    require(not any(row.kind == kind and (not labels or row.label in labels) for row in phases),
            f"unexpected {kind} phase")


# X11 systems without xsel and Wayland compositors without data-control can
# paste into a focused, isolated GTK text field. Use a pipe, never a file.
GTK_CLIPBOARD = """
import sys
import gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gtk

app = Gtk.Application()
def activate(app):
    view = Gtk.TextView()
    window = Gtk.ApplicationWindow(application=app, title=sys.argv[1],
                                   default_width=440, default_height=160, child=view)
    def pasted(buf, _clipboard):
        raw = buf.get_text(buf.get_start_iter(), buf.get_end_iter(), True).encode()
        sys.stdout.buffer.write(raw[:16385])
        app.quit()
    view.get_buffer().connect("paste-done", pasted)
    window.present()
    view.grab_focus()
    if len(sys.argv) == 3:
        view.get_clipboard().set(sys.argv[2])
app.connect("activate", activate)
app.run([])
"""


class Clipboard:
    def __init__(self, smoke):
        self.smoke = smoke
        lab = smoke.lab
        self.env = lab.env(**kit.display_env(lab))
        self.read_command = (["xsel", "--clipboard", "--output"] if smoke.backend == "x11"
                             else ["wl-paste", "--no-newline"])
        self.write_command = (["xsel", "--clipboard", "--input"] if smoke.backend == "x11"
                              else ["wl-copy", "--foreground"])
        self.native = False

    def command_read(self):
        result = subprocess.run(self.read_command, env=self.env, capture_output=True, timeout=3)
        require(result.returncode == 0, "private clipboard reader")
        return result.stdout

    def preflight(self):
        if shutil.which(self.read_command[0]) and shutil.which(self.write_command[0]):
            command = [*self.write_command, "--nodetach"] if self.smoke.backend == "x11" else self.write_command
            with subprocess.Popen(command, env=self.env, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL) as child:
                try:
                    child.stdin.write(CLIPBOARD_PROBE)
                    child.stdin.close()
                    self.native = bool(self.smoke.wait_for("native clipboard preflight",
                                                          lambda: self.command_read() == CLIPBOARD_PROBE, timeout=2))
                except (Failed, OSError, subprocess.SubprocessError):
                    pass
                finally:
                    if child.poll() is None:
                        child.terminate()
        if not self.native:
            if self.smoke.backend == "gnome":
                self.smoke.display.set_clipboard_text(CLIPBOARD_PROBE.decode("ascii"))
                test = self.paste()
            else:
                test = self.paste(CLIPBOARD_PROBE)
            require(test == CLIPBOARD_PROBE, "private clipboard preflight bytes")

    def paste(self, seed=None):
        smoke = self.smoke
        backend = "x11" if smoke.backend == "x11" else "wayland"
        command = [sys.executable, "-I", "-B", "-c", GTK_CLIPBOARD, CLIPBOARD_READER]
        if seed is not None:
            command.append(seed.decode("ascii"))
        with subprocess.Popen(command, env={**self.env, "GDK_BACKEND": backend, "GTK_A11Y": "none"},
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as child:
            try:
                self.paste_window(child, CLIPBOARD_READER, focus=True)
                smoke.keys("ctrl+v")
                raw, _ = child.communicate(timeout=5)
                require(child.returncode == 0, "private clipboard text field exit")
                return raw
            except subprocess.SubprocessError:
                raise Failed("private clipboard paste did not complete") from None
            finally:
                if child.poll() is None:
                    child.kill()

    def read(self):
        return self.command_read() if self.native else self.paste()

    def capture(self, copy):
        # A no-op Copy must fail even if the previous checkpoint copied a valid receipt.
        with self.seed(CLIPBOARD_UNCOPIED):
            copy()
            data = self.read()
        require(data != CLIPBOARD_UNCOPIED.encode("ascii"), "copy did not replace the clipboard")
        return data

    def paste_window(self, child, title, *, focus):
        smoke = self.smoke

        def ready():
            for window, name in smoke.display.windows() if child.poll() is None else ():
                if name == title:
                    return not focus or focus_window(smoke, window)

        smoke.wait_for("private clipboard text field", ready)

    @contextmanager
    def seed(self, value):
        if self.smoke.backend == "gnome":
            self.smoke.display.set_clipboard_text(value)
            yield
            return
        command = ([*self.write_command, "--nodetach"] if self.native
                   else [sys.executable, "-I", "-B", "-c", GTK_CLIPBOARD, CLIPBOARD_OWNER, value])
        with subprocess.Popen(command, env={**self.env, "GDK_BACKEND": "x11", "GTK_A11Y": "none"},
                              stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as child:
            try:
                if self.native:
                    child.stdin.write(value.encode("ascii"))
                    child.stdin.close()
                    self.smoke.wait_for("private paste canary", lambda: self.command_read() == value.encode("ascii"))
                else:
                    self.paste_window(child, CLIPBOARD_OWNER, focus=False)
                yield
            finally:
                if child.poll() is None:
                    child.kill()


def focus_window(smoke, window):
    try:
        smoke.display.activate(window)
        return window
    except SystemExit:
        if smoke.backend != "x11":
            raise


class ReceiptUI:
    def __init__(self, smoke):
        self.smoke = smoke
        self.clipboard = Clipboard(smoke)
        self.clipboard.preflight()

    def window(self):
        return next((wid for wid, title in self.smoke.display.windows() if title == "Rex Ox Diagnostics"), None)

    def open(self):
        smoke = self.smoke
        require(self.window() is None, "Diagnostics already open")
        smoke.focus_main_window()
        smoke.keys("ctrl+shift+p")
        smoke.bounds.wait_for("palette")
        smoke.keys("text:Rex Ox Diagnostics", "sleep:0.25", "enter")
        self.activate()
        self.click("receipt-disclosure")

    def activate(self):
        smoke = self.smoke
        return smoke.wait_for("focused Diagnostics window",
                              lambda: focus_window(smoke, window) if (window := self.window()) else None)

    def click(self, name):
        smoke = self.smoke
        window = self.activate()
        position = (smoke.display.window_buffer_rect(window)[:2] if smoke.backend == "gnome"
                    else smoke.display.window_place(window))
        old = smoke.place
        try:
            smoke.place = position
            smoke.click_rect(smoke.bounds.wait_for(name))
        finally:
            smoke.place = old

    def close(self):
        self.activate()
        self.smoke.keys("ctrl+w")
        self.smoke.wait_for("Diagnostics to close", lambda: self.window() is None)
        self.smoke.bounds.wait_gone("receipt-disclosure")
        self.smoke.focus_main_window()

    def start(self):
        self.open()
        self.click("receipt-start")
        self.smoke.bounds.wait_for("receipt-copy")
        self.close()

    def copy(self, scope="active"):
        data = self.clipboard.capture(lambda: self.click("receipt-copy"))
        return parse_receipt(data, scope=scope, canaries={
            **CANARIES, "socket path": str(self.smoke.lab.dir),
        })

    def clear(self):
        self.click("receipt-clear")
        self.off()

    def off(self):
        self.smoke.bounds.wait("inactive receipt controls", lambda bounds: (
            "receipt-start" in bounds and "receipt-copy" not in bounds
        ))


class ReceiptLab(Smoke):
    def __init__(self, lab, args, other):
        super().__init__(lab, args.bin, args.rex, backend=args.backend, api_revision=args.api_revision)
        self.other = other
        self.args = args
        self.trace = lab.dir / "logs" / "relay.log"
        self.events_path = lab.dir / "paint.events"
        self.marker = 0
        self.relay_offset = 0
        self.settings = None
        self.cut_phases = None

    def start(self, settings, **kwargs):
        self.settings = {
            **settings,
            "remote_hosts": [{"id": "fixture-observer", "name": CANARIES["host"],
                              "address": kit.endpoint(self.other.lab, True)}],
        }
        super().start(self.settings, x11_display=self.args.x11_display, **kwargs)

    def open_gui(self, settings, **kwargs):
        from terminal_bench import Events

        self.events_path.write_bytes(b"")
        self.events = Events(self.events_path)
        super().open_gui(settings, terminal_trace=self.events_path, relay_as_local=True, **kwargs)

    def relay_text(self, offset=None):
        with self.trace.open() as stream:
            stream.seek(self.relay_offset if offset is None else offset)
            return stream.read()

    def relay(self, offset=None):
        return Relay(self.relay_text(offset))

    def live(self):
        def ready():
            relay = self.relay()
            ctl = active_controls(relay)
            data = relay.connections("data")
            if len(ctl) == 1 and data:
                require(relay.welcomes[next(iter(ctl))] == self.api_revision, "unexpected GUI WELCOME revision")
                return relay

        return self.wait_for("pinned GUI WELCOME and a terminal data connection", ready, timeout=30)

    def capture(self):
        return self.cli(["capture", "-s", self.SESSION, "-b", self.focused_block(), "--trim"])

    def send_marker(self, *, paint=True):
        from terminal_workload import marker

        self.marker += 1
        token = marker(self.marker)
        after = time.monotonic_ns()
        self.focus_pane()
        self.keys(f"text:printf 'RXBENCH%s\\n' {self.marker:08d}; printf '%s\\n' {CANARIES['output']}", "enter")
        self.wait_for("fresh marker in the private server pane", lambda: token.decode() in self.capture())
        if paint:
            self.wait_paint(self.marker, after)
        return self.marker, after

    def wait_paint(self, token, after):
        self.wait_for("fresh marker paint (requires --features terminal-bench)",
                      lambda: self.events.painted_after([token], after), timeout=20)

    def publish(self, case, phases=None, **facts):
        row = {"case": case, "pass": True, "backend": self.backend, "revision": self.api_revision, **facts}
        if phases is not None:
            row["phases"] = [[p.kind, p.label, p.alias] for p in phases]
        print(json.dumps(row), flush=True)

    def cut_checkpoint(self, checkpoint):
        if checkpoint == "before-cut":
            self.live()
            self.ui = ReceiptUI(self)
            self.ui.open()
            self.ui.off()
            self.ui.click("receipt-start")
            self.ui.close()
        elif checkpoint == "after-recovery":
            self.ui.open()
            phases = self.ui.copy()
            recovery(phases)
            input_dropped(phases, 1)
            self.ui.clear()
            self.ui.close()
            self.cut_phases = phases
        else:
            self.live()
            self.send_marker()

    def quiet(self):
        self.live()
        copies = {action: self.copy_action(action) for action in ("Copy Debug Info", "Copy Version Info")}
        require(all(copies.values()) and len(set(copies.values())) == len(copies), "debug/version fixture exports")
        self.ui.start()
        deadline = time.monotonic() + 600
        for action, before in copies.items():
            require(self.copy_action(action) == before, f"{action} changed while recording")
        self.focus_pane()
        self.keys(f"text:{CANARIES['typed']}")
        self.wait_for("typed canary in the private pane", lambda: CANARIES["typed"] in self.capture())
        self.keys("ctrl+u")
        with self.ui.clipboard.seed(CANARIES["pasted"]):
            self.focus_main_window()
            self.keys("ctrl+shift+v")
            self.wait_for("paste canary in the private pane", lambda: CANARIES["pasted"] in self.capture())
        self.keys("ctrl+u")
        self.send_marker()
        self.live()
        pid = self.lab.load()["procs"]["gui"]["pid"]
        sockets = RelayConnections(self.trace)
        states = ("armed", "expired", "off") if self.args.expiry else ("armed", "off")
        for state in states:
            before = sockets.read()
            opened, closed = sockets.opened.copy(), sockets.closed.copy()
            samples = []
            ticks = cpu_ticks(pid)
            started = time.monotonic()
            for second in range(0, 56, 5):
                time.sleep(max(0, started + second - time.monotonic()))
                process = proc_sample(pid)
                samples.append((process["fd_count"], process["thread_count"], process["memory_kib"]["Pss"]))
            cpu = (cpu_ticks(pid) - ticks) / os.sysconf("SC_CLK_TCK")
            require(sockets.read() == before and sockets.opened == opened and sockets.closed == closed,
                    "quiet fixture changed relay connections")
            self.publish("quiet-resources", state=state, seconds=55, cpu_seconds=round(cpu, 3),
                         fds=extent(samples, 0), threads=extent(samples, 1), pss_kib=extent(samples, 2),
                         relay_counts=dict(Counter(before.values())))
            if state == "armed":
                self.ui.open()
                phases = self.ui.copy()
                require(phases == [Phase("control", "connected", 1)], "quiet pane produced non-baseline phases")
                if not self.args.expiry:
                    self.ui.clear()
                self.ui.close()
                self.publish("quiet", phases)
                if self.args.expiry:
                    while (remaining := deadline - time.monotonic()) > 0:
                        time.sleep(min(5, remaining))
            elif state == "expired":
                self.ui.open()
                self.ui.off()
                self.ui.close()
                self.publish("natural-expiry")

    def copy_action(self, label):
        def copy():
            self.focus_main_window()
            self.keys("ctrl+shift+p")
            self.bounds.wait_for("palette")
            self.keys("text:" + label, "sleep:0.25", "enter")
            self.bounds.wait_gone("palette")

        return self.ui.clipboard.capture(copy)

    def stall(self, kind):
        old = self.live()
        self.ui.start()
        state = json.loads((self.lab.dir / "relay.json").read_text())
        offset = self.trace.stat().st_size
        hold = {"method": "client.key", "nth": 1, "ms": 30} if kind == "data" else None
        epoch = state["stall"] + 1
        kit.relay_settings(self.lab, stall=epoch, only=kind, hold=hold)
        targets = old.connections("data") if kind == "data" else active_controls(old)

        def stalled():
            relay = self.relay(offset)
            return relay.settings.get("stall") == epoch and any(
                (conn, kind) in relay.stalls for conn in targets)

        self.wait_for("stall on the intended established link", stalled, timeout=30)

        if kind == "data":
            token, after = self.send_marker(paint=False)
            ctl, = active_controls(old)
            reply = re.compile(rf"conn {ctl} control down released the held reply ")
            self.wait_for("the original control link to deliver a key reply during the data stall",
                          lambda: reply.search(self.relay_text(offset)))
            require(active_controls(self.relay()) == {ctl}, "data stall replaced control before marker was sent")
            require(not self.events.painted_after([token], after), "data stall did not block the marker")
            kit.relay_settings(self.lab, hold=None)
            self.wait_for("replacement data connection", lambda: self.relay().replacements(old, "data"), timeout=85)
            self.wait_paint(token, after)
            require(active_controls(self.relay()) == active_controls(old), "data stall replaced control")
        else:
            def resumed_control():
                relay = self.relay()
                return (active_controls(relay) - active_controls(old)
                        and self.attached_session() == self.session_id())

            self.wait_for("replacement WELCOME and direct attachment after control stall", resumed_control, timeout=85)
            self.send_marker()
        self.live()
        self.ui.open()
        phases = self.ui.copy()
        if kind == "data":
            require(any(contains_order(
                phases, "stream", ("data transport silent", "resume attempted", recovered), same_alias=True
            ) for recovered in ("resumed", "snapshot stream opened")), "data stall has no ordered recovery phase")
            require([p for p in phases if p.kind == "control"] == [Phase("control", "connected", 1)],
                    "data stall produced control loss")
        else:
            recovery(phases)
        self.ui.clear()
        self.ui.close()
        self.publish(f"{kind}-stall", phases)

    def restart_relay(self):
        self.live()
        self.ui.start()
        server = self.lab.load()["procs"]["server"]["pid"]
        block = self.focused_block()
        offset = self.relay_offset = self.trace.stat().st_size
        self.lab.stop("relay")
        kit.relay_start(self.lab, audit_resume=True)
        self.wait_for("new relay GUI WELCOME", lambda: active_controls(self.relay(offset)),
                      timeout=30)
        self.wait_attached(self.session_id())
        require(self.lab.load()["procs"]["server"]["pid"] == server and self.focused_block() == block,
                "relay restart replaced the private server or pane")
        self.send_marker()
        self.ui.open()
        phases = self.ui.copy()
        recovery(phases)
        if self.args.evidence:
            self.evidence()
        self.ui.clear()
        self.ui.close()
        self.publish("relay-restart", phases)

    def held_reply(self):
        old = self.live()
        self.ui.start()
        hold = {"method": "client.key", "nth": 1, "ms": 18000}
        offset = self.trace.stat().st_size
        kit.relay_settings(self.lab, hold=hold)
        self.wait_for("the held-reply gate settings", lambda: self.relay(offset).settings.get("hold") == hold)
        ctl, = active_controls(old)
        self.focus_pane()
        self.keys("x")
        self.wait_for("a matched key hold on the original control connection",
                      lambda: f"conn {ctl} control up holding the reply to client.key" in self.relay_text(offset))
        self.wait_for("held reply released", lambda: re.search(
            rf"conn {ctl} control down released the held reply", self.relay_text(offset)), timeout=25)
        require(active_controls(self.relay()) == {ctl}, "held reply replaced the control connection")
        self.ui.open()
        phases = self.ui.copy()
        ordered(phases, "input", "input outcome unknown (deadline)")
        absent(phases, "input", "input outcome unknown (reply lost)")
        require([p for p in phases if p.kind == "control"] == [Phase("control", "connected", 1)],
                "held reply produced control loss")
        self.ui.clear()
        self.ui.close()
        kit.relay_settings(self.lab, hold=None)
        self.keys("ctrl+u")
        self.send_marker()
        self.publish("held-reply", phases)

    def other_row(self, session):
        view = self.other.json(["session", "inspect", session])
        tab = view["windows"][0]["window_id"]
        return row_id(self.other.lab, True, "w", tab)

    def shown(self, smoke, session, tab=None):
        view = smoke.json(["session", "inspect", session])
        windows = view["windows"]
        tab = tab or view.get("active_window_id") or windows[0]["window_id"]
        focused = next(w["focused_block_id"] for w in windows if w["window_id"] == tab)
        self.bounds.wait_for("pane-split-right:" + focused, timeout=20)
        sid = next(s["session_id"] for s in smoke.sessions() if s["label"] == session)
        self.wait_for("live GUI lease confirmed independently", lambda: any(
            c["info"]["name"] == "rex-gui" and c.get("connection_state") == "connected"
            and sid in c.get("session_ids", []) for c in smoke.clients()), timeout=20)

    def other_ready(self):
        self.bounds.wait_for(self.other_row(self.other.SESSION), timeout=30)
        self.bounds.wait_for(self.other_row(CANARIES["session"]), timeout=30)

    def observer(self):
        self.other_ready()
        old = active_controls(self.live())
        self.ui.open()
        self.ui.click("receipt-subject")
        self.ui.click("receipt-subject-first-observer")
        self.ui.click("receipt-start")
        self.ui.close()
        log = self.other.lab.dir / "logs" / "relay.log"
        self.other.lab.stop("relay")
        self.other.lab.relay_sock.unlink(missing_ok=True)
        self.send_marker()
        require(active_controls(self.relay()) == old, "observer outage replaced active control")
        self.ui.open()
        phases = self.ui.copy("observer")
        require(phases[0] == Phase("observer", "connected"), "observer connected baseline")
        require(any("retry scheduled" in p.label for p in phases), "observer retry evidence")
        self.ui.close()
        offset = log.stat().st_size
        kit.relay_start(self.other.lab, audit_resume=True)

        def reconnected():
            relay = Relay(log.read_text()[offset:])
            return any(rev == self.api_revision and relay.clients.get(conn) == "sidebar"
                       for conn, rev in relay.welcomes.items())

        self.wait_for("passive observer WELCOME on the other host", reconnected, timeout=55)
        self.other_ready()
        self.ui.open()
        # Reopening Diagnostics chooses Active connection by default. The
        # recorded subject can still be copied from the owning workspace.
        phases = self.ui.copy("observer")
        require(phases.count(Phase("observer", "connected")) == 2, "observer connected again")
        require(self.other.attached_session() is None and self.attached_session() == self.session_id(),
                "passive observer attached an active workspace")
        self.ui.click("receipt-subject")
        self.ui.click("receipt-subject-active")
        self.ui.off()
        self.ui.close()
        self.publish("observer", phases)

    def hosts(self):
        self.other_ready()
        self.ui.start()
        remote = self.other.lab
        trace = remote.dir / "logs" / "relay.log"

        def text_from(offset):
            with trace.open() as stream:
                stream.seek(offset)
                return stream.read()

        def cut_attach(session):
            offset = trace.stat().st_size
            kit.arm_drop_reply(remote, "session.attach")
            self.wait_for("attach cut gate armed", lambda: "drop-reply armed" in text_from(offset))
            self.click(self.other_row(session))
            self.wait_for("forwarded attach and dropped reply", lambda: "drop-reply cut" in text_from(offset))
            return offset

        offset = cut_attach(self.other.SESSION)
        self.send_marker()
        self.ui.open()
        phases = self.ui.copy()
        ordered(phases, "attachment", "host preflight start", "attach no reply: connection lost", same_alias=True)
        require(text_from(offset).count(" control up request session.attach ") == 1, "attach retried after cut")
        self.ui.clear()
        self.ui.close()
        self.publish("failed-host-preflight", phases)

        self.ui.start()
        offset = trace.stat().st_size
        hold = {"method": "session.attach", "nth": 1, "ms": 8000}
        kit.relay_settings(remote, hold=hold)
        self.wait_for("overlapping attach hold armed", lambda: Relay(text_from(offset)).settings.get("hold") == hold)
        self.click(self.other_row(self.other.SESSION))
        previous = self.wait_for("pending first preflight", lambda: re.search(
            r"conn (\d+) control up holding the reply to session\.attach", text_from(offset)))
        cut_attach(CANARIES["session"])
        kit.relay_settings(remote, hold=None)
        self.wait_for("superseded preflight socket closed", lambda: (
            f"conn {previous[1]} control closed" in text_from(offset)
        ))
        self.send_marker()
        self.ui.open()
        phases = self.ui.copy()
        ordered(phases, "attachment", "host preflight start", "superseded locally", same_alias=True)
        superseded = [i for i, p in enumerate(phases) if p.kind == "attachment" and p.label == "superseded locally"]
        require(len(superseded) == 1, "expected one superseded preflight")
        first, = superseded
        remaining = [p for p in phases[first + 1:] if p.alias != phases[first].alias]
        ordered(remaining, "attachment", "host preflight start", "attach no reply: connection lost", same_alias=True)
        absent(phases, "attachment", "attach replied", "view installed")
        require(text_from(offset).count(" control up request session.attach ") == 2, "attach retried after overlap")
        self.ui.close()
        self.publish("overlapping-preflights", phases)

        original = self.active_tab()
        remote_session = "rx922-fresh-destination"
        self.other.cli(["new", remote_session, "-c", str(self.other.lab.home)])
        self.click(self.other_row(remote_session))
        self.shown(self.other, remote_session)

        def destination_welcomed():
            relay = Relay(text_from(offset))
            return any(relay.welcomes[conn] == self.api_revision for conn in active_controls(relay))

        self.wait_for("destination WELCOME revision", destination_welcomed)
        self.ui.open()
        self.ui.off()
        self.ui.click("receipt-start")
        self.ui.close()
        self.click(row_id(self.lab, True, "w", original))
        self.shown(self, self.SESSION, original)
        self.ui.open()
        self.ui.off()
        self.ui.click("receipt-start")
        self.ui.close()
        self.lab.stop("gui")
        self.bounds = BoundsFile(self.bounds.path)
        self.open_gui(self.settings, relay=True)
        self.shown(self, self.SESSION)
        self.ui.open()
        self.ui.off()
        self.ui.close()
        self.publish("host-switch-return-and-fresh-process")

    def evidence(self):
        # The clipboard has already passed both privacy checks. Only the
        # synthetic lab UI is visible in these screenshots.
        self.ui.activate()
        prefix = f"draft6-{self.backend}-r{self.api_revision}-copied"
        shutil.copyfile(kit.shot(self.lab, prefix), self.args.evidence / f"{prefix}.png")


class SoakReceipts:
    """Check explicit clear on short runs and one natural expiry on a long run."""

    def __init__(self, smoke):
        self.smoke = smoke
        self.ui = ReceiptUI(smoke)
        self.deadline = None
        self.needs_expiry = smoke.args.cycles is None and smoke.args.seconds >= 660
        self.expired = False

    def before_cycle(self):
        if self.deadline is None:
            self.ui.start()
            self.deadline = time.monotonic() + 600

    def after_cycle(self):
        if self.needs_expiry and not self.expired and time.monotonic() < self.deadline:
            return
        self.ui.open()
        if time.monotonic() >= self.deadline:
            self.ui.off()
            self.expired = True
            print("PASS receipt expired with Diagnostics closed", flush=True)
        else:
            self.ui.copy()
            self.ui.clear()
        self.ui.close()
        self.deadline = None

    def finish(self):
        require(not self.needs_expiry or self.expired, "retention run did not observe natural receipt expiry")


def active_controls(relay):
    # The GUI can have a separate inventory transport on the same endpoint.
    # keymap and terminal tickets identify the workspace control connection.
    workspaces = {conn for conn, method in relay.requests if method in ("client.keymap", "data.connect")}
    candidates = workspaces & relay.connections("control") & relay.welcomes.keys()
    # A frozen transport can still be in the relay's live set after replacement.
    return {max(candidates, key=int)} if candidates else set()


def recovery(phases):
    controls = [p for p in phases if p.kind == "control"]
    require(len(controls) >= 3 and controls[0] == Phase("control", "connected", 1)
            and controls[1] == Phase("control", "control lost", 1)
            and controls[2] in (Phase("control", "back handshake resumed", 2),
                                Phase("control", "back handshake fresh", 2)),
            "receipt recovery control phases or aliases")
    ordered(phases, "attachment", "recovery start", "view installed", same_alias=True)


def cpu_ticks(pid):
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return int(fields[11]) + int(fields[12])


def extent(samples, column):
    values = [row[column] for row in samples]
    return [min(values), max(values)]


def run(args):
    labs = [kit.Lab(args.name), kit.Lab(args.name + "-observer")]
    primary, secondary = labs
    prepare_private_directory(primary.dir.parent)
    with ExitStack() as reservations:
        for lab in labs:
            require(reservations.enter_context(lab.try_lock_name()) and not lab.dir.exists(),
                    "choose two fresh lab names")
        if args.evidence:
            require(not any(args.evidence.resolve().is_relative_to(lab.dir) for lab in labs),
                    "evidence must stay outside the lab directories")
            args.evidence.mkdir(parents=True, exist_ok=True)
        other = Smoke(secondary, args.bin, args.rex, backend=args.backend, api_revision=args.api_revision)
        smoke = ReceiptLab(primary, args, other)
        with ExitStack() as teardown:
            for fixture in (other, smoke):
                fixture.lab.dir.mkdir(mode=0o700)
                teardown.callback(finish, fixture)
            kit._server_start(secondary, args.rex)
            for label in (other.SESSION, CANARIES["session"]):
                other.cli(["new", label, "-c", str(secondary.home)])
            kit.relay_start(secondary, audit_resume=True)
            cases = args.only or ("lost-reply", "quiet", "data", "control", "restart", "held", "observer", "hosts")
            if "lost-reply" in cases:
                lost_reply.exercise(smoke, smoke.cut_checkpoint)
                smoke.publish("lost-reply", smoke.cut_phases)
            else:
                smoke.start({"toolbar_layout": "left", "sidebar_width": 320}, relay=True)
                smoke.live()
                smoke.ui = ReceiptUI(smoke)
            for case in cases:
                if case == "lost-reply":
                    continue
                if case in ("data", "control"):
                    smoke.stall(case)
                else:
                    {"quiet": smoke.quiet, "restart": smoke.restart_relay, "held": smoke.held_reply,
                     "observer": smoke.observer, "hosts": smoke.hosts}[case]()


def finish(smoke):
    require(smoke.finish() == 0, "private lab teardown incomplete")
    shutil.rmtree(smoke.lab.dir)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="fresh lab name, also reserves NAME-observer")
    parser.add_argument("--rex", required=True, type=lambda v: str(Path(v).resolve()))
    parser.add_argument("--bin", required=True, type=lambda v: str(Path(v).resolve()))
    parser.add_argument("--backend", choices=("x11", "gnome"), required=True)
    parser.add_argument("--x11-display", help="explicit private Xvfb display for parallel lab runs")
    parser.add_argument("--api-revision", type=kit.api_revision, required=True)
    parser.add_argument("--only", nargs="+", choices=(
        "lost-reply", "quiet", "data", "control", "restart", "held", "observer", "hosts"))
    parser.add_argument("--evidence", type=Path, help="save synthetic UI stills after privacy checks")
    parser.add_argument("--expiry", action="store_true", help="include ten-minute expiry in the quiet case")
    args = parser.parse_args()
    if not re.fullmatch(r"[a-zA-Z0-9_-]+", args.name):
        parser.error("choose a lab name with letters, digits, hyphens or underscores")
    if any(Path(args.rex) == path.resolve() for path in (Path.home() / ".local/bin/rex", Path("/usr/bin/rex"))):
        parser.error("use a dedicated Rex build")

    def interrupted(signum, _frame):
        raise Failed(f"interrupted by signal {signum}")

    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, interrupted)
    try:
        run(args)
    except Failed as error:
        print(f"FAIL receipt qualification: {error}", file=sys.stderr)
        return 1
    except (OSError, subprocess.SubprocessError, SystemExit) as error:
        print(f"FAIL receipt qualification: {type(error).__name__}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
