"""Fetch only the metadata for one target from the fixed release feed."""

from contextlib import closing, contextmanager
from dataclasses import asdict
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
import http.client
import json
import os
import re
import signal
import ssl
import time
from urllib.parse import urljoin, urlsplit

from release_discovery_trust import verify_discovered_release
from release_generations import same_record
from release_install_status import DiscoveryRefusal, compare_discovered, inspect
from release_manifest import GLIBC, MAX_BYTES, VERSION, _asset_name, _unique_object, manifest_name
from release_verify import MAX_BUNDLE_BYTES


REPOSITORY = "zzwong/rex-ox"
LATEST = f"https://api.github.com/repos/{REPOSITORY}/releases/latest"
DOWNLOAD = f"https://github.com/{REPOSITORY}/releases/download"
ASSET_HOSTS = {"release-assets.githubusercontent.com", "objects.githubusercontent.com"}
MAX_LISTING = 512 * 1024
MAX_CHUNK_FRAMING = 16 * 1024
TOKEN = rb"[!#$%&'*+.^_`|~0-9A-Za-z-]+"
QUOTED = rb'"(?:[\t\x20-\x21\x23-\x5b\x5d-\x7e\x80-\xff]|\\[\t\x20-\x7e\x80-\xff])*"'
CHUNK_LINE = re.compile(rb"([0-9A-Fa-f]++)(?:[ \t]*+;[ \t]*+" + TOKEN +
                        rb"(?:[ \t]*+=[ \t]*+(?:" + TOKEN + rb"|" + QUOTED + rb"))?)*")
TRAILER = re.compile(TOKEN + rb":[\t\x20-\x7e\x80-\xff]*")
MAX_REDIRECTS = 3
REQUEST_SECONDS = 4
FEED_SECONDS = 12
# A dead connection is reported after this long without a body byte. It rides
# out a Wi-Fi handover or TCP's first few retransmission backoffs.
ARCHIVE_STALL_SECONDS = 30
# The whole archive download, redirects included. It still lets a 64 MB
# archive arrive at 10 KB/s; a trickle that only beats the stall check stops here.
ARCHIVE_SECONDS = 2 * 60 * 60


class FeedError(ValueError):
    def __init__(self, kind, *, retry_at=None):
        self.result = {"kind": kind}
        if retry_at is not None:
            self.result["retry_at"] = retry_at
        super().__init__(kind)


@contextmanager
def _request_deadline(seconds):
    # Socket timeouts alone allow slow DNS, headers or trickled body bytes to
    # consume the entire operation. The helper owns this timer on its main thread.
    armed = True

    def expire(*_):
        # An alarm already pending when the request finished must not turn a
        # completed download into a timeout.
        if armed:
            raise TimeoutError

    def rearm(seconds):
        if seconds <= 0:
            raise TimeoutError
        signal.setitimer(signal.ITIMER_REAL, seconds)

    previous = signal.signal(signal.SIGALRM, expire)
    signal.setitimer(signal.ITIMER_REAL, seconds)
    try:
        yield rearm
    finally:
        armed = False
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


def _connect(url, timeout):
    # No proxy configuration, URL credentials, cookie jar or GitHub CLI.
    return http.client.HTTPSConnection(url.hostname, 443, timeout=timeout)


def _one_header(response, name):
    values = response.headers.get_all(name, [])
    if len(values) > 1:
        raise ValueError("ambiguous response header")
    return values[0] if values else None


def _retry_at(response, now):
    value = _one_header(response, "Retry-After")
    reset = _one_header(response, "X-RateLimit-Reset")
    remaining = _one_header(response, "X-RateLimit-Remaining")
    if (response.status != 429 and remaining != "0" and value is None):
        return None
    times = [now + 60] if value is None and (reset is None or remaining != "0") else []
    if value is not None:
        if re.fullmatch(r"[0-9]{1,12}", value):
            times.append(now + int(value))
        else:
            try:
                when = parsedate_to_datetime(value)
                if when.tzinfo is None:
                    when = when.replace(tzinfo=timezone.utc)
                times.append(int(when.timestamp()))
            except (ValueError, OverflowError, TypeError, OSError):
                times.append(now + 60)
    if remaining == "0" and reset is not None and re.fullmatch(r"[0-9]{1,12}", reset):
        times.append(int(reset))
    return max([now + 1, *(times or [now + 60])])


