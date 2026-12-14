"""Loopback release feed and the narrow curl fixture used by the update lab."""

import http.client
import json
import re
import sys
import threading
from collections import deque
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HOST, PORT = "127.0.0.1", 18237
REPO = "https://github.com/zzwong/rex-ox"
LATEST = "/releases/latest"
REJECT = "/fixture/reject"
VERSION = r"(?:0|[1-9][0-9]{0,9})(?:\.(?:0|[1-9][0-9]{0,9})){2}"
BASENAME = r"[A-Za-z0-9][A-Za-z0-9._-]*"
CURL_FLAGS = "-q --silent --show-error --globoff --proto =https --tlsv1.2 --connect-timeout 30 --max-time 900".split()
WRITE_OUT = "%{http_code} %{redirect_url}"


@dataclass(frozen=True)
class _Request:
    path: str
    installer: bool = False
    body: bytes = b""
    location: str = ""
    asset: Path | None = None
    interrupt: bool = False
    hold: bool = False


class Feed:
    """Append expectations in request order and check them without clearing failures."""

    def __init__(self, port=0):
        self.port = port
        self.requests: list[str] = []  # GET targets in arrival order, including mismatches.
        self.listed = threading.Event()
        self.held = threading.Event()
        self.release = threading.Event()
        self._pending: deque[_Request] = deque()
        self._errors: list[str] = []
        self._lock = threading.Lock()

    def expect(self, version, assets, *, listing=False, latest=False, interrupt=False, hold=False):
        """Queue GUI metadata, installer redirect, then assets in mapping order."""
        if not re.fullmatch(VERSION, version):
            raise ValueError(f"expected a bare release version, got {version!r}")
        if (interrupt or hold) and sum(name.endswith(".tar.gz") for name in assets) != 1:
            raise ValueError("a download fault requires exactly one archive")
        tag = f"v{version}"
        location = f"{REPO}/releases/tag/{tag}"
        queue = []
        if listing:
            body = json.dumps(dict(tag_name=tag, html_url=location, draft=False, prerelease=False)).encode()
            queue.append(_Request(LATEST, body=body))
        if latest:
            queue.append(_Request(LATEST, installer=True, location=location))
        for name, asset in assets.items():
            if not re.fullmatch(BASENAME, name):
                raise ValueError(f"expected an asset basename, got {name!r}")
            archive = name.endswith(".tar.gz")
            queue.append(_Request(f"/releases/download/{tag}/{name}", installer=True, asset=Path(asset),
                                  interrupt=archive and interrupt, hold=archive and hold))
        with self._lock:
            if listing:
                self.listed.clear()
            if hold:
                self.held.clear()
                self.release.clear()
            self._pending.extend(queue)

    def _take(self, path, installer):
        with self._lock:
            self.requests.append(path)
            next_request = self._pending[0] if self._pending else None
            if next_request and (path, installer) == (next_request.path, next_request.installer):
                return self._pending.popleft()
            source = "installer" if installer else "GUI"
            expected = next_request.path if next_request else "no request"
            self._errors.append(f"unexpected {source} GET {path!r}; next: {expected}")
            return None

    def _fail(self, message):
        with self._lock:
            self._errors.append(message)

    def finish(self):
        """Raise AssertionError if a request was rejected or is still pending."""
        with self._lock:
            errors = self._errors.copy()
            if self._pending:
                errors.append(f"unconsumed requests: {[request.path for request in self._pending]}")
        if errors:
            raise AssertionError("\n".join(errors))

    def __enter__(self):
        self._server = _Server((HOST, self.port), _Handler)
        self.port = self._server.server_port
        self._server.feed = self
        self._thread = threading.Thread(target=self._server.serve_forever, kwargs={"poll_interval": 0.05})
        self._thread.start()
        return self

    def disconnect(self):
        self.release.set()
        self._server.shutdown()
        self._server.server_close()
        self._thread.join()

    def __exit__(self, _exc_type, exc, _traceback):
        self.disconnect()
        try:
            self.finish()
        except AssertionError as failure:
            if exc is None:
                raise
            exc.add_note(f"Release feed: {failure}")

    def install_curl(self, tools: Path) -> Path:
        """Write curl into a private PATH directory; never invoke the real curl."""
        tools.mkdir(parents=True, exist_ok=True)
        curl = tools / "curl"
        with curl.open("x") as script:
            script.write(
                "#!/usr/bin/python3 -I\n"
                "import sys\n"
                "from pathlib import Path\n"
                "sys.dont_write_bytecode = True\n"
                f"sys.path.insert(0, {str(Path(__file__).resolve().parent)!r})\n"
                "from update_feed import fixture_main\n"
                f"sys.exit(fixture_main({self.port}, Path(sys.argv[0]).name, sys.argv[1:]))\n"
            )
        curl.chmod(0o755)
        return curl


class _Server(ThreadingHTTPServer):
    # Join handlers at shutdown so they cannot report a failure after finish().
    daemon_threads = False

    def get_request(self):
        conn, addr = super().get_request()
        conn.settimeout(5)
        return conn, addr


