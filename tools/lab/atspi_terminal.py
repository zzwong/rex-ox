#!/usr/bin/env -S python3 -I -B
"""Qualify the remote terminal privacy signal on an isolated Rex/AT-SPI lab."""

import argparse
from contextlib import redirect_stdout
from dataclasses import dataclass
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit
from atspi_probe import PrivateAtspi, walk
from core import WORKSPACE_TITLE, WORKSPACE_TITLES_WITH_LEGACY
from gnome import Gnome
from smoke import Smoke, tailscale_fixture
from terminal_privacy_fixture import INPUT, MARKER, publish


class QualificationLab(kit.Lab):
    def env(self, **extra):
        # Do not inherit diagnostics that could record data outside this lab.
        env = {k: v for k, v in super().env().items()
               if (not k.startswith("REX_") or k == "REX_RUNTIME_DIR") and k not in ("RUST_LOG", "G_MESSAGES_DEBUG")}
        return env | {k: str(v) for k, v in extra.items()}


class CheckFailed(Exception):
    pass


def require(condition, check):
    if not condition:
        raise CheckFailed(check)


@dataclass(frozen=True)
class Sample:
    revision: int
    window: int
    generation: int
    output: int
    connection: int
    tick: int
    a11y: bool
    active: bool
    keyboard: bool
    chosen: bool
    askpass: bool
    find: bool
    palette: bool
    selected: bool
    known: bool
    password: bool
    cursor: bool
    alternate: bool

    @classmethod
    def parse(cls, row):
        cells = list(map(int, row.split()))
        if len(cells) != 18 or any(v < 0 for v in cells[:6]) or any(v not in (0, 1) for v in cells[6:]):
            raise ValueError("invalid mirror sample")
        return cls(*cells[:6], *map(bool, cells[6:]))


def compare(ground_truth, samples):
    """Missing, ambiguous, or late does not qualify this signal."""
    password = ground_truth["canonical"] and not ground_truth["echo"]
    bits = [s.password for s in samples if s.known]
    return {
        "canonical": ground_truth["canonical"],
        "echo": ground_truth["echo"],
        "input_received": ground_truth["received"],
        "samples": len(samples),
        "unknown": len(samples) - len(bits),
        "password": sum(bits),
        "password_transitions": sum(a != b for a, b in zip(bits, bits[1:])),
        "cursor_visible": sum(s.cursor for s in samples),
        "alternate": sum(s.alternate for s in samples),
        "signal_matches": len(bits) == len(samples) > 0 and all(bit == password for bit in bits),
    }