def _url(url, first, *, asset):
    # The first hop is derived here. An unsigned listing never supplies a URL.
    # The redirect can carry GitHub's signed query but cannot leave its delivery hosts.
    if any(c.isspace() or ord(c) < 32 or ord(c) == 127 or c == "\\" for c in url):
        raise ValueError("invalid release URL")
    parts = urlsplit(url)
    if (parts.scheme != "https" or parts.username is not None or parts.password is not None
            or parts.port not in (None, 443) or parts.fragment or not parts.path.startswith("/")
            or (url != first and not (asset and parts.hostname in ASSET_HOSTS))):
        raise ValueError("unexpected release URL")
    return parts


def _chunks(stream, limit):
    # HTTPResponse's decoder discards separators and accepts EOF after the
    # last chunk. Read from its buffered stream so framing is verified too.
    framing = MAX_CHUNK_FRAMING

    def line():
        nonlocal framing
        raw = stream.readline(framing + 1)
        framing -= len(raw)
        if framing < 0 or not raw.endswith(b"\r\n"):
            raise ValueError("invalid chunk framing")
        return raw[:-2]

    remaining = limit
    while True:
        match = CHUNK_LINE.fullmatch(line())
        if match is None:
            raise ValueError("invalid chunk size or extension")
        size = int(match[1], 16)
        if size == 0:
            while trailer := line():
                if TRAILER.fullmatch(trailer) is None:
                    raise ValueError("invalid chunk trailer")
            return
        if size > remaining:
            raise ValueError("invalid response body")
        remaining -= size
        while size:
            chunk = stream.read1(min(size, 128 * 1024))
            if not chunk:
                raise ValueError("truncated chunk")
            size -= len(chunk)
            yield chunk
        if framing < 2 or stream.read(2) != b"\r\n":
            raise ValueError("invalid chunk separator")
        framing -= 2


def _body(response, limit):
    from io import BytesIO

    result = BytesIO()
    _stream(response, limit, result)
    return result.getvalue()


class _LocalFailure(Exception):
    """A failure of the caller's output, kept apart from network failures."""


class _Sink:
    """Deliver body bytes to the caller and restart the stall timer on each one."""

    def __init__(self, output, arrived):
        self.output = output
        self.arrived = arrived

    def expect(self, total):
        self._deliver(self.output.expect, total)

    def write(self, data):
        self.arrived()
        self._deliver(self.output.write, data)

    @staticmethod
    def _deliver(method, value):
        try:
            method(value)
        except TimeoutError:
            # The stall timer fired while the output was busy: still a network stall.
            raise
        except (OSError, ValueError) as error:
            raise _LocalFailure from error


def _stream(response, limit, output, expect=None):
    encoding = _one_header(response, "Content-Encoding")
    transfer = _one_header(response, "Transfer-Encoding")
    length = _one_header(response, "Content-Length")
    if encoding not in (None, "identity") or (transfer is not None and (not response.chunked or length is not None)):
        raise ValueError("unexpected response encoding")
    if length is not None and (not re.fullmatch(r"[0-9]{1,12}", length) or int(length) > limit):
        raise ValueError("invalid response length")
    if expect is not None:
        expect(None if length is None else int(length))
    total = 0
    if response.chunked:
        for chunk in _chunks(response.fp, limit):
            total += len(chunk)
            output.write(chunk)
    else:
        while chunk := response.read1(min(128 * 1024, limit - total + 1)):
            total += len(chunk)
            if total > limit:
                raise ValueError("invalid response body")
            output.write(chunk)
    if not total or (length is not None and total != int(length)):
        raise ValueError("invalid response body")


