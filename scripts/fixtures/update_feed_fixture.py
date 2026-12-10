"""Recording loopback transport for update-check tests. Never embedded in release builds."""

from contextlib import contextmanager
from dataclasses import dataclass, field
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time


def helper_call(program, image, expected=..., search_path=None, before_ack=None, *, apply=None, select=None,
                home="/", cancel=None, restart=None, progress=None):
    mutation = apply is not None or select is not None
    temp = os.environ.get("TMPDIR", "/var/tmp")
    with tempfile.TemporaryFile(dir=temp) as arg, tempfile.TemporaryFile(dir=temp) as code:
        args = [sys.executable, "-I", "-B", "-", "--exe-fd", str(image.fileno())]
        fds = [image.fileno()]
        if expected is not ...:
            arg.write(json.dumps(expected).encode())
            arg.seek(0)
            args.extend(["--check-fd", str(arg.fileno())])
            fds.append(arg.fileno())
        for mode, request in (("--apply-fd", apply), ("--select-fd", select), ("--restart-fd", restart)):
            if request is not None:
                assert expected is ...
                arg.write(json.dumps(request).encode())
                arg.seek(0)
                args.extend([mode, str(arg.fileno())])
                fds.append(arg.fileno())
        if cancel is not None:
            args.extend(["--cancel-fd", str(cancel.fileno())])
            fds.append(cancel.fileno())
        if progress is not None:
            args.extend(["--progress-fd", str(progress)])
            fds.append(progress)
        env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LC_ALL": "C"}
        if home is not None:
            env["HOME"] = str(home)
        if search_path is not None:
            env["REX_OX_STATUS_LAUNCH_PATH"] = search_path
        if expected is ... and not mutation:
            result = subprocess.run(args, input=program, capture_output=True, pass_fds=fds, timeout=65, env=env)
            if result.returncode:
                raise AssertionError(result.stderr.decode())
            return json.loads(result.stdout)

        code.write(program)
        code.seek(0)
        channel, peer = socket.socketpair()
        with channel, peer, subprocess.Popen(args, stdin=code, stdout=peer, stderr=subprocess.PIPE,
                                              pass_fds=fds, env=env) as child:
            peer.close()
            try:
                channel.settimeout(65)
                with channel.makefile('rb') as stream:
                    raw = stream.read(16 * 1024 + 1)
                if not raw:
                    _, errors = child.communicate(timeout=2)
                    raise AssertionError(errors.decode() or f'helper exited with {child.returncode}')
                reply = json.loads(raw)
                deadline = reply['publish_by_ns']
                if before_ack is not None:
                    before_ack({**reply['reply'], 'publish_by_ns': deadline} if mutation else reply)
                if deadline is not None:
                    channel.sendall(b'\x01')
                _, errors = child.communicate(timeout=2)
            finally:
                if child.poll() is None:
                    child.kill()
            if child.returncode:
                raise AssertionError(errors.decode())
            return reply['reply'] if mutation else reply


@dataclass
class Response:
    status: int = 200
    body: bytes = b""
    headers: list = field(default_factory=list)
    gate: threading.Event | None = None
    # Send the body in pieces of this many bytes, this many seconds apart.
    piece: int = 0
    pause: float = 0.0
    # After this many body bytes, wait for stall_gate before sending the rest.
    stall_at: int | None = None
    stall_gate: threading.Event | None = None
    # After this many body bytes, reset the connection.
    reset_at: int | None = None


