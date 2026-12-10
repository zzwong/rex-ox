#!/usr/bin/env python3
"""Exercise the manual update check without contacting the public feed."""

import ast
from copy import deepcopy
from dataclasses import replace
from datetime import date, datetime
import errno
import fcntl
from hashlib import sha256
import json
import os
from pathlib import Path
import runpy
import shlex
import shutil
import signal
import ssl
import stat
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from urllib.parse import urlsplit

SCRIPTS = Path(__file__).resolve().parent
sys.path[:0] = [str(SCRIPTS / "fixtures"), str(SCRIPTS)]
import release_apply_update as writer
import release_update_feed as feed
from release_discovery_trust import DiscoveredRelease, PolicyIdentity, require_discovery_prerequisites
from release_install_status import GUIDANCE, compare_discovered
from release_manifest import manifest_name
import release_ownership as ownership
import release_payload as payload
from release_status_bundle import production_inputs, status_program
from update_feed_fixture import Response, embed_package_evidence, helper_call, listing, recorder

A, B, ARCH = "v1.2.3", "v1.2.4", "x86_64"
A_COMMIT, B_COMMIT = "a" * 40, "b" * 40
LATEST = ("api.github.com", urlsplit(feed.LATEST).path)


def assets(tag, arch=ARCH):
    manifest = manifest_name(tag[1:], arch)
    return f"rex-ox-{tag[1:]}-linux-{arch}.tar.gz", manifest, manifest + ".sigstore.json"


def restart_capable(files):
    mode, image = files['bin/rex-gui']
    files['bin/rex-gui'] = mode, image + b'\0rex-ox-update-restart-lock-v1\0'


def routes(server, tag=B, data=b"signed metadata", bundle=b"proof", arch=ARCH):
    tar, manifest, proof = assets(tag, arch)
    server.routes[LATEST] = listing(tag, [tar, manifest, proof])
    keys = [("github.com", f"/{feed.REPOSITORY}/releases/download/{tag}/{name}") for name in (manifest, proof)]
    for key, body in zip(keys, (data, bundle), strict=True):
        server.routes[key] = Response(body=body)
    return keys


class EmbeddedHelperTests(unittest.TestCase):
    def test_unapproved_install_refuses_an_explicit_check(self):
        # A runtime request never grants permission to query the feed.
        with open(os.devnull, "rb") as image:
            reply = helper_call(status_program({}), image, {})
        self.assertEqual(reply["result"]["kind"], "ineligible")
        self.assertFalse(reply["status"]["capabilities"]["update"])

    def test_production_rendering_has_only_the_committed_production_trust(self):
        import release_discovery_trust as trust

        program = status_program(production_inputs())
        self.assertEqual(subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "release_status_bundle.py"],
                                        capture_output=True, check=True).stdout, program)
        assignment = next(node for node in ast.parse(program).body if isinstance(node, ast.Assign))
        files = ast.literal_eval(assignment.value)
        release = SCRIPTS / "release"
        self.assertEqual(files["discovery-policy.json"], (release / "sigstore-discovery-v1.json").read_bytes())
        self.assertEqual(files["discovery-root.json"], (release / "sigstore-trusted-root.json").read_bytes())
        self.assertEqual(json.loads(files["discovery-identity.json"]), {
            "policy_id": "sigstore-discovery-v1", "profile": "production",
            "policy_sha256": sha256(files["discovery-policy.json"]).hexdigest()})
        self.assertEqual(trust.PRODUCTION_POLICY_SHA256, sha256(files["discovery-policy.json"]).hexdigest())
        self.assertNotIn("sigstore-policy-v1.json", files)
        for marker in (b"127.0.0.1", b"LoopbackConnection", b"_connect = connect"):
            self.assertNotIn(marker, program)

    def test_production_render_refuses_other_policy_or_root(self):
        import release_status_bundle as bundle

        names = ("sigstore-discovery-v1.json", "sigstore-trusted-root.json")
        for changed in names:
            with self.subTest(changed), tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR", "/var/tmp")) as tmp:
                release = Path(tmp) / "release"
                release.mkdir()
                for name in names:
                    data = (SCRIPTS / "release" / name).read_bytes()
                    (release / name).write_bytes(data + b"\n" if name == changed else data)
                with patch.object(bundle, "__file__", str(Path(tmp) / "release_status_bundle.py")), \
                        self.assertRaisesRegex(ValueError, "does not match its pin"):
                    bundle.production_inputs()

    def test_helper_without_trust_inputs_never_modifies_an_install(self):
        with open(os.devnull, "rb") as image, tempfile.TemporaryFile() as request:
            request.write(b"{}")
            request.seek(0)
            for mode in ("--apply-fd", "--select-fd", "--restart-fd"):
                with self.subTest(mode):
                    result = subprocess.run(
                        [sys.executable, "-I", "-B", "-", "--exe-fd", str(image.fileno()), mode, str(request.fileno())],
                        input=status_program({}), capture_output=True, pass_fds=(image.fileno(), request.fileno()),
                        env={"PATH": "/usr/bin:/bin"}, timeout=30)
                    self.assertEqual(result.returncode, 2, result.stderr)
                    self.assertIn(b"does not modify or restart installs", result.stderr)

    def test_update_checks_need_the_enrolled_discovery_binding(self):
        import release_discovery_trust as trust
        from release_enrollment import PRODUCTION_DISCOVERY_BINDING
        from release_install_status import require_policy_binding

        inputs = production_inputs()
        production = trust.production_discovery_trust(inputs["discovery-policy.json"], inputs["discovery-root.json"])
        self.enterContext(patch.object(trust, "datetime", PolicyClock))
        identity = require_policy_binding({"discovery": dict(PRODUCTION_DISCOVERY_BINDING)}, production)
        self.assertEqual(vars(identity), PRODUCTION_DISCOVERY_BINDING)
        for discovery in ({**PRODUCTION_DISCOVERY_BINDING, "profile": "test"},
                          {**PRODUCTION_DISCOVERY_BINDING, "policy_sha256": "e" * 64}, None):
            with self.subTest(discovery=discovery), self.assertRaisesRegex(ValueError, "can't check for updates for this copy"):
                require_policy_binding({"discovery": discovery}, production)

    def test_production_trust_takes_no_replacement_policy(self):
        import release_discovery_trust as trust

        inputs = production_inputs()
        approved = trust.production_discovery_trust(inputs["discovery-policy.json"], inputs["discovery-root.json"])
        self.enterContext(patch.object(trust, "datetime", PolicyClock))
        self.assertEqual(vars(trust.discovery_policy_identity(approved)), json.loads(inputs["discovery-identity.json"]))
        # A self-consistent production policy for another workflow is still not the reviewed one.
        policy = json.loads(approved.policy)
        policy["workflow"] = ".github/workflows/other.yml"
        other = json.dumps(policy).encode()
        for replacement in (replace(approved, policy=other, approved_policy_sha256=sha256(other).hexdigest()),
                            trust.DiscoveryTrust("production", other, approved.trusted_root, None)):
            with self.subTest(replacement.approved_policy_sha256), self.assertRaisesRegex(ValueError, "isn't set up to verify updates"):
                trust.discovery_policy_identity(replacement)
        with self.assertRaisesRegex(ValueError, "can't verify updates for this copy"):
            trust.discovery_policy_identity(replace(approved, policy=other))

    def test_policy_expiry_reads_as_a_newer_release(self):
        import release_discovery_trust as trust

        inputs = production_inputs()
        approved = trust.production_discovery_trust(inputs["discovery-policy.json"], inputs["discovery-root.json"])
        expires = date.fromisoformat(json.loads(approved.policy)["expires"])

        class Expired:
            @staticmethod
            def now(tz):
                return datetime(expires.year, expires.month, expires.day, tzinfo=tz)

        # Every copy of this release shows this in About after the date, so
        # it says what to do instead of whom to ask.
        with patch.object(trust, "datetime", Expired), self.assertRaises(ValueError) as expired:
            trust.discovery_policy_identity(approved)
        self.assertEqual(str(expired.exception), "This copy is too old to verify updates. "
                                                 "Download a newer release of Rex Ox from its releases page.")

    def test_helper_checks_the_rendered_production_pins_at_startup(self):
        from release_install_status import embedded_trust

        inputs = production_inputs()
        trust, bootstrap = embedded_trust(inputs)
        self.assertEqual((trust.profile, trust.policy, trust.trusted_root, bootstrap),
                         ("production", inputs["discovery-policy.json"], inputs["discovery-root.json"], {}))
        policy = json.loads(inputs["discovery-policy.json"])
        binding = json.loads(inputs["discovery-identity.json"])
        for name, value in (
                ("discovery-identity.json", json.dumps({**binding, "policy_sha256": "e" * 64}).encode()),
                ("discovery-identity.json", json.dumps({**binding, "policy_id": "other"}).encode()),
                ("discovery-policy.json", json.dumps({**policy, "expires": "2099-01-01"}).encode()),
                ("discovery-root.json", inputs["discovery-root.json"] + b"\n")):
            with self.subTest(name=name, value=value[:40]):
                self.assertEqual(embedded_trust({**inputs, name: value}), (None, {}))

    def test_release_renderings_never_carry_or_select_the_rehearsal_signer(self):
        import release_discovery_trust as trust
        from release_install_status import embedded_trust
        import release_rehearsal_trust  # noqa: F401  # Registered as a test rendering would.

        # The GUI's release helper and the public installer have no rehearsal code or identity.
        for rendering in (status_program(production_inputs()), (SCRIPTS / "install-release.sh").read_bytes()):
            self.assertNotIn(b"rehearsal", rendering)
        policy = (SCRIPTS / "fixtures/rehearsal-discovery-policy.json").read_bytes()
        rehearsal = {"discovery-identity.json": json.dumps({"policy_id": "sigstore-discovery-v1", "profile": "test",
                                                            "policy_sha256": sha256(policy).hexdigest()}).encode(),
                     "discovery-policy.json": policy, "discovery-root.json": production_inputs()["discovery-root.json"]}
        bootstrap = {"sigstore-policy-v1.json": (SCRIPTS / "fixtures/release-proof-policy.json").read_bytes()}
        # Without the fixture bootstrap, nothing renders or selects the signer.
        self.assertNotIn(b"rehearsal_trust", status_program(rehearsal))
        self.assertEqual(embedded_trust(rehearsal), (None, {}))
        production = {**rehearsal, **bootstrap, "discovery-identity.json": production_inputs()["discovery-identity.json"]}
        self.assertEqual(embedded_trust(production), (None, {}))
        # A test rendering carries the signer, and its helper selects it only when it is loaded.
        self.assertIn(b'load_embedded("release_rehearsal_trust")', status_program(rehearsal | bootstrap))
        selected, _ = embedded_trust(rehearsal | bootstrap)
        self.assertEqual((selected.profile, selected.enrolled_profile), ("rehearsal", "test"))
        with patch.dict(trust.SIGNERS):
            del trust.SIGNERS["rehearsal"]
            self.assertEqual(embedded_trust(rehearsal | bootstrap), (None, {}))


