#!/usr/bin/env python3
"""Exercise release admission, package qualification and immutable receipts offline."""

from contextlib import chdir, nullcontext, redirect_stdout, suppress
import hashlib
import importlib.util
from io import BytesIO, StringIO
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
import tomllib
import unittest
from zipfile import ZipFile, ZipInfo
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SCRIPTS = ROOT / "scripts/release"
sys.path.insert(0, str(SCRIPTS.parent))
from release_manifest import deb_manifest_name, encode_deb_manifest, encode_manifest, manifest_name

BASELINE_FILE = Path("scripts/release/deb-baseline-v2.json")
DEB_ARCHES = {"x86_64": "amd64", "aarch64": "arm64"}
# Keep the fixed 1.2.3 handoffs and source tags newer than their fixture baseline.
SYNTHETIC_BASELINE = {
    "tag": "v1.2.2",
    "commit": "c" * 40,
    "amd64": dict(deb="rex-ox_1.2.2-1_amd64.deb", deb_sha256="0" * 64,
                  tar="rex-ox-1.2.2-linux-x86_64.tar.gz", tar_sha256="1" * 64),
    "arm64": dict(deb="rex-ox_1.2.2-1_arm64.deb", deb_sha256="2" * 64,
                  tar="rex-ox-1.2.2-linux-aarch64.tar.gz", tar_sha256="3" * 64),
}
SYNTHETIC_BASELINE_JSON = json.dumps(SYNTHETIC_BASELINE)
ARM_DEB_MANIFEST = "rex-ox-1.2.3-linux-arm64.deb-manifest-v1.json"
RELEASE_ATTACHMENTS = 20

spec = importlib.util.spec_from_file_location("receipt", SCRIPTS / "package-receipt.py")
receipt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(receipt)
import package_checks as checks


def baseline_pins(arch, *, baseline=SYNTHETIC_BASELINE):
    return {"tag": baseline["tag"], "commit": baseline["commit"]} | baseline[arch]


def upgrade_baseline(arch):
    pins = baseline_pins(arch)
    return pins | dict(version=pins["tag"][1:], provenance="published signed release")


def stage_baseline_scripts(root):
    # Isolated CLI processes resolve the pin next to the script, not via the test's patch.
    shutil.copytree(SCRIPTS.parent, root / "scripts", ignore=shutil.ignore_patterns("__pycache__"))
    pin_file = root / BASELINE_FILE
    pin_file.write_text(SYNTHETIC_BASELINE_JSON)
    return pin_file.parent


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