class Feed:
    def __init__(self, seconds=None):
        self.deadline = time.monotonic() + (FEED_SECONDS if seconds is None else seconds)

    def _get(self, first, limit, *, asset=False, output=None, invalid=None):
        invalid = invalid or ("verification_failed" if asset else "unavailable")
        # An archive has its own budget: it fails when bytes stop arriving, not
        # after a fixed time that a slow but working link cannot meet.
        cap = None if output is None else time.monotonic() + ARCHIVE_SECONDS
        url = first
        receiving = False
        try:
            for _ in range(MAX_REDIRECTS + 1):
                parts = _url(url, first, asset=asset)
                if cap is None:
                    remaining = min(self.deadline - time.monotonic(), REQUEST_SECONDS)
                else:
                    remaining = min(cap - time.monotonic(), ARCHIVE_STALL_SECONDS)
                if remaining <= 0:
                    raise TimeoutError
                # For an archive the socket timeout is the stall window for each receive.
                with _request_deadline(remaining) as rearm, closing(_connect(parts, remaining)) as connection:
                    target = parts.path + (f"?{parts.query}" if parts.query else "")
                    connection.request("GET", target, headers={
                        "Accept": "application/octet-stream" if asset else "application/vnd.github+json",
                        "User-Agent": "rex-ox-update-check",
                        "Connection": "close",
                    })
                    with connection.getresponse() as reply:
                        if reply.status == 200:
                            if output is None:
                                return _body(reply, limit)
                            assert cap is not None  # set whenever output is
                            receiving = True
                            sink = _Sink(output, lambda: rearm(min(cap - time.monotonic(), ARCHIVE_STALL_SECONDS)))
                            return _stream(reply, limit, sink, expect=sink.expect)
                        if reply.status in (301, 302, 303, 307, 308):
                            location = _one_header(reply, "Location")
                            if not location or any(ord(c) < 32 or ord(c) == 127 for c in location):
                                raise ValueError("invalid redirect")
                            url = urljoin(url, location)
                            continue
                        if reply.status in (403, 429):
                            retry_at = _retry_at(reply, int(time.time()))
                            if retry_at is not None:
                                raise FeedError("rate_limited", retry_at=retry_at)
                        raise FeedError(invalid)
        except FeedError:
            raise
        except _LocalFailure as failure:
            cause = failure.__cause__
            assert cause is not None  # _Sink always chains the original error
            raise cause from None
        except TimeoutError:
            raise FeedError("timed_out") from None
        except (http.client.RemoteDisconnected, ConnectionError):
            # The server was reachable; it dropped an archive it had started sending.
            raise FeedError(invalid if receiving else "offline") from None
        except (ssl.SSLError, http.client.HTTPException, ValueError):
            raise FeedError(invalid) from None
        except OSError:
            raise FeedError("offline") from None
        raise FeedError(invalid)

    def metadata(self, arch):
        tag = listed_release(self._get(LATEST, MAX_LISTING), arch)
        return tag, *self.tag_metadata(tag, arch)

    def tag_metadata(self, tag, arch):
        manifest = manifest_name(tag[1:], arch)
        base = f"{DOWNLOAD}/{tag}/{manifest}"
        return (self._get(base, MAX_BYTES, asset=True),
                self._get(f"{base}.sigstore.json", MAX_BUNDLE_BYTES, asset=True))

    def archive(self, release, output):
        from release_payload import MAX_ARCHIVE_BYTES

        if release.asset_name != _asset_name("tar", release.tag[1:], release.arch):
            raise ValueError("invalid archive name")
        self._get(f"{DOWNLOAD}/{release.tag}/{release.asset_name}", MAX_ARCHIVE_BYTES,
                  asset=True, output=output, invalid="download_failed")


def _invalid_constant(_):
    raise ValueError("invalid JSON constant")


