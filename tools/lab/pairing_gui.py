#!/usr/bin/env -S python3 -I -B
"""Drive one real device pairing through rex-gui and remove the device.

The client lab uses the server build from --rex; the server and the device
command from --device-rex both run inside `unshare -Uru` with synthetic host
names. The pairing link goes through Rex's public relay service, so this
needs network access. Neither the link nor the comparison code is printed.
"""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import subprocess
import sys
import threading
import time
from urllib.parse import parse_qs, urlsplit

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import lab as kit  # noqa: E402
from atspi_probe import PrivateAtspi, children  # noqa: E402
from core import WORKSPACE_TITLE, prepare_private_directory, wait_for  # noqa: E402
from smoke import Failed, Smoke, tailscale_fixture  # noqa: E402

SERVER_HOST = "lab-alpha"
DEVICE_HOST = "lab-beta"
LINK_NAME = "lab-alpha"
ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")


def require(condition, message):
    if not condition:
        raise Failed(message)


def start_lab_server(lab, rex, *, restore=False):
    unshare = shutil.which("unshare") or "/usr/bin/unshare"
    if not Path(unshare).is_file():
        raise Failed("unshare is required for a synthetic server host name")
    rex = str(Path(rex).resolve())
    if not Path(rex).is_file():
        raise Failed(f"no Rex binary at {rex}")
    lab.make()
    with lab.state_lock():
        if lab.running("server"):
            raise Failed(f"server is already running in lab {lab.name}")
        config = lab.dir / "init.lua"
        if not config.exists():
            config.write_text("-- the lab's own config; the account's init.lua is never read\n")
        lab.sock.unlink(missing_ok=True)
        argv = [rex, "server", "run", "--listen", f"unix://{lab.sock}", "--state-dir",
                str(lab.dir / "server-state"), f"--restore={'true' if restore else 'false'}",
                "--config", str(config)]
        command = f"hostname {SERVER_HOST} && exec " + " ".join(shlex.quote(arg) for arg in argv)
        lab.spawn("server", [unshare, "-Uru", "sh", "-c", command], lab.env())
        with lab.edit_state() as state:
            state["rex"] = rex
        wait_for(lab.sock, 20, "the server's socket")
        pid = lab.load()["procs"]["server"]["pid"]
        if os.readlink(f"/proc/{pid}/ns/uts") == os.readlink("/proc/self/ns/uts"):
            raise Failed("server did not start in its own UTS namespace")
    print(f"server up at unix://{lab.sock}")


