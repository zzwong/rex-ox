"""Recording loopback transport for update-check tests. Never embedded in release builds."""

from contextlib import contextmanager
from dataclasses import dataclass, field
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import threading


@dataclass
class Response:
    status: int = 200
    body: bytes = b""
    headers: list = field(default_factory=list)
    gate: threading.Event | None = None


class Recorder(ThreadingHTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.routes = {}
        self.requests = []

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

    def do_GET(self):
        self.close_connection = True
        host = self.headers["Host"]
        self.server.requests.append((host, self.path, dict(self.headers)))
        spec = self.server.routes.get((host, self.path), Response(status=404))
        if spec.gate is not None:
            spec.gate.wait(5)
        try:
            self.send_response(spec.status)
            if not any(name.lower() in ("content-length", "transfer-encoding") for name, _ in spec.headers):
                self.send_header("Content-Length", str(len(spec.body)))
            for name, value in spec.headers:
                self.send_header(name, value)
            self.end_headers()
            self.wfile.write(spec.body)
        except (BrokenPipeError, ConnectionResetError):
            pass


@contextmanager
def recorder():
    with Recorder() as server:
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


def listing(tag, names, **changes):
    return Response(body=json.dumps({
        "tag_name": tag, "draft": False, "prerelease": False, "published_at": "2020-01-01T00:00:00Z",
        "assets": [{"name": name, "state": "uploaded", "browser_download_url": "https://example.invalid/ignore"}
                   for name in names],
        "target_commitish": "ignore", "body": "<a href='https://example.invalid/ignore'>ignore</a>", **changes,
    }).encode())