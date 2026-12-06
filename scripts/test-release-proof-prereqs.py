#!/usr/bin/env python3
"""Check the release proof suite's entry points without Cosign installed."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parent


class ReleaseProofPrerequisiteTests(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()