class _Handler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def send_error(self, code, message=None, explain=None):
        self.server.feed._fail(f"rejected HTTP request: {self.requestline!r} ({code})")
        super().send_error(code, message, explain)

    def _local(self):
        if self.headers.get_all("Host") != [f"{HOST}:{self.server.server_port}"]:
            self.send_error(400, "Expected loopback Host")
            return False
        return True

    def _headers(self, status, size, **headers):
        self.send_response(status)
        self.send_header("Content-Length", str(size))
        for name, value in headers.items():
            self.send_header(name.replace("_", "-"), value)
        self.end_headers()

    def do_POST(self):
        if not self._local():
            return
        reason = self.headers.get("X-Fixture-Error")
        if self.requestline.split()[1] != REJECT or not reason:
            self.send_error(400, "Invalid fixture rejection report")
            return
        self.server.feed._fail(f"fixture rejected invocation: {reason}")
        self._headers(204, 0)

    def do_GET(self):
        if not self._local():
            return
        # BaseHTTPRequestHandler normalizes leading slashes in self.path.
        path = self.requestline.split()[1]
        marker = self.headers.get_all("X-Fixture-Curl")
        if marker not in (None, ["1"]):
            self.send_error(400, "Invalid fixture tool marker")
            return
        feed = self.server.feed
        request = feed._take(path, marker is not None)
        if request is None:
            self._headers(400, 0)
        elif request.asset is None:
            if request.location:
                self._headers(302, 0, Location=request.location)
            else:
                self._headers(200, len(request.body), Content_Type="application/json")
                self.wfile.write(request.body)
                feed.listed.set()
        else:
            self._asset(request)

    def _asset(self, request):
        feed = self.server.feed
        try:
            source = request.asset.open("rb")
        except OSError:
            feed._fail(f"missing or unreadable asset: {request.path}")
            self._headers(404, 0)
            return
        with source:
            try:
                size = source.seek(0, 2)
                source.seek(0)
                if request.interrupt and not size:
                    raise OSError("cannot interrupt an empty archive")
                headers = {"X_Fixture_Interrupt": "1"} if request.interrupt else {}
                self._headers(200, size, **headers)
                if request.hold:
                    feed.held.set()
                    feed.release.wait()
                remaining = size // 2 if request.interrupt else size
                while remaining:
                    chunk = source.read(min(remaining, 65536))
                    if not chunk:
                        raise OSError("asset ended before the advertised length")
                    self.wfile.write(chunk)
                    remaining -= len(chunk)
            except (BrokenPipeError, ConnectionResetError) as exc:
                # The installer can be cancelled while waiting for a held archive.
                if not request.hold:
                    feed._fail(f"download disconnected: {request.path}: {exc}")
            except OSError as exc:
                feed._fail(f"cannot serve asset: {request.path}: {exc}")


def report_error(port, reason, status=2):
    print(f"fixture curl: {reason}", file=sys.stderr)
    connection = http.client.HTTPConnection(HOST, port, timeout=5)
    try:
        connection.request("POST", REJECT, headers={"X-Fixture-Error": ascii(reason)[:999]})
        connection.getresponse().read()
    except (OSError, http.client.HTTPException) as exc:
        print(f"fixture curl: cannot report rejection: {exc}", file=sys.stderr)
    finally:
        connection.close()
    return status


def fixture_main(port, tool, args):
    """Implement only the installer's curl command line and release URLs."""
    def _reject(reason, status=2):
        return report_error(port, reason, status)

    if tool != "curl":
        return _reject(f"unknown fixture tool: {tool}")
    fixed = len(CURL_FLAGS)
    if (args[:fixed] != CURL_FLAGS or len(args) != fixed + 8
            or args[fixed] != "--max-filesize" or args[fixed + 2] != "--output"
            or args[fixed + 4:fixed + 7] != ["--write-out", WRITE_OUT, "--"]
            or not re.fullmatch(r"[1-9][0-9]{0,9}", args[fixed + 1])
            or not args[fixed + 3]):
        return _reject("unsupported arguments")
    limit, output, url = int(args[fixed + 1]), args[fixed + 3], args[-1]
    path = url.removeprefix(REPO)
    if path == url or (path != LATEST and not re.fullmatch(rf"/releases/download/v{VERSION}/{BASENAME}", path)):
        return _reject("unsupported release URL")

    # Do not consult proxy settings, resolve the release origin, or follow a redirect.
    connection = http.client.HTTPConnection(HOST, port, timeout=90)
    try:
        connection.request("GET", path, headers={"X-Fixture-Curl": "1"})
        response = connection.getresponse()
        if response.status not in (200, 302, 404):
            return _reject(f"unexpected HTTP status {response.status} for {path}")
        length = response.length
        if length is None or length > limit:
            return _reject(f"invalid download length for {path}", status=63)
        with Path(output).open("wb") as sink:
            while chunk := response.read(65536):
                sink.write(chunk)
        if response.length:
            if response.getheader("X-Fixture-Interrupt") == "1":
                return 18
            return _reject(f"incomplete response for {path}", status=18)
        print(f"{response.status} {response.getheader('Location', '')}", end="")
        return 0
    except (OSError, http.client.HTTPException) as exc:
        return _reject(f"transfer failed for {path}: {exc}")
    finally:
        connection.close()
