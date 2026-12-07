#!/usr/bin/env python3
"""Check release proof test selection and prerequisite failures without real proofs."""

from contextlib import redirect_stderr
from hashlib import sha256
from io import StringIO
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import recovery_release
from release_status_bundle import status_sources
import release_verify


PROOF = runpy.run_path(str(SCRIPTS / "test-release-proof.py"))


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

    def test_historical_check_reports_absent_build_before_verifier_prerequisites(self):
        self.cosign.unlink()
        self.env["GIT_DIR"] = str(self.root / "decoy.git")
        result = self.run_check("release-proof-historical")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"needs commit {PROOF['MIGRATION_BUILD']}", result.stderr)
        self.assertIn("checkout that contains that commit and its scripts", result.stderr)
        self.assertNotIn("Cosign", result.stderr)
        call = self.git_calls.read_text().splitlines()
        self.assertEqual(call[:2], ["archive", "--output"])
        self.assertEqual(call[3:], [PROOF["MIGRATION_BUILD"], "scripts"])
        self.assertFalse(self.bwrap_calls.exists())

    def test_unpinned_cosign_is_not_run(self):
        result = self.run_check("release-proof")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"Release verification needs Cosign {release_verify.COSIGN_VERSION}", result.stderr)
        self.assertFalse(self.git_calls.exists())
        self.assertFalse(self.bwrap_calls.exists())
        self.assertFalse((self.root / "cosign.called").exists())

    def test_check_forwards_unittest_names_and_options(self):
        (self.bin / "python3").unlink()
        self.stub("python3", 'printf "%s\\n" "$@"\n')
        case = "ReleaseProofTests.test_offline_asset_command"
        result = self.run_check("release-proof", case, "-v")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip().splitlines()[1:],
                         ["-I", "-B", "scripts/test-release-proof.py", "--", case, "-v"])

    def run_normal_driver(self, *test_args):
        # Let the driver get as far as Bubblewrap without a downloaded verifier.
        digest = sha256(self.cosign.read_bytes()).hexdigest()
        with patch.dict(os.environ, self.env, clear=True), patch.dict(release_verify.COSIGN_SHA256,
                                                                    {os.uname().machine: digest}):
            return PROOF["offline_suite"]("current", test_args=test_args)

    def test_normal_driver_never_calls_git_and_propagates_sandbox_failure(self):
        case = "ReleaseProofTests.test_offline_asset_command"
        with patch("subprocess.run", wraps=subprocess.run) as run:
            self.assertEqual(self.run_normal_driver(case, "-v"), 125)
        self.assertFalse(self.git_calls.exists())
        call = self.bwrap_calls.read_text().splitlines()
        self.assertIn("--unshare-net", call)
        self.assertIn("--unshare-pid", call)
        self.assertIn("--new-session", call)
        self.assertEqual(run.call_args.kwargs["stdin"], subprocess.DEVNULL)
        self.assertEqual(call[-5:], ["--offline-suite", "current", "--", case, "-v"])

    def test_normal_suite_selects_all_cases_except_historical(self):
        class AddedProofCase(unittest.TestCase):
            def test_new_case(self):
                pass

        module = SimpleNamespace(**PROOF, AddedProofCase=AddedProofCase)
        expected = [test for group in unittest.defaultTestLoader.loadTestsFromModule(module) for test in group]
        historical = PROOF["ReleaseProofTests"](PROOF["HISTORICAL_CASE"])
        expected.remove(historical)
        self.assertEqual(list(PROOF["selected_tests"]("current", module)), expected)
        self.assertIn(AddedProofCase("test_new_case"), expected)
        self.assertEqual(list(PROOF["selected_tests"]("historical", module)), [historical])

    def test_unittest_name_selects_one_case_and_rejects_empty_selections(self):
        class NamedCases(unittest.TestCase):
            def test_selected(self):
                pass

            def test_unselected(self):
                self.fail("unselected proof case ran")

            @unittest.skip("deliberately skipped")
            def test_skipped(self):
                pass

        module = SimpleNamespace(NamedCases=NamedCases, ReleaseProofTests=PROOF["ReleaseProofTests"])
        with patch("socket.if_nameindex", return_value=[(1, "lo")]), \
                patch("os.uname", return_value=SimpleNamespace(machine=PROOF["ARCH"])), \
                redirect_stderr(StringIO()) as output:
            self.assertEqual(PROOF["run_suite"]("current", module, test_args=["NamedCases.test_selected", "-v"]), 0)
            self.assertIn("Ran 1 test", output.getvalue())
            self.assertEqual(PROOF["run_suite"]("current", module, test_args=["-k", "test_skipped"]), 1)
            for args in ([f"ReleaseProofTests.{PROOF['HISTORICAL_CASE']}"], ["-k", "does_not_match"]):
                with self.subTest(args=args), self.assertRaisesRegex(SystemExit, "No release proof tests were selected"):
                    PROOF["run_suite"]("current", module, test_args=args)

    def test_stopped_suite_fails_when_no_case_ran(self):
        class ProofCase(unittest.TestCase):
            def test_proof(self):
                self.fail("the stopped runner started a case")

        with patch("socket.if_nameindex", return_value=[(1, "lo")]), \
                patch("os.uname", return_value=SimpleNamespace(machine=PROOF["ARCH"])), \
                patch.object(unittest.TextTestResult, "startTestRun", unittest.TestResult.stop), \
                redirect_stderr(StringIO()) as output:
            self.assertEqual(PROOF["run_suite"]("current", SimpleNamespace(ProofCase=ProofCase)), 1)
        self.assertIn("Ran 0 tests", output.getvalue())

    def test_suite_refuses_an_external_network_interface(self):
        with patch("socket.if_nameindex", return_value=[(1, "lo"), (2, "eth0")]):
            with self.assertRaisesRegex(SystemExit, "Bubblewrap network isolation"):
                PROOF["run_suite"]("current", SimpleNamespace())

    def test_normal_driver_propagates_case_failure(self):
        class FailingProofCase(unittest.TestCase):
            def test_proof(self):
                self.fail("deliberate proof failure")

        real_run = subprocess.run

        def fake_sandbox(args, **kwargs):
            if args[0] != str(self.bin / "bwrap"):
                return real_run(args, **kwargs)
            self.assertEqual(args[-2:], ["--offline-suite", "current"])
            with patch("socket.if_nameindex", return_value=[(1, "lo")]), \
                    patch("os.uname", return_value=SimpleNamespace(machine=PROOF["ARCH"])):
                result = PROOF["run_suite"]("current", SimpleNamespace(FailingProofCase=FailingProofCase))
            return subprocess.CompletedProcess(args, result)

        output = StringIO()
        with patch("subprocess.run", side_effect=fake_sandbox), redirect_stderr(output):
            self.assertEqual(self.run_normal_driver(), 1)
        self.assertIn("deliberate proof failure", output.getvalue())
        self.assertFalse(self.git_calls.exists())


if __name__ == "__main__":
    unittest.main()