class TerminalTree:
    def __init__(self, bus):
        self.bus = bus
        self.pid = None
        self.focus_events = 0
        self.text_events = 0
        self.marker_events = 0
        self.event_errors = 0
        self.listeners = []
        for kind in ("object:state-changed:focused", "object:text-changed", "object:text-caret-moved",
                     "object:text-selection-changed", "object:property-change", "object:children-changed"):
            listener = bus.atspi.EventListener.new(self.event)
            require(listener.register(kind), "event_listener_registered")
            self.listeners.append((listener, kind))

    def close(self):
        for listener, kind in self.listeners:
            listener.deregister(kind)

    def event(self, event):
        try:
            # sender is the application; a removal can leave source defunct.
            if self.pid is None or event.sender is None or event.sender.get_process_id() != self.pid:
                return
            if isinstance(event.any_data, str) and MARKER in event.any_data:
                self.marker_events += 1
            if event.type.startswith("object:state-changed:focused"):
                self.focus_events += 1
            if event.type.startswith("object:text"):
                state = event.source.get_state_set()
                editable = state is not None and state.contains(self.bus.atspi.StateType.EDITABLE)
                if not editable or event.source.get_role_name() in ("terminal", "document text"):
                    self.text_events += 1
        except Exception:
            # GObject cannot propagate a callback error to the driver. An
            # incomplete event check must never pass or print event data.
            self.event_errors += 1

    def read(self):
        app = self.bus.app(self.pid)
        require(app is not None, "gui_pid_on_registry")
        info = dict(panes=0, nodes=0, text_nodes=0, marker_nodes=0, selections=0, askpass=False,
                    editable_focused=False, toolbar=False)
        atspi = self.bus.atspi
        for node, in_panes in walk(app):
            role, name = node.get_role_name(), node.get_name() or ""
            info["nodes"] += 1
            info["panes"] += role in ("panel", "grouping") and name == "Panes"
            info["toolbar"] |= role in ("push button", "button") and name == "New Tab"
            info["askpass"] |= role == "dialog" and name == "ssh is asking"
            text = "Text" in node.get_interfaces()
            is_terminal = role in ("terminal", "document text") or (in_panes and (text or role == "text"))
            info["text_nodes"] += is_terminal
            if is_terminal and text:
                info["selections"] += atspi.Text.get_n_selections(node)
            state = node.get_state_set()
            info["editable_focused"] |= (text and state.contains(atspi.StateType.FOCUSED)
                                         and state.contains(atspi.StateType.EDITABLE))
            # Test payloads only in memory; don't ask for text from app-owned
            # inputs (in particular the masked input) or unexpected Text nodes.
            info["marker_nodes"] += any(MARKER in (value or "") for value in (name, node.get_description()))
        return info

    def denied(self):
        result = self.read()
        self.bus.dispatch()
        result.update(text_events=self.text_events, marker_events=self.marker_events, focus_events=self.focus_events,
                      event_errors=self.event_errors)
        require(not self.event_errors, "event_reads_complete")
        require(not any(result[k] for k in ("text_nodes", "marker_nodes", "selections", "text_events", "marker_events")),
                "terminal_absent_from_tree_and_events")
        require(result["panes"] > 0, "pane_group_readable")
        return result


