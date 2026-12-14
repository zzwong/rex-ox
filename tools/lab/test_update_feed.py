import http.client
import json
import subprocess
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from unittest.mock import patch

from update_feed import Feed, _Handler

VERSION = "9.0.2"
LATEST = "/releases/latest"
REPO = "https://github.com/zzwong/rex-ox"
TAG_URL = f"{REPO}/releases/tag/v{VERSION}"
DOWNLOAD = f"/releases/download/v{VERSION}/"
ARCHIVE = f"rex-ox-{VERSION}-linux-x86_64.tar.gz"


class FeedTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.tools = root / "tools"
        self.out = root / "download"
        self.root = root

    def asset(self, name, body):
        path = self.root / name
        path.write_bytes(body)
        return path

    def curl(self, url, *, tool="curl", extra=(), limit="1048576", write_out="%{http_code} %{redirect_url}"):
        return subprocess.run(
            [tool, "-q", "--silent", "--show-error", "--globoff", "--proto", "=https", "--tlsv1.2",
             "--connect-timeout", "30", "--max-time", "900", "--max-filesize", limit,
             "--output", str(self.out), "--write-out", write_out, "--", url, *extra],
            env={"PATH": str(self.tools)}, capture_output=True, text=True, timeout=10,
        )

    def get(self, feed, path, **headers):
        conn = http.client.HTTPConnection("127.0.0.1", feed.port, timeout=5)
        try:
            conn.request("GET", path, headers=headers)
            response = conn.getresponse()
            return response.status, response.read()
        finally:
            conn.close()

    def test_listing_latest_and_assets_follow_queue(self):
        assets = {
            "rex-ox.manifest-v1.json": self.asset("manifest", b"{}"),
            "SHA256SUMS": self.asset("sums", b"synthetic sums"),
            ARCHIVE: self.asset("archive", b"synthetic archive"),
        }
        with Feed() as feed:
            feed.install_curl(self.tools)
            feed.expect(VERSION, assets, listing=True, latest=True)
            status, body = self.get(feed, LATEST)
            self.assertEqual(status, 200)
            self.assertEqual(json.loads(body), dict(tag_name="v9.0.2", html_url=TAG_URL,
                                                    draft=False, prerelease=False))
            result = self.curl(REPO + LATEST)
            self.assertEqual((result.returncode, result.stdout), (0, f"302 {TAG_URL}"), result.stderr)
            for name, asset in assets.items():
                result = self.curl(REPO + DOWNLOAD + name)
                self.assertEqual((result.returncode, result.stdout), (0, "200 "), result.stderr)
                self.assertEqual(self.out.read_bytes(), asset.read_bytes())
            feed.finish()
            self.assertEqual(feed.requests, [LATEST, LATEST, *(DOWNLOAD + name for name in assets)])

    def test_wrong_paths_stay_failed_after_expected_requests(self):
        with self.assertRaisesRegex(AssertionError, "unexpected GUI GET"), Feed() as feed:
            feed.expect(VERSION, {}, listing=True)
            self.assertEqual(self.get(feed, LATEST + "?extra=1")[0], 400)
            self.assertEqual(self.get(feed, "/" + LATEST)[0], 400)
            self.assertEqual(self.get(feed, LATEST)[0], 200)
            with self.assertRaisesRegex(AssertionError, "unexpected GUI GET"):
                feed.finish()

    def test_installer_latest_cannot_consume_gui_listing(self):
        with self.assertRaisesRegex(AssertionError, "unexpected installer GET"), Feed() as feed:
            feed.install_curl(self.tools)
            feed.expect(VERSION, {}, listing=True, latest=True)
            self.assertNotEqual(self.curl(REPO + LATEST).returncode, 0)
            self.assertEqual(self.get(feed, LATEST)[0], 200)
            self.assertEqual(self.curl(REPO + LATEST).returncode, 0)

    def test_context_exit_checks_for_unconsumed_requests(self):
        with self.assertRaisesRegex(AssertionError, "unconsumed requests"), Feed() as feed:
            feed.expect(VERSION, {}, listing=True)

    def test_nonloopback_url_is_rejected_and_reported(self):
        with self.assertRaisesRegex(AssertionError, "unsupported release URL"), Feed() as feed:
            feed.install_curl(self.tools)
            result = self.curl("http://example.invalid:18237" + LATEST)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(feed.requests, [])
            self.assertFalse(self.out.exists())

    def test_relative_path_needs_the_release_origin(self):
        with self.assertRaisesRegex(AssertionError, "unsupported release URL"), Feed() as feed:
            feed.install_curl(self.tools)
            self.assertEqual(self.curl(LATEST).returncode, 2)
            self.assertEqual(feed.requests, [])

    def test_rejects_changed_write_out_format(self):
        with self.assertRaisesRegex(AssertionError, "unsupported arguments"), Feed() as feed:
            feed.install_curl(self.tools)
            self.assertEqual(self.curl(REPO + LATEST, write_out="%{http_code}").returncode, 2)
            self.assertEqual(feed.requests, [])

    def test_size_limit_precedes_output_creation(self):
        with self.assertRaisesRegex(AssertionError, "invalid download length"), Feed() as feed:
            feed.install_curl(self.tools)
            feed.expect(VERSION, {ARCHIVE: self.asset("archive", b"12345")})
            self.assertEqual(self.curl(REPO + DOWNLOAD + ARCHIVE, limit="4").returncode, 63)
            self.assertFalse(self.out.exists())

    def test_invalid_curl_marker_cannot_claim_a_request(self):
        with self.assertRaisesRegex(AssertionError, "rejected HTTP request"), Feed() as feed:
            feed.expect(VERSION, {}, latest=True)
            self.assertEqual(self.get(feed, LATEST, **{"X-Fixture-Curl": "0"})[0], 400)
            self.assertEqual(self.get(feed, LATEST, **{"X-Fixture-Curl": "1"})[0], 302)

    def test_unmarked_short_body_is_a_feed_failure(self):
        headers = _Handler._headers

        def unmarked(handler, status, size, **fields):
            fields.pop("X_Fixture_Interrupt", None)
            headers(handler, status, size, **fields)

        with self.assertRaisesRegex(AssertionError, "incomplete response"), Feed() as feed:
            feed.install_curl(self.tools)
            feed.expect(VERSION, {ARCHIVE: self.asset("archive", b"12345")}, interrupt=True)
            with patch.object(_Handler, "_headers", unmarked):
                self.assertEqual(self.curl(REPO + DOWNLOAD + ARCHIVE).returncode, 18)

    def test_nonloopback_host_is_rejected(self):
        with self.assertRaisesRegex(AssertionError, "rejected HTTP request"), Feed() as feed:
            feed.expect(VERSION, {}, listing=True)
            self.assertEqual(self.get(feed, LATEST, Host="example.invalid")[0], 400)
            self.assertEqual(self.get(feed, LATEST)[0], 200)

    def test_missing_asset_is_durable_even_if_curl_reports_404(self):
        with self.assertRaisesRegex(AssertionError, "missing or unreadable asset"), Feed() as feed:
            feed.install_curl(self.tools)
            feed.expect(VERSION, {ARCHIVE: self.root / "absent.tar.gz"})
            result = self.curl(REPO + DOWNLOAD + ARCHIVE)
            self.assertEqual((result.returncode, result.stdout), (0, "404 "), result.stderr)

    def test_unknown_fixture_tool_is_rejected_and_reported(self):
        with self.assertRaisesRegex(AssertionError, "unknown fixture tool"), Feed() as feed:
            curl = feed.install_curl(self.tools)
            (self.tools / "other").symlink_to(curl.name)
            result = self.curl(REPO + LATEST, tool="other")
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(feed.requests, [])

    def test_unknown_curl_arguments_are_rejected_and_reported(self):
        with self.assertRaisesRegex(AssertionError, "unsupported arguments"), Feed() as feed:
            feed.install_curl(self.tools)
            result = self.curl(REPO + LATEST, extra=("--location",))
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(feed.requests, [])

    def test_held_archive_resumes_when_released(self):
        archive = self.asset("archive", b"synthetic archive")
        with Feed() as feed, ThreadPoolExecutor() as pool:
            feed.install_curl(self.tools)
            feed.expect(VERSION, {ARCHIVE: archive}, hold=True)
            result = pool.submit(self.curl, REPO + DOWNLOAD + ARCHIVE)
            try:
                self.assertTrue(feed.held.wait(5))
                self.assertFalse(result.done())
            finally:
                feed.release.set()
            self.assertEqual(result.result(timeout=10).returncode, 0)
            self.assertEqual(self.out.read_bytes(), archive.read_bytes())

    def test_interruption_truncates_body_without_excusing_extra_requests(self):
        archive = self.asset("archive", b"synthetic archive")
        with self.assertRaisesRegex(AssertionError, "unexpected installer GET"), Feed() as feed:
            feed.install_curl(self.tools)
            feed.expect(VERSION, {ARCHIVE: archive}, interrupt=True)
            result = self.curl(REPO + DOWNLOAD + ARCHIVE)
            self.assertEqual(result.returncode, 18, result.stderr)
            body = archive.read_bytes()
            self.assertEqual(self.out.read_bytes(), body[:len(body) // 2])
            feed.finish()
            self.assertNotEqual(self.curl(REPO + DOWNLOAD + ARCHIVE).returncode, 0)
