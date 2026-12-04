import json
import shutil
import signal
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

LAB = Path(__file__).resolve().parent
HARDWARE = LAB / "hardware"
TARGET = "tester@fixture.invalid"

sys.path.insert(0, str(HARDWARE))

from paths import DEFAULT_SCRATCH, require_socket_room  # noqa: E402

# stage.sh names each bundle rex-ox-kit- followed by twelve random characters.
BUNDLE_DIRECTORY = "rex-ox-kit-" + "X" * 12
# The budget paths.require_socket_room enforces for the kit's login socket.
SOCKET_LIMIT = 107
# tempfile.mkdtemp names its directory tmp followed by eight random characters.
MKDTEMP_DIRECTORY = "tmp" + "X" * 8


def short_root(bases=None):
    """Create the fixture's root where the staged kit's longest socket path still fits.

    stage.sh measures that path from TMPDIR, and a per-task scratch directory is usually too
    deep, so TMPDIR is used only when it leaves room.
    """
    for base in dict.fromkeys(bases or (os.environ.get("TMPDIR") or "/var/tmp", "/var/tmp")):
        base = Path(base).resolve()
        # The kit refuses /tmp because it is RAM shared with everything else.
        if base == Path("/tmp") or Path("/tmp") in base.parents:
            continue
        try:
            require_socket_room(base / MKDTEMP_DIRECTORY / "rex-hw" / BUNDLE_DIRECTORY / DEFAULT_SCRATCH)
        except ValueError:
            continue
        try:
            return Path(tempfile.mkdtemp(dir=base))
        except OSError:
            continue
    raise unittest.SkipTest(
        f"No temporary directory leaves room for the kit's {SOCKET_LIMIT}-byte socket path; "
        "set TMPDIR to a shorter directory such as /var/tmp")