class ApprovalFixture(ScratchTest):
    changelog = "# Changelog\n\n## [1.2.3]\n\n### Added\n\n- Show the fixture release.\n"

    def setUp(self):
        super().setUp()
        self.repo = self.temp / "origin"
        self.repo.mkdir()
        self.real_git = shutil.which("git")
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Release Fixture")
        self.git("config", "user.email", "release@example.invalid")
        (self.repo / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3"\n')
        (self.repo / BASELINE_FILE.parent).mkdir(parents=True)
        (self.repo / BASELINE_FILE).write_text(SYNTHETIC_BASELINE_JSON)
        self.git("add", "Cargo.toml", str(BASELINE_FILE))
        (self.repo / "CHANGELOG.md").write_text(self.changelog, encoding="utf-8")
        self.git("add", "CHANGELOG.md")
        self.git("commit", "-qm", "approved source")
        self.approved = self.git("rev-parse", "HEAD")
        self.git("tag", "-am", "release", "v1.2.3")
        self.git("tag", "v1.2.4")
        self.git("tag", "v1.2.4-rc.1")
        self.git("tag", "v1.2.3-rc.7")
        (self.repo / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3\\n"\n')
        self.git("commit", "-qam", "invalid workspace version")
        self.later = self.git("rev-parse", "HEAD")
        self.git("tag", "v1.2.3-rc.9")
        self.git("checkout", "-qb", "outside-main")
        self.git("commit", "-qm", "outside main", "--allow-empty")
        self.outside = self.git("rev-parse", "HEAD")
        self.git("tag", "v1.2.3-rc.8")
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

    def dispatch(self, tag="v1.2.3", sha=None, *, success=True, **overrides):
        sha = sha or self.approved
        ref = f"refs/tags/{tag}"
        self.env |= {"GITHUB_SERVER_URL": "https://github.com", "GITHUB_REPOSITORY": "zzwong/rex-ox",
                     "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF_PROTECTED": "true",
                     "GITHUB_REF": ref, "GITHUB_WORKFLOW_REF": f"zzwong/rex-ox/.github/workflows/release-linux.yml@{ref}",
                     "GITHUB_SHA": sha, "GITHUB_WORKFLOW_SHA": sha} | overrides
        return self.invoke("approved-source.sh", sha, success=success)


class ApprovalTests(ApprovalFixture):
    def test_annotated_and_lightweight_tags_read_version_from_commit(self):
        (self.cwd / "Cargo.toml").write_text("not the committed manifest\n")
        (self.cwd / "CHANGELOG.md").write_text("not the committed changelog\n")
        (self.cwd / BASELINE_FILE).write_text("not the committed baseline pins\n")
        output = Path(self.env["GITHUB_OUTPUT"])
        for tag, prerelease in (("v1.2.3", "false"), ("v1.2.3-rc.7", "true")):
            with self.subTest(tag=tag):
                self.dispatch(tag)
                self.assertEqual(output.read_text(), f"tag={tag}\nversion=1.2.3\nprerelease={prerelease}\nsha={self.approved}\n")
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

    def test_ref_version_and_sha_validation(self):
        cases = (("v1.2.3", self.approved[:12], "full lowercase"), ("v1.2.3", "A" * 40, "full lowercase"),
                 ("v1.2.4", self.approved, "version does not match"),
                 ("v1.2.4-rc.1", self.approved, "version does not match"), ("v9.9.9", self.approved, "live tag"))
        cases += tuple((tag, self.approved, "canonical version tag") for tag in (
            "v1.0.0", "v1.0.0-rc.1", "v01.2.3", "v1.2.3-rc.0", "v1.2.3-rc.01", "v1.2.3-rc.1000", "v1.2.3-rc1", "v1.2.3-beta.1",
            "rehearsal-linux-007"))
        for tag, sha, message in cases:
            with self.subTest(tag=tag, sha=sha):
                self.assertIn(message, self.dispatch(tag, sha, success=False).stderr)

    def test_workflow_checkout_and_live_tag_are_independently_pinned(self):
        self.assertIn("selected commit with full history", self.dispatch(sha=self.later, success=False).stderr)
        self.git("checkout", "-qb", "attached", root=self.cwd)
        self.assertIn("detached HEAD", self.dispatch(success=False).stderr)
        self.git("checkout", "-q", "--detach", root=self.cwd)
        self.git("tag", "-f", "v1.2.3", self.later)
        self.assertIn("live tag", self.dispatch(success=False).stderr)

    def test_main_ancestry_and_manifest_are_checked_at_the_pinned_commit(self):
        self.git("checkout", "-q", "--detach", self.outside, root=self.cwd)
        result = self.dispatch("v1.2.3-rc.8", self.outside, success=False)
        self.assertIn("on current main", result.stderr)
        self.git("checkout", "-q", "--detach", self.later, root=self.cwd)
        result = self.dispatch("v1.2.3-rc.9", self.later, success=False)
        self.assertIn("no canonical workspace version", result.stderr)

    def test_refuses_a_candidate_at_the_baseline_version(self):
        self.git("switch", "-q", "main")
        version = baseline_pins("amd64")["tag"][1:]
        (self.repo / "Cargo.toml").write_text(f'[workspace.package]\nversion = "{version}"\n')
        self.git("commit", "-qam", "equal to baseline")
        equal = self.git("rev-parse", "HEAD")
        self.git("tag", f"v{version}-rc.10")
        self.git("fetch", "-q", "origin", "main", f"refs/tags/v{version}-rc.10", root=self.cwd)
        self.git("checkout", "-q", "--detach", equal, root=self.cwd)
        self.env["BRANCH_RESPONSE"] = json.dumps(self.branch | {"commit": {"sha": equal}})
        result = self.dispatch(f"v{version}-rc.10", equal, success=False)
        self.assertIn("must sort after the pinned Debian upgrade baseline", result.stderr)

    def test_rejects_invalid_committed_arm64_pins_even_with_valid_worktree_pins(self):
        self.git("switch", "-q", "main")
        (self.repo / "Cargo.toml").write_text('[workspace.package]\nversion = "1.2.3"\n')
        path = self.repo / BASELINE_FILE
        pins = json.loads(path.read_bytes())
        pins["arm64"]["deb"] = pins["amd64"]["deb"]
        path.write_text(json.dumps(pins))
        self.git("commit", "-qam", "wrong architecture in baseline pins")
        invalid = self.git("rev-parse", "HEAD")
        self.git("tag", "v1.2.3-rc.10")
        self.git("fetch", "-q", "origin", "main", "refs/tags/v1.2.3-rc.10", root=self.cwd)
        self.git("checkout", "-q", "--detach", invalid, root=self.cwd)
        (self.cwd / BASELINE_FILE).write_text(SYNTHETIC_BASELINE_JSON)
        self.env["BRANCH_RESPONSE"] = json.dumps(self.branch | {"commit": {"sha": invalid}})
        result = self.dispatch("v1.2.3-rc.10", invalid, success=False)
        self.assertIn("selected commit has no valid Debian upgrade baseline pins", result.stderr)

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
        self.git("-c", "advice.detachedHead=false", "clone", "-q", "--depth=1", "--branch=v1.2.3-rc.7",
                 self.repo.as_uri(), str(self.cwd))
        self.assertIn("full history", self.dispatch("v1.2.3-rc.7", success=False).stderr)


class ApprovalMissingChangesTests(ApprovalFixture):
    changelog = "# Changelog\n\n## [Unreleased]\n\n- Show the fixture release.\n"

    def test_missing_version_section_stops_release_and_candidate(self):
        (self.cwd / "CHANGELOG.md").write_text(ApprovalFixture.changelog, encoding="utf-8")
        for tag in ("v1.2.3", "v1.2.3-rc.7"):
            with self.subTest(tag=tag):
                result = self.dispatch(tag, success=False)
                self.assertIn("CHANGELOG.md must contain exactly one section for 1.2.3", result.stderr)


def write_deb_qualification(directory, env, arch):
    """Stage the hosted producer's qualification shape for synthetic packages."""
    version, commit = env["VERSION"], env["PACKAGE_SHA"]
    deb_arch = DEB_ARCHES[arch]
    baseline = upgrade_baseline(deb_arch)
    candidate = dict(version=version, commit=commit, deb=f"rex-ox_{version}-1_{deb_arch}.deb",
                     tar=f"rex-ox-{version}-linux-{arch}.tar.gz")
    shas = {f"{kind}_sha256": receipt.sha256(directory / candidate[kind]) for kind in ("deb", "tar")}
    candidate.update(shas)
    rex, revision, archive_sha, elf_sha = subprocess.check_output(
        ["bash", SCRIPTS.parent / "fetch-linux-smoke-fixture.sh", "--pins", deb_arch], env=env, text=True
    ).strip().split("\t")
    fixture = dict(rex_server_version=rex, expected_api_revision=int(revision), archive_sha256=archive_sha,
                   elf_sha256=elf_sha, lab_grid_sha256=hashlib.sha256(b"Synthetic grid").hexdigest())
    rows = []
    guests = receipt.ARM_DEB_GUESTS if arch == "aarch64" else receipt.DEB_GUESTS
    for (suite, (release, image)), index_digit in zip(guests.items(), "45", strict=True):
        pool = index_digit * 64
        context = dict(suite=suite, release=release, image=image, image_digest=image.split("@")[1],
                       pool_index_sha256=pool, rex_sha256=fixture["elf_sha256"], status="pass")
        if suite == "ubuntu":
            regression = context | {"evidence_sha256": {"ubuntu-regression.log": "6" * 64}}
        for mode in ("fresh", "upgrade"):
            label = f"{suite}-{mode}"
            names = receipt.DEB_EVIDENCE + receipt.DEB_MODE_EVIDENCE[mode]
            evidence = {f"{label}/{name}": "7" * 64 for name in names} | {f"{label}.log": "8" * 64}
            inputs = ""
            if mode == "upgrade":
                inputs += (f'{baseline["deb_sha256"]}  /packages/{baseline["deb"]}\n'
                           f'{baseline["tar_sha256"]}  /packages/{baseline["tar"]}\n')
            inputs += (f'{candidate["deb_sha256"]}  /packages/{candidate["deb"]}\n'
                       f'{candidate["tar_sha256"]}  /packages/{candidate["tar"]}\n'
                       f'{fixture["elf_sha256"]}  /fixtures/rex\n'
                       f'{fixture["lab_grid_sha256"]}  /fixtures/lab_grid\n{pool}  /pool/Packages\n')
            evidence[f"{label}/inputs.sha256"] = hashlib.sha256(inputs.encode("ascii")).hexdigest()
            row = context | shas | dict(mode=mode, lab_grid_sha256=fixture["lab_grid_sha256"], evidence_sha256=evidence)
            if mode == "upgrade":
                row["baseline_commit"] = baseline["commit"]
            rows.append(row)
    data = dict(schema=1, purpose="debian-package-qualification", platform=f"linux/{deb_arch}", host_arch=arch,
                execution="native", tag=f"v{version}", version=version, commit=commit,
                github_run_id=int(env["GITHUB_RUN_ID"]), github_run_attempt=int(env["GITHUB_RUN_ATTEMPT"]),
                baseline=baseline, candidate=candidate, fixture=fixture, rows=rows, regression=regression)
    (directory / receipt.DEB_QUALIFICATION).write_text(json.dumps(data, indent=2) + "\n")
    return data


class HandoffTest(ScratchTest):
    def setUp(self):
        import deb_baseline

        super().setUp()
        pin_file = self.temp / "baseline.json"
        pin_file.write_text(SYNTHETIC_BASELINE_JSON)
        self.enterContext(patch.object(deb_baseline, "PIN_FILE", pin_file))
        self.env |= {"PACKAGE_SHA": "a" * 40, "GITHUB_SHA": "a" * 40, "GITHUB_WORKFLOW_SHA": "a" * 40,
                     "GITHUB_RUN_ID": "145", "GITHUB_RUN_ATTEMPT": "2", "VERSION": "1.2.3", "GLIBC": "2.39",
                     "CI_RUN": "123", "CI_ATTEMPT": "4", "TAG": "v1.2.3",
                     "GITHUB_REF": "refs/tags/v1.2.3"}

    @staticmethod
    def asset(directory, name, manifest, data):
        (directory / name).write_bytes(data)
        (directory / manifest).write_text(f"{hashlib.sha256(data).hexdigest()}  {name}\n")

    def stage_handoff(self, directory, arch):
        tar = f"rex-ox-1.2.3-linux-{arch}.tar.gz"
        sums = "SHA256SUMS" if arch == "x86_64" else "SHA256SUMS-aarch64"
        self.asset(directory, tar, sums, f"Synthetic {tar}\n".encode())
        deb_arch = DEB_ARCHES[arch]
        for name in (f"rex-ox-1.2.3-1.{arch}.rpm", f"rex-ox_1.2.3-1_{deb_arch}.deb"):
            self.asset(directory, name, f"{name}.sha256", f"Synthetic {name}\n".encode())
        write_deb_qualification(directory, self.env, arch)
        files = {file.name: receipt.sha256(file) for file in directory.iterdir()}
        self.env["QUALIFIED_SHA"] = receipt.qualification_digest(self.env | {"ARCH": arch}, files)


class PackageCheckTests(HandoffTest):
    def stage(self, arch):
        self.env.update(ARCH=arch, INPUT_ID="4242")
        root = self.temp / arch
        directory = root / "handoff"
        directory.mkdir(parents=True)
        self.stage_handoff(directory, arch)
        record = directory / receipt.DEB_QUALIFICATION
        evidence = json.loads(record.read_bytes())
        record.unlink()
        (directory / "lab_grid").write_bytes(b"Synthetic grid")
        output = StringIO()
        checks.run("stage", root, self.env, output)
        self.env["EXPECTED_INPUTS"] = output.getvalue().split("inputs=")[1].strip()
        archive = root / "download/files.zip"
        archive.parent.mkdir()
        with ZipFile(archive, "x") as stream:
            for path in directory.iterdir():
                self.assertIn(str(path), output.getvalue().splitlines())
                stream.write(path, path.name)
                path.unlink()
        self.env["INPUT_DIGEST"] = receipt.sha256(archive)
        reports = root / "work/debian-evidence"
        reports.mkdir(parents=True)
        for suite in checks.SUITES:
            output = StringIO()
            checks.run("restore", root, self.env, output)
            self.assertEqual(output.getvalue(), f'inputs={self.env["EXPECTED_INPUTS"]}\n')
            if suite in receipt.DEB_GUESTS:
                rows = [row for row in evidence["rows"] if row["suite"] == suite]
                regression = evidence["regression"] if suite == "ubuntu" else None
                (reports / f"{suite}.json").write_text(json.dumps(evidence | dict(rows=rows, regression=regression)))
            output = StringIO()
            checks.run("result", root, self.env | {"SUITE": suite}, output)
            self.env[f"{suite.upper()}_RESULT"] = output.getvalue().removeprefix("result=").strip()
            for path in directory.iterdir():
                path.unlink()
        return root

    def test_both_native_archives_reconstruct_the_qualified_files_without_the_helper(self):
        for arch in DEB_ARCHES:
            root = self.stage(arch)
            output = StringIO()
            checks.run("combine", root, self.env, output)
            self.assertFalse((root / "handoff/lab_grid").exists())
            digest = output.getvalue().removeprefix("qualified-sha=").strip()
            receipt.record(root / "handoff", self.env | {"QUALIFIED_SHA": digest})

    def test_wrong_status_producer_attempt_or_inputs_cannot_qualify(self):
        root = self.stage("x86_64")
        for suite in checks.SUITES:
            key = f"{suite.upper()}_RESULT"
            raw = self.env[key]
            for bad in ("", self.env["TAR_RESULT" if suite != "tar" else "RPM_RESULT"],
                        *(raw.replace('"pass"', json.dumps(status)) for status in ("failed", "skipped", "cancelled")),
                        raw.replace('"4242"', '"4040"'), raw.replace(self.env["EXPECTED_INPUTS"], "f" * 64)):
                with self.subTest(suite=suite), self.assertRaises(ValueError):
                    checks.merge_results(self.env | {key: bad}, self.env["EXPECTED_INPUTS"], hashlib.sha256(b"Synthetic grid").hexdigest())
        for change in ({"GITHUB_RUN_ATTEMPT": "3"}, {"GITHUB_RUN_ID": "300"}, {"INPUT_DIGEST": "b" * 64}):
            with self.subTest(change=change), self.assertRaises(ValueError):
                checks.run("combine", root, self.env | change, StringIO())
            for path in (root / "handoff").glob("*"):
                path.unlink()
            (root / "handoff").mkdir(exist_ok=True)
        checks.run("restore", root, self.env, StringIO())
        rpm = next((root / "handoff").glob("*.rpm"))
        self.asset(rpm.parent, rpm.name, rpm.name + ".sha256", b"different RPM")
        with self.assertRaisesRegex(ValueError, "inputs or build attempt"):
            checks.run("result", root, self.env | {"SUITE": "rpm"}, StringIO())

    def test_wait_requires_current_successful_builder_and_unique_matching_archive(self):
        source = receipt.build_identity(self.env | {"ARCH": "aarch64"})
        builder = dict(name="build-aarch64", status="completed", conclusion="success", run_id=145,
                       run_attempt=2, head_sha=source["commit"])
        archive = dict(name=checks.artifact_name(source), id=123, digest="sha256:" + "b" * 64, expired=False,
                       workflow_run=dict(id=145, head_sha=source["commit"]))

        def wait(job, artifacts):
            pages = [dict(total_count=1, jobs=[job]), dict(total_count=len(artifacts), artifacts=artifacts)]
            with patch.object(checks, "api_get", side_effect=pages):
                output = StringIO()
                checks.wait_for_build(self.env, source, output)
                return output.getvalue()

        self.assertEqual(wait(builder, [archive]), "id=123\ndigest=" + "b" * 64 + "\n")
        for change in ({"conclusion": "failure"}, {"conclusion": "skipped"}, {"run_attempt": 1}, {"run_id": 4}):
            with self.assertRaises(ValueError):
                wait(builder | change, [archive])
        for artifacts in ([], [archive, archive], [archive | {"expired": True}], [archive | {"digest": ""}],
                          [archive | {"name": "old"}], [archive | {"workflow_run": {"id": 7}}]):
            with self.assertRaises(ValueError):
                wait(builder, artifacts)


class ReceiptTests(HandoffTest):
    def setUp(self):
        super().setUp()
        self.package = self.temp / "package"
        self.package.mkdir()

    def stage(self, arch):
        self.env["ARCH"] = arch
        self.stage_handoff(self.package, arch)

    def record(self, arch):
        self.stage(arch)
        data = receipt.record(self.package, self.env)
        outputs = Path(self.env["GITHUB_OUTPUT"]).read_text().splitlines()
        self.env["RECEIPT_SHA"] = outputs[0].removeprefix("receipt-sha=")
        self.assertEqual(self.env["RECEIPT_SHA"], receipt.sha256(self.package / receipt.RECEIPT))
        self.assertEqual(outputs[1:4], ["build-attempt=2", f'glibc={self.env["GLIBC"]}', "files<<RELEASE_FILES"])
        self.assertEqual(outputs[4:-1], [str(path) for path in sorted(self.package.iterdir())])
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
                checks = ["fedora-44-rpm", "ubuntu-24.04-tar-r31", "ubuntu-24.04-deb-fresh",
                          "debian-13-deb-fresh", "ubuntu-24.04-deb-regression", "ubuntu-24.04-deb-upgrade",
                          "debian-13-deb-upgrade"]
                if arch == "aarch64":
                    checks.append("ubuntu-24.04-tar-r20")
                self.assertEqual(sorted(result["qualification"]), sorted(checks))
                self.assertEqual(result["files"], {path.name: receipt.sha256(path) for path in self.package.iterdir()
                                                    if path.name != receipt.RECEIPT})
                self.assertEqual(list(result["files"]), sorted(result["files"]))
                for file in self.package.iterdir():
                    file.unlink()
                Path(self.env["GITHUB_OUTPUT"]).unlink()

    def test_branch_qualification_checks_guest_evidence_without_writing_a_receipt(self):
        self.stage("aarch64")
        scripts = stage_baseline_scripts(self.temp)
        command = [sys.executable, "-I", "-B", scripts / "package-receipt.py", "check-qualification", self.package]
        env = {key: self.env[key] for key in ("ARCH", "VERSION", "PACKAGE_SHA", "GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT",
                                              "GITHUB_OUTPUT")}
        result = subprocess.run(command, env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(Path(env["GITHUB_OUTPUT"]).read_text(), f'qualified-sha={self.env["QUALIFIED_SHA"]}\n')
        self.assertFalse((self.package / receipt.RECEIPT).exists())
        path = self.package / receipt.DEB_QUALIFICATION
        data = json.loads(path.read_bytes())
        fresh = next(row for row in data["rows"] if row["mode"] == "fresh")
        fresh["image"] = receipt.DEB_GUESTS[fresh["suite"]][1]
        path.write_text(json.dumps(data))
        result = subprocess.run(command, env=env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f'{fresh["suite"]}-fresh row', result.stderr)
        self.assertFalse((self.package / receipt.RECEIPT).exists())

    def test_wrong_run_attempt_or_source_does_not_verify(self):
        self.record("aarch64")
        for field, value in (("GITHUB_RUN_ID", "146"), ("GITHUB_RUN_ATTEMPT", "1"), ("GITHUB_RUN_ATTEMPT", "3"),
                             ("PACKAGE_SHA", "c" * 40), ("GITHUB_WORKFLOW_SHA", "d" * 40),
                             ("CI_RUN", "257"), ("CI_ATTEMPT", "3"), ("CI_ATTEMPT", "5"),
                             ("GITHUB_REF", "refs/tags/v1.2.4"), ("TAG", "v1.2.3-rc.1"),
                             ("VERSION", "1.2.4"), ("ARCH", "x86_64"), ("RECEIPT_SHA", "e" * 64)):
            with self.subTest(field=field), self.assertRaises(ValueError):
                receipt.verify(self.package, self.env | {field: value})

    def test_record_requires_the_checked_files_and_attempt_even_with_new_checksums(self):
        self.stage("x86_64")
        files = {file.name: receipt.sha256(file) for file in self.package.iterdir()}
        for change in ({"GITHUB_RUN_ID": "144"}, {"GITHUB_RUN_ATTEMPT": "1"}, {"ARCH": "aarch64"}):
            digest = receipt.qualification_digest(self.env | change, files)
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "completed checks"):
                receipt.record(self.package, self.env | {"QUALIFIED_SHA": digest})
        with self.assertRaisesRegex(ValueError, "completed checks"):
            receipt.record(self.package, self.env | {"QUALIFIED_SHA": ""})
        rpm = "rex-ox-1.2.3-1.x86_64.rpm"
        self.asset(self.package, rpm, f"{rpm}.sha256", b"replacement after the smoke check")
        with self.assertRaisesRegex(ValueError, "completed checks"):
            receipt.record(self.package, self.env)
        self.assertFalse((self.package / receipt.RECEIPT).exists())
        self.assertFalse(Path(self.env["GITHUB_OUTPUT"]).exists())

    def test_replacing_rpm_and_its_checksum_is_not_enough(self):
        for arch in ("x86_64", "aarch64"):
            with self.subTest(arch=arch):
                self.record(arch)
                rpm = f"rex-ox-1.2.3-1.{arch}.rpm"
                self.asset(self.package, rpm, f"{rpm}.sha256", b"different rpm")
                with self.assertRaisesRegex(ValueError, "qualified file set"):
                    receipt.verify(self.package, self.env)
                for file in self.package.iterdir():
                    file.unlink()
                Path(self.env["GITHUB_OUTPUT"]).unlink()

    def test_replacement_receipt_fails_even_with_matching_package_files(self):
        data = self.record("aarch64")
        data["glibc"] = "2.38"
        (self.package / receipt.RECEIPT).write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "does not match the build job"):
            receipt.verify(self.package, self.env)

    def test_verify_requires_glibc_from_the_producer_output(self):
        data = self.record("aarch64")
        without_glibc = self.env.copy()
        del without_glibc["GLIBC"]
        for env in (without_glibc, self.env | {"GLIBC": "invalid"}, self.env | {"GLIBC": "2.38"}):
            with self.subTest(glibc=env.get("GLIBC")), self.assertRaisesRegex(ValueError, "glibc"):
                receipt.verify(self.package, env)
        path = self.package / receipt.RECEIPT
        path.write_bytes(receipt.encode(data | {"glibc": "2.38"}))
        with self.assertRaisesRegex(ValueError, "glibc floor"):
            receipt.verify(self.package, self.env | {"RECEIPT_SHA": receipt.sha256(path)})

    def test_canonical_receipt_rejects_duplicate_keys_even_with_matching_digest(self):
        self.record("aarch64")
        path = self.package / receipt.RECEIPT
        path.write_bytes(b'{"schema":1,' + path.read_bytes()[1:])
        with self.assertRaisesRegex(ValueError, "qualified file set"):
            receipt.verify(self.package, self.env | {"RECEIPT_SHA": receipt.sha256(path)})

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
        os.link(other, sums)
        with self.assertRaisesRegex(ValueError, "without links"):
            receipt.verify(self.package, self.env)
        sums.unlink()
        sums.mkdir()
        (sums / "nested").write_bytes(contents)
        with self.assertRaisesRegex(ValueError, "regular package"):
            receipt.verify(self.package, self.env)
        (sums / "nested").unlink()
        sums.rmdir()
        os.mkfifo(sums)
        with self.assertRaisesRegex(ValueError, "regular package"):
            receipt.verify(self.package, self.env)
        sums.unlink()
        sums.write_bytes(contents)
        extra = self.package / "extra.txt"
        extra.touch()
        with self.assertRaisesRegex(ValueError, "file set"):
            receipt.verify(self.package, self.env)
        extra.unlink()
        alias = self.temp / "alias"
        alias.symlink_to(self.temp, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "directories must not be symlinks"):
            receipt.verify(alias / self.package.name, self.env)

    def test_missing_deb_and_test_only_upgrade_package_cannot_be_uploaded(self):
        self.stage("x86_64")
        deb = self.package / "rex-ox_1.2.3-1_amd64.deb"
        content = deb.read_bytes()
        deb.unlink()
        with self.assertRaisesRegex(ValueError, "file set"):
            receipt.record(self.package, self.env)
        deb.write_bytes(content)
        for kind in ("deb", "tar"):
            with self.subTest(kind=kind):
                baseline = self.package / baseline_pins("amd64")[kind]
                baseline.write_bytes(b"upgrade test input")
                with self.assertRaisesRegex(ValueError, "file set"):
                    receipt.record(self.package, self.env)
                baseline.unlink()
        self.assertFalse(Path(self.env["GITHUB_OUTPUT"]).exists())

    def test_rehashed_upgrade_rows_cannot_claim_other_baseline_digests(self):
        data = self.record("x86_64")
        evidence = self.package / receipt.DEB_QUALIFICATION
        path = self.package / receipt.RECEIPT
        raw = evidence.read_bytes()
        for kind in ("deb", "tar"):
            with self.subTest(kind=kind):
                changed = json.loads(raw)
                changed["baseline"][f"{kind}_sha256"] = "f" * 64
                for row in changed["rows"]:
                    if row["mode"] == "upgrade":
                        row["evidence_sha256"][f'{row["suite"]}-upgrade/inputs.sha256'] = receipt.guest_inputs_sha256(
                            changed["candidate"], changed["fixture"], row["pool_index_sha256"],
                            baseline=changed["baseline"])
                evidence.write_text(json.dumps(changed))
                data["files"][evidence.name] = receipt.sha256(evidence)
                path.write_bytes(receipt.encode(data))
                with self.assertRaisesRegex(ValueError, "baseline"):
                    receipt.verify(self.package, self.env | {"RECEIPT_SHA": receipt.sha256(path)})

    def test_debian_qualification_record_is_required_and_bound_to_receipt(self):
        self.record("x86_64")
        evidence = self.package / receipt.DEB_QUALIFICATION
        raw = evidence.read_bytes()
        evidence.unlink()
        with self.assertRaisesRegex(ValueError, "file set"):
            receipt.verify(self.package, self.env)
        evidence.write_bytes(raw + b"\n")
        with self.assertRaisesRegex(ValueError, "qualified file set"):
            receipt.verify(self.package, self.env)
        evidence.write_bytes(b" " * (receipt.DEB_QUALIFICATION_LIMIT + 1))
        with self.assertRaisesRegex(ValueError, "Debian qualification record is too large"):
            receipt.verify(self.package, self.env)

    def test_qualification_is_strict_even_with_matching_supplied_digests(self):
        data = self.record("x86_64")
        evidence = self.package / receipt.DEB_QUALIFICATION
        path = self.package / receipt.RECEIPT
        raw = evidence.read_bytes()
        rejected = (
            (("schema",), True, "metadata"), (("schema",), 1.0, "metadata"),
            (("tag",), "v1.2.3-rc.1", "metadata"), (("commit",), "d" * 40, "metadata"),
            (("host_arch",), "aarch64", "metadata"), (("execution",), "emulated", "metadata"),
            (("github_run_id",), 123, "metadata"), (("github_run_attempt",), 4, "metadata"),
            (("github_run_attempt",), "2", "metadata"), (("unknown",), [], "metadata"),
            (("baseline", "commit"), "b" * 40, "baseline"), (("baseline", "tag"), "v9.9.9", "baseline"),
            (("baseline", "provenance"), "source-built upgrade fixture", "baseline"),
            (("baseline", "deb_sha256"), "f" * 64, "baseline"),
            (("candidate", "tar"), "../rex-ox-1.2.3-linux-x86_64.tar.gz", "candidate packages"),
            (("candidate", "deb_sha256"), "f" * 64, "candidate packages"),
            (("candidate", "tar_sha256"), "f" * 64, "candidate packages"),
            (("fixture", "expected_api_revision"), 30, "Rex fixture"),
            (("fixture", "expected_api_revision"), 31.0, "Rex fixture"),
            (("fixture", "archive_sha256"), "a" * 64, "Rex fixture"),
            (("fixture", "lab_grid_sha256"), [], "lab_grid digest"),
            (("rows",), {}, "four unique"), (("rows", 0), False, "row object"),
            (("rows", 0, "suite"), ["ubuntu"], "qualification suite"),
            (("rows", 0, "release"), 24.04, "ubuntu-fresh row"),
            (("rows", 0, "image"), "docker.io/library/ubuntu:24.04", "ubuntu-fresh row"),
            (("rows", 0, "image_digest"), "sha256:" + "e" * 64, "ubuntu-fresh row"),
            (("rows", 0, "rex_sha256"), "e" * 64, "ubuntu-fresh row"),
            (("rows", 0, "lab_grid_sha256"), "f" * 64, "ubuntu-fresh row"),
            (("rows", 0, "tar_sha256"), "c" * 64, "ubuntu-fresh row"),
            (("rows", 0, "baseline_commit"), baseline_pins("amd64")["commit"], "ubuntu-fresh row"),
            (("rows", 1, "pool_index_sha256"), "c" * 64, "ubuntu-upgrade row"),
            (("rows", 1, "baseline_commit"), "a" * 40, "ubuntu-upgrade row"),
            (("rows", 2, "evidence_sha256", "debian-fresh/inputs.sha256"), "c" * 64, "guest input digest"),
            (("rows", 3, "evidence_sha256", "debian-upgrade.log"), False, "evidence digest"),
            (("rows", 3, "evidence_sha256", "../extra"), "7" * 64, "evidence file set"),
            (("regression", "status"), "failure", "Ubuntu regression"),
            (("regression", "pool_index_sha256"), "f" * 64, "Ubuntu regression"),
            (("regression", "evidence_sha256"), {}, "evidence file set"),
        )

        def reject(changed, message):
            evidence.write_bytes(changed)
            data["files"][evidence.name] = receipt.sha256(evidence)
            path.write_bytes(receipt.encode(data))
            with self.assertRaisesRegex(ValueError, message):
                receipt.verify(self.package, self.env | {"RECEIPT_SHA": receipt.sha256(path)})

        for (keys, value, message) in rejected:
            with self.subTest(keys=keys, value=value):
                changed = json.loads(raw)
                parent = changed
                for key in keys[:-1]:
                    parent = parent[key]
                parent[keys[-1]] = value
                reject(json.dumps(changed).encode(), message)
        changed = json.loads(raw)
        changed["rows"][-1] = changed["rows"][0]
        reject(json.dumps(changed).encode(), "Duplicate ubuntu-fresh")
        changed["rows"].pop()
        reject(json.dumps(changed).encode(), "four unique")
        reject(raw.replace(b'"status": "pass"', b'"status": "pass", "status": "pass"', 1), "Duplicate JSON key")

    def test_arm_qualification_cannot_claim_unverified_checks_even_with_matching_digests(self):
        data = self.record("aarch64")
        evidence = self.package / receipt.DEB_QUALIFICATION
        path = self.package / receipt.RECEIPT
        raw = evidence.read_bytes()
        qualification = json.loads(raw)
        rows = {(row["suite"], row["mode"]): i for i, row in enumerate(qualification["rows"])}
        ubuntu_fresh, ubuntu_upgrade, debian_upgrade = (rows[key] for key in (
            ("ubuntu", "fresh"), ("ubuntu", "upgrade"), ("debian", "upgrade")))
        row = qualification["rows"][debian_upgrade]
        amd64_baseline = upgrade_baseline("amd64")
        amd64_proof = receipt.guest_inputs_sha256(
            qualification["candidate"], qualification["fixture"], row["pool_index_sha256"], baseline=amd64_baseline)
        legacy_skip = {key: row[key] for key in ("suite", "release", "mode")}
        legacy_skip |= {"status": "skipped", "reason": "No published arm64 Debian upgrade baseline."}
        cases = (
            (("platform",), "linux/amd64", "metadata"),
            (("host_arch",), "x86_64", "metadata"),
            (("execution",), "emulated", "metadata"),
            (("baseline",), None, "baseline"),
            (("baseline",), amd64_baseline, "baseline"),
            (("baseline", "tag"), "v1.1.0", "baseline"),
            (("baseline", "tar_sha256"), amd64_baseline["tar_sha256"], "baseline"),
            (("candidate", "deb"), "rex-ox_1.2.3-1_amd64.deb", "candidate packages"),
            (("fixture", "elf_sha256"), receipt.REX_FIXTURE["elf_sha256"], "Rex fixture"),
            (("rows", ubuntu_fresh, "image"), receipt.DEB_GUESTS["ubuntu"][1], "ubuntu-fresh"),
            (("rows", ubuntu_fresh, "evidence_sha256", "ubuntu-fresh/inputs.sha256"), "b" * 64, "guest input digest"),
            (("rows", ubuntu_upgrade, "status"), "skipped", "ubuntu-upgrade"),
            (("rows", debian_upgrade), legacy_skip, "debian-upgrade"),
            (("rows", debian_upgrade, "baseline_commit"), "f" * 40, "debian-upgrade"),
            (("rows", debian_upgrade, "evidence_sha256", "debian-upgrade/inputs.sha256"),
             amd64_proof, "guest input digest"),
            (("regression", "status"), "skipped", "Ubuntu regression"),
        )
        for keys, value, message in cases:
            with self.subTest(keys=keys):
                changed = json.loads(raw)
                parent = changed
                for key in keys[:-1]:
                    parent = parent[key]
                parent[keys[-1]] = value
                evidence.write_text(json.dumps(changed))
                data["files"][evidence.name] = receipt.sha256(evidence)
                path.write_bytes(receipt.encode(data))
                with self.assertRaisesRegex(ValueError, message):
                    receipt.verify(self.package, self.env | {"RECEIPT_SHA": receipt.sha256(path)})

    def test_record_checks_qualification_before_emitting_a_receipt(self):
        self.stage("x86_64")
        path = self.package / receipt.DEB_QUALIFICATION
        data = json.loads(path.read_bytes())
        del data["rows"][1]["evidence_sha256"]["ubuntu-upgrade/old-verify.txt"]
        path.write_text(json.dumps(data))
        with self.assertRaisesRegex(ValueError, "evidence file set"):
            receipt.record(self.package, self.env)
        self.assertFalse((self.package / receipt.RECEIPT).exists())
        self.assertFalse(Path(self.env["GITHUB_OUTPUT"]).exists())

    def test_packages_and_sidecars_are_capped_before_hashing(self):
        self.stage("x86_64")
        for path in self.package.iterdir():
            with self.subTest(name=path.name):
                raw = path.read_bytes()
                if path.name == receipt.DEB_QUALIFICATION:
                    cap = receipt.DEB_QUALIFICATION_LIMIT
                elif path.name == "SHA256SUMS" or path.suffix == ".sha256":
                    cap = len(raw)
                else:
                    cap = receipt.PACKAGE_LIMIT
                with path.open("r+b") as stream:
                    stream.truncate(cap + 1)
                with patch.object(receipt, "stream_sha256", side_effect=AssertionError("Hashed before checking sizes")):
                    with self.assertRaisesRegex(ValueError, "too large"):
                        receipt.record(self.package, self.env)
                path.write_bytes(raw)
        self.assertFalse(Path(self.env["GITHUB_OUTPUT"]).exists())

    def test_receipt_is_bounded_even_with_matching_supplied_digest(self):
        self.record("aarch64")
        path = self.package / receipt.RECEIPT
        path.write_bytes(path.read_bytes() + b" " * receipt.RECEIPT_LIMIT)
        self.env["RECEIPT_SHA"] = receipt.sha256(path)
        with self.assertRaisesRegex(ValueError, "too large"):
            receipt.verify(self.package, self.env)

    def test_candidate_receipt_binds_the_candidate_tag(self):
        self.env |= {"TAG": "v1.2.3-rc.2", "GITHUB_REF": "refs/tags/v1.2.3-rc.2"}
        data = self.record("x86_64")
        qualification = json.loads((self.package / receipt.DEB_QUALIFICATION).read_bytes())
        self.assertEqual(qualification["tag"], "v1.2.3")
        self.assertEqual((data["tag"], data["ref"]), ("v1.2.3-rc.2", "refs/tags/v1.2.3-rc.2"))
        self.assertEqual(receipt.verify(self.package, self.env), data)
        for tag, version in (("v1.2.3-rc.0", "1.2.3"), ("v1.2.3-rc.1000", "1.2.3"), ("v1.2.4-rc.1", "1.2.3"),
                             ("rehearsal-linux-234", "1.2.3"), ("v1.0.0-rc.1", "1.0.0")):
            with self.subTest(tag=tag), self.assertRaisesRegex(ValueError, "Invalid release tag|source only"):
                receipt.identity(self.env | {"VERSION": version, "TAG": tag, "GITHUB_REF": f"refs/tags/{tag}"})


class HostedBuildTests(ScratchTest):
    def hosted_checkout(self):
        self.cwd = self.temp / "checkout"
        self.cwd.mkdir()
        self.stub("uname", 'printf "aarch64\\n"\n')
        self.stub("dpkg", 'case "$*" in\n'
                  '  --print-architecture) echo arm64 ;;\n'
                  '  "--compare-versions 2.39 le 2.39") exit 0 ;;\n'
                  '  *) exit 1 ;;\n'
                  'esac\n')
        shell_env = self.temp / "bash-env"
        shell_env.write_text('function . { [[ $1 == /etc/os-release ]]; ID=ubuntu; VERSION_ID=24.04; }\n')
        for key in ("TAG", "HOSTED_RELEASE_DRY_RUN", "SOURCE_ATTEMPT", "CARGO_BUILD_TARGET"):
            self.env.pop(key, None)
        self.env |= {"ARCH": "aarch64", "VERSION": "1.2.3", "RUNNER_TEMP": str(self.temp / "runner"),
                     "BASH_ENV": str(shell_env), "RUNNER_ENVIRONMENT": "github-hosted",
                     "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF_TYPE": "branch",
                     "GITHUB_REF": "refs/heads/sample-branch", "GITHUB_RUN_ATTEMPT": "2"}
        Path(self.env["RUNNER_TEMP"]).mkdir()
        self.git("init", "-q", "-b", "sample-branch")

    def git(self, *args):
        return subprocess.check_output(["git", *args], env=self.env, cwd=self.cwd, text=True).strip()

    def detach_hosted_checkout(self):
        self.git("add", ".")
        self.git("-c", "user.name=Release Fixture", "-c", "user.email=release@example.invalid",
                 "commit", "-qm", "Fixture checkout", "--allow-empty")
        sha = self.git("rev-parse", "HEAD")
        self.git("checkout", "-q", "--detach", sha)
        self.env |= {"GITHUB_SHA": sha, "PACKAGE_SHA": sha}

    def run_hosted_command(self, command, *, timeout=10, **overrides):
        with subprocess.Popen(command, cwd=self.cwd, env=self.env | overrides, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE, text=True, start_new_session=True) as process:
            try:
                stdout, stderr = process.communicate(timeout=timeout)
            except (subprocess.TimeoutExpired, KeyboardInterrupt) as error:
                # The sampler can keep the captured pipes open after the shell exits.
                with suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
                stdout, stderr = process.communicate()
                if isinstance(error, subprocess.TimeoutExpired):
                    error.stdout, error.stderr = stdout, stderr
                raise
            return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)

    def test_hosted_timeout_stops_child_holding_output_open(self):
        child = '''
import os
import time

if os.fork() == 0:
    print("child started", flush=True)
    time.sleep(5)
    print("child finished", flush=True)
'''
        with self.assertRaises(subprocess.TimeoutExpired) as timed_out:
            self.run_hosted_command([sys.executable, "-I", "-B", "-c", child], timeout=1)
        self.assertEqual(timed_out.exception.stdout, "child started\n")

    def test_branch_dry_run_requires_explicit_opt_in_and_the_clean_detached_dispatch_sha(self):
        self.hosted_checkout()
        self.detach_hosted_checkout()
        root = Path(self.env["RUNNER_TEMP"]) / "rex-ox-candidate"
        branch = self.env.copy()
        dry_run = branch | {"HOSTED_RELEASE_DRY_RUN": "true"}
        cases = ((branch | {"SOURCE_ATTEMPT": "2"}, "explicitly opt in"),
                 (dry_run | {"HOSTED_RELEASE_DRY_RUN": "false"}, "requires a branch dispatch"),
                 (dry_run | {"GITHUB_EVENT_NAME": "push"}, "requires a branch dispatch"),
                 (dry_run | {"GITHUB_REF_TYPE": "tag"}, "requires a branch dispatch"),
                 (dry_run | {"GITHUB_REF": "refs/tags/v1.2.3"}, "requires a branch dispatch"),
                 (dry_run | {"GITHUB_SHA": "f" * 40}, "requires a branch dispatch"),
                 (dry_run | {"GITHUB_SHA": "f" * 40, "PACKAGE_SHA": "f" * 40}, "does not match the admitted commit"),
                 (dry_run | {"TAG": "v1.2.3"}, "requires a branch dispatch"))
        for env, message in cases:
            with self.subTest(env={key: value for key, value in env.items() if dry_run.get(key) != value}):
                self.env = env
                self.assertIn(message, self.invoke("build-hosted.sh", "check", success=False).stderr)
                self.assertFalse(root.exists())
        self.env = dry_run
        self.assertIn("only supports", self.invoke("build-hosted.sh", "receipt", success=False).stderr)
        self.git("checkout", "-q", "sample-branch")
        self.assertIn("clean detached checkout", self.invoke("build-hosted.sh", "check", success=False).stderr)
        self.git("checkout", "-q", "--detach", self.env["GITHUB_SHA"])
        extra = self.cwd / "untracked"
        extra.touch()
        self.assertIn("clean detached checkout", self.invoke("build-hosted.sh", "check", success=False).stderr)
        extra.unlink()
        self.invoke("build-hosted.sh", "check")
        self.assertTrue((root / "work/fixtures").is_dir())

    def test_tagged_build_still_requires_this_attempt_and_refuses_dry_run_opt_in(self):
        self.hosted_checkout()
        scripts = self.cwd / "scripts"
        scripts.mkdir()
        fetch = scripts / "fetch-linux-smoke-fixture.sh"
        fetch.write_text('#!/bin/sh\ntouch "$HOME/fetch-ran"\nexit 1\n')
        fetch.chmod(0o755)
        self.detach_hosted_checkout()
        root = Path(self.env["RUNNER_TEMP"]) / "rex-ox-candidate"
        self.env |= {"GITHUB_REF_TYPE": "tag", "SOURCE_ATTEMPT": "2", "HOSTED_RELEASE_DRY_RUN": "true"}
        for tag in ("v1.2.3", "v1.2.3-rc.1"):
            self.env["GITHUB_REF"] = f"refs/tags/{tag}"
            for phase in ("check", "tar"):
                with self.subTest(tag=tag, phase=phase):
                    result = self.invoke("build-hosted.sh", phase, success=False)
                    self.assertIn("requires a branch dispatch", result.stderr)
                    self.assertFalse((self.temp / "fetch-ran").exists())
                    self.assertFalse(root.exists())
                    self.assertFalse(Path(self.env["GITHUB_STEP_SUMMARY"]).exists())
        del self.env["HOSTED_RELEASE_DRY_RUN"]
        self.env["SOURCE_ATTEMPT"] = "1"
        self.assertIn("Admit the source on this build attempt", self.invoke("build-hosted.sh", "check", success=False).stderr)
        self.env["SOURCE_ATTEMPT"] = "2"
        self.invoke("build-hosted.sh", "check")

    def test_dry_run_tar_summarizes_measurements_and_stops_sampler_even_on_failure(self):
        self.hosted_checkout()
        self.stub("mise", '[[ $* == "which zig" ]]; printf "fixture-zig\\n"\n')
        self.stub("rustc", 'printf "host: aarch64-unknown-linux-gnu\\n"\n')
        self.stub("nproc", 'printf "4\\n"\n')
        self.stub("lscpu", 'printf "CPU(s):       8\\nModel name:   Fixture CPU\\n"\n')
        self.env["REAL_AWK"] = shutil.which("awk")
        self.stub("awk", '''
if [[ $# == 2 && $2 == /proc/meminfo ]]; then
    printf 'MemTotal:       16384000 kB\\nMemAvailable:   8192000 kB\\n' | exec "$REAL_AWK" "$1"
fi
exec "$REAL_AWK" "$@"
''')
        scripts = self.cwd / "scripts"
        scripts.mkdir()
        for name in ("fetch-linux-smoke-fixture.sh", "test-linux-package-runtime.sh"):
            (scripts / name).write_text("#!/bin/sh\nexit 0\n")
            (scripts / name).chmod(0o755)
        (scripts / "release_payload.py").write_text("pass\n")
        cache = scripts / "release/compile.sh"
        cache.parent.mkdir()
        cache.write_text('''#!/bin/bash
set -eu
[[ $ZIG == fixture-zig ]]
mkdir -p "$TMPDIR/grid/release/examples"
printf 'Synthetic lab_grid\\n' > "$TMPDIR/grid/release/examples/lab_grid"
for ((i=0; i<50; i++)); do
    [[ ! -s $TMPDIR/../memory-samples ]] || break
    sleep 0.02
done
[[ -s $TMPDIR/../memory-samples ]]
if [[ $BUILD_FAIL == true ]]; then exit 23; fi
mkdir -p "$CARGO_TARGET_DIR/cargo-timings" target/package
printf 'const UNIT_DATA = [%s,%s];\\n' \\
    '{"name":"fixture-fast","version":"1.0.0","target":"","start":0,"duration":0.5}' \\
    '{"name":"fixture-slow","version":"1.0.0","target":" build script","start":1,"duration":4}' \\
    > "$CARGO_TARGET_DIR/cargo-timings/cargo-timing.html"
printf 'Synthetic tarball\\n' > target/package/rex-ox-1.2.3-linux-aarch64.tar.gz
printf 'release build seconds: 42\\nrequires: glibc 2.39 or newer\\n'
''')
        cache.chmod(0o755)
        self.detach_hosted_checkout()
        self.env |= {"HOSTED_RELEASE_DRY_RUN": "true", "CARGO_TARGET_DIR": str(self.temp / "cargo-target")}
        self.invoke("build-hosted.sh", "check")
        for build_fail, status in (("true", 23), ("false", 0)):
            with self.subTest(build_fail=build_fail):
                summary = Path(self.env["GITHUB_STEP_SUMMARY"])
                summary.unlink(missing_ok=True)
                result = self.run_hosted_command(["bash", SCRIPTS / "build-hosted.sh", "tar"], BUILD_FAIL=build_fail)
                self.assertEqual(result.returncode, status, result.stdout + result.stderr)
                text = summary.read_text()
                self.assertRegex(text, r"Lowest MemAvailable: [1-9][0-9]* KiB")
                self.assertRegex(text, r"Highest swap use: [0-9]+ KiB")
                if status:
                    self.assertNotIn("Cargo release build timings", text)
                else:
                    for line in ("release build seconds: 42", "- Logical CPUs (nproc): 4",
                                 "- CPU model: Fixture CPU", "- MemTotal: 16384000 KiB"):
                        self.assertIn(line, text.splitlines())
                        self.assertIn(line, result.stdout.splitlines())
                    self.assertIn("Slowest 2 of 2 build units", text)
                    slow = "| `fixture-slow v1.0.0 build script` | 1.00 | 4.00 |"
                    fast = "| `fixture-fast v1.0.0` | 0.00 | 0.50 |"
                    self.assertLess(text.index(slow), text.index(fast))
                    grid = Path(self.env["RUNNER_TEMP"]) / "rex-ox-candidate/work/fixtures/lab_grid"
                    self.assertEqual(grid.read_text(), "Synthetic lab_grid\n")

    def test_parallel_compile_waits_for_verified_vt_and_all_three_builds(self):
        self.hosted_checkout()
        scripts = self.cwd / "scripts"
        (scripts / "release").mkdir(parents=True)
        shutil.copy2(SCRIPTS / "compile.sh", scripts / "release/compile.sh")
        cache = scripts / "build-cache.sh"
        cache.write_text('''#!/bin/bash
set -eu
entry=$XDG_CACHE_HOME/rex-ox/ghostty-vt/example
case $1 in
    cache-info) echo "path=$entry" ;;
    ensure)
        while [[ ! -e $TMPDIR/clients ]]; do sleep 0.01; done
        [[ $FAULT != library ]] || exit 7
        mkdir -p "$entry/lib"
        echo library > "$entry/lib/libghostty-vt.a"
        digest=$(sha256sum < "$entry/lib/libghostty-vt.a")
        echo "sha256=${digest%% *}" > "$entry/manifest"
        if [[ $FAULT == digest ]]; then echo bad > "$entry/lib/libghostty-vt.a"; fi ;;
    run)
        [[ $* == 'run -- cargo build --release --locked -p rex-tui --example lab_grid' ]]
        [[ $CARGO_TARGET_DIR == "$TMPDIR/grid" && $FAULT != grid ]] ;;
    *) exit 1 ;;
esac
''')
        client = scripts / "package-linux.sh"
        client.write_text('''#!/bin/bash
set -eu
[[ $* == '--tar-only --timings' ]]
CARGO_PKG_NAME=independent "$RUSTC_WRAPPER" touch "$TMPDIR/clients"
CARGO_PKG_NAME=ghostty-vt-sys "$RUSTC_WRAPPER" touch "$TMPDIR/linked"
[[ $FAULT != clients ]]
''')
        for path in cache, client:
            path.chmod(0o755)
        for fault in ("library", "digest", "clients", "grid", "pass"):
            with self.subTest(fault=fault):
                root = self.temp / fault
                root.mkdir()
                result = self.run_hosted_command(["scripts/release/compile.sh"], TMPDIR=str(root),
                                                 XDG_CACHE_HOME=str(root), FAULT=fault)
                self.assertEqual(result.returncode == 0, fault == "pass", result.stderr)
                self.assertEqual((root / "linked").exists(), fault not in ("library", "digest"))

    def test_build_and_native_smoke_failures_stop_their_respective_jobs(self):
        self.hosted_checkout()
        self.stub("mise", "echo fixture-zig\n")
        self.stub("rustc", "echo host: aarch64-unknown-linux-gnu\n")
        self.stub("docker", '''
if [[ $1 == build ]]; then
    echo builder
    phase=image
elif [[ $* == *package-rpm.sh* ]]; then
    echo rpm > "$RUNNER_TEMP/rex-ox-candidate/work/rpms/rex-ox-1.2.3-1.aarch64.rpm"
    phase=wrap
else
    phase=fedora
fi
echo "$phase" >> "$RUNNER_TEMP/calls"
[[ $FAULT != "$phase" ]] || exit 7
''')
        scripts = self.cwd / "scripts"
        (scripts / "release").mkdir(parents=True)

        def stub(name, script):
            path = scripts / name
            path.write_text("#!/bin/bash\nset -eu\n" + script)
            path.chmod(0o755)

        stub("ci.sh", '[[ $* == "wait release-docs" ]]\n')
        stub("fetch-linux-smoke-fixture.sh", 'echo rex > "$2"\n')
        stub("release/compile.sh", '''
mkdir -p target/package "$TMPDIR/grid/release/examples"
echo tar > target/package/rex-ox-1.2.3-linux-aarch64.tar.gz
echo 'requires: glibc 2.39 or newer'
echo grid > "$TMPDIR/grid/release/examples/lab_grid"
''')
        stub("test-linux-package-runtime.sh", '''
phase=${SMOKE_API_REVISION:-prepare}
echo "$phase" >> "$RUNNER_TEMP/calls"
[[ $FAULT != "$phase" ]] || exit 7
''')
        stub("qualify-linux-deb.sh", '''
[[ $1 == --suite && $2 == debian ]]
echo debian >> "$RUNNER_TEMP/calls"
[[ $FAULT != debian ]] || exit 7
''')
        (scripts / "release_payload.py").touch()
        (scripts / "wrap-linux-deb-candidate.py").write_text('''import sys
from pathlib import Path
(Path(sys.argv[-1]) / 'rex-ox_1.2.3-1_arm64.deb').write_bytes(b'deb')
''')
        (scripts / "check-linux-package-notices.py").write_text('''import os, sys
sys.exit(7 if os.environ['FAULT'] == 'notices' else 0)
''')
        (scripts / "release/package_checks.py").write_text('''import os
from pathlib import Path
(Path(os.environ['RUNNER_TEMP']) / 'checked').touch()
''')
        self.detach_hosted_checkout()
        for fault in ("prepare", "image", "31", "20", "wrap", "fedora", "debian", "notices", "pass"):
            with self.subTest(fault=fault):
                runner = self.temp / fault
                runner.mkdir()
                self.env |= {"RUNNER_TEMP": str(runner), "FAULT": fault, "HOSTED_RELEASE_DRY_RUN": "true"}
                self.invoke("build-hosted.sh", "check")
                Path(self.env["GITHUB_OUTPUT"]).unlink(missing_ok=True)
                built = fault not in ("image", "wrap", "notices")
                result = self.invoke("build-hosted.sh", "build", success=built)
                self.assertEqual((runner / "checked").exists(), built)
                if built:
                    Path(self.env["GITHUB_OUTPUT"]).unlink()
                    for phase, suite, failures in (("prepare", "tar", ("prepare",)), ("smoke", "tar", ("31", "20")),
                                                   ("smoke", "rpm", ("fedora",)), ("smoke", "debian", ("debian",))):
                        self.env["SUITE"] = suite
                        result = self.invoke("build-hosted.sh", phase, success=fault not in failures)
                        if result.returncode:
                            break
                self.assertEqual(result.returncode, 0 if fault == "pass" else 7, result.stderr)
                if fault == "pass":
                    self.assertCountEqual((runner / "calls").read_text().splitlines(),
                                          ["image", "prepare", "31", "20", "wrap", "fedora", "debian"])
                shutil.rmtree(self.cwd / "target")

    def test_wrong_arch_stops_before_build_setup(self):
        self.stub("uname", 'printf "x86_64\\n"\n')
        self.env |= {"ARCH": "aarch64", "VERSION": "1.2.3", "RUNNER_TEMP": str(self.temp)}
        result = self.invoke("build-hosted.sh", "check", success=False)
        self.assertIn("needs a native aarch64 runner", result.stderr)
        self.assertFalse((self.temp / "rex-ox-candidate").exists())

    def test_debian_handoff_requires_four_rows_and_regression_for_this_deb_and_attempt(self):
        scripts = stage_baseline_scripts(self.cwd).parent
        # Keep the hosted fetch stub separate from the receipt CLI's real pin loader.
        hosted = self.temp / "hosted/release/build-hosted.sh"
        hosted.parent.mkdir(parents=True)
        shutil.copyfile(SCRIPTS / hosted.name, hosted)
        hosted.with_name("deb_baseline.py").write_text('''import json
import os
from pathlib import Path
import sys

command, flag, arch, *args = sys.argv[1:]
assert (flag, arch) == ('--arch', os.environ['EXPECTED_DEB_ARCH'])
pins = json.loads(os.environ['BASELINE_PINS'])
if command == 'fetch':
    version, output = args
    assert version == '1.2.3'
    packages = Path(os.environ['RUNNER_TEMP']) / 'rex-ox-candidate/work/debian'
    assert Path(output) == packages
    for kind in ('deb', 'tar'):
        (packages / pins[kind]).write_text(f'Synthetic {arch} {kind}')
else:
    assert command == 'pins' and not args
    print(pins['tag'], pins['commit'], sep='\\t')
''')
        (scripts / "wrap-linux-deb-candidate.py").write_text('''import hashlib
from pathlib import Path
import sys

(_, source, _, sha, _, digest, _, floor, version, archive, output) = sys.argv[1:]
assert Path(source) == Path.cwd() and sha == 'a' * 40 and floor == '2.39'
assert version == '1.2.3' and hashlib.sha256(Path(archive).read_bytes()).hexdigest() == digest
arch = Path(archive).name.split('-linux-')[1].removesuffix('.tar.gz')
deb_arch = {'x86_64': 'amd64', 'aarch64': 'arm64'}[arch]
(Path(output) / f'rex-ox_{version}-1_{deb_arch}.deb').write_bytes(b'wrapped candidate')
''')
        qualify = scripts / "qualify-linux-deb.sh"
        qualify.write_text('''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import shutil
import sys

pins = json.loads(os.environ['BASELINE_PINS'])
arch = os.environ['EXPECTED_DEB_ARCH']
packages, tag, old_sha, version, sha, fixtures, evidence = sys.argv[1:]
assert (tag, old_sha) == (pins['tag'], pins['commit'])
assert version == '1.2.3' and sha == 'a' * 40
for kind in ('deb', 'tar'):
    assert (Path(packages) / pins[kind]).read_text() == f'Synthetic {arch} {kind}'
assert Path(fixtures).is_dir()
shutil.copyfile(os.environ['QUALIFICATION_FIXTURE'], Path(evidence) / 'qualification.json')
''')
        qualify.chmod(0o755)
        cases = ("pass", "wrong-deb", "wrong-attempt", "missing-row", "regression", "wrong-image",
                 "skipped-upgrade", "cancelled-upgrade", "failure-upgrade")
        scenarios = [(arch, case) for arch in DEB_ARCHES for case in cases]
        for arch, case in scenarios:
            with self.subTest(arch=arch, case=case):
                runner = self.temp / arch / case
                run = runner / "rex-ox-candidate"
                work, handoff = run / "work", run / "handoff"
                handoff.mkdir(parents=True)
                (work / "fixtures").mkdir(parents=True)
                (work / "build.log.floor").write_text("2.39\n")
                tar = f"rex-ox-1.2.3-linux-{arch}.tar.gz"
                rpm = f"rex-ox-1.2.3-1.{arch}.rpm"
                sums = "SHA256SUMS" if arch == "x86_64" else "SHA256SUMS-aarch64"
                HandoffTest.asset(handoff, tar, sums, b"tested tarball")
                HandoffTest.asset(handoff, rpm, f"{rpm}.sha256", b"tested RPM")
                deb_arch = DEB_ARCHES[arch]
                deb = f"rex-ox_1.2.3-1_{deb_arch}.deb"
                (runner / deb).write_bytes(b"wrapped candidate")
                shutil.copyfile(handoff / tar, runner / tar)
                self.env |= {"ARCH": arch, "VERSION": "1.2.3", "RUNNER_TEMP": str(runner),
                             "PACKAGE_SHA": "a" * 40, "GITHUB_RUN_ID": "145", "GITHUB_RUN_ATTEMPT": "2",
                             "HOSTED_RELEASE_DRY_RUN": "true", "GITHUB_EVENT_NAME": "workflow_dispatch",
                             "GITHUB_REF_TYPE": "branch", "GITHUB_REF": "refs/heads/fixture", "GITHUB_SHA": "a" * 40,
                             "TAG": "", "GITHUB_OUTPUT": str(runner / "step-output"),
                             "QUALIFICATION_FIXTURE": str(runner / receipt.DEB_QUALIFICATION),
                             "EXPECTED_DEB_ARCH": deb_arch, "BASELINE_PINS": json.dumps(baseline_pins(deb_arch))}
                self.invoke(str(hosted), "deb-baseline")
                record = write_deb_qualification(runner, self.env, arch)
                expected_error = {
                    "wrong-deb": "candidate packages", "wrong-attempt": "metadata", "missing-row": "four unique",
                    "regression": "Ubuntu regression", "skipped-upgrade": "debian-upgrade row",
                    "cancelled-upgrade": "debian-upgrade row", "failure-upgrade": "debian-upgrade row",
                    "wrong-image": "ubuntu-fresh row",
                }
                if case == "wrong-deb":
                    record["candidate"]["deb_sha256"] = "b" * 64
                elif case == "wrong-attempt":
                    record["github_run_attempt"] = 1
                elif case == "missing-row":
                    record["rows"].pop()
                elif case == "regression":
                    record["regression"]["status"] = "failure"
                elif case.endswith("-upgrade"):
                    record["rows"][-1]["status"] = case.removesuffix("-upgrade")
                elif case == "wrong-image":
                    record["rows"][0]["image"] = "docker.io/library/ubuntu@sha256:" + "0" * 64
                (runner / receipt.DEB_QUALIFICATION).write_text(json.dumps(record))
                result = self.invoke(str(hosted), "deb", success=case == "pass")
                self.assertFalse((handoff / receipt.RECEIPT).exists())
                if case == "pass":
                    _, limits = receipt.handoff_limits({"version": "1.2.3", "arch": arch}, reading=False)
                    self.assertEqual(limits.keys(), {path.name for path in handoff.iterdir()})
                    self.assertEqual((handoff / receipt.DEB_QUALIFICATION).read_bytes(),
                                     (runner / receipt.DEB_QUALIFICATION).read_bytes())
                    self.assertEqual((handoff / deb).read_bytes(), b"wrapped candidate")
                else:
                    self.assertIn(expected_error[case], result.stderr)