class Recorder(ThreadingHTTPServer):
    def __init__(self, port=0):
        super().__init__(("127.0.0.1", port), Handler)
        self.routes = {}
        self.requests = []
        self.unexpected_methods = []
        self.request_lock = threading.Lock()

    def record_request(self, host, path, headers, method):
        record = (host, path, headers, method)
        with self.request_lock:
            self.requests.append(record)
            if method != "GET":
                self.unexpected_methods.append(record)

    def drain_requests(self):
        with self.request_lock:
            snapshot = self.requests[:]
            self.requests.clear()
            return snapshot

    def connector_source(self):
        # Keep the production host and request target for the HTTP decoder and
        # recorder. Only the socket that carries this request is different.
        return f'''
import http.client
import socket

class LoopbackConnection(http.client.HTTPConnection):
    def connect(self):
        self.sock = socket.create_connection(("127.0.0.1", {self.server_port}), self.timeout)

def connect(url, timeout):
    assert url.scheme == "https" and url.hostname in {{
        "api.github.com", "github.com", "release-assets.githubusercontent.com", "objects.githubusercontent.com"
    }}
    return LoopbackConnection(url.hostname, timeout=timeout)
'''

    def connector(self):
        namespace = {}
        exec(self.connector_source(), namespace)
        return namespace["connect"]

    def embed_transport(self, program):
        before, marker, after = program.partition(b'sys.modules["release_install_status"].embedded_main')
        assert marker
        return (before + self.connector_source().encode()
                + b'\nsys.modules["release_update_feed"]._connect = connect\n' + marker + after)


def embed_package_evidence(program, root):
    """Make the embedded helper query only a synthetic package database."""
    tools = root / "package-tools"
    database = root / "package-db"
    tools.mkdir(exist_ok=True)
    database.mkdir(exist_ok=True)
    (database / "status").write_text("Package: lab-example\nStatus: install ok installed\n")
    query = tools / "dpkg-query"
    query.write_text('''#!/bin/sh
[ "$#" = 5 ] && [ "$1" = --admindir ] && [ -s "$2/status" ] && [ "$3" = -S ] && [ "$4" = -- ] || exit 2
printf 'dpkg-query: no path found matching pattern %s\\n' "$5" >&2
exit 1
''')
    query.chmod(0o700)
    before, marker, after = program.partition(b'sys.modules["release_install_status"].embedded_main')
    assert marker
    evidence = f'''
_status = sys.modules["release_install_status"]
_status.PACKAGE_TOOL_PATH = {str(tools)!r}
_status.PACKAGE_DATABASES = {{"dpkg": (_status.Path({str(database)!r}),)}}
'''
    return before + evidence.encode() + marker + after


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def parse_request(self):
        if not super().parse_request():
            return False
        self.server.record_request(self.headers.get("Host"), self.path, dict(self.headers), self.command)
        return True

    def do_GET(self):
        self.close_connection = True
        spec = self.server.routes.get((self.headers.get("Host"), self.path), Response(status=404))
        if spec.gate is not None:
            spec.gate.wait(5)
        try:
            self.send_response(spec.status)
            if not any(name.lower() in ("content-length", "transfer-encoding") for name, _ in spec.headers):
                self.send_header("Content-Length", str(len(spec.body)))
            for name, value in spec.headers:
                self.send_header(name, value)
            self.end_headers()
            step = spec.piece or len(spec.body) or 1
            stalled = spec.stall_at is None
            for start in range(0, len(spec.body), step):
                if spec.reset_at is not None and start >= spec.reset_at:
                    self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
                    self.connection.close()
                    return
                if not stalled and start >= spec.stall_at:
                    stalled = True
                    if spec.stall_gate is not None:
                        spec.stall_gate.wait(10)
                self.wfile.write(spec.body[start:start + step])
                if spec.pause:
                    time.sleep(spec.pause)
        except (BrokenPipeError, ConnectionResetError):
            pass


@contextmanager
def recorder(port=0):
    # A lab GUI's helper was built with its port, so the lab passes that one.
    with Recorder(port) as server:
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()
    assert not server.unexpected_methods, f"Unexpected release request methods: {server.unexpected_methods!r}"


def listing(tag, names, **changes):
    return Response(body=json.dumps({
        "tag_name": tag, "draft": False, "prerelease": False, "published_at": "2020-01-01T00:00:00Z",
        "assets": [{"name": name, "state": "uploaded", "browser_download_url": "https://example.invalid/ignore"}
                   for name in names],
        "target_commitish": "ignore", "body": "<a href='https://example.invalid/ignore'>ignore</a>", **changes,
    }).encode())