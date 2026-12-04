#!/usr/bin/env python3
"""Exercise source admission, immutable package receipts and the draft guard offline."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1] / "ci/maintainer/scripts"
spec = importlib.util.spec_from_file_location("receipt", SCRIPTS / "package-receipt.py")
receipt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(receipt)


class ScratchTest(unittest.TestCase):
    def setUp(self):
        self.temp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.bin = self.temp / "bin"
        self.bin.mkdir()
        self.env = os.environ | {
            "PATH": f"{self.bin}:{os.environ['PATH']}",
            "HOME": str(self.temp),
            "XDG_CONFIG_HOME": str(self.temp),
            "GITHUB_OUTPUT": str(self.temp / "output"),
            "GITHUB_STEP_SUMMARY": str(self.temp / "summary"),
        }

    def stub(self, name, text):
        path = self.bin / name
        path.write_text("#!/bin/bash\nset -eu\n" + text)
        path.chmod(0o755)

    def invoke(self, script, *args, success=True):
        result = subprocess.run(["bash", str(SCRIPTS / script), *args], env=self.env,
                                text=True, capture_output=True, cwd=self.temp, check=False)
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
        return result


class ApprovalTests(ScratchTest):
    def setUp(self):
        super().setUp()
        self.repo = self.temp / "origin"
        self.repo.mkdir()
        self.real_git = shutil.which("git")
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Release Fixture")
        self.git("config", "user.email", "release@example.invalid")
        (self.repo / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3"\n')
        self.git("add", "Cargo.toml")
        self.git("commit", "-qm", "approved source")
        self.approved = self.git("rev-parse", "HEAD")
        self.git("tag", "-am", "release", "v1.2.3")
        self.git("tag", "v1.2.4")
        self.git("commit", "-qm", "new main", "--allow-empty")
        self.later = self.git("rev-parse", "HEAD")
        self.git("checkout", "-qb", "outside-main")
        self.git("commit", "-qm", "outside main", "--allow-empty")
        self.outside = self.git("rev-parse", "HEAD")
        self.env |= {"FIXTURE_REPO": str(self.repo), "REAL_GIT": self.real_git}
        # Only the canonical transport is remapped. Git still resolves real commits and annotated tags.
        self.stub("git", '''
if [[ ${3:-} == fetch ]]; then
    [[ $4 == --no-tags && $5 == https://github.com/zzwong/rex-ox.git ]]
    [[ $6 == refs/heads/main:refs/remotes/origin/main || $6 == refs/tags/v*:refs/tags/v* ]]
    [[ $GIT_TERMINAL_PROMPT == 0 && $GIT_CONFIG_GLOBAL == /dev/null ]]
    exec "$REAL_GIT" "$1" "$2" "$3" "$4" "$FIXTURE_REPO" "$6"
fi
exec "$REAL_GIT" "$@"
''')

    def git(self, *args):
        return subprocess.check_output([self.real_git, "-C", str(self.repo), *args],
                                       env=self.env, text=True).strip()

    def test_approved_ancestor_and_annotated_tag_pin_checkout(self):
        for index, tag in enumerate(("", "v1.2.3")):
            with self.subTest(tag=tag):
                dest = self.temp / f"source-{index}"
                self.invoke("approved-source.sh", self.approved, tag, str(dest))
                head = subprocess.check_output([self.real_git, "-C", str(dest), "rev-parse", "HEAD"], text=True)
                self.assertEqual(head.strip(), self.approved)
        self.assertIn(f"sha={self.approved}\nversion=1.2.3\n", Path(self.env["GITHUB_OUTPUT"]).read_text())

    def test_ref_mismatch_and_malformed_inputs_do_not_get_approval(self):
        cases = ((self.approved[:12], "", "full commit"), (self.approved, "../main", "version tag"),
                 (self.outside, "", "not on main"), (self.later, "v1.2.3", "do not match"),
                 (self.approved, "v1.2.4", "version does not match"),
                 (self.approved, "v9.9.9", "couldn't find remote ref"))
        for index, (sha, tag, message) in enumerate(cases):
            with self.subTest(case=message):
                result = self.invoke("approved-source.sh", sha, tag, str(self.temp / f"source-{index}"), success=False)
                self.assertIn(message, result.stderr)
                self.assertFalse(Path(self.env["GITHUB_OUTPUT"]).exists())


class ReceiptTests(ScratchTest):
    def setUp(self):
        super().setUp()
        self.env |= {"PACKAGE_SHA": "a" * 40, "GITHUB_WORKFLOW_SHA": "b" * 40, "GITHUB_RUN_ID": "145",
                     "GITHUB_RUN_ATTEMPT": "2", "VERSION": "1.2.3", "GLIBC": "2.39"}
        self.package = self.temp / "package"
        self.package.mkdir()

    def asset(self, name, manifest, data):
        (self.package / name).write_bytes(data)
        (self.package / manifest).write_text(f"{hashlib.sha256(data).hexdigest()}  {name}\n")

    def record(self, arch):
        self.env["ARCH"] = arch
        tar = f"rex-ox-1.2.3-linux-{arch}.tar.gz"
        self.asset(tar, "SHA256SUMS" if arch == "x86_64" else "SHA256SUMS-aarch64", b"tested tarball")
        if arch == "x86_64":
            rpm = "rex-ox-1.2.3-1.x86_64.rpm"
            self.asset(rpm, f"{rpm}.sha256", b"tested rpm")
        data = receipt.record(self.package, self.env)
        self.env["RECEIPT_SHA"] = Path(self.env["GITHUB_OUTPUT"]).read_text().strip().split("=")[1]
        return data

    def test_verified_x86_and_arm_from_original_or_later_attempt(self):
        for arch in ("x86_64", "aarch64"):
            with self.subTest(arch=arch):
                result = self.record(arch)
                self.assertEqual(receipt.verify(self.package, self.env), result)
                self.assertEqual(receipt.verify(self.package, self.env | {"GITHUB_RUN_ATTEMPT": "3"}), result)
                for file in self.package.iterdir():
                    file.unlink()
                Path(self.env["GITHUB_OUTPUT"]).unlink()

    def test_wrong_run_attempt_or_source_does_not_verify(self):
        self.record("aarch64")
        for field, value in (("GITHUB_RUN_ID", "146"), ("GITHUB_RUN_ATTEMPT", "1"),
                             ("PACKAGE_SHA", "c" * 40), ("GITHUB_WORKFLOW_SHA", "d" * 40),
                             ("VERSION", "1.2.4"), ("ARCH", "x86_64"), ("RECEIPT_SHA", "e" * 64)):
            with self.subTest(field=field), self.assertRaises(ValueError):
                receipt.verify(self.package, self.env | {field: value})

    def test_replacing_rpm_and_its_checksum_is_not_enough(self):
        self.record("x86_64")
        rpm = "rex-ox-1.2.3-1.x86_64.rpm"
        self.asset(rpm, f"{rpm}.sha256", b"different rpm")
        with self.assertRaisesRegex(ValueError, "tested build"):
            receipt.verify(self.package, self.env)

    def test_replacement_receipt_fails_even_with_matching_package_files(self):
        data = self.record("aarch64")
        data["glibc"] = "2.38"
        (self.package / receipt.RECEIPT).write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "does not match the build job"):
            receipt.verify(self.package, self.env)

    def test_missing_extra_and_linked_files_fail(self):
        self.record("aarch64")
        sums = self.package / "SHA256SUMS-aarch64"
        contents = sums.read_bytes()
        sums.unlink()
        with self.assertRaisesRegex(ValueError, "file set"):
            receipt.verify(self.package, self.env)
        other = self.temp / "sums"
        other.write_bytes(contents)
        sums.symlink_to(other)
        with self.assertRaisesRegex(ValueError, "regular package"):
            receipt.verify(self.package, self.env)
        sums.unlink()
        sums.write_bytes(contents)
        (self.package / "extra.txt").touch()
        with self.assertRaisesRegex(ValueError, "file set"):
            receipt.verify(self.package, self.env)


class DraftTests(ScratchTest):
    ci_run = dict(id=123, head_sha="a" * 40, head_branch="v1.2.3", event="push", status="completed",
                  conclusion="success", path=".github/workflows/ci.yml", run_attempt=1,
                  head_repository={"full_name": "zzwong/rex-ox"})

    def test_tag_ci_must_be_hosted_contributor_workflow_for_exact_commit(self):
        row = self.ci_run
        self.stub("curl", '[[ ${*: -1} == https://api.github.com/repos/zzwong/rex-ox/actions/workflows/ci.yml/runs ]]\nprintf "%s\\n" "$CI_RESPONSE"\n')
        for update in ({}, {"head_sha": "c" * 40}, {"head_branch": "main"}, {"event": "pull_request"},
                       {"status": "in_progress"}, {"conclusion": "skipped"}, {"path": ".github/workflows/other.yml"},
                       {"head_repository": {"full_name": "example/other"}}):
            with self.subTest(update=update):
                self.env["CI_RESPONSE"] = json.dumps({"workflow_runs": [row | update]})
                result = self.invoke("require-tag-ci.sh", row["head_sha"], row["head_branch"], success=not update)
                if not update:
                    self.assertEqual(result.stdout.strip(), str(row["id"]))

    def test_draft_uploads_only_tested_assets_and_does_not_replace_a_release(self):
        self.env |= {"GH_TOKEN": "fixture", "SHA": "a" * 40, "TAG": "v1.2.3", "VERSION": "1.2.3",
                     "ARM_RESULT": "success", "RUNNER_TEMP": str(self.temp), "GITHUB_RUN_ID": "345",
                     "TAG_CI_RUN_ID": str(self.ci_run["id"]), "CI_RESPONSE": json.dumps(self.ci_run),
                     "GITHUB_SERVER_URL": "https://example.invalid", "GITHUB_REPOSITORY": "private/controller"}
        self.stub("curl", '''
[[ ${*: -1} == https://api.github.com/repos/zzwong/rex-ox/actions/runs/123 ]]
printf '%s\\n' "$CI_RESPONSE"
''')
        for arch in ("x86_64", "aarch64"):
            target = self.temp / "packages" / arch
            target.mkdir(parents=True)
            (target / receipt.RECEIPT).write_text('{"glibc":"2.39"}')
        self.stub("gh", '''
if [[ $1 == api ]]; then printf '%s\\n' "${EXISTING:-}"; exit; fi
printf '%s\\n' "$@" > "$HOME/gh-args"
''')
        args = self.temp / "gh-args"
        for arm in ("success", "failure"):
            self.env["ARM_RESULT"] = arm
            self.invoke("create-draft.sh")
            values = args.read_text().splitlines()
            self.assertEqual(values[:3], ["release", "create", "v1.2.3"])
            self.assertIn("--draft", values)
            self.assertIn("--verify-tag", values)
            files = [Path(value).name for value in values if value.startswith(str(self.temp))]
            self.assertEqual(files, ["rex-ox-1.2.3-linux-x86_64.tar.gz", "SHA256SUMS", "rex-ox-1.2.3-1.x86_64.rpm",
                                     "rex-ox-1.2.3-1.x86_64.rpm.sha256"] +
                             (["rex-ox-1.2.3-linux-aarch64.tar.gz", "SHA256SUMS-aarch64"] if arm == "success" else []))
            self.assertNotIn("private/controller", "\n".join(values))
            args.unlink()
        for update in ({"id": 124}, {"conclusion": "failure", "run_attempt": 2},
                       {"status": "in_progress", "conclusion": None, "run_attempt": 2}):
            with self.subTest(current_run=update):
                self.env["CI_RESPONSE"] = json.dumps(self.ci_run | update)
                result = self.invoke("create-draft.sh", success=False)
                self.assertIn("successful contributor check run", result.stderr)
                self.assertFalse(args.exists())
        self.env["CI_RESPONSE"] = json.dumps(self.ci_run | {"run_attempt": 3})
        self.invoke("create-draft.sh")
        self.assertTrue(args.exists())
        args.unlink()
        self.env["EXISTING"] = "v1.2.3"
        self.invoke("create-draft.sh")
        self.assertFalse(args.exists())


if __name__ == "__main__":
    unittest.main()
