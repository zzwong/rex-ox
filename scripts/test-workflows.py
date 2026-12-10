#!/usr/bin/env python3
"""Check required CI jobs, Pages publishing, and release handoffs."""

from datetime import datetime, timezone
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import textwrap
import tomllib
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import zipfile

ROOT = Path(__file__).resolve().parents[1]
PUBLIC = ROOT / ".github/workflows"
CI = PUBLIC / "ci.yml"
PREVIEW = PUBLIC / "release.yml"
PACKAGE = PUBLIC / "package-linux.yml"
DISPATCH = PUBLIC / "release-linux.yml"
PAGES = PUBLIC / "pages.yml"
REHEARSE = PUBLIC / "repo-rehearse.yml"
BUILD = ROOT / ".github/actions/build-release/action.yml"
VERIFY = ROOT / ".github/actions/verify-release/action.yml"
RESTORE = ROOT / ".github/actions/restore-release/action.yml"
GATES = ROOT / "scripts/release/recipient-gates.py"
MANIFEST_PREFIXES = ("x86", "arm", "deb", "arm-deb")
NETWORK_TOOLS = ("gh", "curl", "wget")
SANDBOX = None


def setUpModule():
    # Every step under test runs with a private HOME and XDG directories, and its
    # PATH resolves network clients to a guard that records the call and fails.
    # Fixture stubs still come first, so a test that wants gh supplies its own.
    global SANDBOX
    SANDBOX = Path(tempfile.mkdtemp(prefix="rex-ox-workflow-tests-"))
    guard = SANDBOX / "guard"
    guard.mkdir()
    for tool in NETWORK_TOOLS:
        path = guard / tool
        path.write_text(f'''#!/bin/sh
printf '%s\\n' "{tool} $*" >> {shlex.quote(str(SANDBOX / "network-calls"))}
echo 'A workflow test reached the real {tool}. Give the test a fixture stub.' >&2
exit 97
''')
        path.chmod(0o755)
    for name in ("home", "config", "cache", "data", "state", "runtime", "gh"):
        (SANDBOX / name).mkdir(mode=0o700)


def tearDownModule():
    shutil.rmtree(SANDBOX)


def tool_path(*fixtures, inherit=False):
    """Search fixture stubs, then the network guard, then system tools."""
    system = os.environ["PATH"] if inherit else os.defpath
    return os.pathsep.join([*map(str, fixtures), str(SANDBOX / "guard"), system])


def run(args, env=None, *, inherit=False, **kwargs):
    """Run a test subprocess that cannot reach the real gh or the user's dotfiles."""
    # Bash sources ~/.bashrc when stdin is a socket and SHLVL is unset, and a
    # user's .bashrc can put the real gh ahead of a fixture stub. No stdin and
    # a private HOME keep startup files out.
    inherited = {key: value for key, value in os.environ.items()
                 if key not in {"BASH_ENV", "ENV", "GITHUB_TOKEN"} and not key.startswith("GH_")} if inherit else {}
    env = inherited | {
        "PATH": tool_path(inherit=True) if inherit else tool_path(),
        "HOME": str(SANDBOX / "home"), "XDG_CONFIG_HOME": str(SANDBOX / "config"),
        "XDG_CACHE_HOME": str(SANDBOX / "cache"), "XDG_DATA_HOME": str(SANDBOX / "data"),
        "XDG_STATE_HOME": str(SANDBOX / "state"), "XDG_RUNTIME_DIR": str(SANDBOX / "runtime"),
        "GH_CONFIG_DIR": str(SANDBOX / "gh"),
    } | (env or {})
    # Only fixture stubs, which live in temporary directories, may come before the guard.
    scratch = Path(tempfile.gettempdir()).resolve()
    for tool in NETWORK_TOOLS:
        found = shutil.which(tool, path=env["PATH"])
        if found is None or not Path(found).resolve().is_relative_to(scratch):
            raise AssertionError(f"{tool} resolves to {found} for {args[0]}. Build the PATH with tool_path().")
    kwargs.setdefault("stdin", subprocess.DEVNULL)
    try:
        return subprocess.run(args, env=env, **kwargs)
    finally:
        calls = SANDBOX / "network-calls"
        if calls.exists():
            text = calls.read_text()
            calls.unlink()
            raise AssertionError(f"A test subprocess ran a real network client:\n{text}")