class DebBaselineTests(ScratchTest):
    def setUp(self):
        super().setUp()
        self.raw_baseline = (ROOT / BASELINE_FILE).read_bytes()
        self.live_baseline = json.loads(self.raw_baseline)

    def test_baseline_pins_select_the_exact_native_assets(self):
        import deb_baseline

        for host, arch in DEB_ARCHES.items():
            with self.subTest(arch=arch):
                pins = deb_baseline.load_pins(arch)
                self.assertEqual(pins, baseline_pins(arch, baseline=self.live_baseline))
                version = pins["tag"][1:]
                self.assertRegex(pins["commit"], r"\A[0-9a-f]{40}\Z")
                self.assertEqual(pins["deb"], f"rex-ox_{version}-1_{arch}.deb")
                self.assertEqual(pins["tar"], f"rex-ox-{version}-linux-{host}.tar.gz")

    def test_baseline_pins_validate_both_arches_before_selecting_one(self):
        import deb_baseline

        baseline = self.live_baseline
        self.assertEqual(deb_baseline.load_baseline(self.raw_baseline), baseline)
        raw = json.dumps(baseline).encode()
        amd64, arm64 = baseline["amd64"], baseline["arm64"]
        invalid = {
            "duplicate tag": b'{"tag": "v9.9.9", ' + raw[1:],
            "duplicate nested digest": raw.replace(b'"arm64": {', b'"arm64": {"tar_sha256": "bad",', 1),
            "missing arm64": json.dumps({key: value for key, value in baseline.items() if key != "arm64"}).encode(),
            "short commit": json.dumps(baseline | {"commit": baseline["commit"][:12]}).encode(),
        }
        for field, value in (("deb", amd64["deb"]), ("tar", amd64["tar"]), ("deb_sha256", "bad")):
            invalid[f"wrong arm64 {field}"] = json.dumps(baseline | {"arm64": arm64 | {field: value}}).encode()
        pin_file = self.temp / "baseline.json"
        with patch.object(deb_baseline, "PIN_FILE", pin_file):
            for case, data in invalid.items():
                with self.subTest(case=case):
                    pin_file.write_bytes(data)
                    with self.assertRaisesRegex(ValueError, "Debian upgrade baseline"):
                        deb_baseline.load_pins("amd64")

    def test_committed_baseline_pins_are_distinct_and_name_a_released_version(self):
        import release_changelog

        def unique(pairs):
            self.assertEqual(len(dict(pairs)), len(pairs), "duplicate key")
            return dict(pairs)

        # Read the file without the loader, so a loosened loader cannot hide a duplicate key.
        baseline = json.loads(self.raw_baseline.decode("utf-8"), object_pairs_hook=unique)
        digests = {baseline[arch][f"{kind}_sha256"] for arch in DEB_ARCHES.values() for kind in ("deb", "tar")}
        self.assertEqual(len(digests), 4, "each pinned asset needs its own digest")
        version = baseline["tag"][1:]
        workspace = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
        release = re.match(r"[0-9]+\.[0-9]+\.[0-9]+", workspace)[0]
        self.assertLessEqual(tuple(map(int, version.split("."))), tuple(map(int, release.split("."))))
        changelog = (ROOT / "CHANGELOG.md").read_text()
        release_changelog.section(changelog, version)
        self.assertRegex(changelog, rf"(?m)^## \[{re.escape(version)}\] - [0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}$",
                         f"CHANGELOG.md needs a dated section for {version}")

    def test_baseline_loader_rejects_tampered_or_incomplete_pins(self):
        import deb_baseline

        baseline = self.live_baseline
        amd64 = baseline["amd64"]

        def without(mapping, key):
            return {name: value for name, value in mapping.items() if name != key}

        invalid = {
            "truncated": self.raw_baseline[:len(self.raw_baseline) // 2],
            "not an object": b"[]",
            "extra key": baseline | {"note": "unreviewed"},
            "missing commit": without(baseline, "commit"),
            "tag without v": baseline | {"tag": baseline["tag"][1:]},
            "tag moved without its assets": baseline | {"tag": "v9.9.9"},
            "uppercase commit": baseline | {"commit": baseline["commit"].upper()},
            "amd64 as a list": baseline | {"amd64": list(amd64.values())},
            "extra amd64 key": baseline | {"amd64": amd64 | {"sig": "unreviewed"}},
            "missing amd64 tar_sha256": baseline | {"amd64": without(amd64, "tar_sha256")},
            "uppercase digest": baseline | {"amd64": amd64 | {"deb_sha256": amd64["deb_sha256"].upper()}},
            "short digest": baseline | {"amd64": amd64 | {"tar_sha256": amd64["tar_sha256"][:-1]}},
            "prefixed digest": baseline | {"amd64": amd64 | {"deb_sha256": f'sha256:{amd64["deb_sha256"]}'}},
            "null digest": baseline | {"amd64": amd64 | {"tar_sha256": None}},
        }
        for case, data in invalid.items():
            with self.subTest(case=case), self.assertRaisesRegex(ValueError, "Debian upgrade baseline"):
                deb_baseline.load_baseline(data if isinstance(data, bytes) else json.dumps(data).encode())

    def test_baseline_cli_requires_a_debian_arch_for_pins_and_fetch(self):
        import deb_baseline

        major, minor, patch_level = self.live_baseline["tag"][1:].split(".")
        fetch_args = [f"{major}.{minor}.{int(patch_level) + 1}", str(self.temp)]
        for command, args in (("pins", []), ("fetch", fetch_args)):
            for arch_args in ([], ["--arch", "aarch64"], ["--arch", "x86_64"]):
                with (self.subTest(command=command, arch_args=arch_args),
                      patch.object(sys, "argv", ["deb_baseline.py", command, *arch_args, *args]),
                      patch.object(deb_baseline, "fetch") as fetch, patch("sys.stderr", new_callable=StringIO) as stderr,
                      self.assertRaises(SystemExit) as error):
                    deb_baseline.main()
                self.assertEqual(error.exception.code, 2)
                self.assertIn("--arch", stderr.getvalue())
                fetch.assert_not_called()
        for arch in DEB_ARCHES.values():
            pins = baseline_pins(arch, baseline=self.live_baseline)
            with (self.subTest(command="pins", arch=arch), redirect_stdout(StringIO()) as stdout,
                  patch.object(sys, "argv", ["deb_baseline.py", "pins", "--arch", arch])):
                deb_baseline.main()
                self.assertEqual(stdout.getvalue(), f'{pins["tag"]}\t{pins["commit"]}\n')
            with (self.subTest(command="fetch", arch=arch), patch.object(deb_baseline, "fetch") as fetch,
                  patch.object(sys, "argv", ["deb_baseline.py", "fetch", "--arch", arch, *fetch_args])):
                deb_baseline.main()
                fetch.assert_called_once_with(pins, self.temp, arch)

    def test_only_verified_baseline_assets_leave_staging(self):
        for host, arch in DEB_ARCHES.items():
            with self.subTest(arch=arch):
                self.check_verified_baseline_assets(host, arch)

    def check_verified_baseline_assets(self, host, arch):
        import deb_baseline
        import release_verify as verify

        pins = baseline_pins(arch, baseline=self.live_baseline)
        other_deb = self.live_baseline["arm64" if arch == "amd64" else "amd64"]["deb"]
        version = pins["tag"][1:]
        deb_manifest = deb_manifest_name(version, arch)
        tar_manifest = manifest_name(version, host)
        published = {name: name.encode() for name in (
            pins["deb"], pins["tar"], f"{deb_manifest}.sigstore.json", f"{tar_manifest}.sigstore.json",
        )}
        for kind in ("deb", "tar"):
            pins[f"{kind}_sha256"] = hashlib.sha256(published[pins[kind]]).hexdigest()

        common = dict(version=version, commit=pins["commit"], min_glibc="2.39")

        def download(name, url, output, limit):
            self.assertEqual(url, f'https://github.com/zzwong/rex-ox/releases/download/{pins["tag"]}')
            if case == "missing bundle" and name == f"{deb_manifest}.sigstore.json":
                raise ValueError(f"Could not download {name}.")
            if name == deb_manifest:
                data = encode_deb_manifest(**common, arch=arch, sha256=pins["deb_sha256"],
                                           tar_sha256="f" * 64 if case == "wrong signed tar digest" else pins["tar_sha256"])
                if case == "wrong signed asset":
                    data = data.replace(pins["deb"].encode(), other_deb.encode())
            elif name == tar_manifest:
                fields = common | ({"commit": "f" * 40} if case == "wrong commit" else {})
                data = encode_manifest(**fields, arch=host, digests={"tar": pins["tar_sha256"], "rpm": "f" * 64})
            else:
                data = b"wrong bytes" if case == "wrong digest" and name == pins["deb"] else published[name]
            output.write_bytes(data)

        def authenticate(manifest, bundle, tag, root, *, commit):
            self.assertEqual((tag, root, commit), (pins["tag"], deb_baseline.ROOT, pins["commit"]))
            self.assertEqual(bundle.read_bytes(), published[f"{manifest.name}.sigstore.json"])
            if case == "failed verification" and manifest.name == tar_manifest:
                raise ValueError(verify.BUNDLE_ERROR)

        for case, message in (("wrong digest", "SHA-256"), ("missing bundle", "Could not download"),
                              ("wrong commit", "does not match the requested release"), ("failed verification", verify.BUNDLE_ERROR),
                              ("wrong signed tar digest", "source tarball checksum"),
                              ("wrong signed asset", "package kind, name or checksum is invalid"), ("pass", None)):
            with self.subTest(case=case):
                output = self.temp / arch / case
                output.mkdir(parents=True)
                with (patch.object(deb_baseline, "download", side_effect=download),
                      patch.object(deb_baseline, "verify_blob", side_effect=authenticate),
                      patch.object(deb_baseline, "fetch_tag") as fetch_tag):
                    if message:
                        with self.assertRaises(ValueError) as error:
                            deb_baseline.fetch(pins, output, arch)
                        self.assertIn(message, str(error.exception))
                        self.assertEqual(list(output.iterdir()), [])
                        fetch_tag.assert_not_called()
                    else:
                        deb_baseline.fetch(pins, output, arch)
                        fetch_tag.assert_called_once_with(pins)
                        self.assertEqual({path.name: path.read_bytes() for path in output.iterdir()},
                                         {pins[kind]: published[pins[kind]] for kind in ("deb", "tar")})


class PrepareManifestsTests(HandoffTest):
    def setUp(self):
        super().setUp()
        self.x86 = self.temp / "handoffs/x86_64"
        self.arm = self.temp / "handoffs/aarch64"
        self.x86_download = self.temp / "candidate-downloads/x86_64/artifact"
        self.arm_download = self.temp / "candidate-downloads/aarch64/artifact"
        self.manifests = self.temp / "candidate-manifests"
        self.scripts = stage_baseline_scripts(self.temp)
        self.output = Path(self.env["GITHUB_OUTPUT"])
        self.summary = Path(self.env["GITHUB_STEP_SUMMARY"])
        self.env |= {"RUNNER_TEMP": str(self.temp), "X86_ID": "100", "ARM_ID": "101"}
        for directory, download, arch, prefix, floor in ((self.x86, self.x86_download, "x86_64", "X86", "2.38"),
                                                          (self.arm, self.arm_download, "aarch64", "ARM", "2.39")):
            directory.mkdir(parents=True)
            download.parent.mkdir(parents=True)
            self.stage_handoff(directory, arch)
            outputs = self.temp / prefix
            receipt.record(directory, self.env | {"ARCH": arch, "GLIBC": floor, "GITHUB_OUTPUT": str(outputs)})
            fields = dict(line.split("=", 1) for line in outputs.read_text().splitlines()[:3])
            self.env[f"{prefix}_RECEIPT"] = fields["receipt-sha"]
            self.env[f"{prefix}_GLIBC"] = fields["glibc"]
            self.env[f"{prefix}_DIGEST"] = self.archive(directory, download)

    @staticmethod
    def archive(directory, download):
        with ZipFile(download, "w") as archive:
            for path in sorted(directory.iterdir()):
                archive.write(path, path.name)
        return hashlib.sha256(download.read_bytes()).hexdigest()

    def prepare(self, *paths, success=True, message=None, **changes):
        if paths:
            command = [sys.executable, "-I", "-B", self.scripts / "prepare-manifests.py", *paths]
        else:
            action = (ROOT / ".github/actions/verify-release/action.yml").read_text()
            step = action.split("      id: manifests\n", 1)[1].split("\n    - ", 1)[0]
            command = ["bash", "-eo", "pipefail", "-c", textwrap.dedent(step.split("      run: |\n", 1)[1])]
        result = subprocess.run(command, env=self.env | changes, cwd=self.temp, text=True, capture_output=True)
        self.assertEqual(result.returncode == 0, success, result.stdout + result.stderr)
        if message:
            self.assertIn(message, result.stderr)

    def test_all_four_manifests_bind_all_six_packages_and_keep_handoffs_unchanged(self):
        snapshot = {path: path.read_bytes() for directory in (self.x86, self.arm) for path in directory.iterdir()}
        archives = {path: path.read_bytes() for path in (self.x86_download, self.arm_download)}
        self.prepare()
        self.assertEqual(self.manifests.stat().st_mode & 0o777, 0o700)
        x86, arm = (f"rex-ox-1.2.3-linux-{arch}.manifest-v1.json" for arch in ("x86_64", "aarch64"))
        deb = "rex-ox-1.2.3-linux-amd64.deb-manifest-v1.json"
        names = {"x86": x86, "arm": arm, "deb": deb, "arm-deb": ARM_DEB_MANIFEST}
        staged_summary = self.manifests / "summary.md"
        self.assertEqual({file.name for file in self.manifests.iterdir()}, set(names.values()) | {staged_summary.name})
        self.assertEqual({path: path.read_bytes() for directory in (self.x86, self.arm) for path in directory.iterdir()},
                         snapshot)
        self.assertEqual({path: path.read_bytes() for path in archives}, archives)
        fields = self.output.read_text().splitlines()
        outputs = dict(line.split("=", 1) for line in fields[:4])
        self.assertEqual(set(outputs), {f"{key}-manifest-sha" for key in names})
        self.assertEqual(fields[4], "files<<MANIFEST_FILES")
        self.assertCountEqual(fields[5:-1], [str(self.manifests / name) for name in names.values()])
        self.assertEqual(fields[-1], "MANIFEST_FILES")
        self.assertFalse(self.summary.exists())
        summary = staged_summary.read_text()
        self.assertIn("Both package handoffs passed verification", summary)
        self.assertIn("Build run 145, attempt 2", summary)
        self.assertIn("Tag CI run 123, attempt 4", summary)
        self.assertIn("refs/tags/v1.2.3", summary)
        self.assertIn(self.env["PACKAGE_SHA"], summary)
        documents = {}
        for key, name in names.items():
            raw = (self.manifests / name).read_bytes()
            digest = hashlib.sha256(raw).hexdigest()
            self.assertEqual(outputs[f"{key}-manifest-sha"], digest)
            self.assertIn(f"`{name}` | `{digest}`", summary)
            documents[key] = json.loads(raw)
        for directory, key, deb_key, floor, arch, deb_arch in (
                (self.x86, "x86", "deb", "2.38", "x86_64", "amd64"),
                (self.arm, "arm", "arm-deb", "2.39", "aarch64", "arm64")):
            tar, rpm = documents[key]["assets"]
            deb_document = documents[deb_key]
            self.assertEqual((documents[key]["arch"], deb_document["arch"]), (arch, deb_arch))
            for record, kind, name in (
                    (tar, "tar", f"rex-ox-1.2.3-linux-{arch}.tar.gz"),
                    (rpm, "rpm", f"rex-ox-1.2.3-1.{arch}.rpm"),
                    (deb_document["asset"], "deb", f"rex-ox_1.2.3-1_{deb_arch}.deb")):
                self.assertEqual((record["kind"], record["name"], record["min_glibc"]), (kind, name, floor))
                self.assertEqual(record["sha256"], hashlib.sha256(snapshot[directory / name]).hexdigest())
            self.assertEqual(deb_document["tar_sha256"], tar["sha256"])
        self.prepare(success=False, message="already exists")
        self.assertEqual(self.output.read_text().splitlines(), fields)
        self.assertEqual(staged_summary.read_text(), summary)
        self.assertFalse(self.summary.exists())

    def test_rejects_overlap_path_aliases_and_an_existing_output(self):
        self.manifests.mkdir()
        existing = self.manifests / "preserve"
        existing.write_bytes(b"fixture")
        x86, arm = self.x86_download.parent, self.arm_download.parent
        for output in (x86 / "nested", arm / "nested", x86.parent, self.manifests):
            with self.subTest(output=output):
                self.prepare(x86, arm, output, success=False)
        alias = self.temp / "output-link"
        alias.symlink_to(x86, target_is_directory=True)
        self.prepare(x86, arm, alias / "nested", success=False)
        self.assertEqual(existing.read_bytes(), b"fixture")
        self.assertFalse(self.output.exists())

    def test_rejects_incomplete_or_mismatched_inputs_without_creating_output(self):
        for field, wrong in (("GITHUB_RUN_ID", "146"), ("GITHUB_RUN_ATTEMPT", "1"), ("CI_RUN", "124"),
                             ("CI_ATTEMPT", "3"), ("TAG", "v1.2.4"), ("GITHUB_SHA", "f" * 40),
                             ("GITHUB_WORKFLOW_SHA", "f" * 40), ("ARM_GLIBC", "2.37"),
                             ("X86_RECEIPT", "f" * 64), ("ARM_RECEIPT", "f" * 64)):
            with self.subTest(field=field):
                self.prepare(success=False, **{field: wrong})
        x86, arm = self.x86_download.parent, self.arm_download.parent
        self.prepare(arm, x86, self.manifests, success=False)
        self.prepare(x86, self.temp / "missing", self.manifests, success=False)
        for name in ("rex-ox-1.2.3-linux-aarch64.tar.gz", "SHA256SUMS-aarch64",
                     "rex-ox-1.2.3-1.aarch64.rpm", "rex-ox-1.2.3-1.aarch64.rpm.sha256",
                     "rex-ox_1.2.3-1_arm64.deb", "rex-ox_1.2.3-1_arm64.deb.sha256", receipt.DEB_QUALIFICATION):
            with self.subTest(name=name):
                path = self.arm / name
                data = path.read_bytes()
                message = "does not match its package"
                if name == receipt.DEB_QUALIFICATION:
                    path.write_bytes(data.replace(b'"execution": "native"', b'"execution": "emulated"'))
                    message = "Invalid metadata in the Debian qualification record"
                else:
                    path.write_bytes(b"f" + data[1:])
                changed = self.archive(self.arm, self.arm_download)
                self.prepare(success=False, message="does not match the build job's artifact digest")
                self.prepare(success=False, message=message, ARM_DIGEST=changed)
                path.write_bytes(data)
        self.assertFalse(self.manifests.exists())
        self.assertFalse(self.output.exists())
        self.assertFalse(self.summary.exists())

    def test_rejects_unexpected_zip_entries_even_with_matching_envelope_digest(self):
        for name in ("nested/extra", "extra.txt", "SHA256SUMS-aarch64"):
            with self.subTest(name=name):
                self.archive(self.arm, self.arm_download)
                with ZipFile(self.arm_download, "a") as archive:
                    if name == "SHA256SUMS-aarch64":
                        with self.assertWarns(UserWarning):
                            archive.writestr(name, b"duplicate entry")
                    else:
                        archive.writestr(name, b"unexpected entry")
                self.prepare(success=False, message="Wrong package file set in the downloaded archive",
                             ARM_DIGEST=hashlib.sha256(self.arm_download.read_bytes()).hexdigest())
        with ZipFile(self.arm_download, "w") as archive:
            for path in sorted(self.arm.iterdir()):
                if path.name == "SHA256SUMS-aarch64":
                    link = ZipInfo(path.name)
                    link.create_system = 3
                    link.external_attr = 0o120777 << 16
                    archive.writestr(link, b"another-file")
                else:
                    archive.write(path, path.name)
        self.prepare(success=False, message="Expected uncompressed regular package files",
                     ARM_DIGEST=hashlib.sha256(self.arm_download.read_bytes()).hexdigest())
        self.assertFalse(self.manifests.exists())


class TagCITests(ScratchTest):
    sha = "a" * 40
    tag = "v1.2.3"
    repo = {"full_name": "zzwong/rex-ox"}
    ci_run = dict(id=123, run_number=10, run_attempt=2, head_sha=sha, head_branch=tag, event="push",
                  status="completed", conclusion="success", run_started_at="2026-01-01T00:00:00Z",
                  path=".github/workflows/ci.yml",
                  repository=repo, head_repository=repo)

    @staticmethod
    def pages(key, *pages):
        count = sum(map(len, pages))
        return json.dumps([{"total_count": count, key: page} for page in pages])

    def setUp(self):
        super().setUp()
        self.jobs = [dict(name=name, run_id=123, run_attempt=2, head_sha=self.sha, status="completed",
                          conclusion="success", completed_at="2026-01-01T00:00:01Z")
                     for name in ("checks", "dependencies")]
        dispatch = {"id": 321, "head_sha": self.sha, "event": "workflow_dispatch", "created_at": "2026-01-01T00:00:02Z",
                    "run_started_at": "2026-01-01T00:00:04Z", "run_attempt": 2}
        self.env |= {"GH_TOKEN": "fixture", "GITHUB_RUN_ID": "321", "DISPATCH": json.dumps(dispatch),
                     "CI_SHA": self.sha, "CI_CURRENT": json.dumps(self.ci_run),
                     "CI_LIST": self.pages("workflow_runs", [self.ci_run]), "CI_AGAIN": "",
                     "CI_JOBS": self.pages("jobs", self.jobs)}
        self.stub("gh", '''
[[ $GH_TOKEN == fixture && $1 == api && $2 == --hostname && $3 == github.com && $4 == --method && $5 == GET ]]
shift 5
case ${*: -1} in
    'repos/zzwong/rex-ox/actions/runs/321')
        [[ $# == 1 ]]
        printf '%s\\n' "$DISPATCH" ;;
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

    def check_ci(self, tag=None, sha=None, *, admitted=(), success=True, pin=False):
        (self.temp / "ci-listed").unlink(missing_ok=True)
        options = ["--pin"] if pin else []
        return self.invoke("require-tag-ci.sh", *options, tag or self.tag, sha or self.sha, *admitted, success=success)

    def test_pins_latest_run_and_current_attempt_across_pages(self):
        older = self.ci_run | {"run_number": 9, "id": 122, "run_attempt": 5}
        self.env["CI_LIST"] = self.pages("workflow_runs", [older], [self.ci_run])
        self.env["CI_JOBS"] = self.pages("jobs", self.jobs[:1], self.jobs[1:])
        self.check_ci()
        self.assertEqual(Path(self.env["GITHUB_OUTPUT"]).read_text(), "ci_run=123\nci_attempt=2\n")
        self.assertIn("/actions/runs/123/attempts/2", Path(self.env["GITHUB_STEP_SUMMARY"]).read_text())

    def test_accepts_qualified_candidate_workflow_path(self):
        tag = "v1.2.3-rc.7"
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
                    {"conclusion": "cancelled"}, {"completed_at": None}, {"run_attempt": 3}, {"run_attempt": None}, {"run_id": 124}, {"head_sha": "b" * 40}):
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

    def test_can_pin_pending_ci_but_not_authorize_manifests_until_both_jobs_pass(self):
        for status in ("queued", "in_progress"):
            with self.subTest(status=status):
                run = self.ci_run | {"status": status, "conclusion": None}
                self.env |= {"CI_LIST": self.pages("workflow_runs", [run]), "CI_CURRENT": json.dumps(run),
                             "CI_JOBS": self.pages("jobs", [])}
                self.check_ci(pin=True)
                self.assertIn("pinned for build only", Path(self.env["GITHUB_STEP_SUMMARY"]).read_text())
                Path(self.env["GITHUB_OUTPUT"]).unlink()
                self.check_ci(admitted=("123", "2"), success=False)
        self.env |= {"CI_LIST": self.pages("workflow_runs", [self.ci_run]), "CI_CURRENT": json.dumps(self.ci_run)}
        self.check_ci(admitted=("123", "2"), success=False)
        self.env["CI_JOBS"] = self.pages("jobs", [job | {"completed_at": "2026-01-01T00:00:05Z"} for job in self.jobs])
        self.check_ci(admitted=("123", "2"))

    def test_pin_refuses_unsuccessful_or_changed_attempts(self):
        for conclusion in ("failure", "skipped", "cancelled", None):
            with self.subTest(conclusion=conclusion):
                run = self.ci_run | {"conclusion": conclusion}
                self.env |= {"CI_LIST": self.pages("workflow_runs", [run]), "CI_CURRENT": json.dumps(run)}
                self.check_ci(pin=True, success=False)
        self.env["CI_LIST"] = self.pages("workflow_runs", [self.ci_run])
        self.env["CI_CURRENT"] = json.dumps(self.ci_run | {"run_attempt": 3})
        self.check_ci(pin=True, success=False)

    def test_full_rerun_cannot_admit_ci_started_after_original_dispatch(self):
        for start in ("2026-01-01T00:00:02Z", "2026-01-01T00:00:03Z", None):
            with self.subTest(start=start):
                run = self.ci_run | {"run_started_at": start}
                self.env |= {"CI_LIST": self.pages("workflow_runs", [run]), "CI_CURRENT": json.dumps(run)}
                self.check_ci(pin=True, success=False)
                self.check_ci(admitted=("123", "2"), success=False)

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
                         ("v1.2.03", self.sha), ("v1.0.0-rc.1", self.sha), ("v1.2.3-rc.0", self.sha), ("v1.2.3-rc.1000", self.sha),
                         ("rehearsal-linux-007", self.sha), ("v1.2.3", self.sha[:12])):
            self.check_ci(tag, sha, success=False)
        self.env["GH_TOKEN"] = ""
        self.assertIn("Actions read token", self.check_ci(success=False).stderr)


class SigningTests(ScratchTest):
    def setUp(self):
        super().setUp()
        self.release = self.temp / "scripts/release"
        self.release.mkdir(parents=True)
        for name in ("sign-manifests.sh", "check-proofs.py", "require-tag-ci.sh", "sigstore.py", "sigstore-trusted-root.json",
                     "sigstore-signing-config.json"):
            shutil.copyfile(SCRIPTS / name, self.release / name)
        for module in ("release_verify", "release_manifest", "release_payload"):
            shutil.copyfile(SCRIPTS.parent / f"{module}.py", self.release.parent / f"{module}.py")
        self.tag, self.sha = "v1.2.3-rc.7", "a" * 40
        ref = f"refs/tags/{self.tag}"
        self.runner = self.temp / "runner"
        self.runner.mkdir()
        self.scratch = self.runner / "release-sign.fixture1"
        self.recording = self.scratch / "signed"
        self.scratch.mkdir(mode=0o700)
        download = self.scratch / "download"
        download.mkdir()
        self.zip = download / "manifest.zip"
        common = dict(version="1.2.3", commit=self.sha, min_glibc="2.39")
        self.docs = {
            "X86": (manifest_name("1.2.3", "x86_64"), encode_manifest(
                **common, arch="x86_64", digests={"tar": "1" * 64, "rpm": "2" * 64})),
            "ARM": (manifest_name("1.2.3", "aarch64"), encode_manifest(
                **common, arch="aarch64", digests={"tar": "3" * 64, "rpm": "5" * 64})),
            "DEB": (deb_manifest_name("1.2.3"), encode_deb_manifest(**common, tar_sha256="1" * 64, sha256="4" * 64)),
            "ARM_DEB": (ARM_DEB_MANIFEST, encode_deb_manifest(
                **common, arch="arm64", tar_sha256="3" * 64, sha256="6" * 64)),
        }
        self.env |= {
            "RUNNER_TEMP": str(self.runner), "SIGSTORE_ID_TOKEN": "must-not-be-inherited",
            "GH_TOKEN": "fixture", "GITHUB_REPOSITORY": "zzwong/rex-ox", "GITHUB_SERVER_URL": "https://github.com",
            "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF_TYPE": "tag", "GITHUB_REF_PROTECTED": "true",
            "GITHUB_REF": ref, "GITHUB_WORKFLOW_REF": f"zzwong/rex-ox/.github/workflows/release-linux.yml@{ref}",
            "GITHUB_SHA": self.sha, "GITHUB_WORKFLOW_SHA": self.sha, "GITHUB_RUN_ID": "321", "GITHUB_RUN_ATTEMPT": "2",
            "TAG": self.tag, "SOURCE_SHA": self.sha, "SOURCE_ATTEMPT": "2", "VERSION": "1.2.3",
            "CI_RUN": "123", "CI_ATTEMPT": "2", "MANIFEST_ID": "501", "ENABLE_RELEASE_SIGNING": "true",
            "ACTIONS_ID_TOKEN_REQUEST_URL": "https://oidc.example.invalid/", "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "oidc-fixture",
        } | {f"{label}_MANIFEST_SHA": hashlib.sha256(raw).hexdigest() for label, (_, raw) in self.docs.items()}
        dispatcher = dict(id=321, run_attempt=2, head_sha=self.sha, event="workflow_dispatch", status="in_progress",
                          created_at="2026-01-01T00:00:02Z")
        self.candidate = dict(name="Verify packages and prepare unsigned manifests", run_attempt=2,
                              head_sha=self.sha, run_id=321, status="completed", conclusion="success")
        ci = TagCITests.ci_run | {"head_branch": self.tag}
        self.env |= {"DISPATCH": json.dumps(dispatcher), "CANDIDATE_JOBS": self.candidate_jobs(self.candidate),
                     "CI_CURRENT": json.dumps(ci), "CI_LIST": TagCITests.pages("workflow_runs", [ci]),
                     "CI_JOBS": TagCITests.pages("jobs", [dict(name=name, run_id=123, run_attempt=2, head_sha=self.sha,
                                                              status="completed", conclusion="success",
                                                              completed_at="2026-01-01T00:00:01Z")
                                                         for name in ("checks", "dependencies")])}
        self.make_archive()
        self.environment = dict(name="release-sign", id=77, can_admins_bypass=False,
                                deployment_branch_policy=dict(custom_branch_policies=True, protected_branches=False),
                                protection_rules=[dict(type="required_reviewers", prevent_self_review=False,
                                                       reviewers=[dict(type="User", reviewer=dict(id=38))])])
        self.tag_policy = dict(total_count=1, branch_policies=[dict(type="tag", name="v*")])
        self.review = dict(state="approved", user=dict(id=38), environments=[dict(id=77, name="release-sign")])
        self.env |= dict(ENVIRONMENT=json.dumps(self.environment), TAG_POLICY=json.dumps(self.tag_policy),
                         REVIEWS=json.dumps([self.review]))
        self.stub("gh", '''
[[ $GH_TOKEN == fixture && -z ${ACTIONS_ID_TOKEN_REQUEST_TOKEN:-} && $1 == api &&
   $2 == --hostname && $3 == github.com && $4 == --method && $5 == GET ]]
case ${*: -1} in
    'repos/zzwong/rex-ox/environments/release-sign') printf '%s\\n' "$ENVIRONMENT" ;;
    'repos/zzwong/rex-ox/environments/release-sign/deployment-branch-policies') printf '%s\\n' "$TAG_POLICY" ;;
    'repos/zzwong/rex-ox/actions/runs/321/approvals') printf '%s\\n' "$REVIEWS" ;;
    'repos/zzwong/rex-ox/actions/runs/321') printf '%s\\n' "$DISPATCH" ;;
    'repos/zzwong/rex-ox/actions/runs/321/attempts/2/jobs?per_page=100') printf '%s\\n' "$CANDIDATE_JOBS" ;;
    'repos/zzwong/rex-ox/actions/artifacts/501') printf '%s\\n' "$ARTIFACT" ;;
    'repos/zzwong/rex-ox/actions/runs/123') printf '%s\\n' "$CI_CURRENT" ;;
    'repos/zzwong/rex-ox/actions/workflows/ci.yml/runs?per_page=100&event=push&head_sha='"$SOURCE_SHA")
        printf '%s\\n' "$CI_LIST" ;;
    'repos/zzwong/rex-ox/actions/runs/123/attempts/2/jobs?per_page=100') printf '%s\\n' "$CI_JOBS" ;;
    *) exit 98 ;;
