import os
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

from core import group_running
from ownership_probe import Interrupt, ProbeFailure
from renderer_startup import RendererLab, require_renderer_diagnostic, run_gui


CAUSE = "No GPU adapter found that can configure the display surface"
ADVICE = "Check your graphics driver or try software rendering."


class RendererDiagnosticTests(unittest.TestCase):
    def make_lab(self):
        scratch = self.enterContext(tempfile.TemporaryDirectory(dir=os.environ.get("TMPDIR") or "/var/tmp"))
        with patch.dict(os.environ, TMPDIR=scratch):
            lab = RendererLab("stderr-test")
        lab.make()
        self.addCleanup(lab.stop, "gui")
        return lab

    def run_fixture(self, stdout, stderr):
        lab = self.make_lab()
        command = "import sys; sys.stdout.write(sys.argv[1]); sys.stderr.write(sys.argv[2]); sys.exit(1)"
        _, exit_code, _, diagnostic = run_gui(lab, [sys.executable, "-I", "-B", "-c", command, stdout, stderr],
                                             lab.env(), Interrupt())
        self.assertEqual(exit_code, 1)
        return diagnostic

    def test_rejects_diagnostic_printed_only_to_stdout(self):
        stderr = self.run_fixture(f"{ADVICE}\n{CAUSE}", "")
        self.assertEqual(stderr, "")
        with self.assertRaisesRegex(ProbeFailure, "stderr did not include the no-adapter error"):
            require_renderer_diagnostic(stderr)

    def test_requires_both_cause_and_advice(self):
        with self.assertRaisesRegex(ProbeFailure, "stderr did not include the no-adapter error"):
            require_renderer_diagnostic(ADVICE)
        with self.assertRaisesRegex(ProbeFailure, "stderr did not explain what to check"):
            require_renderer_diagnostic(CAUSE)

    def test_accepts_cause_and_advice_on_stderr(self):
        stderr = self.run_fixture("", f"{ADVICE}\n{CAUSE}")
        require_renderer_diagnostic(stderr)

    def test_stops_helpers_after_the_gui_leader_exits(self):
        lab = self.make_lab()
        release = lab.dir / "release-helper"
        helper = """
import os, time
from pathlib import Path
release = Path(os.environ['RELEASE_HELPER'])
deadline = time.monotonic() + 20
while not release.exists() and time.monotonic() < deadline:
    time.sleep(0.05)
"""
        launch = "import subprocess, sys; subprocess.Popen([sys.executable, '-I', '-c', sys.argv[1]]); sys.exit(1)"
        command = [sys.executable, "-I", "-B", "-c", launch, helper]
        pid, exit_code, _, _ = run_gui(lab, command, lab.env(RELEASE_HELPER=release), Interrupt())
        try:
            self.assertEqual(exit_code, 1)
            self.assertTrue(group_running(pid), "the helper did not outlive the leader")
            lab.stop("gui")
            self.assertFalse(group_running(pid), "the helper survived lab teardown")
        finally:
            # Even a failing implementation must not leave the fixture running.
            release.touch()
            deadline = time.monotonic() + 3
            while group_running(pid) and time.monotonic() < deadline:
                time.sleep(0.05)