def load_repo_script(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / "scripts/repo" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class SandboxTests(unittest.TestCase):
    def test_steps_fail_loudly_when_they_reach_a_real_network_client(self):
        for inherit in (False, True):
            for tool in NETWORK_TOOLS:
                with (self.subTest(inherit=inherit, tool=tool),
                      self.assertRaisesRegex(AssertionError, rf"real network client:\n{tool} api fixture\n")):
                    run(["bash", "-c", f"{tool} api fixture"], inherit=inherit, capture_output=True)
        if any(shutil.which(tool, path=os.defpath) for tool in NETWORK_TOOLS):
            for path in (os.defpath, os.pathsep.join([os.defpath, str(SANDBOX / "guard")])):
                with self.subTest(path=path), self.assertRaisesRegex(AssertionError, "tool_path"):
                    run(["true"], {"PATH": path})

    def test_steps_get_no_stdin_and_a_private_home(self):
        script = '[ "$(readlink /proc/$$/fd/0)" = /dev/null ] && printf "%s\\n" "$HOME" "$XDG_STATE_HOME" "$GH_CONFIG_DIR"'
        for inherit in (False, True):
            with self.subTest(inherit=inherit):
                result = run(["bash", "-c", script], inherit=inherit, capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.split(), [str(SANDBOX / name) for name in ("home", "state", "gh")])


class PagesTests(unittest.TestCase):
    INDEXES = ("apt/dists/stable/Release", "rpm/x86_64/repodata/repomd.xml", "rpm/aarch64/repodata/repomd.xml")
    SIGNATURES = ("apt/dists/stable/InRelease", "apt/dists/stable/Release.gpg",
                  "rpm/x86_64/repodata/repomd.xml.asc", "rpm/aarch64/repodata/repomd.xml.asc")

    @classmethod
    def setUpClass(cls):
        cls.sign = load_repo_script("sign-repo")
        cls.build = load_repo_script("build-repo")

    def pages_jobs(self):
        header, jobs = PAGES.read_text().split("\njobs:\n", 1)
        sections = re.split(r"(?m)^  ([\w-]+):\n", jobs)
        self.assertEqual(sections[1::2], ["stage", "sign-repo", "assemble", "deploy"])
        return header, *sections[2::2]

    @staticmethod
    def steps(job):
        return re.split(r"(?m)^      - ", job)[1:]

    def step(self, job, marker):
        found = [step for step in self.steps(job) if marker in step]
        self.assertEqual(len(found), 1, marker)
        return found[0]

    def pages_step_script(self, step):
        self.assertIn("        shell: bash\n", step)
        return textwrap.dedent(step.split("        run: |\n", 1)[1])

    def pages_api_env(self, temp):
        gh = Path(temp) / "gh"
        gh.write_text('''#!/bin/bash
set -eu
[[ $GH_TOKEN == fixture && $# == 6 && $1 == api && $2 == --hostname && $3 == github.com && $5 == --jq ]]
case $4 in
    repos/zzwong/rex-ox/releases/latest)
        [[ $6 == '[.id, .tag_name] | join(":")' ]]
        printf '%s\\n' "$LATEST_RELEASE"
        exit "$API_STATUS"
        ;;
    repos/zzwong/rex-ox/git/ref/heads/main)
        [[ $6 == .object.sha ]]
        printf '%s\\n' "$MAIN_SHA"
        exit "$MAIN_API_STATUS"
        ;;
    *) exit 2 ;;
esac
''')
        gh.chmod(0o755)
        return {"PATH": tool_path(temp), "GITHUB_OUTPUT": str(Path(temp) / "output"),
                "GH_TOKEN": "fixture", "LATEST_RELEASE": "42:v2.3.4", "API_STATUS": "0"}

    def run_pages_step(self, script, env, **kwargs):
        output = Path(env["GITHUB_OUTPUT"])
        output.unlink(missing_ok=True)
        kwargs.setdefault("timeout", 5)
        result = run(["bash", "-eo", "pipefail", "-c", script], env, capture_output=True, text=True, **kwargs)
        return result, output.read_text() if output.exists() else ""

    @staticmethod
    def fake_root(temp, *names):
        """A checkout holding copies of the named repository files."""
        root = Path(temp) / "checkout"
        for name in names:
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / name, root / name)
        return root

    @staticmethod
    def write_stub(path, body):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("import json, os, sys\nfrom pathlib import Path\n" + textwrap.dedent(body))

    @staticmethod
    def zip_download(directory, members):
        directory.mkdir(parents=True)
        with zipfile.ZipFile(directory / "artifact.zip", "w") as archive:
            for name, data in members.items():
                info = zipfile.ZipInfo(name)
                info.external_attr = 0o100644 << 16
                archive.writestr(info, data)
        return hashlib.sha256((directory / "artifact.zip").read_bytes()).hexdigest()

    def test_pages_only_admits_published_releases_and_main_dispatches(self):
        header, stage, sign, assemble, deploy = self.pages_jobs()
        self.assertEqual(header.split("\non:\n", 1)[1].split("\npermissions:", 1)[0].strip("\n"),
                         "  release:\n    types: [published]\n  workflow_dispatch:")
        self.assertIn("\nconcurrency:\n  group: github-pages\n  queue: max\n", header)
        condition = stage.split("    if: >-\n", 1)[1].split("    runs-on:", 1)[0]
        self.assertEqual(" ".join(condition.split()),
                         "github.repository == 'zzwong/rex-ox' && "
                         "((github.event_name == 'release' && github.ref_type == 'tag' && "
                         "!github.event.release.draft && !github.event.release.prerelease) || "
                         "(github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'))")
        self.assertIn("    outputs:\n      publish: ${{ steps.source.outputs.publish }}\n"
                      "      release: ${{ steps.source.outputs.release }}\n"
                      "      artifact: ${{ steps.source.outputs.artifact }}\n"
                      "      fallback_sha: ${{ steps.installer.outputs.fallback_sha }}\n"
                      "      site-id: ${{ steps.site.outputs.artifact-id }}\n"
                      "      site-digest: ${{ steps.site.outputs.artifact-digest }}\n"
                      "      indexes-id: ${{ steps.indexes.outputs.artifact-id }}\n"
                      "      indexes-digest: ${{ steps.indexes.outputs.artifact-digest }}\n"
                      "      release-sha: ${{ steps.repo.outputs.release-sha }}\n"
                      "      x86-repomd-sha: ${{ steps.repo.outputs.x86-repomd-sha }}\n"
                      "      arm-repomd-sha: ${{ steps.repo.outputs.arm-repomd-sha }}\n", stage)
        # Every later job runs only after all the jobs before it succeeded.
        for job, needs in ((sign, "stage"), (assemble, "[stage, sign-repo]"), (deploy, "[stage, assemble]")):
            self.assertRegex(job, rf"(?m)^    needs: {re.escape(needs)}\n(?:    name: .+\n)?"
                                  r"    if: needs\.stage\.outputs\.publish == 'true'\n")
        self.assertNotRegex(PAGES.read_text(), r"always\(\)|failure\(\)|cancelled\(\)|continue-on-error")

    def test_pages_source_gate_checks_exact_tag_ref_and_latest_release(self):
        _, stage, *_ = self.pages_jobs()
        source = self.steps(stage)[0]
        self.assertIn("        id: source\n", source)
        self.assertIn("          GH_TOKEN: ${{ github.token }}\n"
                      "          RELEASE_ID: ${{ github.event.release.id }}\n"
                      "          RELEASE_TAG: ${{ github.event.release.tag_name }}\n", source)
        script = self.pages_step_script(source)
        sha = "a" * 40
        dispatch = {"GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REF": "refs/heads/main",
                    "RELEASE_ID": "", "RELEASE_TAG": ""}
        with tempfile.TemporaryDirectory() as temp:
            env = self.pages_api_env(temp) | {"GITHUB_EVENT_NAME": "release", "GITHUB_REF": "refs/tags/v2.3.4",
                                             "GITHUB_SHA": sha, "GITHUB_RUN_ATTEMPT": "1",
                                             "RELEASE_ID": "42", "RELEASE_TAG": "v2.3.4"}
            for name, update, status, ref in (
                ("latest release uses event SHA", {}, 0, sha),
                ("latest release full rerun", {"GITHUB_RUN_ATTEMPT": "2"}, 0, sha),
                ("stale release full rerun", {"LATEST_RELEASE": "43:v2.4.0", "GITHUB_RUN_ATTEMPT": "2"}, 0, None),
                ("different release at the same tag", {"LATEST_RELEASE": "43:v2.3.4"}, 0, None),
                ("same release with a changed tag", {"LATEST_RELEASE": "42:v2.4.0"}, 0, None),
                ("release API error", {"API_STATUS": "1"}, 1, None),
                ("mismatched ref", {"GITHUB_REF": "refs/tags/v2.4.0", "API_STATUS": "1"}, 0, None),
                ("main dispatch uses the exact tag ref", dispatch, 0, "refs/tags/v2.3.4"),
                ("bootstrap dispatch still starts at the tag", dispatch | {"LATEST_RELEASE": "7:v1.1.0"},
                 0, "refs/tags/v1.1.0"),
                ("dispatch API error", dispatch | {"API_STATUS": "1"}, 1, None),
                ("dispatch empty response", dispatch | {"LATEST_RELEASE": ""}, 1, None),
                ("dispatch invalid tag", dispatch | {"LATEST_RELEASE": "42:main"}, 1, None),
                ("case-mismatched dispatch", dispatch | {"GITHUB_REF": "refs/heads/Main", "API_STATUS": "1"}, 0, None),
                ("tag dispatch", dispatch | {"GITHUB_REF": "refs/tags/v2.3.4", "API_STATUS": "1"}, 0, None),
            ):
                with self.subTest(case=name):
                    case_env = env | update
                    result, output = self.run_pages_step(script, case_env)
                    self.assertEqual(result.returncode, status, result.stderr)
                    expected = (f"publish=true\nref={ref}\nrelease={case_env['LATEST_RELEASE']}\n"
                                f"artifact=github-pages-{case_env['GITHUB_RUN_ATTEMPT']}\n") if ref else ""
                    self.assertEqual(output, expected)
            for tag in ("v2.3", "v2.3.4-rc.1", "v2.3.4+build", "v02.3.4", "V2.3.4", "rehearsal-linux-234"):
                with self.subTest(tag=tag):
                    result, output = self.run_pages_step(
                        script, env | {"GITHUB_REF": f"refs/tags/{tag}", "RELEASE_TAG": tag, "API_STATUS": "1"})
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(output, "")

    def test_pages_dispatch_falls_back_only_when_the_checked_out_tag_lacks_the_installer(self):
        _, stage, *_ = self.pages_jobs()
        _, checkout, probe, fallback_checkout = self.steps(stage)[:4]
        self.assertIn("        if: steps.source.outputs.publish == 'true'\n", checkout)
        self.assertIn("        with:\n          ref: ${{ steps.source.outputs.ref }}\n"
                      "          persist-credentials: false\n", checkout)
        self.assertIn("        id: installer\n", probe)
        self.assertIn("        if: steps.source.outputs.publish == 'true' && github.event_name == 'workflow_dispatch'\n",
                      probe)
        self.assertIn("          RELEASE_REF: ${{ steps.source.outputs.ref }}\n", probe)
        self.assertIn("        if: steps.installer.outputs.fallback_sha != ''\n"
                      "        with:\n          ref: ${{ steps.installer.outputs.fallback_sha }}\n"
                      "          persist-credentials: false\n", fallback_checkout)
        script = self.pages_step_script(probe)
        with tempfile.TemporaryDirectory() as temp:
            git = Path(temp) / "git"
            git.write_text('''#!/bin/bash
set -eu
[[ $# == 5 && $1 == ls-tree && $2 == --full-tree && $3 == HEAD && $4 == -- && $5 == scripts/install.sh ]]
printf '%s' "$TREE_ENTRY"
exit "$TREE_STATUS"
''')
            git.chmod(0o755)
            env = {"PATH": tool_path(temp), "GITHUB_OUTPUT": str(Path(temp) / "output"),
                   "RELEASE_REF": "refs/tags/v1.1.0", "GITHUB_SHA": "a" * 40}
            for name, entry, status, fallback in (
                ("tracked installer", f"100755 blob {'b' * 40}\tscripts/install.sh", 0, False),
                ("missing installer", "", 0, True),
                ("tree inspection error", "", 128, False),
            ):
                with self.subTest(case=name):
                    result, output = self.run_pages_step(script, env | {"TREE_ENTRY": entry, "TREE_STATUS": str(status)})
                    self.assertEqual(result.returncode, status, result.stderr)
                    self.assertEqual(output, f"fallback_sha={env['GITHUB_SHA']}\n" if fallback else "")
                    if fallback:
                        self.assertIn("refs/tags/v1.1.0 has no scripts/install.sh", result.stdout)
                        self.assertIn(f"main commit from this dispatch ({env['GITHUB_SHA']})", result.stdout)
                    else:
                        self.assertEqual(result.stdout, "")

    def test_pages_stages_only_the_exact_installer_and_index(self):
        _, stage, *_ = self.pages_jobs()
        steps = self.steps(stage)
        self.assertNotRegex(steps[0], r"(?m)^        if:")
        for step in steps[1:]:
            if "id: installer" not in step and "fallback_sha }}\n" not in step:
                self.assertIn("        if: steps.source.outputs.publish == 'true'\n", step)
        files = steps[4]
        self.assertIn("name: Stage the installer and index\n", files)
        script = self.pages_step_script(files)
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "scripts").mkdir()
            runner_temp = root / "runner temp"
            runner_temp.mkdir()
            installer = b"#!/bin/sh\r\n# Fixture installer\r\nexit 13"
            (root / "scripts/install.sh").write_bytes(installer)
            (root / "scripts/other.sh").write_bytes(b"Not part of the site.\n")
            run(["bash", "-eo", "pipefail", "-c", script], {"RUNNER_TEMP": str(runner_temp)},
                cwd=root, check=True, timeout=5)
            site = runner_temp / "pages"
            self.assertEqual({path.name for path in site.iterdir()}, {"install.sh", "index.html"})
            self.assertEqual((site / "install.sh").read_bytes(), installer)
            self.assertIn('href="https://github.com/zzwong/rex-ox"', (site / "index.html").read_text())
            (root / "scripts/install.sh").unlink()
            retry_temp = root / "retry temp"
            retry_temp.mkdir()
            result = run(["bash", "-eo", "pipefail", "-c", script], {"RUNNER_TEMP": str(retry_temp)},
                         cwd=root, timeout=5, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse((retry_temp / "pages/index.html").exists())

    def test_pages_takes_repository_tools_from_the_workflow_commit_after_staging_the_installer(self):
        _, stage, sign, assemble, _ = self.pages_jobs()
        names = [re.match(r"(?:name: |uses: )(.+)", step).group(1) for step in self.steps(stage)]
        self.assertEqual(names[4:], [
            "Stage the installer and index", "Check out the workflow commit",
            "Install createrepo_c and the pinned Cosign", "Require the archive key and the signing approval gate",
            "Download the releases to serve", "Verify the packages and build the unsigned repository",
            "Upload the unsigned site", "Upload the index files to sign"])
        workflow_checkout = "        with:\n          ref: ${{ github.sha }}\n          persist-credentials: false\n"
        self.assertIn(workflow_checkout, self.steps(stage)[5])
        for job in (sign, assemble):
            self.assertIn(workflow_checkout, self.steps(job)[0])
        tools = self.pages_step_script(self.steps(stage)[6])
        self.assertEqual(tools.strip().splitlines(), [
            "sh scripts/ci.sh packages scripts", 'mkdir -m 700 -- "$RUNNER_TEMP/cosign"',
            '/usr/bin/python3 -I -B scripts/release/fetch-cosign.py "$RUNNER_TEMP/cosign/cosign"'])

    def test_pages_stage_requires_the_pinned_key_and_the_approval_gate(self):
        _, stage, *_ = self.pages_jobs()
        step = self.step(stage, "id: key\n")
        self.assertIn("          GH_TOKEN: ${{ github.token }}\n", step)
        script = self.pages_step_script(step)
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_stub(root / "scripts/repo/sign-repo.py", '''
                if os.environ["KEY_STATUS"] != "0":
                    sys.exit("sign-repo: No archive key is pinned yet")
                print("F" * 40)
            ''')
            (root / "scripts/repo/check-environment.sh").write_text('echo "environment $*" >> "$RUNNER_TEMP/calls"\n'
                                                                    'exit "$ENV_STATUS"\n')
            env = {"PATH": tool_path(), "GITHUB_OUTPUT": str(root / "output"), "RUNNER_TEMP": temp,
                   "GH_TOKEN": "fixture"}
            for key, environment, status in (("0", "0", 0), ("1", "0", 1), ("0", "1", 1)):
                with self.subTest(key=key, environment=environment):
                    (root / "calls").unlink(missing_ok=True)
                    result, output = self.run_pages_step(script, env | {"KEY_STATUS": key, "ENV_STATUS": environment},
                                                         cwd=root)
                    self.assertEqual(result.returncode, status, result.stderr)
                    if key == "0":
                        self.assertEqual(output, f"fingerprint={'F' * 40}\n")
                        self.assertEqual((root / "calls").read_text(), "environment \n")
                    else:
                        self.assertFalse((root / "calls").exists())

    def listing(self, *tags, prerelease=()):
        releases = []
        for index, tag in enumerate(tags):
            names = sorted({name for _, _, package, manifest in self.build.package_assets(tag)
                            for name in (package, manifest, manifest + self.build.PROOF_SUFFIX)})
            releases.append({"tag_name": tag, "draft": False, "prerelease": tag in prerelease,
                             "published_at": f"2026-12-{10 + index:02d}T00:00:00Z",
                             "assets": [{"name": name} for name in names]})
        return releases

    def test_pages_stage_downloads_nothing_newer_than_the_latest_release(self):
        _, stage, *_ = self.pages_jobs()
        step = self.step(stage, "name: Download the releases to serve\n")
        self.assertIn("          GH_TOKEN: ${{ github.token }}\n"
                      "          STAGED_RELEASE: ${{ steps.source.outputs.release }}\n", step)
        script = self.pages_step_script(step)
        with tempfile.TemporaryDirectory() as temp:
            fixtures = Path(temp) / "bin"
            fixtures.mkdir()
            listing = [self.listing("v1.1.0", "v1.2.0", "v1.3.0")[:2],
                       self.listing("v1.1.0", "v1.2.0", "v1.3.0", "v1.4.0", "v1.5.0", prerelease={"v1.5.0"})[2:]]
            (fixtures / "listing.json").write_text(json.dumps(listing))
            gh = fixtures / "gh"
            gh.write_text(f'''#!/bin/bash
set -eu
[[ $GH_TOKEN == fixture ]]
printf '%s\\n' "$*" >> "$RUNNER_TEMP/gh-calls"
if [[ $1 == api ]]; then
    [[ $* == 'api --hostname github.com --paginate --slurp repos/zzwong/rex-ox/releases?per_page=100' ]]
    cat {shlex.quote(str(fixtures / "listing.json"))}
    exit "$LIST_STATUS"
fi
[[ $1 == release && $2 == download && $4 == --repo && $5 == github.com/zzwong/rex-ox && $6 == --dir ]]
mkdir -p -- "$7"
shift 7
while (( $# )); do
    [[ $1 == --pattern ]]
    printf 'synthetic %s\\n' "$2" > "$dir/$2"
    shift 2
done
''')
            gh.write_text(gh.read_text().replace('mkdir -p -- "$7"\n', 'mkdir -p -- "$7"\ndir=$7\n'))
            gh.chmod(0o755)
            runner_temp = Path(temp) / "runner"
            env = {"PATH": tool_path(fixtures, inherit=True), "GITHUB_OUTPUT": str(Path(temp) / "output"),
                   "GH_TOKEN": "fixture", "LIST_STATUS": "0"}
            for latest, served, status in (("v1.3.0", ["v1.2.0", "v1.3.0"], 0),
                                           ("v1.4.0", ["v1.2.0", "v1.3.0", "v1.4.0"], 0),
                                           ("v1.5.0", [], 1)):
                with self.subTest(latest=latest):
                    shutil.rmtree(runner_temp, ignore_errors=True)
                    runner_temp.mkdir()
                    result, _ = self.run_pages_step(
                        script, env | {"RUNNER_TEMP": str(runner_temp), "STAGED_RELEASE": f"42:{latest}"},
                        cwd=ROOT, timeout=30)
                    self.assertEqual(result.returncode, status, result.stderr)
                    if status:
                        self.assertIn("no published release v1.5.0", result.stderr)
                        continue
                    stage_dir = runner_temp / "repo/stage"
                    plan = json.loads((stage_dir / "plan.json").read_text())
                    self.assertEqual(sorted(plan["downloads"]), served)
                    self.assertEqual(sorted(path.name for path in stage_dir.iterdir()), ["plan.json", *served])
                    for tag in served:
                        self.assertEqual(sorted(path.name for path in (stage_dir / tag).iterdir()),
                                         plan["downloads"][tag])
                    calls = (runner_temp / "gh-calls").read_text().splitlines()
                    self.assertEqual(len(calls), 1 + len(served))
            runner_temp.mkdir(exist_ok=True)
            shutil.rmtree(runner_temp)
            runner_temp.mkdir()
            result, _ = self.run_pages_step(script, env | {"RUNNER_TEMP": str(runner_temp), "LIST_STATUS": "1",
                                                           "STAGED_RELEASE": "42:v1.3.0"}, cwd=ROOT, timeout=30)
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse((runner_temp / "repo/stage/plan.json").exists())

    def test_pages_stage_builds_the_tree_and_records_the_digests_to_sign(self):
        _, stage, *_ = self.pages_jobs()
        step = self.step(stage, "id: repo\n")
        self.assertIn("          STAGED_RELEASE: ${{ steps.source.outputs.release }}\n"
                      "          INSTALLER_SOURCE: ${{ steps.installer.outputs.fallback_sha || steps.source.outputs.ref }}\n"
                      "          FINGERPRINT: ${{ steps.key.outputs.fingerprint }}\n", step)
        script = self.pages_step_script(step)
        with tempfile.TemporaryDirectory() as temp:
            root = self.fake_root(temp, "scripts/repo/sign-repo.py", "scripts/repo/repo_config.py",
                                  "scripts/repo/config.json", "packaging/repo/rex-ox.sources",
                                  "packaging/repo/rex-ox.repo")
            (root / "packaging/repo/rex-ox-archive-key.asc").write_text("synthetic certificate\n")
            self.write_stub(root / "scripts/repo/build-repo.py", '''
                assert sys.argv[1:] == ["build", os.environ["RUNNER_TEMP"] + "/repo/stage",
                                        os.environ["RUNNER_TEMP"] + "/repo/tree", "--summary",
                                        os.environ["RUNNER_TEMP"] + "/repo/summary.json"], sys.argv
                assert os.environ["PATH"].split(":")[0] == os.environ["RUNNER_TEMP"] + "/cosign"
                tree = Path(sys.argv[3])
                for name in ("apt/dists/stable/Release", "apt/pool/main/r/rex-ox/rex-ox_1.2.0-1_amd64.deb",
                             "rpm/x86_64/repodata/repomd.xml", "rpm/aarch64/repodata/repomd.xml"):
                    (tree / name).parent.mkdir(parents=True, exist_ok=True)
                    (tree / name).write_text("synthetic " + name + "\\n")
                Path(sys.argv[5]).write_text("{}\\n")
                print("Repository tree for v1.2.0 (previous generation: none).")
            ''')
            runner_temp = Path(temp) / "runner"
            (runner_temp / "repo/stage").mkdir(parents=True)
            (runner_temp / "pages").mkdir()
            (runner_temp / "pages/install.sh").write_text("#!/bin/sh\n")
            (runner_temp / "pages/index.html").write_text("<p>index</p>\n")
            summary = Path(temp) / "summary.md"
            env = {"PATH": tool_path(), "GITHUB_OUTPUT": str(Path(temp) / "output"), "RUNNER_TEMP": str(runner_temp),
                   "GITHUB_STEP_SUMMARY": str(summary), "STAGED_RELEASE": "42:v1.2.0",
                   "INSTALLER_SOURCE": "refs/tags/v1.2.0", "FINGERPRINT": "F" * 40}
            result, output = self.run_pages_step(script, env, cwd=root, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            site = runner_temp / "pages"
            self.assertEqual(self.build.tree_files(site), sorted([
                "apt/dists/stable/Release", "apt/pool/main/r/rex-ox/rex-ox_1.2.0-1_amd64.deb", "index.html",
                "install.sh", "rex-ox-archive-key.asc", "rex-ox.repo", "rex-ox.sources",
                "rpm/aarch64/repodata/repomd.xml", "rpm/x86_64/repodata/repomd.xml"]))
            indexes = runner_temp / "indexes"
            self.assertEqual(self.build.tree_files(indexes), sorted(self.INDEXES))
            digests = {name: hashlib.sha256((site / name).read_bytes()).hexdigest() for name in self.INDEXES}
            for name in self.INDEXES:
                self.assertEqual((indexes / name).read_bytes(), (site / name).read_bytes())
            self.assertEqual(output, f"release-sha={digests[self.INDEXES[0]]}\n"
                                     f"x86-repomd-sha={digests[self.INDEXES[1]]}\n"
                                     f"arm-repomd-sha={digests[self.INDEXES[2]]}\n")
            text = summary.read_text()
            installer = hashlib.sha256(b"#!/bin/sh\n").hexdigest()
            self.assertIn(f"- Installer: `scripts/install.sh` from `refs/tags/v1.2.0`, SHA-256 `{installer}`\n", text)
            self.assertIn("- Latest release: v1.2.0. The repository serves no release newer than it.\n", text)
            self.assertIn(f"- Archive key fingerprint: `{'F' * 40}`\n", text)
            self.assertIn("Repository tree for v1.2.0", text)

    def test_pages_stage_uploads_the_site_and_only_the_index_files_to_sign(self):
        _, stage, *_ = self.pages_jobs()
        steps = self.steps(stage)
        build = steps.index(self.step(stage, "id: repo\n"))
        upload = ("        if: steps.source.outputs.publish == 'true'\n"
                  "        uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2\n"
                  "        with:\n          name: {name}-${{{{ github.run_attempt }}}}\n"
                  "          path: ${{{{ runner.temp }}}}/{path}/\n          compression-level: 0\n"
                  "          retention-days: 7\n          if-no-files-found: error\n")
        self.assertEqual([step.rstrip("\n") + "\n" for step in steps[build + 1:]], [
            "name: Upload the unsigned site\n        id: site\n" + upload.format(name="unsigned-pages", path="pages"),
            "name: Upload the index files to sign\n        id: indexes\n"
            + upload.format(name="repo-indexes", path="indexes")])

    def test_pages_signing_secret_and_environment_stay_in_the_signing_job(self):
        header, stage, sign, assemble, deploy = self.pages_jobs()
        text = PAGES.read_text()
        self.assertEqual(re.findall(r"secrets\.\w+", text), ["secrets.REPO_SIGNING_SUBKEY"])
        self.assertNotIn("secrets:", text)
        signing = self.step(sign, "name: Sign the approved index files\n")
        self.assertIn("        env:\n          REPO_SIGNING_SUBKEY: ${{ secrets.REPO_SIGNING_SUBKEY }}\n        run: |\n",
                      signing)
        for job in (header, stage, assemble, deploy):
            self.assertNotIn("secrets.", job)
            self.assertNotIn("SIGNING", job)
            self.assertNotIn("repo-sign", job)
        self.assertNotIn("environment:", stage + assemble)
        self.assertEqual(re.findall(r"(?m)^    environment:\n      name: (.+)$", sign), ["repo-sign"])
        self.assertEqual(re.findall(r"(?m)^    environment:\n      name: (.+)$", deploy), ["github-pages"])
        self.assertEqual(text.count("environment:"), 2)
        # Only the signing step sees the key, and it hands the key to the signer on stdin.
        for step in self.steps(sign):
            if step != signing:
                self.assertNotIn("REPO_SIGNING_SUBKEY", step)

    def test_pages_never_signs_or_verifies_with_a_test_key(self):
        text = PAGES.read_text()
        for option in ("--test-key", "--certificate", "--fingerprint"):
            self.assertNotIn(option, text)
        _, _, sign, assemble, _ = self.pages_jobs()
        commands = re.findall(r"scripts/repo/sign-repo\.py (\w+)((?:[^\n\\]|\\\n)*)", sign + assemble)
        self.assertEqual([command for command, _ in commands], ["sign", "verify", "verify"])
        self.assertEqual(" ".join(commands[0][1].replace("\\\n", " ").split()),
                         '--secret-key - --expect "$RUNNER_TEMP/approved.sha256" "$RUNNER_TEMP/indexes"')

    def test_pages_sign_step_keeps_the_key_out_of_child_environments(self):
        _, _, sign, _, _ = self.pages_jobs()
        script = self.pages_step_script(self.step(sign, "name: Sign the approved index files\n"))
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.write_stub(root / "scripts/repo/sign-repo.py", '''
                record = {"args": sys.argv[1:], "stdin": sys.stdin.read(),
                          "env": sorted(key for key, value in os.environ.items() if "synthetic key" in value)}
                Path(os.environ["RUNNER_TEMP"], "record.json").write_text(json.dumps(record))
            ''')
            env = {"PATH": tool_path(), "GITHUB_OUTPUT": str(root / "output"), "RUNNER_TEMP": temp,
                   "REPO_SIGNING_SUBKEY": "-----synthetic key-----\n"}
            result, _ = self.run_pages_step(script, env, cwd=root)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertNotIn("synthetic key", result.stdout + result.stderr)
            record = json.loads((root / "record.json").read_text())
            self.assertEqual(record, {"args": ["sign", "--secret-key", "-", "--expect", f"{temp}/approved.sha256",
                                               f"{temp}/indexes"],
                                      "stdin": "-----synthetic key-----\n", "env": []})

    def test_pages_sign_repo_rechecks_the_staged_artifact_and_digests(self):
        _, _, sign, _, _ = self.pages_jobs()
        names = [re.match(r"(?:name: |uses: )(.+)", step).group(1) for step in self.steps(sign)]
        self.assertEqual(names, [
            "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1",
            "Require approval from the required reviewer", "Download the index files by artifact ID",
            "Unpack the index files and write the approved digests", "Sign the approved index files",
            "Verify the signatures with the committed certificate", "Upload the verified signatures"])
        approval = self.steps(sign)[1]
        self.assertIn("          GH_TOKEN: ${{ github.token }}\n"
                      "        run: bash scripts/repo/check-environment.sh approved\n", approval)
        self.assertIn("        with:\n          artifact-ids: ${{ needs.stage.outputs.indexes-id }}\n"
                      "          path: ${{ runner.temp }}/indexes-download\n"
                      "          skip-decompress: true\n          digest-mismatch: error\n", self.steps(sign)[2])
        unpack = self.steps(sign)[3]
        self.assertIn("          INDEXES_DIGEST: ${{ needs.stage.outputs.indexes-digest }}\n"
                      "          RELEASE_SHA: ${{ needs.stage.outputs.release-sha }}\n"
                      "          X86_REPOMD_SHA: ${{ needs.stage.outputs.x86-repomd-sha }}\n"
                      "          ARM_REPOMD_SHA: ${{ needs.stage.outputs.arm-repomd-sha }}\n", unpack)
        self.assertEqual(tuple(self.sign.SIGNED), self.INDEXES)
        script = self.pages_step_script(unpack)
        with tempfile.TemporaryDirectory() as temp:
            runner_temp = Path(temp)
            members = {name: f"synthetic {name}\n".encode() for name in self.INDEXES}
            digest = self.zip_download(runner_temp / "indexes-download", members)
            digests = {name: hashlib.sha256(data).hexdigest() for name, data in members.items()}
            env = {"PATH": tool_path(), "GITHUB_OUTPUT": str(runner_temp / "output"), "RUNNER_TEMP": temp,
                   "INDEXES_DIGEST": digest, "RELEASE_SHA": digests[self.INDEXES[0]],
                   "X86_REPOMD_SHA": digests[self.INDEXES[1]], "ARM_REPOMD_SHA": digests[self.INDEXES[2]]}
            result, _ = self.run_pages_step(script, env, cwd=ROOT, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            # The approved file is exactly what the signer's digests command prints for these bytes.
            self.assertEqual((runner_temp / "approved.sha256").read_text(),
                             self.sign.digests(self.sign.read_indexes(runner_temp / "indexes")))
            shutil.rmtree(runner_temp / "indexes")
            result, _ = self.run_pages_step(script, env | {"INDEXES_DIGEST": "0" * 64}, cwd=ROOT, timeout=30)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("differs from the digest", result.stderr)
            self.assertFalse((runner_temp / "indexes").exists())
            # The signer gets the three index files and nothing else from the staged site.
            shutil.rmtree(runner_temp / "indexes-download")
            digest = self.zip_download(runner_temp / "indexes-download", members | {"install.sh": b"#!/bin/sh\n"})
            result, _ = self.run_pages_step(script, env | {"INDEXES_DIGEST": digest}, cwd=ROOT, timeout=30)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("must hold exactly", result.stderr)
            self.assertFalse((runner_temp / "indexes").exists())

    def test_pages_verifies_signatures_before_uploading_them(self):
        _, _, sign, assemble, _ = self.pages_jobs()
        steps = self.steps(sign)
        self.assertEqual(steps[5].split("        run: ", 1)[1],
                         '/usr/bin/python3 -I -B scripts/repo/sign-repo.py verify "$RUNNER_TEMP/indexes"\n\n')
        upload = steps[6]
        self.assertIn("        id: upload\n", upload)
        paths = re.findall(r"(?m)^            \$\{\{ runner\.temp \}\}/indexes/(.+)$", upload)
        self.assertEqual(sorted(paths), sorted(self.SIGNATURES))
        self.assertEqual(sorted(path for pair in self.sign.SIGNED.values() for path in pair if path),
                         sorted(self.SIGNATURES))
        steps = self.steps(assemble)
        self.assertEqual(len(steps), 5)
        add = steps[3]
        script = self.pages_step_script(add)
        self.assertTrue(script.rstrip().endswith('/usr/bin/python3 -I -B scripts/repo/sign-repo.py verify "$site"'))
        self.assertIn("          SITE_DIGEST: ${{ needs.stage.outputs.site-digest }}\n"
                      "          SIGNATURES_DIGEST: ${{ needs.sign-repo.outputs.signatures-digest }}\n", add)
        self.assertEqual(steps[4], "uses: actions/upload-pages-artifact@fc324d3547104276b827a68afc52ff2a11cc49c9"
                                   " # v5.0.0\n        with:\n          name: ${{ needs.stage.outputs.artifact }}\n"
                                   "          path: ${{ runner.temp }}/pages\n\n")
        for step, artifact in ((steps[1], "needs.stage.outputs.site-id"),
                               (steps[2], "needs.sign-repo.outputs.signatures-id")):
            self.assertIn(f"          artifact-ids: ${{{{ {artifact} }}}}\n", step)
            self.assertIn("          skip-decompress: true\n          digest-mismatch: error\n", step)

    def test_pages_assemble_adds_only_the_signatures_and_verifies_the_site(self):
        _, _, _, assemble, _ = self.pages_jobs()
        script = self.pages_step_script(self.steps(assemble)[3])
        with tempfile.TemporaryDirectory() as temp:
            root = self.fake_root(temp, "scripts/repo/artifact.py")
            self.write_stub(root / "scripts/repo/sign-repo.py", '''
                site = Path(sys.argv[2])
                files = sorted(str(path.relative_to(site)) for path in site.rglob("*") if path.is_file())
                Path(os.environ["RUNNER_TEMP"], "verified.json").write_text(json.dumps([sys.argv[1:], files]))
            ''')
            site_files = {"install.sh": b"#!/bin/sh\n", **{name: b"index\n" for name in self.INDEXES}}
            for name, signatures, status in (
                ("signatures", {name: b"signature\n" for name in self.SIGNATURES}, 0),
                ("extra file", {**{name: b"signature\n" for name in self.SIGNATURES}, "extra.html": b"x"}, 1),
                ("missing signature", {name: b"signature\n" for name in self.SIGNATURES[1:]}, 1),
            ):
                with self.subTest(name):
                    runner_temp = Path(temp) / name.replace(" ", "-")
                    site_digest = self.zip_download(runner_temp / "site-download", site_files)
                    signature_digest = self.zip_download(runner_temp / "signatures-download", signatures)
                    env = {"PATH": tool_path(), "GITHUB_OUTPUT": str(runner_temp / "output"),
                           "RUNNER_TEMP": str(runner_temp), "SITE_DIGEST": site_digest,
                           "SIGNATURES_DIGEST": signature_digest}
                    result, _ = self.run_pages_step(script, env, cwd=root, timeout=30)
                    self.assertEqual(result.returncode, status, result.stderr)
                    if status:
                        self.assertFalse((runner_temp / "verified.json").exists())
                        continue
                    args, files = json.loads((runner_temp / "verified.json").read_text())
                    self.assertEqual(args, ["verify", str(runner_temp / "pages")])
                    self.assertEqual(files, sorted([*site_files, *self.SIGNATURES]))

    def test_pages_deploy_rechecks_latest_and_uses_the_stage_attempt_artifact(self):
        *_, deploy = self.pages_jobs()
        latest, deployment = self.steps(deploy)
        self.assertIn("        id: latest\n", latest)
        self.assertIn("          GH_TOKEN: ${{ github.token }}\n"
                      "          STAGED_RELEASE: ${{ needs.stage.outputs.release }}\n"
                      "          STAGED_FALLBACK_SHA: ${{ needs.stage.outputs.fallback_sha }}\n", latest)
        self.assertIn("        if: steps.latest.outputs.publish == 'true'\n"
                      "        with:\n          artifact_name: ${{ needs.stage.outputs.artifact }}\n", deployment)
        script = self.pages_step_script(latest)
        with tempfile.TemporaryDirectory() as temp:
            env = self.pages_api_env(temp) | {"STAGED_RELEASE": "42:v2.3.4", "STAGED_FALLBACK_SHA": "",
                                             "GITHUB_RUN_ATTEMPT": "2"}
            for name, update, status, allowed in (
                ("deploy-only retry with the current release", {}, 0, True),
                ("new release since staging", {"LATEST_RELEASE": "43:v2.4.0"}, 0, False),
                ("release replaced at the same tag", {"LATEST_RELEASE": "43:v2.3.4"}, 0, False),
                ("release tag changed", {"LATEST_RELEASE": "42:v2.4.0"}, 0, False),
                ("API unavailable", {"API_STATUS": "1"}, 1, False),
                ("empty response and missing stage output", {"LATEST_RELEASE": "", "STAGED_RELEASE": ""}, 0, False),
            ):
                with self.subTest(case=name):
                    result, output = self.run_pages_step(script, env | update)
                    self.assertEqual(result.returncode, status, result.stderr)
                    self.assertEqual(output, "publish=true\n" if allowed else "")

    def test_pages_deploy_rechecks_main_only_for_a_staged_fallback(self):
        *_, deploy = self.pages_jobs()
        latest, _ = self.steps(deploy)
        script = self.pages_step_script(latest)
        sha = "a" * 40
        with tempfile.TemporaryDirectory() as temp:
            env = self.pages_api_env(temp) | {"STAGED_RELEASE": "42:v2.3.4", "STAGED_FALLBACK_SHA": sha,
                                             "MAIN_SHA": sha, "MAIN_API_STATUS": "0", "GITHUB_RUN_ATTEMPT": "2"}
            for name, update, status, allowed in (
                ("current fallback retry", {}, 0, True),
                ("stale fallback retry with the same release", {"MAIN_SHA": "b" * 40}, 0, False),
                ("unavailable main API despite matching output", {"MAIN_API_STATUS": "1"}, 1, False),
                ("empty main response", {"MAIN_SHA": ""}, 0, False),
                ("new release with a current fallback", {"LATEST_RELEASE": "43:v2.4.0"}, 0, False),
                ("release tag retry ignores main", {"STAGED_FALLBACK_SHA": "", "MAIN_API_STATUS": "1"}, 0, True),
            ):
                with self.subTest(case=name):
                    result, output = self.run_pages_step(script, env | update)
                    self.assertEqual(result.returncode, status, result.stderr)
                    self.assertEqual(output, "publish=true\n" if allowed else "")

    def test_pages_pins_actions_and_limits_permissions(self):
        header, stage, sign, assemble, deploy = self.pages_jobs()
        self.assertIn("\npermissions: {}\n", header)
        read = "      contents: read\n"
        for job, permissions in ((stage, read + "      actions: read\n"), (sign, read + "      actions: read\n"),
                                 (assemble, read),
                                 (deploy, read + "      pages: write\n      id-token: write\n")):
            self.assertEqual(re.findall(r"(?m)^    runs-on: (.+)$", job), ["ubuntu-24.04"])
            self.assertEqual(re.findall(r"(?m)^    permissions:\n((?:      .+\n)+)", job), [permissions])
        self.assertNotRegex(header + stage + sign + assemble, r":[ \t]*write\b")
        self.assertNotRegex(header + stage + sign + assemble + deploy, r"pull_request|continue-on-error")
        # The read-only token reaches the release and environment APIs only.
        self.assertEqual(len(re.findall(r"GH_TOKEN: \$\{\{ github\.token \}\}", stage)), 3)
        self.assertEqual(len(re.findall(r"GH_TOKEN: \$\{\{ github\.token \}\}", sign)), 1)
        self.assertNotIn("github.token", assemble)
        self.assertEqual((header + stage + sign + assemble + deploy).count("github.token"), 5)
        checkout = "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1"
        upload = "actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2"
        download = "actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333 # v8.0.2"
        uses = {job: re.findall(r"(?m)^ +(?:- )?uses: (.+)$", text)
                for job, text in (("stage", stage), ("sign", sign), ("assemble", assemble), ("deploy", deploy))}
        self.assertEqual(uses, {
            "stage": [checkout, checkout, checkout, upload, upload],
            "sign": [checkout, download, upload],
            "assemble": [checkout, download, download,
                         "actions/upload-pages-artifact@fc324d3547104276b827a68afc52ff2a11cc49c9 # v5.0.0"],
            "deploy": ["actions/deploy-pages@368f82528645a54fb793d4d04e342629a3f51346 # v5.0.1"],
        })
        self.assertEqual(len(re.findall(r"(?m)^ +run:", deploy)), 1)


# Patterns the rehearsal workflow must not contain, matched without regard to case.
REHEARSAL_FORBIDDEN = (
    r"""["']?\benvironment\b["']?\s*:""", r"\bsecrets\b", r"repo[-_]sign", r"id-token", r"\bpages\s*:",
    r":[ \t]*write\b", r"upload-pages-artifact", r"deploy-pages", r"pull_request", r"continue-on-error",
    r"\bvars\b", r"workflow_call", r"run-id\s*:", r"github-token\s*:",
)
ENVIRONMENT_KEY = re.compile(r"""(?im)^.*["']?\benvironment\b["']?\s*:.*$""")
# The only environments any workflow may name, by workflow and job.
ALLOWED_ENVIRONMENTS = {
    "pages.yml": {"sign-repo": ["repo-sign"], "deploy": ["github-pages"]},
    "release-linux.yml": {"sign": ["${{ inputs.mode == 'release' && 'release-sign' || 'rehearsal-sign' }}"],
                          "draft": ["release-draft"]},
}


def rehearsal_violations(text):
    return [pattern for pattern in REHEARSAL_FORBIDDEN if re.search(pattern, text, re.IGNORECASE)]


def environment_names(text):
    """The environment each environment key names; a key in any other form is returned as unreadable."""
    names = []
    for match in ENVIRONMENT_KEY.finditer(text):
        name = re.match(r"\n      name: (.+)\n", text[match.end():])
        names.append(name.group(1) if match.group() == "    environment:" and name else f"unreadable: {match.group()}")
    return names


def workflow_jobs(text):
    header, _, jobs = text.partition("\njobs:\n")
    sections = re.split(r"(?m)^  ([\w-]+):\n", jobs)
    return header, dict(zip(sections[1::2], sections[2::2]))


# A key line whose value is a literal or folded block scalar. YAML reads the
# lines inside such a block as text, without escapes, keys or aliases.
BLOCK_SCALAR = re.compile(r"""^(\s*)(?:- )?(?:[^#'"\s][^:#]*|"[^"]*"|'[^']*'):\s*[|>][-+0-9]*\s*(?:#.*)?$""")
# Spellings a text check cannot read the way YAML does: escapes in double-quoted
# scalars, anchors, aliases, tags and explicit "? " keys.
YAML_INDIRECTION = re.compile(r"""\\|(?:^\s*(?:- )?|:\s+|[\[,]\s*|(?<![${])\{\s*)[&*!][^\s,\]}]|^\s*(?:- )?\?(?:\s|$)""")


def yaml_indirection(text):
    """Lines outside block scalars that YAML could read differently from their text."""
    found, block = [], None
    for number, line in enumerate(text.split("\n"), 1):
        indent = len(line) - len(line.lstrip(" "))
        if block is not None and (not line.strip() or indent > block):
            continue
        block = None
        match = BLOCK_SCALAR.match(line)
        if match:
            block = len(match.group(1))
        elif YAML_INDIRECTION.search(line):
            found.append(f"{number}: {line.strip()}")
    return found


def signing_reach_violations(workflows):
    """Places outside pages.yml's sign-repo job that name an environment, a secret or the signing key."""
    found = []
    for name, text in workflows.items():
        header, jobs = workflow_jobs(text)
        if environment_names(header) or re.search(r"(?i)\bsecrets\b|repo[-_]sign", header):
            found.append(f"{name}: header")
        for job, body in jobs.items():
            if environment_names(body) != ALLOWED_ENVIRONMENTS.get(name, {}).get(job, []):
                found.append(f"{name} {job}: environment {environment_names(body)}")
            signing_job = name == "pages.yml" and job == "sign-repo"
            if not signing_job and re.search(r"(?i)\bsecrets\b|repo[-_]sign", body):
                found.append(f"{name} {job}: names a secret or the signing key")
            if signing_job and re.findall(r"(?i)\bsecrets\b.*", body) != ["secrets.REPO_SIGNING_SUBKEY }}"]:
                found.append(f"{name} {job}: secrets other than REPO_SIGNING_SUBKEY")
    return found


class RepoRehearsalTests(unittest.TestCase):
    """The repository rehearsal signs with a throwaway key and can reach no secret, environment or deployment."""

    def jobs(self):
        header, jobs = REHEARSE.read_text().split("\njobs:\n", 1)
        sections = re.split(r"(?m)^  ([\w-]+):\n", jobs)
        self.assertEqual(sections[1::2], ["rehearse", "upgrades"])
        return header, *sections[2::2]

    @staticmethod
    def steps(job):
        return re.split(r"(?m)^      - ", job)[1:]

    def named(self, job, name):
        found = [step for step in self.steps(job) if step.startswith(f"name: {name}\n")]
        self.assertEqual(len(found), 1, name)
        return found[0]

    def test_rehearsal_is_dispatch_only_and_read_only(self):
        header, rehearse, upgrades = self.jobs()
        self.assertIn("\non:\n  workflow_dispatch:\n\npermissions: {}\n", header)
        # Its own group: sharing github-pages would queue it behind a publication.
        self.assertIn("\nconcurrency:\n  group: repo-rehearse-${{ github.ref }}\n  cancel-in-progress: true\n",
                      header)
        self.assertEqual(header.count("concurrency:"), 1)
        self.assertNotIn("concurrency", rehearse + upgrades)
        triggers = header.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        self.assertEqual(re.findall(r"(?m)^  (\w+):", triggers), ["workflow_dispatch"])
        self.assertNotIn("inputs:", triggers)
        for job in (rehearse, upgrades):
            self.assertEqual(re.findall(r"(?m)^    permissions:\n((?:      .+\n)+)", job), ["      contents: read\n"])
        self.assertEqual(re.findall(r"(?m)^    runs-on: (.+)$", rehearse), ["ubuntu-24.04"])
        self.assertEqual(re.findall(r"(?m)^    runs-on: (.+)$", upgrades), ["${{ matrix.runner }}"])
        self.assertIn("        runner: [ubuntu-24.04, ubuntu-24.04-arm]\n", upgrades)
        # The read-only token lists releases and downloads their assets only.
        self.assertEqual(REHEARSE.read_text().count("github.token"), 2)
        for name in ("Find the latest release", "Download the releases to serve"):
            self.assertIn("          GH_TOKEN: ${{ github.token }}\n", self.named(rehearse, name))

    def test_rehearsal_cannot_reach_the_signing_secret_environment_or_deployment(self):
        self.assertEqual(rehearsal_violations(REHEARSE.read_text()), [])

    def test_rehearsal_checks_catch_other_spellings(self):
        text = REHEARSE.read_text()
        anchor = "    runs-on: ubuntu-24.04\n"
        self.assertEqual(text.count(anchor), 1)
        for added in ('    "environment": ${{ format(\'repo-{0}\', \'sign\') }}\n',
                      "    'Environment': {name: production}\n", "    ENVIRONMENT:\n      name: elsewhere\n",
                      "    env:\n      KEY: ${{ Secrets.SOMETHING }}\n", "    env:\n      ALL: ${{ toJSON(SECRETS) }}\n",
                      "    permissions:\n      Pages: Write\n", "    env:\n      FLAG: ${{ VARS.FLAG }}\n",
                      "    continue-on-error: true\n", "    env:\n      NAME: Repo-Sign\n"):
            with self.subTest(added=added):
                self.assertNotEqual(rehearsal_violations(text.replace(anchor, anchor + added)), [])

    def test_rehearsal_signs_and_verifies_only_with_the_throwaway_key(self):
        _, rehearse, upgrades = self.jobs()
        commands = re.findall(r"scripts/repo/sign-repo\.py (\w+)((?:[^\n\\]|\\\n)*)", rehearse + upgrades)
        self.assertEqual([(command, " ".join(args.replace("\\\n", " ").split())) for command, args in commands], [
            ("digests", '"$site" > "$work/approved.sha256"'),
            ("sign", '"${test_key[@]}" --secret-key "$key/secret.asc" --expect "$RUNNER_TEMP/repo/approved.sha256" '
                     '"$RUNNER_TEMP/indexes"'),
            ("verify", '"${test_key[@]}" "$site"')])
        sign = self.named(rehearse, "Sign with the throwaway key and verify the site")
        self.assertIn('          test_key=(--test-key --certificate "$key/rex-ox-archive-key.asc" '
                      '--fingerprint "$FINGERPRINT")\n', sign)
        self.assertIn("          FINGERPRINT: ${{ steps.key.outputs.fingerprint }}\n", sign)
        key = self.named(rehearse, "Make a throwaway archive key")
        self.assertIn("        id: key\n", key)
        self.assertIn(" ed25519 cert never\n", key)
        self.assertIn('--quick-add-key "$fingerprint" ed25519 sign never\n', key)
        # The secret subkey export stays private and is gone before the upload.
        self.assertIn('(umask 077 && "${gpg[@]}" --armor --export-secret-subkeys "$fingerprint" > "$key/secret.asc")\n',
                      key)
        self.assertLess(sign.index('rm -f -- "$key/secret.asc"'), sign.index("sign-repo.py verify"))
        self.assertNotIn("secret", self.named(rehearse, "Upload the rehearsed site"))

    def test_rehearsal_stages_with_the_publishing_commands(self):
        pages = PagesTests()
        _, pages_stage, *_ = pages.pages_jobs()
        _, rehearse, _ = self.jobs()
        for name in ("Stage the installer and index", "Install createrepo_c and the pinned Cosign",
                     "Download the releases to serve"):
            with self.subTest(name):
                self.assertEqual(self.named(rehearse, name), pages.step(pages_stage, f"name: {name}\n"))
        # The build step differs only in these lines: the certificate it puts on
        # the site, the installer source (a rehearsal has no fallback step) and
        # the summary heading.
        differences = (
            ('          cp -- packaging/repo/rex-ox-archive-key.asc packaging/repo/rex-ox.sources '
             'packaging/repo/rex-ox.repo "$site/"\n',
             '          cp -- "$RUNNER_TEMP/throwaway/rex-ox-archive-key.asc" packaging/repo/rex-ox.sources '
             'packaging/repo/rex-ox.repo "$site/"\n'),
            ("          INSTALLER_SOURCE: ${{ steps.installer.outputs.fallback_sha || steps.source.outputs.ref }}\n",
             "          INSTALLER_SOURCE: ${{ steps.source.outputs.ref }}\n"),
            ("            printf '## Pages deployment for review\\n\\n'\n",
             "            printf '## Repository rehearsal (nothing is deployed)\\n\\n'\n"),
        )
        name = "Verify the packages and build the unsigned repository"
        published = pages.step(pages_stage, f"name: {name}\n")
        for pages_line, rehearsal_line in differences:
            self.assertEqual(published.count(pages_line), 1, pages_line)
            published = published.replace(pages_line, rehearsal_line)
        self.assertEqual(self.named(rehearse, name), published)
        self.assertNotIn("steps.installer", REHEARSE.read_text())
        names = [re.match(r"(?:name: |uses: )(.+)", step).group(1) for step in self.steps(rehearse)]
        self.assertEqual(names, [
            "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1", "Find the latest release",
            "Stage the installer and index", "Install createrepo_c and the pinned Cosign",
            "Make a throwaway archive key", "Download the releases to serve", name,
            "Sign with the throwaway key and verify the site", "Upload the rehearsed site"])

    def test_rehearsal_uploads_the_site_for_five_days_and_tests_it_by_digest(self):
        _, rehearse, upgrades = self.jobs()
        self.assertEqual(self.named(rehearse, "Upload the rehearsed site"), (
            "name: Upload the rehearsed site\n        id: site\n        if: steps.source.outputs.publish == 'true'\n"
            "        uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2\n"
            "        with:\n          name: repo-rehearsal-${{ github.run_attempt }}\n"
            "          path: ${{ runner.temp }}/pages/\n          compression-level: 0\n"
            "          retention-days: 5\n          if-no-files-found: error\n\n"))
        download = self.named(upgrades, "Download the rehearsed site by artifact ID")
        self.assertIn("          artifact-ids: ${{ needs.rehearse.outputs.site-id }}\n", download)
        self.assertIn("          skip-decompress: true\n          digest-mismatch: error\n", download)
        unpack = self.named(upgrades, "Unpack the rehearsed site")
        self.assertIn('scripts/repo/artifact.py unpack --sha256 "$SITE_DIGEST"', unpack)
        self.assertIn("          SITE_DIGEST: ${{ needs.rehearse.outputs.site-digest }}\n", unpack)
        matrix = re.findall(r"scripts/test-repo-upgrades\.py ([^\n\\]*)", upgrades)
        self.assertEqual(matrix, ['--results "$RUNNER_TEMP/synthetic.md"', '--tree "$RUNNER_TEMP/site" '])

    def test_rehearsal_pins_its_actions(self):
        _, rehearse, upgrades = self.jobs()
        checkout = "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1"
        uses = {job: re.findall(r"(?m)^ +(?:- )?uses: (.+)$", text)
                for job, text in (("rehearse", rehearse), ("upgrades", upgrades))}
        self.assertEqual(uses, {
            "rehearse": [checkout, "actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2"],
            "upgrades": [checkout, "actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333 # v8.0.2"]})

    def test_workflow_files_spell_every_key_and_value_literally(self):
        files = sorted(path for path in (ROOT / ".github").rglob("*") if path.suffix in (".yml", ".yaml"))
        self.assertIn(REHEARSE, files)
        self.assertIn(ROOT / ".github/actions/build-release/action.yml", files)
        for path in files:
            with self.subTest(file=str(path.relative_to(ROOT))):
                self.assertEqual(yaml_indirection(path.read_text()), [])

    def test_escaped_and_aliased_spellings_are_refused(self):
        spellings = [
            '    "\\x65nvironment": repo-sign\n', '    "\\u0065nvironment": repo-sign\n',
            '    "\\U00000065nvironment": repo-sign\n', '    "environ\\x6dent":\n      name: repo-sign\n',
            '    env:\n      KEY: "${{ \\x73ecrets.REPO_SIGNING_SUBKEY }}"\n',
            '    env:\n      KEY: "${{ \\u0073ecrets.OTHER }}"\n',
            '    env:\n      KEY: "${{ \\U00000073ecrets.OTHER }}"\n',
            '    env:\n      KEY: "${{ secret\\u0073.OTHER }}"\n',
            '    ? environment\n    : repo-sign\n', '    &key environment: repo-sign\n',
            '    *key : repo-sign\n', '    environment: !!str repo-sign\n', '    env: {KEY: *key}\n',
        ]
        texts = {REHEARSE.name: ("    timeout-minutes: 30\n", REHEARSE.read_text()),
                 CI.name: (None, CI.read_text())}
        for name, (anchor, text) in texts.items():
            anchor = anchor or re.search(r"(?m)^    runs-on: .+\n", text).group()
            self.assertIn(anchor, text)
            for added in spellings:
                with self.subTest(workflow=name, added=added):
                    self.assertNotEqual(yaml_indirection(text.replace(anchor, anchor + added, 1)), [])
        # Shell escapes inside a run block are literal text to YAML and stay allowed.
        block = REHEARSE.read_text().replace("          key=\"$RUNNER_TEMP/throwaway\"\n",
                                             "          key=\"$RUNNER_TEMP/throwaway\"\n          printf '\\x65\\n'\n")
        self.assertNotEqual(block, REHEARSE.read_text())
        self.assertEqual(yaml_indirection(block), [])

    def test_only_the_pages_signing_job_names_the_signing_secret_or_environment(self):
        workflows = {path.name: path.read_text() for path in sorted(PUBLIC.iterdir())}
        self.assertIn(REHEARSE.name, workflows)
        self.assertEqual(signing_reach_violations(workflows), [])
        for path in (ROOT / ".github").rglob("*"):
            if path.is_file() and path.parent != PUBLIC:
                with self.subTest(file=str(path.relative_to(ROOT))):
                    text = path.read_text(errors="replace")
                    self.assertNotRegex(text, r"(?i)repo[-_]sign|\bsecrets\b")
                    self.assertEqual(environment_names(text), [])

    def test_signing_reach_checks_catch_other_spellings(self):
        workflows = {path.name: path.read_text() for path in sorted(PUBLIC.iterdir())}
        anchor = "    timeout-minutes: 30\n"
        for name, job_anchor in ((REHEARSE.name, anchor), (CI.name, None), (PAGES.name, None)):
            text = workflows[name]
            if job_anchor is None:
                # The first job of the workflow.
                job_anchor = re.search(r"(?m)^    runs-on: .+\n", text).group()
            for added in ('    "environment": ${{ format(\'repo-{0}\', \'sign\') }}\n',
                          "    'environment': {name: repo-sign}\n", "    Environment:\n      name: github-pages\n",
                          "    env:\n      KEY: ${{ Secrets.REPO_SIGNING_SUBKEY }}\n",
                          "    env:\n      ALL: ${{ toJSON(SECRETS) }}\n", "    env:\n      NAME: Repo-Sign\n"):
                with self.subTest(workflow=name, added=added):
                    self.assertNotEqual(signing_reach_violations(
                        workflows | {name: text.replace(job_anchor, job_anchor + added, 1)}), [])
        # The approved environments stay allowed only in their jobs.
        moved = workflows[PAGES.name].replace("      name: github-pages\n", "      name: repo-sign\n")
        self.assertNotEqual(signing_reach_violations(workflows | {PAGES.name: moved}), [])


class RepoEnvironmentTests(unittest.TestCase):
    SCRIPT = ROOT / "scripts/repo/check-environment.sh"

    def setUp(self):
        self.temp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        gh = self.temp / "gh"
        gh.write_text('''#!/bin/bash
set -eu
[[ $GH_TOKEN == fixture && $# == 6 && $1 == api && $2 == --hostname && $3 == github.com &&
   $4 == --method && $5 == GET ]]
case $6 in
    repos/zzwong/rex-ox/environments/repo-sign) printf '%s\\n' "$ENVIRONMENT" ;;
    repos/zzwong/rex-ox/environments/repo-sign/deployment-branch-policies) printf '%s\\n' "$POLICIES" ;;
    repos/zzwong/rex-ox/actions/runs/321/approvals) printf '%s\\n' "$REVIEWS" ;;
    *) exit 98 ;;
esac
''')
        gh.chmod(0o755)
        self.environment = dict(name="repo-sign", id=77, can_admins_bypass=False,
                                deployment_branch_policy=dict(custom_branch_policies=True, protected_branches=False),
                                protection_rules=[dict(type="wait_timer", wait_timer=0),
                                                  dict(type="required_reviewers", prevent_self_review=False,
                                                       reviewers=[dict(type="User", reviewer=dict(id=38))])])
        self.policies = dict(total_count=2, branch_policies=[dict(type="tag", name="v*"),
                                                             dict(type="branch", name="main")])
        self.review = dict(state="approved", user=dict(id=38), environments=[dict(id=77, name="repo-sign")])

    def check(self, *args, environment=None, policies=None, reviews=None, run_id="321"):
        env = {"PATH": tool_path(self.temp, inherit=True), "GH_TOKEN": "fixture", "GITHUB_RUN_ID": run_id,
               "ENVIRONMENT": json.dumps(environment or self.environment),
               "POLICIES": json.dumps(policies or self.policies),
               "REVIEWS": json.dumps([self.review] if reviews is None else reviews)}
        return run(["bash", str(self.SCRIPT), *args], env, inherit=True, capture_output=True, text=True, timeout=10)

    def test_accepts_the_documented_environment_and_approval(self):
        for args in ((), ("approved",)):
            with self.subTest(args=args):
                result = self.check(*args)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("repo-sign requires approval from one reviewer", result.stdout)

    def test_refuses_an_environment_that_is_not_an_approval_gate(self):
        reviewers = self.environment["protection_rules"][1]
        for name, change in (
            ("admin bypass", dict(can_admins_bypass=True)),
            ("protected branches only", dict(deployment_branch_policy=dict(custom_branch_policies=False,
                                                                           protected_branches=True))),
            ("no reviewers", dict(protection_rules=[])),
            ("team reviewer", dict(protection_rules=[{**reviewers, "reviewers": [dict(type="Team", reviewer=dict(id=38))]}])),
            ("two reviewers", dict(protection_rules=[{**reviewers, "reviewers": reviewers["reviewers"] * 2}])),
            ("another environment", dict(name="release-sign")),
        ):
            with self.subTest(name):
                result = self.check(environment={**self.environment, **change})
                self.assertEqual(result.returncode, 1)
                self.assertIn("Configure repo-sign with one required reviewer", result.stderr)

    def test_refuses_other_deployment_refs(self):
        for name, policies in (
            ("tag only", [dict(type="tag", name="v*")]),
            ("any branch", [dict(type="tag", name="v*"), dict(type="branch", name="*")]),
            ("main as a tag", [dict(type="tag", name="v*"), dict(type="tag", name="main")]),
            ("extra rule", [dict(type="tag", name="v*"), dict(type="branch", name="main"),
                            dict(type="tag", name="rehearsal-linux-*")]),
        ):
            with self.subTest(name):
                result = self.check(policies=dict(total_count=len(policies), branch_policies=policies))
                self.assertEqual(result.returncode, 1)
                self.assertIn("Limit repo-sign to the branch main and the tag pattern v*", result.stderr)

    def test_signing_job_requires_the_reviewers_approval(self):
        for name, reviews in (("none", []), ("rejected", [{**self.review, "state": "rejected"}]),
                              ("another user", [{**self.review, "user": dict(id=39)}]),
                              ("another environment", [{**self.review, "environments": [dict(id=78, name="release-sign")]}])):
            with self.subTest(name):
                result = self.check("approved", reviews=reviews)
                self.assertEqual(result.returncode, 1)
                self.assertIn("no approval for this environment", result.stderr)
        result = self.check("approved", run_id="")
        self.assertEqual(result.returncode, 1)
        self.assertIn("inside the signing job", result.stderr)
        result = self.check("unexpected")
        self.assertEqual(result.returncode, 1)
        self.assertIn("Usage", result.stderr)


class WorkflowTests(unittest.TestCase):
    # The public repository leaves CI_RUNS_ON unset. Runner admission on the forge,
    # not these workflows, decides which repositories may use their own runners.
    def test_ci_runner_comes_from_the_repository_variable_with_a_hosted_default(self):
        runner = "${{ fromJSON(vars.CI_RUNS_ON || '\"ubuntu-24.04\"') }}"
        self.assertEqual(set(PUBLIC.iterdir()), {CI, PREVIEW, PACKAGE, DISPATCH, PAGES, REHEARSE})
        for path, runners in ((CI, [runner] * 2),
                              (PREVIEW, ["ubuntu-24.04", "${{ matrix.runner }}", "ubuntu-24.04-arm"] + ["ubuntu-24.04"] * 3),
                              (PACKAGE, [runner])):
            text = path.read_text()
            with self.subTest(workflow=path.name):
                self.assertEqual(re.findall(r"^ +runs-on:[ \t]*(.*)$", text, re.M), runners)
                self.assertEqual(re.findall(r"^    uses: (.+)$", text, re.M),
                                 ["./.github/workflows/package-linux.yml"] if path == PREVIEW else [])
                self.assertNotRegex(text, r"pull_request_target|secrets\.|environment:|id-token:|:[ \t]*write\b")

    def test_public_workflows_do_not_name_the_runner_pool(self):
        for path in (CI, PREVIEW, PACKAGE, DISPATCH, PAGES, REHEARSE):
            with self.subTest(workflow=path.name):
                text = path.read_text()
                self.assertNotRegex(text, r"(?m)^ +runs-on:[ \t]*\[")
                self.assertNotIn("self-hosted", text)
                self.assertNotIn("rex-ox-lab-", text)

    def test_hosted_package_preview_is_manual_only(self):
        triggers = PREVIEW.read_text().split("permissions:", 1)[0]
        self.assertEqual(re.findall(r"^  (\w+):", triggers, re.M), ["workflow_dispatch"])
        self.assertIn("    tags: ['v*', 'rehearsal-linux-*']", CI.read_text())
        for tag in ("v1.2.3", "rehearsal-linux-321"):
            result = run(['bash', str(ROOT / 'scripts/ci.sh'), 'scope'],
                         {'GITHUB_EVENT_NAME': 'push', 'GITHUB_REF': f'refs/tags/{tag}'},
                         inherit=True, capture_output=True, text=True, check=True).stdout
            self.assertEqual(result, 'code=true\ndeps=true\nscope=full\nreplay=true\n')
        text = PACKAGE.read_text()
        job, steps = text.split("    steps:\n", 1)
        self.assertIn("  workflow_call:\n", job)
        self.assertIn("github.event_name == 'workflow_dispatch' && github.ref_type == 'branch'", job)
        self.assertNotRegex(job, r"pull_request|'push'|'schedule'|seed-only")
        self.assertIn("'native-release-main-writer'", job)
        self.assertIn("cancel-in-progress: false", job)
        self.assertIn("PACKAGE_CACHE_MODE: hosted-preview", job)
        restore = steps.split("id: restore-native", 1)[1].split("      - name:", 1)[0]
        self.assertNotIn("restore-keys:", restore)
        prune = steps.split("id: prune-native", 1)[1].split("      - name:", 1)[0]
        self.assertIn("github.ref == 'refs/heads/main'", prune)
        self.assertIn("steps.package.outcome == 'success'", prune)
        self.assertIn("steps.smoke.outcome == 'success' && steps.smoke-rpm.outcome == 'success'", prune)
        self.assertIn("scripts/native-release-cache.sh prune", prune)
        self.assertIn("if: steps.prune-native.outcome == 'success'", steps)

    def test_manual_package_qualification_selectors_and_permissions(self):
        text = PREVIEW.read_text()
        triggers, jobs = text.split("\njobs:\n", 1)
        self.assertEqual(re.findall(r"^      (\w+):$", triggers, re.M), ["qualification", "release_tag"])
        self.assertIn("        type: choice\n        default: preview\n", triggers)
        self.assertRegex(triggers, r"(?m)^      release_tag:\n        description: .+\n        type: string\n        required: false$")
        self.assertEqual(re.findall(r"^          - (\S+)$", triggers, re.M),
                         ["preview", "native-arm", "fedora-runtime", "debian-runtime", "nixos-desktop", "release-build"])
        self.assertIn("\npermissions:\n  contents: read\n  actions: read\n", triggers)
        sections = re.split(r"(?m)^  ([\w-]+):\n", jobs)
        jobs = dict(zip(sections[1::2], sections[2::2], strict=True))
        self.assertEqual(set(jobs), {"reject-release-tag", "package-x86_64", "native-arm", "fedora-runtime",
                                     "debian-runtime", "nixos-desktop", "release-build"})
        rejected = jobs.pop("reject-release-tag")
        self.assertIn("    if: inputs.qualification != 'nixos-desktop' && inputs.release_tag != ''\n", rejected)
        self.assertIn("    permissions: {}\n", rejected)
        self.assertNotRegex(rejected, r"\bneeds:|\buses:")
        script = textwrap.dedent(rejected.split("        run: |\n", 1)[1])
        rejected_run = run(["bash", "-eo", "pipefail", "-c", script], inherit=True,
                           capture_output=True, text=True, timeout=5)
        self.assertEqual(rejected_run.returncode, 1, rejected_run.stderr)
        self.assertIn("::error::A published release tag is only supported with nixos-desktop.", rejected_run.stdout)
        for name, selector in (("package-x86_64", "preview"), ("native-arm", "native-arm"),
                               ("fedora-runtime", "fedora-runtime"), ("debian-runtime", "debian-runtime"),
                               ("nixos-desktop", "nixos-desktop"), ("release-build", "release-build")):
            tag_gate = " && inputs.release_tag == ''" if selector != "nixos-desktop" else ""
            self.assertIn("    if: github.event_name == 'workflow_dispatch' && github.ref_type == 'branch'"
                          f" && inputs.qualification == '{selector}'{tag_gate}\n", jobs[name])
        preview = jobs.pop("package-x86_64")
        self.assertIn("    uses: ./.github/workflows/package-linux.yml\n", preview)
        for name, job in jobs.items():
            self.assertRegex(job, r"(?m)^    permissions:\n      contents: read\n    \S")
            self.assertNotRegex(job, r"actions/cache|GH_TOKEN|GITHUB_TOKEN|secrets\.|continue-on-error")
            if name != "debian-runtime":
                self.assertNotIn("upload-artifact", job)
            self.assertEqual(job.count("cache: false"), 1)
            self.assertNotIn("setup-rust-toolchain@", job)  # It resolves a cache action even with caching off.
            if name == "release-build":
                continue  # This job shares the signed build script instead of preparing a preview build.
            self.assertIn("scripts/ci.sh rust", job)
            self.assertIn("rustup component add rust-docs", job)
            self.assertIn("scripts/native-release-cache.sh packages", job)
            self.assertEqual(re.findall(r"scripts/native-release-cache\.sh (\w+)", job), ["packages"])
            self.assertIn("scripts/build-cache.sh run --ensure -- scripts/package-linux.sh --tar-only --timings", job)
            if name != "nixos-desktop":
                self.assertIn('scripts/linux-glibc-floor.sh', job)
        nixos = jobs["nixos-desktop"]
        self.assertIn("    name: NixOS desktop qualification\n", nixos)
        self.assertIn("    runs-on: ubuntu-24.04\n", nixos)
        self.assertIn("      contents: read\n", nixos)
        self.assertIn("          persist-credentials: false\n", nixos)
        self.assertNotRegex(nixos, r"restore-keys|cache: true|id-token:|: write|\bneeds:")
        self.assertLess(nixos.index("scripts/qualify-nixos.sh --preflight"), nixos.index("scripts/package-linux.sh"))
        self.assertEqual(nixos.count("if: inputs.release_tag == ''"), 2)
        self.assertEqual({name for name, job in jobs.items() if "${{ inputs.release_tag }}" in job}, {"nixos-desktop"})
        self.assertIn("RELEASE_TAG: ${{ inputs.release_tag }}", nixos)
        self.assertIn('args=(--release-tag "$RELEASE_TAG")', nixos)
        self.assertIn('args=(--archive "$archive")', nixos)
        self.assertIn('scripts/qualify-nixos.sh "${args[@]}" | tee "$scratch/qualification.log"', nixos)
        self.assertEqual(nixos.count("sudo setfacl"), 1)
        self.assertIn('>> "$GITHUB_STEP_SUMMARY"', nixos)
        arm = jobs["native-arm"]
        self.assertIn('scripts/test-linux-package-runtime.sh --native --prepare "$triple"', arm)
        self.assertIn("env -u REX_OX_API_REVISION SMOKE_API_REVISION=31 scripts/test-linux-package-runtime.sh", arm)
        self.assertIn("SMOKE_API_REVISION=20 REX_OX_API_REVISION=20 scripts/test-linux-package-runtime.sh", arm)
        self.assertEqual(arm.count('--native --rex "$scratch/rex" "$archive" "$version" "$commit" "$triple"'), 2)
        self.assertIn('scripts/fetch-linux-smoke-fixture.sh arm64 "$scratch/rex"', arm)
        fedora = jobs["fedora-runtime"]
        self.assertIn("sha256:b189269dfee735c54ebcd3b4e43ff2dc0d4a4b07855468970217c9df57968eb0", fedora)
        self.assertIn('scripts/fetch-linux-smoke-fixture.sh amd64 "$scratch/rex"', fedora)
        before_builder, builder_run, smoke_run = fedora.split("          docker run ")
        self.assertLess(before_builder.index('trap \'rm -rf -- "$scratch"\' EXIT'),
                        before_builder.index('mkdir "$scratch/rpms"'))
        self.assertEqual(re.findall(r' -v "([^"]+)"', builder_run),
                         ["$PWD:/src:ro", "$scratch/$asset:/in/$asset:ro", "$scratch/rpms:/rpms"])
        self.assertIn('/src/scripts/package-rpm.sh "/in/$asset" /rpms', builder_run)
        self.assertIn('-v "$scratch:/in:ro"', smoke_run)
        self.assertIn("/src/scripts/smoke-linux-rpm.sh --installed-smoke /in/rex /in/lab_grid", smoke_run)
        self.assertIn('"/in/rpms/$rpm"', smoke_run)

    def test_release_build_dry_run_runs_only_measurement_and_local_checks(self):
        job = re.split(r"(?m)^  [\w-]+:\n", PREVIEW.read_text().split("\n  release-build:\n", 1)[1], maxsplit=1)[0]
        header, steps = job.split("    steps:\n", 1)
        self.assertEqual(re.findall(r"(?m)^          - arch: (\w+)\n            runner: (\S+)$", header),
                         [("x86_64", "ubuntu-24.04"), ("aarch64", "ubuntu-24.04-arm")])
        self.assertIn("      fail-fast: false\n", header)
        self.assertIn("      ARCH: ${{ matrix.arch }}\n", header)
        self.assertIn("      PACKAGE_SHA: ${{ github.sha }}\n", header)
        self.assertIn("      HOSTED_RELEASE_DRY_RUN: 'true'\n", header)
        self.assertNotRegex(job, r"environment:|\bneeds:|vars\.|upload-artifact|github\.token|\breceipt\b")
        checkout, check, mise, setup, baseline, tar, rpm, deb, notices = re.split(r"(?m)^      - ", steps)[1:]
        self.assertRegex(checkout, r"^uses: actions/checkout@[0-9a-f]{40} # v\d")
        self.assertIn("ref: ${{ github.sha }}\n", checkout)
        self.assertIn("persist-credentials: false\n", checkout)
        release_mise = BUILD.read_text().split("    - uses: jdx/mise-action@", 1)[1].split("\n\n", 1)[0]
        self.assertEqual([line.strip() for line in mise.strip().splitlines()],
                         [line.strip() for line in ("uses: jdx/mise-action@" + release_mise).splitlines()])
        self.assertIn('VERSION=$(scripts/package-linux.sh --version)', check)
        self.assertIn(">> \"$GITHUB_ENV\"", check)
        self.assertEqual(re.findall(r"scripts/release/build-hosted\.sh (\S+)", steps),
                         ["check", "setup", "deb-baseline", "tar", "rpm", "deb", "notices"])
        self.assertIn("id: baseline\n", baseline)
        self.assertNotRegex(baseline, r"(?m)^ {8}if:")
        self.assertIn('deb_baseline.py pins --arch "$(dpkg --print-architecture)"', baseline)
        self.assertEqual(re.findall(r"(?m)^ {8}if: (.+)$", deb), ["steps.baseline.outputs.ready == 'true'"])
        self.assertIn(r'\(.mode): \(.status)"', deb)
        self.assertNotIn(".reason", deb)
        self.assertIn('Ubuntu regression: \\(.regression.status)', deb)
        self.assertIn('>> "$GITHUB_STEP_SUMMARY"', deb)
        self.assertNotRegex(checkout + check + mise + setup + tar + rpm + notices, r"(?m)^ {8}if:")
        self.assertNotIn("HOSTED_RELEASE_DRY_RUN", DISPATCH.read_text() + BUILD.read_text())

    @unittest.skipUnless(shutil.which("dpkg"), "Debian preview version comparison needs dpkg")
    def test_release_build_requires_a_verified_baseline_for_newer_candidates_on_both_arches(self):
        dry_run = PREVIEW.read_text().split("\n  release-build:\n", 1)[1].split("\n  native-arm:\n", 1)[0]
        baseline = next(step for step in re.split(r"(?m)^      - ", dry_run) if "id: baseline\n" in step)
        script = textwrap.dedent(baseline.split("        run: |\n", 1)[1])
        version = json.loads(GATES.with_name("deb-baseline-v2.json").read_text())["tag"][1:]
        major, minor, patch_version = map(int, version.split("."))
        next_version = f"{major}.{minor}.{patch_version + 1}"
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            bash = root / "bash"
            bash.write_text('''#!/bin/sh
[ "$#" = 2 ] && [ "$1" = scripts/release/build-hosted.sh ] && [ "$2" = deb-baseline ] || exit 99
printf '%s %s\\n' "$ARCH" "$VERSION" > "$BASELINE_FETCH_LOG"
exit "$FETCH_STATUS"
''')
            bash.chmod(0o755)
            dpkg = root / "dpkg"
            dpkg.write_text('''#!/bin/sh
if [ "$*" = --print-architecture ]; then
    printf '%s\\n' "$DEB_ARCH"
else
    exec "$REAL_DPKG" "$@"
fi
''')
            dpkg.chmod(0o755)
            output, summary, fetch_log = (root / name for name in ("output", "summary", "fetch"))
            cases = (("1.1.0", 0, False), (version, 0, False), (next_version, 0, True), (next_version, 3, False))
            for arch, deb_arch in (("x86_64", "amd64"), ("aarch64", "arm64")):
                for candidate, status, ready in cases:
                    with self.subTest(arch=arch, candidate=candidate, fetch_status=status):
                        for path in (output, summary, fetch_log):
                            path.unlink(missing_ok=True)
                        result = run(["/bin/bash", "-eo", "pipefail", "-c", script], {
                                         "PATH": tool_path(root, inherit=True), "VERSION": candidate,
                                         "ARCH": arch, "DEB_ARCH": deb_arch, "REAL_DPKG": shutil.which("dpkg"),
                                         "BASELINE_FETCH_LOG": str(fetch_log), "FETCH_STATUS": str(status),
                                         "GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(summary),
                                     }, cwd=ROOT, capture_output=True, text=True, timeout=5)
                        self.assertEqual(result.returncode, status, result.stderr)
                        self.assertEqual(output.exists(), ready)
                        if ready:
                            self.assertEqual(output.read_text(), "ready=true\n")
                        if candidate != next_version:
                            self.assertFalse(fetch_log.exists())
                            self.assertIn(f"Skipped the Debian preview: the workspace version {candidate} "
                                          f"must sort after the signed baseline v{version}.", summary.read_text())
                        else:
                            self.assertEqual(fetch_log.read_text(), f"{arch} {candidate}\n")

    def test_debian_rehearsal_stages_evidence_before_uploading_it(self):
        job = re.split(r"(?m)^  [\w-]+:\n", PREVIEW.read_text().split("\n  debian-runtime:\n", 1)[1], maxsplit=1)[0]
        self.assertNotRegex(job, r"download-artifact|release-assets|id-token:|: write\b|git worktree|BASELINE_TAG:")
        self.assertNotIn("python3-cryptography", job)
        steps = re.split(r"(?m)^      - ", job)[1:]
        rehearsal = next(step for step in steps if "id: rehearsal" in step)
        commands = re.findall(r"scripts/([\w-]+\.(?:sh|py))", rehearsal)
        self.assertIn("runs-on: ubuntu-24.04\n", job)
        self.assertEqual(re.findall(r"deb_baseline\.py (fetch|pins) --arch (\w+)", rehearsal),
                         [("fetch", "amd64"), ("pins", "amd64")])
        self.assertLess(rehearsal.index("scripts/release/deb_baseline.py fetch --arch amd64"),
                        rehearsal.index("scripts/package-linux.sh --tar-only"))
        stages = ["package-linux.sh", "wrap-linux-deb-candidate.py", "qualify-linux-deb.sh",
                  "stage-deb-rehearsal-evidence.py"]
        self.assertEqual([commands.index(script) for script in stages],
                         sorted(commands.index(script) for script in stages))
        uploads = [step for step in steps if "uses: actions/upload-artifact@" in step]
        self.assertEqual(len(uploads), 2)
        for step, name in zip(uploads, ("evidence", "failure"), strict=True):
            self.assertEqual("if: failure()" in step, name == "failure")
            self.assertIn(f"path: ${{{{ runner.temp }}}}/debian-rehearsal-{name}/", step)
        failure_stage = next(step for step in steps if "stage-deb-rehearsal-evidence.py --failed" in step)
        self.assertIn("if: failure()", failure_stage)
        self.assertIn("steps.failure-evidence.outcome == 'success'", uploads[1])
        self.assertLess(steps.index(failure_stage), steps.index(uploads[1]))

    def test_debian_artifact_copies_only_checked_regular_text_files(self):
        script = ROOT / "scripts/stage-deb-rehearsal-evidence.py"
        spec = importlib.util.spec_from_file_location("deb_evidence", script)
        stage = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(stage)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "evidence"
            record = {"schema": 1, "purpose": "debian-package-qualification", "rows": []}
            sample = b"Discard this line.\nEcho\nResult\nPrompt\n"

            def proof(path):
                file = source / path
                file.parent.mkdir(parents=True, exist_ok=True)
                data = b"Log\nPASS: Complete.\n\n" if file.suffix == ".log" else sample
                file.write_bytes(data)
                return hashlib.sha256(data).hexdigest()

            for suite, mode in stage.ROWS:
                name = f"{suite}-{mode}"
                digests = {f"{name}/{path}": proof(f"{name}/{path}") for path, _, _ in stage.row_files(mode)}
                digests[f"{name}.log"] = proof(f"{name}.log")
                record["rows"].append(dict(suite=suite, mode=mode, status="pass", evidence_sha256=digests))
            record["regression"] = dict(status="pass", evidence_sha256={
                "ubuntu-regression.log": proof("ubuntu-regression.log"),
            })
            record["rows"][0]["evidence_sha256"]["not-for-success.raw"] = proof("not-for-success.raw")
            (source / "qualification.json").write_text(json.dumps(record))

            def stage_to(dest):
                return run([sys.executable, "-I", "-B", script, source, root / dest], inherit=True,
                           capture_output=True, text=True, timeout=5)

            outside = root / "outside.txt"
            outside.write_bytes(sample)
            row = source / "ubuntu-fresh"
            (row / "extra-packages.txt").symlink_to(outside)
            result = stage_to("out")
            self.assertEqual(result.returncode, 0, result.stderr)
            saved = root / "out" / "ubuntu-fresh"
            self.assertFalse((saved / "extra-packages.txt").exists())
            for name in ("gui-closure.tsv", "gui-mapped-libraries.tsv"):
                self.assertEqual((saved / name).read_bytes(), sample)
            self.assertEqual((saved / "gui-prompt-excerpt.txt").read_bytes(), b"Echo\nResult\nPrompt\n")
            for path in (saved / "cleanup-excerpt.txt", root / "out" / "regression-excerpt.txt"):
                self.assertEqual(path.read_bytes(), b"PASS: Complete.\n")
            self.assertEqual((root / "out" / "qualification.json").read_bytes(),
                             (source / "qualification.json").read_bytes())
            self.assertFalse((root / "out" / "not-for-success.raw").exists())
            self.assertNotEqual(stage_to("out").returncode, 0)

            target = row / "base-packages.txt"
            target.unlink()
            for case in ("symlink", "fifo", "changed"):
                with self.subTest(case=case):
                    if case == "symlink":
                        target.symlink_to(outside)
                    elif case == "fifo":
                        os.mkfifo(target)
                    else:
                        target.write_bytes(b"Changed after qualification.\n")
                    self.assertNotEqual(stage_to(case).returncode, 0)
                    self.assertFalse((root / case).exists())
                    target.unlink()
            proof("ubuntu-fresh/base-packages.txt")
            (row / "prompts").rename(root / "outside-prompts")
            (row / "prompts").symlink_to(root / "outside-prompts", target_is_directory=True)
            self.assertNotEqual(stage_to("linked-dir").returncode, 0)
            self.assertFalse((root / "linked-dir").exists())

            (source / "qualification.json").unlink()
            os.mkfifo(row / "fifo")
            stage_failure = [sys.executable, "-I", "-B", script, "--failed", source]
            nested = run([*stage_failure, source / "nested"], inherit=True, capture_output=True, text=True, timeout=5)
            self.assertNotEqual(nested.returncode, 0)
            self.assertFalse((source / "nested").exists())
            result = run([*stage_failure, root / "failure"], inherit=True, capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 0, result.stderr)
            failed_row = root / "failure" / "ubuntu-fresh"
            self.assertEqual((failed_row / "base-packages.txt").read_bytes(), sample)
            for name in ("prompts", "fifo", "extra-packages.txt"):
                self.assertFalse((failed_row / name).exists())

    def test_required_jobs_admit_forks_and_same_repo_pull_requests(self):
        text = CI.read_text()
        self.assertIn("  pull_request:\n", text)
        self.assertEqual(re.findall(r"^  (checks|dependencies):$", text, re.M), ["checks", "dependencies"])
        self.assertNotRegex(text, r"(?m)^    if:")  # Scope skips steps, not required jobs.
        self.assertIn("    branches: [main]", text)
        self.assertIn("permissions:\n  contents: read\n", text)
        self.assertEqual(text.count("persist-credentials: false"), 2)
        self.assertIn("tool: cargo-deny@0.22.0", text)
        self.assertIn("steps.scope.outputs.scope != 'full'", text)
        self.assertIn("steps.scope.outputs.deps == 'false'", text)

    # With eight or more CPUs, two CI steps run locally as two jobs each.
    SPLIT = {"release-script-test": ["release-script-test:core", "release-script-test:install"],
             "release-generations": ["release-generations:generations", "release-generations:enrollment"]}

    def test_local_and_ci_use_the_same_checks(self):
        checks = CI.read_text()
        foreground = re.findall(r'^        run: scripts/check\.sh (\S+)(?: "\$CHECK_SCOPE")?$', checks, re.M)
        background = re.findall(r"^ +(?:run: )?scripts/ci\.sh start (\S+) scripts/check\.sh \1$", checks, re.M)
        self.assertCountEqual(foreground + background, [
            "lab-tests", "vendored", "scope-inputs", "fmt", "build-cache-test", "ci-script-test", "release-script-test",
            "native-cache-test", "signed-install", "package-repo-test", "release-generations", "python-types", "linux-notices", "clippy",
            "atlas", "test",
        ])
        split = [part for step in foreground + background for part in self.SPLIT.get(step, [step])]
        # Both suites fill the one data mount, so a set mount keeps them in one job.
        mount = [part for step in foreground + background
                 for part in (self.SPLIT[step] if step == "release-script-test" else [step])]
        for cpus, data_mount, steps in ((8, "", split), (32, "", split), (32, "/fixture-mount", mount)):
            with self.subTest(cpus=cpus, data_mount=data_mount):
                result, _ = self.run_local_checks(cpus=cpus, data_mount=data_mount)
                self.assertEqual(result.returncode, 0, result.stdout)
                self.assertCountEqual(re.findall(r"^==> (\S+)$", result.stdout, re.M), steps)
        result, cargo = self.run_local_checks()
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertCountEqual(re.findall(r"^==> (\S+)$", result.stdout, re.M), foreground + background)
        self.assertIn("clippy:fixture-target/clippy:fixture-target/clippy", cargo)
        self.assertIn("nextest:fixture-target:fixture-build", cargo)
        self.assertIn("scripts/check.sh", (ROOT / "AGENTS.md").read_text())
        self.assertIn("scripts/check.sh", (ROOT / "docs/building.md").read_text())

    def test_local_check_reports_format_lint_and_test_failures(self):
        for cmd, step in (("fmt", "fmt"), ("clippy", "clippy"), ("nextest", "test")):
            with self.subTest(step=step):
                result, cargo = self.run_local_checks(fail=cmd)
                self.assertEqual(result.returncode, 23, result.stdout)
                self.assertIn(f"==> {step}", result.stdout)
                if cmd == "fmt":
                    self.assertEqual(cargo, ["fmt:fixture-target:fixture-build"])
                else:
                    # A failure must not prevent collecting the offline test logs.
                    self.assertIn("==> release-generations", result.stdout)

    def test_split_local_steps_run_every_program_once_and_report_failures(self):
        for name, script in (("release-script-test:install", "scripts/test-install.py"),
                             ("release-generations:generations", "scripts/test-release-generations.py"),
                             ("release-generations:generations", "scripts/test-release-update.py"),
                             ("release-generations:enrollment", "scripts/test-release-enrollment.py")):
            with self.subTest(step=name):
                result, _ = self.run_local_checks(cpus=32, fail_python=script)
                self.assertEqual(result.returncode, 24, result.stdout)
                self.assertIn(f"Check failed: {name} (exit 24).", result.stdout)
        check = (ROOT / "scripts/check.sh").read_text()
        steps = check.split("\nrun_step() {\n", 1)[1].split("\nstart_check() {\n", 1)[0]
        def body(name):
            return re.search(rf"(?ms)^        {re.escape(name)}\)\n?(.*?);;\n", steps).group(1)
        together = body("release-script-test|release-script-test:core")
        self.assertIn("if [[ $1 == release-script-test ]]; then python3 -I -B scripts/test-install.py; fi", together)
        self.assertEqual(together.count("scripts/test-install.py"), 1)
        self.assertIn("python3 -I -B scripts/test-install.py", body("release-script-test:install"))
        def programs(name):
            return [line.strip() for line in body(name).splitlines() if line.strip()]
        self.assertCountEqual(programs("release-generations:generations") + programs("release-generations:enrollment"),
                              programs("release-generations"))

    def test_scoped_local_checks_use_the_ci_steps(self):
        for scope, steps, commands in (
            ("tui", ["scope-inputs", "fmt", "clippy", "test"], ["fmt", "clippy", "nextest", "test"]),
            ("lab", ["lab-tests"], []),
        ):
            with self.subTest(scope=scope):
                result, cargo = self.run_local_checks(args=("--scope", scope))
                self.assertEqual(result.returncode, 0, result.stdout)
                self.assertCountEqual(re.findall(r"^==> (\S+)$", result.stdout, re.M), steps)
                self.assertCountEqual([call.split(":")[0] for call in cargo], commands)

    def ci_jobs(self):
        checks, dependencies = CI.read_text().split("\n  dependencies:\n", 1)
        return checks, dependencies

    def test_ci_scope_gates_steps_not_the_required_check(self):
        checks, dependencies = self.ci_jobs()
        steps = dict(re.findall(r"^      - name: (.+)\n((?:        .+\n)*)", checks, re.M))
        scripts = dict(re.findall(r"^      - name: (.+)\n((?:        .+\n)*)", dependencies, re.M))
        lab = "steps.scope.outputs.scope == 'lab' || steps.scope.outputs.scope == 'full'"
        self.assertIn(f"if: {lab}\n", scripts["Start lab unit tests"])
        self.assertIn(f"if: ${{{{ !cancelled() && ({lab}) }}}}\n", scripts["lab unit tests"])
        for name in ("Start offline script tests", "Start package setup", "Script test packages",
                     "Start native cache, signed install and package repository tests", "Start release script tests"):
            self.assertIn("if: steps.scope.outputs.scope == 'full'\n", scripts[name])
        for name in ("build-cache script", "CI script tests", "Release script tests"):
            self.assertIn("if: ${{ !cancelled() && steps.scope.outputs.scope == 'full' }}\n", scripts[name])
        for name in ("vendored GPUI is the one built", "terminal benchmark hooks and atlas lifetime"):
            self.assertIn("if: steps.scope.outputs.scope == 'full'", steps[name])
        for name in ("start setup in the background", "Restore target/", "Rust toolchain",
                     "Check scope inputs", "Install nextest", "fmt", "clippy", "test"):
            self.assertIn("if: steps.scope.outputs.code != 'false'", steps[name])
        for name in ("fmt", "clippy", "test"):
            self.assertIn("CHECK_SCOPE: ${{ steps.scope.outputs.scope }}", steps[name])
            self.assertIn(f'run: scripts/check.sh {name} "$CHECK_SCOPE"', steps[name])
        # The required job carries the replay, so a vendor change cannot merge without it.
        self.assertEqual(steps["Check the vendor replay"],
                         "        if: steps.scope.outputs.replay == 'true'\n"
                         "        run: sh scripts/verify-vendor-replay.sh --fetch\n")

    def run_local_checks(self, fail="", args=(), cpus=4, fail_python="", data_mount=""):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            mock_bin = root / "bin"
            mock_bin.mkdir()
            sh = mock_bin / "sh"
            sh.write_text("#!/bin/sh\nexit 0\n")
            sh.chmod(0o755)
            python = mock_bin / "python3"
            python.write_text('''#!/bin/sh
if [ "$3" = scripts/make-release-installer.py ]; then exec "$REAL_PYTHON" "$@"; fi
if [ -n "$FAIL_PYTHON" ] && [ "$3" = "$FAIL_PYTHON" ]; then exit 24; fi
exit 0
''')
            python.chmod(0o755)
            nproc = mock_bin / "nproc"
            nproc.write_text(f"#!/bin/sh\necho {cpus}\n")
            nproc.chmod(0o755)
            bash = mock_bin / "bash"
            bash.write_text('''#!/bin/sh
case "$1" in scripts/test-linux-runtime-inputs.sh|scripts/test-linux-deb-qualification.sh) exit 0 ;; esac
exec /bin/bash "$@"
''')
            bash.chmod(0o755)
            # The vendored guard reads the resolved graph; list only the vendored copies.
            tree = root / "tree.txt"
            tree.write_text("".join(
                f"{package['name']} v{package['version']} ({manifest.parent.resolve()})\n"
                for manifest in sorted((ROOT / "vendor").glob("*/Cargo.toml"))
                for package in [tomllib.loads(manifest.read_text())["package"]]))
            cargo = mock_bin / "cargo"
            cargo.write_text('''#!/bin/sh
if [ "$2" = --version ]; then exit 0; fi
if [ "$1" = tree ]; then exec cat "$TREE"; fi
printf '%s:%s:%s\\n' "$1" "$CARGO_TARGET_DIR" "$CARGO_BUILD_BUILD_DIR" >>"$CARGO_LOG"
if [ "$1" = "$FAIL_CARGO" ]; then exit 23; fi
''')
            cargo.chmod(0o755)
            for name in ("uv", "uvx"):
                (mock_bin / name).write_text("#!/bin/sh\nexit 0\n")
                (mock_bin / name).chmod(0o755)
            log = root / "cargo.log"
            env = {
                "PATH": tool_path(mock_bin, inherit=True), "CARGO_LOG": str(log), "FAIL_CARGO": fail,
                "FAIL_PYTHON": fail_python, "REX_TEST_DATA_MOUNT": data_mount, "TREE": str(tree),
                "CARGO_TARGET_DIR": "fixture-target", "CARGO_BUILD_BUILD_DIR": "fixture-build", "REAL_PYTHON": sys.executable,
            }
            result = run([str(ROOT / "scripts/check.sh"), *args], env, inherit=True, cwd=root, text=True,
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=15)
            return result, log.read_text().splitlines() if log.exists() else []

    def test_python_types_pins_ty_and_requires_uv_in_ci(self):
        check = (ROOT / "scripts/check.sh").read_text()
        self.assertRegex(check, r"uvx ty@\d+\.\d+\.\d+ check --config-file scripts/ty\.toml")
        self.assertRegex(CI.read_text(), r"tool: uv@\d+\.\d+\.\d+")
        with tempfile.TemporaryDirectory() as directory:
            bin_dir = Path(directory)
            for name in ("bash", "dirname"):
                (bin_dir / name).symlink_to(shutil.which(name))
            for ci, status, message in (("", 0, "Skipping python-types"), ("1", 1, "needs uv")):
                with self.subTest(ci=ci):
                    result = subprocess.run([str(bin_dir / "bash"), str(ROOT / "scripts/check.sh"), "python-types"],
                                            env={"PATH": str(bin_dir), "CI": ci}, text=True, timeout=15,
                                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                    self.assertEqual(result.returncode, status, result.stdout)
                    self.assertIn(message, result.stdout)

    def test_main_target_save_requires_an_exact_cache_entry(self):
        text = CI.read_text()
        save = text.split("- name: Save target/\n", 1)[1].split("\n\n", 1)[0]
        lookup = text.split("- name: Look up the saved target/\n", 1)[1].split("\n\n", 1)[0]
        guard = text.split("- name: Verify target/ was saved\n", 1)[1].split("\n\n", 1)[0]
        self.assertLess(text.index(save), text.index(lookup))
        self.assertLess(text.index(lookup), text.index(guard))
        main_cache_miss = ("steps.restore-target.outputs.cache-hit != 'true' &&\n"
                           "          github.event_name == 'push' && github.ref == 'refs/heads/main'")
        self.assertIn("steps.scope.outputs.code != 'false' && " + main_cache_miss, save)
        self.assertIn("id: save-target", save)
        self.assertIn("if: steps.save-target.outcome == 'success'", lookup)
        self.assertIn("id: lookup-target", lookup)
        self.assertIn("uses: actions/cache/restore@", lookup)
        self.assertIn("lookup-only: true", lookup)
        self.assertNotIn("restore-keys:", lookup)
        for step in (save, lookup):
            self.assertIn("key: ${{ steps.restore-target.outputs.cache-primary-key }}", step)
        restore = text.split("- name: Restore target/\n", 1)[1].split("\n\n", 1)[0]
        warm = text.split("- name: Warm target/ for TUI checks\n", 1)[1].split("\n\n", 1)[0]
        self.assertLess(text.index(warm), text.index("- name: Prune target/"))
        self.assertIn(main_cache_miss, warm)
        self.assertIn("scripts/check.sh clippy tui\n          scripts/check.sh test-build tui", warm)
        prefix = "rex-ox-${{ runner.environment }}-target-"
        self.assertIn(f"key: {prefix}v2-", restore)
        self.assertIn(f"restore-keys: |\n            {prefix}v2-", restore)
        self.assertIn(f"\n            {prefix}v1-", restore)
        self.assertEqual(restore.split("path: |\n", 1)[1], save.split("path: |\n", 1)[1])
        self.assertEqual(lookup.split("path: |\n", 1)[1], save.split("path: |\n", 1)[1])
        self.assertIn("if: steps.save-target.outcome == 'success'", guard)
        self.assertIn("CACHE_HIT: ${{ steps.lookup-target.outputs.cache-hit }}", guard)
        self.assertIn('scripts/ci.sh verify-target-cache "$CACHE_HIT"', guard)

    def test_release_script_tests_start_after_rust_and_are_all_waited_for(self):
        _, text = self.ci_jobs()
        start = text.split("- name: Start release script tests\n", 1)[1].split("\n\n", 1)[0]
        wait = text.split("- name: Wait for release script tests\n", 1)[1].split("\n\n", 1)[0]
        packaged = text.split("- name: Start native cache, signed install and package repository tests\n", 1)[1]
        packaged = packaged.split("\n\n", 1)[0]
        setup = "run: scripts/ci.sh start packages scripts/ci.sh packages scripts"
        self.assertLess(text.index(setup), text.index("scripts/ci.sh rust"))
        self.assertLess(text.index("scripts/ci.sh rust"), text.index(start))
        self.assertLess(text.index(start), text.index("run: scripts/ci.sh wait packages"))
        self.assertLess(text.index("run: scripts/ci.sh wait packages"), text.index(packaged))
        self.assertLess(text.index(packaged), text.index("      - name: Test release proofs without network access\n"))
        self.assertLess(text.index("cargo deny --locked check"), text.index(wait))
        self.assertLess(text.index(wait), text.index("      - name: Summarize script tests\n"))
        self.assertIn("id: start-package-tests", packaged)
        for name in ("native-cache-test", "signed-install", "package-repo-test"):
            self.assertIn(f"scripts/ci.sh start {name} scripts/check.sh {name}", packaged)
            self.assertNotIn(name, start)
        self.assertIn("id: start-release-tests", start)
        self.assertIn("if: steps.scope.outputs.scope == 'full'", start)
        self.assertIn("if: ${{ !cancelled() && steps.start-release-tests.outcome == 'success' }}", wait)
        for name in ("release-generations", "python-types", "linux-notices"):
            self.assertIn(f"scripts/ci.sh start {name} scripts/check.sh {name}", start)
        self.assertIn("run: scripts/ci.sh wait signed-install release-generations python-types linux-notices", wait)

    def test_required_checks_run_portable_release_proofs_at_full_scope(self):
        text = CI.read_text()
        _, dependencies = self.ci_jobs()
        job, _ = dependencies.split("    steps:\n", 1)
        step = dependencies.split("- name: Test release proofs without network access\n", 1)[1].split("\n\n", 1)[0]
        self.assertEqual(re.findall(r"(?m)^        if: (.+)$", step), ["steps.scope.outputs.scope == 'full'"])
        self.assertNotRegex(job + step, r"continue-on-error:")
        self.assertNotRegex(step, r"runner\.environment|secrets\.|GH_TOKEN|GITHUB_TOKEN")
        self.assertIn('scratch=$(mktemp -d -- "$RUNNER_TEMP/release-proof.XXXXXXXX")', step)
        self.assertIn('trap \'rm -rf -- "$scratch"\' EXIT', step)
        self.assertIn("if ! command -v bwrap >/dev/null; then", step)
        self.assertIn("sudo apt-get install -y --no-install-recommends bubblewrap\n", step)
        self.assertNotIn("cryptography", step)
        self.assertIn('"$1" --unshare-net --ro-bind / / --clearenv', step)
        self.assertIn('if ! probe "$(command -v bwrap)"; then', step)
        self.assertIn('$(/usr/bin/id -u) == "$1" && $(/usr/bin/id -g) == "$2"', step)
        self.assertIn('[[ $RUNNER_ENVIRONMENT != github-hosted ]]', step)
        self.assertIn('/usr/bin/setpriv --ruid %s --euid 0 --regid %s --clear-groups -- /usr/bin/bwrap', step)
        self.assertLess(step.index('chmod 0500 "$scratch/bwrap"'), step.index('probe "$scratch/bwrap"'))
        self.assertNotRegex(step, r"sysctl|apparmor_parser|--share-net")
        fetch = '/usr/bin/python3 -I -B scripts/release/fetch-cosign.py "$scratch/cosign"'
        run = 'PATH="$scratch:$PATH" TMPDIR="$scratch" scripts/check.sh release-proof'
        self.assertIn(f"\n          {fetch}\n          {run}", step)
        self.assertTrue(step.endswith(run))
        self.assertEqual(text.count("scripts/check.sh release-proof"), 1)

    def test_nextest_is_installed_for_build_checks_only(self):
        text = CI.read_text()
        checks = text.split("\n  dependencies:\n", 1)[0]
        install = checks.split("- name: Install nextest\n", 1)[1].split("\n\n", 1)[0]
        test = checks.split("- name: test\n", 1)[1].split("\n\n", 1)[0]
        self.assertEqual(text.count("tool: cargo-nextest@"), 1)
        self.assertRegex(install, r"uses: taiki-e/install-action@[0-9a-f]{40} # v\d")
        self.assertIn("tool: cargo-nextest@0.9.152", install)
        self.assertIn("if: steps.scope.outputs.code != 'false'", install)
        self.assertLess(checks.index("scripts/ci.sh wait rust"), checks.index(install))
        self.assertLess(checks.index(install), checks.index(test))
        self.assertIn("if: steps.scope.outputs.code != 'false'", test)
        self.assertIn("run: scripts/check.sh test", test)

    def test_test_build_jobs_depend_on_a_restored_target_cache(self):
        checks = CI.read_text().split("\n  dependencies:\n", 1)[0]
        job, _ = checks.split("    steps:\n", 1)
        jobs = checks.split("- name: Set Cargo build jobs\n", 1)[1].split("\n\n", 1)[0]
        self.assertIn("CARGO_BUILD_JOBS: 2", job)
        self.assertIn("id: target-jobs", jobs)
        self.assertIn("if: steps.scope.outputs.code != 'false'", jobs)
        self.assertIn("MATCHED_KEY: ${{ steps.restore-target.outputs.cache-matched-key }}", jobs)
        self.assertIn('scripts/ci.sh target-build-jobs "$MATCHED_KEY" >> "$GITHUB_OUTPUT"', jobs)
        self.assertLess(checks.index("- name: Restore target/\n"), checks.index(jobs))
        clippy = checks.split("- name: clippy\n", 1)[1].split("\n\n", 1)[0]
        self.assertNotIn("CARGO_BUILD_JOBS:", clippy)
        for name, key in (("terminal benchmark hooks and atlas lifetime", "test"), ("test", "test")):
            step = checks.split(f"- name: {name}\n", 1)[1].split("\n\n", 1)[0]
            self.assertLess(checks.index(jobs), checks.index(step))
            self.assertIn(f"CARGO_BUILD_JOBS: ${{{{ steps.target-jobs.outputs.{key} || '1' }}}}", step)
        test = checks.split("- name: test\n", 1)[1].split("\n\n", 1)[0]
        memory = checks.split("- name: Report memory after tests\n", 1)[1].split("\n\n", 1)[0]
        self.assertIn("id: workspace-test", test)
        self.assertLess(checks.index(test), checks.index(memory))
        self.assertIn("steps.workspace-test.outcome == 'success' || steps.workspace-test.outcome == 'failure'", memory)
        self.assertIn("run: free -m", memory)

    def test_native_cache_test_runs_only_after_pinned_rust_is_ready(self):
        _, text = self.ci_jobs()
        start = "scripts/ci.sh start native-cache-test scripts/check.sh native-cache-test"
        self.assertEqual(text.count(start), 1)
        self.assertLess(text.index("          scripts/ci.sh rust\n"), text.index(start))

    # The script suites have their own runner. Required job names stay fixed
    # for branch protection and tag admission, so they share the dependencies job.
    def test_script_suites_run_beside_the_rust_checks(self):
        checks, dependencies = self.ci_jobs()
        suites = {"lab-tests", "build-cache-test", "ci-script-test", "release-script-test", "native-cache-test",
                  "signed-install", "package-repo-test", "release-generations", "python-types", "linux-notices"}
        started = set(re.findall(r"scripts/ci\.sh start (\S+) scripts/check\.sh \1$", dependencies, re.M))
        self.assertEqual(started, suites)
        self.assertEqual(re.findall(r"scripts/ci\.sh start (\S+) scripts/check\.sh", checks), [])
        self.assertNotIn("release-proof", checks)
        self.assertIn("scripts/check.sh release-proof", dependencies)
        waited = set(re.findall(r"(?m)^        run: scripts/ci\.sh wait (.+)$", dependencies))
        self.assertEqual({name for line in waited for name in line.split()}, suites | {"packages"})
        # No Rust target/ restore on the script runner, and more time than cargo-deny alone needed.
        self.assertNotIn("actions/cache", dependencies)
        self.assertNotRegex(dependencies, r"(?m)^ +target/$")
        self.assertEqual(re.findall(r"(?m)^    timeout-minutes: (\d+)$", dependencies), ["30"])
        steps = dict(re.findall(r"^      - name: (.+)\n((?:        .+\n)*)", dependencies, re.M))
        self.assertIn("if: steps.scope.outputs.deps != 'false' || steps.scope.outputs.scope == 'full'\n",
                      steps["Rust toolchain"])
        deps_only = re.findall(r"(?m)^        if: (.*outputs\.deps.*)$", dependencies)
        self.assertCountEqual(deps_only, [
            "steps.scope.outputs.deps == 'false'",
            "steps.scope.outputs.deps != 'false' || steps.scope.outputs.scope == 'full'",
        ])
        # cargo-deny still reports after a failed suite, but not after its own prerequisites failed.
        tool = dependencies.split("tool: cargo-deny@", 1)[0].rsplit("      - uses: ", 1)[1]
        self.assertIn("id: deny-tool\n", tool)
        self.assertIn("        if: >-\n          !cancelled() && steps.scope.outcome == 'success' && steps.rust.outcome == 'success' &&\n"
                      "          steps.scope.outputs.deps != 'false'\n", tool)
        self.assertIn("id: rust\n", steps["Rust toolchain"])
        self.assertIn("        if: >-\n          !cancelled() && steps.deny-tool.outcome == 'success' && steps.scope.outputs.deps != 'false'\n",
                      steps["advisories, bans, licenses, sources"])
        self.assertIn("tool: cargo-deny@0.22.0", dependencies)
        self.assertIn("if: ${{ !cancelled() && (steps.scope.outputs.scope == 'lab' || steps.scope.outputs.scope == 'full') }}\n"
                      '        run: scripts/ci.sh summary >> "$GITHUB_STEP_SUMMARY"', dependencies)
        self.assertIn("      TMPDIR: /var/tmp\n", dependencies)

    def candidate_jobs(self):
        triggers, jobs = DISPATCH.read_text().split("\njobs:\n", 1)
        sections = re.split(r"(?m)^  ([\w-]+):\n", jobs)
        return triggers, dict(zip(sections[1::2], sections[2::2], strict=True))

    def test_release_dispatch_and_native_jobs_are_fixed_and_read_only(self):
        triggers, jobs = self.candidate_jobs()
        self.assertEqual(re.findall(r"(?m)^  (\w+):$", triggers), ["workflow_dispatch"])
        self.assertEqual(re.findall(r"(?m)^      (\w+):$", triggers), ["mode", "sha"])
        self.assertEqual(re.findall(r"(?m)^          - (\S+)$", triggers), ["rehearse", "release"])
        self.assertIn("        default: rehearse\n", triggers)
        self.assertIn("\npermissions:\n  contents: read\n", triggers)
        self.assertEqual(set(jobs), {"approved-source", "package-x86_64", "package-aarch64", "candidate", "sign", "proof-check",
                                     "recipient-x86_64", "recipient-aarch64", "rehearsal-complete", "draft"})
        read_only = "".join(job for name, job in jobs.items() if name not in ("sign", "draft"))
        policy = r"pull_request|actions/cache|secrets[.:]|environment:|:[ \t]*write\b|id-token:|continue-on-error"
        self.assertNotRegex(triggers + read_only + BUILD.read_text() + VERIFY.read_text() + RESTORE.read_text(), policy)
        self.assertEqual(re.findall(r"(?m)^    runs-on: (.+)$", read_only),
                         ["ubuntu-24.04"] * 2 + ["ubuntu-24.04-arm"] + ["ubuntu-24.04"] * 3
                         + ["ubuntu-24.04-arm", "ubuntu-24.04"])
        admission = jobs["approved-source"]
        self.assertIn("github.ref_protected", admission)
        self.assertLess(admission.index("Require a protected tag"), admission.index("uses: actions/checkout@"))
        margin_step = ('      - name: Require at least 90 days of installer trust in release mode\n'
                       '        env:\n'
                       '          MODE: ${{ inputs.mode }}\n'
                       '        run: /usr/bin/python3 -I -B scripts/release/recipient-gates.py check-margin "$MODE"\n')
        self.assertLess(admission.index('scripts/release/approved-source.sh "$MODE" "$INPUT_SHA"'),
                        admission.index(margin_step))
        self.assertLess(admission.index(margin_step), admission.index("Require both CI jobs"))
        self.assertIn("      actions: read", admission)
        self.assertEqual(admission.count("GH_TOKEN: ${{ github.token }}"), 2)
        self.assertNotIn("download-artifact", admission + BUILD.read_text())
        for arch in ("x86_64", "aarch64"):
            build = jobs[f"package-{arch}"]
            self.assertIn("needs: approved-source", build)
            self.assertIn("ref: ${{ needs.approved-source.outputs.sha }}", build)
            self.assertIn(f"arch: {arch}", build)
            self.assertNotIn("permissions:", build)  # Inherit contents: read only.
            self.assertNotRegex(build, r"github\.token|download-artifact")
            for key in ("artifact-id", "artifact-digest", "receipt-sha", "build-attempt", "glibc"):
                self.assertIn(f"{key}: ${{{{ steps.package.outputs.{key} }}}}", build)
        candidate = jobs["candidate"]
        self.assertIn("needs: [approved-source, package-x86_64, package-aarch64]", candidate)
        self.assertIn("permissions:\n      contents: read\n      actions: read\n", candidate)
        self.assertIn("fetch-depth: 0", candidate)
        self.assertIn("uses: ./.github/actions/verify-release", candidate)
        self.assertIn("source-attempt: ${{ needs.approved-source.outputs.build-attempt }}", candidate)
        self.assertNotRegex(candidate, r"id-token:|: write\b")
        guard = candidate.split("- name: Require the protected signing environment before requesting approval\n", 1)[1]
        self.assertIn("(inputs.mode == 'release' && vars.ENABLE_RELEASE_SIGNING == 'true') ||\n", guard)
        self.assertIn("(inputs.mode == 'rehearse' && vars.ENABLE_REHEARSAL_SIGNING == 'true')\n", guard)
        self.assertIn('run: bash scripts/release/sign-manifests.sh environment "$MODE"', guard)
        self.assertLess(candidate.index("uses: ./.github/actions/verify-release"), candidate.index(guard))

    def test_candidate_downloads_only_the_same_run_producers_by_id(self):
        _, jobs = self.candidate_jobs()
        candidate = jobs["candidate"]
        steps = VERIFY.read_text().split("\n    - ")
        downloads = [step for step in steps if "uses: actions/download-artifact@" in step]
        self.assertEqual(len(downloads), 2)
        recheck = next(step for step in steps if "recheck the tag" in step.lower())
        verify = next(step for step in steps if "scripts/release/prepare-manifests.py" in step)
        self.assertIn('scripts/release/approved-source.sh "$MODE" "$SOURCE_SHA"', recheck)
        self.assertIn('scripts/release/require-tag-ci.sh "$TAG" "$SOURCE_SHA" "$CI_RUN" "$CI_ATTEMPT"', recheck)
        self.assertIn("GH_TOKEN: ${{ github.token }}", recheck)
        for arch, prefix in (("x86_64", "x86"), ("aarch64", "arm")):
            with self.subTest(arch=arch):
                output = f"needs.package-{arch}.outputs."
                for key, producer in (("id", "artifact-id"), ("digest", "artifact-digest"), ("receipt", "receipt-sha"),
                                      ("attempt", "build-attempt"), ("glibc", "glibc")):
                    self.assertIn(f"{prefix}-{key}: ${{{{ {output}{producer} }}}}", candidate)
                download = next(step for step in downloads if f"/candidate-downloads/{arch}\n" in step)
                self.assertIn(f"artifact-ids: ${{{{ inputs.{prefix}-id }}}}", download)
                self.assertIn("skip-decompress: true", download)
                self.assertIn("digest-mismatch: error", download)
                self.assertNotRegex(download, r"(?m)^ +(?:name|pattern|repository|run-id|github-token):")
                for key in ("digest", "receipt", "glibc"):
                    self.assertIn(f"{prefix.upper()}_{key.upper()}: ${{{{ inputs.{prefix}-{key} }}}}", verify)
                self.assertLess(steps.index(download), steps.index(verify))
        upload = next(step for step in steps if "uses: actions/upload-artifact@" in step)
        summary, = (step for step in steps if "GITHUB_STEP_SUMMARY" in step)
        self.assertLess(steps.index(verify), steps.index(recheck))
        self.assertLess(steps.index(recheck), steps.index(upload))
        self.assertLess(steps.index(upload), steps.index(summary))
        self.assertIn("if: success() && steps.upload.outcome == 'success'", summary)
        self.assertIn('cat "$RUNNER_TEMP/candidate-manifests/summary.md"\n', summary)
        self.assertIn('} >> "$GITHUB_STEP_SUMMARY"\n', summary)
        self.assertIn("MANIFEST_ID: ${{ steps.upload.outputs.artifact-id }}", summary)
        self.assertIn("MANIFEST_DIGEST: ${{ steps.upload.outputs.artifact-digest }}", summary)
        self.assertIn('"$GITHUB_WORKFLOW_SHA"', summary)
        self.assertIn('"$MANIFEST_ID" "$MANIFEST_DIGEST"', summary)

    def test_uncleared_release_cannot_build_and_neither_mode_can_upload(self):
        _, jobs = self.candidate_jobs()
        script = textwrap.dedent(jobs["approved-source"].split("        run: |\n", 1)[1].split("\n\n", 1)[0])
        action = BUILD.read_text().split("Require redistribution and privacy clearance", 1)[1]
        upload_gate = textwrap.dedent(action.split("      run: |\n", 1)[1].split("\n\n", 1)[0])
        sha = "a" * 40
        for mode, tag in (("release", "v1.2.3"), ("rehearse", "rehearsal-linux-321")):
            with self.subTest(mode=mode):
                ref = f"refs/tags/{tag}"
                env = {"GITHUB_REPOSITORY": "zzwong/rex-ox", "GITHUB_EVENT_NAME": "workflow_dispatch",
                                    "GITHUB_REF": ref, "GITHUB_REF_TYPE": "tag", "REF_PROTECTED": "true",
                                    "INPUT_SHA": sha, "PACKAGE_SHA": sha, "MODE": mode}
                for approval in ("", f"{ref}@{'b' * 40}", f"{ref}@{sha}"):
                    cleared = approval == f"{ref}@{sha}"
                    env["CLEARED_SOURCE"] = approval
                    for gate, allowed in ((script, cleared or mode == "rehearse"), (upload_gate, cleared)):
                        result = run(["bash", "-eo", "pipefail", "-c", gate], env, inherit=True,
                                     text=True, capture_output=True)
                        self.assertEqual(result.returncode == 0, allowed, result.stderr)

    def test_upload_uses_only_explicit_receipt_paths_after_checks_and_clearance(self):
        action = BUILD.read_text()
        self.assertEqual(action.count("cache: false"), 1)
        self.assertNotIn("setup-rust-toolchain@", action)
        steps = [action.index(step) for step in (
            "Verify the published Debian upgrade baseline", "Build and smoke-test the native tarball",
            "Wrap and qualify the Fedora RPM", "Wrap the Debian package", "Check the packaged legal files",
            "Record the qualified files", "Require redistribution and privacy clearance", "uses: actions/upload-artifact@",
        )]
        self.assertEqual(steps, sorted(steps))
        baseline, tar, rpm, deb, notices, _, clearance, upload = steps
        self.assertIn("ARCH: ${{ inputs.arch }}", action[baseline:tar])
        self.assertIn("bash scripts/release/build-hosted.sh deb-baseline", action[baseline:tar])
        self.assertNotRegex(action[baseline:notices], r"(?m)^ +(if|continue-on-error):")
        self.assertIn("bash scripts/release/build-hosted.sh rpm", action[rpm:deb])
        self.assertIn("bash scripts/release/build-hosted.sh deb\n", action[deb:notices])
        self.assertIn('"$GITHUB_REF@$PACKAGE_SHA"', action[clearance:upload])
        self.assertIn("path: ${{ steps.receipt.outputs.files }}", action[upload:])
        self.assertIn("retention-days: 5", action[upload:])
        self.assertIn("if-no-files-found: error", action[upload:])
        self.assertIn("value: ${{ steps.upload.outputs.artifact-digest }}", action)
        self.assertIn("value: ${{ steps.receipt.outputs.receipt-sha }}", action)
        self.assertIn("value: ${{ steps.receipt.outputs.glibc }}", action)

    def test_debian_failure_stages_only_cleared_guest_diagnostics(self):
        action = BUILD.read_text()
        failure = action.split("- name: Stage Debian guest diagnostics after a failure\n", 1)[1]
        stage, upload = failure.split("\n    - name: Retain Debian guest diagnostics", 1)
        self.assertIn("if: failure() && steps.deb.outcome == 'failure'", stage)
        self.assertIn("if: failure() && steps.deb-failure.outputs.staged == 'true'", upload)
        self.assertIn("name: linux-${{ inputs.arch }}-debian-failure-attempt-", upload)
        self.assertIn("path: ${{ runner.temp }}/debian-candidate-failure/", upload)
        script = textwrap.dedent(stage.split("      run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            work = root / "rex-ox-candidate" / "work"
            evidence = work / "debian-evidence"
            evidence.mkdir(parents=True)
            (evidence / "ubuntu-upgrade.log").write_text("Fixture upgrade output\n")
            (work / "not-guest-evidence.deb").write_text("Synthetic package bytes\n")
            ref, sha = "refs/tags/rehearsal-linux-321", "a" * 40
            output = root / "output"
            env = {"RUNNER_TEMP": temp, "GITHUB_OUTPUT": str(output),
                                "GITHUB_REF": ref, "PACKAGE_SHA": sha}
            for approval in ("", f"{ref}@{sha.upper()}", f"{ref}@{sha}"):
                with self.subTest(approval=approval):
                    run(["bash", "-eo", "pipefail", "-c", script], env | {"CLEARED_SOURCE": approval},
                        inherit=True, cwd=ROOT, check=True)
                    staged = root / "debian-candidate-failure"
                    if approval == f"{ref}@{sha}":
                        self.assertEqual(output.read_text(), "staged=true\n")
                        self.assertEqual({path.name for path in staged.iterdir()}, {"ubuntu-upgrade.log"})
                    else:
                        self.assertFalse(output.exists())
                        self.assertFalse(staged.exists())

    def test_candidate_refuses_incomplete_deleted_mismatched_and_mixed_handoffs(self):
        gate = VERIFY.read_text().split("      run: |\n", 1)[1].split("\n\n    - ", 1)[0]
        script = textwrap.dedent(gate)
        self.assertEqual(script.strip(), "/usr/bin/python3 -I -B scripts/release/release_inputs.py")
        with tempfile.TemporaryDirectory() as temp:
            sha = "a" * 40

            def artifact(arch, identifier, digest):
                return {"id": identifier, "name": f"linux-{arch}-{sha}-attempt-2", "digest": f"sha256:{digest}",
                        "expired": False, "workflow_run": {"id": 231, "head_sha": sha}}

            x86 = artifact("x86_64", 100, "a" * 64)
            arm = artifact("aarch64", 101, "b" * 64)
            gh = Path(temp) / "gh"
            gh.write_text('''#!/bin/bash
set -eu
[[ $GH_TOKEN == fixture && $# == 6 && $1 == api && $2 == --hostname && $3 == github.com && $4 == --method && $5 == GET ]]
case $6 in
    repos/zzwong/rex-ox/actions/artifacts/100) printf '%s\\n' "$X86_ARTIFACT" ;;
    repos/zzwong/rex-ox/actions/artifacts/101) printf '%s\\n' "$ARM_ARTIFACT"; exit "$ARM_FETCH_STATUS" ;;
    *) exit 1 ;;
esac
''')
            gh.chmod(0o755)
            base = {
                "PATH": tool_path(temp, inherit=True), "SOURCE_SHA": sha, "GITHUB_RUN_ID": "231", "GH_TOKEN": "fixture",
                "GITHUB_STEP_SUMMARY": str(Path(temp) / "summary"), "GITHUB_RUN_ATTEMPT": "2",
                "X86_ID": "100", "ARM_ID": "101", "SOURCE_ATTEMPT": "2", "X86_ATTEMPT": "2", "ARM_ATTEMPT": "2",
                "X86_DIGEST": "a" * 64, "ARM_DIGEST": "b" * 64,
                "X86_RECEIPT": "c" * 64, "ARM_RECEIPT": "d" * 64,
                "X86_ARTIFACT": json.dumps(x86), "ARM_ARTIFACT": json.dumps(arm), "ARM_FETCH_STATUS": "0",
            }
            updates = [{}, {"ARM_ID": ""}, {"ARM_RECEIPT": ""}, {"ARM_ATTEMPT": "1"}, {"X86_ATTEMPT": "1"},
                       {"SOURCE_ATTEMPT": "1"}, {"ARM_ID": "100"}, {"ARM_ID": "100,101"},
                       {"ARM_FETCH_STATUS": "1"}, {"ARM_DIGEST": "f" * 64}]
            updates += [{"ARM_ARTIFACT": json.dumps(arm | change)} for change in (
                {"expired": True}, {"id": 104}, {"workflow_run": {"id": 1000, "head_sha": sha}},
                {"workflow_run": {"id": 231, "head_sha": "b" * 40}}, {"name": arm["name"].replace("-2", "-1")},
            )]
            for update in updates:
                with self.subTest(update=update):
                    result = run(["bash", "-eo", "pipefail", "-c", script], base | update, inherit=True,
                                 text=True, capture_output=True)
                    self.assertEqual(result.returncode == 0, not update, result.stderr)

    def test_candidate_uploads_only_the_prepared_manifests_and_binds_their_digests(self):
        _, jobs = self.candidate_jobs()
        action = VERIFY.read_text()
        before, upload = action.split("- name: Upload the four unsigned manifests", 1)
        upload = upload.split("\n    - ", 1)[0]
        self.assertIn('"$RUNNER_TEMP/candidate-manifests"', before)
        self.assertNotRegex(upload, r"\bif:|overwrite:")
        self.assertEqual(action.count("uses: actions/upload-artifact@"), 1)
        self.assertIn("path: ${{ steps.manifests.outputs.files }}", upload)
        self.assertIn("compression-level: 0", upload)
        self.assertIn("if-no-files-found: error", upload)
        self.assertIn("name: linux-manifests-${{ inputs.sha }}-attempt-${{ github.run_attempt }}", upload)
        for key in ("artifact-id", "artifact-digest", *(f"{prefix}-manifest-sha" for prefix in MANIFEST_PREFIXES)):
            step = "upload" if key.startswith("artifact-") else "manifests"
            self.assertIn(f"value: ${{{{ steps.{step}.outputs.{key} }}}}", before)
            self.assertIn(f"{key}: ${{{{ steps.verify.outputs.{key} }}}}", jobs["candidate"])

    def test_signing_admits_only_the_enabled_protected_tag_and_current_candidate(self):
        _, jobs = self.candidate_jobs()
        job = jobs["sign"]
        sign_job = "Approve and sign the four manifests"
        self.assertIn(f"    name: {sign_job}\n", job)
        self.assertIn(f'SIGN_JOB = "{sign_job}"', GATES.with_name("release_inputs.py").read_text())
        self.assertIn("    needs: [approved-source, candidate]\n", job)
        condition = job.split("    if: >-\n", 1)[1].split("    runs-on:", 1)[0]
        self.assertEqual(" ".join(condition.split()),
                         "success() && needs.candidate.result == 'success' && "
                         "github.repository == 'zzwong/rex-ox' && github.event_name == 'workflow_dispatch' && "
                         "github.ref_type == 'tag' && github.ref_protected && "
                         "needs.approved-source.outputs.build-attempt == github.run_attempt && "
                         "((inputs.mode == 'release' && startsWith(github.ref, 'refs/tags/v') && "
                         "vars.ENABLE_RELEASE_SIGNING == 'true') || "
                         "(inputs.mode == 'rehearse' && startsWith(github.ref, 'refs/tags/rehearsal-linux-') && "
                         "vars.ENABLE_REHEARSAL_SIGNING == 'true'))")
        self.assertIn("    runs-on: ubuntu-24.04\n", job)
        environment = job.split("    environment:\n", 1)[1].split("    permissions:\n", 1)[0]
        self.assertEqual(environment,
                         "      name: ${{ inputs.mode == 'release' && 'release-sign' || 'rehearsal-sign' }}\n"
                         "      url: ${{ github.server_url }}/${{ github.repository }}/actions/runs/"
                         "${{ github.run_id }}/attempts/${{ github.run_attempt }}#summary\n")

    def test_only_sign_can_attest_and_only_draft_can_write_releases(self):
        _, jobs = self.candidate_jobs()
        self.assertEqual({name: permissions for name, job in jobs.items()
                          if (permissions := re.findall(r"(?m)^ +([\w-]+):[ \t]*write\s*$", job))},
                         {"sign": ["id-token", "attestations"], "draft": ["contents"]})
        for name, permissions in (("sign", "contents: read\n      actions: read\n      id-token: write\n      attestations: write"),
                                  ("draft", "contents: write\n      actions: read")):
            job = jobs[name]
            self.assertEqual(job.split("    permissions:\n", 1)[1].split("    env:\n", 1)[0], f"      {permissions}\n")
            self.assertEqual(job.count("    permissions:"), 1)
            self.assertNotRegex(job, r"actions/cache|secrets[.:]|continue-on-error|pull.requests:")

    def test_signing_handoffs_verify_before_uploading_only_proofs(self):
        _, jobs = self.candidate_jobs()
        header, steps = jobs["sign"].split("    steps:\n", 1)
        checkout, preflight, download, sign, report, verify, attest, rejected, upload, cleanup = re.split(r"(?m)^      - ", steps)[1:]
        env, outputs = header.split("    env:\n", 1)[1].split("    outputs:\n", 1)
        approved = "needs.approved-source.outputs."
        candidate = "needs.candidate.outputs."
        self.assertCountEqual(re.findall(r"(?m)^      (\w+): \$\{\{ (.+) \}\}$", env), [
            ("MODE", "inputs.mode"),
            ("ENABLE_RELEASE_SIGNING", "vars.ENABLE_RELEASE_SIGNING"),
            ("ENABLE_REHEARSAL_SIGNING", "vars.ENABLE_REHEARSAL_SIGNING"),
            ("CLEARED_SOURCE", "vars.LINUX_CANDIDATE_PUBLIC_REF"),
            ("TAG", approved + "tag"), ("VERSION", approved + "version"), ("SOURCE_SHA", approved + "sha"),
            ("SOURCE_ATTEMPT", approved + "build-attempt"), ("CI_RUN", approved + "ci-run"),
            ("CI_ATTEMPT", approved + "ci-attempt"), ("MANIFEST_ID", candidate + "artifact-id"),
            ("MANIFEST_DIGEST", candidate + "artifact-digest"),
            *((f"{prefix.upper().replace('-', '_')}_MANIFEST_SHA", candidate + f"{prefix}-manifest-sha")
              for prefix in MANIFEST_PREFIXES),
        ])
        uses = re.findall(r"(?m)^ *(?:- )?uses: ([^@\s]+)", steps)
        self.assertEqual(uses, ["actions/checkout", "actions/download-artifact", "actions/attest-build-provenance",
                                "actions/upload-artifact", "actions/upload-artifact"])
        self.assertIn("actions/attest-build-provenance@4d101475d8b20a2381f78447822ac1eab6504dd8", attest)
        self.assertEqual(textwrap.dedent(attest.split("        with:\n", 1)[1]),
                         "subject-checksums: ${{ steps.verify.outputs.subject-checksums }}\n")
        self.assertNotRegex(attest, r"\bif:|subject-path|subject-digest")
        self.assertNotRegex(rejected, r"(?m)^        id:")  # Diagnostic uploads do not supply proof outputs.
        self.assertTrue(checkout.startswith("uses: actions/checkout@"))
        self.assertEqual(textwrap.dedent(checkout.split("        with:\n", 1)[1]),
                         "ref: ${{ github.sha }}\nfetch-depth: 0\npersist-credentials: false\n")
        scratch = "${{ steps.preflight.outputs.scratch }}"
        self.assertIn("uses: actions/download-artifact@", download)
        self.assertEqual(textwrap.dedent(download.split("        with:\n", 1)[1]),
                         "artifact-ids: ${{ needs.candidate.outputs.artifact-id }}\n"
                         f"path: {scratch}/download\nskip-decompress: true\ndigest-mismatch: error\n")
        for phase, step in (("preflight", preflight), ("sign", sign), ("verify", verify)):
            with self.subTest(phase=phase):
                args = "" if phase == "preflight" else ' "$SCRATCH"'
                self.assertIn(f"        id: {phase}\n", step)
                self.assertIn("        shell: bash\n", step)
                self.assertIn("          GH_TOKEN: ${{ github.token }}\n", step)
                self.assertTrue(step.endswith(f"        run: bash scripts/release/sign-manifests.sh {phase}{args}\n"))
                if args:
                    self.assertIn(f"          SCRATCH: {scratch}\n", step)
        self.assertIn("scripts/release/check-proofs.py report", report)
        self.assertIn("        id: upload\n", upload)
        self.assertIn("uses: actions/upload-artifact@", upload)
        self.assertEqual(textwrap.dedent(upload.split("        with:\n", 1)[1]),
                         "name: linux-manifest-proofs-${{ github.sha }}-attempt-${{ github.run_attempt }}\n"
                         f"path: {scratch}/verified/\ncompression-level: 0\nretention-days: 5\nif-no-files-found: error\n")
        # The default success condition blocks upload if any preceding step fails.
        self.assertNotRegex(checkout + preflight + download + sign + verify + upload, r"\bif:")
        self.assertIn("if: ${{ always() && steps.preflight.outcome == 'success' }}", cleanup)
        self.assertCountEqual(re.findall(r"(?m)^      ([\w-]+): \$\{\{ (.+) \}\}$", outputs), [
            (key, f"steps.{step}.outputs.{key}") for step, keys in (
                ("upload", ("artifact-id", "artifact-digest")),
                ("verify", tuple(f"{prefix}-proof-sha" for prefix in MANIFEST_PREFIXES)),
            ) for key in keys
        ])

    def test_rehearsal_keeps_rejected_bundles_separate_from_proofs(self):
        _, jobs = self.candidate_jobs()
        steps = re.split(r"(?m)^      - ", jobs["sign"])[1:]
        rejected, = (step for step in steps if "name: unverified-rehearsal-bundles-" in step)
        self.assertIn("if: ${{ failure() && inputs.mode == 'rehearse' && steps.sign.outcome != 'skipped' && steps.verify.outcome != 'success' }}", rejected)
        self.assertEqual(textwrap.dedent(rejected.split("        with:\n", 1)[1]),
                         "name: unverified-rehearsal-bundles-${{ github.sha }}-attempt-${{ github.run_attempt }}\n"
                         "path: ${{ steps.preflight.outputs.scratch }}/documents/*.sigstore.json\n"
                         "retention-days: 5\nif-no-files-found: ignore\n")

    def test_rehearsal_reports_bundle_format_even_if_signing_fails(self):
        _, jobs = self.candidate_jobs()
        steps = re.split(r"(?m)^      - ", jobs["sign"])[1:]
        report, = (step for step in steps if "scripts/release/check-proofs.py report" in step)
        self.assertEqual(re.findall(r"(?m)^        if: (.+)$", report), [
            "${{ !cancelled() && inputs.mode == 'rehearse' && steps.preflight.outcome == 'success' }}",
        ])
        self.assertIn("          SCRATCH: ${{ steps.preflight.outputs.scratch }}\n", report)
        command = '/usr/bin/python3 -I -B scripts/release/check-proofs.py report "$SCRATCH"'
        self.assertTrue(report.endswith(f"        run: {command}\n"))

    def test_inventory_and_draft_restore_the_same_verified_handoffs(self):
        triggers, jobs = self.candidate_jobs()
        self.assertIn("concurrency:\n  group: linux-candidate-${{ github.ref }}\n  cancel-in-progress: false\n", triggers)
        proof, draft = (jobs[name] for name in ("proof-check", "draft"))
        prerequisite = "needs: [approved-source, package-x86_64, package-aarch64, candidate, sign"
        self.assertIn(prerequisite + "]", proof)
        self.assertIn(prerequisite + ", proof-check, recipient-x86_64, recipient-aarch64]", draft)
        self.assertIn("if: success() && needs.sign.result == 'success'", proof)
        self.assertIn("actions: read", proof)
        self.assertIn("draft-ready: ${{ steps.inventory.outputs.draft-ready }}", proof)
        self.assertNotIn("create-draft.sh", proof)
        self.assertNotIn("environment:", proof)
        for guard in ("success()", "needs.proof-check.result == 'success'", "inputs.mode == 'release'",
                      "vars.ENABLE_BINARY_DRAFTS == 'true'", "needs.proof-check.outputs.draft-ready == 'true'",
                      "github.repository == 'zzwong/rex-ox'",
                      "github.event_name == 'workflow_dispatch'", "github.ref_type == 'tag'", "github.ref_protected",
                      "startsWith(github.ref, 'refs/tags/v')", "github.ref != 'refs/tags/v1.0.0'",
                      "needs.proof-check.outputs.attempt == github.run_attempt"):
            self.assertIn(guard, draft.split("    runs-on:", 1)[0])
        self.assertIn("environment:\n      name: release-draft", draft)
        self.assertIn("write-job: 'true'", draft)
        self.assertIn('run: bash scripts/release/create-draft.sh "$SCRATCH"', draft)
        self.assertIn("REVIEW_SHA: ${{ needs.proof-check.outputs.review-sha }}", draft)

        def env(job):
            block = job.split("    env:\n", 1)[1].split("\n    outputs:", 1)[0].split("\n    steps:", 1)[0]
            return dict(re.findall(r"(?m)^      (\w+): \$\{\{ (.+) \}\}$", block))

        sources = env(proof)
        self.assertEqual(sources, {key: value for key, value in env(draft).items() if key not in ("PROOF_ATTEMPT", "REVIEW_SHA")})
        for name in ("recipient-x86_64", "recipient-aarch64"):
            self.assertEqual(sources, env(jobs[name]))
        for label, job in (("X86", "package-x86_64"), ("ARM", "package-aarch64"), ("MANIFEST", "candidate"), ("PROOF", "sign")):
            for key, output in (("ID", "artifact-id"), ("DIGEST", "artifact-digest")):
                self.assertEqual(sources[f"{label}_{key}"], f"needs.{job}.outputs.{output}")
        for prefix in MANIFEST_PREFIXES:
            label = prefix.upper().replace("-", "_")
            self.assertEqual(sources[f"{label}_MANIFEST_SHA"], f"needs.candidate.outputs.{prefix}-manifest-sha")
            self.assertEqual(sources[f"{label}_PROOF_SHA"], f"needs.sign.outputs.{prefix}-proof-sha")
        for job in (proof, draft):
            self.assertIn("ref: ${{ needs.approved-source.outputs.sha }}", job)
            self.assertIn("fetch-depth: 0", job)
            self.assertIn("uses: ./.github/actions/restore-release", job)
            self.assertEqual(job.count("GH_TOKEN: ${{ github.token }}"), 1)
        composite = RESTORE.read_text()
        self.assertEqual(composite.count("uses: actions/download-artifact@"), 4)
        self.assertEqual(composite.count("skip-decompress: true"), 4)
        self.assertEqual(composite.count("digest-mismatch: error"), 4)
        self.assertCountEqual(re.findall(r"artifact-ids: \$\{\{ env\.(\w+) \}\}", composite),
                              ["X86_ID", "ARM_ID", "MANIFEST_ID", "PROOF_ID"])
        self.assertLess(composite.index("assemble-draft.py preflight"), composite.index("uses: actions/download-artifact@"))
        self.assertNotRegex(composite, r"(?m)^ +(?:pattern|repository|run-id|github-token):")
        self.assertNotIn("create-draft.sh", composite)

    def test_native_recipients_gate_draft_and_rehearsal_on_the_committed_installer(self):
        _, jobs = self.candidate_jobs()
        self.assertNotRegex(DISPATCH.read_text(), r"bootstrap|BOOTSTRAP_|POLICY_SHA|INSTALLER_SHA")
        x86, arm = (jobs[name] for name in ("recipient-x86_64", "recipient-aarch64"))
        self.assertEqual(x86.split("    permissions:\n", 1)[1], arm.split("    permissions:\n", 1)[1])
        draft, rehearsal = (jobs[name] for name in ("draft", "rehearsal-complete"))
        self.assertIn("name: Report complete release installer rehearsal\n", rehearsal)
        self.assertIn("needs: [approved-source, proof-check, recipient-x86_64, recipient-aarch64]", rehearsal)
        self.assertIn("if: ${{ !cancelled() && inputs.mode == 'rehearse' && vars.ENABLE_REHEARSAL_SIGNING == 'true' }}",
                      rehearsal)
        self.assertEqual(draft.split("      - name: Confirm both recipient results for this inventory\n", 1)[1]
                         .split("      - uses:", 1)[0].strip(),
                         rehearsal.split("      - name: Confirm both recipient results for this inventory\n", 1)[1].strip())
        self.assertLess(draft.index("scripts/release/recipient-gates.py confirm"),
                        draft.index("uses: ./.github/actions/restore-release"))
        for job in (draft, rehearsal, x86, arm):
            checkout = job.split("    steps:\n", 1)[1].split("      - ", 2)[1]
            self.assertTrue(checkout.startswith("uses: actions/checkout@"))
            self.assertIn("ref: ${{ needs.approved-source.outputs.sha }}", checkout)
            self.assertNotIn("if:", checkout)
            self.assertIn("PROOF_ATTEMPT: ${{ needs.proof-check.outputs.attempt }}", job)
            self.assertIn("REVIEW_SHA: ${{ needs.proof-check.outputs.review-sha }}", job)
        for arch, label, runner in (("x86_64", "X86", "ubuntu-24.04"), ("aarch64", "ARM", "ubuntu-24.04-arm")):
            dependency = f"needs.recipient-{arch}"
            job = jobs[f"recipient-{arch}"]
            self.assertIn(f"runs-on: {runner}\n", job)
            self.assertIn("candidate, sign, proof-check]", job)
            self.assertIn("if: success() && needs.proof-check.outputs.attempt == github.run_attempt", job)
            self.assertNotRegex(job, r"(?:download|upload)-artifact|docker run|qemu|continue-on-error")
            checks = ("sudo apt-get remove -y rpm", "uses: ./.github/actions/restore-release",
                      'scripts/make-release-installer.py --production "$SCRATCH/install-release.sh"',
                      'cmp -- "$SCRATCH/install-release.sh" scripts/install-release.sh',
                      "digest=$(sha256sum scripts/install-release.sh)", '>> "$GITHUB_STEP_SUMMARY"',
                      'scripts/release/recipient-gates.py qualify "$SCRATCH"')
            indices = [job.index(check) for check in checks]
            self.assertEqual(indices, sorted(indices))
            self.assertIn(f"{label}_RECIPIENT_RESULT: ${{{{ {dependency}.result }}}}", rehearsal)
            self.assertIn(f"{label}_RECIPIENT_ATTEMPT: ${{{{ {dependency}.outputs.attempt }}}}", rehearsal)
            self.assertIn(f"{label}_QUALIFICATION_SHA: ${{{{ {dependency}.outputs.qualification-sha }}}}", rehearsal)
            self.assertIn(f"{dependency}.result == 'success'", draft)
            self.assertIn(f"{dependency}.outputs.attempt == github.run_attempt", draft)
        gate = GATES.read_text()
        self.assertIn("inventory.check_source(env, scratch)", gate)
        self.assertIn("inventory.check_ci(env)", gate)
        self.assertIn("inventory.review_digest(plan, env, environment) != env[\"REVIEW_SHA\"]", gate)
        self.assertIn('"--unshare-net", "--unshare-pid"', gate)
        self.assertIn('"--clearenv", "--setenv", "PATH"', gate)
        self.assertIn('"--ro-bind", INSTALLER, "/release/install-release.sh"', gate)
        harness = GATES.with_name("test-rehearsal-bootstrap.py").read_text()
        self.assertIn('INSTALLER = Path("/release/install-release.sh")', harness)

    def load_recipient_gates(self):
        spec = importlib.util.spec_from_file_location("recipient_gates", GATES)
        gates = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(gates)
        return gates

    def test_recipient_result_cannot_be_reused_for_a_different_attempt_inventory_or_installer(self):
        gates = self.load_recipient_gates()
        self.assertEqual(gates.INSTALLER, ROOT / "scripts/install-release.sh")

        with tempfile.TemporaryDirectory() as directory:
            installer = Path(directory) / "install-release.sh"
            common = {"VERSION": "1.2.3", "SOURCE_SHA": "a" * 40, "GITHUB_RUN_ID": "21", "GITHUB_RUN_ATTEMPT": "2",
                      "PROOF_ATTEMPT": "2", "REVIEW_SHA": "b" * 64}
            original = b"Fixture installer.\n"
            for mode, tag in (("release", "v1.2.3"), ("rehearse", "rehearsal-linux-1")):
                with (self.subTest(mode=mode), patch.object(gates, "INSTALLER", installer),
                      patch.object(gates, "PRODUCTION_EXPIRES", "2027-06-01"), patch.object(gates, "datetime") as clock):
                    clock.now.return_value = datetime(2027, 1, 1, tzinfo=timezone.utc)
                    installer.write_bytes(original)
                    summary = Path(directory) / f"{mode}-summary"
                    env = common | {"MODE": mode, "TAG": tag, "GITHUB_STEP_SUMMARY": str(summary)}
                    binding = gates.recipient_binding(env)
                    self.assertEqual(binding, [mode, tag, "1.2.3", "a" * 40, "21", "2", "b" * 64,
                                               hashlib.sha256(original).hexdigest()])
                    for arch, label in gates.RECIPIENTS.items():
                        env.update({f"{label}_RECIPIENT_RESULT": "success", f"{label}_RECIPIENT_ATTEMPT": "2",
                                    f"{label}_QUALIFICATION_SHA": gates.qualification_digest(binding, arch)})
                    gates.confirm(env)
                    if mode == "rehearse":
                        self.assertTrue(summary.read_text().startswith("## Release installer rehearsal passed\n\n"))
                    else:
                        self.assertFalse(summary.exists())
                    changes = ({"ARM_RECIPIENT_RESULT": "skipped"}, {"X86_RECIPIENT_ATTEMPT": "1"},
                               {"ARM_QUALIFICATION_SHA": env["X86_QUALIFICATION_SHA"]}, {"ARM_QUALIFICATION_SHA": ""},
                               {"PROOF_ATTEMPT": "1"}, {"GITHUB_RUN_ID": "22"}, {"REVIEW_SHA": "c" * 64},
                               {"GITHUB_RUN_ATTEMPT": "3", "PROOF_ATTEMPT": "3",
                                "X86_RECIPIENT_ATTEMPT": "3", "ARM_RECIPIENT_ATTEMPT": "3"})
                    for change in changes:
                        with self.subTest(change=change), self.assertRaises(ValueError):
                            gates.confirm(env | change)
                    installer.write_bytes(b"Different fixture installer.\n")
                    with self.assertRaises(ValueError):
                        gates.confirm(env)

    def test_release_requires_ninety_days_of_installer_trust_at_each_gate(self):
        gates = self.load_recipient_gates()
        scratch = Path("/fixture/scratch")
        with (patch.object(gates, "PRODUCTION_EXPIRES", "2027-06-01"), patch.object(gates, "datetime") as clock,
              patch.object(gates.os, "umask"),
              patch.object(gates, "recipient_binding") as binding, patch.object(gates, "recheck") as recheck,
              patch.object(gates.os, "uname", return_value=SimpleNamespace(machine="x86_64")),
              patch.object(gates, "sandbox") as sandbox, patch.object(gates, "record")):
            for utc, enough_time in ((datetime(2027, 3, 2, 23, 59, tzinfo=timezone.utc), True),
                                     (datetime(2027, 3, 3, tzinfo=timezone.utc), True),
                                     (datetime(2027, 3, 4, tzinfo=timezone.utc), False),
                                     (datetime(2027, 6, 1, tzinfo=timezone.utc), False)):
                clock.now.return_value = utc
                for mode, tag in (("release", "v1.2.3"), ("rehearse", "rehearsal-linux-1")):
                    with self.subTest(utc=utc, mode=mode), patch.object(sys, "argv", [str(GATES), "check-margin", mode]):
                        binding.return_value = [mode, tag, "1.2.3", "a" * 40, "21", "2", "b" * 64, "c" * 64]
                        env = {"MODE": mode, "GITHUB_JOB": "recipient-x86_64", "GITHUB_RUN_ID": "21", "GITHUB_RUN_ATTEMPT": "2"}
                        for arch, label in gates.RECIPIENTS.items():
                            env.update({f"{label}_RECIPIENT_RESULT": "success", f"{label}_RECIPIENT_ATTEMPT": "2",
                                        f"{label}_QUALIFICATION_SHA": gates.qualification_digest(binding.return_value, arch)})
                        allowed = enough_time or mode == "rehearse"
                        message = "expires on 2027-06-01 UTC.*90 days"
                        binding.reset_mock()
                        if allowed:
                            gates.main()
                        else:
                            self.assertRaisesRegex(ValueError, message, gates.main)
                        binding.assert_not_called()
                        sandbox.reset_mock()
                        if allowed:
                            gates.qualify(scratch, env)
                            sandbox.assert_called_once_with(scratch, "x86_64", "1.2.3", recheck.return_value)
                            gates.confirm(env)
                        else:
                            self.assertRaisesRegex(ValueError, message, gates.qualify, scratch, env)
                            self.assertRaisesRegex(ValueError, message, gates.confirm, env)
                            sandbox.assert_not_called()
            self.assertTrue(clock.now.call_args_list)
            for args in clock.now.call_args_list:
                self.assertEqual(args.args, (timezone.utc,))

    def test_actions_are_pinned_and_do_not_persist_checkout_credentials(self):
        for path in (CI, PREVIEW, PACKAGE, DISPATCH, PAGES, REHEARSE, BUILD, VERIFY, RESTORE):
            with self.subTest(file=path.name):
                text = path.read_text()
                for uses in re.findall(r"(?m)^ +(?:- )?uses: (\S+)", text):
                    if not uses.startswith("./"):
                        self.assertRegex(uses, r"^[^@]+@[0-9a-f]{40}$")
                self.assertEqual(text.count("uses: actions/checkout@"), text.count("persist-credentials: false"))


if __name__ == "__main__":
    unittest.main()
