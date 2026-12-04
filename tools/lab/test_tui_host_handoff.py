import json
import os
from pathlib import Path
import sys
import time
import unittest
from contextlib import ExitStack, closing
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import Lab, is_installed_rex, reap_owned_group, wait_for
from lab import api_revision_env
from ownership_audit import workspace_welcomes
from ownership_gui import select_workspace
from ownership_probe import ControlPeer, View, block_method
from test_tui import GRID, SERVERS, TUI, TuiLab
from tui import Mirror, Pty, Script, TuiError, grid_text, host_modes

LABEL = "shared"
SIZE = (80, 16)
TIMEOUT = 10
PINS = ("0.1.0-preview.25", "0.1.0-snapshot.2742")

# Each byte changes a visible receipt. Raw mode rules out shell echo, and
# cumulative counters expose duplicate, misdirected and unexpected input.
PANE = r"""
import os, sys, tty

tty.setraw(0)
counts = [0] * 5
while True:
    receipt = f"HANDOFF-{sys.argv[1]} " + "/".join(map(str, counts))
    os.write(1, b"\x1b[H\x1b[2K" + receipt.encode())
    byte = os.read(0, 1)
    if not byte:
        break
    counts[b"pabc".find(byte)] += 1  # The last counter is for any other byte.
"""


class Host:
    def __init__(self, lab, peer, target, revision):
        self.lab, self.peer, self.target, self.revision = lab, peer, target, revision
        self.name = f"Host-{lab.name.upper()}"
        self.audit = lab.dir / "logs/relay.log"
        self._relay = None

    @property
    def address(self):
        return f"unix://{self.lab.relay_sock}"

    def start_relay(self):
        config = self.lab.dir / "relay.json"
        config.write_text("{}\n")
        self._relay = self.lab.spawn(
            "relay", [sys.executable, "-I", "-B", str(Path(__file__).with_name("relay.py")),
                      str(self.lab.relay_sock), str(self.lab.sock), str(config), "--audit-ownership"],
            self.lab.env())
        wait_for(self.lab.relay_sock, TIMEOUT, f"{self.name} relay listener")

    def stop_relay(self):
        child = self._relay
        if child is None:
            return
        reap_owned_group(child)
        self._relay = None
        self.lab.forget("relay", child.pid)
        self.lab.relay_sock.unlink(missing_ok=True)

    def clients(self):
        return self.peer.call("session.list_clients", session_id=self.target[0])["clients"]

    def workspace(self, pid):
        rows = self.clients()
        welcomes = [entry[:4] for entry in workspace_welcomes(self.audit.read_text()) if entry[4] == "fresh"]
        return select_workspace(rows, welcomes, self.revision, pid) if len(rows) == 1 else None

    def retired(self, connection):
        closed = f"conn {connection} control closed\n"
        return closed in self.audit.read_text() and not self.clients()

    def receipt(self, counts):
        return f"HANDOFF-{self.lab.name.upper()} " + "/".join(map(str, counts))

    def capture(self):
        session, window, block = self.target
        view = View.read(self.peer, session)
        if view.active != window or view.focus != {window: block} or view.panes != {window: {block}}:
            raise AssertionError(f"{self.name}: original session/window/block changed")
        block_method(self.peer, session, block, "format", format="text", trim=True, max_bytes=4096)
        return self.peer.finish_request()["content"].partition("\n")[0]

    def mark(self):
        # An independent producer can change the pane without using the TUI.
        session, _, block = self.target
        block_method(self.peer, session, block, "write", data="p")
        self.peer.finish_request()


