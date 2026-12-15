"""Qualify one rex-gui window on two isolated Rex servers."""

import json
import mmap
import os
import re
import secrets
import shutil
import signal
import socket
import stat
import subprocess
import sys
import time
from contextlib import ExitStack, contextmanager, redirect_stderr, redirect_stdout
from dataclasses import dataclass
from pathlib import Path

import lab as kit
from core import is_installed_rex, is_workspace_title
from gnome import Gnome, WAYLAND_DISPLAY
from lost_reply import one_added, tree
from retention_soak import process_start, tab_rect
from smoke import Smoke, tailscale_fixture
from terminal_bench import BenchError, BenchLab, Events, child_exit, guard_socket_paths
from terminal_workload import marker, publish

SESSION = "junction"
REMOTE = "satellite"
TABS = ("atlas", "beacon")
SIZE = "1440x960"
SOAK_SECONDS = 1800
# Leave room for setup, one in-flight soak cycle, the idle tail and teardown.
RUN_SECONDS = {"baseline": 300, "outage": 1300, "handoff": 1300, "soak": 2040, "all": 2520}
COMMIT = r"[0-9a-f]{7,40}"
VERSION = r"[0-9]{1,5}\.[0-9]{1,5}\.[0-9]{1,12}(?:-(?:preview|snapshot|stable)\.[0-9]{1,12})?"
GUI_VERSION = re.compile(rf"rex-gui ({VERSION}) \(({COMMIT})(, modified)?\)")
PHASES = (
    "preflight", "reserve", "start-local", "start-remote", "fixtures", "open-window",
    "local-first-tab", "local-second-tab", "local-version", "anything", "remote-first-tab",
    "remote-second-tab", "remote-version", "cut-remote", "local-during-cut", "new-tab-during-cut",
    "local-input", "local-version-after-switch", "restore-remote", "remote-return", "remote-input",
    "remote-version-after-switch", "continuity", "cleanup",
    "outage-ready", "relay-reset", "stall-data", "stall-control", "stall-all", "healthy-local",
    "escape-local", "cut-local", "remote-fixture", "observe-offline", "passive-recovery",
    "passive-search", "select-recovered", "current-activity", "outage-continuity",
    "handoff-grant", "handoff-input", "handoff-local-api", "handoff-remote-api",
    "handoff-question", "handoff-create-unknown", "handoff-return",
    "handoff-create-confirmed", "handoff-switch-input", "handoff-continuity",
    "soak-ready", "soak-cut", "soak-local", "soak-observer", "soak-return",
    "soak-baseline", "soak-settled", "soak-idle",
)
REASONS = {
    "check-failed": "A check did not match what the lab expected.",
    "deadline": "The check did not finish in time.",
    "interrupted": "The run was interrupted.",
    "server-exited": "A lab server exited before it was ready. Check the dedicated Rex executable.",
    "executable": "Use executable files for rex-gui and both dedicated Rex builds, not installed Rex.",
    "gui-build": "Build rex-gui with terminal-bench and Git version information.",
    "outage-build": "Build rex-gui from this checkout with terminal-bench to run the outage case.",
    "clipboard-tool": "Install xsel for X11, or wl-copy and wl-paste for GNOME.",
    "clipboard-owner": "The private display lost the fixture clipboard before the paste.",
    "scratch": "Use private, executable scratch outside /tmp with short socket paths.",
    "output": "Choose a new or empty private output directory outside both labs.",
    "name": "Choose a lab name with letters, digits, hyphens or underscores.",
    "reserved": "One of the two labs already exists or is reserved. Choose a fresh name.",
    "fixture-replaced": "The original terminal fixture did not answer.",
    "revision": "The window or relay reported a different API revision. Check --expect-revisions.",
    "cleanup": "The lab could not confirm teardown. Check both lab names before running again.",
    "stall-evidence": "The relay did not show the expected stalled traffic and replacement connection.",
    "server-fixture": "The lab server did not show the expected terminal output or program status.",
    "wrong-target": "The window did not stay on the expected tab, or opened a connection to the other host.",
    "stale-tab": "The background tab did not show the expected title before and after the held reply.",
    "wrong-mark": "A tab did not show the expected activity mark.",
    "question": "The question did not stay with the host or caller that asked it.",
    "input-receipt": "Terminal input arrived out of order, more than once, or in a different pane.",
    "create-gate": "The staged create did not cross the relay once and lose its matching reply.",
    "create-count": "The authoritative inventory or relay had an unexpected create.",
    "handoff-capability": "The selected revision did not show the expected capability.",
    "soak-topology": "The original processes, attachments, panes or fixture receipts did not match.",
    "soak-resources": "A required resource sample was missing or inconsistent.",
    "network-namespace": "The routed case needs ip and a new user and network namespace.",
    "path-wake": "The observer did not follow the expected path or timer timing.",
}
ENUMS = {
    "phase": PHASES, "outcome": ("start", "pass", "fail", "observed"),
    "role": ("A", "B", "GUI"), "target": ("A1", "A2", "A3", "B1", "B2", "B3", "B4"),
    "reason": REASONS, "backend": ("x11", "gnome"), "case": ("baseline", "outage", "handoff", "soak", "all"),
    "note": ("reconnecting", "offline", "online"), "view": ("held", "fresh"),
    "result": ("confirmed", "refused", "unknown"), "create_key": ("present", "absent"),
    "cycle_kind": ("recovery", "healthy"),
}
NUMBERS = {"elapsed_ms", "paint_ms", "outage_ms", "expected_revision", "revision", "welcome_revision",
           "tabs", "panes", "bytes", "switch_ms", "new_tab_ms", "input_ms", "attention_ms", "ack_ms",
           "metadata_ms", "observer_open_ms", "view_release_ms", "signal_to_open_ms", "signal_to_fresh_ms",
           "stalls", "replacement_control", "replacement_data", "creates", "replies", "reads", "cycle"}