class ProductionVectorTests(unittest.TestCase):
    """The committed public proofs match the independently pinned baseline; the proof suite verifies them."""

    def test_public_vectors_match_the_baseline_pins(self):
        from release_discovery_proof_tests import PRODUCTION_TAG, production_vector
        from release_discovery_trust import _blob_leaf
        from release_manifest import parse_manifest

        baseline = json.loads((SCRIPTS / "release/deb-baseline-v2.json").read_bytes())
        self.assertEqual(baseline["tag"], PRODUCTION_TAG)
        for arch, package in (("x86_64", "amd64"), ("aarch64", "arm64")):
            with self.subTest(arch=arch):
                manifest, proof = production_vector(arch)
                signed = parse_manifest(manifest, version=PRODUCTION_TAG[1:], arch=arch, commit=baseline["commit"])
                tar = next(asset for asset in signed["assets"] if asset["kind"] == "tar")
                self.assertEqual((tar["name"], tar["sha256"]), (baseline[package]["tar"], baseline[package]["tar_sha256"]))
                self.assertTrue(_blob_leaf(proof))


class FeedTests(unittest.TestCase):
    def setUp(self):
        self.server = self.enterContext(recorder())
        self.enterContext(patch.object(feed, "_connect", self.server.connector()))
        self.keys = routes(self.server)

    def get(self, arch=ARCH):
        return feed.Feed().metadata(arch)

    def reject(self, kind, arch=ARCH):
        with self.assertRaises(feed.FeedError) as rejected:
            self.get(arch)
        self.assertEqual(rejected.exception.result["kind"], kind)
        return rejected.exception.result

    def test_exact_anonymous_requests(self):
        self.assertEqual(self.get(), (B, b"signed metadata", b"proof"))
        self.assertEqual(
            [(method, host, path) for host, path, _, method in self.server.requests],
            [("GET", *target) for target in (LATEST, *self.keys)],
        )
        for host, _, headers, _ in self.server.requests:
            self.assertEqual(headers, {
                "Host": host, "Accept-Encoding": "identity", "User-Agent": "rex-ox-update-check", "Connection": "close",
                "Accept": "application/vnd.github+json" if host == LATEST[0] else "application/octet-stream",
            })

    def test_source_only_omitted_arm_and_missing_proof_are_distinct(self):
        self.reject("no_package", "aarch64")
        self.server.routes[LATEST] = listing(B, ["Source archive"])
        self.reject("no_package")
        self.server.routes[LATEST] = listing(B, assets(B)[:2])
        self.reject("verification_failed")
        self.server.routes[LATEST] = listing(B, [assets(A)[0], *assets(B)])
        self.reject("verification_failed")
        self.assertEqual([request[:2] for request in self.server.requests], [LATEST] * 4)

    def test_rejects_unpublished_or_noncanonical_tags(self):
        for attrs in ({"draft": True}, {"prerelease": True}, {"published_at": None}, {"tag_name": "v01.2.3"},
                      {"tag_name": "1.2.3"}, {"tag_name": "v1.2.3-beta"}, {"tag_name": "v1.2.18446744073709551616"}):
            with self.subTest(attrs=attrs):
                tag = attrs.get("tag_name", B)
                self.server.routes[LATEST] = listing(tag, assets(B), **{k: v for k, v in attrs.items() if k != "tag_name"})
                self.reject("unavailable")

    def test_invalid_duplicate_or_oversized_listing(self):
        for raw in (b"{", b'[]', b'{"tag_name":null,"tag_name":"v1.2.3"}', b'{"ignored":NaN}',
                    b"x" * (feed.MAX_LISTING + 1)):
            self.server.routes[LATEST] = Response(body=raw)
            self.reject("unavailable")
        self.server.routes[LATEST] = listing(B, [*assets(B), assets(B)[0]])
        self.reject("unavailable")

    def test_bad_or_interrupted_asset_framing(self):
        for headers in ([('Content-Length', '300')], [('Content-Length', '1'), ('Content-Length', '2')],
                        [('Transfer-Encoding', 'chunked')], [('Content-Encoding', 'gzip')]):
            self.server.routes[self.keys[0]] = Response(body=b"x", headers=headers)
            self.reject("verification_failed")
        self.server.routes[self.keys[0]] = Response(body=b"x" * (feed.MAX_BYTES + 1))
        self.reject("verification_failed")
        routes(self.server)
        self.server.routes[self.keys[1]] = Response(body=b"x" * (feed.MAX_BUNDLE_BYTES + 1))
        self.reject("verification_failed")

    def test_chunked_data_is_bounded_and_must_finish(self):
        headers = [("Transfer-Encoding", "chunked")]
        self.server.routes[self.keys[0]] = Response(body=b"1\r\nx\r\n0\r\n\r\n", headers=headers)
        self.assertEqual(self.get()[1], b"x")
        self.server.routes[self.keys[0]] = Response(body=b"-1\r\n" + b"x" * feed.MAX_BYTES, headers=headers)
        self.reject("verification_failed")
        self.server.routes[self.keys[0]] = Response(body=b"FFFF\r\n" + b"x" * (feed.MAX_BYTES + 1), headers=headers)
        self.reject("verification_failed")

    def test_chunked_separators_terminator_and_framing_budget(self):
        headers = [("Transfer-Encoding", "chunked")]
        for body in (b"1;x=token\r\nx\r\n0\r\nX-Test: yes\r\n\r\n",
                     b'1;x="quoted value"\r\nx\r\n0\r\n\r\n'):
            self.server.routes[self.keys[0]] = Response(body=body, headers=headers)
            self.assertEqual(self.get()[1], b"x")
        for body in (b"1\r\nx\r\n0\r\n", b"1\r\nx!!0\r\n\r\n", b"1\nx\r\n0\r\n\r\n",
                     b"+1\r\nx\r\n0\r\n\r\n", b"1;\r\nx\r\n0\r\n\r\n",
                     b"1\r\nx\r\n0\r\ntrailer without colon\r\n\r\n",
                     b"1\r\nx\r\n0\r\nX-Test: yes\r\n", b"1\r\nx\r\n0\r\n X-Test: folded\r\n\r\n",
                     b"1;x=" + b"a" * 20000 + b"\r\nx\r\n0\r\n\r\n",
                     b"1\r\nx\r\n" * 4000 + b"0\r\n\r\n",
                     b"1\r\nx\r\n0\r\n" + b"X-Test: " + b"a" * 20000 + b"\r\n\r\n"):
            with self.subTest(body=body[:80]):
                self.server.routes[self.keys[0]] = Response(body=body, headers=headers)
                self.reject("verification_failed")

    def test_unavailable_listing_and_missing_advertised_proof(self):
        del self.server.routes[self.keys[1]]
        self.reject("verification_failed")
        del self.server.routes[LATEST]
        self.reject("unavailable")

    def test_follows_only_exact_https_asset_hosts(self):
        location = "https://release-assets.githubusercontent.com/synthetic?opaque=1"
        self.server.routes[self.keys[0]] = Response(status=302, headers=[("Location", location)])
        self.server.routes[("release-assets.githubusercontent.com", "/synthetic?opaque=1")] = Response(body=b"redirected")
        self.assertEqual(self.get(), (B, b"redirected", b"proof"))
        self.assertEqual(self.server.requests[2][:2], ("release-assets.githubusercontent.com", "/synthetic?opaque=1"))
        for hostile in ("http://release-assets.githubusercontent.com/x", "https://example.invalid/x",
                        "https://release-assets.githubusercontent.com.example.invalid/x",
                        "https://user@release-assets.githubusercontent.com/x", "https://objects.githubusercontent.com:8080/x",
                        "https://github.com/other/repo/archive.tar.gz", "https://objects.githubusercontent.com/x#fragment"):
            with self.subTest(hostile=hostile):
                self.server.requests.clear()
                self.server.routes[self.keys[0]] = Response(status=302, headers=[("Location", hostile)])
                self.reject("verification_failed")
                self.assertEqual([r[:2] for r in self.server.requests], [LATEST, self.keys[0]])
        self.server.routes[LATEST] = Response(status=302, headers=[("Location", location)])
        self.reject("unavailable")

    def test_redirect_count_is_bounded(self):
        loop = ("objects.githubusercontent.com", "/loop")
        response = Response(status=302, headers=[("Location", f"https://{loop[0]}{loop[1]}")])
        self.server.routes[self.keys[0]] = self.server.routes[loop] = response
        self.reject("verification_failed")
        self.assertEqual(len(self.server.requests), 1 + feed.MAX_REDIRECTS + 1)

    def test_retry_after_and_rate_reset(self):
        now = 1_900_000_000
        for status, headers, expected in ((429, [("Retry-After", "300")], now + 300),
                (403, [("X-RateLimit-Remaining", "0"), ("X-RateLimit-Reset", str(now + 10))], now + 10),
                (429, [("Retry-After", "Sun, 17 Aug 2031 03:51:00 GMT")], 1_944_705_060),
                (429, [], now + 60)):
            with self.subTest(status=status, headers=headers), patch.object(feed.time, "time", return_value=now):
                self.server.routes[LATEST] = Response(status=status, headers=headers)
                self.assertEqual(self.reject("rate_limited")["retry_at"], expected)
        self.server.routes[LATEST] = Response(status=403)
        self.reject("unavailable")

    def test_request_and_operation_deadlines_and_offline(self):
        gate = threading.Event()
        self.addCleanup(gate.set)
        self.server.routes[LATEST].gate = gate
        with patch.object(feed, "REQUEST_SECONDS", 0.15):
            self.reject("timed_out")
        gate.set()
        with patch.object(feed, "FEED_SECONDS", 0):
            self.reject("timed_out")
        with patch.object(feed, "_connect", side_effect=ConnectionRefusedError):
            self.reject("offline")


class Collected:
    def __init__(self):
        self.data = bytearray()
        self.expected = []

    def expect(self, total):
        self.expected.append(total)

    def write(self, data):
        self.data += data