def _listing(data):
    try:
        release = json.loads(data.decode("utf-8"), object_pairs_hook=_unique_object,
                             parse_constant=_invalid_constant)
        tag = release["tag_name"]
        published = release["published_at"]
        assets = release["assets"]
        if (release["draft"] is not False or release["prerelease"] is not False
                or not isinstance(tag, str) or len(tag) > 63 or not re.fullmatch(rf"v{VERSION}", tag)
                or any(int(part) > (1 << 64) - 1 for part in tag[1:].split("."))
                or not re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z", published)
                or datetime.fromisoformat(published).astimezone(timezone.utc) > datetime.now(timezone.utc) or not isinstance(assets, list)):
            raise ValueError
        names = {}
        for asset in assets:
            name, state = asset["name"], asset["state"]
            if (not isinstance(name, str) or not name or name in names or not isinstance(state, str)):
                raise ValueError
            names[name] = state
    except (KeyError, TypeError, ValueError, RecursionError):
        raise FeedError("unavailable") from None
    return tag, names


def listed_release(data, arch):
    """Return the latest tag if it lists exactly this target's archive, manifest and proof, all uploaded."""
    tag, names = _listing(data)
    version = tag[1:]
    tar = _asset_name("tar", version, arch)
    manifest = manifest_name(version, arch)
    bundle = manifest + ".sigstore.json"
    target = re.compile(rf"rex-ox-.*-linux-{arch}\.(?:tar\.gz|manifest-v1\.json(?:\.sigstore\.json)?)")
    seen = {name for name in names if target.fullmatch(name)}
    expected = {tar, manifest, bundle}
    if not seen:
        raise FeedError("no_package")
    if seen != expected or any(names[name] != "uploaded" for name in expected):
        raise FeedError("verification_failed")
    return tag


def _glibc_compatible(required):
    try:
        current = os.confstr("CS_GNU_LIBC_VERSION") or ""
        if not re.fullmatch(rf"glibc {GLIBC}", current):
            return False
        def components(text):
            return tuple(map(int, (text + ".0").split(".")[:3]))

        return components(current.removeprefix("glibc ")) >= components(required)
    except (OSError, ValueError):
        return False


def check(fd, expected, *, retain_for_publication=None, **inputs):
    """Check from the last local identity, then compare under fresh shared locks."""
    prior = inspect(fd, **inputs)
    if prior["reason"] == "install_busy":
        return {"status": prior, "result": {"kind": "busy"}}
    if not prior["capabilities"]["update"]:
        return {"status": prior, "result": {"kind": "ineligible"}}
    if not same_record(prior["identity"], expected):
        return {"status": prior, "result": {"kind": "changed"}}

    release = None
    try:
        arch = prior["identity"]["effective_floor"]["arch"]
        tag, manifest, bundle = Feed().metadata(arch)
        candidate = verify_discovered_release(tag, arch, manifest, bundle,
                                              trust=inputs["discovery_trust"], search_path=inputs.get("launch_path"))
        if _glibc_compatible(candidate.min_glibc):
            release = candidate
            result = {"kind": "verification_failed"}
        else:
            result = {"kind": "incompatible"}
    except FeedError as error:
        result = error.result
    except (OSError, ValueError):
        result = {"kind": "verification_failed"}

    def compare(install, record, selected, floor, policy):
        nonlocal result
        assert release is not None  # check() passes compare only with a release
        try:
            comparison = compare_discovered(install, record, selected, floor, release, policy)
        except DiscoveryRefusal:
            return
        result = {"kind": "conflict" if comparison == "reserved_conflict" else comparison}
        if comparison == "available":
            result["offer"] = asdict(release)
        elif comparison == "current":
            result["tag"] = release.tag

    def matches(status):
        return status["capabilities"]["update"] and same_record(status["identity"], expected)

    def capture(status, locks):
        if result["kind"] in ("available", "current") and matches(status):
            assert retain_for_publication is not None  # passed only when set
            retain_for_publication(locks)

    latest = inspect(fd, **inputs, compare_release=compare if release is not None else None,
                     capture_publication=capture if release is not None and retain_for_publication is not None else None)
    if not matches(latest):
        result = {"kind": "busy" if latest["reason"] == "install_busy" else "changed"}
    return {"status": latest, "result": result}