DELTAS = {"switch_delta_ms", "new_tab_delta_ms", "input_delta_ms", "paint_delta_ms", "attention_delta_ms", "ack_delta_ms"}


class CheckFailed(Exception):
    pass


def require(ok, reason="check-failed"):
    if not ok:
        raise CheckFailed(reason)


def evidence_row(phase, outcome, **facts):
    row = {"phase": phase, "outcome": outcome, **facts}
    for key, value in row.items():
        if key in ENUMS:
            valid = isinstance(value, str) and value in ENUMS[key]
        elif key in NUMBERS | DELTAS:
            valid = type(value) is int and (-(1_000_000) if key in DELTAS else 0) <= value <= 1_000_000
        elif key in ("version", "commit"):
            valid = isinstance(value, str) and re.fullmatch(VERSION if key == "version" else COMMIT, value)
        elif key == "modified":
            valid = type(value) is bool
        else:
            valid = False
        require(valid)
    return row


class Evidence:
    def __init__(self, args, stream):
        self.stream, self.file = stream, None
        self.backend, self.case = args.backend, args.case
        self.last = None

    def emit(self, phase, outcome, **facts):
        row = evidence_row(phase, outcome, backend=self.backend, case=self.case, **facts)
        line = json.dumps(row, sort_keys=True)
        # The output directory can be absent for a failed preflight or reservation.
        print(line, file=self.stream, flush=True)
        if self.file is not None:
            try:
                print(line, file=self.file, flush=True)
            except OSError as error:
                self.file = None
                raise CheckFailed("output") from error
        if outcome in ("pass", "observed"):
            self.last = line

    def fail(self, phase, reason, **facts):
        try:
            self.emit(phase, "fail", reason=reason, **facts)
        except CheckFailed:
            print(REASONS["output"], file=self.stream, flush=True)
        print(REASONS[reason], file=self.stream, flush=True)
        print(f"Last observation: {self.last or 'none'}", file=self.stream, flush=True)


class Watchdog:
    """One monotonic run limit and a shorter interruptible deadline per phase."""

    def __init__(self, total=300):
        self.end = time.monotonic() + total
        self.deadline = self.end
        self.protected = False
        self.pending = None
        self.stopping = False

    def __enter__(self):
        self.handlers = {sig: signal.signal(sig, self.interrupt)
                         for sig in (signal.SIGALRM, signal.SIGINT, signal.SIGTERM, signal.SIGHUP)}
        return self

    def __exit__(self, *_):
        signal.setitimer(signal.ITIMER_REAL, 0)
        for sig, old in self.handlers.items():
            signal.signal(sig, old)

    def interrupt(self, sig, _frame):
        if not self.stopping:
            self.pending = "deadline" if sig == signal.SIGALRM else "interrupted"
            if not self.protected:
                raise CheckFailed(self.pending)

    def remaining(self):
        remaining = self.deadline - time.monotonic()
        require(remaining > 0, "deadline")
        return remaining

    @contextmanager
    def limit(self, seconds):
        self.deadline = min(self.end, time.monotonic() + seconds)
        signal.setitimer(signal.ITIMER_REAL, self.remaining())
        try:
            yield
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)

    @contextmanager
    def protect(self):
        # A signal must not land between creating a resource and recording ownership.
        self.protected = True
        try:
            yield
        finally:
            self.protected = False
            if self.pending is not None and not self.stopping:
                raise CheckFailed(self.pending)

    def wait(self, read):
        while True:
            self.remaining()
            if result := read():
                return result
            time.sleep(0.05)

    def command(self, argv, env, *, allow_empty=False):
        reply = subprocess.run(argv, env=env, capture_output=True, text=True, timeout=min(self.remaining(), 6))
        if allow_empty and reply.returncode != 0:
            return ""
        require(reply.returncode == 0)
        return reply.stdout