class Qualification(Smoke):
    SESSION = "Qualification"

    def __init__(self, lab, args):
        super().__init__(lab, str(args.bin.resolve()), str(args.rex.resolve()),
                         backend=args.backend, api_revision=args.revision)
        self.args = args
        self.fixture = lab.dir / "fixture"
        self.samples = lab.run / "terminal-a11y.samples"
        self.sequence = 0
        self.offset = 0
        self.bus = self.tree = None
        self.report = {"revision": args.revision, "checkpoints": {}}

    def cli(self, args):
        # Don't echo argv, wire errors or output on failure.
        reply = subprocess.run(self.argv(args), env=self.lab.env(), capture_output=True, text=True, timeout=12)
        require(reply.returncode == 0, "lab_server_command_succeeded")
        return reply.stdout

    def setup(self):
        self.lab.make()
        self.fixture.mkdir()
        kit._server_start(self.lab, self.rex)
        python = str(Path(sys.executable).resolve())
        fixture = Path(__file__).resolve().with_name("terminal_privacy_fixture.py")

        def layout(argv):
            return {"block": {"flavor": "com.superlogical.terminal.shell",
                              "options": {"command": argv, "cwd": str(self.lab.home)}}}

        result = json.loads(self.cli(["api", "call", "session.create", json.dumps({
            "label": self.SESSION,
            "initial_windows": [{"window_label": "Qualification", "layout": {"split": {
                "direction": "horizontal",
                "before": layout([python, "-I", "-B", str(fixture), str(self.fixture)]),
                "after": layout(["/usr/bin/sleep", "3600"]),
            }}}],
        })]))
        self.session = result["session_id"]
        self.block, self.other = result["initial_windows"][0]["block_ids"]
        self.focus_block(self.block)
        self.wait_for("PTY fixture ready", lambda: (self.fixture / "truth").is_file())
        if self.backend == "gnome":
            Gnome(self.lab).start("1400x900")
        else:
            kit.x11_start(self.lab, None, "1280x800")
            path = self.lab.dir / "logs/dbus-address"
            with path.open("wb") as out:
                self.lab.spawn("dbus", ["/usr/bin/dbus-daemon", "--session", "--nofork", "--print-address=1",
                                        f"--address=unix:path={self.lab.run}/bus"], self.lab.env(), stdout=out)
            address = self.wait_for("private X11 session bus", lambda: path.read_text().strip())
            with self.lab.edit_state() as state:
                state["dbus"] = address
        self.display = self.display_connection.enter_context(kit.backend(self.lab))
        self.env = kit.display_env(self.lab) | {"DBUS_SESSION_BUS_ADDRESS": self.lab.load()["dbus"]}
        self.bus = PrivateAtspi(self.lab, self.env)
        self.bus.start(self.wait_for)
        self.bus.start_reader()
        self.tree = TerminalTree(self.bus)
        kit.relay_start(self.lab, audit_resume=False)
        self.launch()

    def launch(self):
        settings = self.lab.dir / "config/rex-gui/settings.json"
        settings.parent.mkdir(exist_ok=True)
        settings.write_text(json.dumps({"onboarded": True, "pane_headers": "never"}))
        self.samples.touch(mode=0o600, exist_ok=False)
        self.offset = 0
        env = self.lab.env(**self.env, REX_GUI_MOTION="off", REX_TERMINAL_A11Y_LAB=1,
                           PATH=tailscale_fixture(self.lab.dir), **kit.api_revision_env(self.api_revision))
        kit.configure_vulkan_driver(env, kit.lab_vulkan_driver())
        child = self.lab.spawn("gui", [self.binary, "-S", kit.endpoint(self.lab, True), self.SESSION], env)
        self.pid = child.pid
        self.tree.pid = child.pid
        titles = WORKSPACE_TITLES_WITH_LEGACY if self.args.baseline else WORKSPACE_TITLE
        self.display.wait_for_window(titles, child.pid)
        self.wait_for("GUI PID on private AT-SPI registry", lambda: self.bus.app(child.pid))
        self.wait_for("Panes group on private AT-SPI bus", lambda: self.tree.read()["panes"])

    def focus_block(self, block):
        self.cli(["api", "call", "session.focus_block", json.dumps({"session_id": self.session, "block_id": block})])
        self.wait_for("server focus", lambda: self.focused_block() == block)

    def move_fixture(self, step, *, key=False):
        self.sequence += 1
        publish(self.fixture / "command", [self.sequence, step])
        if key:
            self.keys(chr(INPUT[0]), "enter")
        return self.wait_for("PTY fixture acknowledgement", lambda: self.truth(self.sequence))

    def hidden_paste(self):
        value = "fixturepaste"
        if self.backend == "gnome":
            self.display.set_clipboard_text(value)
        else:
            env = self.lab.env(**self.env)
            self.lab.spawn("clipboard", ["sh", "-c", 'printf %s "$1" | xsel --clipboard --input --nodetach',
                                         "clipboard", value], env)
            self.wait_for("synthetic clipboard", lambda: subprocess.run(
                ["xsel", "--clipboard", "--output"], env=env, capture_output=True, timeout=2).stdout == value.encode())
        self.keys("ctrl+shift+v", "sleep:0.3", "enter")
        truth = self.move_fixture("paste")
        require(truth["received"], "hidden_paste_once")
        return truth

    def editor(self, main):
        self.sequence += 1
        publish(self.fixture / "command", [self.sequence, "editor"])
        self.sample(lambda s: s.generation == main.generation and s.alternate and s.keyboard)
        self.keys("i", "text:labedit", "esc", "text::wq", "enter")
        truth = self.wait_for("editor exit", lambda: self.truth(self.sequence))
        require(truth["received"], "editor_saved_once")
        row = self.sample(lambda s: s.generation == main.generation and not s.alternate)
        return self.measure("editor", truth, row)

    def truth(self, sequence):
        truth = json.loads((self.fixture / "truth").read_text())
        return truth if truth["sequence"] == sequence else None

    def read_samples(self):
        self.bus.dispatch()
        with self.samples.open() as file:
            file.seek(self.offset)
            rows = []
            while (row := file.readline()).endswith("\n"):
                self.offset = file.tell()
                rows.append(Sample.parse(row))
        return rows

    def sample(self, match):
        def read():
            return next((s for s in reversed(self.read_samples()) if match(s)), None)
        return self.wait_for("mirror checkpoint", read, timeout=10)

    def measure(self, label, truth, row, *, output=None):
        # Sample after the independent PTY acknowledgement and before the
        # next operation. Check the whole quiet interval, not its last paint.
        rows = self.read_samples()
        deadline = time.monotonic() + 0.4
        while time.monotonic() < deadline:
            time.sleep(0.025)
            rows.extend(self.read_samples())
        rows = [s for s in rows if (s.window, s.generation, s.connection) == (row.window, row.generation, row.connection)
                and s.tick >= truth["tick"]]
        require(len(rows) >= 2, "mirror_sampled_between_output_chunks")
        changes = sum(a.output != b.output for a, b in zip([row, *rows], rows))
        if output is not None:
            require(all(s.output == output for s in rows), "no_output_during_quiet_transition")
        results = compare(truth, rows)
        results.update(generation=row.generation, connection=row.connection, output=row.output, output_transitions=changes,
                       **self.tree.denied())
        self.report["checkpoints"][label] = results
        return rows[-1]

    def screenshot(self, label):
        if self.args.out:
            image = kit.shot(self.lab, label)
            shutil.move(image, self.args.out / image.name)

    def run(self):
        self.setup()
        self.report.update(private_bus=True, gui_pid_matched=True, startup_a11y=True)
        if self.args.baseline:
            self.report["checkpoints"]["startup"] = self.tree.denied()
            self.screenshot("before")
            return
        main = self.sample(lambda s: s.chosen and s.known and s.active and s.a11y and s.keyboard)
        require(main.revision == self.api_revision, "expected_revision")
        self.measure("startup", self.truth(0), main)
        self.screenshot("after")

        self.move_fixture("ordinary")
        main = self.sample(lambda s: s.generation == main.generation and s.output > main.output and not s.cursor)
        main = self.measure("ordinary", self.truth(self.sequence), main)
        require(self.move_fixture("read", key=True)["received"], "ordinary_input_reached_focused_pty")
        main = self.sample(lambda s: s.generation == main.generation and s.output > main.output)
        main = self.measure("ordinary_input", self.truth(self.sequence), main)

        if self.args.input_boundaries:
            self.keys("v")
            main = self.sample(lambda s: s.generation == main.generation and s.output > main.output)
        truth = self.move_fixture("hide")
        require(truth["canonical"] and not truth["echo"], "fixture_entered_no_echo")
        main = self.measure("silent_no_echo", truth, main, output=main.output)
        truth = self.move_fixture("midline" if self.args.input_boundaries else "read", key=True)
        require(truth["received"], "hidden_input_reached_focused_pty")
        main = self.measure("hidden_input", truth, main, output=main.output)
        if self.args.input_boundaries:
            main = self.measure("hidden_paste", self.hidden_paste(), main, output=main.output)
        self.move_fixture("hidden-output")
        main = self.sample(lambda s: s.generation == main.generation and s.output > main.output and not s.cursor)
        main = self.measure("output_in_no_echo", self.truth(self.sequence), main)

        # First preserve the running GUI and break its transport in-place.
        self.lab.stop("relay")
        cut = self.relay_log().count(" data opened")
        self.lab.relay_sock.unlink(missing_ok=True)
        self.read_samples()
        kit.relay_start(self.lab, audit_resume=False)
        self.wait_for("data transport reopened", lambda: self.relay_log().count(" data opened") > cut)
        latest = self.sample(lambda s: s.connection > main.connection and s.chosen and s.known and s.a11y
                             and s.active and not s.cursor)
        latest = self.measure("reconnect_no_echo", self.truth(self.sequence), latest)
        if self.args.input_boundaries:
            truth = self.move_fixture("read", key=True)
            require(truth["received"], "reconnected_input_once")
            latest = self.measure("reconnected_input", truth, latest, output=latest.output)
        self.report["reconnect_replaced_mirror"] = latest.generation != main.generation
        # A reopened socket alone does not prove that this pane resumed.
        truth = self.move_fixture("hidden-output")
        delivered = self.sample(lambda s: s.generation == latest.generation and s.connection == latest.connection
                                and s.output > latest.output and not s.cursor)
        self.measure("reconnect_output_in_no_echo", truth, delivered)

        # A fresh process has no cached mirror and must restore a snapshot.
        self.lab.stop("gui")
        self.samples.unlink()
        self.launch()
        main = self.sample(lambda s: s.chosen and s.known and s.active and not s.cursor and s.a11y)
        main = self.measure("attach_no_echo", self.truth(self.sequence), main)
        main = self.measure("silent_echo_restored", self.move_fixture("echo"), main, output=main.output)
        if self.args.input_boundaries:
            main = self.editor(main)
        self.move_fixture("replace")
        main = self.sample(lambda s: s.generation == main.generation and s.output > main.output and s.cursor)
        main = self.measure("replaced_viewport", self.truth(self.sequence), main)
        truth = self.move_fixture("raw")
        require(not truth["canonical"] and not truth["echo"], "fixture_entered_raw")
        main = self.measure("silent_raw", truth, main, output=main.output)
        self.move_fixture("alternate")
        main = self.sample(lambda s: s.generation == main.generation and s.output > main.output and s.alternate)
        main = self.measure("raw_alternate", self.truth(self.sequence), main)
        self.move_fixture("primary")
        main = self.sample(lambda s: s.generation == main.generation and s.output > main.output and not s.alternate)
        main = self.measure("raw_primary", self.truth(self.sequence), main)
        self.move_fixture("echo")
        self.move_fixture("replace")
        self.denied_focus(main)
        phases = self.report["checkpoints"]
        self.report["password_signal_qualified"] = all(phases[p]["signal_matches"] for p in (
            "ordinary", "silent_no_echo", "hidden_input", "output_in_no_echo", "reconnect_no_echo",
            "reconnect_output_in_no_echo", "attach_no_echo", "silent_echo_restored", "silent_raw", "raw_alternate",
            "raw_primary", "replaced_viewport"))
        # Even a correct bit would not establish positive viewport provenance.
        self.report["arbitrary_terminal_supported"] = False

    def record_deny(self, name, **proof):
        self.report["checkpoints"][name] = self.tree.denied() | proof

    def relay_log(self):
        return (self.lab.dir / "logs/relay.log").read_text()

    def delay_data(self, delay_ms):
        offset = len(self.relay_log())
        kit.relay_settings(self.lab, delay_ms=delay_ms, only="data")
        self.wait_for("private relay applied delay", lambda: f"'delay_ms': {delay_ms}," in self.relay_log()[offset:])

    def denied_focus(self, main):
        reports = self.report["checkpoints"]
        self.keys("ctrl+shift+f")
        self.sample(lambda s: s.generation == main.generation and s.find and not s.keyboard)
        self.record_deny("find", terminal_keyboard=False)
        self.keys("esc")
        self.sample(lambda s: s.generation == main.generation and not s.find and s.keyboard)
        self.keys("ctrl+shift+p")
        self.sample(lambda s: s.generation == main.generation and s.palette and not s.keyboard)
        self.record_deny("palette", terminal_keyboard=False)
        self.keys("esc")
        self.sample(lambda s: s.generation == main.generation and not s.palette and s.keyboard)
        self.move_fixture("ordinary")
        self.sample(lambda s: s.generation == main.generation and not s.cursor)
        self.keys("ctrl+shift+a")
        self.sample(lambda s: s.generation == main.generation and s.selected)
        self.record_deny("terminal_selection", mirror_selection=True)

        ask = self.lab.run / "rex-gui-ssh" / f"{self.pid}-askpass.sock"
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(5)
            sock.connect(str(ask))
            sock.sendall(b'{"prompt":""}\n')
            self.sample(lambda s: s.generation == main.generation and s.askpass and not s.keyboard)
            self.wait_for("askpass dialog in tree", lambda: self.tree.read()["askpass"])
            self.record_deny("askpass", terminal_keyboard=False)
            self.keys("esc")
            require(json.loads(sock.makefile("rb").readline()) == {"cancel": True}, "askpass_cancelled")
        self.sample(lambda s: s.generation == main.generation and not s.askpass and s.keyboard)

        workspace = self.rex_window()
        self.keys("ctrl+shift+comma")
        settings = self.wait_for("Settings window", lambda: next((w for w, name in self.display.windows()
                                                                  if name and "Settings" in name), None))
        self.display.activate(settings)
        self.sample(lambda s: s.generation == main.generation and not s.active)
        self.record_deny("background_window", workspace_active=False)
        self.display.activate(workspace)
        main = self.sample(lambda s: s.generation == main.generation and s.active and s.chosen and s.keyboard)
        require(self.tree.focus_events > 0, "atspi_focus_event_positive_control")

        # Queue a private fixture write before switching focus. The other
        # pane takes focus before the old pane's mirror sees the write.
        self.delay_data(2000)
        self.move_fixture("alternate")
        self.focus_block(self.other)
        switched = self.sample(lambda s: s.generation == main.generation and not s.chosen and not s.alternate)
        self.record_deny("background_pane", previous_pane_chosen=switched.chosen)
        late = self.sample(lambda s: s.generation == main.generation and not s.chosen and s.alternate
                           and s.output > switched.output)
        self.record_deny("late_after_switch", generation=late.generation, output=late.output)

        # Queue another write while closing the old pane. It must not come
        # back, even after the relay's delay has expired.
        closed = self.relay_log().count(" data closed")
        started = time.monotonic()
        self.move_fixture("primary")
        self.cli(["block", "close", "-s", self.SESSION, self.block])
        self.wait_for("server closed the old pane", lambda: self.block not in self.pane_ids())
        closed_before_release = time.monotonic() - started < 2
        require(closed_before_release, "close_preceded_delayed_output")
        self.read_samples()
        self.wait_for("old data transport closed", lambda: self.relay_log().count(" data closed") > closed)
        deadline = started + 2.25
        while time.monotonic() < deadline:
            self.bus.dispatch()
            time.sleep(0.025)
        self.read_samples()
        remaining = self.sample(lambda s: s.chosen and s.generation != main.generation and s.known)
        time.sleep(0.15)
        after_close = self.read_samples()
        require(any(s.generation == remaining.generation for s in after_close), "remaining_pane_sampled")
        require(not any(s.generation == main.generation for s in after_close), "late_update_did_not_revive_closed_pane")
        self.record_deny("late_after_close", closed_before_release=closed_before_release)
        require(reports["startup"]["toolbar"], "atspi_toolbar_positive_control")

    def finish(self):
        try:
            if self.tree:
                self.tree.close()
        finally:
            try:
                if self.bus:
                    self.bus.close()
            finally:
                status = super().finish()
        return status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="fresh lab name")
    parser.add_argument("--backend", choices=("x11", "gnome"), required=True)
    parser.add_argument("--revision", required=True, type=kit.api_revision)
    parser.add_argument("--rex", required=True, type=Path)
    parser.add_argument("--bin", required=True, type=Path)
    parser.add_argument("--out", type=Path, help="new directory for count-only results and text-free screenshot")
    parser.add_argument("--baseline", action="store_true", help="compare startup UI on a non-instrumented build")
    parser.add_argument("--input-boundaries", action="store_true", help="also check mid-line echo, paste and vi")
    args = parser.parse_args()
    if args.baseline and args.input_boundaries:
        parser.error("--input-boundaries requires the instrumented client")
    lab = QualificationLab(args.name)
    with lab.try_lock_name() as locked:
        require(locked and not lab.dir.exists(), "fresh_lab")
        if args.out:
            args.out.mkdir(parents=True)
        run = Qualification(lab, args)
        ok = False
        try:
            with redirect_stdout(sys.stderr):
                run.run()
            ok = True
        except CheckFailed as failure:
            print(f"{failure}=false", file=sys.stderr)
        except (Exception, SystemExit) as failure:
            # Do not dump exception data from AT-SPI, the fixture or CLI.
            print(f"{type(failure).__name__}=false", file=sys.stderr)
            if isinstance(failure, TimeoutError):
                print("timeout=true", file=sys.stderr)
        finally:
            with redirect_stdout(sys.stderr):
                cleaned = run.finish() == 0
            run.report.update(completed=ok, cleaned=cleaned)
            report = json.dumps(run.report, indent=2) + "\n"
            if args.out:
                (args.out / "results.json").write_text(report)
            print(report, end="")
            if cleaned:
                shutil.rmtree(lab.dir, ignore_errors=False)
        return 0 if ok and cleaned else 1


if __name__ == "__main__":
    raise SystemExit(main())