class HardwareStageTests(unittest.TestCase):
    @staticmethod
    def remove_tree(root):
        for path, dirs, _ in os.walk(root):
            for d in dirs:
                try:
                    os.chmod(os.path.join(path, d), 0o700)
                except OSError:
                    pass
        shutil.rmtree(root, ignore_errors=True)

    def stage(self, *args, ssh_status=0, noisy=False, interrupted=False, fixture="dedicated",
              symlink_share=False, collision=False, clients=True, long_tmpdir=False, share_mode=None,
              local_mode=None, root_mode=None, broken_find=False, share_foreign=False):
        root = short_root()
        self.addCleanup(self.remove_tree, root)
        release = root / "target/release"
        release.mkdir(parents=True)
        if clients:
            for name in ("rex-gui", "rex-tui"):
                path = release / name
                path.write_bytes(name.encode())
                path.chmod(0o700)
        tmp = root / ("é" * 24) if long_tmpdir else root
        tmp.mkdir(exist_ok=True)
        remote = root / "remote"
        sftp_start = root / "sftp"
        (sftp_start / ".local/share").mkdir(parents=True)
        (remote / ".local/bin").mkdir(parents=True)
        installed = remote / ".local/bin/rex"
        fake_rex = '#!/bin/sh\nprintf \'["rex"]\\n\' >> "$CALLS"\nexit 99\n'
        installed.write_text(fake_rex)
        installed.chmod(0o700)
        if symlink_share:
            (remote / ".local/share").symlink_to(release, target_is_directory=True)
        else:
            (remote / ".local/share").mkdir()
            if share_mode is not None:
                (remote / ".local/share").chmod(share_mode)
        if local_mode is not None:
            (remote / ".local").chmod(local_mode)
        if root_mode is not None:
            remote.chmod(root_mode)
        rex = remote / "fixture's rex"
        if fixture == "dedicated":
            rex.write_text(fake_rex)
            rex.chmod(0o700)
        elif fixture == "installed":
            rex.symlink_to(installed)
        stubs = root / "stubs"
        stubs.mkdir()
        dispatcher = stubs / "dispatch"
        dispatcher.write_text(f"#!{sys.executable}\n" + r'''
import json, os, shutil, subprocess, sys
from pathlib import Path

name = Path(sys.argv[0]).name
args = sys.argv[1:]
if name == "cc":
    sys.exit(1)
if name == "timeout":
    if args[1] in {"ssh", "scp"}:
        os.execvp(args[1], args[1:])
with open(os.environ["CALLS"], "a") as log:
    print(json.dumps([name, *args]), file=log)
if name == "ssh":
    if status := int(os.environ["SSH_STATUS"]):
        sys.exit(status)
    # Stream like ssh does: forward the two header lines, wait for the receiver's first reply
    # line, and only then pass on the rest of the sender's input. Anything the sender writes
    # after a refusal (or before a reply) is counted in SENT.
    stdin = sys.stdin.buffer
    header = stdin.readline() + stdin.readline()
    kit = header.split(b"\n")[1].decode()
    other = Path(os.environ["SFTP_START"])
    (other / kit).mkdir()
    if os.environ["COLLISION"] == "1":
        existing = Path(os.environ["REMOTE"]) / ".local/share" / kit
        existing.mkdir()
        (existing / "prior").write_text("leave this alone")
    interrupted = os.environ["INTERRUPTED"] == "1"
    home = os.environ["REMOTE"]
    child = subprocess.Popen(["sh", "-c", args[-1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             env=os.environ | {"HOME": home, "CDPATH": str(other)}, cwd=home)
    child.stdin.write(header)
    child.stdin.flush()
    first = child.stdout.readline()
    sys.stdout.buffer.write(first)
    sys.stdout.flush()
    if first.strip() == b"ready":
        rest = stdin.read()
        child.stdin.write(rest[:2048] if interrupted else rest)
    else:
        leaked = len(stdin.read())
        with open(os.environ["SENT"], "w") as sent:
            sent.write(str(leaked))
    try:
        child.stdin.close()
    except BrokenPipeError:
        pass
    sys.stdout.buffer.write(child.stdout.read())
    result = child.wait()
    if os.environ["NOISY"] == "1":
        print("extra output")
    sys.exit(124 if interrupted else result)
if name == "scp":
    source = Path(args[-2])
    destination = Path(os.environ["SFTP_START"]) / args[-1].split(":", 1)[1]
    shutil.copytree(source, destination / source.name)
    sys.exit(0)
sys.exit(97)
''')
        dispatcher.chmod(0o700)
        for name in ("ssh", "scp", "timeout", "cc", "rex", "cargo", "curl", "wget", "getent"):
            (stubs / name).symlink_to(dispatcher)
        if broken_find:
            (stubs / "find").write_text("#!/bin/sh\necho 'find: unknown predicate' >&2\nexit 1\n")
            (stubs / "find").chmod(0o700)
        if share_foreign:
            # An owner other than the user and root: the stub reports that the path fails -user.
            (stubs / "find").write_text(
                '#!/bin/sh\ncase "$*" in *"! -user 0"*) echo "$1";; *) exec /usr/bin/find "$@";; esac\n')
            (stubs / "find").chmod(0o700)
        log = root / "calls"
        # Own session so a timeout can kill the stub ssh, receiver and tars along with stage.sh.
        proc = subprocess.Popen([str(HARDWARE / "stage.sh"), *(str(rex) if a is None else a for a in args)],
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                start_new_session=True,
                                env=os.environ | {"HOME": str(root), "TMPDIR": str(tmp), "CALLS": str(log),
                                                  "PATH": f"{stubs}:{os.environ['PATH']}", "REMOTE": str(remote),
                                                  "SFTP_START": str(sftp_start), "SENT": str(root / "sent"),
                                                  "SSH_STATUS": str(ssh_status), "NOISY": str(int(noisy)),
                                                  "INTERRUPTED": str(int(interrupted)), "COLLISION": str(int(collision)),
                                                  "CARGO_TARGET_DIR": str(release.parent)})
        try:
            out, err = proc.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.communicate()
            raise
        finally:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        result = subprocess.CompletedProcess(proc.args, proc.returncode, out, err)
        calls = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
        self.sent_after_refusal = int((root / "sent").read_text()) if (root / "sent").exists() else None
        return result, calls, list((tmp / "rex-hw").glob("rex-ox-kit-*"))

    def test_default_stages_without_contacting_any_target(self):
        for args in ((), ("--local-only",)):
            with self.subTest(args=args):
                result, calls, kits = self.stage(*args)
                self.assertEqual(calls, [], "local staging attempted a network probe or dependency build")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("Nothing copied", result.stdout)
                self.assertEqual(len(kits), 1)
                kit = kits[0]
                self.assertEqual(stat.S_IMODE(kit.stat().st_mode), 0o700)
                self.assertEqual(set(p.name for p in (kit / "bin").iterdir()), {"rex-gui", "rex-tui"})
                self.assertFalse((kit / "servers").exists())
                subprocess.run(["sha256sum", "--status", "-c", "SHA256SUMS"], cwd=kit, check=True)

    def test_incomplete_or_invalid_copy_arguments_never_contact_any_target(self):
        for args in (("--copy-to",), ("--copy-to", TARGET), ("--remote-rex", "/fixture"),
                     ("--copy-to", "-oProxyCommand=false", "--remote-rex", "/fixture"),
                     ("--copy-to", TARGET, "--remote-rex", "relative"),
                     ("--copy-to", TARGET, "--remote-rex", "/one\n/two"), ("--local-only", TARGET)):
            with self.subTest(args=args):
                result, calls, kits = self.stage(*args)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("Usage:", result.stderr)
                self.assertEqual((calls, kits), ([], []))

    def test_missing_release_clients_never_contact_any_target(self):
        result, calls, kits = self.stage("--copy-to", TARGET, "--remote-rex", None, clients=False)
        self.assertEqual(result.returncode, 1)
        self.assertIn("Build rex-gui and rex-tui in release mode", result.stderr)
        self.assertEqual((calls, kits), ([], []))

    def test_explicit_copy_uses_checked_home_even_if_sftp_starts_elsewhere(self):
        result, calls, kits = self.stage("--copy-to", TARGET, "--remote-rex", None)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([call[0] for call in calls], ["ssh"])
        self.assertEqual(calls[0][-2], TARGET)
        for option in ("StrictHostKeyChecking=yes", "BatchMode=yes", "ForwardAgent=no"):
            self.assertIn(option, calls[0])
        self.assertIn(f"Kit copied to ~/.local/share/{kits[0].name}", result.stdout)
        root = kits[0].parent.parent
        destination = root / "remote/.local/share" / kits[0].name
        self.assertEqual(stat.S_IMODE(destination.stat().st_mode), 0o700)
        self.assertEqual((destination / "SHA256SUMS").read_bytes(), (kits[0] / "SHA256SUMS").read_bytes())
        subprocess.run(["sha256sum", "--status", "-c", "SHA256SUMS"], cwd=destination, check=True)
        self.assertFalse(list((root / "sftp/.local/share").iterdir()))
        self.assertFalse(list((root / "sftp" / kits[0].name).iterdir()))

    def test_unavailable_target_does_not_fall_back_or_copy(self):
        for status in (124, 255):
            with self.subTest(status=status):
                result, calls, kits = self.stage("--copy-to", TARGET, "--remote-rex", None, ssh_status=status)
                self.assertEqual(result.returncode, 1)
                self.assertIn("Check the SSH target and its known host key", result.stderr)
                self.assertEqual([call[0] for call in calls], ["ssh"])
                self.assertEqual(len(kits), 1)
                self.assertFalse(list((kits[0].parent.parent / "remote/.local/share").iterdir()))

    def test_missing_or_installed_fixture_refuses_copy(self):
        for fixture in ("missing", "installed"):
            with self.subTest(fixture=fixture):
                result, calls, _ = self.stage("--copy-to", TARGET, "--remote-rex", None, fixture=fixture)
                self.assertEqual(result.returncode, 1)
                self.assertIn("No dedicated lab server", result.stderr)
                self.assertEqual([call[0] for call in calls], ["ssh"])
                self.assertEqual(self.sent_after_refusal, 0, "the kit was streamed before the fixture check answered")

    def test_symlinked_destination_refuses_copy(self):
        result, calls, _ = self.stage("--copy-to", TARGET, "--remote-rex", None, symlink_share=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("No fresh kit directory", result.stderr)
        self.assertEqual([call[0] for call in calls], ["ssh"])
        self.assertEqual(self.sent_after_refusal, 0)

    def test_group_or_other_writable_destination_parent_refuses_copy(self):
        for mode in (0o770, 0o707, 0o777):
            with self.subTest(mode=oct(mode)):
                result, calls, kits = self.stage("--copy-to", TARGET, "--remote-rex", None, share_mode=mode)
                self.assertEqual(result.returncode, 1)
                self.assertIn("writable by other users", result.stderr)
                self.assertEqual([call[0] for call in calls], ["ssh"])
                self.assertEqual(self.sent_after_refusal, 0)
                self.assertEqual(list((kits[0].parent.parent / "remote/.local/share").iterdir()), [])

    def test_writable_ancestor_above_the_destination_parent_refuses_copy(self):
        for fault in ({"local_mode": 0o777}, {"root_mode": 0o770}):
            with self.subTest(fault=fault):
                result, calls, _ = self.stage("--copy-to", TARGET, "--remote-rex", None, **fault)
                self.assertEqual(result.returncode, 1)
                self.assertIn("writable by other users", result.stderr)
                self.assertEqual(self.sent_after_refusal, 0)

    def test_destination_owned_by_another_user_refuses_copy_with_its_own_message(self):
        result, _, _ = self.stage("--copy-to", TARGET, "--remote-rex", None, share_foreign=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("owned by a user other than you or root", result.stderr)
        self.assertEqual(self.sent_after_refusal, 0)

    def test_destination_find_that_errors_refuses_copy(self):
        result, _, _ = self.stage("--copy-to", TARGET, "--remote-rex", None, broken_find=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("could not check", result.stderr)
        self.assertEqual(self.sent_after_refusal, 0)

    def test_sticky_shared_destination_parent_is_accepted(self):
        result, _, _ = self.stage("--copy-to", TARGET, "--remote-rex", None, share_mode=0o1777)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_existing_destination_is_never_merged_with_or_removed(self):
        result, calls, kits = self.stage("--copy-to", TARGET, "--remote-rex", None, collision=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("No fresh kit directory", result.stderr)
        self.assertEqual([call[0] for call in calls], ["ssh"])
        self.assertEqual(self.sent_after_refusal, 0)
        destination = kits[0].parent.parent / "remote/.local/share" / kits[0].name
        self.assertEqual([entry.name for entry in destination.iterdir()], ["prior"])
        self.assertEqual((destination / "prior").read_text(), "leave this alone")

    def test_unconfirmed_copy_names_the_partial_kit_without_retrying_or_deleting(self):
        for fault in ({"interrupted": True}, {"noisy": True}):
            with self.subTest(fault=fault):
                result, calls, kits = self.stage("--copy-to", TARGET, "--remote-rex", None, **fault)
                self.assertEqual(result.returncode, 1)
                self.assertNotIn("Kit copied", result.stdout)
                self.assertIn("Copy not confirmed", result.stderr)
                self.assertIn(f"Check for a partial {kits[0].name}", result.stderr)
                self.assertEqual([call[0] for call in calls], ["ssh"])
                destination = kits[0].parent.parent / "remote/.local/share" / kits[0].name
                self.assertTrue(destination.is_dir())

    def test_staging_reports_an_overlong_tmpdir_before_copying(self):
        result, calls, kits = self.stage("--copy-to", TARGET, "--remote-rex", None, long_tmpdir=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("Set TMPDIR to a shorter directory", result.stderr)
        self.assertEqual((calls, kits), ([], []))

    def test_runner_rejects_scratch_that_fits_the_main_socket_but_not_login(self):
        result, _, kits = self.stage()
        self.assertEqual(result.returncode, 0, result.stderr)
        kit = kits[0].resolve()
        suffix = "/q-00000000/rex-lab/hw/rex-run/server.sock"
        scratch = kit / ("s" * (104 - len(os.fsencode(kit)) - 1 - len(suffix)))
        self.assertEqual(len(os.fsencode(str(scratch) + suffix)), 104)
        self.assertEqual(len(os.fsencode(str(scratch) + suffix.replace("server.sock", "login-server.sock"))), 110)
        run = subprocess.run([kit / "run.sh", "--dry-run", "--rex", str(kit / "unused"), "--scratch", str(scratch)],
                             capture_output=True, text=True, timeout=10)
        self.assertEqual(run.returncode, 1)
        self.assertIn("Move the kit to a shorter path or use a shorter --scratch path", run.stderr)
        self.assertFalse(scratch.exists())

    def test_kit_requires_an_explicit_server(self):
        result = subprocess.run([str(HARDWARE / "run.sh"), "--dry-run"], capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 2)
        self.assertIn("required: --rex", result.stderr)

    def test_long_tmpdir_still_stages_within_the_socket_limit(self):
        # Contributors run the suite from per-task scratch directories whose names are longer
        # than the kit's socket budget, so the fixture cannot nest its root under TMPDIR.
        scratch = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/var/tmp"))) / ("é" * 24)
        scratch.mkdir()
        with patch.dict(os.environ, {"TMPDIR": str(scratch)}):
            result, calls, kits = self.stage()
            left = list(scratch.iterdir())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, [])
        self.assertEqual(len(kits), 1)
        socket = kits[0] / "scratch/q-00000000/rex-lab/hw/rex-run/login-server.sock"
        self.assertLessEqual(len(os.fsencode(socket)), SOCKET_LIMIT)
        self.assertEqual(left, [], "the fixture left files under TMPDIR")

    def test_no_short_enough_location_skips_with_the_socket_limit(self):
        too_long = str(Path("/var/tmp") / ("long" * 20))
        with self.assertRaises(unittest.SkipTest) as skipped:
            short_root([too_long])
        self.assertIn("107-byte socket path", str(skipped.exception))
        self.assertIn("set TMPDIR to a shorter directory", str(skipped.exception))