class PairLab(BenchLab):
    def __init__(self, name, watchdog):
        super().__init__(name)
        self.watchdog = watchdog

    def spawn(self, *args, **kwargs):
        with self.watchdog.protect():
            return super().spawn(*args, **kwargs)

    def stop(self, role):
        with self.watchdog.protect():
            self.reap(role)

    def forget(self, role, pid):
        # Xvfb's launcher is the waiter if startup fails before readiness.
        child = self.children.get(role)
        if child and child.pid == pid and child.returncode is not None:
            del self.children[role]
        super().forget(role, pid)


def dedicated_executable(value, *, rex=False):
    path = Path(value).resolve(strict=True)
    require(path.is_file() and os.access(path, os.X_OK), "executable")
    if rex:
        require(not is_installed_rex(path), "executable")
    return str(path)


def outside_profile(path):
    config = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    return all(not path.is_relative_to((base / "rex-gui").resolve()) for base in (config, Path.home() / ".config"))


def safe_scratch(labs):
    root = labs[0].dir.parent
    require(outside_profile(root.resolve()), "scratch")
    root.mkdir(mode=0o700, exist_ok=True)
    # flock uses persistent lock inodes; do not follow a shared or redirected lock directory.
    for path in (root, root / ".locks"):
        if os.path.lexists(path):
            info = path.lstat()
            require(stat.S_ISDIR(info.st_mode) and info.st_uid == os.geteuid() and not info.st_mode & 0o077,
                    "scratch")


def output_directory(value, labs):
    out = Path(value).resolve()
    require(outside_profile(out) and all(not out.is_relative_to(lab.dir) and not lab.dir.is_relative_to(out)
                                        for lab in labs), "output")
    if out.exists():
        info = out.stat()
        require(out.is_dir() and info.st_uid == os.geteuid() and not info.st_mode & 0o077
                and not any(out.iterdir()), "output")
    else:
        require(out.parent.is_dir(), "output")
    return out


def reserve(labs, locks):
    for lab in sorted(labs, key=lambda lab: lab.name):
        require(locks.enter_context(lab.try_lock_name()), "reserved")
    require(not any(os.path.lexists(lab.dir) for lab in labs), "reserved")


@dataclass(frozen=True)
class Identity:
    host: str
    instance: str
    session: str


@dataclass(frozen=True)
class Target:
    identity: Identity
    window: str
    block: str


def row_id(lab, remote, kind, wire_id, *, tcp_port=None):
    address = f"http://127.0.0.1:{tcp_port}" if remote and tcp_port else str(lab.relay_sock if remote else lab.sock)
    return f"host:{len(address.encode())}:{address}:{kind}:{wire_id}"


def fixture_layout(directory, cwd):
    fixture = Path(__file__).with_name("multi_host_pty.py").resolve()
    return {"block": {"flavor": "com.superlogical.terminal.shell", "options": {
        "command": [sys.executable, "-I", "-B", str(fixture), str(directory)], "cwd": str(cwd),
    }}}