esac
''')
        # These fixtures replace transport and signing only. The repository's
        # archive, attempt and CI validation all run without modification.
        (self.release / "approved-source.sh").write_text('''
set -eu
[[ $# == 1 && $1 == "$SOURCE_SHA" && -z ${ACTIONS_ID_TOKEN_REQUEST_TOKEN:-} ]]
[[ ! ${TAG_MOVED:-} ]] || { echo 'The live tag moved.' >&2; exit 1; }
''')
        self.stub("cosign", r'''
[[ $# == 10 && $1 == sign-blob && $2 == --yes && $3 == --signing-config && $4 == "$HOME/sigstore-signing-config.json" &&
   $5 == --trusted-root && $6 == "$HOME/sigstore-trusted-root.json" && $7 == --bundle && $8 == "${10}.sigstore.json" && $9 == -- ]]
[[ $ACTIONS_ID_TOKEN_REQUEST_TOKEN == oidc-fixture && -z ${GH_TOKEN:-} && -z ${SIGSTORE_ID_TOKEN:-} ]]
[[ $(stat -c %a .) == 700 && $(stat -c %a "${10}") == 400 && $(stat -c %a "$4") == 400 && $(stat -c %a "$6") == 400 ]]
sha256sum -- "${10}" >> "$HOME/signed"
printf '%s\\n' '{"verificationMaterial":{"tlogEntries":[{"logIndex":"12345","canonicalizedBody":"must-not-be-logged"}]}}' > "$8"
''')

    @staticmethod
    def candidate_jobs(*jobs):
        return json.dumps({"jobs": jobs, "total_count": len(jobs)})

    def make_archive(self, replacements=None, extra=None, omit=None):
        replacements = replacements or {}
        with ZipFile(self.zip, "w") as archive:
            for label, (name, raw) in self.docs.items():
                if label == omit:
                    continue
                entry = ZipInfo(name)
                entry.create_system = 3
                entry.external_attr = 0o100600 << 16
                archive.writestr(entry, replacements.get(label, raw))
            if extra:
                archive.writestr(extra, b"unexpected")
        self.env["MANIFEST_DIGEST"] = hashlib.sha256(self.zip.read_bytes()).hexdigest()
        self.artifact = dict(id=501, digest=f"sha256:{self.env['MANIFEST_DIGEST']}",
                             name=f"linux-manifests-{self.sha}-attempt-2", expired=False,
                             size_in_bytes=self.zip.stat().st_size, workflow_run=dict(id=321, head_sha=self.sha))
        self.env["ARTIFACT"] = json.dumps(self.artifact)

    def signing(self, operation, *, success=False, message=None, **overrides):
        args = [] if operation == "preflight" else [self.scratch]
        if operation == "environment":
            args = ["release"]
            overrides = {"ACTIONS_ID_TOKEN_REQUEST_TOKEN": ""} | overrides
        result = subprocess.run(["bash", self.release / "sign-manifests.sh", operation, *args],
                                env=self.env | overrides, cwd=self.cwd, capture_output=True, text=True, timeout=8)
        self.assertEqual(result.returncode == 0, success, result.stderr)
        if message:
            self.assertIn(message, result.stderr)
        if not success and operation != "verify":
            self.assertFalse(self.recording.exists())
        if not success and operation == "sign":
            self.assertFalse((self.scratch / "documents").exists())
        if not success:
            self.assertFalse((self.scratch / "verified").exists())
        return result

    def test_approved_attempt_signs_all_four_manifests_and_never_uploads_unverified_proofs(self):
        self.signing("preflight", success=True)
        path = Path(Path(self.env["GITHUB_OUTPUT"]).read_text().strip().split("=", 1)[1])
        self.assertEqual(path.stat().st_mode & 0o777, 0o700)
        self.zip.parent.rename(path / "download")
        self.scratch = path
        self.recording = path / "signed"
        self.signing("sign", success=True)
        self.assertCountEqual(self.recording.read_text().splitlines(),
                              [f"{hashlib.sha256(raw).hexdigest()}  {name}" for name, raw in self.docs.values()])
        for filename in ("sigstore-signing-config.json", "sigstore-trusted-root.json"):
            self.assertEqual((path / filename).read_bytes(), (self.release / filename).read_bytes())
        self.signing("verify", message="could not be verified")

    def test_missing_approval_flag_and_non_dispatch_context_stop_before_signing(self):
        for name, value in (("ACTIONS_ID_TOKEN_REQUEST_TOKEN", ""), ("ENABLE_RELEASE_SIGNING", ""),
                            ("ENABLE_RELEASE_SIGNING", "TRUE"), ("GITHUB_REF_TYPE", "branch"), ("GITHUB_EVENT_NAME", "push"),
                            ("GITHUB_EVENT_NAME", "pull_request"), ("GITHUB_REF_PROTECTED", "false"),
                            ("SOURCE_ATTEMPT", "1"), ("GITHUB_WORKFLOW_SHA", "b" * 40),
                            ("CI_RUN", "not-an-id"), ("MANIFEST_ID", "1/other"), ("ARM_MANIFEST_SHA", "foo"),
                            ("ARM_DEB_MANIFEST_SHA", ""), ("ARM_DEB_MANIFEST_SHA", "foo")):
            with self.subTest(name=name, value=value):
                self.signing("preflight", **{name: value})
                self.signing("sign", **{name: value})
        for tag in ("v1.2.3-rc.0", "v1.2.3-rc.1000", "v1.2.4-rc.1", "v1.2.3.1", "v1.0.0-rc.1"):
            ref = f"refs/tags/{tag}"
            self.signing("preflight", message="Signing requires", TAG=tag, GITHUB_REF=ref, VERSION="1.0.0" if "v1.0.0" in tag else "1.2.3",
                         GITHUB_WORKFLOW_REF=f"zzwong/rex-ox/.github/workflows/release-linux.yml@{ref}")

    def test_attempt_must_contain_current_success_and_the_bound_artifact(self):
        for job in (self.candidate | {"conclusion": "failure"}, self.candidate | {"run_attempt": 1}):
            self.signing("preflight", message="did not pass", CANDIDATE_JOBS=self.candidate_jobs(job))
        for change in (dict(id=999), dict(name="old-artifact"), dict(expired=True), dict(size_in_bytes=9999999),
                       dict(workflow_run={"id": 322, "head_sha": self.sha}), dict(digest=f"sha256:{'f' * 64}")):
            self.signing("preflight", message="approved manifest artifact", ARTIFACT=json.dumps(self.artifact | change))

    def test_absent_or_unprotected_environment_cannot_request_review_or_sign(self):
        self.signing("environment", success=True, REVIEWS="[]")
        self.signing("environment", message="required reviewer", ENVIRONMENT="{}")
        for changes in (dict(protection_rules=[]), dict(can_admins_bypass=True), dict(name="release-draft"),
                        dict(deployment_branch_policy=None)):
            with self.subTest(changes=changes):
                self.signing("preflight", message="required reviewer", ENVIRONMENT=json.dumps(self.environment | changes))
        for policies in ([], [{"name": "v*", "type": "branch"}], [{"name": "v1.*", "type": "tag"}]):
            with self.subTest(policies=policies):
                self.signing("preflight", message="tag pattern", TAG_POLICY=json.dumps(self.tag_policy | {"branch_policies": policies}))
        for response in ("[]", json.dumps([self.review | {"state": "rejected"}]),
                         json.dumps([self.review | {"user": {"id": 39}}]),
                         json.dumps([self.review | {"environments": [{"id": 78, "name": "release-sign"}]}])):
            with self.subTest(response=response):
                self.signing("preflight", message="no approval", REVIEWS=response)

    def test_changed_tag_or_ci_after_preflight_does_not_sign(self):
        self.signing("preflight", success=True)
        for field, value, message in (("TAG_MOVED", "1", "live tag moved"), ("CI_ATTEMPT", "1", "changed after admission"),
                                      ("CANDIDATE_JOBS", self.candidate_jobs(), "did not pass"),
                                      ("REVIEWS", "[]", "no approval")):
            with self.subTest(field=field):
                self.signing("sign", message=message, **{field: value})

    def test_signing_configuration_rejects_tsa_rekor_v2_and_changed_hash(self):
        path = self.release / "sigstore-signing-config.json"
        reviewed = path.read_bytes()
        config = json.loads(reviewed)
        with_tsa = config | {"tsaUrls": [{"url": "https://timestamp.example.invalid", "majorApiVersion": 1}]}
        with_v2 = config | {"rekorTlogUrls": [{"url": "https://log2025-1.rekor.sigstore.dev", "majorApiVersion": 2}]}
        for label, raw, error in (("TSA", json.dumps(with_tsa).encode(), "without a timestamp service"),
                                  ("Rekor v2", json.dumps(with_v2).encode(), "Rekor v1 only"),
                                  ("different bytes", reviewed + b"\n", "does not match the reviewed SHA-256")):
            with self.subTest(config=label):
                path.write_bytes(raw)
                self.signing("sign", message=error)

    def test_wrong_names_extra_file_and_changed_or_swapped_bytes_never_sign(self):
        approved = {key: self.env[key] for key in ("MANIFEST_DIGEST", "ARTIFACT")}
        self.make_archive({"ARM_DEB": self.docs["ARM_DEB"][1] + b"\n"})
        self.signing("sign", message="artifact SHA-256", **approved)
        self.signing("sign", message="differs from the approved SHA-256")
        self.make_archive({"ARM_DEB": self.docs["DEB"][1]})
        self.signing("sign", message="differs from the approved SHA-256")
        self.make_archive(extra="extra.txt")
        self.signing("sign", message="only the approved manifest names")
        self.make_archive(omit="ARM_DEB")
        self.signing("sign", message="only the approved manifest names")
        name, raw = self.docs["ARM_DEB"]
        self.docs["ARM_DEB"] = (f"../{name}", raw)
        self.make_archive()
        self.signing("sign", message="only the approved manifest names")

    def test_approved_debian_manifest_must_bind_its_tarball_before_signing(self):
        for key, arch in (("DEB", "amd64"), ("ARM_DEB", "arm64")):
            original = json.loads(self.docs[key][1])
            inputs = dict(version=original["version"], commit=self.sha, arch=arch, tar_sha256=original["tar_sha256"],
                          sha256=original["asset"]["sha256"], min_glibc=original["asset"]["min_glibc"])
            for changes in ({"tar_sha256": "7" * 64}, {"min_glibc": "2.38"}):
                with self.subTest(arch=arch, changes=changes):
                    raw = encode_deb_manifest(**(inputs | changes))
                    self.make_archive({key: raw})
                    self.signing("sign", message=f"{arch} Debian manifest does not match its tarball manifest",
                                 **{f"{key}_MANIFEST_SHA": hashlib.sha256(raw).hexdigest()})

    def test_approved_digests_do_not_allow_legacy_arm_or_swapped_debian_manifests(self):
        legacy = json.loads(self.docs["ARM"][1])
        legacy["assets"].pop()
        for key, raw, message in (
                ("ARM", json.dumps(legacy).encode(), "does not list the expected packages"),
                ("ARM_DEB", self.docs["DEB"][1], "does not match the requested release")):
            with self.subTest(key=key):
                self.make_archive({key: raw})
                self.signing("sign", message=message, **{f"{key}_MANIFEST_SHA": hashlib.sha256(raw).hexdigest()})

def load_draft():
    spec = importlib.util.spec_from_file_location("assemble_draft", SCRIPTS / "assemble-draft.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class PatchNotesTests(HandoffTest, ApprovalFixture):
    fixes = "### Fixed\n\n- Keep the selected match when you resize a pane."
    changelog = f"""# Changelog

See [stable recipe pins][pins].

[pins]: https://github.com/zzwong/rex-ox/blob/main/docs/releasing.md#stable-recipe-pins

## [Unreleased]

### Added

- Press the Menu key to open the pane menu.

## [1.2.3] - 2026-01-02

{fixes}

## [1.2.2] - 2026-01-01

### Added

- Install both clients with the Arch recipe.
"""

    def test_patch_and_candidate_show_only_the_dated_fixes(self):
        draft = load_draft()
        with chdir(self.cwd):
            changes = draft.release_changes("1.2.3", self.approved, self.env)
        x86, arm = (dict(arch=arch, glibc="2.39", qualification=receipt.qualification(arch))
                    for arch in ("x86_64", "aarch64"))
        for tag, boundary in (("v1.2.3", "## Install"), ("v1.2.3-rc.7", "Source commit: ")):
            with self.subTest(tag=tag):
                notes = draft.notes(tag, "1.2.3", self.approved, x86, arm, changes)
                self.assertIn(f"\n## What's new\n\n{self.fixes}\n\n{boundary}", notes)


class DraftFixture(HandoffTest, ApprovalFixture):
    changes = """### Added

- Show a sample tab.
  Keep its title visible.
- Usage example with a literal `<details>` tag.

```markdown
## [9.0.0] - 2026-01-01
```

    ~~~
    Indented code, not a fence.

<!--
## [1.2.2] - 2026-01-01
-->

## [Example](guide.md)

### Fixed

- Keep the sample pane open."""
    changelog = f"""# Changelog

## [Unreleased]

- Unreleased fixture change.

## [1.2.30] - 2026-01-03

- Different version with the same prefix.

## [1.2.3] - 2026-01-02

{changes}

## [1.2.2] - 2026-01-01

- Older fixture change.
"""

    def setUp(self):
        super().setUp()
        self.draft = load_draft()
        self.api = sys.modules["release_draft_api"]
        self.inputs = sys.modules["release_inputs"]
        self.runner = self.temp / "runner"
        self.runner.mkdir()
        self.scratch = self.runner / "release-draft.fixture1"
        self.responses_path = self.temp / "api-responses.json"
        self.queries = self.temp / "queries"
        self.env |= {"RUNNER_TEMP": str(self.runner), "SOURCE_SHA": self.approved, "PACKAGE_SHA": self.approved,
                     "GITHUB_SHA": self.approved, "GITHUB_WORKFLOW_SHA": self.approved, "GITHUB_REF_PROTECTED": "true",
                     "GITHUB_SERVER_URL": "https://github.com", "GITHUB_REPOSITORY": self.inputs.REPO,
                     "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF_TYPE": "tag", "GITHUB_JOB": "proof-check",
                     "SOURCE_ATTEMPT": "2", "X86_ATTEMPT": "2", "ARM_ATTEMPT": "2", "ENABLE_BINARY_DRAFTS": "true",
                     "RESPONSES": str(self.responses_path), "QUERIES": str(self.queries), "GH_TOKEN": "fixture-token"}
        self.stage_handoffs()
        self.requests = []
        self.uploads = {}
        self.fail_upload = None
        self.create_status = 201
        self.changed_asset_bytes = {}
        self.change_readback = lambda records: records
        self.last_listing = None
        self.draft_id = 601
        self.enterContext(chdir(self.cwd))
        self.stub("gh", '''
[[ $GH_TOKEN == fixture-token && $1 == api && $2 == --hostname && $3 == github.com && $4 == --method && $5 == GET ]]
shift 5
exec /usr/bin/python3 -I -B - "$@" <<'PY'
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
key = ' '.join(args)
with open(os.environ['QUERIES'], 'a') as stream:
    print(key, file=stream)
response = json.loads(Path(os.environ['RESPONSES']).read_text()).get(key)
if response is None:
    sys.exit('Unexpected API request: fixture-token')
print(json.dumps(response))
PY
''')

    def stage_handoffs(self, tag="v1.2.3", sign=None):
        ref = f"refs/tags/{tag}"
        self.env |= {"TAG": tag, "GITHUB_REF": ref,
                     "GITHUB_WORKFLOW_REF": f"{self.inputs.REPO}/{self.inputs.WORKFLOW}@{ref}"}
        shutil.rmtree(self.scratch, ignore_errors=True)
        downloads = self.scratch / "downloads"
        downloads.mkdir(parents=True)
        self.scratch.chmod(0o700)
        self.expected = {}
        handoffs = []
        for prefix, arch, floor in (("X86", "x86_64", "2.38"), ("ARM", "aarch64", "2.39")):
            handoff = downloads / prefix.lower()
            handoff.mkdir()
            with tempfile.TemporaryDirectory(dir=self.temp) as staging:
                directory = Path(staging)
                self.stage_handoff(directory, arch)
                data = receipt.record(directory, self.env | {"ARCH": arch, "GLIBC": floor, "GITHUB_OUTPUT": os.devnull})
                handoffs.append((data,))
                self.env[f"{prefix}_RECEIPT"] = receipt.sha256(directory / receipt.RECEIPT)
                self.env[f"{prefix}_GLIBC"] = floor
                assets, _ = receipt.handoff_limits(data, reading=True)
                self.expected.update({name: (directory / name).read_bytes() for name in (*assets, *assets.values())})
                archive = handoff / "files.zip"
                self.write_archive(archive, {file.name: file.read_bytes() for file in directory.iterdir()})
                self.env[f"{prefix}_DIGEST"] = receipt.sha256(archive)
        self.manifests, self.proof_files = {}, {}
        for label, name, raw, _, _ in self.draft.packages.manifest_documents(handoffs):
            proof = sign(raw, self.env) if sign else b"Synthetic fixture proof for " + hashlib.sha256(raw).digest()
            self.manifests[name] = raw
            self.proof_files[self.draft.proofs.proof_name(name)] = proof
            prefix = label.upper().replace("-", "_")
            self.env[f"{prefix}_MANIFEST_SHA"] = hashlib.sha256(raw).hexdigest()
            self.env[f"{prefix}_PROOF_SHA"] = hashlib.sha256(proof).hexdigest()
        self.write_metadata("MANIFEST", self.manifests)
        self.write_metadata("PROOF", self.proof_files)
        self.expected |= self.manifests | self.proof_files
        self.env |= {"X86_ID": "441", "ARM_ID": "442", "MANIFEST_ID": "443", "PROOF_ID": "444"}
        self.setup_responses()

    def write_metadata(self, prefix, content):
        location = self.scratch / "downloads" / prefix.lower()
        location.mkdir(exist_ok=True)
        self.write_archive(location / "files.zip", content)
        self.env[f"{prefix}_DIGEST"] = receipt.sha256(location / "files.zip")

    @staticmethod
    def write_archive(path, content):
        with ZipFile(path, "w") as archive:
            for name, data in sorted(content.items()):
                entry = ZipInfo(name)
                entry.create_system = 3
                entry.external_attr = 0o100600 << 16
                archive.writestr(entry, data)

    def setup_responses(self):
        base = self.inputs.ENDPOINT
        actions = base + "/actions"
        self.runs = actions + "/runs/145"
        self.jobs = self.runs + "/attempts/2/jobs?per_page=100"
        self.approvals = self.runs + "/approvals"
        self.environ = base + "/environments/release-draft"
        self.ci = actions + "/runs/123"
        self.listing = f"--paginate --slurp {base}/releases?per_page=100"
        self.repo_data = {"id": 831, "full_name": self.inputs.REPO}
        self.responses = {
            base + "/branches/main": self.branch,
            self.runs: dict(id=145, run_attempt=2, head_sha=self.approved, head_branch=self.env["TAG"],
                            event="workflow_dispatch", status="in_progress", created_at="2026-01-01T00:00:02Z",
                            path=self.inputs.WORKFLOW, repository=self.repo_data, head_repository=self.repo_data),
            self.environ: dict(name="release-draft", id=77, can_admins_bypass=False,
                               deployment_branch_policy=dict(custom_branch_policies=True, protected_branches=False),
                               protection_rules=[dict(type="required_reviewers", reviewers=[dict(type="User", reviewer=dict(id=38))])]),
            self.environ + "/deployment-branch-policies": dict(total_count=1, branch_policies=[dict(type="tag", name="v*")]),
            self.approvals: [dict(state="approved", user=dict(id=38), environments=[dict(id=77, name="release-draft")])],
            self.listing: [[dict(id=1, tag_name="v1.0.0", draft=False)]],
        }
        jobs = [dict(name=name, run_id=145, run_attempt=2, head_sha=self.approved, status="completed", conclusion="success")
                for name in ("approved-source", *self.inputs.PACKAGE_JOBS, self.inputs.CANDIDATE_JOB,
                             "Approve and sign the four manifests", self.inputs.PROOF_JOB)]
        self.responses[self.jobs] = {"total_count": len(jobs), "jobs": jobs}
        for identifier, digest, name in self.inputs.artifact_bindings(self.env, signed=True).values():
            self.responses[f"{actions}/artifacts/{identifier}"] = dict(id=identifier, name=name, expired=False,
                digest=f"sha256:{digest}", workflow_run=dict(id=145, head_sha=self.approved, repository_id=831, head_repository_id=831))
        ci = TagCITests.ci_run | dict(head_sha=self.approved, head_branch=self.env["TAG"], run_attempt=4)
        query = f"--paginate --slurp {actions}/workflows/ci.yml/runs?per_page=100&event=push&head_sha={self.approved}"
        self.responses[query] = [dict(total_count=1, workflow_runs=[ci])]
        self.responses[self.ci] = ci
        ci_jobs = [dict(name=name, run_id=123, run_attempt=4, head_sha=self.approved, status="completed", conclusion="success",
                        completed_at="2026-01-01T00:00:01Z") for name in ("checks", "dependencies")]
        self.responses[f"--paginate --slurp {self.ci}/attempts/4/jobs?per_page=100"] = [dict(total_count=2, jobs=ci_jobs)]
        self.save_responses()

    def save_responses(self):
        self.responses_path.write_text(json.dumps(self.responses))


class DraftTests(DraftFixture):
    fixture_proofs = True

    def setUp(self):
        super().setUp()
        # Network and fixture signatures are replaced here. The proof suite
        # runs this same assembly against real Cosign and a fixture authority.
        if self.fixture_proofs:
            self.enterContext(patch.object(self.draft.proofs, "verify_set", self.verify_fixture_proofs))
        self.enterContext(patch.object(self.api, "HTTPSConnection", self.connection))
        self.enterContext(patch.object(self.api, "api_get", self.record_listing))

    def verify_fixture_proofs(self, tag, version, commit, manifests, proofs, **kwargs):
        self.assertEqual((tag, version, commit), (self.env["TAG"], "1.2.3", self.approved))
        for name in self.manifests:
            expected = b"Synthetic fixture proof for " + hashlib.sha256((manifests / name).read_bytes()).digest()
            if (proofs / self.draft.proofs.proof_name(name)).read_bytes() != expected:
                raise ValueError("The fixture proof does not authenticate the manifest.")

    def connection(self, host, *, timeout):
        fixture = self

        class Response(BytesIO):
            def __init__(self, status, body, location=None):
                super().__init__(body if isinstance(body, bytes) else json.dumps(body).encode())
                self.status = status
                self.location = location

            def getheader(self, header, default):
                return self.location if header == "Location" and self.location else default

        class Connection:
            def request(self, method, path, *, body, headers):
                fixture.requests.append((method, host, path))
                if host in (fixture.api.API, fixture.api.UPLOADS):
                    fixture.assertEqual(headers.get("Authorization"), "Bearer fixture-token")
                else:
                    fixture.assertNotIn("Authorization", headers)
                endpoint = f"/{fixture.api.RELEASES}"
                if (method, host, path) == ("POST", fixture.api.API, endpoint):
                    fixture.assertEqual(fixture.queries.read_text().splitlines(), fixture.last_listing)
                    data = json.loads(body)
                    candidate = fixture.env["TAG"] != "v1.2.3"
                    fixture.assertEqual(set(data), {"tag_name", "target_commitish", "name", "body", "draft", "prerelease"}
                                        | ({"make_latest"} if candidate else set()))
                    fixture.assertIs(data["draft"], True)
                    fixture.assertIs(data["prerelease"], candidate)
                    fixture.assertEqual(data.get("make_latest", "false"), "false")
                    fixture.assertEqual(data["target_commitish"], fixture.approved)
                    if fixture.create_status not in (201, "timeout"):
                        self.response = Response(fixture.create_status, b"fixture-token: server response")
                        return
                    draft = data | {"id": fixture.draft_id, "assets": [], "html_url": "https://github.com/zzwong/rex-ox/releases/tag/untagged-0123456789abcdef"}
                    fixture.responses[f"{fixture.api.RELEASES}/{fixture.draft_id}"] = draft
                    fixture.responses[fixture.listing].append([draft])
                    if fixture.create_status == "timeout":
                        raise TimeoutError("fixture-token")
                    self.response = Response(201, draft)
                elif (method, host) == ("POST", fixture.api.UPLOADS):
                    prefix = f"{endpoint}/{fixture.draft_id}/assets?name="
                    fixture.assertTrue(path.startswith(prefix))
                    name = path.removeprefix(prefix)
                    fixture.assertIn(name, fixture.expected)
                    fixture.assertNotIn(name, fixture.uploads)
                    data = body.read()
                    fixture.assertEqual(data, fixture.expected[name])
                    fixture.assertEqual(headers["Content-Length"], str(len(data)))
                    index = len(fixture.uploads)
                    record = dict(id=1000 + index, name=name, state="uploaded", size=len(data),
                                  digest=f"sha256:{hashlib.sha256(data).hexdigest()}")
                    fixture.uploads[name] = record
                    if index == fixture.fail_upload:
                        raise TimeoutError("fixture-token")
                    self.response = Response(201, record)
                elif (method, host) == ("GET", fixture.api.API):
                    fixture.assertEqual(headers["Accept"], "application/octet-stream")
                    prefix = f"{endpoint}/assets/"
                    fixture.assertTrue(path.startswith(prefix))
                    identifier = int(path.removeprefix(prefix))
                    fixture.assertIn(identifier, {record["id"] for record in fixture.uploads.values()})
                    self.response = Response(302, b"", f"https://release-assets.githubusercontent.com/{identifier}?signature=fixture-token")
                elif (method, host) == ("GET", "release-assets.githubusercontent.com"):
                    names = {f"/{record['id']}?signature=fixture-token": name for name, record in fixture.uploads.items()}
                    fixture.assertIn(path, names)
                    name = names[path]
                    self.response = Response(200, fixture.changed_asset_bytes.get(name, fixture.expected[name]))
                else:
                    fixture.fail(f"Unexpected request: {method} {host} {path}")

            def getresponse(self):
                return self.response

            def close(self):
                pass

        return Connection()

    def record_listing(self, env, resource, *, paginate=False):
        if resource == f"releases/{self.draft_id}/assets?per_page=100":
            records = list(self.uploads.values())
            self.responses[f"--paginate --slurp {self.api.RELEASES}/{self.draft_id}/assets?per_page=100"] = [self.change_readback(records)]
        self.save_responses()
        result = self.inputs.api_get(env, resource, paginate=paginate)
        if resource == "releases?per_page=100":
            self.last_listing = self.queries.read_text().splitlines()
        return result

    def check(self):
        self.draft.finish(self.scratch, self.env, writing=False)
        outputs = dict(line.split("=", 1) for line in Path(self.env["GITHUB_OUTPUT"]).read_text().splitlines())
        self.assertEqual(outputs["attempt"], "2")
        self.assertEqual(outputs["draft-ready"], "true")
        self.env |= {"PROOF_ATTEMPT": outputs["attempt"], "REVIEW_SHA": outputs["review-sha"], "GITHUB_JOB": "draft"}
        # The write job starts fresh, with the same four archives and verifier.
        for path in ("x86_64", "aarch64", "manifests", "proofs"):
            shutil.rmtree(self.scratch / path)

    def write(self, **changes):
        self.save_responses()
        return self.draft.finish(self.scratch, self.env | changes, writing=True)

    def refused(self, message, **changes):
        with self.assertRaisesRegex(ValueError, message) as error:
            self.write(**changes)
        self.assertNotIn("fixture-token", str(error.exception))
        self.assertEqual(self.requests, [])
        self.assertEqual(self.uploads, {})

    def test_extracts_exact_version_section(self):
        self.assertEqual(self.draft.release_changes("1.2.3", self.approved, self.env), self.changes)

    def test_release_creates_once_and_audits_exact_named_bytes_and_public_notes(self):
        path = self.cwd / "CHANGELOG.md"
        path.write_text(self.changelog.replace(self.changes, "- Unapproved index entry."), encoding="utf-8")
        self.git("add", "CHANGELOG.md", root=self.cwd)
        path.write_text(self.changelog.replace(self.changes, "- Unapproved working tree entry."), encoding="utf-8")
        self.check()
        with redirect_stdout(StringIO()) as stdout:
            self.write()
        self.assertIn("draft release ID 601", stdout.getvalue())
        self.assertEqual(set(self.uploads), set(self.expected))
        self.assertEqual(len(self.uploads), RELEASE_ATTACHMENTS)
        self.assertEqual(len(self.requests), 1 + 3 * RELEASE_ATTACHMENTS)  # Create, then upload and read back via redirect.
        self.assertCountEqual(self.requests[1 + RELEASE_ATTACHMENTS::2], [
            ("GET", self.api.API, f"/{self.api.RELEASES}/assets/{record['id']}") for record in self.uploads.values()
        ])
        release = self.responses[f"{self.api.RELEASES}/{self.draft_id}"]
        self.assertEqual(release["name"], "Rex Ox v1.2.3")
        notes = release["body"]
        self.assertIn(f"\n## What's new\n\n{self.changes}\n\n## Install\n\n", notes)
        for text in ("fixture-token", str(self.temp), "actions/runs", "example.invalid"):
            self.assertNotIn(text, notes)
        summary = Path(self.env["GITHUB_STEP_SUMMARY"]).read_text()
        self.assertIn(f"Read-back passed for all {RELEASE_ATTACHMENTS} attachments", summary)
        self.assertIn(release["html_url"], summary)

    def test_refuses_recipient_notes_that_changed_after_review(self):
        self.check()
        changed = self.draft.RECIPIENT_VERIFICATION_NOTES + "\n\nUnreviewed fixture instructions."
        with patch.object(self.draft, "RECIPIENT_VERIFICATION_NOTES", changed):
            self.refused("no longer matches the reviewed environment, inputs, notes or attachments")

    def test_candidate_creates_a_prerelease_draft_that_is_never_latest(self):
        self.stage_handoffs("v1.2.3-rc.7")
        self.check()
        self.assertIn("Source: `v1.2.3-rc.7` (prerelease)", Path(self.env["GITHUB_STEP_SUMMARY"]).read_text())
        with redirect_stdout(StringIO()):
            self.write()
        release = self.responses[f"{self.api.RELEASES}/{self.draft_id}"]
        self.assertEqual((release["tag_name"], release["name"], release["prerelease"]), ("v1.2.3-rc.7", "Rex Ox v1.2.3-rc.7", True))
        notes = release["body"]
        self.assertTrue(notes.startswith("## Try this release candidate\n"))
        self.assertIn("/refs/tags/v1.2.3-rc.7/scripts/install.sh && sh install.sh --tarball --version v1.2.3-rc.7\n", notes)
        self.assertIn(f"\n## What's new\n\n{self.changes}\n\nSource commit: ", notes)
        self.assertIn("--source-ref refs/tags/v1.2.3-rc.7\n", notes)
        self.assertNotIn("## Install", notes)

    def test_read_back_refuses_a_changed_prerelease_flag(self):
        for tag in ("v1.2.3", "v1.2.3-rc.7"):
            with self.subTest(tag=tag):
                self.stage_handoffs(tag)
                self.check()
                self.requests, self.uploads, release = [], {}, self.responses
                self.change_readback = lambda records: release[f"{self.api.RELEASES}/{self.draft_id}"].update(
                    prerelease=tag == "v1.2.3") or records
                with self.assertRaisesRegex(ValueError, "Draft 601 did not pass read-back.*prerelease state"):
                    self.write()

    def test_source_recheck_binds_the_prerelease_flag(self):
        for flag in ("false", "true"):
            text = f"tag=v1.2.3\nversion=1.2.3\nprerelease={flag}\nsha={self.approved}\n"
            fake = lambda *args, output, text=text, **kwargs: Path(output).write_text(text)
            with self.subTest(flag=flag), patch.object(self.inputs, "check_script", fake), (
                    self.assertRaisesRegex(ValueError, "source commit changed") if flag == "true" else nullcontext()):
                self.inputs.check_source(self.env, self.scratch)

    def test_invalid_version_changes_stop_release_and_candidate(self):
        for tag in ("v1.2.3", "v1.2.3-rc.7"):
            self.stage_handoffs(tag)
            for entry, message in (
                ("## [1.2.3-rc.1]\n\n- Prerelease fixture change.", "exactly one section for 1.2.3"),
                ("## [1.2.3]\n \t", "section for 1.2.3 is empty"),
                ("## [1.2.3]\n\n- Change.\n\n## [1.2.3]\n\n- Duplicate.", "exactly one section for 1.2.3"),
                ("## [1.2.3]\n\n- Change.\n\n<details>\n\n- Hidden notes.", "contains raw HTML"),
                ("## [1.2.3]\n\n- Change.\n\n<!-- <details> -->", "contains raw HTML"),
                ("## [1.2.3]\n\n- Change.\n\n<details\topen>", "contains raw HTML"),
                ("```markdown\n## [1.2.3]\n```\n\n- Example.", "exactly one section for 1.2.3"),
                ("<!--\n## [1.2.3] - 2026-01-02\n\n- Commented change.\n-->", "exactly one section for 1.2.3"),
                ("## [1.2.3]\n\n- Change.\n\n```sh\nprintf 'sample'", "unclosed code fence or HTML comment"),
                ("## [1.2.3]\n\n- Change.\n\n<!-- Comment", "unclosed code fence or HTML comment"),
            ):
                with self.subTest(tag=tag, entry=entry):
                    changelog = self.changelog.replace(f"## [1.2.3] - 2026-01-02\n\n{self.changes}", entry)
                    with patch.object(self.draft.subprocess, "check_output", return_value=changelog):
                        with self.assertRaisesRegex(ValueError, re.escape(message)):
                            self.draft.finish(self.scratch, self.env, writing=False)
                    self.assertFalse(Path(self.env["GITHUB_OUTPUT"]).exists())
                    self.assertFalse(Path(self.env["GITHUB_STEP_SUMMARY"]).exists())

    def test_mixed_case_or_unset_opt_in_never_marks_the_draft_ready(self):
        for value in ("TRUE", ""):
            with self.subTest(value=value):
                self.stage_handoffs()
                self.draft.finish(self.scratch, self.env | {"ENABLE_BINARY_DRAFTS": value}, writing=False)
                self.assertTrue(Path(self.env["GITHUB_OUTPUT"]).read_text().endswith("draft-ready=false\n"))
                self.assertNotIn(self.environ, self.queries.read_text())
                self.assertEqual(self.requests, [])

    def test_notes_require_the_documented_install_matrix(self):
        x86 = dict(arch="x86_64", glibc="2.38", qualification=receipt.qualification("x86_64"))
        arm = dict(arch="aarch64", glibc="2.39", qualification=["ubuntu-24.04-tar-r31"])
        with self.assertRaisesRegex(ValueError, "install checks do not match the verified package receipts"):
            self.draft.notes("v1.2.3", "1.2.3", self.approved, x86, arm, self.changes)

    def test_v1_0_0_is_source_only_in_shell_and_create_transport(self):
        message = "v1.0.0 is source only. Do not create a binary draft for this tag."

        def unexpected(*args, **kwargs):
            self.fail("Source-only tag reached the release write path.")

        for tag in ("v1.0.0", "v1.0.0-rc.1"):
            with self.subTest(tag=tag):
                ref = f"refs/tags/{tag}"
                env = self.env | dict(ENABLE_BINARY_DRAFTS="true", TAG=tag, VERSION="1.0.0", GITHUB_REF=ref,
                                      GITHUB_WORKFLOW_REF=f"{self.inputs.REPO}/{self.inputs.WORKFLOW}@{ref}",
                                      GITHUB_JOB="draft", PROOF_ATTEMPT="2", REVIEW_SHA="a" * 64)
                result = subprocess.run(["bash", SCRIPTS / "create-draft.sh", self.scratch], env=env, capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                plan = self.draft.Draft("-rc." in tag, tag, self.approved, f"Rex Ox {tag}", "Synthetic source release notes", ())
                with self.assertRaisesRegex(ValueError, re.escape(message)):
                    self.api.write_and_audit(self.api.GitHubReleaseAPI(env), plan, last_check=unexpected, open_asset=unexpected,
                                             hash_stream=unexpected, record_id=unexpected, confirm_source=unexpected,
                                             report_success=unexpected)
                self.assertFalse(self.queries.exists())
                self.assertEqual(self.requests, [])

    def test_refuses_existing_drafts_or_releases_on_later_authenticated_pages(self):
        self.check()
        for is_draft in (False, True):
            self.stage_handoffs()
            self.responses[self.listing].append([dict(id=2, tag_name="v1.2.3", draft=is_draft)])
            self.refused("already exists")
        self.stage_handoffs()
        del self.responses[self.listing]
        self.refused("complete response")
        self.assertIn(self.listing, self.queries.read_text())

    def test_refuses_old_review_wrong_guard_or_wrong_producer_without_mutating(self):
        self.check()
        approval = "Draft creation requires ENABLE_BINARY_DRAFTS=true and a signed release inventory from this attempt"
        source = "Use the release workflow from the admitted protected tag"
        review = "The draft no longer matches the reviewed environment, inputs, notes or attachments"
        for key, value, message in (
            ("PROOF_ATTEMPT", "1", approval), ("ENABLE_BINARY_DRAFTS", "", approval), ("GITHUB_JOB", "proof-check", approval),
            ("SOURCE_ATTEMPT", "1", "Source admission and both package jobs must run on this attempt"),
            ("GITHUB_REF_PROTECTED", "false", source), ("SOURCE_SHA", "f" * 40, source),
            ("CI_ATTEMPT", "3", "The receipt does not match this source, CI attempt"), ("REVIEW_SHA", "f" * 64, review),
            ("PROOF_DIGEST", "f" * 64, "The proof archive differs from the approved artifact SHA-256"),
            ("PROOF_ID", "443", "Expected distinct release artifact IDs"), ("ARM_ID", "", "Invalid ARM_ID"),
        ):
            with self.subTest(key=key):
                self.stage_handoffs()
                self.refused(re.escape(message), **{key: value})
        attempt = "The release workflow run, source or current attempt changed"
        proof = self.inputs.ENDPOINT + "/actions/artifacts/444"
        artifact = "The proof artifact is missing or differs from the verified run, attempt or digest"
        jobs = self.responses[self.jobs]["jobs"]
        for route, change, message in (
            (self.runs, {"run_attempt": 1}, attempt), (self.runs, {"head_sha": "f" * 40}, attempt),
            (self.jobs, {"jobs": jobs[:-1], "total_count": len(jobs) - 1},
             "All release prerequisites must pass on this attempt"),
            (self.jobs, {"jobs": [job | {"name": "Approve and sign the three manifests"}
                                  if job["name"] == self.inputs.SIGN_JOB else job for job in jobs]},
             "All release prerequisites must pass on this attempt"),
            (self.jobs, {"jobs": [job | {"conclusion": "skipped"}
                                  if job["name"] == self.inputs.SIGN_JOB else job for job in jobs]},
             "All release prerequisites must pass on this attempt"),
            (self.ci, {"run_attempt": 5}, "The admitted tag CI run and attempt must still be current and successful"),
            (self.environ, {"can_admins_bypass": True}, "Check that release-draft requires one user reviewer, blocks admin bypass"),
            (self.environ, {"id": 78}, "The write job also requires approval"),
            (proof, {"id": 445}, artifact), (proof, {"digest": "sha256:" + "f" * 64}, artifact),
            (proof, {"name": "linux-manifest-proofs-old-attempt-1"}, artifact),
        ):
            with self.subTest(route=route, change=change):
                self.stage_handoffs()
                self.responses[route].update(change)
                self.refused(re.escape(message))
        self.stage_handoffs()
        self.responses[self.approvals] = []
        self.refused("requires approval")

    def test_refuses_missing_arm_deb_and_proof_or_different_signed_bytes(self):
        self.check()
        shutil.rmtree(self.scratch / "downloads/arm")
        with self.assertRaises(OSError):
            self.write()
        self.assertEqual(self.requests, [])
        self.stage_handoffs()
        location = self.scratch / "downloads/arm/files.zip"
        with ZipFile(location) as archive:
            files = {name: archive.read(name) for name in archive.namelist() if name != "rex-ox_1.2.3-1_arm64.deb"}
        self.write_archive(location, files)
        self.refused("Wrong package file set", ARM_DIGEST=receipt.sha256(location))
        proof = self.draft.proofs.proof_name(ARM_DEB_MANIFEST)
        for variant, message in (
                ("missing proof", "only the approved proof names"), ("changed proof", "signing job's digest"),
                ("rehashed proof", "fixture proof"), ("changed manifest", "regenerated manifest")):
            with self.subTest(variant=variant):
                self.stage_handoffs()
                if variant == "changed manifest":
                    self.write_metadata("MANIFEST", self.manifests | {ARM_DEB_MANIFEST: b"different"})
                else:
                    new_proofs = dict(self.proof_files)
                    if variant == "missing proof":
                        del new_proofs[proof]
                    else:
                        new_proofs[proof] = b"fake proof"
                        if variant == "rehashed proof":
                            self.env["ARM_DEB_PROOF_SHA"] = hashlib.sha256(b"fake proof").hexdigest()
                    self.write_metadata("PROOF", new_proofs)
                self.refused(message)

    def test_rechecks_live_tag_and_ci_before_listing_releases(self):
        self.check()
        open_asset = self.draft.open_asset

        def open_after_change(asset):
            if asset.name == "SHA256SUMS":
                change()
            return open_asset(asset)

        def change_ci():
            self.responses[self.ci].update(run_attempt=5)
            self.save_responses()

        changes = ((lambda: self.git("tag", "-f", "v1.2.3", self.later), "live tag"), (change_ci, "tag CI"))
        for change, message in changes:
            with self.subTest(message=message):
                self.stage_handoffs()
                with patch.object(self.draft, "open_asset", side_effect=open_after_change):
                    self.refused(message)
                self.assertIsNone(self.last_listing)
                self.git("tag", "-f", "v1.2.3", self.approved)

    def test_refuses_to_upload_to_a_previously_listed_release_id(self):
        self.check()
        self.responses[self.listing].append([dict(id=self.draft_id, tag_name="v1.2.2", draft=True)])
        with self.assertRaisesRegex(ValueError, "Draft 601.*Do not retry or publish.*already existed"):
            self.write()
        self.assertEqual(self.requests, [("POST", self.api.API, f"/{self.api.RELEASES}")])
        self.assertEqual(self.uploads, {})

    def test_conflict_or_uncertain_create_is_never_retried(self):
        self.check()
        for status in (422, "timeout"):
            with self.subTest(status=status), self.assertRaisesRegex(ValueError, "confirmed ID.*Do not retry") as error:
                self.stage_handoffs()
                self.requests.clear()
                self.create_status = status
                try:
                    self.write()
                finally:
                    self.assertEqual(self.requests, [("POST", self.api.API, f"/{self.api.RELEASES}")])
                    self.assertEqual(self.uploads, {})
            self.assertNotIn("fixture-token", str(error.exception))
            self.assertEqual(f"{self.api.RELEASES}/{self.draft_id}" in self.responses, status == "timeout")
            self.assertNotIn("Read-back passed", Path(self.env["GITHUB_STEP_SUMMARY"]).read_text())

    def test_upload_timeout_leaves_a_partial_draft_without_retry_or_audit_success(self):
        self.check()
        self.fail_upload = 3
        with self.assertRaisesRegex(ValueError, "Draft 601.*Do not retry or publish") as error:
            self.write()
        self.assertEqual(len(self.requests), 5)
        self.assertEqual(len(self.uploads), 4)  # The last POST wrote an asset but lost its response.
        self.assertNotIn("fixture-token", str(error.exception))
        summary = Path(self.env["GITHUB_STEP_SUMMARY"]).read_text()
        self.assertIn("Draft release ID: `601`", summary)
        self.assertNotIn("Read-back passed", summary)

    def test_missing_service_digest_uses_authenticated_download_by_asset_id(self):
        self.check()
        self.change_readback = lambda records: [records[0] | {"digest": None}, *records[1:]]
        self.write()
        name = next(iter(self.uploads))
        identifier = self.uploads[name]["id"]
        self.assertIn(("GET", self.api.API, f"/{self.api.RELEASES}/assets/{identifier}"), self.requests)
        self.assertEqual(len(self.requests), 1 + 3 * RELEASE_ATTACHMENTS)

    def test_read_back_refuses_a_tag_moved_during_upload(self):
        self.check()

        def move_tag(records):
            self.git("tag", "-f", "v1.2.3", self.later)
            return records

        self.change_readback = move_tag
        with self.assertRaisesRegex(ValueError, "Draft 601 did not pass read-back.*live tag"):
            self.write()
        self.assertEqual(len(self.requests), 1 + 3 * RELEASE_ATTACHMENTS)
        self.assertNotIn("Read-back passed", Path(self.env["GITHUB_STEP_SUMMARY"]).read_text())

    def test_source_check_timeout_after_upload_names_draft_and_forbids_retry(self):
        self.check()
        run = subprocess.run

        def expire_source_check(args, **kwargs):
            if self.uploads and args[:2] == ["bash", SCRIPTS / "approved-source.sh"]:
                raise subprocess.TimeoutExpired(args, 120, stderr="fixture-token")
            return run(args, **kwargs)

        with patch.object(self.inputs.subprocess, "run", side_effect=expire_source_check), self.assertRaisesRegex(
                ValueError, "Draft 601 did not pass read-back. Do not retry or publish it.*live tag") as error:
            self.write()
        self.assertNotIn("fixture-token", str(error.exception))
        self.assertEqual(sum(method == "POST" for method, *_ in self.requests), 1 + RELEASE_ATTACHMENTS)
        self.assertNotIn("Read-back passed", Path(self.env["GITHUB_STEP_SUMMARY"]).read_text())

    def test_initial_summary_failure_names_draft_and_stops_before_uploads(self):
        self.check()
        with self.assertRaisesRegex(ValueError, "Draft 601 did not pass read-back. Do not retry or publish it"):
            self.write(GITHUB_STEP_SUMMARY=str(self.temp))
        self.assertEqual(self.requests, [("POST", self.api.API, f"/{self.api.RELEASES}")])
        self.assertEqual(self.uploads, {})

    def test_summary_failure_after_read_back_names_draft_and_forbids_retry(self):
        self.check()
        with patch.object(self.draft, "summary", side_effect=OSError("fixture-token")), self.assertRaisesRegex(
                ValueError, "Draft 601.*Do not retry or publish it") as error:
            self.write()
        self.assertNotIn("fixture-token", str(error.exception))
        self.assertEqual(sum(method == "POST" for method, *_ in self.requests), 1 + RELEASE_ATTACHMENTS)
        self.assertNotIn("Read-back passed", Path(self.env["GITHUB_STEP_SUMMARY"]).read_text())

    def test_generic_cli_error_does_not_suggest_retrying_a_write_step(self):
        missing = self.runner / "release-draft.absent00"
        result = subprocess.run(["bash", SCRIPTS / "create-draft.sh", missing], env=self.env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Inspect the run and releases before starting a new dispatch; do not retry a write step.", result.stderr)
        self.assertFalse(self.queries.exists())
        self.assertEqual(self.requests, [])

    def test_read_back_refuses_a_missing_duplicate_or_wrong_digest_attachment(self):
        self.check()
        for change, message in ((lambda rows: rows[:-1], "exact approved attachment set"),
                                (lambda rows: rows + [rows[-1] | {"id": 1999}], "exact approved attachment set"),
                                (lambda rows: rows[:-1] + [rows[-1] | {"digest": "sha256:" + "0" * 64}], "different SHA-256")):
            self.stage_handoffs()
            self.uploads.clear()
            self.requests.clear()
            self.change_readback = change
            with self.assertRaisesRegex(ValueError, message):
                self.write()
            self.assertEqual(len(self.requests), 1 + RELEASE_ATTACHMENTS)
            self.assertNotIn("Read-back passed", Path(self.env["GITHUB_STEP_SUMMARY"]).read_text())

    def test_read_back_refuses_bytes_that_differ_at_the_same_size(self):
        name, data = next(iter(self.expected.items()))
        self.changed_asset_bytes[name] = b"Z" + data[1:]
        self.check()
        with self.assertRaisesRegex(ValueError, "downloaded SHA-256 differs") as error:
            self.write()
        self.assertEqual(self.uploads[name]["digest"], f"sha256:{hashlib.sha256(data).hexdigest()}")
        self.assertIn(("GET", self.api.API, f"/{self.api.RELEASES}/assets/{self.uploads[name]['id']}"), self.requests)
        self.assertNotIn("fixture-token", str(error.exception))
        self.assertNotIn("Read-back passed", Path(self.env["GITHUB_STEP_SUMMARY"]).read_text())


if __name__ == "__main__":
    unittest.main()
