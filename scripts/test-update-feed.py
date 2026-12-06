#!/usr/bin/env python3
"""Exercise the manual update check without contacting the public feed."""

import ast
from dataclasses import replace
import fcntl
from hashlib import sha256
import json
import os
from pathlib import Path
import runpy
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from urllib.parse import urlsplit

SCRIPTS = Path(__file__).resolve().parent
sys.path[:0] = [str(SCRIPTS / "fixtures"), str(SCRIPTS)]
import release_update_feed as feed
from release_discovery_trust import DiscoveredRelease, PolicyIdentity, require_discovery_prerequisites
from release_install_status import compare_discovered
from release_manifest import manifest_name
from release_status_bundle import status_program
from update_feed_fixture import Response, embed_package_evidence, listing, recorder

A, B, ARCH = "v1.2.3", "v1.2.4", "x86_64"
A_COMMIT, B_COMMIT = "a" * 40, "b" * 40
LATEST = ("api.github.com", urlsplit(feed.LATEST).path)


def assets(tag, arch=ARCH):
    manifest = manifest_name(tag[1:], arch)
    return f"rex-ox-{tag[1:]}-linux-{arch}.tar.gz", manifest, manifest + ".sigstore.json"


def routes(server, tag=B, data=b"signed metadata", bundle=b"proof", arch=ARCH):
    tar, manifest, proof = assets(tag, arch)
    server.routes[LATEST] = listing(tag, [tar, manifest, proof])
    keys = [("github.com", f"/{feed.REPOSITORY}/releases/download/{tag}/{name}") for name in (manifest, proof)]
    for key, body in zip(keys, (data, bundle), strict=True):
        server.routes[key] = Response(body=body)
    return keys


def helper_call(program, image, expected=None, search_path=None, before_ack=None):
    temp = os.environ.get("TMPDIR", "/var/tmp")
    with tempfile.TemporaryFile(dir=temp) as arg, tempfile.TemporaryFile(dir=temp) as code:
        args = [sys.executable, "-I", "-B", "-", "--exe-fd", str(image.fileno())]
        fds = [image.fileno()]
        if expected is not None:
            arg.write(json.dumps(expected).encode())
            arg.seek(0)
            args.extend(["--check-fd", str(arg.fileno())])
            fds.append(arg.fileno())
        env = {"HOME": "/", "PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LC_ALL": "C"}
        if search_path is not None:
            env["REX_OX_STATUS_LAUNCH_PATH"] = search_path
        if expected is None:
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
                    reply = json.loads(stream.read(16 * 1024 + 1))
                if before_ack is not None:
                    before_ack(reply)
                if reply['publish_by_ns'] is not None:
                    channel.sendall(b'\x01')
                _, errors = child.communicate(timeout=2)
            finally:
                if child.poll() is None:
                    child.kill()
            if child.returncode:
                raise AssertionError(errors.decode())
            return reply


class EmbeddedHelperTests(unittest.TestCase):
    def test_unapproved_install_refuses_an_explicit_check(self):
        # A runtime request never grants permission to query the feed.
        with open(os.devnull, "rb") as image:
            reply = helper_call(status_program({}), image, {})
        self.assertEqual(reply["result"]["kind"], "ineligible")
        self.assertFalse(reply["status"]["capabilities"]["update"])

    def test_production_rendering_has_no_fixture_transport_or_trust_inputs(self):
        program = status_program({})
        assignment = next(node for node in ast.parse(program).body if isinstance(node, ast.Assign))
        files = ast.literal_eval(assignment.value)
        for name in ("discovery-identity.json", "discovery-root.json", "discovery-policy.json", "sigstore-policy-v1.json"):
            self.assertNotIn(name, files)
        for marker in (b"127.0.0.1", b"LoopbackConnection", b"_connect = connect"):
            self.assertNotIn(marker, program)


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
        self.assertEqual([record[:2] for record in self.server.requests], [LATEST, *self.keys])
        for host, _, headers in self.server.requests:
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


class LocalGateTests(unittest.TestCase):
    def test_changed_or_ineligible_local_state_never_starts_the_feed(self):
        expected = {"selector": {"inode": 4}, "enrollment_sha256": "a" * 64, "effective_floor": {"version": "1.0.0"}}
        states = [(False, None)] * 2 + [(False, expected)] * 2 + [
            (True, expected | {"selector": {"inode": 5}}),
            (True, expected | {"enrollment_sha256": "b" * 64}),
            (True, expected | {"effective_floor": {"version": "1.0.1"}}),
        ]
        reasons = ("install_busy", "invalid_enrollment", "interrupted_install", "stale_running_generation",
                   "fixture_discovery_ready", "fixture_discovery_ready", "fixture_discovery_ready")
        with patch.object(feed, "_connect", side_effect=AssertionError("release request")):
            for reason, (eligible, identity) in zip(reasons, states, strict=True):
                with self.subTest(reason=reason, identity=identity), patch.object(feed, "inspect", return_value={
                    "capabilities": {"update": eligible}, "reason": reason, "identity": identity,
                }):
                    self.assertEqual(feed.check(3, expected)["result"]["kind"], "changed" if eligible else "ineligible")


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
from release_discovery_proof_tests import modern_claims
from release_proof_fixture import fixture_discovery_trust


@unittest.skipUnless(shutil.which("cosign"), "requires checksum-pinned Cosign 3.1.6")
class EnrolledFeedTests(proof["ReleaseProofFixture"], unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        require_discovery_prerequisites()
        super().setUpClass()

    def setUp(self):
        super().setUp()
        self.server = self.enterContext(recorder())
        self.helper = self.f.root / "fixture-helper.py"
        self.trust = fixture_discovery_trust(self.old)
        installer = self.render(*self.policy(tags={A: A_COMMIT}), enroll=True, discovery=self.trust,
                                status_helper=self.helper)
        self.first = self.signed(A)
        result = self.run_install(installer, A)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.program = self.server.embed_transport(embed_package_evidence(self.helper.read_bytes(), self.f.root))
        self.image = self.enterContext((self.f.bin / "rex-gui").open("rb"))
        status = self.call()
        self.assertTrue(status["capabilities"]["update"], status["reason"])
        self.before = status["identity"]
        self.assertIsNotNone(self.before, status["reason"])
        self.assertEqual(self.server.requests, [])

    def signed(self, tag, *, source=None, glibc=None):
        commit = A_COMMIT if tag == A else B_COMMIT
        claims = modern_claims()
        claims.update({13: f"ASN1:UTF8String:{source or commit}", 14: f"ASN1:UTF8String:refs/tags/{tag}"})
        manifest, bundle, archive = self.release(tag=tag, fulcio_claims=claims)
        if glibc is not None:
            data = json.loads(manifest.read_bytes())
            for asset in data["assets"]:
                asset["min_glibc"] = glibc
            manifest, bundle, archive = self.release(tag=tag, changes=data, fulcio_claims=claims)
        if tag != A:
            archive.unlink()
        return manifest.read_bytes(), bundle.read_bytes()

    def call(self, identity=None, program=None, search_path=None, before_ack=None):
        return helper_call(self.program if program is None else program, self.image, identity,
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


if __name__ == "__main__":
    unittest.main()