class Host:
    def __init__(self, lab, rex, role, watchdog):
        self.lab, self.rex, self.role, self.watchdog = lab, rex, role, watchdog
        self.targets = []

    def cli(self, *args):
        # Every oracle bypasses B's relay, even while it is down.
        return self.watchdog.command(self.argv(*args), self.lab.env())

    def argv(self, *args):
        return [self.rex, "-S", kit.endpoint(self.lab, False), "--autostart=false", *args]

    def api(self, method, params=None):
        return json.loads(self.cli("api", "call", method, *([json.dumps(params)] if params is not None else [])))

    def start(self, config=None):
        if config is not None:
            (self.lab.dir / "init.lua").write_text(config)
        try:
            kit._server_start(self.lab, self.rex, restore=False)
        except SystemExit:
            child = self.lab.children.get("server")
            require(child is None or child_exit(child) is None, "server-exited")
            raise
        require(child_exit(self.lab.children["server"]) is None, "server-exited")
        value = self.api("server.version")
        self.version, self.commit = value["rex_version"], value["commit"]
        return {"version": self.version, "commit": self.commit}

    def identity_now(self, session):
        status = self.api("server.status")
        require(all(isinstance(status[k], str) and status[k] for k in ("host_id", "instance_id")))
        return Identity(status["host_id"], status["instance_id"], session)

    def seed(self):
        windows = []
        self.directories = []
        for index, label in enumerate(TABS, 1):
            directory = self.lab.dir / f"pty-{index}"
            directory.mkdir(mode=0o700)
            self.directories.append(directory)
            windows.append({"window_label": label, "layout": fixture_layout(directory, self.lab.home)})
        made = self.api("session.create", {"label": SESSION, "initial_windows": windows})
        self.identity = self.identity_now(made["session_id"])
        for window in made["initial_windows"]:
            (block,) = window["block_ids"]
            self.targets.append(Target(self.identity, window["window_id"], block))
        require(len(self.targets) == 2)
        initial = {t.window: {t.block} for t in self.targets}
        self.api("session.focus_block", {"session_id": self.identity.session, "block_id": self.targets[0].block})
        require(self.inventory() == initial)
        require({w["label"] for w in self.view()["windows"]} == set(TABS))
        return initial

    def view(self):
        return json.loads(self.cli("session", "inspect", self.identity.session, "--json"))

    def inventory(self):
        sessions = json.loads(self.cli("session", "list", "--json"))["sessions"]
        require([(r["session_id"], r["label"]) for r in sessions] == [(self.identity.session, SESSION)])
        view = self.view()
        require(view["session_id"] == self.identity.session)
        tabs = tree(view)
        rows = json.loads(self.cli("block", "list", "-s", self.identity.session, "--json"))["blocks"]
        require(all(b["host_id"] == self.identity.host for b in rows))
        require({(b["window_id"], b["block_id"]) for b in rows} == {(w, b) for w in tabs for b in tabs[w]})
        return tabs

    def shows(self, target):
        view = self.view()
        if (target.identity != self.identity or view["session_id"] != target.identity.session
                or view["active_window_id"] != target.window):
            return False
        if not any(w["window_id"] == target.window and w["focused_block_id"] == target.block for w in view["windows"]):
            return False
        clients = json.loads(self.cli("client", "list", "--json"))["clients"]
        return any(c["info"]["name"] == "rex-gui" and c["connection_state"] == "connected"
                   and target.identity.session in c.get("session_ids", []) for c in clients)

    def capture(self, target):
        return self.cli("capture", "-s", target.identity.session, "-b", target.block, "--trim")


def read_receipt(directory):
    try:
        return json.loads((directory / "receipt").read_text())
    except FileNotFoundError:
        return None


@dataclass
class Fixture:
    directory: Path
    nonce: str
    sequence: int = 0

    def receipt(self):
        row = read_receipt(self.directory)
        require(row is not None and row["nonce"] == self.nonce, "fixture-replaced")
        return row

    def paint(self, token, *, state=None, on_key=False):
        self.receipt()
        self.sequence += 1
        publish(self.directory / "paint", [self.nonce, self.sequence, token, state, on_key])


def welcome_for_attachment(trace):
    # The passive sidebar has its own control connection; its welcome alone is not proof.
    attaches = [int(c) for c in re.findall(r"conn (\d+) control up request session\.attach block=-$", trace, re.M)]
    welcomes = {int(c): int(r) for c, r in re.findall(r"conn (\d+) control down welcome r(\d+)$", trace, re.M)}
    return welcomes.get(attaches[-1]) if attaches else None


