#!/usr/bin/env python3
"""Check release proof prerequisites without real proofs."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import recovery_release
from release_status_bundle import status_sources
import release_verify


class ReleaseProofPrerequisiteTests(unittest.TestCase):
    def test_changed_recovery_rendering_requires_reviewed_pin(self):
        sources = status_sources({})
        pins = sources["recovery-pins-v1"].decode("ascii").splitlines()
        self.assertEqual(pins, sorted(recovery_release.recovery_digests()))
        with patch.object(recovery_release, "recovery_bytes", return_value=recovery_release.recovery_bytes() + b"\n"):
            with self.assertRaisesRegex(ValueError, "add its digest to recovery-pins-v1.txt"):
                status_sources({})

    def test_entry_points_fail_without_cosign(self):
        with tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR") or "/var/tmp") as tmp:
            tools = Path(tmp) / "bin"
            tools.mkdir()
            (tools / "python3").symlink_to(sys.executable)
            for name in ("bash", "dirname"):
                (tools / name).symlink_to(shutil.which(name))
            # Bubblewrap must not run when the suite cannot verify anything.
            (tools / "bwrap").symlink_to(shutil.which("false"))
            env = {"PATH": str(tools), "HOME": tmp, "TMPDIR": tmp}
            commands = ([sys.executable, "-I", "-B", SCRIPTS / "test-release-proof.py"],
                        [os.fspath(SCRIPTS / "check.sh"), "release-proof"])
            for command in commands:
                with self.subTest(entry_point=command[-1]):
                    result = subprocess.run(command, env=env, capture_output=True, text=True)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertNotIn("SKIP", result.stdout)
                    self.assertIn("need the pinned Cosign", result.stderr)


class ReleaseProofDriverTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR") or "/var/tmp")))
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.git_calls = self.root / "git.calls"
        self.bwrap_calls = self.root / "bwrap.calls"
        self.env = {"PATH": str(self.bin), "HOME": str(self.root), "TMPDIR": str(self.root)}
        (self.bin / "python3").symlink_to(sys.executable)
        for name in ("bash", "dirname"):
            (self.bin / name).symlink_to(shutil.which(name))
        self.stub("git", '[ -z "${GIT_DIR-}" ] && [ "${GIT_ALLOW_PROTOCOL-unset}" = "" ] || exit 2\n'
                         'printf "%s\\n" "$@" > "$TMPDIR/git.calls"\n'
                         'printf "historical object absent\\n" >&2\nexit 128\n')
        self.stub("bwrap", 'printf "%s\\n" "$@" > "$TMPDIR/bwrap.calls"\nexit 125\n')
        self.cosign = self.stub("cosign", 'printf "unexpected Cosign execution\\n" > "$TMPDIR/cosign.called"\nexit 1\n')

    def stub(self, name, source):
        tool = self.bin / name
        tool.write_text("#!/bin/sh\n" + source)
        tool.chmod(0o700)
        return tool

    def run_check(self, *args):
        return subprocess.run([SCRIPTS / "check.sh", *args], env=self.env, capture_output=True, text=True)

    def test_unpinned_cosign_is_not_run(self):
        result = self.run_check("release-proof")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"Rex Ox needs Cosign {release_verify.COSIGN_VERSION}", result.stderr)
        self.assertFalse(self.git_calls.exists())
        self.assertFalse(self.bwrap_calls.exists())
        self.assertFalse((self.root / "cosign.called").exists())


if __name__ == "__main__":
    unittest.main()