class PairingProbe(Smoke):
    SESSION = "Pairing Lab"

    def __init__(self, lab, args, device_lab):
        super().__init__(lab, str(args.bin.resolve()), str(args.rex.resolve()),
                         backend=args.backend, api_revision=args.revision)
        self.args = args
        self.device_lab = device_lab
        self.expected_revision = args.expect_revision or args.revision
        self.bus = None
        self.atspi = None
        self.glib = None
        self.link = None
        self.settings_window = None
        self.device_proc = None
        self.device_thread = None
        self.device_lock = threading.Lock()
        self.device_text = ""
        self.device_code = None
        self.current_step = None
        self.passed = []

    def open_gui(self, settings, *, relay=False, **kwargs):
        if self.backend == "x11" and not self.lab.running("dbus"):
            log = self.lab.dir / "logs/dbus-address"
            with log.open("wb") as out:
                self.lab.spawn("dbus", ["/usr/bin/dbus-daemon", "--session", "--nofork", "--print-address=1",
                                        f"--address=unix:path={self.lab.run}/bus"], self.lab.env(), stdout=out)
            with self.lab.edit_state() as state:
                state["dbus"] = self.wait_for("private X11 session bus", lambda: log.read_text().strip())
        if self.bus is None:
            env = kit.display_env(self.lab)
            if self.backend == "x11":
                env = env | {"DBUS_SESSION_BUS_ADDRESS": self.lab.load()["dbus"]}
            self.bus = PrivateAtspi(self.lab, env)
            self.bus.start(self.wait_for)
            self.bus.start_reader()
            self.atspi = self.bus.atspi
            from gi.repository import GLib
            self.glib = GLib
        super().open_gui(settings, relay=relay, x11_session_bus=self.backend == "x11")
        self.pid = self.lab.load()["procs"]["gui"]["pid"]
        self.app = self.wait_for("exact GUI PID on the private registry", lambda: self.bus.app(self.pid))
        audit = self.lab.dir / "logs/relay.log"
        revisions = self.wait_for("GUI welcome", lambda: re.findall(r"conn \d+ control down welcome r(\d+)",
                                                                    audit.read_text()))
        require(set(revisions) == {str(self.expected_revision)},
                f"GUI negotiated {sorted(set(revisions))}, expected r{self.expected_revision}")

    def finish(self):
        status = 1
        try:
            self.stop_device()
            self.link = None
            self.device_text = ""
            if self.bus is not None:
                self.bus.close()
        finally:
            try:
                status = super().finish()
            finally:
                self.device_code = None
        return status

    def step(self, name, action):
        self.current_step = name
        result = action()
        self.passed.append(name)
        print(f"PASS  {name}: {result}", flush=True)

    def run(self):
        self.step("client lab", self.start_client)
        self.step("device lab", self.start_device_lab)
        self.step("pair sheet", self.open_pair_sheet)
        self.step("pairing link", self.open_pairing_link)
        self.step("device request and code", self.wait_for_request)
        self.step("approve", self.approve_pairing_device)
        self.step("paired device listed", self.check_paired_list)
        self.step("remove", self.remove_paired_device)

    def start(self, settings, *, relay=False, restore=False, x11_display=None):
        from lab import backend, relay_start, x11_start

        start_lab_server(self.lab, self.rex, restore=restore)
        self.cli(["new", self.SESSION, "-c", str(self.lab.home)])
        if self.backend == "gnome":
            from gnome import Gnome

            Gnome(self.lab).start("1400x900")
        else:
            x11_start(self.lab, x11_display, "1280x800")
        self.display = self.display_connection.enter_context(backend(self.lab))
        if self.backend == "x11":
            self.display_connection.callback(self.display.release_held)
        self.gui_path = tailscale_fixture(self.lab.dir)
        if relay:
            relay_start(self.lab, audit_resume=True)
        self.open_gui(settings, relay=relay)
        self.bounds.wait_for("toolbar-new-tab")
        self.wait_for("rex-gui to attach to the session", lambda: self.attached_session() == self.session_id())

    def start_client(self):
        self.start({"toolbar_layout": "above"}, relay=True)
        return f"{SERVER_HOST} server, {self.backend}, negotiated r{self.expected_revision}"

    def start_device_lab(self):
        try:
            kit._server_start(self.device_lab, str(self.args.device_rex.resolve()))
        except SystemExit as error:
            if isinstance(error.code, str):
                raise Failed(error.code) from None
            raise
        return f"device server {self.device_lab.name}"

    # AT-SPI reads on the lab-owned private bus.

    def all_nodes(self):
        self.bus.dispatch()
        self.app.clear_cache()
        nodes = []

        def visit(node):
            node.clear_cache()
            nodes.append(node)
            for child in children(node):
                visit(child)

        for frame in children(self.app):
            visit(frame)
        return nodes

    def role(self, node):
        return node.get_role()

    def name(self, node):
        return node.get_name() or ""

    def state(self, node, flag):
        node.clear_cache()
        return node.get_state_set().contains(getattr(self.atspi.StateType, flag))

    def wait_tree(self, what, predicate, timeout=10):
        def check():
            try:
                return predicate(self.all_nodes()) or None
            except self.glib.Error:
                return None

        return self.wait_for(what, check, timeout)

    def find(self, role, name=None, prefix=None, nodes=None):
        for node in nodes if nodes is not None else self.all_nodes():
            if self.role(node) != role:
                continue
            text = self.name(node)
            if (name is None or text == name) and (prefix is None or text.startswith(prefix)):
                return node
        return None

    def wait_button(self, label, timeout=15):
        def found(nodes):
            node = self.find(self.atspi.Role.BUTTON, label, nodes=nodes)
            return node if node is not None and self.state(node, "ENABLED") else None

        self.wait_tree(f"{label!r} button", found, timeout)

    def click_button(self, label):
        node = self.find(self.atspi.Role.BUTTON, label)
        require(node is not None, f"no button named {label!r} in the accessibility tree")
        node.clear_cache()
        require(self.state(node, "ENABLED"), f"the {label!r} button is disabled")
        actions = self.atspi.Action.get_n_actions(node)
        require(actions >= 1, f"the {label!r} button has no accessible action")
        require(self.atspi.Action.do_action(node, 0), f"could not activate the {label!r} button")

    def assert_no_link(self, link=None):
        link = link or self.link
        for node in self.all_nodes():
            for value in (self.name(node), node.get_description() or ""):
                require("rex://" not in value, "pairing link text appeared in the accessibility tree")
                if link:
                    require(link not in value, "pairing link appeared in the accessibility tree")

    # Opening the sheet and copying the link.

    def focus_settings(self):
        self.display.activate(self.settings_window)
        if self.backend == "gnome":
            x, y, w, h = self.display.window_buffer_rect(self.settings_window)
            self.place = (x, y)
            park = f"move:{x + 3 * w // 4},{y + h // 2}"
            self.keys(park, park)
        else:
            self.place = self.display.window_place(self.settings_window)

    def open_pair_sheet(self):
        self.focus_main_window()
        self.focus_pane()
        self.keys("ctrl+shift+p")
        self.bounds.wait_for("palette")
        self.keys("text:Pair Device", "sleep:0.5")
        self.bounds.wait_for("palette-row-0")
        self.keys("enter")
        self.bounds.wait_gone("palette")
        self.settings_window = self.wait_for("Settings window", lambda: next(
            (wid for wid, title in self.display.windows() if title == "Settings"), None))
        self.wait_tree("Pair Device dialog", lambda nodes: (
            self.find(self.atspi.Role.DIALOG, "Pair Device", nodes=nodes)) is not None, 20)
        self.wait_button("Use a Pairing Link Instead", 25)
        return "Pair Device dialog ready"

    def clipboard_text(self):
        env = self.lab.env(**kit.display_env(self.lab))
        command = (["xsel", "--clipboard", "--output"] if self.backend == "x11"
                   else ["wl-paste", "--no-newline"])
        try:
            result = subprocess.run(command, env=env, capture_output=True, timeout=5)
        except (OSError, subprocess.SubprocessError):
            return ""
        if result.returncode != 0:
            return ""
        return result.stdout.decode(errors="replace")

    def open_pairing_link(self):
        self.wait_button("Use a Pairing Link Instead")
        self.focus_settings()
        self.bounds.wait_for("pair-use-link")
        self.click("pair-use-link")

        def link_ready(nodes):
            if any(self.role(node) == self.atspi.Role.LABEL
                   and self.name(node) == "Pairing couldn't come online." for node in nodes):
                raise Failed("relay unreachable")
            return self.find(self.atspi.Role.IMAGE, "Pairing QR code", nodes=nodes)

        self.wait_tree("pairing QR code", link_ready, 45)
        self.wait_button("Copy Link", 10)
        self.assert_no_link()
        require(self.focus_with_tab("Copy Link"), "Tab did not focus the Copy Link button")
        self.keys("enter")

        def copied():
            text = self.clipboard_text()
            return text if text.startswith("rex://pair?") and "t=" in text else None

        self.link = self.wait_for("pairing link on the lab clipboard", copied, 10)
        names = parse_qs(urlsplit(self.link).query).get("n", [])
        require(names == [SERVER_HOST],
                f"the pairing link does not name the synthetic server host {SERVER_HOST}")
        self.assert_no_link()
        return "link shown as a QR code and copied from the sheet"

    # The device side runs with a synthetic host name; its output stays in memory.

    def read_device(self, proc):
        try:
            while True:
                chunk = os.read(proc.stdout.fileno(), 4096)
                if not chunk:
                    break
                text = chunk.decode(errors="replace")
                with self.device_lock:
                    self.device_text += text
                    if self.device_code is None:
                        cleaned = ANSI.sub("", self.device_text)
                        match = re.search(r"Code:\s*(\d{3})\s*(\d{3})", cleaned)
                        if match:
                            self.device_code = match.group(1) + match.group(2)
        except OSError:
            pass

    def spawn_device(self):
        unshare = shutil.which("unshare") or "/usr/bin/unshare"
        require(Path(unshare).is_file(), "unshare is required for the synthetic device host name")
        rex_argv = kit.rex_command(
            self.device_lab, ["--timeout", "600s", "pair", "--name", LINK_NAME])
        command = (
            f"hostname {DEVICE_HOST} && exec "
            + " ".join(shlex.quote(arg) for arg in rex_argv)
            + ' "$1"'
        )
        try:
            proc = subprocess.Popen(
                [unshare, "-Uru", "sh", "-c", command, "sh", self.link],
                env=self.device_lab.env(), stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )
        except OSError:
            raise Failed("could not start the device pairing command") from None
        self.device_proc = proc
        self.device_thread = threading.Thread(target=self.read_device, args=(proc,), daemon=True)
        self.device_thread.start()

    def stop_device(self):
        proc = self.device_proc
        if proc is not None and proc.poll() is None:
            try:
                os.kill(proc.pid, signal.SIGINT)
            except ProcessLookupError:
                pass
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                try:
                    os.kill(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    pass
        if self.device_thread is not None:
            self.device_thread.join(timeout=2)
        if proc is not None and proc.stdout is not None:
            proc.stdout.close()
        self.device_proc = None
        self.device_thread = None

    def server_status(self):
        try:
            return json.loads(self.cli(["api", "call", "server.status"]))
        except (json.JSONDecodeError, ValueError):
            raise Failed("could not read server.status from the lab server") from None

    def device_code_now(self):
        with self.device_lock:
            return self.device_code

    def device_diagnostic(self):
        with self.device_lock:
            text, code = self.device_text, self.device_code
        text = ANSI.sub("", text)
        if self.link:
            text = text.replace(self.link, "<link>")
            if "t=" in self.link:
                token = self.link.rsplit("t=", 1)[1].split("&", 1)[0]
                if token:
                    text = text.replace(token, "<token>")
        text = re.sub(r"rex://pair\?\S+", "<link>", text)
        if code:
            text = text.replace(code[:3] + " " + code[3:], "<code>").replace(code, "<code>")
        text = re.sub(r"Code:\s*\d{3}\s*\d{3}", "Code: <code>", text)
        text = re.sub(r"\b\d{3}\s+\d{3}\b", "<code>", text)
        text = re.sub(r"\b\d{6}\b", "<code>", text)
        lines = [line.strip() for line in text.splitlines() if line.strip()]
        if not lines:
            return "no output"
        return " | ".join(lines[-3:])[:240]

    def wait_for_request(self):
        self.spawn_device()
        deadline = time.monotonic() + 90
        while True:
            if self.device_code_now() is not None:
                break
            if self.device_proc.poll() is not None:
                time.sleep(0.2)
                if self.device_code_now() is not None:
                    break
                raise Failed(f"device command exited with status {self.device_proc.returncode} "
                             f"before printing a comparison code: {self.device_diagnostic()}")
            if time.monotonic() >= deadline:
                raise Failed("the device command did not print a comparison code in time")
            time.sleep(0.05)
        code = self.device_code_now()

        def waiting(nodes):
            if self.find(self.atspi.Role.DIALOG, "Pair Device", nodes=nodes) is None:
                return None
            if self.find(self.atspi.Role.PANEL, "Device waiting to pair", nodes=nodes) is None:
                return None
            label = next((node for node in nodes
                          if self.role(node) == self.atspi.Role.LABEL
                          and self.name(node).startswith("Code ")), None)
            if label is None or "".join(re.findall(r"\d", self.name(label))) != code:
                return None
            for label in ("Reject", "Approve", "Done"):
                if self.find(self.atspi.Role.BUTTON, label, nodes=nodes) is None:
                    return None
            return True

        try:
            self.wait_tree("waiting panel with matching six-digit code", waiting, 20)
            self.assert_no_link()
            pairing = self.server_status().get("pairing") or {}
            request = pairing.get("request") or {}
            require(request.get("name") == DEVICE_HOST, "the server's waiting request has the wrong name")
            require(pairing.get("state") == "on", "the server is not in the pairing on state")
        except Exception:
            self.stop_device()
            raise
        if self.args.out:
            self.save_window_shot("pairing-sheet-waiting")
        return f"{DEVICE_HOST} waiting with a matching six-digit code"

    # Approving, listing and removing the device.

    def button_has_focus(self, label):
        try:
            nodes = self.all_nodes()
            node = self.find(self.atspi.Role.BUTTON, label, nodes=nodes)
            return node is not None and self.state(node, "FOCUSED")
        except self.glib.Error:
            return False

    def focus_with_tab(self, label, tries=8):
        self.display.activate(self.settings_window)
        for _ in range(tries):
            if self.button_has_focus(label):
                return True
            self.keys("tab")
            time.sleep(0.2)
        return False

    def approve_pairing_device(self):
        require(self.focus_with_tab("Approve"), "Tab did not focus the Approve button")
        self.keys("enter")

        def paired():
            pairing = self.server_status().get("pairing") or {}
            if pairing.get("request"):
                return None
            devices = pairing.get("devices") or []
            match = [device for device in devices
                     if device.get("name") == DEVICE_HOST
                     and re.fullmatch(r"nodekey:[0-9a-f]{64}", device.get("id", ""))]
            return match[0] if match else None

        device = self.wait_for("server to list the approved device", paired, 20)
        try:
            returncode = self.device_proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            raise Failed("the device command did not exit after approval")
        if self.device_thread is not None:
            self.device_thread.join(timeout=2)
        require(returncode == 0,
                f"the device command exited with status {returncode}: {self.device_diagnostic()}")
        with self.device_lock:
            output = self.device_text
        require("Paired with" in output, "the device command did not report a successful pairing")
        self.wait_tree("Device paired announcement", lambda nodes: any(
            self.name(node) == "Device paired" for node in nodes), 10)
        require(not any(self.role(node) == self.atspi.Role.LABEL
                        and self.name(node).startswith("Code ") for node in self.all_nodes()),
                "the comparison code label stayed in the accessibility tree after approval")
        self.stop_device()
        return "approved from the keyboard and listed by the server"

    def check_paired_list(self):
        self.click_button("Done")
        self.wait_tree("Pair Device dialog to close", lambda nodes: (
            self.find(self.atspi.Role.DIALOG, "Pair Device", nodes=nodes)) is None, 10)
        self.wait_button("Refresh", 10)
        self.click_button("Refresh")
        self.assert_no_link()

        def paired_device():
            pairing = self.server_status().get("pairing") or {}
            devices = [device for device in pairing.get("devices") or []
                       if device.get("name") == DEVICE_HOST
                       and re.fullmatch(r"nodekey:[0-9a-f]{64}", device.get("id", ""))]
            return devices[0] if devices else None

        device = self.wait_for("paired device on the server", paired_device, 15)
        short = device["id"].removeprefix("nodekey:")[:12]
        prefix = f"{DEVICE_HOST}, ID {short}"

        def shown(nodes):
            if self.find(self.atspi.Role.LIST, "Paired devices", nodes=nodes) is None:
                return None
            row = self.find(self.atspi.Role.LIST_ITEM, prefix=prefix, nodes=nodes)
            button = self.find(self.atspi.Role.BUTTON, f"Remove {DEVICE_HOST}", nodes=nodes)
            return row if row is not None and button is not None else None

        self.wait_tree(f"{prefix} row with Remove button", shown, 15)
        self.assert_no_link()
        if self.args.out:
            self.save_window_shot("paired-devices")
        return f"{DEVICE_HOST} listed with short ID and Remove button"

    def remove_paired_device(self):
        self.click_button(f"Remove {DEVICE_HOST}")
        title = f"Remove “{DEVICE_HOST}”?"
        self.wait_tree("remove confirmation", lambda nodes: (
            self.find(self.atspi.Role.DIALOG, title, nodes=nodes)) is not None, 10)

        def cancel_focused(nodes):
            node = self.find(self.atspi.Role.BUTTON, "Cancel", nodes=nodes)
            return node if node is not None and self.state(node, "FOCUSED") else None

        self.wait_tree("Cancel to have initial focus", cancel_focused, 5)
        require(self.find(self.atspi.Role.BUTTON, "Remove Device") is not None,
                "the Remove Device button is missing")
        self.click_button("Remove Device")
        self.wait_tree("remove confirmation to close", lambda nodes: (
            self.find(self.atspi.Role.DIALOG, title, nodes=nodes)) is None, 10)
        self.wait_tree("Removed device announcement", lambda nodes: any(
            self.name(node) == "Removed device" for node in nodes), 10)

        def gone():
            pairing = self.server_status().get("pairing") or {}
            devices = [device for device in pairing.get("devices") or []
                       if device.get("name") == DEVICE_HOST]
            if devices or pairing.get("state") != "off":
                return None
            return True

        self.wait_for("server paired-device list to empty and turn off", gone, 6)
        self.wait_tree("paired device row to disappear", lambda nodes: (
            self.find(self.atspi.Role.LIST_ITEM, prefix=f"{DEVICE_HOST}, ID ", nodes=nodes)) is None, 5)
        return "removed after confirmation and the server is off"

    def save_window_shot(self, name):
        target = self.args.out / f"{name}.png"
        image = kit.shot(self.lab, name)
        if self.backend == "x11":
            x, y = self.display.window_place(self.settings_window)
            w, h = self.display.window_size(self.settings_window)
        else:
            x, y, w, h = self.display.window_buffer_rect(self.settings_window)
        subprocess.run(["magick", str(image), "-crop", f"{w}x{h}+{x}+{y}", "+repage", str(target)],
                       check=True, env=self.lab.env(), timeout=20)
        return target


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="fresh lab name prefix; the device lab adds -dev")
    parser.add_argument("--bin", type=Path, required=True)
    parser.add_argument("--rex", type=Path, required=True, help="server under test")
    parser.add_argument("--device-rex", type=Path, required=True, help="server build whose CLI has rex pair")
    parser.add_argument("--backend", choices=("x11", "gnome"), required=True)
    revisions = parser.add_mutually_exclusive_group(required=True)
    revisions.add_argument("--revision", type=kit.api_revision, help="cap and check the negotiated revision")
    revisions.add_argument("--expect-revision", type=kit.api_revision, help="check negotiation without a cap")
    parser.add_argument("--out", type=Path, help="fresh evidence directory for the two screenshots")
    args = parser.parse_args()
    for field in ("bin", "rex", "device_rex"):
        if not getattr(args, field).is_file():
            parser.error(f"--{field.replace('_', '-')} must be an existing file")

    def interrupted(signum, _frame):
        raise Failed(f"interrupted by signal {signum}")

    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, interrupted)
    server_lab = kit.Lab(args.name)
    device_lab = kit.Lab(args.name + "-dev")
    try:
        prepare_private_directory(server_lab.dir.parent)
    except ValueError as error:
        print(f"FAIL  lab setup: {error}", file=sys.stderr)
        return 1
    with ExitStack() as locks:
        for lab in (server_lab, device_lab):
            if not locks.enter_context(lab.try_lock_name()) or lab.dir.exists():
                print(f"FAIL  labs {args.name} and {args.name}-dev must be fresh and unreserved", file=sys.stderr)
                return 1
        if args.out is not None:
            if args.out.is_relative_to(server_lab.dir.parent):
                parser.error("--out must be outside the lab scratch root")
            try:
                args.out.mkdir(parents=True, exist_ok=False)
            except OSError as error:
                print(f"FAIL  evidence directory: {error}", file=sys.stderr)
                return 1
        for lab in (server_lab, device_lab):
            lab.dir.mkdir(mode=0o700)
        probe = PairingProbe(server_lab, args, device_lab)
        failed = None
        try:
            probe.run()
        except Failed as error:
            failed = str(error)
        except SystemExit as error:
            if isinstance(error.code, str):
                failed = error.code
            else:
                raise
        except Exception as error:
            failed = f"{type(error).__name__}: {error}"
        finally:
            server_clean = False
            device_clean = False
            try:
                server_clean = probe.finish() == 0
            finally:
                if device_lab.dir.is_dir():
                    device_clean = kit._down(device_lab) == 0
                else:
                    device_clean = True
        if failed is not None:
            print(f"FAIL  {probe.current_step or 'setup'}: {failed}", file=sys.stderr)
        if server_clean and device_clean:
            shutil.rmtree(server_lab.dir, ignore_errors=True)
            shutil.rmtree(device_lab.dir, ignore_errors=True)
        else:
            print(f"FAIL  leftover processes in {server_lab.name} or {device_lab.name}; "
                  f"lab dirs {server_lab.dir} and {device_lab.dir}", file=sys.stderr)
        if failed is not None or not (server_clean and device_clean):
            print(f"FAILED pairing probe: {len(probe.passed)} step(s) passed, "
                  f"failed at {probe.current_step or 'setup'}", file=sys.stderr)
            return 1
        print(f"PASS  pairing probe: {len(probe.passed)} steps on {args.backend} "
              f"at r{probe.expected_revision}")
        return 0


if __name__ == "__main__":
    raise SystemExit(main())