class Baseline:
    def __init__(self, args, watchdog, report, a, b, binary, tcp_port=None):
        self.args, self.watchdog, self.report = args, watchdog, report
        self.a, self.b = a, b
        self.smoke = Smoke(a.lab, binary, a.rex, backend=args.backend, api_revision=args.api_revision)
        self.fixtures = {}
        self.tokens = set()
        self.audit = b.lab.dir / "logs" / "relay.log"
        self.phase = "reserve"
        self.phase_context = {}
        self.tcp_port = tcp_port

    @contextmanager
    def step(self, phase, *, seconds=15, **facts):
        self.phase = phase
        self.phase_context = facts.copy()
        self.report.emit(phase, "start", **facts)
        start = time.monotonic()
        with self.watchdog.limit(seconds):
            yield facts
        self.report.emit(phase, "pass", elapsed_ms=round((time.monotonic() - start) * 1000), **facts)

    def open_window(self):
        smoke, lab = self.smoke, self.a.lab
        reported = self.watchdog.command([smoke.binary, "--version"], lab.env()).strip()
        # Copy Version Info names the build without the libghostty-vt suffix.
        gui_version = reported.split(" libghostty-vt ", 1)[0]
        version = GUI_VERSION.fullmatch(gui_version)
        require(version, "gui-build")
        self.report.emit(self.phase, "observed", role="GUI", version=version[1], commit=version[2],
                         modified=bool(version[3]))
        self.gui_version = gui_version
        if smoke.backend == "gnome":
            Gnome(lab, eval_timeout=5).start(SIZE)
            smoke.display = Gnome(lab, eval_timeout=5)
            require(lab.load()["dbus"].split(",", 1)[0] == f"unix:path={lab.run}/bus")
        else:
            kit.x11_start(lab, getattr(self.args, "x11_display", None), SIZE)
            smoke.display = smoke.display_connection.enter_context(kit.backend(lab))
            smoke.display_connection.callback(smoke.display.release_held)
        self.clipboard_env = lab.env(**kit.display_env(lab))
        trace = lab.dir / "logs" / "paint.events"
        trace.touch(exist_ok=False)
        self.events = Events(trace)
        peer = kit.endpoint(self.b.lab, True) if self.tcp_port is None else f"http://127.0.0.1:{self.tcp_port}"
        kit.gui_start(lab, smoke.binary, self.a.identity.session, False, json.dumps({
            "toolbar_layout": "left", "sidebar_width": 320, "script_questions_version": 1,
            "remote_hosts": [{"id": "lab-remote", "name": REMOTE, "address": peer}],
        }), False, "off", smoke.bounds.path, api_revision=smoke.api_revision,
            gui_path=tailscale_fixture(lab.dir), terminal_trace=trace)
        self.gui = lab.children["gui"]
        self.gui_start = process_start(self.gui.pid)
        window = smoke.rex_window()
        smoke.display.activate(window)
        if smoke.backend == "gnome":
            x, y, w, h = smoke.display.window_buffer_rect(window)
            smoke.place = (x, y)
            park = f"move:{x + 3 * w // 4},{y + h // 2}"
            smoke.keys(park, park)
        else:
            smoke.place = smoke.display.window_place(window)
        self.wait_bound("toolbar-new-tab")

    def wait_bound(self, key):
        return self.watchdog.wait(lambda: self.smoke.bounds.read().get(key))

    def tab_row(self, host, target):
        session = target.identity.session
        header = row_id(host.lab, host is self.b, "s", session, tcp_port=self.tcp_port)
        return tab_rect(self.smoke.bounds.read(), header, session, target.window)

    def wait_tab(self, host, target):
        return self.watchdog.wait(lambda: self.tab_row(host, target))

    def shown(self, host, target):
        self.wait_bound("pane-split-right:" + target.block)
        self.watchdog.wait(lambda: host.shows(target))

    def click(self, key):
        self.smoke.click_rect(self.wait_bound(key))

    def select(self, host, target):
        self.smoke.click_rect(self.wait_tab(host, target))
        self.shown(host, target)

    def search(self, target):
        self.smoke.keys("ctrl+shift+o")
        self.wait_bound("palette")
        # Only B's second tab matches all three words; the session and both tab
        # names also exist on A. Prove the single filtered row's exact destination.
        self.smoke.keys(f"text:{SESSION} {REMOTE} {TABS[1]}")
        row = self.watchdog.wait(lambda: self.only_result(self.smoke.bounds.read()))
        self.smoke.click_rect(row)
        self.watchdog.wait(lambda: "palette" not in self.smoke.bounds.read())
        self.shown(self.b, target)

    @staticmethod
    def only_result(bounds):
        rows = [rect for key, rect in bounds.items() if re.fullmatch(r"palette-row-\d+", key)]
        return rows[0] if len(rows) == 1 else None

    def token(self):
        token = secrets.randbelow(100_000_000)
        while token in self.tokens:
            token = secrets.randbelow(100_000_000)
        self.tokens.add(token)
        return token

    def paint(self, host, target):
        fixture = self.fixtures[target]
        token = self.token()
        start = time.monotonic_ns()
        fixture.paint(token)
        self.watchdog.wait(lambda: fixture.receipt()["sequence"] == fixture.sequence)
        self.watchdog.wait(lambda: marker(token).decode("ascii") in host.capture(target))
        # A server capture cannot stand for a frame drawn by the active window.
        (painted,) = self.watchdog.wait(lambda: self.events.painted_after([token], start))
        self.shown(host, target)
        return (painted - start) // 1_000_000

    def key(self, host, target):
        before = self.receipts()
        self.select(host, target)
        self.smoke.keys("x")
        self.watchdog.wait(lambda: self.fixtures[target].receipt()["received"] > before[target])
        before[target] += 1
        require(self.receipts() == before)

    def receipts(self):
        return {target: fixture.receipt()["received"] for target, fixture in self.fixtures.items()}

    def revision(self, host, target, facts):
        self.shown(host, target)
        if self.smoke.backend == "gnome":
            clear, read = ["wl-copy", "--clear"], ["wl-paste", "--no-newline"]
        else:
            clear, read = ["xsel", "--clipboard", "--clear"], ["xsel", "--clipboard", "--output"]
        command = self.watchdog.command
        command(clear, self.clipboard_env)
        self.watchdog.wait(lambda: not command(read, self.clipboard_env, allow_empty=True).strip())
        self.smoke.keys("ctrl+shift+p")
        self.wait_bound("palette")
        self.smoke.keys("text:Copy Version Info", "enter")
        self.watchdog.wait(lambda: "palette" not in self.smoke.bounds.read())
        value = self.watchdog.wait(lambda: command(read, self.clipboard_env, allow_empty=True).strip())
        lines = value.splitlines()
        require(len(lines) == 3 and lines[0].startswith(self.gui_version + ", API "))
        build = re.fullmatch(rf"Rex ({VERSION}) \(API r\d+, [a-z0-9_]+, ({COMMIT})\)", lines[1])
        require(build and build[1] == host.version and build[2] == host.commit[:7])
        negotiated = re.fullmatch(r"Negotiated API r(\d+) \(server supports r\d+–r\d+\)", lines[2])
        require(negotiated)
        actual = {"revision": int(negotiated[1])}
        if host is self.b:
            def welcome():
                with self.audit.open() as stream:
                    stream.seek(self.audit_offset)
                    return welcome_for_attachment(stream.read())
            actual["welcome_revision"] = self.watchdog.wait(welcome)
        self.report.emit(self.phase, "observed", **facts, **actual)
        require(all(r == facts["expected_revision"] for r in actual.values()), "revision")
        facts.update(actual)

    def relay_start(self, *, hold=None):
        self.audit_offset = self.audit.stat().st_size if self.audit.exists() else 0
        kit.relay_start(self.b.lab, audit_resume=True, hold=hold, tcp_port=self.tcp_port)

    def routed_change(self, action):
        require(self.tcp_port is not None, "network-namespace")
        self.watchdog.command(["ip", "-4", "route", action, "198.18.0.0/24", "dev", "lo"], os.environ)

    def prepare(self):
        a, b = self.a, self.b
        configs = {}
        if self.args.case in ("handoff", "all"):
            from multi_host_handoff import question_config

            configs = {host.role: question_config(host.role) for host in (a, b)}
        with self.step("start-local", seconds=28, role="A") as facts:
            facts.update(a.start(configs.get("A")))
        with self.step("start-remote", seconds=28, role="B") as facts:
            facts.update(b.start(configs.get("B")))
        with self.step("fixtures", seconds=20):
            original = {host.role: host.seed() for host in (a, b)}
            require(a.identity.host != b.identity.host and a.identity.instance != b.identity.instance)
            for host in (a, b):
                for target, directory in zip(host.targets, host.directories, strict=True):
                    receipt = self.watchdog.wait(lambda: read_receipt(directory))
                    self.fixtures[target] = Fixture(directory, receipt["nonce"])
            require(len({f.nonce for f in self.fixtures.values()}) == 4)
            require(not any(self.receipts().values()))
            self.relay_start()
        with self.step("open-window", seconds=65):
            self.open_window()
        return original

    def run(self):
        original = self.prepare()
        if self.args.case in ("baseline", "all"):
            self.baseline(original)
        if self.args.case in ("outage", "all"):
            from multi_host_outage import Outage

            Outage(self).run()
        if self.args.case in ("handoff", "all"):
            from multi_host_handoff import Handoff

            Handoff(self).run()
        if self.args.case in ("soak", "all"):
            from multi_host_soak import Soak

            Soak(self, original).run()

    def baseline(self, original):
        a, b = self.a, self.b
        a1, a2 = a.targets
        b1, b2 = b.targets
        expected_a, expected_b = self.args.expect_revisions
        for phase, host, target, tag in (("local-first-tab", a, a1, "A1"), ("local-second-tab", a, a2, "A2")):
            with self.step(phase, role=host.role, target=tag) as facts:
                self.select(host, target)
                facts["paint_ms"] = self.paint(host, target)
        with self.step("local-version", role="A", expected_revision=expected_a) as facts:
            self.revision(a, a2, facts)
        with self.step("anything", role="B", target="B2") as facts:
            self.wait_tab(b, b2)
            self.search(b2)
            facts["paint_ms"] = self.paint(b, b2)
        for phase, target, tag in (("remote-first-tab", b1, "B1"), ("remote-second-tab", b2, "B2")):
            with self.step(phase, role="B", target=tag) as facts:
                self.select(b, target)
                facts["paint_ms"] = self.paint(b, target)
        with self.step("remote-version", role="B", expected_revision=expected_b) as facts:
            self.revision(b, b2, facts)
        with self.step("cut-remote", role="B"):
            b.lab.stop("relay")
            b.lab.relay_sock.unlink()
            cut_at = time.monotonic()
        with self.step("local-during-cut", role="A", target="A1") as facts:
            self.select(a, a1)
            facts["paint_ms"] = self.paint(a, a1)
        with self.step("new-tab-during-cut", role="A", target="A3") as facts:
            self.click("toolbar-new-tab")

            def changed():
                tabs = a.inventory()
                return tabs if tabs != original["A"] else None

            after_a = self.watchdog.wait(changed)
            window, block = one_added(original["A"], after_a)
            new = Target(a.identity, window, block)
            self.wait_tab(a, new)
            self.shown(a, new)
            require(b.inventory() == original["B"])
            facts.update(tabs=len(after_a), panes=sum(map(len, after_a.values())))
        with self.step("local-input", role="A", target="A1") as facts:
            self.key(a, a1)
            facts.update(bytes=1, paint_ms=self.paint(a, a1))
            require(not b.lab.relay_sock.exists() and not b.lab.running("relay"))
        with self.step("local-version-after-switch", role="A", expected_revision=expected_a) as facts:
            self.revision(a, a1, facts)
        with self.step("restore-remote", role="B") as facts:
            self.relay_start()
            facts["outage_ms"] = round((time.monotonic() - cut_at) * 1000)
        with self.step("remote-return", role="B", target="B2") as facts:
            self.select(b, b2)
            facts["paint_ms"] = self.paint(b, b2)
        with self.step("remote-input", role="B", target="B2") as facts:
            self.key(b, b2)
            facts.update(bytes=1, paint_ms=self.paint(b, b2))
        with self.step("remote-version-after-switch", role="B", expected_revision=expected_b) as facts:
            self.revision(b, b2, facts)
        with self.step("continuity"):
            require(a.lab.children.get("gui") is self.gui and child_exit(self.gui) is None
                    and process_start(self.gui.pid) == self.gui_start)
            require(sum(map(is_workspace_title, self.smoke.windows())) == 1)
            for host, expected in ((a, after_a), (b, original["B"])):
                require(host.identity_now(host.identity.session) == host.identity and host.inventory() == expected)
                self.report.emit(self.phase, "observed", role=host.role,
                                 tabs=len(expected), panes=sum(map(len, expected.values())))
            require(self.receipts() == {a1: 1, a2: 0, b1: 0, b2: 1})
            require(all(f.receipt()["sequence"] == f.sequence for f in self.fixtures.values()))


