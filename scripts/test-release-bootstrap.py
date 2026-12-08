#!/usr/bin/env python3
"""Exercise the exact-source renderer and public installer with disposable inputs."""

from hashlib import sha256
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
from types import ModuleType, SimpleNamespace
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
from release_install_status import no_package
from release_verify import PRODUCTION_ROOT_SHA256, sigstore_policy


TAG = "v9.0.1"
EXPIRY = "2027-06-01"


class BootstrapTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.directory = Path(cls.enterClassContext(tempfile.TemporaryDirectory(
            prefix="bootstrap-test-", dir=os.environ.get("TMPDIR") or "/var/tmp")))
        cls.renderer = SimpleNamespace(**runpy.run_path(SCRIPTS / "release/render-bootstrap.py"))
        source = cls.directory / "source"
        source.mkdir()
        cls.source = source

        def git(*args):
            return subprocess.check_output(["git", "-C", source, *args], text=True).strip()

        git("init", "--quiet", "--template=", "-b", "main")
        (source / "Cargo.toml").write_text(f'[workspace.package]\nversion = "{TAG[1:]}"\n')
        for name in cls.renderer.INPUTS:
            dest = source / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(SCRIPTS.parent / name, dest)
        git("add", ".")
        git("-c", "user.name=Release Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false",
            "commit", "--quiet", "--no-verify", "-m", "Fixture release source")
        cls.commit = git("rev-parse", "HEAD")
        git("tag", TAG)
        git("checkout", "--quiet", "--detach", cls.commit)
        cls.rendered = cls.directory / "rendered"
        cls.rendered.mkdir()
        cls.renderer.render_from_commit(source, TAG, cls.commit, EXPIRY, cls.rendered)
        cls.installer = cls.rendered / cls.renderer.INSTALLER

    def test_reproducible_bytes_and_no_output_clobber(self):
        output = self.directory / "repeat"
        output.mkdir()
        # An untracked or modified input cannot alter the approved Git tree.
        (self.source / "scripts/install-release.in.sh").write_bytes(b"changed worktree")
        self.renderer.render_from_commit(self.source, TAG, self.commit, EXPIRY, output)
        for name in (self.renderer.POLICY, self.renderer.INSTALLER):
            self.assertEqual((output / name).read_bytes(), (self.rendered / name).read_bytes())
        with self.assertRaisesRegex(ValueError, "empty output"):
            self.renderer.render_from_commit(self.source, TAG, self.commit, EXPIRY, output)
        subprocess.run(["sh", "-n", self.installer], check=True)

    def test_live_tag_must_match_local_checkout(self):
        check = self.renderer.check_source
        ref = f"refs/tags/{TAG}"
        real_git = self.renderer.git
        live = f"{'a' * 40}\t{ref}\n{self.commit}\t{ref}^{{}}\n".encode()
        for reply, error in ((live, ""), (b"", "live release tag"),
                             (live.replace(b"refs/tags/", b"refs/heads/"), "Unexpected public ref"),
                             (live.replace(self.commit.encode(), b"b" * 40), "live release tag")):
            def ls_remote(root, *args, **kwargs):
                return reply if root == "/" else real_git(root, *args, **kwargs)

            with self.subTest(error=error), patch.dict(check.__globals__, git=ls_remote):
                if error:
                    with self.assertRaisesRegex(ValueError, error):
                        check(self.source, TAG, self.commit)
                else:
                    check(self.source, TAG, self.commit)
        with self.assertRaisesRegex(ValueError, "detached checkout and local tag"):
            check(self.source, TAG, "0" * 40)
        for tag in ("v1.0.0", "v09.0.1", "rehearsal-linux-1", "latest"):
            with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, "exact numeric binary release tag"):
                check(self.source, tag, self.commit)

    def test_policy_pins_exact_production_authority(self):
        policy = (self.rendered / self.renderer.POLICY).read_bytes()
        root = (SCRIPTS / "release/sigstore-trusted-root.json").read_bytes()
        self.assertEqual(sha256(root).hexdigest(), PRODUCTION_ROOT_SHA256)
        model = sigstore_policy(policy, root, approved_policy_sha256=sha256(policy).hexdigest(), production=True)
        self.assertEqual(model["tags"], {TAG: self.commit})
        with self.assertRaisesRegex(ValueError, "have not approved"):
            sigstore_policy(policy, root)
        for changes in ({"workflows": [".github/workflows/other.yml"]}, {"repository": "release-fixture/rex-ox"},
                        {"tags": {"v1.0.0": self.commit}}, {"tags": {TAG: self.commit, "v9.0.2": "b" * 40}},
                        {"expires": "2000-01-01"}, {"trusted_root_sha256": sha256(b"substitute").hexdigest()}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                data = json.dumps(model | changes).encode()
                sigstore_policy(data, root, approved_policy_sha256=sha256(data).hexdigest(), production=True)

    def test_public_commands_refuse_unapproved_modes_and_tags(self):
        env = {"PATH": os.defpath}  # Verification must not need a home or install roots.
        raw = self.installer.read_bytes()
        for invalid in (b"rehearsal-linux-", b"releases/latest", b"--enroll-installed", b"release_apply_update.py"):
            self.assertNotIn(invalid, raw)
        for args in ((), ("latest",), ("v01.0.1",), ("v1.0.0",), ("--update",), ("--rollback",),
                     ("--verify-only", "v9.0.2", "/absent", "tar"), ("--verify-only", TAG, "/absent", "zip")):
            with self.subTest(args=args):
                result = subprocess.run(["sh", self.installer, *args], capture_output=True, text=True, env=env)
                self.assertNotEqual(result.returncode, 0)
                self.assertRegex(result.stderr, "exact release tag|source only|Usage:")
                self.assertNotIn("Traceback", result.stderr)

    def test_rpm_distinguishes_absent_paths_from_database_errors(self):
        name = Path("/example/bin/rex-gui")
        absent = b"error: file /example/bin/rex-gui: No such file or directory\n"
        self.assertTrue(no_package("rpm", name, subprocess.CompletedProcess([], 1, b"", absent)))
        self.assertFalse(no_package("rpm", name, subprocess.CompletedProcess([], 0, b"rex-ox-9.0.1\n", b"")))
        self.assertFalse(no_package("rpm", name, subprocess.CompletedProcess([], 1, b"", absent + b"database error\n")))
        self.assertFalse(no_package("rpm", name, subprocess.CompletedProcess([], 1, b"", b"error: cannot open Packages\n")))

    def test_download_bounds_and_redirect_hosts(self):
        raw = self.installer.read_bytes()
        code = raw.split(b"\n# REX_OX_INSTALL_CODE\n", 1)[1].rsplit(b"\nREX_OX_INSTALL_PYTHON\n", 1)[0]
        module = ModuleType("_bootstrap_transport_test")
        # Embedded code populates sys.modules, so isolate it from other tests.
        with patch.dict(sys.modules):
            exec(compile(code, "<test transport>", "exec"), module.__dict__)
        with tempfile.TemporaryDirectory(dir=self.directory) as directory:
            directory = Path(directory)
            tool = directory / "curl"
            tool.write_text('''#!/bin/sh
set -eu
[ "$1" = --disable ]
while [ "$1" != -- ]; do shift; done
case $2 in
    https://github.com/zzwong/rex-ox/releases/download/v9.0.1/*)
        printf '302\\n%s' "$(/bin/cat redirect)" >&2 ;;
    https://release-assets.githubusercontent.com/*)
        printf '200\\n' >&2
        printf '%s' signed ;;
    *) exit 99 ;;
esac
''')
            tool.chmod(0o700)
            # curl inherits the current directory, so provide the fake redirect in an isolated test process context.
            real_popen = subprocess.Popen

            def launch(*args, **kwargs):
                return real_popen(*args, cwd=directory, **kwargs)

            with patch.object(module.shutil, "which", return_value=tool), patch.object(
                    module.subprocess, "Popen", side_effect=launch) as popen:
                for index, url in enumerate(("https://evil.example.invalid/file", "http://release-assets.githubusercontent.com/file",
                                             "https://release-assets.githubusercontent.com@evil.example.invalid/file",
                                             "https://release-assets.githubusercontent.com:443/file")):
                    with self.subTest(url=url):
                        (directory / "redirect").write_text(url)
                        popen.reset_mock()
                        with self.assertRaisesRegex(ValueError, "Could not download"):
                            module.download(directory, TAG, f"wrong-{index}", 10, "manifest")
                        self.assertEqual(popen.call_count, 1)
                (directory / "redirect").write_text("https://release-assets.githubusercontent.com/file")
                self.assertEqual(module.download(directory, TAG, "good", 10, "manifest").read_bytes(), b"signed")
                with self.assertRaisesRegex(ValueError, "exceeds its size limit"):
                    module.download(directory, TAG, "large", 3, "manifest")


if __name__ == "__main__":
    unittest.main()