class ArchiveDownloadTests(unittest.TestCase):
    BODY = bytes(range(256)) * 64

    def setUp(self):
        self.server = self.enterContext(recorder())
        self.enterContext(patch.object(feed, "_connect", self.server.connector()))
        self.release = SimpleNamespace(tag=B, arch=ARCH, asset_name=assets(B)[0])
        self.key = ("github.com", f"/{feed.REPOSITORY}/releases/download/{B}/{self.release.asset_name}")
        self.enterContext(patch.object(feed, "ARCHIVE_STALL_SECONDS", 0.4))

    def download(self, output=None):
        output = Collected() if output is None else output
        feed.Feed(seconds=0).archive(self.release, output)
        return output

    def reject(self, kind):
        with self.assertRaises(feed.FeedError) as rejected:
            self.download()
        self.assertEqual(rejected.exception.result["kind"], kind)

    def test_slow_but_moving_download_outlasts_the_stall_window(self):
        # 16 pieces 0.1 s apart take longer than the stall window, but bytes keep arriving.
        self.server.routes[self.key] = Response(body=self.BODY, piece=1024, pause=0.1)
        started = time.monotonic()
        output = self.download()
        self.assertGreater(time.monotonic() - started, 1.2)
        self.assertEqual((bytes(output.data), output.expected), (self.BODY, [len(self.BODY)]))
        chunked = b"".join(b"%x\r\n%s\r\n" % (len(part), part)
                           for part in (self.BODY[:4096], self.BODY[4096:])) + b"0\r\n\r\n"
        self.server.routes[self.key] = Response(body=chunked, piece=512, pause=0.05,
                                                headers=[("Transfer-Encoding", "chunked")])
        output = self.download()
        self.assertEqual((bytes(output.data), output.expected), (self.BODY, [None]))

    def test_download_that_stops_sending_times_out(self):
        gate = threading.Event()
        self.addCleanup(gate.set)
        self.server.routes[self.key] = Response(body=self.BODY, piece=1024, stall_at=4096, stall_gate=gate)
        started = time.monotonic()
        self.reject("timed_out")
        self.assertLess(time.monotonic() - started, 3)
        gate.set()
        # The same stall before the redirect target answers counts too.
        location = "https://objects.githubusercontent.com/synthetic-archive"
        gate = threading.Event()
        self.addCleanup(gate.set)
        self.server.routes[self.key] = Response(status=302, headers=[("Location", location)])
        self.server.routes[("objects.githubusercontent.com", "/synthetic-archive")] = Response(body=b"x", gate=gate)
        self.reject("timed_out")

    def test_overall_cap_stops_a_trickle_that_beats_the_stall_window(self):
        self.server.routes[self.key] = Response(body=self.BODY, piece=256, pause=0.1)
        with patch.object(feed, "ARCHIVE_SECONDS", 0.8):
            started = time.monotonic()
            self.reject("timed_out")
            self.assertLess(time.monotonic() - started, 3)

    def test_broken_or_refused_downloads_are_download_failures(self):
        self.server.routes[self.key] = Response(body=self.BODY[:-1], headers=[("Content-Length", str(len(self.BODY)))])
        self.reject("download_failed")
        self.server.routes[self.key] = Response(status=404)
        self.reject("download_failed")
        self.server.routes[self.key] = Response(status=302, headers=[("Location", "https://example.invalid/x")])
        self.reject("download_failed")
        self.server.routes[self.key] = Response(status=429, headers=[("Retry-After", "30")])
        self.reject("rate_limited")
        with patch.object(feed, "_connect", side_effect=ConnectionRefusedError):
            self.reject("offline")

    def test_a_dropped_archive_is_a_download_failure(self):
        self.server.routes[self.key] = Response(body=self.BODY, piece=1024, pause=0.05, reset_at=4096)
        self.reject("download_failed")
        self.server.routes[self.key] = Response(body=self.BODY)
        with patch.object(feed, "_stream", side_effect=ssl.SSLEOFError):
            self.reject("download_failed")

    def test_an_alarm_pending_at_teardown_is_not_a_timeout(self):
        clear = feed.signal.setitimer
        before = signal.getsignal(signal.SIGALRM)

        def late_alarm(which, seconds, *rest):
            if seconds == 0:
                os.kill(os.getpid(), signal.SIGALRM)
            return clear(which, seconds, *rest)

        with patch.object(feed.signal, "setitimer", late_alarm):
            with feed._request_deadline(5):
                pass
            # Give a pending handler every chance to run.
            for _ in range(1000):
                pass
        self.assertEqual(signal.getsignal(signal.SIGALRM), before)

    def test_local_output_errors_are_not_network_errors(self):
        self.server.routes[self.key] = Response(body=self.BODY)
        for error in (OSError(errno.ENOSPC, "synthetic full disk"), writer.Stop("canceled")):
            with self.subTest(error=error):
                output = Collected()
                output.write = lambda data, error=error: (_ for _ in ()).throw(error)
                with self.assertRaises(type(error)) as raised:
                    self.download(output)
                self.assertIs(raised.exception, error)


class HelperArgumentTests(unittest.TestCase):
    def parse(self, *argv):
        from release_install_status import parse_args

        with patch("sys.stderr"):
            return parse_args(["--exe-fd", "3", *argv], embedded=True)

    def test_install_descriptors_belong_to_an_install_and_are_distinct(self):
        args = self.parse("--apply-fd", "4", "--cancel-fd", "5", "--progress-fd", "6")
        self.assertEqual((args.apply_fd, args.cancel_fd, args.progress_fd), (4, 5, 6))
        for option in ("--cancel-fd", "--progress-fd"):
            for argv in ((option, "5"), ("--select-fd", "4", option, "5"), ("--check-fd", "4", option, "5"),
                         ("--apply-fd", "4", option, "2"), ("--apply-fd", "4", option, "3"),
                         ("--apply-fd", "4", option, "4")):
                with self.subTest(argv=argv), self.assertRaises(SystemExit):
                    self.parse(*argv)
        with self.assertRaises(SystemExit):
            self.parse("--apply-fd", "4", "--cancel-fd", "5", "--progress-fd", "5")


class ProgressRecordTests(unittest.TestCase):
    def pipe(self):
        read, write = os.pipe()
        for fd in (read, write):
            self.addCleanup(lambda fd=fd: os.close(fd) if fd in self.open else None)
        self.open = {read, write}
        os.set_blocking(read, False)
        return read, write

    def records(self, fd):
        data = b""
        while True:
            try:
                chunk = os.read(fd, 65536)
            except BlockingIOError:
                break
            if not chunk:
                break
            data += chunk
        self.assertEqual(len(data) % writer.PROGRESS.size, 0)
        return [writer.PROGRESS.unpack_from(data, offset)
                for offset in range(0, len(data), writer.PROGRESS.size)]

    def test_records_are_fixed_size_and_throttled_within_a_phase(self):
        read, write = self.pipe()
        progress = writer.Progress(write)
        output = writer.CancellableOutput(Collected(), lambda: False, progress)
        output.expect(3000)
        for _ in range(3):
            output.write(b"x" * 1000)
        progress.report(writer.VERIFYING, 3000, 3000)
        progress.report(writer.SWITCHING, 0, 0)
        magic = writer.PROGRESS_MAGIC
        self.assertEqual(writer.PROGRESS.size, 24)
        self.assertEqual(self.records(read), [
            (magic, writer.DOWNLOADING, 0, 3000), (magic, writer.VERIFYING, 3000, 3000),
            (magic, writer.SWITCHING, 0, 0),
        ])
        with patch.object(writer, "PROGRESS_INTERVAL", 0):
            progress = writer.Progress(write)
            output = writer.CancellableOutput(Collected(), lambda: False, progress)
            output.expect(None)
            output.write(b"x" * 10)
            output.write(b"x" * 10)
        self.assertEqual(self.records(read), [(magic, writer.DOWNLOADING, done, 0) for done in (0, 10, 20)])

    def test_a_failed_archive_write_is_not_counted_and_marks_a_full_disk(self):
        class Failing:
            def __init__(self, code):
                self.code = code

            def write(self, data):
                raise OSError(self.code, "injected write error")

        for code, full in ((errno.ENOSPC, True), (errno.EDQUOT, True), (errno.EIO, False)):
            with self.subTest(code=errno.errorcode[code]):
                output = writer.CancellableOutput(Failing(code), lambda: False, writer.Progress())
                with self.assertRaises(OSError):
                    output.write(b"x" * 10)
                self.assertEqual((output.done, output.full), (0, full))

    def test_a_full_or_closed_pipe_never_stops_the_install(self):
        read, write = self.pipe()
        progress = writer.Progress(write)
        self.assertFalse(os.get_blocking(write))
        with patch.object(writer, "PROGRESS_INTERVAL", 0):
            for done in range(20000):
                progress.report(writer.DOWNLOADING, done, 20000)
            self.assertEqual(self.records(read)[0][2], 0)
            os.close(read)
            self.open.discard(read)
            progress.report(writer.VERIFYING, 1, 1)
        self.assertIsNone(writer.Progress(None).fd)
        writer.Progress(None).report(writer.DOWNLOADING, 1, 1)
        bad = writer.Progress(1 << 20)
        self.assertIsNone(bad.fd)

    def test_cancel_during_download_stops_before_the_next_write(self):
        cancelled = threading.Event()
        output = writer.CancellableOutput(Collected(), cancelled.is_set, writer.Progress())
        output.write(b"x")
        cancelled.set()
        with self.assertRaises(writer.Stop) as stopped:
            output.write(b"y")
        self.assertEqual((stopped.exception.kind, bytes(output.output.data), output.done), ("canceled", b"x", 1))


class LocalGateTests(unittest.TestCase):
    def setUp(self):
        self.server = self.enterContext(recorder())
        self.enterContext(patch.object(feed, "_connect", self.server.connector()))
        self.keys = routes(self.server)
        self.expected = {
            "running": {"device": 1, "inode": 2}, "object": "a" * 32, "selected_object": "a" * 32,
            "selector": {"device": 1, "inode": 4, "view": "b" * 32},
            "enrollment_sha256": "a" * 64, "selected_admission_sha256": "b" * 64,
            "effective_floor": {"version": "1.0.0", "arch": ARCH, "commit": A_COMMIT,
                                "archive_sha256": "c" * 64, "manifest_sha256": "d" * 64},
            "enrollment": {"discovery": {"policy_sha256": "e" * 64}},
        }

    def check_state(self, eligible, reason, identity):
        # With matching identity, removing the eligibility gate reaches the
        # recorder. A missing identity still hits the independent changed gate.
        self.server.requests.clear()
        with patch.object(feed, "inspect", return_value={
            "capabilities": {"update": eligible}, "reason": reason, "identity": identity,
        }), patch.object(feed, "verify_discovered_release", side_effect=ValueError("fixture proof")):
            return feed.check(3, self.expected, discovery_trust=None)

    def test_ineligible_gate_refuses_each_reason_with_or_without_identity(self):
        reasons = (set(GUIDANCE) - {"fixture_discovery_ready"}) | {
            "invalid_install", "discovery_unavailable", "package_manager", "sandbox_identity_unknown",
        }
        for reason in sorted(reasons):
            # Some refusals retain useful local identity; others cannot read it.
            for identity in (None, self.expected):
                with self.subTest(reason=reason, identity_present=identity is not None):
                    reply = self.check_state(False, reason, identity)
                    self.assertEqual(self.server.requests, [])
                    # Another installer's locks are a wait, not a refusal.
                    self.assertEqual(reply["result"]["kind"], "busy" if reason == "install_busy" else "ineligible")

    def test_an_installer_that_starts_during_the_check_is_busy(self):
        self.server.requests.clear()
        with patch.object(feed, "inspect", side_effect=[
            {"capabilities": {"update": True}, "reason": "fixture_discovery_ready", "identity": self.expected},
            {"capabilities": {"update": False}, "reason": "install_busy", "identity": None},
        ]), patch.object(feed, "verify_discovered_release", side_effect=ValueError("fixture proof")):
            reply = feed.check(3, self.expected, discovery_trust=None)
        self.assertEqual(reply["result"], {"kind": "busy"})

    def test_eligible_unchanged_identity_reaches_the_recorded_metadata_only(self):
        reply = self.check_state(True, "fixture_discovery_ready", self.expected)
        self.assertEqual([request[:2] for request in self.server.requests], [LATEST, *self.keys])
        self.assertEqual(reply["result"]["kind"], "verification_failed")