def cleanup(owned, baseline):
    ok = True

    def attempt(action):
        nonlocal ok
        try:
            action()
        except (Exception, SystemExit):
            ok = False

    for role in ("question", "clipboard", "gui", "display-connection", "gnome-shell", "dbus", "xvfb", "relay", "server"):
        if role == "display-connection":
            if baseline is not None:
                attempt(baseline.smoke.display_connection.close)
        else:
            for lab in reversed(owned):
                attempt(lambda: lab.stop(role))
    def remove(lab):
        require(not lab.children and not lab.leftovers(), "cleanup")
        shutil.rmtree(lab.dir)

    for lab in reversed(owned):
        attempt(lambda: remove(lab))
    return ok


def reason_for(error):
    if isinstance(error, CheckFailed) and len(error.args) == 1:
        code = error.args[0]
        if isinstance(code, str) and code in REASONS:
            return code
    if isinstance(error, SystemExit) and error.code in (128 + signal.SIGINT, 128 + signal.SIGTERM):
        return "interrupted"
    if isinstance(error, subprocess.TimeoutExpired):
        return "deadline"
    return "check-failed"


def validate_options(parser, args):
    if args.api_revision is not None and args.api_revision > kit.API_MAX_REVISION:
        parser.error(f"--api-revision must be between {kit.API_MIN_REVISION} and {kit.API_MAX_REVISION}")
    if args.expect_path_wake and args.case not in ("outage", "all"):
        parser.error("--expect-path-wake requires an outage case")
    if args.x11_display and args.backend != "x11":
        parser.error("--x11-display requires --backend x11")
    if args.case not in ("soak", "all") and (args.cycles is not None or args.seconds is not None or args.no_fault):
        parser.error("--cycles, --seconds and --no-fault require a soak case")
    if args.cycles is not None and (args.cycles <= 0 or args.seconds is not None):
        parser.error("--cycles must be positive and cannot be combined with --seconds")
    if args.seconds is not None and not 1 <= args.seconds <= SOAK_SECONDS:
        parser.error(f"--seconds must be between 1 and {SOAK_SECONDS}")