@unittest.skipUnless(SERVERS, "set REX_LAB_TUI_MATRIX to run the saved-host handoff")
class TuiHostHandoff(TuiLab):
    name = "a"

    def on_lab(self, name, method, *args):
        with patch.object(self, "name", name):
            return method(*args)

    def start_host(self, stack, name, build, revision):
        rex = (Path(SERVERS) / build / "rex").resolve()
        self.assertTrue(rex.is_file() and os.access(rex, os.X_OK) and not is_installed_rex(rex),
                        "use a dedicated executable in REX_LAB_TUI_MATRIX")
        if name != self.name:
            self.addCleanup(self.on_lab, name, self.stop)
        with patch.dict(os.environ, {"TMPDIR": str(self.root)}):
            lab = Lab(name)
        self.on_lab(name, self.lab, "server", "start", "--rex", rex)
        self.on_lab(name, self.lab, "session", LABEL, "--", sys.executable, "-I", "-B", "-c", PANE, name.upper())
        target = tuple(self.on_lab(name, self.target, LABEL).split(","))
        peer = stack.enter_context(ControlPeer(lab.sock, revision, name,
                                               expected_pid=lab.load()["procs"]["server"]["pid"]))
        # The inventory peer can read either session without adding an attachment.
        peer.call("session.bootstrap", event_scope="all", attach_session_ids=[])
        host = Host(lab, peer, target, revision)
        stack.callback(host.stop_relay)
        host.start_relay()
        return host

    def wait(self, what, predicate, *, after_exit=False):
        try:
            self.pty.wait(predicate, time.monotonic() + TIMEOUT, after_exit=after_exit)
        except TuiError as error:
            self.fail(f"{what}: {error}")

    def screen(self, what, predicate):
        self.wait(what, lambda end: predicate(grid_text(self.pty.grid(end, visible_only=True))))

    def text(self, *pieces):
        self.screen("visible " + ", ".join(pieces), lambda lines: all(any(s in row for row in lines) for s in pieces))

    def send(self, data):
        self.pty.send(data, time.monotonic() + TIMEOUT)

    def pick(self, current, dest):
        self.send(b"\x1dg")
        self.text("Saved hosts", f"{current.name} (current)", f"{dest.name}  ", "enter sessions")
        self.send(b"j" if dest.lab.name == "b" else b"k")
        self.text(f"› {dest.name}  ")
        self.send(b"\r")

    def open_session(self, current, dest, counts, connection, *, initial=False):
        self.painted(current, counts, initial=initial,
                     alongside=(f"{dest.name} sessions", f"{LABEL}  {dest.target[0]}", "enter switch"))
        workspace = current.workspace(self.pty.pid)
        self.assertIsNotNone(workspace, f"{current.name}: direct attachment while picking on {dest.name}")
        self.assertEqual(workspace[1], connection)
        self.assertEqual(dest.clients(), [], f"{dest.name}: no direct attachment before selection")
        self.send(b"\r")

    def painted(self, host, counts, *, initial=False, alongside=()):
        title = f" {LABEL} " if initial else f" {host.name} / {LABEL} "
        receipt = host.receipt(counts)
        context = f" behind {alongside[0]}" if alongside else ""
        self.screen(f"{title.strip()} with live {receipt}{context}",
                    lambda lines: lines[0] == receipt and lines[-1].startswith(title)
                    and sum(row.count("HANDOFF-") for row in lines) == 1
                    and all(any(s in row for row in lines) for s in alongside))

    def attached(self, host):
        workspace = None

        def ready(_):
            nonlocal workspace
            workspace = host.workspace(self.pty.pid)
            return workspace is not None

        self.wait(f"{host.name} direct attachment matching the TUI welcome at r{host.revision}", ready)
        return workspace[1]

    def receipts(self, a, b, a_counts, b_counts):
        for host, counts in ((a, a_counts), (b, b_counts)):
            self.assertEqual(host.capture(), host.receipt(counts), f"{host.name} addressed pane delivery")

    def handoff(self, revisions, *, cap=None, builds=PINS):
        zero = (0, 0, 0, 0, 0)
        probe = (1, 0, 0, 0, 0)
        a_key = (1, 1, 0, 0, 0)
        b_key = (1, 0, 1, 0, 0)
        a_fresh = (2, 1, 0, 0, 0)
        a_back = (2, 1, 0, 1, 0)
        b_retired = (2, 0, 1, 0, 0)
        with ExitStack() as stack:
            a = self.start_host(stack, "a", builds[0], revisions[0])
            b = self.start_host(stack, "b", builds[1], revisions[1])
            b.stop_relay()
            self.assertFalse(b.lab.relay_sock.exists())
            config = a.lab.dir / "config/rex-tui/hosts.json"
            config.parent.mkdir()
            config.write_text(json.dumps([{"id": h.lab.name, "name": h.name, "address": h.address} for h in (a, b)]))
            env = a.lab.env(TERM="xterm-256color", **api_revision_env(cap))
            mirror = stack.enter_context(closing(Mirror(GRID, env, "kitty", *SIZE)))
            initial_modes = host_modes(mirror.call(b"grid", time.monotonic() + TIMEOUT))
            self.pty = stack.enter_context(closing(Pty([str(TUI), "-S", a.address, LABEL], env, *SIZE, mirror)))

            self.painted(a, zero, initial=True)
            a_connection = self.attached(a)
            self.wait("B fixture ready", lambda _: b.capture() == b.receipt(zero))
            self.pick(a, b)
            self.text("r retry list", "esc hosts")
            a.mark()
            self.painted(a, probe, initial=True)  # Refusal still allows fresh A output.
            self.assertEqual(a.workspace(self.pty.pid)[1], a_connection)
            self.assertEqual(b.clients(), [])
            self.send(b"q")
            self.screen("candidate dismissed", lambda lines: not any("r retry list" in row for row in lines))
            self.send(b"a")
            self.painted(a, a_key, initial=True)
            self.receipts(a, b, a_key, zero)

            b.start_relay()
            b.mark()
            self.wait("fresh B marker at the exact destination", lambda _: b.capture() == b.receipt(probe))
            self.pick(a, b)
            self.open_session(a, b, a_key, a_connection, initial=True)
            self.painted(b, probe)
            b_connection = self.attached(b)
            self.wait("A relay closed and A attachment released", lambda _: a.retired(a_connection))
            a.mark()
            self.wait("new output on retired A", lambda _: a.capture() == a.receipt(a_fresh))
            self.painted(b, probe)
            self.send(b"b")
            self.painted(b, b_key)
            self.receipts(a, b, a_fresh, b_key)

            self.pick(b, a)
            self.open_session(b, a, b_key, b_connection)
            self.painted(a, a_fresh)
            a_connection = self.attached(a)
            self.wait("B relay closed and B attachment released", lambda _: b.retired(b_connection))
            b.mark()
            self.wait("new output on retired B", lambda _: b.capture() == b.receipt(b_retired))
            self.painted(a, a_fresh)
            self.send(b"c")
            self.painted(a, a_back)
            self.receipts(a, b, a_back, b_retired)

            script = Script(self.pty, legacy=False, server=None, capture=False)
            script.initial_modes = initial_modes
            for step in ("detach", "restored"):
                script.execute(step, "", time.monotonic() + TIMEOUT)
            self.wait("both hosts released after detach", lambda _: a.retired(a_connection) and b.retired(b_connection),
                      after_exit=True)
            self.receipts(a, b, a_back, b_retired)
            self.assertTrue(a.lab.running("server") and b.lab.running("server"))

    def test_negotiated_revisions(self):
        self.handoff((24, 27))

    def test_revision_floor(self):
        self.handoff((20, 20), cap=20)