running = runpy.run_path(str(SCRIPTS / "test-release-ownership.py"))


class RunningInstallFeedTests(unittest.TestCase):
    def setUp(self):
        self.f = running["RunningInstallTests"]()
        self.addCleanup(self.f.doCleanups)
        self.f.setUp()
        self.server = self.enterContext(recorder())
        routes(self.server)
        self.f.stub("dpkg", self.f.root / "unowned")

    def program(self):
        program = self.server.embed_transport(status_program({}))
        before, marker, after = program.partition(b'sys.modules["release_install_status"].embedded_main')
        self.assertTrue(marker)
        # Only the rendered test helper sees these synthetic namespace constants.
        evidence = f'''
_status = sys.modules["release_install_status"]
_status.PACKAGE_TOOL_PATH = {str(self.f.tools)!r}
_status.NIX_TOOL_PATH = {str(self.f.tools)!r}
_status.PACKAGE_DATABASES = {{name: tuple(map(_status.Path, paths)) for name, paths in
                            {repr({name: tuple(map(str, paths)) for name, paths in self.f.databases.items()})}.items()}}
_status.FLATPAK_INFO = _status.Path({str(self.f.root / '.flatpak-info')!r})
_status.ownership.NIX_STORE = _status.Path({str(self.f.root / 'nix store')!r})
'''
        return before + evidence.encode() + marker + after

    def assert_ineligible(self, kind, reason, path=None):
        program = self.program()
        with (path or self.f.exe).open("rb") as image:
            snapshot = self.f.snapshot()
            self.server.requests.clear()
            status = helper_call(program, image)
            self.assertEqual(self.server.requests, [], status)
            self.assertEqual((status["kind"], status["reason"]), (kind, reason), status)
            self.assertFalse(status["capabilities"]["update"], status)
            reply = helper_call(program, image, status["identity"])
        self.assertEqual(self.server.requests, [], reply)
        self.assertEqual(reply["status"], status)
        self.assertEqual(reply["result"]["kind"], "ineligible", reply)
        self.assertIsNone(reply["publish_by_ns"], reply)
        self.assertEqual(self.f.snapshot(), snapshot)
        return status

    def test_packaged_installs_never_request_release_data(self):
        self.f.write(self.f.exe, b"synthetic packaged image", 0o755)
        for manager, _ in running["ownership"].PACKAGE_QUERIES:
            with self.subTest(manager=manager):
                stub = self.f.stub(manager, self.f.exe)
                try:
                    self.assert_ineligible(manager, "package_manager")
                finally:
                    stub.unlink()
                    self.f.database(manager).unlink()

    def test_nix_installs_never_request_release_data(self):
        output = self.f.root / "nix store" / ("a" * 32 + "-rex-ox-1.2.3")
        executable = output / "bin" / ".rex-gui-wrapped"
        self.f.compile_client(executable)
        command = shlex.quote(f"--store daemon --check-validity -- {output}")
        self.f.write(self.f.tools / "nix-store", f'#!/bin/sh\n[ "$*" = {command} ]\n'.encode(), 0o755)
        with self.f.running(executable) as fd:
            self.assert_ineligible("nix", "package_manager", path=Path(f"/proc/self/fd/{fd}"))

    def test_sandboxed_installs_never_request_release_data(self):
        self.f.write(self.f.exe, b"synthetic sandbox image", 0o755)
        for name, kind, reason in (("io.github.zzwong.RexOx", "flatpak", "package_manager"),
                                   ("example.invalid.Other", "unknown", "sandbox_identity_unknown")):
            with self.subTest(app=name):
                self.f.write(self.f.root / ".flatpak-info", f"[Application]\nname={name}\n".encode())
                self.assert_ineligible(kind, reason)

    def test_source_installs_never_request_release_data(self):
        self.f.populate("source")
        self.f.receipt("source")
        self.assert_ineligible("source", "source_rebuild")

    def test_unmanaged_and_legacy_copies_never_request_release_data(self):
        self.f.write(self.f.exe, b"synthetic direct build", 0o755)
        self.assert_ineligible("unmanaged", "missing_receipt")
        self.f.populate("tarball")
        self.assert_ineligible("unmanaged", "missing_receipt")
        self.f.receipt("tarball")
        self.assert_ineligible("tarball_v1", "unverified_provenance")

    def test_unenrolled_generations_never_request_release_data(self):
        self.f.generation()
        self.assert_ineligible("generation", "unenrolled_generation")


class LocalComparisonTests(unittest.TestCase):
    def setUp(self):
        self.policy = PolicyIdentity("sigstore-discovery-v1", "test", "e" * 64)
        self.release = DiscoveredRelease(A, A_COMMIT, ARCH, "a" * 64, assets(A)[0], "b" * 64, "2.17", self.policy)
        self.floor = {"version": A[1:], "arch": ARCH, "archive_sha256": "b" * 64,
                      "manifest_sha256": "a" * 64, "commit": A_COMMIT}
        self.selected = {"tag": A, "tarball_sha256": "b" * 64, "manifest_sha256": "a" * 64, "commit": A_COMMIT}

    def compare(self, release):
        with patch("release_enrollment.read_floor", return_value=None):
            return compare_discovered(None, None, self.selected, self.floor, release, self.policy)

    def test_exact_selected_and_floor_or_replay_after_rollback(self):
        self.assertEqual(self.compare(self.release), "current")
        self.selected["tag"] = "v1.1.2"
        self.assertEqual(self.compare(self.release), "replay")
        self.assertEqual(self.compare(replace(self.release, tag="v1.1.2")), "older")

    def test_numeric_order_and_substitution(self):
        self.floor["version"] = "1.2.9"
        self.assertEqual(self.compare(replace(self.release, tag="v1.2.10")), "available")
        self.floor["version"] = A[1:]
        self.assertEqual(self.compare(replace(self.release, manifest_sha256="f" * 64)), "conflict")
        self.assertEqual(self.compare(replace(self.release, tarball_sha256="f" * 64)), "conflict")
        self.assertEqual(self.compare(replace(self.release, commit=B_COMMIT)), "conflict")

    def test_glibc_comparison_uses_numeric_components(self):
        with patch.object(os, "confstr", return_value="glibc 2.9"):
            self.assertTrue(feed._glibc_compatible("2.9.0"))
            self.assertFalse(feed._glibc_compatible("2.10"))
        with patch.object(os, "confstr", return_value=None):
            self.assertFalse(feed._glibc_compatible("2.17"))


proof = runpy.run_path(str(SCRIPTS / "test-release-proof.py"))
from release_discovery_proof_tests import (PRODUCTION_TAG, REHEARSAL_VECTORS, PolicyClock, modern_claims,
                                           production_vector, rehearsal_trust)
from release_proof_fixture import fixture_discovery_trust