def run_in_network_namespace(args):
    if args.case != "outage":
        raise SystemExit("--routed-path requires --case outage")
    if not shutil.which("unshare") or not shutil.which("ip"):
        raise SystemExit(REASONS["network-namespace"])
    entry = ("import argparse, json, sys;"
             "sys.path.insert(0, sys.argv[1]);"
             "from multi_host import run;"
             "args = argparse.Namespace(**json.loads(sys.argv[2]));"
             "sys.exit(run(args.name, args, outside_net=sys.argv[3]))")
    os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--net", "--",
                        sys.executable, "-I", "-B", "-c", entry, str(Path(__file__).resolve().parent),
                        json.dumps(vars(args)), os.readlink("/proc/self/ns/net")])


def run(name, args, *, outside_net=None):
    report = Evidence(args, sys.stdout)
    phase = "preflight"
    owned, baseline = [], None
    failed = False
    old_umask = os.umask(0o077)
    try:
        with Watchdog(total=RUN_SECONDS[args.case]) as watchdog, ExitStack() as locks, \
                open(os.devnull, "w") as sink, \
                redirect_stdout(sink), redirect_stderr(sink):
            try:
                with watchdog.limit(8):
                    tcp_port = None
                    if args.routed_path:
                        require(outside_net and os.readlink("/proc/self/ns/net") != outside_net, "network-namespace")
                        watchdog.command(["ip", "link", "set", "lo", "up"], os.environ)
                        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
                            probe.bind(("127.0.0.1", 0))
                            tcp_port = probe.getsockname()[1]
                    require(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]*", name), "name")
                    a, b = PairLab(name + "-a", watchdog), PairLab(name + "-b", watchdog)
                    labs = (a, b)
                    require(a.dir != b.dir, "scratch")
                    safe_scratch(labs)
                    try:
                        for item in labs:
                            guard_socket_paths(item)
                            require(len(os.fsencode(item.rex_run / "login-server.sock")) <= 107, "scratch")
                            require(len(os.fsencode(item.run / WAYLAND_DISPLAY)) <= 107, "scratch")
                    except BenchError as error:
                        raise CheckFailed("scratch") from error
                    out = output_directory(args.out, labs)
                    try:
                        binary = dedicated_executable(args.bin)
                        rexes = [dedicated_executable(path, rex=True) for path in (args.local_rex, args.remote_rex)]
                    except OSError as error:
                        raise CheckFailed("executable") from error
                    with open(binary, "rb") as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as elf:
                        require(all(elf.find(env) >= 0 for env in (b"REX_RUNTIME_DIR", b"REX_TERM_BENCH_LOG")), "gui-build")
                        if args.case in ("outage", "all"):
                            require(elf.find(b"front-activity") >= 0, "outage-build")
                        if args.case in ("handoff", "all"):
                            require(elf.find(b"handoff-input") >= 0, "gui-build")
                    require(shutil.which("xsel") if args.backend == "x11" else
                            shutil.which("wl-copy") and shutil.which("wl-paste"), "clipboard-tool")
                    phase = "reserve"
                    reserve(labs, locks)
                    with watchdog.protect():
                        out.mkdir(mode=0o700, exist_ok=True)
                        report.file = locks.enter_context((out / f"{args.case}.jsonl").open("x"))
                        for item in labs:
                            item.dir.mkdir(mode=0o700)
                            owned.append(item)
                            item.make()
                baseline = Baseline(args, watchdog, report, Host(a, rexes[0], "A", watchdog),
                                    Host(b, rexes[1], "B", watchdog), binary, tcp_port)
                baseline.run()
            except (Exception, SystemExit) as error:
                watchdog.stopping = failed = True
                if baseline:
                    report.fail(baseline.phase, reason_for(error), **baseline.phase_context)
                else:
                    report.fail(phase, reason_for(error))
            finally:
                watchdog.stopping = True
                if owned:
                    if cleanup(owned, baseline):
                        try:
                            report.emit("cleanup", "pass")
                        except CheckFailed:
                            failed = True
                            report.fail("cleanup", "output")
                    else:
                        failed = True
                        report.fail("cleanup", "cleanup")
    finally:
        os.umask(old_umask)
    return int(failed)
