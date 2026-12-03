"""Exercise loopback forwards through a private Rex network namespace."""

from contextlib import ExitStack
from base64 import b64decode
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import re
import shlex
import socket
import subprocess
import sys
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from core import Lab, is_installed_rex
from lab import TuiServerChecks, api_revision_env, endpoint
from resume_audit import block_tag
from test_tui import GRID, SERVERS, TUI, TuiLab
from tui import Mirror, Pty, Script, TuiError, grid_text, host_modes

PANE = Path(__file__).with_name("tui_review_pane.py").resolve()
SNAPSHOT = os.environ.get("REX_LAB_TUI_REVIEW_SNAPSHOT")
EVIDENCE = os.environ.get("REX_LAB_TUI_EVIDENCE")
UNSHARE = ("unshare", "--user", "--map-root-user", "--net", "--")


@unittest.skipUnless(SERVERS, "set REX_LAB_TUI_MATRIX to run with private pinned servers")
class TuiForwarding(TuiLab):
    name = "forwarding"

    def start_namespaced(self, build):
        try:
            check = subprocess.run([*UNSHARE, "ip", "link", "set", "lo", "up"], capture_output=True, timeout=5)
        except FileNotFoundError:
            self.skipTest("the private forwarding fixture needs unshare and ip")
        if check.returncode:
            self.skipTest(f"cannot bring up private loopback: {check.stderr.decode().strip()}")
        rex = Path(SNAPSHOT) if SNAPSHOT and build.startswith("snapshot.") else Path(SERVERS) / f"0.1.0-{build}/rex"
        rex = rex.resolve()
        self.assertTrue(rex.is_file(), f"missing pinned lab binary: {rex}")
        self.assertFalse(is_installed_rex(rex))
        wrapper = self.root / "rex-in-lab"
        wrapper.write_text(f"""#!/bin/sh
if [ "$1" = server ] && [ "$2" = run ]; then
    exec {shlex.join(UNSHARE)} sh -c 'ip link set lo up && exec "$@"' sh {shlex.quote(str(rex))} "$@"
fi
exec {shlex.quote(str(rex))} "$@"
""")
        wrapper.chmod(0o700)
        self.lab("server", "start", "--rex", wrapper)
        self.lab("relay", "start", "--audit-resume")

    @staticmethod
    def steps(script, *tokens):
        for token in tokens:
            kind, _, arg = token.partition(":")
            try:
                script.execute(kind, arg, time.monotonic() + 8)
            except TuiError as error:
                if script.last_grid:
                    error.add_note("\n".join(grid_text(script.last_grid)))
                error.add_note(f"while checking {token!r}")
                error.add_note((script.server.lab.dir / "logs/relay.log").read_text()[-4000:])
                raise

    def create(self, script, port, address):
        self.steps(script, "bytes:1d66", f"wait-grid:127.0.0.1:{port}  {PANE.name}",
                   f"wait-grid:[::1]:{port}  {PANE.name}")
        rows = grid_text(script.pty.grid(time.monotonic() + 8))
        picker = [line for line in rows if f":{port}  {PANE.name}" in line]
        self.assertEqual(len(picker), 2, rows)
        if f"{address}:{port}" not in picker[0]:
            self.steps(script, "key:down")
        self.steps(script, "key:enter", f"wait-grid:→ {address}:{port} on Rex",
                   "wait-grid:Use the endpoint on the machine running rex-tui.",
                   "wait-grid:An outer SSH client needs a separate SSH forward")
        rows = grid_text(script.pty.grid(time.monotonic() + 8))
        chosen, = [line for line in rows if f"→ {address}:{port} on Rex" in line]
        local = int(re.search(r"127\.0\.0\.1:(\d+) →", chosen)[1])
        self.assertNotEqual(local, port, "the occupied local port requires a fallback")
        conn = HTTPConnection("127.0.0.1", local, timeout=5)
        try:
            conn.request("GET", "/forward-check")
            response = conn.getresponse()
            self.assertEqual(response.status, 200)
            family = "v4" if address == "127.0.0.1" else "v6"
            self.assertEqual(response.read(), f"LAB-HTTP-{family} /forward-check".encode())
        finally:
            conn.close()
        return local

    def wait_for_scan(self, script, port):
        # Rex scans the pane asynchronously, and each picker holds a snapshot.
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            self.steps(script, "bytes:1d66", "wait-grid:tab forwards", "sleep:0.15")
            lines = grid_text(script.pty.grid(deadline))
            if any(f"127.0.0.1:{port}" in row for row in lines) and any(f"[::1]:{port}" in row for row in lines):
                return
            self.steps(script, "key:esc", "wait-grid-absent:tab forwards")
        self.fail("Rex did not report both loopback listeners")

    def assert_closed(self, port):
        deadline = time.monotonic() + 3
        while time.monotonic() < deadline:
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.25):
                    pass
            except ConnectionRefusedError:
                return
            time.sleep(0.025)
        self.fail(f"the local listener {port} remained open")

    def run_matrix_case(self, build, revision):
        self.start_namespaced(build)
        with patch.dict(os.environ, TMPDIR=str(self.root)):
            lab = Lab(self.name)
        env = lab.env(TERM="xterm-256color", **api_revision_env(revision))
        with ExitStack() as cleanup:
            busy = cleanup.enter_context(socket.socket())
            busy.bind(("127.0.0.1", 0))
            busy.listen()
            port = busy.getsockname()[1]
            self.lab("rex", "new", "forwarding", "--window", "Services", "-c", lab.home,
                     "--shell", "none", "--", sys.executable, "-I", "-B", PANE, "forwarding", port)
            mirror = Mirror(GRID, env, "legacy", 96, 18)
            cleanup.callback(mirror.close)
            initial = host_modes(mirror.call(b"grid", time.monotonic() + 8))
            pty = Pty([str(TUI), "-S", endpoint(lab, True), "forwarding"], env, 96, 18, mirror)
            cleanup.callback(pty.close)
            script = Script(pty, legacy=False, server=TuiServerChecks(lab, env, True), capture=True)
            script.initial_modes = initial
            self.steps(script, "wait-grid:FORWARDING-READY", "wait-grid:Services [run]", "grid:pane")
            self.wait_for_scan(script, port)
            self.steps(script, "grid:listeners", "key:esc", "wait-grid-absent:tab forwards")
            local = self.create(script, port, "127.0.0.1")
            self.steps(script, "grid:active", "key:enter", f"wait-grid:Stopped 127.0.0.1:{local}", "grid:stopped")
            self.assert_closed(local)
            self.steps(script, "key:esc", "wait-grid-absent:tab listeners")

            if revision == 27:
                local = self.create(script, port, "127.0.0.1")
                self.steps(script, "key:esc", "wait-grid-absent:tab listeners",
                           "relay-drop:com.superlogical.terminal.ports", "bytes:1d66",
                           "wait-relay:cut", "wait-relay:open", "wait-grid:Pane or connection changed")
                self.assert_closed(local)
                self.steps(script, "bytes:1d66", f"wait-grid:[::1]:{port}", "key:tab",
                           "wait-grid:No local forwards.", "key:esc", "wait-grid-absent:tab listeners")

            local = self.create(script, port, "[::1]")
            self.steps(script, "grid:ipv6", "key:esc", "wait-grid-absent:tab listeners", "detach", "restored")
            self.assert_closed(local)

        wire = (lab.dir / "logs/relay.log").read_text()
        self.assertEqual(set(re.findall(r"down welcome r(\d+)$", wire, re.M)), {str(revision)}, wire)
        created = 3 if revision == 27 else 2
        self.assertEqual(len(re.findall(r"up request session\.new_block block=-$", wire, re.M)), created, wire)
        closed = re.findall(r"up request block\.close block=([0-9a-f]+)$", wire, re.M)
        self.assertEqual(len(closed), created, wire)
        self.assertEqual(len(set(closed)), created, wire)
        if EVIDENCE:
            dest = Path(EVIDENCE)
            dest.mkdir(parents=True, exist_ok=True)
            for name, grid in script.grids.items():
                (dest / f"forwarding-r{revision}-{name}.json").write_text(json.dumps(grid, ensure_ascii=False))

    def test_r20(self):
        self.run_matrix_case("snapshot.2683", 20)

    def test_r24(self):
        self.run_matrix_case("preview.25", 24)

    def test_r25(self):
        self.run_matrix_case("snapshot.2683", 25)

    def test_r27(self):
        self.run_matrix_case("snapshot.2742", 27)

    def run_open_case(self, build, revision):
        self.start_namespaced(build)
        with patch.dict(os.environ, TMPDIR=str(self.root)):
            lab = Lab(self.name)
        env = lab.env(TERM="xterm-256color", **api_revision_env(revision))
        cli = Path(SNAPSHOT) if SNAPSHOT else Path(SERVERS) / "0.1.0-snapshot.2683/rex"
        self.assertFalse(is_installed_rex(cli.resolve()))

        def request(url):
            return subprocess.Popen([str(cli), "-S", endpoint(lab, False), "--autostart=false", "open", url],
                                    env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

        with ExitStack() as cleanup:
            busy = cleanup.enter_context(socket.socket())
            busy.bind(("127.0.0.1", 0))
            busy.listen()
            port = busy.getsockname()[1]
            self.lab("rex", "new", "forwarding", "--window", "Services", "-c", lab.home,
                     "--shell", "none", "--", sys.executable, "-I", "-B", PANE, "forwarding", port)
            session, _, pane = self.target("forwarding").split(",")
            mirror = Mirror(GRID, env, "legacy", 100, 20)
            cleanup.callback(mirror.close)
            raw = bytearray()
            # Match the UID as seen by Rex, and keep the local listener outside its private network.
            pty = Pty(["unshare", "--user", "--map-root-user", "--", str(TUI), "-S", endpoint(lab, True),
                       "forwarding"], env, 100, 20, mirror,
                      on_read=lambda data, _: raw.extend(data))
            cleanup.callback(pty.close)
            script = Script(pty, legacy=False, server=TuiServerChecks(lab, env, True), capture=True)
            script.initial_modes = host_modes(mirror.call(b"grid", time.monotonic() + 8))
            def steps(*tokens):
                self.steps(script, *tokens)

            def blocks():
                inventory = json.loads(self.lab("rex", "block", "list", "-s", session, "--json"))
                return {block["block_id"] for block in inventory["blocks"]}

            def wait_log(marker):
                log = lab.dir / "logs/relay.log"
                deadline = time.monotonic() + 5
                while marker not in (wire := log.read_text()):
                    self.assertLess(time.monotonic(), deadline, wire)
                    steps("sleep:0.05")

            steps("wait-grid:FORWARDING-READY")
            url = f"http://127.0.0.1:{port}/fixture?q=a%20b#details"
            with request(url) as client:
                if revision >= 25:
                    steps("wait-grid:URL forward request", "bytes:1d62", "wait-grid:Review URL forward",
                          f"wait-grid:{url}", "grid:review", "key:esc", "wait-grid:Link request declined.",
                          "grid:declined")
                output, _ = client.communicate(timeout=12)
                self.assertNotEqual(client.returncode, 0, output)
                refusal = (b"Open requests require Rex API r25 or newer." if revision < 25
                           else b"Link request declined.")
                self.assertIn(refusal, output)
            steps("wait-grid-absent:Review URL forward")

            if revision >= 25:
                for address, family in [("127.0.0.1", "v4"), ("[::1]", "v6")]:
                    with request(f"http://{address}:{port}/fixture?q=a%20b#details") as client:
                        steps("wait-grid:URL forward request", "bytes:1d62", "wait-grid:Review URL forward",
                              f"grid:{family}-consent", "text:f", f"wait-grid:→ {address}:{port} on Rex",
                              "wait-grid:c copy URL", f"grid:{family}")
                        output, _ = client.communicate(timeout=12)
                        self.assertEqual(client.returncode, 0, output)
                    rows = "\n".join(grid_text(pty.grid(time.monotonic() + 8)))
                    local = int(re.search(r"http://127\.0\.0\.1:(\d+) →", rows)[1])
                    self.assertNotEqual(port, local)
                    self.assertEqual(len(re.findall(rb"\x1b\]52;c;", raw)), int(family == "v6"))
                    steps("text:c", "wait-grid:Forwarded URL sent", f"grid:{family}-copied")
                    copied = re.findall(rb"\x1b\]52;c;([^\x07]*)\x07", raw)
                    self.assertEqual(b64decode(copied[-1]).decode(), f"http://127.0.0.1:{local}/fixture?q=a%20b#details")
                    conn = HTTPConnection("127.0.0.1", local, timeout=5)
                    try:
                        conn.request("GET", "/fixture?q=a%20b")
                        response = conn.getresponse()
                        self.assertEqual(response.status, 200)
                        self.assertEqual(response.read(), f"LAB-HTTP-{family} /fixture?q=a%20b".encode())
                    finally:
                        conn.close()
                    if family == "v4":
                        dial, = blocks() - {pane}
                        steps("key:enter", f"wait-grid:Stopped 127.0.0.1:{local}", "grid:stopped")
                        self.assert_closed(local)
                        wait_log(f"down block_closed block={block_tag(dial)}")
                        self.assertEqual(blocks(), {pane})
                    steps("key:esc", "wait-grid-absent:enter stop")

            if revision == 27:
                self.assertEqual(len(blocks() - {pane}), 1)
                self.lab("relay", "hold", "session.new_block", "1500")
                wait_log("'hold': {'method': 'session.new_block'")
                with request(url) as client:
                    steps("wait-grid:URL forward request", "bytes:1d62", "wait-grid:Review URL forward", "text:f")
                    wait_log("holding the reply to session.new_block")
                    steps("signal:TERM")
                    signalled_at = time.monotonic_ns()
                    steps("wait-exit:-15", "restored")
                    output, _ = client.communicate(timeout=12)
                    self.assertNotEqual(client.returncode, 0, output)
                    self.assertIn(b"Link request declined.", output)
                wire = (lab.dir / "logs/relay.log").read_text()
                released_at, = re.findall(r"released the held reply at (\d+) ns", wire)
                self.assertGreater(int(released_at), signalled_at, wire)
            else:
                steps("detach", "restored")
            if revision >= 25:
                self.assert_closed(local)
                self.assertEqual(blocks(), {pane})

        wire = (lab.dir / "logs/relay.log").read_text()
        self.assertEqual(set(re.findall(r"down welcome r(\d+)$", wire, re.M)), {str(revision)}, wire)
        expected = {20: 0, 24: 0, 25: 2, 27: 3}[revision]
        self.assertEqual(len(re.findall(r"up request session\.new_block block=-$", wire, re.M)), expected, wire)
        closed = re.findall(r"up request block\.close block=([0-9a-f]+)$", wire, re.M)
        self.assertEqual(len(closed), expected, wire)
        self.assertEqual(len(set(closed)), expected, wire)
        self.assertEqual(len(re.findall(rb"\x1b\]52;c;", raw)), 2 if revision >= 25 else 0)
        if EVIDENCE and revision == 27:
            dest = Path(EVIDENCE)
            dest.mkdir(parents=True, exist_ok=True)
            for name, grid in script.grids.items():
                (dest / f"open-r{revision}-{name}.json").write_text(json.dumps(grid, ensure_ascii=False))

    def test_open_r20(self):
        self.run_open_case("snapshot.2683", 20)

    def test_open_r24(self):
        self.run_open_case("preview.25", 24)

    def test_open_r25(self):
        self.run_open_case("snapshot.2683", 25)

    def test_open_r27(self):
        self.run_open_case("snapshot.2742", 27)
