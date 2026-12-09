#!/usr/bin/env python3
"""Exercise the signed input handoff without downloading files or starting a VM."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import call, patch

SCRIPTS = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("nixos_release", SCRIPTS / "prepare-nixos-release.py")
release = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(release)

TAG = "v2.3.4"
COMMIT = "a" * 40
ARCHIVE = "rex-ox-2.3.4-linux-x86_64.tar.gz"
MANIFEST = "rex-ox-2.3.4-linux-x86_64.manifest-v1.json"
BUNDLE = f"{MANIFEST}.sigstore.json"
PAYLOAD = b"unused tarball bytes"
DIGEST = hashlib.sha256(PAYLOAD).hexdigest()


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.source = self.work / "release-source"
        self.inputs = self.work / "inputs"
        self.pins = self.inputs / "release-pins.json"
        self.archives = {ARCHIVE: PAYLOAD, BUNDLE: b"fixture signature bundle", MANIFEST: self.manifest(COMMIT)}
        self.verify_status = 0
        self.verified = False
        self.fetched = []

    def manifest(self, commit):
        return json.dumps({"schema": 1, "product": "rex-ox", "version": TAG[1:], "arch": "x86_64", "commit": commit,
                           "assets": [{"kind": "tar", "name": ARCHIVE, "sha256": DIGEST, "min_glibc": "2.39"},
                                      {"kind": "rpm", "name": "rex-ox-2.3.4-1.x86_64.rpm", "sha256": "0" * 64,
                                       "min_glibc": "2.39"}]}).encode()

    def run_command(self, args, *, check, env=None):
        self.assertTrue(check)
        if args[0] == "curl":
            path = args[args.index("--output") + 1]
            self.assertEqual(args[-1], f"{release.REPOSITORY}/releases/download/{TAG}/{path.name}")
            self.assertEqual(path.parent, self.inputs)
            path.write_bytes(self.archives[path.name])
            self.fetched.append(path.name)
        elif args[0] == sys.executable:
            self.assertEqual(args[1:], ["-I", "-B", self.source / "scripts/release/fetch-cosign.py", self.inputs / "cosign"])
            (self.inputs / "cosign").touch()
        elif args[0] == "sh":
            self.assertEqual(args[1:], [self.source / "scripts/install-release.sh", "--verify-only", TAG,
                                        self.inputs, "tar", "--snapshot-dir", self.work / "snapshots"])
            self.assertEqual(env["PATH"].split(os.pathsep)[0], str(self.inputs))
            self.assertEqual(set(self.fetched), {ARCHIVE, MANIFEST, BUNDLE})
            self.assertFalse(self.pins.exists())
            self.assertFalse((self.work / "staged").exists())
            self.verified = True
            if self.verify_status:
                raise subprocess.CalledProcessError(self.verify_status, args)
        else:
            self.fail(f"Unexpected command: {args!r}")

    def prepare(self, tag=TAG):
        with (patch.object(release.subprocess, "run", side_effect=self.run_command),
              patch.object(release, "checkout_tag", return_value=COMMIT) as checkout):
            release.prepare(tag, self.work)
            checkout.assert_called_once_with(self.source, tag)

    def test_writes_pins_only_for_verified_inputs(self):
        self.prepare()
        self.assertTrue(self.verified)
        self.assertEqual(json.loads(self.pins.read_text()), {"version": TAG[1:], "arch": "x86_64", "sha256": DIGEST})
        self.assertEqual((self.inputs / ARCHIVE).read_bytes(), PAYLOAD)

    def test_failed_verification_never_unpacks_or_writes_pins(self):
        self.verify_status = 1
        with self.assertRaises(subprocess.CalledProcessError):
            self.prepare()
        self.assertTrue(self.verified)
        self.assertFalse(self.pins.exists())
        self.assertEqual({p.name for p in self.work.iterdir()}, {"inputs", "release-source", "snapshots"})
        self.assertEqual({p.name for p in self.inputs.iterdir()}, {ARCHIVE, MANIFEST, BUNDLE, "cosign"})

    def test_manifest_must_match_tag_checkout(self):
        self.archives[MANIFEST] = self.manifest("b" * 40)
        with self.assertRaisesRegex(ValueError, "does not match the requested release"):
            self.prepare()
        self.assertTrue(self.verified)
        self.assertFalse(self.pins.exists())

    def test_invalid_tag_is_rejected_before_fetch(self):
        with self.assertRaisesRegex(ValueError, "vX.Y.Z"):
            self.prepare("refs/heads/main")
        self.assertEqual(list(self.work.iterdir()), [])

    def test_source_git_ignores_global_config_and_environment_rewrites(self):
        url = f"{release.REPOSITORY}.git"
        ambient = {"PATH": os.defpath, "GIT_CONFIG_GLOBAL": str(self.work / "gitconfig"), "GIT_CONFIG_COUNT": "1",
                   "GIT_CONFIG_KEY_0": "url.https://example.invalid/.insteadOf", "GIT_CONFIG_VALUE_0": url,
                   "GIT_DIR": str(self.work / "other-repo")}
        isolated = {"PATH": os.defpath, "LC_ALL": "C", "GIT_CONFIG_NOSYSTEM": "1",
                    "GIT_CONFIG_GLOBAL": os.devnull, "GIT_TERMINAL_PROMPT": "0"}
        git = ["git", "-C", self.source, "-c", "protocol.allow=never", "-c", "protocol.https.allow=always",
               "-c", "http.sslVerify=true", "-c", "http.followRedirects=false"]
        with (patch.dict(os.environ, ambient, clear=True),
              patch.object(release.subprocess, "run") as run,
              patch.object(release.subprocess, "check_output", return_value=f"{COMMIT}\n") as rev_parse):
            self.assertEqual(release.checkout_tag(self.source, TAG), COMMIT)
        self.assertEqual(run.call_args_list, [
            call([*git, "init", "--quiet", "--template="], env=isolated, check=True),
            call([*git, "fetch", "--quiet", "--no-tags", "--depth=1", url, f"refs/tags/{TAG}"],
                 env=isolated, check=True),
            call([*git, "checkout", "--quiet", "--detach", "FETCH_HEAD"], env=isolated, check=True),
        ])
        rev_parse.assert_called_once_with([*git, "rev-parse", "HEAD^{commit}"], env=isolated, text=True)

    def test_cli_rejects_conflicting_package_modes_before_preflight(self):
        script = SCRIPTS / "qualify-nixos.sh"
        for args, diagnostic in (
            (["--archive", "/fixture.tar.gz", "--release-tag", TAG], "Supply either --archive or --release-tag"),
            (["--preflight", "--release-tag", TAG], "Use --preflight without package or fixture inputs"),
            (["--release-tag", "main"], "--release-tag needs a tag in the form vX.Y.Z"),
        ):
            with self.subTest(args=args):
                result = subprocess.run([script, *args], capture_output=True, text=True, timeout=5)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(diagnostic, result.stderr)


if __name__ == "__main__":
    unittest.main()