@unittest.skipUnless(shutil.which("cosign"), "requires checksum-pinned Cosign 3.1.6")
class EnrolledFeedTests(proof["ReleaseProofFixture"], unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        require_discovery_prerequisites()
        super().setUpClass()

    def setUp(self):
        super().setUp()
        if (self._testMethodName == 'test_archive_write_and_selector_directory_flush_faults'
                and (mount := os.environ.get('REX_TEST_DATA_MOUNT'))):
            mount = Path(mount)
            self.f.data = Path(self.enterContext(tempfile.TemporaryDirectory(prefix='rex-data-', dir=mount)))
            self.assertNotEqual(self.f.data.stat().st_dev, self.f.home.stat().st_dev)
            self.env['XDG_DATA_HOME'] = str(self.f.data)
        self.server = self.enterContext(recorder())
        self.helper = self.f.root / "fixture-helper.py"
        self.trust = fixture_discovery_trust(self.old)
        installer = self.render(*self.policy(tags={A: A_COMMIT}), enroll=True, discovery=self.trust,
                                status_helper=self.helper)
        # The earlier client carries the restart marker when a test reopens it after a rollback.
        reopens = self._testMethodName == 'test_restart_verifies_the_running_release_once_it_is_selected_again'
        self.first = self.signed(A, change_payload=restart_capable if reopens else None)
        result = self.run_install(installer, A)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.program = self.server.embed_transport(embed_package_evidence(self.helper.read_bytes(), self.f.root))
        self.image = self.enterContext((self.f.bin / "rex-gui").open("rb"))
        status = self.call()
        self.assertTrue(status["capabilities"]["update"], status["reason"])
        self.before = status["identity"]
        self.assertIsNotNone(self.before, status["reason"])
        self.assertEqual(self.server.requests, [])

    def offered_install(self, **changes):
        keys = routes(self.server, B, *self.signed(B, keep_archive=True, **changes))
        offer = self.outcome("available")["result"]["offer"]
        archive = self.f.release / offer["asset_name"]
        tar_key = ("github.com", f"/{feed.REPOSITORY}/releases/download/{B}/{archive.name}")
        self.server.routes[tar_key] = Response(body=archive.read_bytes())
        request = {"identity": self.before, "offer": offer, "expires_ns": time.monotonic_ns() + 60_000_000_000}
        return request, keys, tar_key

    def apply(self, request, *, cancel=None, program=None, progress=None):
        return helper_call(self.program if program is None else program, self.image, search_path=str(self.f.tools),
                           apply=request, home=self.env["HOME"], cancel=cancel, progress=progress)

    def progress_pipe(self):
        read, write = os.pipe()
        os.set_blocking(read, False)
        self.addCleanup(os.close, read)
        self.addCleanup(os.close, write)
        return read, write

    @staticmethod
    def progress_records(fd):
        data = b""
        while True:
            try:
                chunk = os.read(fd, 65536)
            except BlockingIOError:
                break
            if not chunk:
                break
            data += chunk
        size = writer.PROGRESS.size
        assert len(data) % size == 0, len(data)
        return [writer.PROGRESS.unpack_from(data, offset)[1:] for offset in range(0, len(data), size)]

    def select(self, image, identity, action):
        return helper_call(self.program, image, search_path=str(self.f.tools), home=self.env["HOME"],
                           select={"identity": identity, "action": action})

    def exact_tree(self):
        def entry(path):
            mode = path.lstat().st_mode
            if stat.S_ISLNK(mode):
                return mode, os.readlink(path)
            return mode, None if stat.S_ISDIR(mode) else sha256(path.read_bytes()).hexdigest()
        return {p: entry(p) for root in (self.f.bin, self.f.data) for p in root.rglob('*')}

    def hook(self, source):
        marker = b'sys.modules["release_install_status"].embedded_main'
        self.assertEqual(self.program.count(marker), 1)
        return self.program.replace(marker, b'from pathlib import Path\n' + source.encode() + b'\n' + marker)

    def cli(self, action):
        script = self.f.bin / '.rex-ox-releases-v1/recovery-v1.sh'
        return subprocess.run([script, action], env=self.env, capture_output=True, timeout=8)

    def assert_public_clients(self, tag):
        for client in ('rex-gui', 'rex-tui'):
            self.assertEqual(sha256((self.f.bin / client).read_bytes()).digest(), sha256(self.clients[tag]).digest())

    def expected_floor(self, request):
        offer = request['offer']
        return {'version': B[1:], 'arch': ARCH, 'commit': B_COMMIT,
                'archive_sha256': offer['tarball_sha256'], 'manifest_sha256': offer['manifest_sha256']}

    def test_apply_refuses_data_root_replaced_during_metadata_request(self):
        request, _, _ = self.offered_install()
        before = self.exact_tree()
        reply = self.apply(request, program=self.hook(f'''
_feed = sys.modules['release_update_feed'].Feed
_metadata = _feed.tag_metadata
def move_locked_data(*args):
    result = _metadata(*args)
    data = Path({str(self.f.data)!r})
    moved = data.with_name('old-data')
    data.rename(moved)
    sys.modules['shutil'].copytree(moved, data, symlinks=True)
    return result
_feed.tag_metadata = move_locked_data
'''))
        self.assertEqual((reply, self.exact_tree()), ({'kind': 'changed'}, before))
        self.assert_public_clients(A)

    def test_interrupted_verifier_copies_stay_in_owned_store(self):
        request, _, _ = self.offered_install()
        routes(self.server, B, *self.signed(B, glibc='2.18', keep_archive=True))
        store = self.f.bin / '.rex-ox-releases-v1'
        scratch = self.f.root / 'unowned-snapshots'
        scratch.mkdir()
        paths = self.f.root / 'verifier-paths.json'
        before = self.exact_tree()
        with self.assertRaises(AssertionError):
            self.apply(request, program=self.hook(f'''
_verify = sys.modules['release_verify']
_verify.SNAPSHOT_BASE = {str(scratch)!r}
_run = _verify.subprocess.run
def stop_with_verifier_inputs(argv, *args, **kwargs):
    if argv[1] == 'verify-blob':
        Path({str(paths)!r}).write_text(_verify.json.dumps([
            str(Path(argv[0]).resolve()), str(Path(kwargs['cwd']).resolve()),
        ]))
        sys.modules['os']._exit(79)
    return _run(argv, *args, **kwargs)
_verify.subprocess.run = stop_with_verifier_inputs
'''))
        self.assertTrue(all(Path(path).is_relative_to(store) for path in json.loads(paths.read_bytes())))
        self.assertEqual(list(scratch.iterdir()), [])
        self.assertEqual({p: v for p, v in self.exact_tree().items()
                          if not any(part.startswith('verify-') for part in p.parts)}, before)
        self.assertEqual(self.call()['identity'], self.before)

    def test_delayed_live_reply_fences_cli_recover_and_rollback(self):
        request, _, _ = self.offered_install()
        log = self.f.root / 'contenders.json'
        rescue = self.f.bin / '.rex-ox-releases-v1/recovery-v1.sh'
        reply = self.apply(request, program=self.hook(f'''
_writer = __import__('release_apply_update')
_apply = _writer.apply
def delay_reply(*args, **kwargs):
    report = _apply(*args, **kwargs)
    assert report['kind'] == 'installed', report
    # The child has captured B but has not sent its reply.
    import json, subprocess
    results = [subprocess.run([{str(rescue)!r}, action], capture_output=True, timeout=4)
               for action in ('--recover', '--rollback')]
    Path({str(log)!r}).write_text(json.dumps([[r.returncode, r.stderr.decode()] for r in results]))
    return report
_writer.apply = delay_reply
'''))
        self.assertEqual(reply['kind'], 'installed', reply)
        for code, message in json.loads(log.read_bytes()):
            self.assertNotEqual(code, 0)
            self.assertIn('Another install is running', message)
        self.assert_public_clients(B)
        self.assertEqual(self.cli('--recover').returncode, 0)
        self.assertEqual(self.cli('--rollback').returncode, 0)
        self.assert_public_clients(A)
        self.assertEqual(self.call()['identity']['effective_floor'], self.expected_floor(request))
        # The pre-quit verifier must now reject the previously published B.
        self.assertEqual(helper_call(self.program, self.image, home=self.env['HOME'],
                                     restart=reply['status']['identity']), {})

    def test_reply_keeps_roots_locked_through_gui_ack(self):
        request, _, _ = self.offered_install()
        def pending(reply):
            self.assertEqual(reply['kind'], 'installed')
            self.assertGreater(reply['publish_by_ns'], time.monotonic_ns())
            result = self.cli('--rollback')
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertIn(b'Another install is running', result.stderr)
        helper_call(self.program, self.image, apply=request, search_path=str(self.f.tools), home=self.env['HOME'],
                    before_ack=pending)
        self.assertEqual(self.cli('--rollback').returncode, 0)
        self.assert_public_clients(A)

    def test_restart_verifies_supported_image_without_home(self):
        def supports_restart(files):
            mode, image = files['bin/rex-gui']
            files['bin/rex-gui'] = mode, image + b'\0rex-ox-update-restart-lock-v1\0'
        request, _, _ = self.offered_install(change_payload=supports_restart)
        installed = self.apply(request)['status']
        link = self.f.root / 'home-link'
        link.symlink_to(self.env['HOME'], target_is_directory=True)
        image = (self.f.bin / 'rex-gui').stat()
        for home in (None, link):
            with self.subTest(home=home):
                self.assertEqual(helper_call(self.program, self.image, home=home, restart=installed['identity']),
                                 {'kind': 'ready', 'image': {'device': image.st_dev, 'inode': image.st_ino}})

    def test_restart_refuses_legacy_rollback_target(self):
        request, _, _ = self.offered_install()
        self.assertEqual(self.apply(request)['kind'], 'installed')
        with (self.f.bin / 'rex-gui').open('rb') as incoming:
            seen = helper_call(self.program, incoming, search_path=str(self.f.tools))
            rolled_back = self.select(incoming, seen['identity'], '--rollback')['status']
            self.assertEqual(rolled_back['reason'], 'stale_running_generation')
            link = self.f.root / 'home-link'
            link.symlink_to(self.env['HOME'], target_is_directory=True)
            for home in (self.env['HOME'], None, link):
                with self.subTest(home=home):
                    reply = helper_call(self.program, incoming, restart=rolled_back['identity'], home=home)
                    self.assertEqual(reply, {'kind': 'manual'})
        self.assert_public_clients(A)

    def test_restart_verifies_the_running_release_once_it_is_selected_again(self):
        request, _, _ = self.offered_install(change_payload=restart_capable)
        installed = self.apply(request)['status']
        home = self.env['HOME']
        with (self.f.bin / 'rex-gui').open('rb') as incoming:
            # The update is running but unconfirmed, so there is nothing to restart into.
            seen = helper_call(self.program, incoming, search_path=str(self.f.tools))
            self.assertEqual((seen['reason'], seen['pending']), ('unconfirmed_generation', 'unconfirmed'))
            self.assertEqual(helper_call(self.program, incoming, home=home, restart=seen['identity']), {})
        # A settled status is not enough while the running release is not the selected one.
        settled_elsewhere = self.hook('''
_writer = __import__('release_apply_update')
_require = _writer.require_expected
def settle(*args, **kwargs):
    return {**_require(*args, **kwargs), 'reason': 'fixture_discovery_ready', 'pending': 'none'}
_writer.require_expected = settle
''')
        self.assertEqual(helper_call(settled_elsewhere, self.image, home=home, restart=installed['identity']), {})
        # A failed restart leaves the earlier client to roll back and reopen itself.
        rolled_back = self.select(self.image, installed['identity'], '--rollback')['status']
        self.assertEqual((rolled_back['reason'], rolled_back['pending']), ('fixture_discovery_ready', 'none'))
        self.assertEqual(rolled_back['identity']['object'], rolled_back['identity']['selected_object'])
        image = os.fstat(self.image.fileno())
        self.assertEqual(helper_call(self.program, self.image, home=home, restart=rolled_back['identity']),
                         {'kind': 'ready', 'image': {'device': image.st_dev, 'inode': image.st_ino}})
        self.assertEqual(helper_call(self.program, self.image, home=home, restart=installed['identity']), {})

    def test_install_consumes_the_checked_offer(self):
        request, keys, tar_key = self.offered_install()
        self.server.routes[LATEST] = listing(A, assets(A))
        extra = self.f.data / 'lab-not-managed.txt'
        extra.write_bytes(b'Keep this file')
        store = self.f.bin / '.rex-ox-releases-v1'
        rescue = store / 'recovery-v1.sh'
        rescue_id = rescue.stat().st_ino
        public = [*ownership.destinations('tarball', self.f.bin, self.f.data).values(),
                  *ownership.receipt_paths(self.f.bin, self.f.data), extra, rescue]
        def entry(path):
            return path.readlink() if path.is_symlink() else path.read_bytes()
        names = {path: entry(path) for path in public}
        before = self.f.tree()
        reply = self.apply(request)
        self.assertEqual(reply["kind"], "installed", reply)
        self.assertEqual([r[:2] for r in self.server.requests], [LATEST, *keys, *keys, tar_key])
        self.assertNotEqual(self.f.tree(), before)
        self.assertEqual({path: entry(path) for path in public}, names)
        self.assertEqual(rescue.stat().st_ino, rescue_id)
        signed = request['offer']
        self.assertEqual(json.loads((store/'current/receipt.json').read_bytes())['floor'], {
            'version': B[1:], 'digest': signed['tarball_sha256'],
        })
        archive = self.f.release / signed['asset_name']
        with tarfile.open(archive, 'r:gz') as tar:
            for name in payload.FILES:
                with tar.extractfile(f"{archive.name.removesuffix('.tar.gz')}/{name}") as stream:
                    data = stream.read()
                if name == payload.DESKTOP:
                    data = ownership.launcher_text(data.decode(), self.f.bin).encode()
                self.assertEqual((store/'current/payload'/name).read_bytes(), data, name)
        for client in ("rex-gui", "rex-tui"):
            self.assertEqual(sha256((self.f.bin / client).read_bytes()).digest(), sha256(self.clients[B]).digest())
        status = self.call()
        self.assertEqual((status["running_version"], status["selected_version"], status["pending"]),
                         (A[1:], B[1:], "unconfirmed"), status)

    def test_update_keeps_supported_earlier_recovery(self):
        fixture = os.environ.get('REX_TEST_BOUND_RECOVERY')
        if not fixture:
            self.skipTest('set REX_TEST_BOUND_RECOVERY to a reviewed earlier rendering with discovery support')
        code = Path(fixture).read_bytes()
        store = self.f.bin / '.rex-ox-releases-v1'
        rescue = store / 'recovery-v1.sh'
        rescue.unlink()
        rescue.write_bytes(code)
        rescue.chmod(0o500)
        inode = rescue.stat().st_ino
        path = store / 'enrollment-v1.json'
        record = json.loads(path.read_bytes())
        record['recovery']['sha256'] = sha256(code).hexdigest()
        path.chmod(0o600)
        path.write_bytes(ownership.receipt_bytes(record))
        path.chmod(0o400)
        self.before = self.call()['identity']
        self.assertIsNotNone(self.before)
        request, _, _ = self.offered_install()
        result = self.apply(request)
        self.assertEqual(result['kind'], 'installed', result)
        self.assert_public_clients(B)
        result = self.cli('--rollback')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_public_clients(A)
        self.assertEqual(self.call()['identity']['effective_floor'], self.expected_floor(request))
        self.assertEqual((rescue.stat().st_ino, rescue.read_bytes()), (inode, code))

    def test_partial_archive_and_cancel_leave_old_bytes(self):
        request, keys, tar_key = self.offered_install()
        before = self.exact_tree()
        self.server.routes[tar_key].body = self.server.routes[tar_key].body[:-1]
        self.assertEqual(self.apply(request), {"kind": "failed"})
        self.assertEqual(self.exact_tree(), before)
        gate = threading.Event()
        self.server.routes[tar_key].gate = gate
        self.server.requests.clear()
        rescue = self.f.bin / ".rex-ox-releases-v1/recovery-v1.sh"
        cli = self.render(*self.policy(tags={B: B_COMMIT}), name="cli-updater.sh")
        contenders = []
        with tempfile.TemporaryFile() as cancel:
            def cancel_when_requested():
                for _ in range(400):
                    if any(record[:2] == tar_key for record in self.server.requests):
                        for argv in (["/bin/sh", cli, "--update", B], [rescue, "--recover"]):
                            contenders.append(subprocess.run(argv, env=self.env, capture_output=True, timeout=2))
                        os.pwrite(cancel.fileno(), b"\x01", 0)
                        break
                    time.sleep(0.02)
                gate.set()
            worker = threading.Thread(target=cancel_when_requested)
            worker.start()
            try:
                self.assertEqual(self.apply(request, cancel=cancel), {"kind": "canceled"})
            finally:
                worker.join()
        self.assertEqual([r[:2] for r in self.server.requests], [*keys, tar_key])
        self.assertEqual(len(contenders), 2)
        for result in contenders:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"Another install is running", result.stderr)
        self.assertEqual(self.exact_tree(), before)
        self.assertEqual(self.call()['identity'], self.before)
        self.assert_public_clients(A)

    def test_slow_download_reports_progress_and_installs(self):
        request, _, tar_key = self.offered_install()
        body = self.server.routes[tar_key].body
        # Twelve pieces 0.1 s apart outlast a 0.5 s stall window.
        self.server.routes[tar_key] = Response(body=body, piece=len(body) // 12 + 1, pause=0.1)
        read, write = self.progress_pipe()
        stall = self.hook("sys.modules['release_update_feed'].ARCHIVE_STALL_SECONDS = 0.5")
        reply = self.apply(request, program=stall, progress=write)
        self.assertEqual(reply["kind"], "installed", reply)
        self.assert_public_clients(B)
        records = self.progress_records(read)
        downloading = [record for record in records if record[0] == writer.DOWNLOADING]
        self.assertEqual(downloading[0], (writer.DOWNLOADING, 0, len(body)))
        self.assertGreater(len(downloading), 2, records)
        self.assertEqual([done for _, done, _ in downloading], sorted(done for _, done, _ in downloading))
        self.assertTrue(all(total == len(body) and done <= total for _, done, total in downloading), records)
        self.assertEqual(records[len(downloading):], [(writer.VERIFYING, len(body), len(body)), (writer.SWITCHING, 0, 0)])

    def test_stalled_or_refused_download_names_the_failure_and_changes_nothing(self):
        request, _, tar_key = self.offered_install()
        before = self.exact_tree()
        body = self.server.routes[tar_key].body
        gate = threading.Event()
        self.addCleanup(gate.set)
        self.server.routes[tar_key] = Response(body=body, piece=4096, stall_at=4096, stall_gate=gate)
        stall = self.hook("sys.modules['release_update_feed'].ARCHIVE_STALL_SECONDS = 0.5")
        self.assertEqual(self.apply(request, program=stall), {"kind": "timed_out"})
        gate.set()
        for response, expected in ((Response(status=404), {"kind": "download_failed"}),
                                   (Response(status=429, headers=[("Retry-After", "120")]), {"kind": "rate_limited"})):
            with self.subTest(status=response.status):
                self.server.routes[tar_key] = response
                reply = self.apply(request)
                self.assertEqual({"kind": reply["kind"]}, expected, reply)
                self.assertEqual(reply.keys(), {"kind", "retry_at"} if expected["kind"] == "rate_limited" else {"kind"})
        self.assertEqual(self.exact_tree(), before)
        self.assertEqual(self.call()['identity'], self.before)
        self.assert_public_clients(A)
        self.server.routes[tar_key] = Response(body=body)
        self.assertEqual(self.apply(request)["kind"], "installed")

    def test_cancel_while_bytes_arrive_leaves_old_bytes(self):
        request, _, tar_key = self.offered_install()
        before = self.exact_tree()
        body = self.server.routes[tar_key].body
        self.server.routes[tar_key] = Response(body=body, piece=len(body) // 40 + 1, pause=0.1)
        read, write = self.progress_pipe()
        seen = []
        with tempfile.TemporaryFile() as cancel:
            def cancel_after_bytes():
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline:
                    seen.extend(self.progress_records(read))
                    if any(phase == writer.DOWNLOADING and done > 0 for phase, done, _ in seen):
                        os.pwrite(cancel.fileno(), b"\x01", 0)
                        return
                    time.sleep(0.02)
            worker = threading.Thread(target=cancel_after_bytes)
            worker.start()
            try:
                self.assertEqual(self.apply(request, cancel=cancel, progress=write), {"kind": "canceled"})
            finally:
                worker.join()
        seen.extend(self.progress_records(read))
        self.assertNotIn(writer.SWITCHING, [phase for phase, _, _ in seen])
        self.assertLess(max(done for _, done, _ in seen), len(body))
        self.assertEqual(self.exact_tree(), before)
        self.assertEqual(self.call()['identity'], self.before)
        self.assert_public_clients(A)

    def test_cancel_during_the_metadata_request_is_canceled(self):
        request, keys, _ = self.offered_install()
        before = self.exact_tree()
        gate = threading.Event()
        self.addCleanup(gate.set)
        self.server.routes[keys[0]] = Response(status=404, gate=gate)
        self.server.requests.clear()
        with tempfile.TemporaryFile() as cancel:
            def cancel_when_requested():
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline and not any(r[:2] == keys[0] for r in self.server.requests):
                    time.sleep(0.02)
                os.pwrite(cancel.fileno(), b"\x01", 0)
                gate.set()
            worker = threading.Thread(target=cancel_when_requested)
            worker.start()
            try:
                self.assertEqual(self.apply(request, cancel=cancel), {"kind": "canceled"})
            finally:
                worker.join()
        self.assertEqual([r[:2] for r in self.server.requests], [keys[0]])
        self.assertEqual(self.exact_tree(), before)

    def test_apply_refuses_changed_expired_and_busy_before_download(self):
        request, keys, _ = self.offered_install()
        before = self.exact_tree()
        self.server.requests.clear()
        self.assertEqual(self.apply(dict(request, expires_ns=time.monotonic_ns())), {"kind": "expired"})
        empty = self.f.home / 'empty'
        empty.mkdir()
        self.assertNotEqual(self.apply(dict(request, identity=dict(self.before, bin=str(empty))))['kind'], 'installed')
        self.assertEqual(list(empty.iterdir()), [])
        empty.rmdir()
        root = os.open(self.f.bin, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(root, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.assertEqual(self.apply(request), {"kind": "busy"})
        finally:
            os.close(root)
        self.assertEqual(self.server.requests, [])
        data, bundle = self.signed(B, glibc="2.18", keep_archive=True)
        routes(self.server, B, data, bundle)
        self.assertEqual(self.apply(request), {"kind": "changed"})
        self.assertEqual([r[:2] for r in self.server.requests], keys)
        self.assertEqual(self.exact_tree(), before)
        self.assertEqual(self.call()['identity'], self.before)
        current = self.f.bin / ".rex-ox-releases-v1/current"
        replacement = current.with_name("replace-current")
        replacement.symlink_to(current.readlink())
        replacement.replace(current)
        self.server.requests.clear()
        self.assertEqual(self.apply(request), {"kind": "changed"})
        self.assertEqual(self.server.requests, [])
        self.assertEqual(self.exact_tree(), before)
        self.assert_public_clients(A)
        self.assertNotEqual(self.call()['identity']['selector'], self.before['selector'])

    def test_production_helper_offers_no_actions_for_a_fixture_install(self):
        request, _, _ = self.offered_install()
        installed = self.apply(request)["status"]
        self.assertEqual((installed["pending"], installed["actions"]), ("unconfirmed", ["--confirm", "--rollback"]))
        production = self.server.embed_transport(embed_package_evidence(status_program(production_inputs()), self.f.root))
        status = helper_call(production, self.image, search_path=str(self.f.tools), home=self.env["HOME"])
        self.assertEqual((status["reason"], status["pending"], status["recovery"], status["actions"]),
                         (installed["reason"], "unconfirmed", "verified", []), status)
        before = self.exact_tree()
        for action in ("--confirm", "--rollback"):
            with self.subTest(action):
                reply = helper_call(production, self.image, search_path=str(self.f.tools), home=self.env["HOME"],
                                    select={"identity": status["identity"], "action": action})
                self.assertEqual(reply, {"kind": "changed"})
        self.assertEqual(self.exact_tree(), before)

    def test_confirmation_and_rollback_check_the_view_and_keep_the_floor(self):
        request, _, _ = self.offered_install()
        installed = self.apply(request)["status"]
        snapshot = self.exact_tree()
        self.server.requests.clear()
        self.assertEqual(self.select(self.image, installed["identity"], "--confirm"), {"kind": "changed"})
        self.assertEqual(self.apply(request), {"kind": "changed"})
        self.assertEqual(self.exact_tree(), snapshot)
        self.assert_public_clients(B)
        self.assertEqual(self.call()['identity']['effective_floor'], self.expected_floor(request))
        with (self.f.bin / "rex-gui").open("rb") as incoming:
            seen = helper_call(self.program, incoming, search_path=str(self.f.tools))
            confirmed = self.select(incoming, seen["identity"], "--confirm")["status"]
            self.assertEqual(confirmed["pending"], "none")
            self.assertEqual(self.select(incoming, seen["identity"], "--rollback"), {"kind": "changed"})
        rescue = self.f.bin / ".rex-ox-releases-v1/recovery-v1.sh"
        result = subprocess.run([rescue, "--rollback"], env=self.env, capture_output=True, timeout=15)
        self.assertEqual(result.returncode, 0, result.stderr)
        for client in ("rex-gui", "rex-tui"):
            self.assertEqual((self.f.bin / client).read_bytes(), self.clients[A])
        self.assertEqual(self.call()['identity']['effective_floor'], self.expected_floor(request))
        self.assertEqual(self.server.requests, [])
        self.outcome("replay", identity=self.call()["identity"])

    def test_interrupted_writer_recovers_the_recorded_plan_offline(self):
        request, _, _ = self.offered_install()
        store = self.f.bin / ".rex-ox-releases-v1"
        old_view = (store / "current").readlink()
        before = self.f.tree()
        marker = b'sys.modules["release_install_status"].embedded_main'
        staged = b'''
_payload = sys.modules['release_payload']
_stage = _payload.stage_payload
def stop_after_staging(*args, **kwargs):
    _stage(*args, **kwargs)
    sys.modules['os']._exit(79)
_payload.stage_payload = stop_after_staging
'''
        rescue = store / "recovery-v1.sh"
        with self.assertRaises(AssertionError):
            self.apply(request, program=self.program.replace(marker, staged + marker))
        self.assertEqual((store / "current").readlink(), old_view)
        self.assertFalse((store / "transaction.json").exists())
        # Staging debris is private and is not a recovery plan.
        self.assertEqual({k: v for k, v in self.f.tree().items() if '/stage-' not in str(k)}, before)
        self.assertEqual(self.call()["identity"], self.before)
        journaled = b'''
_install = sys.modules['release_generations'].Install
_journal = _install.journal
def stop_after_journal(self, *args, **kwargs):
    _journal(self, *args, **kwargs)
    sys.modules['os']._exit(79)
_install.journal = stop_after_journal
'''
        with self.assertRaises(AssertionError):
            self.apply(request, program=self.program.replace(marker, journaled + marker))
        self.assertEqual((store / "current").readlink(), old_view)
        self.assertEqual(self.call()["pending"], "interrupted")
        self.server.requests.clear()
        result = subprocess.run([rescue, "--recover"], env=self.env, capture_output=True, timeout=15)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.server.requests, [])
        status = self.call()
        self.assertEqual((status["pending"], status["selected_version"]), ("unconfirmed", B[1:]), status)
        for client in ("rex-gui", "rex-tui"):
            self.assertEqual((self.f.bin / client).read_bytes(), self.clients[B])

    def test_archive_write_and_selector_directory_flush_faults(self):
        request, _, _ = self.offered_install()
        before = self.exact_tree()
        store = self.f.bin / '.rex-ox-releases-v1'
        write_fault = self.hook(f'''
_writer = __import__('release_apply_update')
_archive = _writer.CancellableOutput.write
def fail_archive_write(self, data):
    _archive(self, data[:8])
    raise OSError({errno.EIO}, 'archive write failed')
_writer.CancellableOutput.write = fail_archive_write
''')
        self.assertEqual(self.apply(request, program=write_fault), {'kind': 'failed'})
        self.assertEqual(self.exact_tree(), before)
        self.assertEqual(self.call()['identity'], self.before)
        self.assert_public_clients(A)

        old_link = (store / 'current').readlink()
        flush_fault = self.hook(f'''
_os = sys.modules['os']
_fsync = _os.fsync
_store = Path({str(store)!r}).stat()
def fail_selector_directory_flush(fd):
    if _os.path.samestat(_os.fstat(fd), _store) and _os.readlink('current', dir_fd=fd) != {str(old_link)!r}:
        raise OSError({errno.EIO}, 'selector flush failed')
    _fsync(fd)
_os.fsync = fail_selector_directory_flush
''')
        self.assertEqual(self.apply(request, program=flush_fault), {'kind': 'unknown'})
        self.assertTrue((store / 'transaction.json').exists())
        self.assert_public_clients(B)
        after_switch = self.exact_tree()
        self.assertNotEqual(after_switch[store / 'current'], before[store / 'current'])
        for path, value in before.items():
            if path != store / 'current':
                self.assertEqual(after_switch[path], value, path.name)
        self.server.requests.clear()
        result = self.cli('--recover')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.server.requests, [])
        status = self.call()
        self.assertEqual((status['pending'], status['selected_version']), ('unconfirmed', B[1:]), status)
        self.assertEqual(status['identity']['effective_floor'], self.expected_floor(request))
        self.assertEqual(self.exact_tree(), {p: v for p, v in after_switch.items() if p != store / 'transaction.json'})
        self.assert_public_clients(B)

    def test_bad_signed_payload_never_switches(self):
        other = self.f.root / 'wrong-build'
        subprocess.run(['cc', '-x', 'c', '-', f'-DVERSION="{B[1:]}"', f'-DCOMMIT="{A_COMMIT}"', '-DFAIL=0',
                        '-o', other], input=proof['generations']['CLIENT'], text=True, check=True)
        for missing in (sorted(payload.ICONS)[0], 'share/licenses/rex-ox/LICENSE', None):
            def change_payload(files):
                if missing is not None:
                    del files[missing]
                else:
                    files['bin/rex-tui'] = (0o755, other.read_bytes())
            with self.subTest(missing=missing):
                request, _, _ = self.offered_install(change_payload=change_payload)
                before = self.exact_tree()
                self.assertEqual(self.apply(request), {"kind": "failed"})
                self.assertEqual(self.exact_tree(), before)
                self.assert_public_clients(A)
                self.assertEqual(self.call()["identity"], self.before)

    def signed(self, tag, *, source=None, glibc=None, keep_archive=False, change_payload=None):
        commit = A_COMMIT if tag == A else B_COMMIT
        claims = modern_claims()
        claims.update({13: f"ASN1:UTF8String:{source or commit}", 14: f"ASN1:UTF8String:refs/tags/{tag}"})
        manifest, bundle, archive = self.release(tag=tag, fulcio_claims=claims, change_payload=change_payload)
        if glibc is not None:
            data = json.loads(manifest.read_bytes())
            for asset in data["assets"]:
                asset["min_glibc"] = glibc
            manifest, bundle, archive = self.release(tag=tag, changes=data, fulcio_claims=claims)
        if tag != A and not keep_archive:
            archive.unlink()
        return manifest.read_bytes(), bundle.read_bytes()

    def call(self, identity=None, program=None, search_path=None, before_ack=None):
        return helper_call(self.program if program is None else program, self.image,
                           ... if identity is None else identity,
                           str(self.f.tools) if search_path is None else search_path, before_ack)

    def outcome(self, kind, *, identity=None, program=None, search_path=None):
        def check_locks(reply):
            fenced = reply['result']['kind'] in ('current', 'available')
            self.assertEqual(reply['publish_by_ns'] is not None, fenced)
            for path in (self.f.bin, self.f.data):
                fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    if fenced:
                        with self.assertRaises(BlockingIOError):
                            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    else:
                        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                finally:
                    os.close(fd)

        before = self.f.tree()
        reply = self.call(self.before if identity is None else identity, program, search_path, check_locks)
        self.assertEqual(reply["result"]["kind"], kind, reply)
        self.assertEqual(self.f.tree(), before)
        return reply

    def assert_no_release_requests(self, reason, *, result="ineligible", **kwargs):
        self.server.requests.clear()
        before = self.f.tree()
        reply = self.call(self.before, **kwargs)
        self.assertEqual(self.server.requests, [], reply)
        self.assertEqual(reply["status"]["reason"], reason, reply)
        self.assertFalse(reply["status"]["capabilities"]["update"], reply)
        self.assertEqual(reply["result"]["kind"], result, reply)
        self.assertIsNone(reply["publish_by_ns"], reply)
        self.assertEqual(self.f.tree(), before)
        return reply

    def test_every_changed_identity_component_makes_no_release_requests(self):
        keys = routes(self.server, B, *self.signed(B))

        def leaves(record, path=()):
            for key, value in record.items():
                if isinstance(value, dict):
                    yield from leaves(value, (*path, key))
                else:
                    yield (*path, key), value

        # Start with the helper's complete eligible identity, including both
        # root bindings and the full enrollment, rather than a partial mock.
        paths = dict(leaves(self.before))
        for root in ("bin", "data"):
            for component in ("device", "inode"):
                self.assertIn(("roots", root, component), paths)
        for path, value in paths.items():
            with self.subTest(path=path):
                identity = deepcopy(self.before)
                parent = identity
                for part in path[:-1]:
                    parent = parent[part]
                self.assertIsInstance(value, (str, int))
                parent[path[-1]] = value + 1 if isinstance(value, int) else value + "-changed"
                self.server.requests.clear()
                reply = self.outcome("changed", identity=identity)
                self.assertEqual(self.server.requests, [], reply)
                self.assertEqual(reply["status"]["identity"], self.before)

        self.server.requests.clear()
        self.outcome("available")
        self.assertEqual([request[:2] for request in self.server.requests], [LATEST, *keys])

    def test_enrollment_without_discovery_never_requests_release_data(self):
        self.f.bin = self.f.root / "without-discovery" / "bin"
        self.f.data = self.f.root / "without-discovery" / "data"
        self.env.update(REX_OX_BIN=str(self.f.bin), XDG_DATA_HOME=str(self.f.data))
        installer = self.render(*self.policy(tags={A: A_COMMIT}), name="without-discovery.sh", enroll=True)
        result = self.run_install(installer, A)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.image = self.enterContext((self.f.bin / "rex-gui").open("rb"))
        status = self.call()
        self.assertEqual(status["kind"], "generation", status)
        self.assertEqual(status["reason"], "fixture_enrollment", status)
        self.assertIsNone(status["identity"]["enrollment"]["discovery"])
        self.before = status["identity"]
        routes(self.server, B, *self.signed(B))
        self.assert_no_release_requests("fixture_enrollment")

    def test_installer_busy_in_either_root_never_requests_release_data(self):
        routes(self.server, B, *self.signed(B))
        for path in (self.f.bin, self.f.data):
            with self.subTest(root=path.name):
                fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    reply = self.assert_no_release_requests("install_busy", result="busy")
                    self.assertEqual(reply["status"]["pending"], "busy")
                finally:
                    os.close(fd)

    def test_real_ineligible_install_evidence_never_requests_release_data(self):
        routes(self.server, B, *self.signed(B))
        self.assert_no_release_requests("discovery_unavailable", search_path="/does-not-exist")
        unapproved = self.server.embed_transport(embed_package_evidence(status_program({}), self.f.root))
        self.assert_no_release_requests("discovery_not_approved", program=unapproved)
        # The production helper does not take a fixture enrollment's bootstrap policy.
        production = self.server.embed_transport(embed_package_evidence(status_program(production_inputs()), self.f.root))
        self.assert_no_release_requests("discovery_not_approved", program=production)
        store = self.f.bin / ".rex-ox-releases-v1"
        for name in ("enrollment-v1.json", f"admitted-{self.before['object']}.json"):
            with self.subTest(evidence=name):
                path = store / name
                original, mode = path.read_bytes(), path.stat().st_mode & 0o777
                try:
                    path.chmod(0o600)
                    path.write_bytes(b"{}\n")
                    path.chmod(mode)
                    self.assert_no_release_requests("invalid_enrollment")
                finally:
                    path.chmod(0o600)
                    path.write_bytes(original)
                    path.chmod(mode)
        rescue = store / "recovery-v1.sh"
        original, mode = rescue.read_bytes(), rescue.stat().st_mode & 0o777
        try:
            rescue.chmod(0o700)
            rescue.write_bytes(original + b"\n# fixture corruption\n")
            rescue.chmod(mode)
            self.assert_no_release_requests("rescue_unverified")
        finally:
            rescue.chmod(0o700)
            rescue.write_bytes(original)
            rescue.chmod(mode)

    def test_interrupted_unconfirmed_and_stale_generations_never_request_release_data(self):
        import release_enrollment as enrollment
        import release_generations as generations
        import release_payload as payload

        manifest, bundle, archive = self.release(tag=B, fulcio_claims=modern_claims())
        routes(self.server, B, manifest.read_bytes(), bundle.read_bytes())
        origin = enrollment.Origin(B, ARCH, B_COMMIT, sha256(manifest.read_bytes()).hexdigest(),
                                   sha256(archive.read_bytes()).hexdigest())
        managed = generations.Install(self.f.bin, self.f.data)
        # Build the same durable states as the recovery fixtures. The public
        # fixture installer intentionally only enrolls fresh roots.
        with managed.open():
            with archive.open("rb") as stream, managed.staging() as staging:
                staged = payload.stage_payload(stream, staging, version=B[1:], arch=ARCH)
                key = managed.seal(staged, B[1:], origin.tarball_sha256, ARCH, B_COMMIT)
            admitted = enrollment.admission(managed, key, origin, self.trust.approved_policy_sha256)
            enrollment.publish_record(managed, enrollment.admission_name(key), admitted)
            enrollment.publish_record(managed, *enrollment.floor_binding(admitted))
            base = managed.current()
            target = managed.reserve_update(key, {"version": B[1:], "digest": origin.tarball_sha256},
                                            ARCH, managed.view(base)["object"])
            managed.journal(target, base=base)
        reply = self.assert_no_release_requests("interrupted_install")
        self.assertEqual(reply["status"]["pending"], "interrupted")

        rescue = self.f.bin / ".rex-ox-releases-v1" / "recovery-v1.sh"
        result = subprocess.run([rescue, "--recover"], env=self.env, capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        reply = self.assert_no_release_requests("stale_running_generation")
        self.assertEqual(reply["status"]["pending"], "unconfirmed")
        old_image = self.image
        self.image = self.enterContext((self.f.bin / "rex-gui").open("rb"))
        reply = self.assert_no_release_requests("unconfirmed_generation")
        self.assertEqual(reply["status"]["pending"], "unconfirmed")

        result = subprocess.run([rescue, "--confirm"], env=self.env, capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.image = old_image
        reply = self.assert_no_release_requests("stale_running_generation")
        self.assertEqual(reply["status"]["pending"], "none")

    def test_unlisted_signed_release_complete_offer_and_authenticated_current(self):
        data, bundle = self.signed(B)
        keys = routes(self.server, B, data, bundle)
        reply = self.outcome("available")
        self.assertEqual(reply["status"]["identity"], self.before)
        self.assertEqual(reply["result"]["offer"], {
            "tag": B, "commit": B_COMMIT, "arch": ARCH, "asset_name": assets(B)[0], "min_glibc": "2.17",
            "manifest_sha256": sha256(data).hexdigest(), "tarball_sha256": json.loads(data)["assets"][0]["sha256"],
            "policy": vars(PolicyIdentity("sigstore-discovery-v1", "test", self.trust.approved_policy_sha256)),
        })
        self.assertEqual([request[:2] for request in self.server.requests], [LATEST, *keys])
        routes(self.server, A, *self.first)
        self.assertEqual(self.outcome("current")["result"]["tag"], A)
        routes(self.server, A, self.first[0], b"{}")
        self.outcome("verification_failed")

    def test_tampered_wrong_commit_incompatible_and_no_trust(self):
        data, bundle = self.signed(B)
        routes(self.server, B, data + b" ", bundle)
        self.outcome("verification_failed")
        routes(self.server, B, *self.signed(B, source=A_COMMIT))
        self.outcome("verification_failed")
        routes(self.server, B, *self.signed(B, glibc="999.0"))
        self.outcome("incompatible")
        before = len(self.server.requests)
        self.outcome("ineligible", program=embed_package_evidence(status_program({}), self.f.root))
        self.outcome("ineligible", search_path="/does-not-exist")
        self.outcome("changed", identity={})
        self.assertEqual(len(self.server.requests), before)

    def test_selector_replaced_during_request(self):
        routes(self.server, B, *self.signed(B))
        gate = threading.Event()
        self.server.routes[LATEST].gate = gate
        current = self.f.bin / ".rex-ox-releases-v1" / "current"
        snapshot = self.f.tree()

        def replace_selector():
            deadline = time.monotonic() + 4
            while not self.server.requests and time.monotonic() < deadline:
                time.sleep(0.01)
            replacement = current.with_name("replacement")
            replacement.symlink_to(current.readlink())
            replacement.replace(current)
            gate.set()

        mutator = threading.Thread(target=replace_selector)
        mutator.start()
        try:
            reply = self.call(self.before)
        finally:
            mutator.join()
        self.assertEqual(reply["result"]["kind"], "changed")
        self.assertNotEqual(reply["status"]["identity"]["selector"], self.before["selector"])
        self.assertEqual(self.f.tree(), snapshot)



@unittest.skipUnless(shutil.which("cosign"), "requires checksum-pinned Cosign 3.1.6")
class RehearsalFeedTests(proof["ReleaseProofFixture"], unittest.TestCase):
    """A test install bound to the rehearsal policy takes updates only from the release workflow's rehearsal tags."""

    call, outcome, signed = EnrolledFeedTests.call, EnrolledFeedTests.outcome, EnrolledFeedTests.signed

    @classmethod
    def setUpClass(cls):
        require_discovery_prerequisites()
        super().setUpClass()

    def setUp(self):
        super().setUp()
        self.server = self.enterContext(recorder())
        helper = self.f.root / "rehearsal-helper.py"
        self.trust = rehearsal_trust()
        installer = self.render(*self.policy(tags={A: A_COMMIT}), enroll=True, discovery=self.trust,
                                status_helper=helper)
        self.signed(A)
        result = self.run_install(installer, A)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.program = self.server.embed_transport(embed_package_evidence(helper.read_bytes(), self.f.root))
        self.image = self.enterContext((self.f.bin / "rex-gui").open("rb"))

    def test_rehearsal_install_verifies_the_release_workflows_rehearsal_proofs(self):
        status = self.call()
        self.assertEqual((status["reason"], status["capabilities"]["update"]), ("fixture_discovery_ready", True))
        self.assertEqual(status["identity"]["enrollment"]["discovery"], {
            "policy_id": "sigstore-discovery-v1", "profile": "test", "policy_sha256": self.trust.approved_policy_sha256})
        self.before = status["identity"]
        # The workflow's real proof verifies. Its 1.2.0 is below this install's floor.
        routes(self.server, PRODUCTION_TAG, *production_vector(ARCH, REHEARSAL_VECTORS))
        self.outcome("older")
        # The same claims from the fixture CA, and a published release, are refused.
        for tag, (manifest, bundle) in ((B, self.signed(B)), (PRODUCTION_TAG, production_vector(ARCH))):
            with self.subTest(tag=tag):
                routes(self.server, tag, manifest, bundle)
                self.outcome("verification_failed")

    def test_rehearsal_helper_offers_the_store_recovery_actions(self):
        import release_enrollment as enrollment
        import release_generations as generations
        import release_payload as payload

        # An update interrupted after its journal: this helper changes the
        # install itself, as a fixture helper does, instead of naming an installer.
        manifest, _, archive = self.release(tag=B, fulcio_claims=modern_claims())
        origin = enrollment.Origin(B, ARCH, B_COMMIT, sha256(manifest.read_bytes()).hexdigest(),
                                   sha256(archive.read_bytes()).hexdigest())
        managed = generations.Install(self.f.bin, self.f.data)
        with managed.open():
            with archive.open("rb") as stream, managed.staging() as staging:
                staged = payload.stage_payload(stream, staging, version=B[1:], arch=ARCH)
                key = managed.seal(staged, B[1:], origin.tarball_sha256, ARCH, B_COMMIT)
            admitted = enrollment.admission(managed, key, origin, self.trust.approved_policy_sha256)
            enrollment.publish_record(managed, enrollment.admission_name(key), admitted)
            enrollment.publish_record(managed, *enrollment.floor_binding(admitted))
            base = managed.current()
            target = managed.reserve_update(key, {"version": B[1:], "digest": origin.tarball_sha256},
                                            ARCH, managed.view(base)["object"])
            managed.journal(target, base=base)
        status = self.call()
        self.assertEqual((status["reason"], status["pending"]), ("interrupted_install", "interrupted"))
        self.assertEqual(status["actions"], ["--recover", "--rollback"])
        self.assertNotIn("install-release.sh", status["guidance"])


if __name__ == "__main__":
    unittest.main()
