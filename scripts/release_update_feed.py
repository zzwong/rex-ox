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
    def expire(*_):
        raise TimeoutError

    previous = signal.signal(signal.SIGALRM, expire)
    signal.setitimer(signal.ITIMER_REAL, seconds)
    try:
        yield
    finally:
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

    data = bytearray()
    while True:
        match = CHUNK_LINE.fullmatch(line())
        if match is None:
            raise ValueError("invalid chunk size or extension")
        size = int(match[1], 16)
        if size == 0:
            while trailer := line():
                if TRAILER.fullmatch(trailer) is None:
                    raise ValueError("invalid chunk trailer")
            return data
        if size > limit - len(data):
            raise ValueError("invalid response body")
        chunk = stream.read(size)
        if len(chunk) != size or framing < 2 or stream.read(2) != b"\r\n":
            raise ValueError("invalid chunk separator")
        framing -= 2
        data.extend(chunk)


def _body(response, limit):
    encoding = _one_header(response, "Content-Encoding")
    transfer = _one_header(response, "Transfer-Encoding")
    length = _one_header(response, "Content-Length")
    if encoding not in (None, "identity") or (transfer is not None and (not response.chunked or length is not None)):
        raise ValueError("unexpected response encoding")
    if length is not None and (not re.fullmatch(r"[0-9]{1,12}", length) or int(length) > limit):
        raise ValueError("invalid response length")
    if response.chunked:
        data = _chunks(response.fp, limit)
    else:
        data = response.read(limit + 1)
    if len(data) > limit:
        raise ValueError("invalid response body")
    if not data or (length is not None and len(data) != int(length)):
        raise ValueError("invalid response body")
    return bytes(data)


class Feed:
    def __init__(self):
        self.deadline = time.monotonic() + FEED_SECONDS

    def _get(self, first, limit, *, asset=False):
        invalid = "verification_failed" if asset else "unavailable"
        url = first
        try:
            for _ in range(MAX_REDIRECTS + 1):
                parts = _url(url, first, asset=asset)
                remaining = min(self.deadline - time.monotonic(), REQUEST_SECONDS)
                if remaining <= 0:
                    raise TimeoutError
                with _request_deadline(remaining), closing(_connect(parts, remaining)) as connection:
                    target = parts.path + (f"?{parts.query}" if parts.query else "")
                    connection.request("GET", target, headers={
                        "Accept": "application/octet-stream" if asset else "application/vnd.github+json",
                        "User-Agent": "rex-ox-update-check",
                        "Connection": "close",
                    })
                    with connection.getresponse() as reply:
                        if reply.status == 200:
                            return _body(reply, limit)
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
        except TimeoutError:
            raise FeedError("timed_out") from None
        except (http.client.RemoteDisconnected, ConnectionError):
            raise FeedError("offline") from None
        except (ssl.SSLError, http.client.HTTPException, ValueError):
            raise FeedError(invalid) from None
        except OSError:
            raise FeedError("offline") from None
        raise FeedError(invalid)

    def metadata(self, arch):
        tag, names = _listing(self._get(LATEST, MAX_LISTING))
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
        base = f"{DOWNLOAD}/{tag}"
        return (tag, self._get(f"{base}/{manifest}", MAX_BYTES, asset=True),
                self._get(f"{base}/{bundle}", MAX_BUNDLE_BYTES, asset=True))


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
                or datetime.fromisoformat(published) > datetime.now(timezone.utc) or not isinstance(assets, list)):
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
            retain_for_publication(locks)

    latest = inspect(fd, **inputs, compare_release=compare if release is not None else None,
                     capture_publication=capture if release is not None and retain_for_publication is not None else None)
    if not matches(latest):
        result = {"kind": "changed"}
    return {"status": latest, "result": result}
