#!/usr/bin/env python3
"""Check required CI jobs, preview isolation and native candidate handoffs."""

from datetime import datetime, timezone
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import textwrap
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
PUBLIC = ROOT / ".github/workflows"
CI = PUBLIC / "ci.yml"
PREVIEW = PUBLIC / "release.yml"
PACKAGE = PUBLIC / "package-linux.yml"
DISPATCH = PUBLIC / "release-linux.yml"
BUILD = ROOT / ".github/actions/build-release/action.yml"
VERIFY = ROOT / ".github/actions/verify-release/action.yml"
RESTORE = ROOT / ".github/actions/restore-release/action.yml"
GATES = ROOT / "scripts/release/recipient-gates.py"
HOSTED = ROOT / "scripts/release/build-hosted.sh"


class WorkflowTests(unittest.TestCase):
    # The public repository leaves CI_RUNS_ON unset. Runner admission on the forge,
    # not these workflows, decides which repositories may use their own runners.
    def test_ci_runner_comes_from_the_repository_variable_with_a_hosted_default(self):
        runner = "${{ fromJSON(vars.CI_RUNS_ON || '\"ubuntu-24.04\"') }}"
        self.assertEqual(set(PUBLIC.iterdir()), {CI, PREVIEW, PACKAGE, DISPATCH})
        for path, runners in ((CI, [runner] * 2),
                              (PREVIEW, ["${{ matrix.runner }}", "ubuntu-24.04-arm"] + ["ubuntu-24.04"] * 3),
                              (PACKAGE, [runner])):
            text = path.read_text()
            with self.subTest(workflow=path.name):
                self.assertEqual(re.findall(r"^ +runs-on:[ \t]*(.*)$", text, re.M), runners)
                self.assertEqual(re.findall(r"^    uses: (.+)$", text, re.M),
                                 ["./.github/workflows/package-linux.yml"] if path == PREVIEW else [])
                self.assertNotRegex(text, r"pull_request_target|secrets\.|environment:|id-token:|:[ \t]*write\b")

    def test_public_workflows_do_not_name_the_runner_pool(self):
        for path in (CI, PREVIEW, PACKAGE, DISPATCH):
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
            result = subprocess.check_output(['bash', str(ROOT / 'scripts/ci.sh'), 'scope'], text=True,
                                             env=os.environ | {'GITHUB_EVENT_NAME': 'push',
                                                               'GITHUB_REF': f'refs/tags/{tag}'})
            self.assertEqual(result, 'code=true\ndeps=true\nscope=full\n')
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
        self.assertEqual(re.findall(r"^      (\w+):$", triggers, re.M), ["qualification"])
        self.assertIn("        type: choice\n        default: preview\n", triggers)
        self.assertEqual(re.findall(r"^          - (\S+)$", triggers, re.M),
                         ["preview", "native-arm", "fedora-runtime", "debian-runtime", "nixos-desktop", "release-build"])
        self.assertIn("\npermissions:\n  contents: read\n  actions: read\n", triggers)
        sections = re.split(r"(?m)^  ([\w-]+):\n", jobs)
        jobs = dict(zip(sections[1::2], sections[2::2], strict=True))
        self.assertEqual(set(jobs), {"package-x86_64", "native-arm", "fedora-runtime", "debian-runtime",
                                     "nixos-desktop", "release-build"})
        for name, selector in (("package-x86_64", "preview"), ("native-arm", "native-arm"),
                               ("fedora-runtime", "fedora-runtime"), ("debian-runtime", "debian-runtime"),
                               ("nixos-desktop", "nixos-desktop"), ("release-build", "release-build")):
            self.assertIn("    if: github.event_name == 'workflow_dispatch' && github.ref_type == 'branch'"
                          f" && inputs.qualification == '{selector}'\n", jobs[name])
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
        self.assertIn("    runs-on: ubuntu-24.04\n", nixos)
        self.assertIn("      contents: read\n", nixos)
        self.assertIn("          persist-credentials: false\n", nixos)
        self.assertNotRegex(nixos, r"restore-keys|cache: true|id-token:|: write|\bneeds:")
        self.assertLess(nixos.index("scripts/qualify-nixos.sh --preflight"), nixos.index("scripts/package-linux.sh"))
        self.assertIn('scripts/qualify-nixos.sh --archive "$archive" | tee "$scratch/qualification.log"', nixos)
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
        checkout, check, start, mise, wait, tar, rpm, notices, finish, cancel = re.split(r"(?m)^      - ", steps)[1:]
        self.assertRegex(checkout, r"^uses: actions/checkout@[0-9a-f]{40} # v\d")
        self.assertIn("ref: ${{ github.sha }}\n", checkout)
        self.assertIn("persist-credentials: false\n", checkout)
        release_mise = BUILD.read_text().split("    - uses: jdx/mise-action@", 1)[1].split("\n\n", 1)[0]
        self.assertEqual([line.strip() for line in mise.strip().splitlines()],
                         [line.strip() for line in ("uses: jdx/mise-action@" + release_mise).splitlines()])
        self.assertIn('VERSION=$(scripts/package-linux.sh --version)', check)
        self.assertIn(">> \"$GITHUB_ENV\"", check)
        self.assertEqual(re.findall(r"scripts/release/build-hosted\.sh (\S+)", steps),
                         ["check", "setup-start", "setup-wait", "tar", "rpm", "notices", "finish-jobs", "cancel-jobs"])
        self.assertIn("if: matrix.arch == 'x86_64'", rpm)
        self.assertIn("if: cancelled() && env.VERSION != ''", cancel)
        self.assertIn("if: always() && !cancelled() && env.VERSION != ''", finish)
        for step in (start, wait, tar, rpm, cancel, finish):
            self.assertNotRegex(step, r"(?m)^ +(?:run: )?bash scripts/release/build-hosted\.sh")
        self.assertNotRegex(checkout + check + start + mise + wait + tar + notices, r"(?m)^ {8}if:")
        self.assertNotIn("HOSTED_RELEASE_DRY_RUN", DISPATCH.read_text() + BUILD.read_text())

    def test_candidate_starts_setup_before_mise_and_collects_even_after_failure(self):
        steps = BUILD.read_text().split("\n    - ")[1:]
        commands = re.findall(r"scripts/release/build-hosted\.sh (\S+)", "\n".join(steps))
        self.assertEqual(commands, ["check", "setup-start", "setup-wait", "deb-baseline", "tar", "rpm",
                                    "deb", "notices", "receipt", "finish-jobs", "cancel-jobs"])
        start, mise, wait = steps[1:4]
        self.assertIn("build-hosted.sh setup-start", start)
        self.assertTrue(mise.startswith("uses: jdx/mise-action@"))
        self.assertIn("build-hosted.sh setup-wait", wait)
        self.assertIn("if: always() && !cancelled()", steps[-2])
        self.assertIn("if: cancelled()", steps[-1])
        for phase in ("setup-start", "setup-wait", "tar", "rpm", "cancel-jobs", "finish-jobs"):
            self.assertIn(f"exec bash scripts/release/build-hosted.sh {phase}\n", BUILD.read_text())

    def hosted_fixture(self, root):
        bin_dir = root / "bin"
        bin_dir.mkdir()
        (root / "scripts").mkdir()
        (root / "rex-ox-candidate/work/tmp").mkdir(parents=True)
        home = root / "home"
        home.mkdir()
        env = os.environ | {"PATH": f"{bin_dir}:/usr/bin:/bin", "HOME": str(home), "RUNNER_TEMP": str(root),
                            "ARCH": "aarch64", "VERSION": "1.2.3", "FIXTURE": str(root)}
        env.pop("HOSTED_RELEASE_DRY_RUN", None)

        def stub(path, body):
            file = root / path
            file.write_text("#!/bin/bash\nset -eu\n" + textwrap.dedent(body))
            file.chmod(0o755)

        def start(phase, **overrides):
            return subprocess.Popen(["bash", HOSTED, phase], cwd=root, env=env | overrides,
                                    text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)

        def run(phase, **overrides):
            with start(phase, **overrides) as process:
                try:
                    stdout, _ = process.communicate(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.communicate()
                    raise
                return subprocess.CompletedProcess(process.args, process.returncode, stdout)

        return stub, run, start

    def test_hosted_setup_wait_reports_failures_and_collects_both_jobs(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stub, run, _ = self.hosted_fixture(root)
            stub("scripts/native-release-cache.sh", '''
                [[ $* == packages ]]
                echo 'Package fixture failed'
                exit 23
            ''')
            stub("scripts/ci.sh", '''
                [[ $* == rust ]]
                touch "$FIXTURE/toolchain"
            ''')
            stub("bin/rustup", '''
                [[ -f $FIXTURE/toolchain && $* == 'component add rust-docs' ]]
                touch "$FIXTURE/docs"
            ''')
            stub("bin/cargo", '''
                [[ -f $FIXTURE/docs && $* == 'fetch --locked' ]]
                [[ $CARGO_HOME == "$FIXTURE/rex-ox-candidate/work/cargo" ]]
                echo 'Fetched locked dependencies'
            ''')
            start = run("setup-start")
            self.assertEqual(start.returncode, 0, start.stdout)
            wait = run("setup-wait")
            self.assertEqual(wait.returncode, 23, wait.stdout)
            for line in ("Package fixture failed", "Fetched locked dependencies", "exit status 23", "exit status 0"):
                self.assertIn(line, wait.stdout)
            jobs = root / "rex-ox-candidate/work/jobs"
            self.assertTrue((jobs / "packages.status").read_text().startswith("23 "))
            self.assertTrue((jobs / "rust.status").read_text().startswith("0 "))
            self.assertEqual(run("finish-jobs").stdout, "")

    def test_hosted_cleanup_waits_and_reports_even_if_setup_wait_was_skipped(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stub, run, start = self.hosted_fixture(root)
            stub("scripts/native-release-cache.sh", '''
                touch "$FIXTURE/started"
                # The start step must return before this child can finish.
                bash -euc '
                    for ((i=0; i<250; i++)); do
                        if [[ -f $FIXTURE/release ]]; then
                            echo "Package child finished"
                            exit 29
                        fi
                        sleep .02
                    done
                    exit 91
                '
            ''')
            for path in ("scripts/ci.sh", "bin/rustup", "bin/cargo"):
                stub(path, 'echo "Finished: $*"\n')
            setup = run("setup-start")
            self.assertEqual(setup.returncode, 0, setup.stdout)
            jobs = root / "rex-ox-candidate/work/jobs"
            with start("finish-jobs") as finish:
                try:
                    with self.assertRaises(subprocess.TimeoutExpired):
                        finish.communicate(timeout=0.2)
                    self.assertFalse((jobs / "packages.status").exists())
                finally:
                    (root / "release").touch()
                stdout, _ = finish.communicate(timeout=10)
            self.assertEqual(finish.returncode, 29, stdout)
            self.assertTrue((root / "started").exists())
            self.assertIn("Package child finished", stdout)
            self.assertIn("Finished: fetch --locked", stdout)
            self.assertTrue((jobs / "packages.status").read_text().startswith("29 "))
            self.assertTrue((jobs / "rust.status").read_text().startswith("0 "))
            self.assertEqual(run("finish-jobs").stdout, "")

    def test_hosted_job_status_requires_one_complete_record_and_a_byte_exit_code(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            _, run, _ = self.hosted_fixture(root)
            jobs = root / "rex-ox-candidate/work/jobs"
            jobs.mkdir()
            for job in ("packages", "rust"):
                (jobs / f"{job}.lock").touch()
                (jobs / f"{job}.log").write_text(f"{job} log\n")
            (jobs / "rust.status").write_bytes(b"0 0\n")
            status = jobs / "packages.status"
            for value, code, elapsed in ((b"0 0\n", 0, 0), (b"255 12\n", 255, 12)):
                with self.subTest(value=value):
                    status.write_bytes(value)
                    result = run("setup-wait")
                    self.assertEqual(result.returncode, code, result.stdout)
                    self.assertIn(f"ran for {elapsed}s;", result.stdout)
            bad = (None, b"", b"256 0\n", b"99999999999999 0\n", b"-1 0\n", b"01 0\n", b"0\n", b"0 0",
                   b"0 forever\n", b"0 -1\n", b"0 0 extra\n", b"0 0\n0 1\n", b"0 0\n\n", b"0\x00 0\n")
            for value in bad:
                with self.subTest(value=value):
                    if value is None:
                        status.unlink()
                    else:
                        status.write_bytes(value)
                    result = run("setup-wait")
                    self.assertEqual(result.returncode, 1, result.stdout)
                    self.assertIn("packages did not record a valid exit status", result.stdout)
                    self.assertIn("rust log", result.stdout)

    def hosted_process_tree(self, root):
        worker = root / "process-tree"
        worker.write_text(textwrap.dedent('''\
            #!/usr/bin/python3
            import os
            from pathlib import Path
            import signal
            import subprocess
            import sys
            import time

            role, depth = sys.argv[1], int(sys.argv[2]) if len(sys.argv) == 3 else 0
            root = Path(os.environ["FIXTURE"])
            for sig in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
                signal.signal(sig, signal.SIG_IGN)
            (root / f"{role}-{depth}.pid").write_text(f"{os.getpid()}\\n")
            if depth < 2:
                child = subprocess.Popen([__file__, role, str(depth + 1)], start_new_session=(depth == 1))
            until = time.monotonic() + 8
            while time.monotonic() < until and not (root / "release").exists():
                time.sleep(.02)
            if depth < 2:
                child.wait()
        '''))
        worker.chmod(0o755)

        def opened_pids(*roles):
            paths = [root / f"{role}-{depth}.pid" for role in roles for depth in range(3)]
            until = time.monotonic() + 4
            while not all(path.exists() and path.stat().st_size > 0 for path in paths):
                self.assertLess(time.monotonic(), until, "Worker fixtures did not start")
                time.sleep(.02)
            pids = [int(path.read_text()) for path in paths]
            for pid in pids:
                self.assertTrue(Path(f"/proc/{pid}").exists(), pid)
            return pids

        return opened_pids

    def assert_hosted_cancelled(self, root, names, pids):
        jobs = root / "rex-ox-candidate/work/jobs"
        for name in names:
            self.assertTrue((jobs / f"{name}.status").read_text().startswith("143 "), name)
            self.assertTrue((jobs / f"{name}.reported").exists(), name)
        for pid in pids:
            # A zombie still has a proc entry, so this checks reaping as well as exit.
            self.assertFalse(Path(f"/proc/{pid}").exists(), f"Worker descendant {pid} not reaped")

    def test_hosted_cancellation_stops_jobs_started_by_a_previous_step(self):
        for phase, sig in (("setup-wait", signal.SIGINT), ("finish-jobs", signal.SIGTERM), ("cancel-jobs", None)):
            with self.subTest(phase=phase), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                stub, run, start = self.hosted_fixture(root)
                spawned_pids = self.hosted_process_tree(root)
                stub("scripts/native-release-cache.sh", 'exec "$FIXTURE/process-tree" packages\n')
                stub("scripts/ci.sh", 'exec "$FIXTURE/process-tree" rust\n')
                setup = run("setup-start")
                self.assertEqual(setup.returncode, 0, setup.stdout)
                try:
                    pids = spawned_pids("packages", "rust")
                    with start(phase) as step:
                        try:
                            if sig is not None:
                                with self.assertRaises(subprocess.TimeoutExpired):
                                    step.communicate(timeout=.25)
                                step.send_signal(sig)
                            stdout, _ = step.communicate(timeout=5)
                        finally:
                            (root / "release").touch()
                    self.assertEqual(step.returncode, 128 + sig if sig is not None else 143, stdout)
                    self.assert_hosted_cancelled(root, ("packages", "rust"), pids)
                finally:
                    (root / "release").touch()

    def test_hosted_tar_step_pid_cancellation_reaps_build_and_all_image_workers(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stub, run, start = self.hosted_fixture(root)
            spawned_pids = self.hosted_process_tree(root)
            sha = self.hosted_tar_fixture(stub)
            stub("scripts/test-linux-package-runtime.sh", 'exec "$FIXTURE/process-tree" smoke-image\n')
            stub("scripts/build-cache.sh", 'exec "$FIXTURE/process-tree" build\n')
            stub("bin/docker", 'exec "$FIXTURE/process-tree" rpm-image\n')
            stub("bin/podman", 'suite=${4#docker.io/library/}\nexec "$FIXTURE/process-tree" "${suite%@*}-image"\n')
            names = ("smoke-image", "rpm-image", "ubuntu-image", "debian-image")
            with start("tar", ARCH="x86_64", PACKAGE_SHA=sha) as step:
                try:
                    pids = spawned_pids("build", *names)
                    step.send_signal(signal.SIGTERM)
                    stdout, _ = step.communicate(timeout=5)
                finally:
                    (root / "release").touch()
            self.assertEqual(step.returncode, 143, stdout)
            self.assert_hosted_cancelled(root, (*names, "tar"), pids)

    def test_hosted_finish_joins_foreground_tar_after_step_death(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stub, _, start = self.hosted_fixture(root)
            sha = self.hosted_tar_fixture(stub)
            spawned_pids = self.hosted_process_tree(root)
            stub("bin/rustc", 'echo "host: aarch64-unknown-linux-gnu"\n')
            stub("scripts/test-linux-package-runtime.sh", 'exec "$FIXTURE/process-tree" smoke-image\n')
            stub("scripts/build-cache.sh", '''
                echo 'Tar build started'
                for ((i=0; i<250; i++)); do
                    if [[ -f $FIXTURE/fail ]]; then
                        echo 'Tar build failed after step death'
                        exit 29
                    fi
                    sleep .02
                done
                exit 91
            ''')
            jobs = root / "rex-ox-candidate/work/jobs"
            try:
                with start("tar", PACKAGE_SHA=sha) as step:
                    self.assertEqual(step.stdout.readline().strip(), "Tar build started")
                    pids = spawned_pids("smoke-image")
                    step.kill()
                    step.communicate(timeout=2)
                    self.assertEqual(step.returncode, -signal.SIGKILL)
                with start("finish-jobs") as finish:
                    try:
                        with self.assertRaises(subprocess.TimeoutExpired):
                            finish.communicate(timeout=.2)
                        self.assertFalse((jobs / "tar.status").exists())
                    finally:
                        (root / "fail").touch()
                    stdout, _ = finish.communicate(timeout=5)
                self.assertEqual(finish.returncode, 29, stdout)
                self.assertIn("Tar build failed after step death", stdout)
                self.assertIn("exit status 29", stdout)
                self.assertTrue((jobs / "tar.reported").exists())
                self.assert_hosted_cancelled(root, ("smoke-image",), pids)
            finally:
                (root / "release").touch()

    def test_hosted_rpm_builder_timeout_reaps_descendants_and_records_124(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stub, _, _ = self.hosted_fixture(root)
            spawned_pids = self.hosted_process_tree(root)
            stub("rpm-fixture", '[[ $1 == worker-rpm-image ]]\nexec "$FIXTURE/process-tree" rpm\n')
            jobs = root / "rex-ox-candidate/work/jobs"
            jobs.mkdir()
            code = """
import runpy
import sys
runner = runpy.run_path(sys.argv[1])
assert runner['TIMEOUTS']['rpm-image'] == 30 * 60
runner['TIMEOUTS']['rpm-image'] = 2
raise SystemExit(runner['Jobs'](sys.argv[2], sys.argv[3]).supervise('rpm-image'))
"""
            with subprocess.Popen([sys.executable, "-I", "-B", "-c", code, HOSTED.with_name("hosted-jobs.py"),
                                   jobs, root / "rpm-fixture"], env=os.environ | {"FIXTURE": str(root)}) as process:
                try:
                    pids = spawned_pids("rpm")
                    self.assertEqual(process.wait(timeout=5), 124)
                finally:
                    (root / "release").touch()
            self.assertTrue((jobs / "rpm-image.status").read_text().startswith("124 "))
            for pid in pids:
                self.assertFalse(Path(f"/proc/{pid}").exists(), f"Worker descendant {pid} not reaped")

    def hosted_tar_fixture(self, stub):
        sha = "a" * 40
        stub("bin/git", f'''
            case $1 in
                rev-parse) echo {sha} ;;
                status) exit 0 ;;
                symbolic-ref) exit 1 ;;
                *) exit 91 ;;
            esac
        ''')
        stub("bin/rustc", 'echo "host: x86_64-unknown-linux-gnu"\n')
        stub("bin/mise", 'echo fixture-zig\n')
        stub("scripts/fetch-linux-smoke-fixture.sh", "exit 0\n")
        return sha

    def test_hosted_tar_failure_cancels_unused_images_and_keeps_its_exit_status(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stub, run, start = self.hosted_fixture(root)
            sha = self.hosted_tar_fixture(stub)
            spawned_pids = self.hosted_process_tree(root)
            stub("scripts/test-linux-package-runtime.sh", '''
                [[ $* == '--native --prepare x86_64-unknown-linux-gnu' ]]
                exec "$FIXTURE/process-tree" smoke-image
            ''')
            stub("scripts/build-cache.sh", '''
                for ((i=0; i<250; i++)); do
                    if [[ -f $FIXTURE/fail ]]; then
                        echo 'Tar build failed'
                        exit 31
                    fi
                    sleep .02
                done
                exit 91
            ''')
            stub("bin/docker", '''
                echo "Preparing Fedora: $1" >&2
                if [[ $1 == build ]]; then
                    [[ $DOCKER_BUILDKIT == 1 && $2 == --force-rm && $3 == --quiet ]]
                    [[ $* == *' -f packaging/linux/Dockerfile.rpm packaging/linux' ]]
                    exec "$FIXTURE/process-tree" rpm-image
                fi
            ''')
            stub("bin/podman", '''
                [[ $* == "pull --platform linux/amd64 "* ]]
                echo "Preparing guest: $4"
                suite=${4#docker.io/library/}
                exec "$FIXTURE/process-tree" "${suite%@*}-image"
            ''')
            names = ("smoke-image", "rpm-image", "ubuntu-image", "debian-image")
            with start("tar", ARCH="x86_64", PACKAGE_SHA=sha) as step:
                try:
                    pids = spawned_pids(*names)
                    (root / "fail").touch()
                    stdout, _ = step.communicate(timeout=5)
                finally:
                    (root / "release").touch()
            self.assertEqual(step.returncode, 31, stdout)
            for line in ("Tar build failed", "Preparing Fedora: pull", "Preparing Fedora: build"):
                self.assertIn(line, stdout)
            # Preparation and qualification must use the same pinned guests.
            qualify = (ROOT / "scripts/qualify-linux-deb.sh").read_text()
            for distro in ("ubuntu", "debian"):
                pin = re.search(rf"(?m)^{distro}=(\S+)$", qualify)[1]
                self.assertIn(f"Preparing guest: {pin}", stdout)
            self.assert_hosted_cancelled(root, names, pids)
            self.assertEqual(run("finish-jobs").stdout, "")

    def hosted_rpm_fixture(self, root, image):
        stub, run, start = self.hosted_fixture(root)
        work = root / "rex-ox-candidate/work"
        jobs = work / "jobs"
        jobs.mkdir()
        (jobs / "rpm-image.lock").touch()
        (jobs / "rpm-image.log").touch()
        (jobs / "rpm-image.status").write_text("0 0\n")
        (work / "rpm-image").write_text(image)
        (work / "short-commit").write_text("abc0123\n")
        (work.parent / "handoff").mkdir()
        return stub, run, start, jobs

    def test_hosted_rpm_rejects_invalid_or_empty_builder_image_before_docker(self):
        for image in ("", "fedora:latest\n", "sha256:abcdef012345\n", "a" * 64, "sha256:" + "g" * 64,
                      "sha256:" + "a" * 64 + "\nextra\n"):
            with self.subTest(image=image), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                stub, run, _, _ = self.hosted_rpm_fixture(root, image)
                stub("bin/docker", 'touch "$FIXTURE/docker-called"\nexit 91\n')
                result = run("rpm", ARCH="x86_64")
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertIn("Expected a full sha256 ID for the RPM builder image", result.stdout)
                self.assertFalse((root / "docker-called").exists())

    def hosted_docker_daemon(self, root, stub):
        # Daemon state outlives every CLI. Give an unrelated container the same
        # label key but another value, so a broad cleanup would remove it too.
        daemon = root / "daemon"
        daemon.mkdir()
        unrelated = daemon / ("d" * 64)
        unrelated.write_text(f"io.rex-ox.release-job=rpm.{'d' * 32}.{'d' * 32}\n")
        stub("bin/docker", '''
            work=$FIXTURE/rex-ox-candidate/work
            daemon=$FIXTURE/daemon
            case $1 in
                create)
                    [[ $2 == --pull=never && $3 == --label && $4 =~ ^io\\.rex-ox\\.release-job=(rpm|tar)\\.[0-9a-f]{32}\\.[0-9a-f]{32}$ ]]
                    label=$4
                    if [[ $label == *=tar.* ]]; then
                        [[ $5 == --interactive && $6 == --platform && $7 == linux/arm64 && $8 == --network=none ]]
                        [[ $* == *' bash -se -- '* ]]
                        if read -r line; then exit 89; fi  # Only start reads the smoke script.
                        case "${@: -4:1}:${@: -3:1}" in
                            31:) id=$(printf 'e%.0s' {1..64}) ;;
                            20:20) id=$(printf 'f%.0s' {1..64}) ;;
                            *) exit 89 ;;
                        esac
                    elif [[ $* == *' /src/scripts/package-rpm.sh '* ]]; then
                        [[ $5 == --platform && $6 == linux/amd64 ]]
                        [[ $7 == --network=none && $* == *" sha256:$(printf 'a%.0s' {1..64}) "* ]]
                        id=$(printf 'b%.0s' {1..64})
                        if [[ $SCENARIO == cancel-create ]]; then
                            echo 'Creating RPM builder'
                            touch "$FIXTURE/creating"
                            for ((i=0; i<250; i++)); do
                                if [[ -f $FIXTURE/release ]]; then break; fi
                                sleep .02
                            done
                        fi >&2
                    else
                        [[ $* == *' /src/scripts/smoke-linux-rpm.sh --installed-smoke '* ]]
                        id=$(printf 'c%.0s' {1..64})
                    fi
                    printf '%s %s\\n' "$id" "$label" >> "$FIXTURE/creates"
                    if [[ $SCENARIO == late-create && $id == c* ]]; then
                        # The daemon accepted the request, but the CLI never receives its response.
                        exec sleep 30
                    fi
                    echo "$label" > "$daemon/$id"
                    if [[ $SCENARIO == create-fail ]]; then exit 34; fi
                    echo "$id"
                    ;;
                start)
                    [[ $2 == --attach && -f $daemon/${!#} ]]
                    if [[ $3 == --interactive ]]; then
                        [[ $# == 4 ]]
                        tee "$FIXTURE/stdin-$4" | bash -n
                        case $4 in
                            e*) role=r31 ;;
                            f*) role=r20 ;;
                            *) exit 89 ;;
                        esac
                    elif [[ $3 == b* ]]; then
                        role=builder
                        if [[ $SCENARIO == builder-fail ]]; then exit 37; fi
                        touch "$work/rpms/rex-ox-1.2.3-1.x86_64.rpm"
                    else
                        role=smoke
                        if [[ $SCENARIO == smoke-fail ]]; then exit 38; fi
                    fi
                    if [[ $SCENARIO == "cancel-$role" ]]; then
                        trap '' TERM INT HUP
                        printf '%s\\n' "$$" > "$FIXTURE/attached"
                        for ((i=0; i<250; i++)); do
                            if [[ -f $FIXTURE/release ]]; then exit 90; fi
                            sleep .02
                        done
                        exit 91
                    fi
                    ;;
                container)
                    case $2 in
                        ls)
                            [[ $3 == --all && $4 == --quiet && $5 == --no-trunc && $6 == --filter ]]
                            if [[ -e $FIXTURE/fail-ls ]]; then
                                printf '%s\\n' "$7" >> "$FIXTURE/lookups"
                                exit 77
                            fi
                            if [[ -e $FIXTURE/invalid-ls ]]; then
                                echo 'invalid-id'
                                exit 0
                            fi
                            if [[ -f $FIXTURE/fail-ls-once && $7 == "$(<"$FIXTURE/fail-ls-once")" ]]; then
                                mv -- "$FIXTURE/fail-ls-once" "$FIXTURE/failed-lookup"
                                exit 77
                            fi
                            for container in "$daemon"/*; do
                                if [[ $7 == "label=$(<"$container")" ]]; then echo "${container##*/}"; fi
                            done
                            printf '%s\\n' "$7" >> "$FIXTURE/lookups"
                            ;;
                        rm)
                            [[ $3 == --force && $4 == --volumes && $# -ge 5 ]]
                            [[ ! -e $FIXTURE/fail-rm ]] || exit 78
                            shift 4
                            for id; do
                                echo "$id" >> "$FIXTURE/removed"
                                rm -- "$daemon/$id"
                            done
                            ;;
                        *) exit 91 ;;
                    esac
                    ;;
                build)
                    [[ $DOCKER_BUILDKIT == 1 && $2 == --force-rm && $3 == --quiet ]]
                    [[ $* == *' --platform linux/arm64 '* && $* == *' --build-arg mode=native --build-arg guest=arm64 '* ]]
                    [[ $* == *' -f '*'/packaging/linux/Dockerfile.smoke '*'/packaging/linux' ]]
                    printf 'sha256:%s\\n' "$(printf 'a%.0s' {1..64})"
                    ;;
                *) exit 91 ;;
            esac
        ''')
        return unrelated

    def test_hosted_rpm_removes_only_owned_containers_on_success_or_failure(self):
        for scenario, status, ids in (("success", 0, "bc"), ("create-fail", 34, "b"),
                                      ("builder-fail", 37, "b"), ("smoke-fail", 38, "bc")):
            with self.subTest(scenario=scenario), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                stub, run, _, jobs = self.hosted_rpm_fixture(root, "sha256:" + "a" * 64 + "\n")
                unrelated = self.hosted_docker_daemon(root, stub)
                result = run("rpm", ARCH="x86_64", SCENARIO=scenario)
                self.assertEqual(result.returncode, status, result.stdout)
                self.assertEqual(sorted(unrelated.parent.iterdir()), [unrelated])
                self.assertCountEqual((root / "removed").read_text().splitlines(), [char * 64 for char in ids])
                self.assertTrue((jobs / "rpm.status").read_text().startswith(f"{status} "))

    def test_hosted_rpm_cancellation_joins_and_removes_daemon_owned_containers(self):
        for phase, kill_step, ids in (("builder", False, "b"), ("smoke", True, "bc"), ("create", True, "b")):
            with self.subTest(phase=phase), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                stub, _, start, jobs = self.hosted_rpm_fixture(root, "sha256:" + "a" * 64 + "\n")
                unrelated = self.hosted_docker_daemon(root, stub)
                env = {"ARCH": "x86_64", "SCENARIO": f"cancel-{phase}"}
                ready = root / ("creating" if phase == "create" else "attached")
                with start("rpm", **env) as step:
                    try:
                        until = time.monotonic() + 4
                        while not ready.exists():
                            self.assertLess(time.monotonic(), until, f"RPM {phase} did not start")
                            time.sleep(.02)
                        if kill_step:
                            step.kill()
                            step.communicate(timeout=2)
                            self.assertEqual(step.returncode, -signal.SIGKILL)
                            with start("cancel-jobs", **env) as cleanup:
                                if phase == "create":
                                    with self.assertRaises(subprocess.TimeoutExpired):
                                        cleanup.communicate(timeout=.25)
                                    self.assertTrue((jobs / "cancelled").exists())
                                    self.assertEqual(sorted(unrelated.parent.iterdir()), [unrelated])
                                    (root / "release").touch()
                                stdout, _ = cleanup.communicate(timeout=5)
                            self.assertEqual(cleanup.returncode, 143, stdout)
                        else:
                            step.send_signal(signal.SIGTERM)
                            stdout, _ = step.communicate(timeout=5)
                            self.assertEqual(step.returncode, 143, stdout)
                    finally:
                        (root / "release").touch()
                self.assert_hosted_cancelled(root, ("rpm",), [])
                self.assertEqual(sorted(unrelated.parent.iterdir()), [unrelated])
                self.assertCountEqual((root / "removed").read_text().splitlines(), [char * 64 for char in ids])

    def test_hosted_arm_tar_removes_both_revisions_and_preserves_runtime_stdin(self):
        for phase, ids in (("success", "ef"), ("cancel-r31", "e"), ("cancel-r20", "ef")):
            with self.subTest(phase=phase), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                stub, run, start = self.hosted_fixture(root)
                sha = self.hosted_tar_fixture(stub)
                unrelated = self.hosted_docker_daemon(root, stub)
                (root / "rex-ox-candidate/handoff").mkdir()
                (root / "rex-ox-candidate/work/fixtures").mkdir()
                (root / "scripts/test-linux-package-runtime.sh").symlink_to(ROOT / "scripts/test-linux-package-runtime.sh")
                payload = root / "scripts/release_payload.py"
                payload.write_text("pass\n")
                stub("bin/rustc", 'echo "host: aarch64-unknown-linux-gnu"\n')
                stub("bin/uname", 'echo aarch64\n')
                stub("bin/dpkg", 'echo arm64\n')
                stub("bin/readelf", '''
                    echo '  Class: ELF64'
                    echo '  Data: little endian'
                    echo '  Type: EXEC (Executable file)'
                    echo '  Machine: AArch64'
                ''')
                stub("scripts/fetch-linux-smoke-fixture.sh", 'touch "$2"; chmod +x "$2"\n')
                stub("scripts/build-cache.sh", '''
                    mkdir -p target/package
                    touch target/package/rex-ox-1.2.3-linux-aarch64.tar.gz
                    echo 'requires: glibc 2.39 or newer'
                ''')
                env = {"PACKAGE_SHA": sha, "SCENARIO": phase, "DOCKER_BUILDKIT": "0"}
                if phase == "success":
                    result = run("tar", **env)
                    self.assertEqual(result.returncode, 0, result.stdout)
                else:
                    with start("tar", **env) as step:
                        try:
                            until = time.monotonic() + 4
                            attached = root / "attached"
                            while not (attached.exists() and attached.stat().st_size):
                                if step.poll() is not None:
                                    self.fail(step.communicate()[0])
                                self.assertLess(time.monotonic(), until, f"Tar {phase} did not attach")
                                time.sleep(.02)
                            labels = {(root / "daemon" / (char * 64)).read_text() for char in ids}
                            self.assertEqual(len(labels), len(ids))
                            if phase == "cancel-r31":
                                step.kill()
                                step.communicate(timeout=2)
                                self.assertEqual(step.returncode, -signal.SIGKILL)
                                result = run("cancel-jobs", **env)
                                self.assertEqual(result.returncode, 143, result.stdout)
                            else:
                                os.kill(int(attached.read_text()), signal.SIGKILL)
                                stdout, _ = step.communicate(timeout=5)
                                self.assertEqual(step.returncode, 137, stdout)
                        finally:
                            (root / "release").touch()
                self.assertEqual(sorted(unrelated.parent.iterdir()), [unrelated])
                self.assertCountEqual((root / "removed").read_text().splitlines(), [char * 64 for char in ids])
                for char in ids:
                    script = (root / f"stdin-{char * 64}").read_text()
                    self.assertTrue(script.startswith("set -euo pipefail\n"))
                    self.assertIn('SMOKE_API_REVISION="$5" REX_OX_API_REVISION="$6"', script)

    def test_hosted_cleanup_retries_saved_ownership_after_worker_status_was_reported(self):
        for failure, action in (("ls", "finish-jobs"), ("rm", "cancel-jobs")):
            with self.subTest(failure=failure, action=action), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                stub, run, _, jobs = self.hosted_rpm_fixture(root, "sha256:" + "a" * 64 + "\n")
                unrelated = self.hosted_docker_daemon(root, stub)
                fail = root / f"fail-{failure}"
                fail.touch()
                env = {"ARCH": "x86_64", "SCENARIO": "success"}
                result = run("rpm", **env)
                self.assertEqual(result.returncode, 1, result.stdout)
                self.assertIn("could not reconcile rpm containers", result.stdout)
                self.assertTrue((jobs / "rpm.reported").exists())
                owner, = jobs.glob("rpm.*.docker")
                self.assertEqual(owner.read_text(), "closed\n")
                self.assertEqual(len(list(unrelated.parent.iterdir())), 3)
                fail.unlink()
                (jobs / "rpm.log").unlink()
                result = run(action, **env)
                self.assertEqual(result.returncode, 0, result.stdout)
                self.assertFalse(owner.exists())
                self.assertEqual(sorted(unrelated.parent.iterdir()), [unrelated])

    def test_hosted_final_cleanup_polls_for_timed_out_create(self):
        for action, interrupt_finish in (("finish-jobs", False), ("cancel-jobs", False), ("cancel-jobs", True)):
            with self.subTest(action=action, interrupt_finish=interrupt_finish), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                stub, run, start, jobs = self.hosted_rpm_fixture(root, "sha256:" + "a" * 64 + "\n")
                unrelated = self.hosted_docker_daemon(root, stub)
                stub("bin/timeout", '''
                    [[ $1 == --foreground && $2 == --kill-after=1s && $3 == 30s && $4 == docker && $5 == create ]]
                    shift 3
                    exec /usr/bin/timeout --foreground --kill-after=1s .5s "$@"
                ''')
                # Leave cleanup to the final step. An invalid ID blocks cleanup
                # without waiting out the polling deadline in the build step.
                invalid = root / "invalid-ls"
                invalid.touch()
                env = {"ARCH": "x86_64", "SCENARIO": "late-create"}
                result = run("rpm", **env)
                self.assertEqual(result.returncode, 124, result.stdout)
                self.assertIn("Docker returned an invalid container ID", result.stdout)
                self.assertTrue((jobs / "rpm.reported").exists())
                creates = (root / "creates").read_text()
                (earlier, first_label), (late, late_label) = [line.split() for line in creates.splitlines()]
                pending = jobs / f"{late_label.split('=', 1)[1]}.pending"
                self.assertTrue(pending.exists(), result.stdout)
                self.assertEqual(sorted(p.name for p in unrelated.parent.iterdir()), sorted((unrelated.name, earlier)))
                invalid.unlink()
                lookups = root / "lookups"

                def wait_for_lookup(cleanup):
                    until = time.monotonic() + 4
                    while not (lookups.exists() and f"label={late_label}" in lookups.read_text().splitlines()):
                        if cleanup.poll() is not None:
                            self.fail(cleanup.communicate()[0])
                        self.assertLess(time.monotonic(), until, "Cleanup did not look up the timed-out create")
                        time.sleep(.02)

                if interrupt_finish:
                    with start("finish-jobs", **env) as finish:
                        try:
                            wait_for_lookup(finish)
                        finally:
                            finish.kill()
                            finish.communicate(timeout=5)
                    self.assertEqual(finish.returncode, -signal.SIGKILL)
                    lookups.unlink()
                filter_arg = f"label={late_label}"
                (root / "fail-ls-once").write_text(f"{filter_arg}\n")
                with start(action, **env) as cleanup:
                    try:
                        wait_for_lookup(cleanup)
                        self.assertEqual((root / "failed-lookup").read_text().strip(), filter_arg)
                        # Publish only after a lookup has scanned the daemon and missed the container.
                        (root / "late").write_text(f"{late_label}\n")
                        (root / "late").replace(unrelated.parent / late)
                        stdout, _ = cleanup.communicate(timeout=5)
                    finally:
                        if cleanup.poll() is None:
                            cleanup.kill()
                            cleanup.communicate()
                self.assertEqual(cleanup.returncode, 0, stdout)
                self.assertNotEqual(first_label, late_label)
                self.assertEqual(sorted(unrelated.parent.iterdir()), [unrelated])
                self.assertCountEqual((root / "removed").read_text().splitlines(), [earlier, late])
                self.assertEqual((root / "creates").read_text(), creates)
                self.assertFalse(pending.exists())
                self.assertEqual(list(jobs.glob("rpm.*.docker")), [])

    def test_hosted_create_lock_and_reconciliation_deadlines_preserve_ambiguous_ownership(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stub, _, _, jobs = self.hosted_rpm_fixture(root, "")
            unrelated = self.hosted_docker_daemon(root, stub)
            # Hold the lock as if create were stuck after sending the request.
            stub("rpm-fixture", '''
                exec 9>>"$HOSTED_DOCKER_OWNER.lock"
                flock -x 9
                nonce=$(printf 'a%.0s' {1..32})
                touch "${HOSTED_DOCKER_OWNER%.docker}.$nonce.pending"
                touch "${HOSTED_DOCKER_OWNER%/*}/cancelled"
                exec sleep 30
            ''')
            code = """
import runpy
import sys
runner = runpy.run_path(sys.argv[1])
runner['Jobs'].CREATE_LOCK_WAIT = .25
runner['Jobs'].CREATE_RECONCILE_WAIT = .75
raise SystemExit(runner['Jobs'](sys.argv[2], sys.argv[3]).run(sys.argv[4], ['rpm']))
"""
            command = [sys.executable, "-I", "-B", "-c", code, HOSTED.with_name("hosted-jobs.py"),
                       jobs, root / "rpm-fixture"]
            result = subprocess.run([*command, "supervise"], text=True, capture_output=True, timeout=4)
            self.assertEqual(result.returncode, 143, result.stderr)
            self.assertIn("timed out waiting for the Docker create lock", result.stderr)
            owner, = jobs.glob("rpm.*.docker")
            self.assertEqual(owner.read_text(), "open\n")
            pending, = jobs.glob("rpm.*.pending")
            # The final step must report unresolved ownership even if the worker was already reported.
            (jobs / "rpm.reported").touch()
            (jobs / "rpm.lock").touch()
            env = os.environ | {"PATH": f"{root / 'bin'}:/usr/bin:/bin", "FIXTURE": str(root)}
            for lookup_fails in (False, True):
                with self.subTest(lookup_fails=lookup_fails):
                    lookups = root / "lookups"
                    lookups.unlink(missing_ok=True)
                    if lookup_fails:
                        (root / "fail-ls").touch()
                    result = subprocess.run([*command, "cancel"], text=True, capture_output=True, timeout=4, env=env)
                    self.assertEqual(result.returncode, 1, result.stderr)
                    self.assertIn("did not become visible within 0.75s; kept pending ownership", result.stderr)
                    filters = lookups.read_text().splitlines()
                    self.assertGreaterEqual(len(filters), 2)
                    self.assertEqual(set(filters), {f"label=io.rex-ox.release-job={pending.stem}"})
                    self.assertTrue(pending.exists())
                    self.assertEqual(owner.read_text(), "closed\n")
                    self.assertEqual(sorted(unrelated.parent.iterdir()), [unrelated])

    def test_hosted_native_smoke_runs_the_prepared_image_without_building_or_pulling(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stub, _, _ = self.hosted_fixture(root)
            stub("bin/uname", 'echo x86_64\n')
            stub("bin/dpkg", 'echo amd64\n')
            stub("bin/readelf", '''
                echo '  Class: ELF64'
                echo '  Data: little endian'
                echo '  Type: EXEC (Executable file)'
                echo '  Machine: Advanced Micro Devices X86-64'
            ''')
            stub("fixture-rex", "exit 90\n")
            archive = root / "rex-ox-1.2.3-linux-x86_64.tar.gz"
            archive.touch()
            script = ROOT / "scripts/test-linux-package-runtime.sh"
            triple = "x86_64-unknown-linux-gnu"
            args = ["--rex", root / "fixture-rex", archive, "1.2.3", "abc0123", triple]
            env = os.environ | {"PATH": f"{root / 'bin'}:/usr/bin:/bin", "REX_OX_API_REVISION": "",
                                "SMOKE_API_REVISION": "31"}
            for engine, image in (("docker", f"sha256:{'a' * 64}"), ("podman", "b" * 64)):
                with self.subTest(engine=engine):
                    stub(f"bin/{engine}", f'[[ $1 == build && $2 == --quiet ]]\necho {image}\n')
                    engine_env = env | {"CONTAINER_ENGINE": engine}
                    prepared = subprocess.check_output([script, "--native", "--prepare", triple], text=True,
                                                       env=engine_env, timeout=10).strip()
                    self.assertEqual(prepared, image)
                    stub(f"bin/{engine}", '[[ $1 == run ]]\nprintf "%s\\n" "$@"\n')
                    result = subprocess.run([script, "--native", "--image", prepared, *args], env=engine_env,
                                            text=True, capture_output=True, timeout=10)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    flags = result.stdout.splitlines()
                    for flag in (image, "--pull=never", "--network=none"):
                        self.assertIn(flag, flags)
                    self.assertEqual("label=disable" in flags, engine == "podman")
            for opts in (["--native", "--image", "ubuntu:24.04", *args],
                         ["--native", "--image", "abcdef012345", *args],
                         ["--image", image, *args], ["--native", "--image", image, "--prepare", triple]):
                with self.subTest(opts=opts):
                    result = subprocess.run([script, *opts], env=env, text=True, capture_output=True, timeout=10)
                    self.assertEqual(result.returncode, 2, result.stdout + result.stderr)

    def test_debian_rehearsal_stages_evidence_before_uploading_it(self):
        job = re.split(r"(?m)^  [\w-]+:\n", PREVIEW.read_text().split("\n  debian-runtime:\n", 1)[1], maxsplit=1)[0]
        self.assertNotRegex(job, r"download-artifact|release-assets|\bcosign\b|id-token:")
        steps = re.split(r"(?m)^      - ", job)[1:]
        rehearsal = next(step for step in steps if "id: rehearsal" in step)
        commands = re.findall(r"scripts/([\w-]+\.(?:sh|py))", rehearsal)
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

            def run(dest):
                return subprocess.run([sys.executable, "-I", "-B", script, source, root / dest],
                                      capture_output=True, text=True, timeout=5)

            outside = root / "outside.txt"
            outside.write_bytes(sample)
            row = source / "ubuntu-fresh"
            (row / "extra-packages.txt").symlink_to(outside)
            result = run("out")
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
            self.assertNotEqual(run("out").returncode, 0)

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
                    self.assertNotEqual(run(case).returncode, 0)
                    self.assertFalse((root / case).exists())
                    target.unlink()
            proof("ubuntu-fresh/base-packages.txt")
            (row / "prompts").rename(root / "outside-prompts")
            (row / "prompts").symlink_to(root / "outside-prompts", target_is_directory=True)
            self.assertNotEqual(run("linked-dir").returncode, 0)
            self.assertFalse((root / "linked-dir").exists())

            (source / "qualification.json").unlink()
            os.mkfifo(row / "fifo")
            stage_failure = [sys.executable, "-I", "-B", script, "--failed", source]
            nested = subprocess.run([*stage_failure, source / "nested"], capture_output=True, text=True, timeout=5)
            self.assertNotEqual(nested.returncode, 0)
            self.assertFalse((source / "nested").exists())
            result = subprocess.run([*stage_failure, root / "failure"], capture_output=True, text=True, timeout=5)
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

    def test_local_and_ci_use_the_same_checks(self):
        checks = CI.read_text().split("\n  dependencies:\n", 1)[0]
        foreground = re.findall(r'^        run: scripts/check\.sh (\S+)(?: "\$CHECK_SCOPE")?$', checks, re.M)
        background = re.findall(r"^ +(?:run: )?scripts/ci\.sh start (\S+) scripts/check\.sh \1$", checks, re.M)
        self.assertCountEqual(foreground + background, [
            "lab-tests", "vendored", "scope-inputs", "fmt", "build-cache-test", "ci-script-test", "release-script-test",
            "native-cache-test", "signed-install", "release-generations", "linux-notices", "clippy", "atlas", "test",
        ])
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

    def test_ci_scope_gates_steps_not_the_required_check(self):
        checks = CI.read_text().split("\n  dependencies:\n", 1)[0]
        steps = dict(re.findall(r"^      - name: (.+)\n((?:        .+\n)*)", checks, re.M))
        for name in ("Start lab unit tests", "lab unit tests"):
            self.assertIn("if: steps.scope.outputs.scope == 'lab' || steps.scope.outputs.scope == 'full'", steps[name])
        for name in ("Start offline script tests", "Start native cache test", "Start release script tests",
                     "vendored GPUI is the one built", "terminal benchmark hooks and atlas lifetime"):
            self.assertIn("if: steps.scope.outputs.scope == 'full'", steps[name])
        for name in ("start setup in the background", "Restore target/", "Rust toolchain",
                     "Check scope inputs", "Install nextest", "fmt", "clippy", "test"):
            self.assertIn("if: steps.scope.outputs.code != 'false'", steps[name])
        for name in ("fmt", "clippy", "test"):
            self.assertIn("CHECK_SCOPE: ${{ steps.scope.outputs.scope }}", steps[name])
            self.assertIn(f'run: scripts/check.sh {name} "$CHECK_SCOPE"', steps[name])

    def run_local_checks(self, fail="", args=()):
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
exit 0
''')
            python.chmod(0o755)
            bash = mock_bin / "bash"
            bash.write_text('''#!/bin/sh
case "$1" in scripts/test-linux-runtime-inputs.sh|scripts/test-linux-deb-qualification.sh) exit 0 ;; esac
exec /bin/bash "$@"
''')
            bash.chmod(0o755)
            cargo = mock_bin / "cargo"
            cargo.write_text('''#!/bin/sh
if [ "$2" = --version ]; then exit 0; fi
printf '%s:%s:%s\\n' "$1" "$CARGO_TARGET_DIR" "$CARGO_BUILD_BUILD_DIR" >>"$CARGO_LOG"
if [ "$1" = "$FAIL_CARGO" ]; then exit 23; fi
''')
            cargo.chmod(0o755)
            log = root / "cargo.log"
            env = os.environ | {
                "PATH": f"{mock_bin}:{os.environ['PATH']}", "CARGO_LOG": str(log), "FAIL_CARGO": fail,
                "CARGO_TARGET_DIR": "fixture-target", "CARGO_BUILD_BUILD_DIR": "fixture-build", "REAL_PYTHON": sys.executable,
            }
            result = subprocess.run([str(ROOT / "scripts/check.sh"), *args], cwd=root, env=env, text=True,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=15)
            return result, log.read_text().splitlines() if log.exists() else []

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

    def test_release_script_tests_start_after_packages_and_are_all_waited_for(self):
        text = CI.read_text()
        start = text.split("- name: Start release script tests\n", 1)[1].split("\n\n", 1)[0]
        wait = text.split("- name: Wait for release script tests\n", 1)[1].split("\n\n", 1)[0]
        self.assertLess(text.index("scripts/ci.sh wait packages"), text.index(start))
        self.assertLess(text.index(start), text.index("      - name: clippy\n"))
        self.assertLess(text.index("      - name: test\n"), text.index(wait))
        self.assertLess(text.index(wait), text.index("      - name: Save target/\n"))
        self.assertIn("id: start-release-tests", start)
        self.assertIn("if: steps.scope.outputs.scope == 'full'", start)
        self.assertIn("if: ${{ !cancelled() && steps.start-release-tests.outcome == 'success' }}", wait)
        names = ("signed-install", "release-generations", "linux-notices")
        for name in names:
            self.assertIn(f"scripts/ci.sh start {name} scripts/check.sh {name}", start)
        self.assertIn("run: scripts/ci.sh wait " + " ".join(names), wait)

    def test_required_checks_run_portable_release_proofs_at_full_scope(self):
        text = CI.read_text()
        checks = text.split("\n  dependencies:\n", 1)[0]
        job, _ = checks.split("    steps:\n", 1)
        step = checks.split("- name: Test release proofs without network access\n", 1)[1].split("\n\n", 1)[0]
        self.assertEqual(re.findall(r"(?m)^        if: (.+)$", step), ["steps.scope.outputs.scope == 'full'"])
        self.assertNotRegex(job + step, r"continue-on-error:")
        self.assertNotRegex(step, r"runner\.environment|secrets\.|GH_TOKEN|GITHUB_TOKEN")
        self.assertIn('scratch=$(mktemp -d -- "$RUNNER_TEMP/release-proof.XXXXXXXX")', step)
        self.assertIn('trap \'rm -rf -- "$scratch"\' EXIT', step)
        self.assertIn("if ! command -v bwrap >/dev/null || ! /usr/bin/python3 -I -B -c 'from cryptography import x509'; then",
                      step)
        self.assertIn("sudo apt-get install -y --no-install-recommends bubblewrap python3-cryptography", step)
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
        text = CI.read_text().split("\n  dependencies:\n", 1)[0]
        start = "scripts/ci.sh start native-cache-test scripts/check.sh native-cache-test"
        self.assertEqual(text.count(start), 1)
        self.assertLess(text.index("scripts/ci.sh wait rust"), text.index(start))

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
                env = os.environ | {"GITHUB_REPOSITORY": "zzwong/rex-ox", "GITHUB_EVENT_NAME": "workflow_dispatch",
                                    "GITHUB_REF": ref, "GITHUB_REF_TYPE": "tag", "REF_PROTECTED": "true",
                                    "INPUT_SHA": sha, "PACKAGE_SHA": sha, "MODE": mode}
                for approval in ("", f"{ref}@{'b' * 40}", f"{ref}@{sha}"):
                    cleared = approval == f"{ref}@{sha}"
                    env["CLEARED_SOURCE"] = approval
                    for gate, allowed in ((script, cleared or mode == "rehearse"), (upload_gate, cleared)):
                        result = subprocess.run(["bash", "-eo", "pipefail", "-c", gate], env=env,
                                                text=True, capture_output=True)
                        self.assertEqual(result.returncode == 0, allowed, result.stderr)

    def test_upload_uses_only_explicit_receipt_paths_after_checks_and_clearance(self):
        action = BUILD.read_text()
        self.assertEqual(action.count("cache: false"), 1)
        self.assertNotIn("setup-rust-toolchain@", action)
        steps = [action.index(step) for step in (
            "Build the Debian upgrade baseline", "Build and smoke-test the native tarball",
            "Wrap the Debian package", "Check the packaged legal files", "Record the qualified files",
            "Require redistribution and privacy clearance", "uses: actions/upload-artifact@",
        )]
        self.assertEqual(steps, sorted(steps))
        _, _, deb, notices, _, clearance, upload = steps
        self.assertIn("if: inputs.arch == 'x86_64'", action[deb:notices])
        self.assertIn("bash scripts/release/build-hosted.sh deb", action[deb:notices])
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
        self.assertIn("name: linux-x86_64-debian-failure-attempt-", upload)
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
            env = os.environ | {"RUNNER_TEMP": temp, "GITHUB_OUTPUT": str(output),
                                "GITHUB_REF": ref, "PACKAGE_SHA": sha}
            for approval in ("", f"{ref}@{sha.upper()}", f"{ref}@{sha}"):
                with self.subTest(approval=approval):
                    subprocess.run(["bash", "-eo", "pipefail", "-c", script], cwd=ROOT, check=True,
                                   env=env | {"CLEARED_SOURCE": approval})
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
                "PATH": f"{temp}:{os.environ['PATH']}", "SOURCE_SHA": sha, "GITHUB_RUN_ID": "231", "GH_TOKEN": "fixture",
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
                    result = subprocess.run(["bash", "-eo", "pipefail", "-c", script],
                                            env=os.environ | base | update, text=True, capture_output=True)
                    self.assertEqual(result.returncode == 0, not update, result.stderr)

    def test_candidate_uploads_only_the_prepared_manifests_and_binds_their_digests(self):
        _, jobs = self.candidate_jobs()
        action = VERIFY.read_text()
        before, upload = action.split("- name: Upload the three unsigned manifests", 1)
        upload = upload.split("\n    - ", 1)[0]
        self.assertIn('"$RUNNER_TEMP/candidate-manifests"', before)
        self.assertNotRegex(upload, r"\bif:|overwrite:")
        self.assertEqual(action.count("uses: actions/upload-artifact@"), 1)
        self.assertIn("path: ${{ steps.manifests.outputs.files }}", upload)
        self.assertIn("compression-level: 0", upload)
        self.assertIn("if-no-files-found: error", upload)
        self.assertIn("name: linux-manifests-${{ inputs.sha }}-attempt-${{ github.run_attempt }}", upload)
        for key in ("artifact-id", "artifact-digest", "x86-manifest-sha", "arm-manifest-sha", "deb-manifest-sha"):
            step = "upload" if key.startswith("artifact-") else "manifests"
            self.assertIn(f"value: ${{{{ steps.{step}.outputs.{key} }}}}", before)
            self.assertIn(f"{key}: ${{{{ steps.verify.outputs.{key} }}}}", jobs["candidate"])

    def test_signing_admits_only_the_enabled_protected_tag_and_current_candidate(self):
        _, jobs = self.candidate_jobs()
        job = jobs["sign"]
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
            ("MANIFEST_DIGEST", candidate + "artifact-digest"), ("X86_MANIFEST_SHA", candidate + "x86-manifest-sha"),
            ("ARM_MANIFEST_SHA", candidate + "arm-manifest-sha"), ("DEB_MANIFEST_SHA", candidate + "deb-manifest-sha"),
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
                ("upload", ("artifact-id", "artifact-digest")), ("verify", ("x86-proof-sha", "arm-proof-sha", "deb-proof-sha")),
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
        for label in ("X86", "ARM", "DEB"):
            self.assertEqual(sources[f"{label}_MANIFEST_SHA"], f"needs.candidate.outputs.{label.lower()}-manifest-sha")
            self.assertEqual(sources[f"{label}_PROOF_SHA"], f"needs.sign.outputs.{label.lower()}-proof-sha")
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
        for path in (CI, PREVIEW, PACKAGE, DISPATCH, BUILD, VERIFY, RESTORE):
            with self.subTest(file=path.name):
                text = path.read_text()
                for uses in re.findall(r"(?m)^ +(?:- )?uses: (\S+)", text):
                    if not uses.startswith("./"):
                        self.assertRegex(uses, r"^[^@]+@[0-9a-f]{40}$")
                self.assertEqual(text.count("uses: actions/checkout@"), text.count("persist-credentials: false"))


if __name__ == "__main__":
    unittest.main()
