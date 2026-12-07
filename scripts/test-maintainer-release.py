#!/usr/bin/env python3
"""Exercise release admission, package qualification and immutable receipts offline."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "scripts/release"
spec = importlib.util.spec_from_file_location("receipt", SCRIPTS / "package-receipt.py")
receipt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(receipt)


class ScratchTest(unittest.TestCase):
    def setUp(self):
        self.temp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.cwd = self.temp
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
                                text=True, capture_output=True, cwd=self.cwd, check=False)
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
        if not success:
            self.assertFalse(Path(self.env["GITHUB_OUTPUT"]).exists())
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
        self.git("tag", "rehearsal-linux-007")
        (self.repo / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3\\n"\n')
        self.git("commit", "-qam", "invalid workspace version")
        self.later = self.git("rev-parse", "HEAD")
        self.git("tag", "rehearsal-linux-9")
        self.git("checkout", "-qb", "outside-main")
        self.git("commit", "-qm", "outside main", "--allow-empty")
        self.outside = self.git("rev-parse", "HEAD")
        self.git("tag", "rehearsal-linux-8")
        self.cwd = self.temp / "checkout"
        self.git("clone", "-q", str(self.repo), str(self.cwd))
        self.git("checkout", "--quiet", "--detach", self.approved, root=self.cwd)
        self.env |= {"FIXTURE_REPO": str(self.repo), "REAL_GIT": self.real_git}
        self.branch = {"name": "main", "protected": True, "commit": {"sha": self.later}}
        self.env |= {"GH_TOKEN": "fixture", "BRANCH_RESPONSE": json.dumps(self.branch)}
        # Remap only the canonical transport. Git still resolves real commits and annotated tags.
        self.stub("git", '''
if [[ ${7:-} == ls-remote ]]; then
    [[ $1 == -C && $2 == / && $4 == credential.helper= && $6 == http.followRedirects=false ]]
    [[ $8 == https://github.com/zzwong/rex-ox.git && $9 == refs/heads/main ]]
    [[ $GIT_TERMINAL_PROMPT == 0 && $GIT_CONFIG_GLOBAL == /dev/null && $GIT_CONFIG_NOSYSTEM == 1 ]]
    exec "$REAL_GIT" ls-remote "$FIXTURE_REPO" "${@:9}"
fi
exec "$REAL_GIT" "$@"
''')
        self.stub("gh", '''
[[ $GH_TOKEN == fixture && $# == 6 && $1 == api && $2 == --hostname && $3 == github.com &&
   $4 == --method && $5 == GET && $6 == repos/zzwong/rex-ox/branches/main ]]
printf '%s\\n' "$BRANCH_RESPONSE"
exit "${BRANCH_STATUS:-0}"
''')
        self.stub("cargo", 'touch "$HOME/cargo-ran"; exit 1\n')
        self.addCleanup(lambda: self.assertFalse((self.temp / "cargo-ran").exists()))

    def git(self, *args, root=None):
        return subprocess.check_output([self.real_git, "-C", str(root or self.repo), *args],
                                       env=self.env, text=True).strip()

    def dispatch(self, mode="release", tag="v1.2.3", sha=None, *, success=True, **overrides):
        sha = sha or self.approved
        ref = f"refs/tags/{tag}"
        self.env |= {"GITHUB_SERVER_URL": "https://github.com", "GITHUB_REPOSITORY": "zzwong/rex-ox",
                     "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF_PROTECTED": "true",
                     "GITHUB_REF": ref, "GITHUB_WORKFLOW_REF": f"zzwong/rex-ox/.github/workflows/release-linux.yml@{ref}",
                     "GITHUB_SHA": sha, "GITHUB_WORKFLOW_SHA": sha} | overrides
        return self.invoke("approved-source.sh", mode, sha, success=success)

    def test_annotated_and_lightweight_tags_read_version_from_commit(self):
        (self.cwd / "Cargo.toml").write_text("not the committed manifest\n")
        output = Path(self.env["GITHUB_OUTPUT"])
        for mode, tag in (("release", "v1.2.3"), ("rehearse", "rehearsal-linux-007")):
            with self.subTest(tag=tag):
                self.dispatch(mode, tag)
                self.assertEqual(output.read_text(), f"tag={tag}\nversion=1.2.3\nsha={self.approved}\n")
                output.unlink()

    def test_only_exact_protected_dispatch_context_is_admitted(self):
        for field, value in (("GITHUB_REPOSITORY", "example/fork"), ("GITHUB_EVENT_NAME", "push"),
                             ("GITHUB_SERVER_URL", "https://example.invalid"), ("GITHUB_REF_PROTECTED", "false"),
                             ("GITHUB_REF", "refs/heads/v1.2.3"), ("GITHUB_REF", "v1.2.3"),
                             ("GITHUB_WORKFLOW_REF", "zzwong/rex-ox/.github/workflows/release-linux.yml@refs/heads/main"),
                             ("GITHUB_WORKFLOW_REF", "zzwong/rex-ox/.github/workflows/other.yml@refs/tags/v1.2.3"),
                             ("GITHUB_SHA", self.later), ("GITHUB_WORKFLOW_SHA", self.later)):
            with self.subTest(field=field, value=value):
                self.dispatch(success=False, **{field: value})

    def test_ref_mode_version_and_sha_validation(self):
        cases = (("release", "v1.2.3", self.approved[:12], "full lowercase"),
                 ("release", "v1.2.3", "A" * 40, "full lowercase"),
                 ("release", "v1.0.0", self.approved, "canonical version tag"),
                 ("release", "v01.2.3", self.approved, "canonical version tag"),
                 ("release", "v1.2.3-rc.1", self.approved, "canonical version tag"),
                 ("release", "v1.2.4", self.approved, "version does not match"),
                 ("release", "v9.9.9", self.approved, "live tag"),
                 ("release", "rehearsal-linux-007", self.approved, "canonical version tag"),
                 ("rehearse", "v1.2.3", self.approved, "rehearsal-linux-<digits>"),
                 ("rehearse", "rehearsal-linux-1/2", self.approved, "rehearsal-linux-<digits>"),
                 ("preview", "v1.2.3", self.approved, "Choose rehearse or release"))
        for mode, tag, sha, message in cases:
            with self.subTest(mode=mode, tag=tag, sha=sha):
                self.assertIn(message, self.dispatch(mode, tag, sha, success=False).stderr)

    def test_workflow_checkout_and_live_tag_are_independently_pinned(self):
        self.assertIn("selected commit with full history", self.dispatch(sha=self.later, success=False).stderr)
        self.git("checkout", "-qb", "attached", root=self.cwd)
        self.assertIn("detached HEAD", self.dispatch(success=False).stderr)
        self.git("checkout", "-q", "--detach", root=self.cwd)
        self.git("tag", "-f", "v1.2.3", self.later)
        self.assertIn("live tag", self.dispatch(success=False).stderr)

    def test_main_ancestry_and_manifest_are_checked_at_the_pinned_commit(self):
        self.git("checkout", "-q", "--detach", self.outside, root=self.cwd)
        result = self.dispatch("rehearse", "rehearsal-linux-8", self.outside, success=False)
        self.assertIn("on current main", result.stderr)
        self.git("checkout", "-q", "--detach", self.later, root=self.cwd)
        result = self.dispatch("rehearse", "rehearsal-linux-9", self.later, success=False)
        self.assertIn("no canonical workspace version", result.stderr)

    def test_requires_exact_protected_live_main_metadata(self):
        for change in ({"name": "other"}, {"protected": False}, {"protected": "true"},
                       {"commit": {"sha": self.approved}}):
            with self.subTest(change=change):
                self.env["BRANCH_RESPONSE"] = json.dumps(self.branch | change)
                self.assertIn("verify protection", self.dispatch(success=False).stderr)
        self.env |= {"BRANCH_RESPONSE": json.dumps(self.branch), "BRANCH_STATUS": "22"}
        self.assertIn("verify protection", self.dispatch(success=False).stderr)

    def test_main_protection_requires_the_step_token(self):
        self.assertIn("read-only GitHub token", self.dispatch(success=False, GH_TOKEN="").stderr)

    def test_live_branch_and_tag_collisions_fail_even_if_checkout_has_no_collision(self):
        self.git("branch", "v1.2.3", self.approved)
        self.assertIn("share a name", self.dispatch(success=False).stderr)
        self.git("branch", "-D", "v1.2.3")
        self.git("tag", "main", self.approved)
        self.assertIn("share a name", self.dispatch(success=False).stderr)

    def test_shallow_checkout_is_refused(self):
        self.cwd = self.temp / "shallow"
        self.git("-c", "advice.detachedHead=false", "clone", "-q", "--depth=1", "--branch=rehearsal-linux-007",
                 self.repo.as_uri(), str(self.cwd))
        self.assertIn("full history", self.dispatch("rehearse", "rehearsal-linux-007", success=False).stderr)


class ReceiptTests(ScratchTest):
    def setUp(self):
        super().setUp()
        self.env |= {"PACKAGE_SHA": "a" * 40, "GITHUB_SHA": "a" * 40, "GITHUB_WORKFLOW_SHA": "a" * 40,
                     "GITHUB_RUN_ID": "145", "GITHUB_RUN_ATTEMPT": "2", "VERSION": "1.2.3", "GLIBC": "2.39",
                     "CI_RUN": "123", "CI_ATTEMPT": "4", "MODE": "release", "TAG": "v1.2.3",
                     "GITHUB_REF": "refs/tags/v1.2.3"}
        self.package = self.temp / "package"
        self.package.mkdir()

    def asset(self, name, manifest, data):
        (self.package / name).write_bytes(data)
        (self.package / manifest).write_text(f"{hashlib.sha256(data).hexdigest()}  {name}\n")

    def stage(self, arch):
        self.env["ARCH"] = arch
        tar = f"rex-ox-1.2.3-linux-{arch}.tar.gz"
        self.asset(tar, "SHA256SUMS" if arch == "x86_64" else "SHA256SUMS-aarch64", b"tested tarball")
        if arch == "x86_64":
            for name in ("rex-ox-1.2.3-1.x86_64.rpm", "rex-ox_1.2.3-1_amd64.deb"):
                self.asset(name, f"{name}.sha256", b"tested native package")
            (self.package / receipt.DEB_QUALIFICATION).write_text('{"purpose":"debian-package-qualification"}\n')

    def record(self, arch):
        self.stage(arch)
        data = receipt.record(self.package, self.env)
        outputs = Path(self.env["GITHUB_OUTPUT"]).read_text().splitlines()
        self.env["RECEIPT_SHA"] = outputs[0].removeprefix("receipt-sha=")
        self.assertEqual(self.env["RECEIPT_SHA"], receipt.sha256(self.package / receipt.RECEIPT))
        self.assertEqual(outputs[1:3], ["build-attempt=2", "files<<RELEASE_FILES"])
        self.assertEqual(outputs[3:-1], [str(path) for path in sorted(self.package.iterdir())])
        self.assertEqual(outputs[-1], "RELEASE_FILES")
        return data

    def test_verified_x86_and_arm_bind_every_asset_and_sidecar(self):
        for arch in ("x86_64", "aarch64"):
            with self.subTest(arch=arch):
                result = self.record(arch)
                self.assertEqual(receipt.verify(self.package, self.env), result)
                self.assertEqual(result["product"], "rex-ox")
                self.assertEqual(result["ref"], "refs/tags/v1.2.3")
                self.assertEqual(result["ci_attempt"], "4")
                self.assertEqual(len(result["qualification"]), 7 if arch == "x86_64" else 2)
                self.assertEqual(result["files"], {path.name: receipt.sha256(path) for path in self.package.iterdir()
                                                    if path.name != receipt.RECEIPT})
                self.assertEqual(list(result["files"]), sorted(result["files"]))
                for file in self.package.iterdir():
                    file.unlink()
                Path(self.env["GITHUB_OUTPUT"]).unlink()

    def test_wrong_run_attempt_or_source_does_not_verify(self):
        self.record("aarch64")
        for field, value in (("GITHUB_RUN_ID", "146"), ("GITHUB_RUN_ATTEMPT", "1"), ("GITHUB_RUN_ATTEMPT", "3"),
                             ("PACKAGE_SHA", "c" * 40), ("GITHUB_WORKFLOW_SHA", "d" * 40),
                             ("CI_RUN", "257"), ("CI_ATTEMPT", "3"), ("CI_ATTEMPT", "5"),
                             ("GITHUB_REF", "refs/tags/v1.2.4"), ("MODE", "rehearse"),
                             ("VERSION", "1.2.4"), ("ARCH", "x86_64"), ("RECEIPT_SHA", "e" * 64)):
            with self.subTest(field=field), self.assertRaises(ValueError):
                receipt.verify(self.package, self.env | {field: value})

    def test_replacing_rpm_and_its_checksum_is_not_enough(self):
        self.record("x86_64")
        rpm = "rex-ox-1.2.3-1.x86_64.rpm"
        self.asset(rpm, f"{rpm}.sha256", b"different rpm")
        with self.assertRaisesRegex(ValueError, "qualified file set"):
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

    def test_missing_deb_and_test_only_upgrade_package_cannot_be_uploaded(self):
        self.stage("x86_64")
        deb = self.package / "rex-ox_1.2.3-1_amd64.deb"
        content = deb.read_bytes()
        deb.unlink()
        with self.assertRaisesRegex(ValueError, "file set"):
            receipt.record(self.package, self.env)
        deb.write_bytes(content)
        (self.package / "rex-ox_1.0.0-1_amd64.deb").write_bytes(b"upgrade test input")
        with self.assertRaisesRegex(ValueError, "file set"):
            receipt.record(self.package, self.env)
        self.assertFalse(Path(self.env["GITHUB_OUTPUT"]).exists())

    def test_debian_qualification_record_is_required_and_bound_to_receipt(self):
        self.record("x86_64")
        evidence = self.package / receipt.DEB_QUALIFICATION
        evidence.unlink()
        with self.assertRaisesRegex(ValueError, "file set"):
            receipt.verify(self.package, self.env)
        evidence.write_text('{"purpose":"different qualification"}\n')
        with self.assertRaisesRegex(ValueError, "qualified file set"):
            receipt.verify(self.package, self.env)
        evidence.write_bytes(b" " * (receipt.DEB_QUALIFICATION_LIMIT + 1))
        with self.assertRaisesRegex(ValueError, "Debian qualification record is too large"):
            receipt.verify(self.package, self.env)

    def test_receipt_is_bounded_even_with_matching_supplied_digest(self):
        self.record("aarch64")
        path = self.package / receipt.RECEIPT
        path.write_bytes(path.read_bytes() + b" " * receipt.RECEIPT_LIMIT)
        self.env["RECEIPT_SHA"] = receipt.sha256(path)
        with self.assertRaisesRegex(ValueError, "too large"):
            receipt.verify(self.package, self.env)

    def test_rehearsal_receipt_uses_a_separate_namespace(self):
        self.env |= {"MODE": "rehearse", "TAG": "rehearsal-linux-234", "GITHUB_REF": "refs/tags/rehearsal-linux-234"}
        data = self.record("aarch64")
        self.assertEqual(data["tag"], "rehearsal-linux-234")
        self.assertEqual(receipt.verify(self.package, self.env), data)


class HostedBuildTests(ScratchTest):
    def test_wrong_arch_stops_before_build_setup(self):
        self.stub("uname", 'printf "x86_64\\n"\n')
        self.env |= {"ARCH": "aarch64", "VERSION": "1.2.3", "RUNNER_TEMP": str(self.temp)}
        result = self.invoke("build-hosted.sh", "check", success=False)
        self.assertIn("needs a native aarch64 runner", result.stderr)
        self.assertFalse((self.temp / "rex-ox-candidate").exists())

    def test_debian_handoff_requires_four_rows_and_regression_for_this_deb_and_attempt(self):
        scripts = self.cwd / "scripts"
        scripts.mkdir()
        (scripts / "wrap-linux-deb-candidate.py").write_text('''import hashlib
from pathlib import Path
import sys

(_, source, _, sha, _, digest, _, floor, version, archive, output) = sys.argv[1:]
assert Path(source) == Path.cwd() and sha == 'a' * 40 and floor == '2.39'
assert version == '1.2.3' and hashlib.sha256(Path(archive).read_bytes()).hexdigest() == digest
(Path(output) / f'rex-ox_{version}-1_amd64.deb').write_bytes(b'wrapped candidate')
''')
        qualify = scripts / "qualify-linux-deb.sh"
        qualify.write_text('''#!/usr/bin/env python3
import hashlib
import json
import os
from pathlib import Path
import sys

packages, tag, old_sha, version, sha, fixtures, evidence = sys.argv[1:]
packages = Path(packages)
assert tag == 'v1.0.0' and (packages / 'rex-ox_1.0.0-1_amd64.deb').is_file()
assert Path(fixtures).is_dir()
digests = {
    'deb_sha256': hashlib.sha256((packages / f'rex-ox_{version}-1_amd64.deb').read_bytes()).hexdigest(),
    'tar_sha256': hashlib.sha256((packages / f'rex-ox-{version}-linux-x86_64.tar.gz').read_bytes()).hexdigest(),
}
case = os.environ['QUALIFICATION_CASE']
if case == 'wrong-deb':
    digests['deb_sha256'] = 'b' * 64
rows = [dict(digests, suite=suite, release=release, mode=mode, status='pass')
        for suite, release in (('debian', '13'), ('ubuntu', '24.04')) for mode in ('fresh', 'upgrade')]
if case == 'missing-row':
    rows.pop()
record = dict(commit=sha, execution='native', platform='linux/amd64', github_run_id=145,
              github_run_attempt=1 if case == 'wrong-attempt' else 2, candidate=digests, rows=rows,
              baseline=dict(tag=tag, commit=old_sha), regression=dict(status='failure' if case == 'regression' else 'pass'))
(Path(evidence) / 'qualification.json').write_text(json.dumps(record))
''')
        qualify.chmod(0o755)
        for case in ("pass", "wrong-deb", "wrong-attempt", "missing-row", "regression"):
            with self.subTest(case=case):
                runner = self.temp / case
                run = runner / "rex-ox-candidate"
                work, handoff = run / "work", run / "handoff"
                handoff.mkdir(parents=True)
                packages = work / "debian"
                packages.mkdir(parents=True)
                (packages / "rex-ox_1.0.0-1_amd64.deb").write_bytes(b"upgrade baseline")
                (work / "fixtures").mkdir()
                (work / "build.log.floor").write_text("2.39\n")
                tar = handoff / "rex-ox-1.2.3-linux-x86_64.tar.gz"
                tar.write_bytes(b"tested tarball")
                sums = handoff / "SHA256SUMS"
                sums.write_text(f"{receipt.sha256(tar)}  {tar.name}\n")
                self.env |= {"ARCH": "x86_64", "VERSION": "1.2.3", "RUNNER_TEMP": str(runner),
                             "PACKAGE_SHA": "a" * 40, "GITHUB_RUN_ID": "145", "GITHUB_RUN_ATTEMPT": "2",
                             "QUALIFICATION_CASE": case}
                result = self.invoke("build-hosted.sh", "deb", success=case == "pass")
                evidence = work / "debian-evidence" / "qualification.json"
                self.assertTrue(evidence.is_file())
                files = {path.name for path in handoff.iterdir()}
                expected = {tar.name, sums.name}
                if case == "pass":
                    deb = handoff / "rex-ox_1.2.3-1_amd64.deb"
                    expected |= {deb.name, f"{deb.name}.sha256", evidence.name}
                    self.assertEqual((handoff / evidence.name).read_bytes(), evidence.read_bytes())
                    self.assertEqual(deb.read_bytes(), b"wrapped candidate")
                else:
                    self.assertIn("Expected all four Ubuntu 24.04 and Debian 13 qualification rows", result.stderr)
                self.assertEqual(files, expected)


class TagCITests(ScratchTest):
    sha = "a" * 40
    tag = "v1.2.3"
    repo = {"full_name": "zzwong/rex-ox"}
    ci_run = dict(id=123, run_number=10, run_attempt=2, head_sha=sha, head_branch=tag, event="push",
                  status="completed", conclusion="success", path=".github/workflows/ci.yml",
                  repository=repo, head_repository=repo)

    @staticmethod
    def pages(key, *pages):
        count = sum(map(len, pages))
        return json.dumps([{"total_count": count, key: page} for page in pages])

    def setUp(self):
        super().setUp()
        self.jobs = [dict(name=name, run_id=123, run_attempt=2, head_sha=self.sha, status="completed",
                          conclusion="success") for name in ("checks", "dependencies")]
        self.env |= {"GH_TOKEN": "fixture", "CI_SHA": self.sha, "CI_CURRENT": json.dumps(self.ci_run),
                     "CI_LIST": self.pages("workflow_runs", [self.ci_run]), "CI_AGAIN": "",
                     "CI_JOBS": self.pages("jobs", self.jobs)}
        self.stub("gh", '''
[[ $GH_TOKEN == fixture && $1 == api && $2 == --hostname && $3 == github.com && $4 == --method && $5 == GET ]]
shift 5
case ${*: -1} in
    'repos/zzwong/rex-ox/actions/workflows/ci.yml/runs?per_page=100&event=push&head_sha='"$CI_SHA")
        [[ $1 == --paginate && $2 == --slurp && $# == 3 ]]
        if [[ -e "$HOME/ci-listed" ]]; then
            printf '%s\\n' "${CI_AGAIN:-$CI_LIST}"
        else
            touch "$HOME/ci-listed"
            printf '%s\\n' "$CI_LIST"
        fi
        exit "${CI_LIST_STATUS:-0}" ;;
    'repos/zzwong/rex-ox/actions/runs/123/attempts/2/jobs?per_page=100')
        [[ $1 == --paginate && $2 == --slurp && $# == 3 ]]
        printf '%s\\n' "$CI_JOBS"
        exit "${CI_JOBS_STATUS:-0}" ;;
    'repos/zzwong/rex-ox/actions/runs/123')
        [[ $# == 1 ]]
        printf '%s\\n' "$CI_CURRENT"
        exit "${CI_CURRENT_STATUS:-0}" ;;
    *) exit 98 ;;
esac
''')

    def check_ci(self, tag=None, sha=None, *, admitted=(), success=True):
        (self.temp / "ci-listed").unlink(missing_ok=True)
        return self.invoke("require-tag-ci.sh", tag or self.tag, sha or self.sha, *admitted, success=success)

    def test_pins_latest_run_and_current_attempt_across_pages(self):
        older = self.ci_run | {"run_number": 9, "id": 122, "run_attempt": 5}
        self.env["CI_LIST"] = self.pages("workflow_runs", [older], [self.ci_run])
        self.env["CI_JOBS"] = self.pages("jobs", self.jobs[:1], self.jobs[1:])
        self.check_ci()
        self.assertEqual(Path(self.env["GITHUB_OUTPUT"]).read_text(), "ci_run=123\nci_attempt=2\n")
        self.assertIn("/actions/runs/123/attempts/2", Path(self.env["GITHUB_STEP_SUMMARY"]).read_text())

    def test_accepts_qualified_rehearsal_workflow_path(self):
        tag = "rehearsal-linux-007"
        run = self.ci_run | {"head_branch": tag, "path": f"zzwong/rex-ox/.github/workflows/ci.yml@refs/tags/{tag}"}
        self.env |= {"CI_LIST": self.pages("workflow_runs", [run]), "CI_CURRENT": json.dumps(run)}
        self.check_ci(tag=tag)

    def test_attempt_jobs_can_omit_attempt_field_on_attempt_scoped_endpoint(self):
        for job in self.jobs:
            del job["run_attempt"]
        self.env["CI_JOBS"] = self.pages("jobs", self.jobs)
        self.check_ci()

    def test_requires_exact_repo_push_workflow_ref_and_commit(self):
        for update in ({"head_sha": "b" * 40}, {"head_branch": "main"}, {"head_branch": "refs/heads/v1.2.3"},
                       {"event": "pull_request"}, {"event": "workflow_dispatch"}, {"event": "schedule"},
                       {"path": ".github/workflows/other.yml"}, {"path": ".github/workflows/ci.yml@refs/heads/v1.2.3"},
                       {"path": ".github/workflows/ci.yml@v1.2.4"}, {"repository": {"full_name": "example/other"}},
                       {"head_repository": {"full_name": "example/other"}}):
            with self.subTest(update=update):
                self.env["CI_LIST"] = self.pages("workflow_runs", [self.ci_run | update])
                self.assertIn("latest CI push run", self.check_ci(success=False).stderr)

    def test_does_not_fall_back_to_older_success(self):
        for update in ({"status": "in_progress", "conclusion": None}, {"conclusion": "failure"},
                       {"conclusion": "skipped"}, {"run_attempt": None}):
            with self.subTest(update=update):
                newer = self.ci_run | {"id": 124, "run_number": 11, "run_attempt": 3} | update
                self.env["CI_LIST"] = self.pages("workflow_runs", [newer, self.ci_run])
                self.assertIn("latest CI push run", self.check_ci(success=False).stderr)

    def test_requires_both_successful_jobs_from_that_attempt(self):
        for job in ({"status": "queued", "conclusion": None}, {"conclusion": "failure"}, {"conclusion": "skipped"},
                    {"run_attempt": 3}, {"run_attempt": None}, {"run_id": 124}, {"head_sha": "b" * 40}):
            with self.subTest(job=job):
                self.env["CI_JOBS"] = self.pages("jobs", [self.jobs[0], self.jobs[1] | job])
                self.assertIn("pass both checks and dependencies", self.check_ci(success=False).stderr)
        for jobs in (self.jobs[:1], self.jobs + self.jobs[:1]):
            self.env["CI_JOBS"] = self.pages("jobs", jobs)
            self.assertIn("pass both checks and dependencies", self.check_ci(success=False).stderr)

    def test_refuses_a_successful_job_carried_over_from_an_earlier_attempt(self):
        self.env["CI_JOBS"] = self.pages("jobs", [self.jobs[0], self.jobs[1] | {"run_attempt": 1}])
        result = self.check_ci(success=False)
        self.assertIn("A success carried over from an earlier attempt does not count.", result.stderr)

    def test_reconfirms_latest_run_and_attempt_before_emitting(self):
        for update in ({"run_attempt": 3}, {"run_attempt": 3, "status": "queued", "conclusion": None},
                       {"id": 122}, {"head_sha": "b" * 40}):
            with self.subTest(current=update):
                self.env["CI_CURRENT"] = json.dumps(self.ci_run | update)
                self.assertIn("changed", self.check_ci(success=False).stderr)
        self.env["CI_CURRENT"] = json.dumps(self.ci_run)
        for update in ({"run_attempt": 3}, {"id": 124, "run_number": 11}):
            with self.subTest(latest=update):
                self.env["CI_AGAIN"] = self.pages("workflow_runs", [self.ci_run | update])
                self.assertIn("latest CI run or attempt changed", self.check_ci(success=False).stderr)

    def test_recheck_never_substitutes_another_successful_run_or_attempt(self):
        for admitted in (("123", "1"), ("122", "2"), ("123", "")):
            with self.subTest(admitted=admitted):
                self.check_ci(admitted=admitted, success=False)
        self.check_ci(admitted=("123", "2"))

    def test_rejects_incomplete_malformed_and_failed_api_responses(self):
        valid = self.env["CI_LIST"]
        for response in ("not JSON", "[]", valid + valid, valid.replace('"total_count": 1', '"total_count": 2')):
            self.env["CI_LIST"] = response
            self.check_ci(success=False)
        self.env["CI_LIST"] = valid
        for query in ("CI_LIST_STATUS", "CI_JOBS_STATUS", "CI_CURRENT_STATUS"):
            self.env[query] = "1"
            self.check_ci(success=False)
            del self.env[query]

    def test_rejects_invalid_arguments_and_missing_step_token(self):
        for tag, sha in (("refs/tags/v1.2.3", self.sha), ("main", self.sha), ("v1.0.0", self.sha),
                         ("v1.2.03", self.sha), ("v1.2.3", self.sha[:12])):
            self.check_ci(tag, sha, success=False)
        self.env["GH_TOKEN"] = ""
        self.assertIn("Actions read token", self.check_ci(success=False).stderr)


if __name__ == "__main__":
    unittest.main()
