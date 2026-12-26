#!/usr/bin/env python3
"""Run the public installer from stdin with offline release fixtures."""

from contextlib import suppress
import fcntl
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import sys
import tarfile
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parent
REPO = "https://github.com/zzwong/rex-ox"
LEGACY_TAG, TAG, NEW_TAG, RC_TAG = "v1.1.0", "v9.0.1", "v9.0.2", "v9.0.2-rc.1"
LEGACY_STORE, MARKER = ".rex-ox-releases-v1", ".rex-ox-install-v1.json"
APP = "io.github.zzwong.RexOx"
DESKTOP = f"share/applications/{APP}.desktop"
PAYLOAD = (
    "bin/rex-gui", "bin/rex-tui", DESKTOP,
    "share/doc/rex-ox/THIRD-PARTY-NOTICES.txt", "share/licenses/rex-ox/LICENSE",
    *(f"share/icons/hicolor/{n}x{n}/apps/{APP}.png" for n in (16, 24, 32, 48, 64, 128, 256, 512)),
)
MOCK = '''\
import json
import os
from pathlib import Path
import sys

import signal

name = Path(sys.argv[0]).name
args = sys.argv[1:]

def run_tool(*args):
    import subprocess
    subprocess.run(list(args), check=True)

def log(*fields):
    with open(os.environ["EVENTS"], "a") as stream:
        print(json.dumps([name, *fields]), file=stream)

def interrupt_installer(sig):
    # Once the installer is gone, getppid() names the session's subreaper,
    # often the user's systemd manager, which ends the whole login session on
    # SIGTERM. Only the installer's environment names this test's event log.
    parent = os.getppid()
    try:
        pidfd = os.pidfd_open(parent)
    except ProcessLookupError:
        sys.exit("The installer exited before the interruption")
    try:
        environ = Path(f"/proc/{parent}/environ").read_bytes().split(b"\\0")
        if os.fsencode("EVENTS=" + os.environ["EVENTS"]) not in environ:
            sys.exit("The parent is not the installer under test")
        # The pidfd fails if the checked PID was reused after the read.
        signal.pidfd_send_signal(pidfd, sig)
    finally:
        os.close(pidfd)

if name == "curl":
    url = args[-1]
    log(url)
    assert args[0] == "-q" and not {"-L", "--location", "--location-trusted"}.intersection(args)
    status, value = json.loads(Path(os.environ["ROUTES"]).read_text()).get(url, [404, ""])
    if status == 23:
        sys.exit(23)
    if status == 200:
        Path(args[args.index("--output") + 1]).write_bytes(Path(value).read_bytes())
        if url.endswith(".tar.gz") and os.environ["LATE_COLLISION"] == "download":
            collision = Path(os.environ["REX_OX_BIN"]) / "rex-gui"
            collision.parent.mkdir(parents=True)
            collision.write_text("Do not replace this file.\\n")
        value = ""
    print(f"{status} {value}", end="")
elif name == "cosign" and args == ["version"]:
    print(f"GitVersion:    {os.environ['COSIGN_VERSION']}", file=sys.stderr)
elif name == "cosign":
    log(args, *(Path(path).read_bytes().decode() for path in (args[2], args[4], args[-1])))
    sys.exit(int(os.environ["COSIGN_STATUS"]))
elif name == "ln":
    if os.environ["LATE_COLLISION"] == "link" and args[-1].endswith("/rex-gui"):
        Path(args[-1]).write_text("Do not replace this file.\\n")
    os.execv(os.environ["LN"], [name, *args])
elif name == "mv":
    current = Path(os.environ["CURRENT"])
    if args == ["--no-copy", "--version"]:
        if os.environ["LATE_COLLISION"] == "during-store-remove":
            sys.exit("Synthetic older mv without --no-copy")
        if os.environ["LATE_COLLISION"] == "store-rename":
            sys.exit(0)
    if os.environ["LATE_COLLISION"] == "store-rename" and args[-2] == str(current.parent):
        log(args)
        sys.exit("Synthetic store rename refusal")
    # Coreutils 9.4 and 9.10 report different statuses for the same skipped move.
    if args[:2] == ["-Tn", "--"] and Path(args[-1]).name.startswith("rolled-back-") and Path(args[-1]).exists():
        if os.environ["LATE_COLLISION"] == "skip-error":
            sys.exit("Synthetic mv: not replacing marker")
        if os.environ["LATE_COLLISION"] == "skip-success":
            sys.exit(0)
    if args[-1] == str(current):
        log(args, os.readlink(current) if current.is_symlink() else None)
        if os.environ["LATE_COLLISION"] == "switch":
            sys.exit("Synthetic selector rename failure")
        if os.environ["LATE_COLLISION"] == "lost-switch-result":
            run_tool(os.environ["MV"], *args)
            sys.exit("Synthetic lost rename result")
    interrupt = {"after-switch": str(current),
                 "after-retarget": str(Path(os.environ.get("REX_OX_BIN", "")) / "rex-gui")}
    if args[-1] == interrupt.get(os.environ["LATE_COLLISION"]):
        run_tool(os.environ["MV"], *args)
        interrupt_installer(signal.SIGTERM)
        sys.exit(0)
    os.execv(os.environ["MV"], [name, *args])
elif name == "stat":
    if args[:3] == ["-f", "-c", "%a %S"] and os.environ["LATE_COLLISION"] == "low-space":
        print("100000 4096")
        sys.exit(0)
    if os.environ["DEVICE"] and args[0] == "-c":
        args[1] = args[1].replace("%d", os.environ["DEVICE"])
    os.execv(os.environ["STAT"], [name, *args])
elif name == "find":
    if args[-2] == "-printf":
        device = os.environ["FIND_DEVICE"] or os.environ["DEVICE"]
        if device:
            args[-1] = args[-1].replace("%D", device)
        if args[1] == str(Path(os.environ["CURRENT"]).parent) and "%i" in args[-1]:
            if os.environ["LATE_COLLISION"] == "during-stage-record":
                sys.stdout.write("Synthetic partial record")
                sys.exit("Synthetic stage record write failure")
            if os.environ["LATE_COLLISION"] == "new-file-after-stage-scan":
                run_tool(os.environ["FIND"], *args)
                (Path(args[1]) / "late-notes.txt").write_text("Keep these notes.", encoding="utf-8")
                sys.exit(0)
    os.execv(os.environ["FIND"], [name, *args])
elif name == "tar":
    if os.environ["LATE_COLLISION"] == "after-extract" and args[0] == "-xzf":
        run_tool(os.environ["TAR"], *args)
        interrupt_installer(signal.SIGKILL)
        sys.exit(0)
    os.execv(os.environ["TAR"], [name, *args])
elif name == "rm":
    if os.environ["LATE_COLLISION"] == "new-file-during-link-removal" and args == [
        "-f", "--", str(Path(os.environ["REX_OX_BIN"]) / "rex-gui")
    ]:
        (Path(os.environ["CURRENT"]).parent / "late-notes.txt").write_text("Keep these notes.")
    if os.environ["LATE_COLLISION"] == "store-rename" and args[:2] != ["-f", "--"]:
        log(args)
        sys.exit("Synthetic refusal to start recursive deletion")
    if os.environ["LATE_COLLISION"] == "after-first-marker" and args[-2].endswith("/.rex-ox-install-v1.json"):
        run_tool(os.environ["RM"], *args[:-1])
        interrupt_installer(signal.SIGTERM)
        sys.exit(0)
    if os.environ["LATE_COLLISION"] == "during-store-remove" and "--one-file-system" in args:
        store = Path(args[-1])
        if store.parent.name.startswith(".rex-ox-stage.uninstall."):
            (store / "bin-root").unlink()
            for receipt in store.glob("release.*/.payload.sha256"):
                receipt.unlink()
            sys.exit("Synthetic partial store removal")
    if args[-1] == os.environ["REFUSE_REMOVE"]:
        sys.exit("Synthetic prune failure")
    os.execv(os.environ["RM"], [name, *args])
elif name == "sudo":
    assert args[0] in ("apt", "dnf")
    log(args)
    os.execv(Path(sys.argv[0]).with_name(args[0]), args)
elif name in ("dpkg-query", "rpm"):
    installed = Path(os.environ["NATIVE_BIN"]) / "version"
    if not installed.is_file():
        sys.exit(1)
    if name == "dpkg-query":
        assert args == ["-W", r"-f=${db:Status-Status}\\n${Version}", "--", "rex-ox"]
        print(os.environ["DEB_STATE"])
    else:
        assert args == ["-q", "--qf", r"%{VERSION}\\n", "--", "rex-ox"]
    print(installed.read_text() + ("-1" if name == "dpkg-query" else ""))
elif name in ("apt", "dnf"):
    log(args)
    upgrade = ["install", "--only-upgrade", "-y"] if name == "apt" else ["upgrade", "-y"]
    assert args[:-1] in (["install", "-y"], upgrade)
    assert Path(args[-1]).read_bytes() == b"Synthetic native package\\n"
    (Path(os.environ["NATIVE_BIN"]) / "version").write_text(os.environ["VERSION"])
    for client in ("rex-gui", "rex-tui"):
        path = Path(os.environ["NATIVE_BIN"]) / client
        path.write_text("#!/bin/sh\\n[ \\"$1\\" = --version ] || exit 99\\necho " + client + " " + os.environ["VERSION"] + "\\n")
        path.chmod(0o755)
else:
    log(args)
    sys.exit(f"Unexpected command: {name}")
'''


def run_group(command, *, input=None, timeout, **options):
    """Like subprocess.run, but a timeout kills the whole process group.

    Killing only the shell would orphan a running mock command, whose
    interruption would then target the session's subreaper.
    """
    with subprocess.Popen(command, stdin=subprocess.PIPE if input is not None else subprocess.DEVNULL,
                          start_new_session=True, **options) as process:
        try:
            stdout, stderr = process.communicate(input, timeout=timeout)
        except BaseException:
            with suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
            process.wait()
            raise
    return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


def asset_url(tag, name):
    return f"{REPO}/releases/download/{tag}/{name}"


class InstallTests(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory(
            prefix="test-install-", dir=os.environ.get("TMPDIR") or "/var/tmp")))
        self.home, self.tools = self.work / "home", self.work / "tools"
        self.home.mkdir()
        self.tools.mkdir()
        self.set_roots(self.home / "bin", self.home / "data")
        self.native_bin, self.ostree = self.work / "system-bin", self.work / "ostree-booted"
        self.native_bin.mkdir()
        self.routes = {f"{REPO}/releases/latest": (302, f"{REPO}/releases/tag/{TAG}")}
        self.mock = self.work / "command"
        # Skip site packages for the commands that need Python.
        self.mock.write_text(f"#!{sys.executable} -IS\n" + MOCK)
        self.mock.chmod(0o755)
        # These probes run on every install and need only shell builtins.
        probes = {
            "uname": 'case "$1" in -s) echo Linux ;; -m) echo "$ARCH" ;; *) exit 1 ;; esac',
            "getconf": '[ "$#" = 1 ] && [ "$1" = GNU_LIBC_VERSION ] && echo "$LIBC"',
            "id": '[ "$#" = 1 ] && [ "$1" = -u ] && echo "$TEST_UID"',
        }
        for name, body in probes.items():
            path = self.tools / name
            path.write_text(f"#!/bin/sh\n{body}\n")
            path.chmod(0o755)
        for name in "curl mv apt dnf dpkg-query rpm sudo rex-server".split():
            (self.tools / name).symlink_to(self.mock)
        # Only approved utilities are reachable on PATH, not a real cosign or client.
        utilities = ("awk cat chmod cmp find findmnt flock grep gzip head install jq ln mkdir mktemp "
                     "readlink realpath rm rmdir sha256sum sort stat sync tail tar")
        for name in utilities.split():
            (self.tools / name).symlink_to(self.tool(name))
        (self.tools / "python3").symlink_to(sys.executable)
        self.entry = self.work / "candidate"
        self.installer = (SCRIPTS / "install.sh").read_bytes()
        # Keep absolute production paths out of the fixture without exposing a runtime override.
        self.assertEqual(self.installer.count(b"/etc/os-release"), 1)
        self.installer = self.installer.replace(b"/etc/os-release", b'"$OS_RELEASE"')
        for line, path in ((b"native_bin=/usr/bin", self.native_bin),
                           (b"ostree_marker=/run/ostree-booted", self.ostree)):
            self.assertEqual(self.installer.count(line + b"\n"), 1)
            self.installer = self.installer.replace(line + b"\n", line.split(b"=")[0] + b"='" + os.fsencode(path) + b"'\n")

    def set_roots(self, bin_dir, data_dir):
        self.bin, self.data = bin_dir, data_dir
        self.store = self.data / ".rex-ox-installer-v1"
        self.current = self.store / "current"

    def use_symlinked_home(self):
        home = self.home.resolve()
        self.set_roots(home / ".local/bin", home / ".local/share")
        self.home = self.work / "alias"
        self.home.symlink_to(home, target_is_directory=True)

    def tool(self, name):
        # A wrapper earlier on the user's PATH may run "the next rm on PATH",
        # which inside the fixture is the mock, and the two exec each other forever.
        path = shutil.which(name, path=os.confstr("CS_PATH")) or shutil.which(name)
        self.assertIsNotNone(path, f"Missing test prerequisite: {name}")
        return path

    def publish(self, tag=TAG, *, arch="x86_64", kind="tar", broken=False, gui_broken=False, floor="2.34", library=None):
        version = tag[1:].split("-rc.")[0]
        stem = f"rex-ox-{version}-linux-{arch}"
        manifest = f"{stem}.manifest-v1.json"
        manifest_arch = arch
        if kind == "deb":
            manifest_arch = {"x86_64": "amd64", "aarch64": "arm64"}[arch]
            package = f"rex-ox_{version}-1_{manifest_arch}.deb"
            manifest = f"rex-ox-{version}-linux-{manifest_arch}.deb-manifest-v1.json"
        elif kind == "rpm":
            self.publish(tag, arch=arch, floor=floor)
            package = f"rex-ox-{version}-1.{arch}.rpm"
        else:
            package = f"{stem}.tar.gz"
        sums = {"x86_64": "SHA256SUMS", "aarch64": "SHA256SUMS-aarch64"}[arch]
        if kind != "tar":
            sums = f"{package}.sha256"
        assets = self.work / tag
        assets.mkdir(exist_ok=True)
        payload = assets / package
        if kind == "tar":
            with tarfile.open(payload, "w:gz") as archive:
                for name in PAYLOAD:
                    body = tag + "\n"
                    if name == DESKTOP:
                        body = f"[Desktop Entry]\nName=Fixture {tag}\nExec=rex-gui\n"
                    member = tarfile.TarInfo(f"{stem}/{name}")
                    if name.startswith("bin/"):
                        suffix = f" (abcdef0) libghostty-vt {library}" if library else ""
                        exit_code = 1 if ((broken and name == "bin/rex-tui") or
                                          (gui_broken and name == "bin/rex-gui")) else 0
                        body = ('#!/bin/sh\n[ "$#" = 1 ] && [ "$1" = --version ] || exit 99\n'
                                'if [ -n "$PROBES" ]; then echo "$0" >> "$PROBES"; fi\n'
                                f'echo "{Path(name).name} {version}{suffix}"\nexit {exit_code}\n')
                        member.mode = 0o755
                    content = body.encode()
                    member.size = len(content)
                    archive.addfile(member, BytesIO(content))
        else:
            payload.write_bytes(b"Synthetic native package\n")
        digest = sha256(payload.read_bytes()).hexdigest()
        (assets / sums).write_text(f"{digest} *{package}\n")
        record = dict(kind=kind, name=package, sha256=digest, min_glibc=floor)
        manifest_path = assets / manifest
        if kind == "deb":
            entries = {"asset": record}
        elif kind == "rpm":
            entries = {"assets": [json.loads(manifest_path.read_text())["assets"][0], record]}
        else:
            entries = {"assets": [record]}
            if arch == "aarch64" and tuple(map(int, version.split("."))) > (1, 1, 0):
                entries["assets"].append(dict(record, kind="rpm", name=f"rex-ox-{version}-1.aarch64.rpm"))
        manifest_path.write_text(json.dumps(dict(schema=1, product="rex-ox", version=version,
                                                 arch=manifest_arch, **entries)))
        bundle = manifest + ".sigstore.json"
        (assets / bundle).write_text('{"fixture":"bundle"}\n')
        for name in (manifest, sums, package, bundle):
            self.routes[asset_url(tag, name)] = (200, str(assets / name))
        return manifest, sums, package

    def mock_tools(self, *names):
        for name in names:
            path = self.tools / name
            path.unlink()
            path.symlink_to(self.mock)

    def run_installer(self, *args, tag=TAG, os_id="generic", arch="x86_64", libc="glibc 2.40",
                      cosign_status=0, cosign_version="v3.1.6", late_collision="", umask=0o022, force_sudo=False,
                      default_roots=False, data_override=None, config_home=None, state_home=None,
                      deb_state="installed", refuse_remove="", error=None, keep_stages=False,
                      device="", find_device="", vote="commit"):
        routes, events, os_release = (self.work / name for name in ("routes", "events", "os-release"))
        routes.write_text(json.dumps(self.routes))
        events.write_text("")
        os_release.write_text(f'ID="{os_id}"\n')
        env = dict(PATH=os.pathsep.join(map(str, (self.bin, self.tools, self.native_bin))),
                   HOME=str(self.home), TMPDIR=str(self.work),
                   REX_OX_BIN=str(self.bin), XDG_DATA_HOME=str(self.data), CURRENT=str(self.current),
                   ROUTES=str(routes), EVENTS=str(events), OS_RELEASE=str(os_release),
                   ARCH=arch, LIBC=libc, LN=self.tool("ln"), MV=self.tool("mv"),
                   COSIGN_STATUS=str(cosign_status), COSIGN_VERSION=cosign_version, LATE_COLLISION=late_collision,
                   RM=self.tool("rm"), TAR=self.tool("tar"), REFUSE_REMOVE=str(refuse_remove),
                   FIND=self.tool("find"), STAT=self.tool("stat"), DEVICE=device, FIND_DEVICE=find_device,
                   NATIVE_BIN=str(self.native_bin), VERSION=(tag or TAG)[1:], DEB_STATE=deb_state,
                   TEST_UID=str(os.getuid() or (1000 if force_sudo else 0)))
        if default_roots:
            del env["REX_OX_BIN"], env["XDG_DATA_HOME"]
        if data_override is not None:
            env["XDG_DATA_HOME"] = str(data_override)
        for name, path in (("XDG_CONFIG_HOME", config_home), ("XDG_STATE_HOME", state_home)):
            if path is not None:
                env[name] = str(path)
        self.env = env
        command = [self.tool("sh"), "-s", "--", *args]
        if tag is not None:
            command += ["--version", tag]
        if args and args[0] in ("--prepare-tarball", "--apply-tarball", "--inspect-tarball"):
            env["PROBES"] = str(self.work / "probes")
            result = self.supervise(args, env, vote)
        else:
            result = run_group(command, input=self.installer, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                               env=env, cwd=self.work, timeout=30, umask=umask)
        self.events = [json.loads(line) for line in events.read_text().splitlines()]
        # A refused interruption only looks like a failed command to the installer.
        for refusal in (b"The parent is not the installer under test", b"The installer exited before the interruption"):
            self.assertNotIn(refusal, result.stderr)
        self.assertTrue(all(event[0] in ("curl", "cosign", "mv", "rm", "sudo", "apt", "dnf") for event in self.events),
                        self.events)
        self.requests = [event[1] for event in self.events if event[0] == "curl"]
        self.renames = [event[1:] for event in self.events if event[0] == "mv"]
        if error is None:
            self.assertEqual(result.returncode, 0, result.stderr.decode())
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr.decode())
        downloads = list(self.work.glob("rex-ox-install.*"))
        if late_collision == "after-extract":
            self.assertEqual(result.returncode, -9)
            [download] = downloads
            shutil.rmtree(download)
        else:
            self.assertEqual(downloads, [])
        if "--uninstall" not in args and not keep_stages:
            self.assertFalse(any(self.data.glob(".rex-ox-stage.*")))
        return result

    def supervise(self, args, env, vote):
        script = self.work / "install.sh"
        script.write_bytes(self.installer)
        self.entry.mkdir(mode=0o700, exist_ok=True)
        command = [self.tool("sh"), "-c", 'exec 3<"$1" 4>&1 1>&2; shift; exec "$@"',
                   "fixture", self.entry, self.tool("sh"), script, *args]
        caller, child = socket.socketpair(type=socket.SOCK_SEQPACKET)
        with caller, child, subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=child,
                                             stderr=subprocess.PIPE, cwd=self.work, env=env,
                                             start_new_session=True) as process:
            try:
                child.close()
                caller.settimeout(30)
                self.packet = caller.recv(256).decode()
                if self.packet.startswith("ready-v1 "):
                    self.assertRegex(self.packet, r"^ready-v1 release\.[A-Za-z0-9]{8} release\.[A-Za-z0-9]{8}\n\Z")
                    _, base, staged = self.packet.split()
                    self.assertEqual(os.readlink(self.current), base)
                    self.assertEqual(os.readlink(self.store / staged / ".previous"), base)
                    if callable(vote):
                        vote = vote(self.store / base, self.store / staged)
                    if vote == "stale":
                        caller.sendall(f"commit-v1 {base} release.aaaaaaaa\n".encode())
                    elif vote != "eof":
                        caller.sendall(f"{vote}-v1 {base} {staged}\n".encode())
                caller.close()
                _, stderr = process.communicate(timeout=30)
                return subprocess.CompletedProcess(command, process.returncode, b"", stderr)
            except BaseException:
                with suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
                raise

    def prepare(self, *, tag=NEW_TAG, arch="x86_64", **options):
        self.base = os.readlink(self.current)
        self.run_installer("--prepare-tarball", "--version", tag, "--base", self.base,
                           tag=None, arch=arch, **options)
        if "error" in options:
            self.assertEqual(self.packet, "")
            return
        self.assertRegex(self.packet, rf"^prepared-v1 {tag} {arch} {self.base} [0-9a-f]{{64}}\n\Z")
        self.receipt = self.packet.split()[-1]
        self.assertFalse((self.work / "probes").exists())

    def apply(self, *, tag=NEW_TAG, **options):
        self.run_installer("--apply-tarball", "--version", tag, "--base", self.base,
                           "--receipt", self.receipt, tag=None, **options)
        self.assertEqual(self.requests, [])

    def interrupt_install(self, *, state_home=None, tag=TAG):
        before = set(self.data.glob(".rex-ox-stage.*"))
        self.mock_tools("tar")
        self.run_installer(tag=tag, late_collision="after-extract", error="", keep_stages=True, state_home=state_home)
        [stage] = set(self.data.glob(".rex-ox-stage.*")) - before
        self.assertTrue((stage / ".transaction").is_file())
        return stage

    def interrupt_removal(self, *, device=""):
        before = set(self.data.glob(".rex-ox-stage.*"))
        self.mock_tools("rm")
        failed = self.run_installer("--uninstall", tag=None, late_collision="during-store-remove",
                                    error="Could not remove the tarball store", device=device)
        self.assertIn(b"Synthetic partial store removal", failed.stderr)
        [stage] = set(self.data.glob(".rex-ox-stage.*")) - before
        self.assertTrue((stage / ".transaction").is_file())
        self.assertFalse((stage / "store/bin-root").exists())
        return stage

    def assert_no_install(self):
        self.assertFalse(os.path.lexists(self.store))
        self.assertFalse(os.path.lexists(self.bin / "rex-gui"))
        self.assertFalse(os.path.lexists(self.bin / "rex-tui"))
        self.assertEqual(self.renames, [])

    def destinations(self):
        return {name: self.bin / name.removeprefix("bin/") if name.startswith("bin/")
                else self.data / name.removeprefix("share/") for name in PAYLOAD}

    def assert_public(self, tag):
        for name, link in self.destinations().items():
            self.assertEqual(link.readlink(), self.current / name)
            self.assertIn(tag[1:] if name.startswith("bin/") else tag, link.read_text())
        path = str(self.bin / "rex-gui")
        env = "/usr/bin/env -- " if "%" in path else ""
        self.assertIn(f'Exec={env}"{path.replace("%", "%%")}"\n', self.destinations()[DESKTOP].read_text())

    def assert_selected(self, result, tag, *, previous=None):
        self.assertEqual(result.stdout.decode(), f"rex-gui {tag[1:]}\nrex-tui {tag[1:]}\n")
        target = os.readlink(self.current)
        releases = [self.store / name for name in (target, previous) if name]
        self.assertCountEqual(self.store.glob("release.*"), releases)
        self.assertEqual(list(self.store.glob(".switch.*")), [])
        self.assert_public(tag)
        return target

    def assert_terminal(self, result, tag, *, previous=None):
        self.assertEqual(result.stdout.decode(), f"rex-tui {tag[1:]}\n")
        target = os.readlink(self.current)
        releases = [self.store / name for name in (target, previous) if name]
        self.assertCountEqual(self.store.glob("release.*"), releases)
        self.assertEqual(list(self.store.glob(".switch.*")), [])
        self.assertEqual((self.bin / "rex-tui").readlink(), self.current / "bin/rex-tui")
        for name in ("doc/rex-ox/THIRD-PARTY-NOTICES.txt", "licenses/rex-ox/LICENSE"):
            self.assertEqual((self.data / name).readlink(), self.current / "share" / name)
        absent = [self.bin / "rex-gui", self.data / DESKTOP.removeprefix("share/"),
                  *(self.data / name.removeprefix("share/") for name in PAYLOAD if name.startswith("share/icons/")),
                  self.store / target / "bin/rex-gui"]
        for path in absent:
            self.assertFalse(os.path.lexists(path), path)
        payload = (self.store / target / ".payload.sha256").read_text()
        self.assertFalse(any(line.endswith("  bin/rex-gui") for line in payload.splitlines()))
        return target

    def test_interruption_signals_only_the_installer(self):
        events, source = self.work / "events", self.work / "source"
        source.write_text("")
        shim_env = dict(EVENTS=str(events), CURRENT=str(self.current), LATE_COLLISION="after-switch",
                        MV=self.tool("mv"))
        assignments = " ".join(f"{key}='{value}'" for key, value in shim_env.items())
        self.current.parent.mkdir(parents=True)
        # The parent's environment doesn't name this event log, like an
        # unrelated process that adopted an orphaned shim.
        result = run_group([self.tool("sh"), "-c", f'{assignments} "$0" "$1" "$2"; echo survived',
                            self.tools / "mv", source, self.current],
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=self.work, timeout=30,
                           env=dict(PATH=os.environ["PATH"]))
        self.assertEqual(result.stdout, b"survived\n")
        self.assertIn(b"The parent is not the installer under test", result.stderr)

    def test_platform_selection(self):
        for os_id, arch, forced, kind in (
            ("ubuntu", "x86_64", False, "deb"), ("debian", "x86_64", False, "deb"),
            ("fedora", "x86_64", False, "rpm"), ("generic", "x86_64", False, "tar"),
            ("generic", "aarch64", False, "tar"), ("fedora", "aarch64", False, "rpm"),
            ("ubuntu", "aarch64", False, "deb"), ("debian", "aarch64", False, "deb"),
            ("ubuntu", "x86_64", True, "tar"), ("ubuntu", "aarch64", True, "tar"),
            ("fedora", "aarch64", True, "tar"),
        ):
            with self.subTest(os_id=os_id, arch=arch, forced=forced):
                names = self.publish(arch=arch, kind=kind)
                urls = [asset_url(TAG, name) for name in names]
                # Stop at the package request: no native package can reach a manager.
                self.routes = {url: self.routes[url] for url in urls[:-1]}
                self.run_installer(*(["--tarball"] if forced else []), arch=arch, os_id=os_id,
                                   error=f"Could not download {names[-1]}")
                self.assertEqual(self.requests, urls)
                self.assert_no_install()

    def test_terminal_only_uses_the_tarball_on_native_distros(self):
        self.publish()
        for os_id in ("ubuntu", "fedora"):
            with self.subTest(os_id=os_id):
                self.set_roots(self.home / f"bin {os_id}", self.home / f"data {os_id}")
                result = self.run_installer("--terminal-only", os_id=os_id)
                self.assert_terminal(result, TAG)
                self.assertEqual([event for event in self.events if event[0] in ("apt", "dnf", "sudo")], [])

    def test_arm_deb_falls_back_when_the_release_has_no_deb_manifest(self):
        (self.tools / "apt").unlink()
        (self.tools / "sudo").unlink()
        names = self.publish(LEGACY_TAG, arch="aarch64")
        deb_manifest = "rex-ox-1.1.0-linux-arm64.deb-manifest-v1.json"
        result = self.run_installer(tag=LEGACY_TAG, os_id="ubuntu", arch="aarch64", force_sudo=True)
        self.assertIn(b"does not provide rex-ox_1.1.0-1_arm64.deb", result.stderr)
        self.assert_selected(result, LEGACY_TAG)
        self.assertEqual(self.requests, [asset_url(LEGACY_TAG, name) for name in (deb_manifest, *names)])

    def test_new_arm_deb_does_not_fall_back_when_manifest_is_missing(self):
        self.publish(arch="aarch64")
        manifest = "rex-ox-9.0.1-linux-arm64.deb-manifest-v1.json"
        self.run_installer(os_id="ubuntu", arch="aarch64", error=f"Could not download {manifest}")
        self.assertEqual(self.requests, [asset_url(TAG, manifest)])
        self.assert_no_install()

    def test_arm_rpm_falls_back_to_the_tarball_in_the_verified_manifest(self):
        (self.tools / "dnf").unlink()
        (self.tools / "sudo").unlink()
        (self.tools / "cosign").symlink_to(self.mock)
        manifest, sums, package = self.publish(LEGACY_TAG, arch="aarch64")
        result = self.run_installer(tag=LEGACY_TAG, os_id="fedora", arch="aarch64", force_sudo=True)
        self.assertIn(b"does not provide rex-ox-1.1.0-1.aarch64.rpm", result.stderr)
        first = self.assert_selected(result, LEGACY_TAG)
        self.assertEqual(self.requests, [asset_url(LEGACY_TAG, name) for name in
                                         (manifest, manifest + ".sigstore.json", sums, package)])
        self.assertEqual([event[0] for event in self.events], ["curl", "curl", "cosign", "curl", "curl", "mv"])

        # Keep the existing per-user install even when the upgrade adds an RPM.
        manifest, _, _ = self.publish(NEW_TAG, arch="aarch64", kind="rpm")
        self.assert_selected(self.run_installer(tag=NEW_TAG, os_id="fedora", arch="aarch64"), NEW_TAG,
                             previous=first)
        self.assertEqual(self.requests, [asset_url(NEW_TAG, name) for name in
                                         (manifest, manifest + ".sigstore.json", sums,
                                          "rex-ox-9.0.2-linux-aarch64.tar.gz")])

    def test_arm_update_never_falls_back_from_native_to_tarball(self):
        old_tag = "v1.0.1"
        manifest, _, _ = self.publish(LEGACY_TAG, arch="aarch64")
        for os_id, kind, candidate in (("debian", "deb", "rex-ox-1.1.0-linux-arm64.deb-manifest-v1.json"),
                                       ("fedora", "rpm", manifest)):
            with self.subTest(manager=kind):
                self.publish(old_tag, arch="aarch64", kind=kind)
                self.run_installer(tag=old_tag, os_id=os_id, arch="aarch64")
                for flags in ((), ("--package",)):
                    self.run_installer("--update", *flags, tag=LEGACY_TAG, os_id=os_id, arch="aarch64",
                                       error="Choose a release with a native package")
                    self.assertEqual(self.events, [["curl", asset_url(LEGACY_TAG, candidate)]])
                    self.assertEqual((self.native_bin / "version").read_text(), old_tag[1:])
                    self.assert_no_install()

    def test_new_arm_release_rejects_tar_only_manifest(self):
        manifest, _, _ = self.publish(arch="aarch64")
        path = self.work / TAG / manifest
        data = json.loads(path.read_text())
        data["assets"] = data["assets"][:1]
        path.write_text(json.dumps(data))
        for flags in ((), ("--tarball",)):
            with self.subTest(flags=flags):
                self.run_installer(*flags, arch="aarch64", os_id="fedora", error="manifest does not match")
                self.assertEqual(self.requests, [asset_url(TAG, manifest)])
                self.assert_no_install()

    def test_arm_native_discovery_errors_do_not_fall_back(self):
        deb_manifest = "rex-ox-9.0.1-linux-arm64.deb-manifest-v1.json"
        deb_url = asset_url(TAG, deb_manifest)
        cdn_url = "https://release-assets.githubusercontent.com/fixture"
        manifest, _, package = self.publish(arch="aarch64", kind="rpm")
        for status, value, urls in ((503, "", [deb_url]), (302, cdn_url, [deb_url, cdn_url])):
            with self.subTest(status=status):
                self.routes[deb_url] = (status, value)
                self.run_installer(os_id="debian", arch="aarch64", error=f"Could not download {deb_manifest}")
                self.assertEqual(self.requests, urls)
                self.assert_no_install()

        path = self.work / TAG / manifest
        document = json.loads(path.read_text())
        document["assets"][1]["name"] = "wrong-name.rpm"
        path.write_text(json.dumps(document))
        self.run_installer(os_id="fedora", arch="aarch64", error=f"manifest does not match {package}")
        self.assertEqual(self.requests, [asset_url(TAG, manifest)])
        self.assert_no_install()

    def test_failed_forced_tarball_leaves_fedora_on_rpm_path(self):
        self.publish(broken=True)
        self.run_installer("--tarball", os_id="fedora", error="Could not run rex-tui --version")
        self.assert_no_install()
        self.publish(kind="rpm")
        result = self.run_installer(os_id="fedora", force_sudo=True)
        self.assertIn(b"Using sudo", result.stderr)
        self.assertEqual([event[0] for event in self.events][-2:], ["sudo", "dnf"])
        self.assert_no_install()

    def test_fedora_atomic_uses_tarball_with_symlinked_home(self):
        self.ostree.touch()
        self.use_symlinked_home()
        self.publish(arch="aarch64", kind="rpm")
        result = self.run_installer(os_id="fedora", arch="aarch64", default_roots=True)
        self.assertIn(b"Fedora Atomic detected. Using a per-user tarball.", result.stderr)
        self.assert_selected(result, TAG)
        self.assertFalse(any(event[0] in ("sudo", "dnf") for event in self.events))

    def test_native_success_and_no_download_on_same_version(self):
        self.bin.mkdir()
        self.data.mkdir()
        receipt = self.data / MARKER
        receipt.write_text(json.dumps(dict(schema=1, kind="source")))
        self.store.mkdir()
        (self.store / "bin-root").write_text(str(self.bin) + "\n")
        shadow = self.bin / "rex-gui"
        shadow.write_text("#!/bin/sh\nexit 99\n")
        shadow.chmod(0o755)
        alias = self.work / "alias"
        alias.symlink_to(self.home, target_is_directory=True)
        self.home = alias
        for os_id, manager, kind in (("ubuntu", "apt", "deb"), ("fedora", "dnf", "rpm")):
            with self.subTest(os_id=os_id):
                for client in self.native_bin.iterdir():
                    client.unlink()
                names = self.publish(kind=kind)
                result = self.run_installer(os_id=os_id, force_sudo=True)
                self.assertEqual(result.stdout.decode(), "rex-gui 9.0.1\nrex-tui 9.0.1\n")
                self.assertIn(f"Warning: {shadow} takes precedence".encode(), result.stderr)
                self.assertEqual(self.requests, [asset_url(TAG, name) for name in names])
                self.assertEqual([event[0] for event in self.events][-2:], ["sudo", manager])
                self.assertIn(b"already up to date", self.run_installer(os_id=os_id, force_sudo=True).stderr)
                self.assertEqual(self.events, [])
        self.assertEqual(shadow.read_text(), "#!/bin/sh\nexit 99\n")
        self.assertEqual(json.loads(receipt.read_text()), dict(schema=1, kind="source"))
        self.assertFalse(self.current.exists())

    def test_native_rerun_does_not_skip_older_client_binaries(self):
        self.publish(arch="aarch64", kind="deb")
        self.publish(NEW_TAG, arch="aarch64", kind="deb")
        self.run_installer(os_id="debian", arch="aarch64")
        # Even the expected package version cannot substitute for checking the clients.
        (self.native_bin / "version").write_text(NEW_TAG[1:])
        result = self.run_installer(tag=NEW_TAG, os_id="debian", arch="aarch64")
        self.assertNotIn(b"already up to date", result.stderr)
        self.assertEqual(self.events[-1][0], "apt")
        self.assertEqual(result.stdout.decode(), "rex-gui 9.0.2\nrex-tui 9.0.2\n")

    def test_same_version_rerun_removes_abandoned_switch_directory(self):
        self.publish()
        selected = self.assert_selected(self.run_installer(), TAG)
        abandoned = self.store / ".switch.A1a2B3b4"
        abandoned.mkdir()
        (abandoned / "next").symlink_to(self.store / selected)
        result = self.run_installer()
        self.assertIn(b"already up to date", result.stderr)
        self.assertEqual(self.assert_selected(result, TAG), selected)
        self.assertEqual(self.events, [])

    def test_native_update_only_upgrades_an_installed_package(self):
        for os_id, manager, kind, operation in (
            ("ubuntu", "apt", "deb", ["install", "--only-upgrade", "-y"]),
            ("fedora", "dnf", "rpm", ["upgrade", "-y"]),
        ):
            with self.subTest(manager=manager):
                for file in self.native_bin.iterdir():
                    file.unlink()
                self.run_installer("--update", os_id=os_id, tag=None, error="No installed Rex Ox package")
                self.assertEqual(self.events, [])
                self.publish(kind=kind)
                self.run_installer(os_id=os_id)
                self.publish(NEW_TAG, kind=kind)
                result = self.run_installer("--update", os_id=os_id, tag=NEW_TAG, force_sudo=True)
                self.assertEqual(self.events[-1][0], manager)
                self.assertEqual(self.events[-1][1][:-1], operation)
                self.assertIn(f"Use {manager} to roll back".encode(), result.stderr)
                self.assertEqual(result.stdout.decode(), "rex-gui 9.0.2\nrex-tui 9.0.2\n")
                self.run_installer("--update", os_id=os_id, error="not newer")
                self.assertEqual(self.events, [])
                self.run_installer("--rollback", tag=None, os_id=os_id, error="your package manager")
                self.assertEqual(self.events, [])

    def test_package_update_targets_only_the_installed_package(self):
        previous, installed = "v1.3.0", "v1.4.0"
        self.publish(previous)
        self.publish(installed)
        self.publish()
        for os_id, manager, kind, operation in (
            ("debian", "apt", "deb", ["install", "--only-upgrade", "-y"]),
            ("fedora", "dnf", "rpm", ["upgrade", "-y"]),
        ):
            self.publish(installed, kind=kind)
            names = self.publish(kind=kind)
            for layout in ("package only", "legacy", "current", "custom"):
                with self.subTest(os_id=os_id, layout=layout):
                    self.home = self.work / f"{os_id} {layout}"
                    self.home.mkdir()
                    defaults = layout != "custom"
                    root = self.home / (".local" if defaults else "custom roots")
                    self.set_roots(root / "bin", root / "share")
                    options = dict(os_id=os_id, default_roots=defaults)
                    self.run_installer(tag=installed, **options)
                    version = self.native_bin / "version"
                    if layout == "legacy":
                        root.mkdir()
                        self.legacy_fixture("v1.2.0")
                    elif layout in ("current", "custom"):
                        first = self.assert_selected(self.run_installer("--tarball", tag=previous, **options), previous)
                        result = self.run_installer("--update", tag=installed, **options)
                        self.assert_selected(result, installed, previous=first)
                        self.assertEqual(os.readlink(self.current / ".previous"), first)

                    before = self.root_snapshot()
                    self.assertEqual(version.read_text(), installed[1:])
                    result = self.run_installer("--update", "--package", tag=None, **options)
                    self.assertEqual(self.requests, [f"{REPO}/releases/latest", *(asset_url(TAG, n) for n in names)])
                    self.assertEqual(self.events[-1][0], manager)
                    self.assertEqual(self.events[-1][1][:-1], operation)
                    self.assertEqual(version.read_text(), TAG[1:])
                    self.assertEqual(result.stdout.decode(), f"rex-gui {TAG[1:]}\nrex-tui {TAG[1:]}\n")
                    self.assertEqual(self.root_snapshot(), before)

                    current = self.run_installer("--package", "--update", **options)
                    self.assertIn(b"already up to date", current.stderr)
                    self.assertEqual(self.events, [])
                    self.assertEqual(self.root_snapshot(), before)
                    for file in self.native_bin.iterdir():
                        file.unlink()
                    self.run_installer("--update", "--package", tag=None, **options, error="No installed Rex Ox package")
                    self.assertEqual(self.events, [])
                    self.assertEqual(self.root_snapshot(), before)

    def test_package_update_rejects_other_modes_and_unsupported_systems(self):
        self.assertIn(b"--update --package", self.run_installer("--help", tag=None).stdout)
        self.publish()
        self.run_installer("--tarball", os_id="ubuntu")
        before = self.root_snapshot()
        for args in (("--package",), ("--package", "--rollback"), ("--uninstall", "--package"),
                     ("--update", "--package", "--tarball"), ("--tarball", "--update", "--package")):
            with self.subTest(args=args):
                self.run_installer(*args, os_id="ubuntu", tag=None, error="--package")
                self.assertEqual(self.events, [])
        self.run_installer("--update", "--version", "--package", os_id="ubuntu", tag=NEW_TAG,
                           error="Pass an exact tag after --version")
        self.assertEqual(self.events, [])
        self.run_installer("--update", "--package", os_id="ubuntu", tag=RC_TAG, error="stable release")
        self.assertEqual(self.events, [])
        self.ostree.touch()
        for os_id in ("generic", "fedora"):
            with self.subTest(os_id=os_id):
                self.run_installer("--package", "--update", os_id=os_id, tag=None, error="--package")
                self.assertEqual(self.events, [])
                self.assertEqual(self.root_snapshot(), before)

    def test_unpacked_deb_is_not_reported_as_up_to_date(self):
        self.publish(kind="deb")
        self.run_installer(os_id="debian")
        self.run_installer("--update", tag=None, os_id="debian", deb_state="unpacked",
                           error="not fully configured")
        self.assertEqual(self.events, [])
        self.run_installer(os_id="debian", deb_state="unpacked")
        self.assertEqual(self.events[-1][0], "apt")

    def test_native_install_does_not_need_an_existing_home(self):
        self.home = self.work / "missing home"
        self.publish(kind="rpm")
        self.run_installer(os_id="fedora", default_roots=True)
        self.assertEqual(self.events[-1][0], "dnf")
        self.assertFalse(self.home.exists())

    def test_missing_dependency_is_reported_before_latest_lookup(self):
        (self.tools / "sha256sum").unlink()
        self.run_installer(tag=None, error="Install sha256sum and run the installer again.")
        self.assertEqual(self.events, [])

    def test_normalized_data_root_selects_active_tarball(self):
        self.publish()
        override = self.home / "absent/../data"
        self.run_installer("--tarball", os_id="fedora", data_override=override)
        result = self.run_installer(os_id="fedora", data_override=override)
        self.assertIn(b"already up to date", result.stderr)
        self.assert_selected(result, TAG)
        self.assertEqual(self.events, [])

    def test_musl_and_old_glibc(self):
        manifest, _, _ = self.publish(floor="2.34.1")
        self.run_installer(libc="musl", error="Musl is not supported")
        self.assertEqual(self.requests, [])
        self.assert_no_install()
        self.run_installer(libc="glibc 2.34", error="needs glibc 2.34.1 or newer")
        self.assertEqual(self.requests, [asset_url(TAG, manifest)])
        self.assert_no_install()

    def test_checksum_mismatch_rejects_before_install(self):
        for os_id, arch, kind in (("generic", "x86_64", "tar"), ("debian", "aarch64", "deb"),
                                  ("fedora", "aarch64", "rpm")):
            with self.subTest(kind=kind):
                names = self.publish(arch=arch, kind=kind)
                (self.work / TAG / names[-1]).write_bytes(b"Tampered payload\n")
                self.run_installer(os_id=os_id, arch=arch, error="SHA-256 check failed")
                self.assertEqual(self.events, [["curl", asset_url(TAG, name)] for name in names])
                self.assert_no_install()

    def test_package_and_sums_must_match_manifest(self):
        for os_id, arch, kind in (("generic", "x86_64", "tar"), ("debian", "aarch64", "deb"),
                                  ("fedora", "aarch64", "rpm")):
            with self.subTest(kind=kind):
                manifest, sums, _ = self.publish(arch=arch, kind=kind)
                path = self.work / TAG / manifest
                document = json.loads(path.read_text())
                record = document["asset"] if kind == "deb" else document["assets"][-1]
                record["sha256"] = "0" * 64
                path.write_text(json.dumps(document))
                self.run_installer(os_id=os_id, arch=arch, error="checksum does not match the manifest")
                self.assertEqual(self.events, [["curl", asset_url(TAG, name)] for name in (manifest, sums)])
                self.assert_no_install()

    def test_cosign_policy_and_failure(self):
        self.check_cosign_policy("generic", "x86_64", "tar")

    def test_arm_deb_cosign_policy_and_failure(self):
        self.check_cosign_policy("debian", "aarch64", "deb", "apt")

    def test_arm_rpm_cosign_policy_and_failure(self):
        self.check_cosign_policy("fedora", "aarch64", "rpm", "dnf")

    def check_cosign_policy(self, os_id, arch, kind, manager=None):
        manifest, sums, package = self.publish(arch=arch, kind=kind)
        bundle = manifest + ".sigstore.json"
        (self.tools / "cosign").symlink_to(self.mock)
        for status in (1, 0):
            with self.subTest(cosign_status=status):
                result = self.run_installer(os_id=os_id, arch=arch, cosign_status=status, force_sudo=True,
                                            error="manifest signature did not verify" if status else None)
                manifest_request, bundle_request, verification, *rest = self.events
                self.assertEqual(manifest_request, ["curl", asset_url(TAG, manifest)])
                self.assertEqual(bundle_request, ["curl", asset_url(TAG, bundle)])
                command, argv, bundle_text, root_text, manifest_text = verification
                self.assertEqual(command, "cosign")
                scratch = Path(argv[-1]).parent
                self.assertEqual(argv, ["verify-blob", "--bundle", str(scratch / bundle),
                                        "--trusted-root", str(scratch / "trusted-root.json"),
                                        "--certificate-identity", f"{REPO}/.github/workflows/release-linux.yml@refs/tags/{TAG}",
                                        "--certificate-oidc-issuer", "https://token.actions.githubusercontent.com",
                                        str(scratch / manifest)])
                self.assertEqual(bundle_text, (self.work / TAG / bundle).read_text())
                self.assertEqual(manifest_text, (self.work / TAG / manifest).read_text())
                self.assertEqual(root_text.encode(), (SCRIPTS / "release/sigstore-trusted-root.json").read_bytes())
                if status:
                    self.assertEqual(rest, [])
                    self.assert_no_install()
                else:
                    self.assertEqual(rest[:2], [["curl", asset_url(TAG, name)] for name in (sums, package)])
                    if manager is None:
                        self.assert_selected(result, TAG)
                    else:
                        install = ["install", "-y", str(scratch / package)]
                        self.assertEqual(rest[2:], [["sudo", [manager, *install]], [manager, install]])
                        self.assertEqual(result.stdout.decode(), "rex-gui 9.0.1\nrex-tui 9.0.1\n")
                        self.assert_no_install()
                        current = self.run_installer(os_id=os_id, arch=arch)
                        self.assertIn(b"already up to date", current.stderr)
                        self.assertEqual(self.events, [])

    def test_cosign_too_old_for_the_bundle(self):
        manifest, _, _ = self.publish()
        (self.tools / "cosign").symlink_to(self.mock)
        self.run_installer(cosign_version="v2.4.1", error=(
            "install: Cosign 2.4.1 is too old to check this release. Install Cosign 3.1.6 or newer, "
            "or remove cosign from PATH to install with the SHA-256 check only.\n"))
        self.assertEqual(self.events, [["curl", asset_url(TAG, manifest)]])
        self.assert_no_install()
        for version in ("v2.4.2", "devel"):
            with self.subTest(cosign_version=version):
                self.run_installer(cosign_version=version, cosign_status=1,
                                   error="install: The release manifest signature did not verify.")
                self.assertEqual([event[0] for event in self.events], ["curl", "curl", "cosign"])

    def test_download_default_belongs_to_the_fresh_stable_store(self):
        self.publish()
        self.publish(NEW_TAG)
        self.run_installer()
        marker = self.data / '.rex-ox-update-v1/fresh.json'
        inputs = [str(self.bin), str(self.data)]
        for path in (self.bin, self.data, self.store, self.store / 'bin-root'):
            inputs.append(f'{path.stat().st_dev}:{path.stat().st_ino}')
        identity = sha256(('\n'.join(inputs) + '\n').encode()).hexdigest()
        self.assertEqual(json.loads(marker.read_text()), dict(schema=1, identity=identity))
        self.assertEqual(marker.stat().st_mode & 0o777, 0o600)
        self.assertEqual(marker.parent.stat().st_mode & 0o777, 0o700)
        self.run_installer('--update', tag=NEW_TAG)
        self.run_installer('--rollback', tag=None)
        self.assertEqual(json.loads(marker.read_text())['identity'], identity)
        self.run_installer('--uninstall', tag=None)
        self.assertFalse(marker.exists())

        self.run_installer()
        marker.unlink()
        marker.parent.rmdir()
        self.run_installer('--update', tag=NEW_TAG)
        self.run_installer('--rollback', tag=None)
        (self.current / 'bin/rex-gui').write_text('damaged')
        self.run_installer()
        self.assertFalse(marker.exists(), 'repair or upgrade enabled downloads')

    def test_only_a_successful_rollback_records_the_consumed_link(self):
        newer = 'v9.0.3'
        for tag in (TAG, NEW_TAG, newer):
            self.publish(tag)
        for collision in ('switch', 'lost-switch-result', 'none'):
            with self.subTest(collision=collision):
                self.set_roots(self.home / f'bin {collision}', self.home / f'data {collision}')
                first = self.assert_selected(self.run_installer('--tarball'), TAG)
                second = self.assert_selected(self.run_installer('--update', tag=NEW_TAG), NEW_TAG, previous=first)
                third = self.assert_selected(self.run_installer('--update', tag=newer), newer, previous=second)
                directory = self.data / '.rex-ox-update-v1'
                confirmation = directory / f'rollback-{third}.json'
                if collision == 'lost-switch-result':
                    self.run_installer('--rollback', tag=None, late_collision=collision, error='lost rename result')
                    self.assertEqual(os.readlink(self.current), second)
                    self.assertFalse((self.current / '.previous').is_symlink())
                    self.assertFalse((directory / f'source-{third}.json').exists())
                    self.assertFalse(confirmation.exists())
                    continue
                if collision == 'switch':
                    self.run_installer('--rollback', tag=None, late_collision=collision, error='selector rename failure')
                    self.assertEqual(os.readlink(self.current), third)
                    self.assertFalse(confirmation.exists())
                    self.assertEqual(os.readlink(self.store / second / '.previous'), first)
                    self.assertEqual((directory / f'source-{third}.json').read_text(), '"9.0.3"')
                self.assertEqual(self.assert_selected(self.run_installer('--rollback', tag=None), NEW_TAG), second)
                record = json.loads(confirmation.read_bytes())
                self.assertRegex(record['identity'], r'^[0-9a-f]{64}$')
                self.assertEqual(record, dict(base=second, identity=record['identity'], previous=first, version='9.0.3'))
                self.assertEqual(confirmation.stat().st_mode & 0o777, 0o600)
                other = directory / 'rollback-release.12345678.json'
                other.write_text('Lab Alpha')
                other.chmod(0o600)
                malformed = directory / 'rollback-release.abcdefgh.json'
                malformed.write_text(json.dumps(dict(record, version='09.0.3')))
                malformed.chmod(0o600)
                self.run_installer('--uninstall', tag=None)
                self.assertFalse(confirmation.exists())
                self.assertEqual(other.read_text(), 'Lab Alpha')
                self.assertEqual(json.loads(malformed.read_text())['version'], '09.0.3')

    def test_rollback_suppression_survives_device_renumbering(self):
        for tag in (TAG, NEW_TAG, 'v9.0.3'):
            self.publish(tag)
        first = self.assert_selected(self.run_installer('--tarball'), TAG)
        second = self.assert_selected(self.run_installer('--update', tag=NEW_TAG), NEW_TAG, previous=first)
        third = self.assert_selected(self.run_installer('--update', tag='v9.0.3'), 'v9.0.3', previous=second)
        directory = self.data / '.rex-ox-update-v1'
        self.mock_tools('stat', 'find')
        result = self.run_installer('--rollback', tag=None, device=str(self.store.stat().st_dev + 1))
        self.assertEqual(self.assert_selected(result, NEW_TAG), second)
        self.assertNotIn(b'may install it automatically again', result.stderr)
        self.assertEqual((directory / 'rolled-back-9.0.3.json').read_text(), '"9.0.3"')
        self.assertEqual(json.loads((directory / f'rollback-{third}.json').read_bytes())['previous'], first)

    def test_offline_rollback_suppresses_the_version_without_cmp(self):
        self.publish()
        self.publish(NEW_TAG)
        first = self.assert_selected(self.run_installer('--tarball'), TAG)
        self.run_installer('--update', tag=NEW_TAG)
        for tool in ('curl', 'jq', 'cmp'):
            (self.tools / tool).unlink()
        result = self.run_installer('--rollback', tag=None)
        self.assertEqual(self.assert_selected(result, TAG), first)
        self.assertNotIn(b'may install it automatically again', result.stderr)
        self.assertEqual((self.data / '.rex-ox-update-v1/rolled-back-9.0.2.json').read_text(), '"9.0.2"')

    def test_rollback_does_not_confirm_a_damaged_source_version(self):
        for tag in (TAG, NEW_TAG, 'v9.0.3'):
            self.publish(tag)
        first = self.assert_selected(self.run_installer('--tarball'), TAG)
        second = self.assert_selected(self.run_installer('--update', tag=NEW_TAG), NEW_TAG, previous=first)
        third = self.assert_selected(self.run_installer('--update', tag='v9.0.3'), 'v9.0.3', previous=second)
        directory = self.data / '.rex-ox-update-v1'
        (directory / f'source-{third}.json').write_text('"9.0.4"')
        result = self.run_installer('--rollback', tag=None)
        self.assertEqual(self.assert_selected(result, NEW_TAG), second)
        self.assertIn(b'Rex Ox may install it automatically again', result.stderr)
        self.assertFalse((directory / 'rolled-back-9.0.4.json').exists())
        self.assertFalse((directory / f'rollback-{third}.json').exists())
        self.assertTrue((self.current / '.rollback-unconfirmed').is_file())
        self.run_installer('--uninstall', tag=None)
        self.assertFalse(self.store.exists())

    def test_rollback_checks_the_existing_marker_instead_of_the_move_status(self):
        self.publish()
        self.publish(NEW_TAG)
        for collision, version in [('skip-error', '9.0.2'), ('skip-success', '9.0.3')]:
            with self.subTest(collision=collision):
                self.set_roots(self.home / f'bin {collision}', self.home / f'data {collision}')
                self.run_installer()
                self.run_installer('--update', tag=NEW_TAG)
                marker = self.data / '.rex-ox-update-v1/rolled-back-9.0.2.json'
                marker.write_text(json.dumps(version))
                marker.chmod(0o600)
                inode = marker.stat().st_ino
                result = self.run_installer('--rollback', tag=None, late_collision=collision)
                self.assert_selected(result, TAG)
                self.assertEqual(marker.stat().st_ino, inode)
                self.assertEqual(json.loads(marker.read_text()), version)
                self.assertEqual(b'Rex Ox may install it automatically again' in result.stderr, version != '9.0.2')

    def test_rollback_warns_when_it_cannot_prevent_automatic_reinstallation(self):
        self.publish()
        self.publish(NEW_TAG)
        self.run_installer()
        self.run_installer('--update', tag=NEW_TAG)
        directory = self.data / '.rex-ox-update-v1'
        directory.chmod(0o500)
        try:
            result = self.run_installer('--rollback', tag=None)
            self.assert_selected(result, TAG)
            self.assertIn(b'Rex Ox may install it automatically again', result.stderr)
            self.assertFalse((directory / 'rolled-back-9.0.2.json').exists())
        finally:
            directory.chmod(0o700)

    def test_uninstall_retires_owned_rollback_markers_for_a_clean_reinstall(self):
        self.publish()
        self.publish(NEW_TAG)
        self.run_installer()
        directory = self.data / '.rex-ox-update-v1'
        locks = [directory / name for name in ('entry.lock', 'presence.lock')]
        for lock in locks:
            lock.touch(mode=0o600)
        inodes = [lock.stat().st_ino for lock in locks]
        self.run_installer('--update', tag=NEW_TAG)
        self.run_installer('--rollback', tag=None)
        # Include a marker written by the desktop independently of this installer.
        marker = directory / 'rolled-back-9.0.3.json'
        marker.write_text('"9.0.3"')
        marker.chmod(0o600)
        self.run_installer('--update', tag=NEW_TAG)
        self.run_installer('--uninstall', tag=None)
        self.assertCountEqual(directory.iterdir(), locks)
        self.run_installer()
        self.assertTrue((directory / 'fresh.json').is_file())
        self.assertEqual([lock.stat().st_ino for lock in locks], inodes)

        for name, body in [('rolled-back-9.0.4.json', '"9.0.3"'), ('rolled-back-09.0.4.json', '"09.0.4"'),
                           ('source-release.12345678.json', 'Lab Alpha')]:
            other = directory / name
            other.write_text(body)
            other.chmod(0o600)
        link = directory / 'rolled-back-9.0.3.json'
        link.symlink_to(directory / 'rolled-back-9.0.4.json')
        self.run_installer('--uninstall', tag=None)
        self.assertTrue(link.is_symlink())
        self.assertEqual(link.read_text(), '"9.0.3"')
        self.assertTrue((directory / 'rolled-back-09.0.4.json').exists())
        self.assertTrue(other.exists())

    def test_clean_reinstall_keeps_restart_locks_and_restores_the_download_default(self):
        self.publish()
        self.run_installer()
        directory = self.data / '.rex-ox-update-v1'
        marker = directory / 'fresh.json'
        locks = [directory / name for name in ('entry.lock', 'presence.lock')]
        for lock in locks:
            lock.touch(mode=0o600)
        inodes = [lock.stat().st_ino for lock in locks]
        self.run_installer('--uninstall', tag=None)
        self.assertCountEqual(directory.iterdir(), locks)
        self.run_installer()
        self.assertEqual([lock.stat().st_ino for lock in locks], inodes)
        self.assertTrue(marker.is_file())
        self.assertEqual(marker.stat().st_mode & 0o777, 0o600)
        self.run_installer('--uninstall', tag=None)
        self.assertFalse(marker.exists(), 'the marker must belong to the new store')

        marker.write_text('Keep this record')
        self.run_installer()
        self.assertEqual(marker.read_text(), 'Keep this record')
        self.run_installer('--uninstall', tag=None)
        marker.unlink()
        (directory / '.other').touch()
        self.run_installer()
        self.assertFalse(marker.exists(), 'unrecognized entries must keep the default off')

    def test_fresh_same_release_and_atomic_switch(self):
        self.publish()
        result = self.run_installer()
        first = self.assert_selected(result, TAG)
        self.assertIn(b"Signature not checked: cosign is not on PATH", result.stderr)
        self.assert_rename(first, None)

        (self.tools / "cosign").symlink_to(self.mock)
        result = self.run_installer(os_id="fedora", tag=None)
        self.assertIn(b"already up to date", result.stderr)
        self.assertEqual(self.assert_selected(result, TAG), first)
        self.assertEqual(self.events, [["curl", f"{REPO}/releases/latest"]])
        (self.tools / "cosign").unlink()

        self.publish(NEW_TAG)
        second = self.assert_selected(self.run_installer(tag=NEW_TAG), NEW_TAG, previous=first)
        self.assertNotEqual(second, first)
        self.assert_rename(second, first)

    def test_terminal_only_installs_rex_tui_without_running_rex_gui(self):
        self.publish(gui_broken=True)
        result = self.run_installer("--terminal-only")
        first = self.assert_terminal(result, TAG)
        self.assertIn(b"Installed the Rex Ox terminal client", result.stderr)
        self.assertFalse((self.data / ".rex-ox-update-v1/fresh.json").exists())
        self.assert_rename(first, None)

    def test_terminal_only_refuses_desktop_links_into_its_store(self):
        self.publish()
        self.run_installer("--terminal-only")
        desktop = self.data / DESKTOP.removeprefix("share/")
        desktop.parent.mkdir(parents=True, exist_ok=True)
        (self.bin / "rex-gui").symlink_to(self.current / "bin/rex-gui")
        desktop.symlink_to(self.current / "share" / DESKTOP.removeprefix("share/"))
        before = self.root_snapshot()
        for args in ((), ("--update",)):
            with self.subTest(args=args):
                self.run_installer(*args, error="These roots have both Rex Ox clients")
                self.assertEqual(self.root_snapshot(), before)
                self.assertEqual(self.events, [])

    def test_explicit_release_candidate_updates_a_stable_tarball(self):
        self.publish()
        first = self.assert_selected(self.run_installer("--tarball"), TAG)
        manifest, sums, package = self.publish(RC_TAG)
        self.assertEqual(package, "rex-ox-9.0.2-linux-x86_64.tar.gz")
        (self.tools / "cosign").symlink_to(self.mock)
        self.run_installer("--tarball", "--update", tag=RC_TAG, cosign_status=1,
                           error="manifest signature did not verify")
        self.assertEqual(self.current.readlink(), Path(first))

        result = self.run_installer("--tarball", "--update", tag=RC_TAG)
        self.assert_selected(result, NEW_TAG, previous=first)
        identity = self.events[2][1][self.events[2][1].index("--certificate-identity") + 1]
        self.assertEqual(identity, f"{REPO}/.github/workflows/release-linux.yml@refs/tags/{RC_TAG}")
        self.assertEqual(self.requests, [asset_url(RC_TAG, name) for name in
                                         (manifest, manifest + ".sigstore.json", sums, package)])

        # A second candidate reports the same version, so it must not replace the first.
        self.publish("v9.0.2-rc.2")
        self.run_installer("--tarball", "--update", tag="v9.0.2-rc.2", error="already installed")
        self.assertEqual(self.events, [])
        # A plain rerun reports the same version too, so it refuses instead of
        # printing that the install is up to date.
        self.run_installer("--tarball", tag="v9.0.2-rc.2", error="already installed")
        self.assertEqual(self.events, [])
        self.assertEqual(self.assert_selected(self.run_installer("--rollback", tag=None), TAG), first)
        self.assertEqual(self.requests, [])

    def test_terminal_only_release_candidate(self):
        self.publish(RC_TAG)
        result = self.run_installer("--terminal-only", tag=RC_TAG)
        self.assert_terminal(result, NEW_TAG)
        self.assertIn(b"Installed the Rex Ox terminal client", result.stderr)

    def test_plain_rerun_installs_a_candidate_and_keeps_the_stable_release(self):
        self.publish()
        first = self.assert_selected(self.run_installer("--tarball"), TAG)
        self.publish(RC_TAG)
        self.assert_selected(self.run_installer("--tarball", tag=RC_TAG), NEW_TAG, previous=first)
        self.assertEqual(self.assert_selected(self.run_installer("--rollback", tag=None), TAG), first)
        self.assertEqual(self.requests, [])

    def test_release_candidate_refusals(self):
        self.publish()
        for tag in ("v9.0.2-rc.0", "v9.0.2-rc.01", "v9.0.2-rc.", "v9.0.2-rc.1x", "v9.0.2-rc.1000",
                    "9.0.2-rc.1", "v09.0.2-rc.1", "v9.0.2-rc.1-rc.1", "v9.0.2-beta.1"):
            with self.subTest(tag=tag):
                self.run_installer("--tarball", tag=tag, error="Choose an exact")
                self.assertEqual(self.events, [])
        for os_id in ("ubuntu", "generic"):
            with self.subTest(os_id=os_id):
                self.run_installer(tag=RC_TAG, os_id=os_id, error=f"sh install.sh --tarball --version {RC_TAG}")
                self.assertEqual(self.events, [])
        self.run_installer("--tarball", tag="v1.0.0-rc.1", error="v1.0.0 is source only")
        self.assertEqual(self.events, [])
        self.routes[f"{REPO}/releases/latest"] = (302, f"{REPO}/releases/tag/{RC_TAG}")
        self.run_installer("--tarball", tag=None, error="Choose an exact tag (vX.Y.Z).")
        self.assertEqual(self.requests, [f"{REPO}/releases/latest"])
        self.assert_no_install()

        # An exact-tag install moves to a stable release before it can try a candidate.
        self.set_roots(self.home / "legacy bin", self.home / "legacy data")
        self.legacy_fixture(LEGACY_TAG)
        self.publish(RC_TAG)
        before = self.root_snapshot()
        self.run_installer("--tarball", tag=RC_TAG, error="Update this exact-tag install")
        self.assertEqual(self.events, [])
        self.assertEqual(self.root_snapshot(), before)

    def assert_rename(self, new, old):
        [(args, former)] = self.renames
        self.assertEqual(former, old)
        source = Path(args[2])
        self.assertEqual(args, ["-Tf", "--", str(source), str(self.current)])
        self.assertEqual(source.parent.parent, self.store)
        self.assertRegex(source.parent.name, r"^\.switch\.[a-zA-Z0-9]{8}$")
        self.assertEqual(source.name, "next")
        self.assertEqual(self.current.readlink(), Path(new))

    def test_update_takes_clients_that_name_their_terminal_library(self):
        self.publish()
        first = self.assert_selected(self.run_installer("--tarball", os_id="fedora"), TAG)
        self.publish(NEW_TAG, library="1.1.0")
        result = self.run_installer("--update", tag=NEW_TAG, os_id="fedora")
        reported = "".join(f"{client} {NEW_TAG[1:]} (abcdef0) libghostty-vt 1.1.0\n" for client in ("rex-gui", "rex-tui"))
        self.assertEqual(result.stdout.decode(), reported)
        self.assertNotEqual(os.readlink(self.current), first)
        result = self.run_installer("--update", tag=NEW_TAG, os_id="fedora")
        self.assertIn(b"already up to date", result.stderr)
        self.assertEqual(result.stdout.decode(), reported)
        self.assert_selected(self.run_installer("--rollback", tag=None, os_id="fedora"), TAG)

    def supervised_fixture(self, arch="x86_64", **options):
        self.publish(arch=arch)
        self.run_installer("--tarball", arch=arch)
        return self.publish(NEW_TAG, arch=arch, **options)

    def check_offline_switch(self, arch):
        assets = self.supervised_fixture(arch)
        before = self.root_snapshot()
        self.prepare(arch=arch, os_id="fedora")
        self.assertEqual(self.requests, [asset_url(NEW_TAG, name) for name in assets])
        self.assertEqual(self.root_snapshot(), before)
        self.assertCountEqual(self.entry.iterdir(), [self.entry / name for name in assets])
        for file in self.entry.iterdir():
            self.assertEqual(file.stat().st_mode & 0o777, 0o600)
            self.assertEqual(file.read_bytes(), (self.work / NEW_TAG / file.name).read_bytes())
        (self.tools / "curl").unlink()
        self.apply(arch=arch)
        _, base, selected = self.packet.split()
        self.assertEqual(base, self.base)
        self.assert_rename(selected, base)
        self.assert_public(NEW_TAG)
        self.assertEqual(os.readlink(self.current / ".previous"), base)
        self.assert_selected(self.run_installer("--rollback-pair", selected, base, tag=None), TAG)

    def test_inspection_requires_a_locked_intact_pair(self):
        self.supervised_fixture()
        self.prepare()
        self.apply()
        target = os.readlink(self.current)
        self.run_installer("--inspect-tarball", target, tag=None)
        self.assertRegex(self.packet, rf"^selected-v1 {target} 9\.0\.2 [0-9a-f]{{64}} {self.base} 9\.0\.1 [0-9a-f]{{64}}\n\Z")
        self.assertEqual(self.events, [])
        self.run_installer("--inspect-tarball", self.base, tag=None, error="selected tarball changed")
        self.assertEqual(self.packet, "")
        fd = os.open(self.data, os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
            self.run_installer("--inspect-tarball", target, tag=None, error="using the data root")
            self.assertEqual(self.packet, "")
        finally:
            os.close(fd)
        (self.store / self.base / 'bin/rex-tui').write_text('changed')
        self.run_installer("--inspect-tarball", target, tag=None, error="saved release changed")
        self.assertEqual(self.packet, "")
        self.assertEqual(os.readlink(self.current), target)

    def test_terminal_only_store_refuses_supervised_modes(self):
        self.publish()
        self.run_installer("--terminal-only")
        self.run_installer("--inspect-tarball", os.readlink(self.current), tag=None,
                           error="require a one-line install with both clients")
        self.assertEqual(self.packet, "")

    def test_supervised_x86_switch(self):
        self.check_offline_switch("x86_64")

    def test_supervised_arm_switch(self):
        self.check_offline_switch("aarch64")

    def test_prepare_skips_locks_and_stage_cleanup(self):
        self.supervised_fixture()
        stage = self.interrupt_install(tag=NEW_TAG)
        before = self.root_snapshot()
        lock = os.open(self.home, os.O_RDONLY)
        self.addCleanup(os.close, lock)
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        self.prepare(keep_stages=True)
        self.assertTrue((stage / ".transaction").is_file())
        self.assertEqual(self.root_snapshot(), before)
        self.apply(keep_stages=True, error="Another Rex Ox install")

    def test_prepare_rejects_wrong_tag_and_manifest(self):
        manifest, _, _ = self.supervised_fixture()
        for tag in (RC_TAG, "9.0.2", "latest", ""):
            with self.subTest(tag=tag):
                self.prepare(tag=tag, error="exact stable tag")
                self.assertEqual(self.requests, [])
        path = self.work / NEW_TAG / manifest
        original = json.loads(path.read_text())
        for changes in (dict(version="9.0.3"), dict(arch="aarch64"), dict(schema=2),
                        dict(product="other"), dict(assets=original["assets"] * 2)):
            with self.subTest(changes=changes):
                path.write_text(json.dumps(original | changes))
                self.prepare(error="manifest does not match")

    def test_prepare_bounds_metadata(self):
        manifest, sums, _ = self.supervised_fixture()
        for name, limit in ((manifest, 16384), (sums, 65536)):
            with self.subTest(name=name):
                path = self.work / NEW_TAG / name
                body = path.read_bytes()
                path.write_bytes(body.ljust(limit + 1))
                self.prepare(error="size limit")
                self.assertEqual(list(self.entry.iterdir()), [])
                path.write_bytes(body)

    def test_supervised_glibc_floor_is_checked_twice(self):
        self.supervised_fixture(floor="2.39")
        self.prepare(libc="glibc 2.38", error="needs glibc 2.39")
        self.prepare()
        self.apply(libc="glibc 2.38", error="needs glibc 2.39")
        self.assert_public(TAG)

    def test_prepare_requires_checksum_and_matching_archive(self):
        _, sums, package = self.supervised_fixture()
        path = self.work / NEW_TAG / sums
        body = path.read_bytes()
        route = self.routes.pop(asset_url(NEW_TAG, sums))
        self.prepare(error="Could not download SHA256SUMS")
        self.routes[asset_url(NEW_TAG, sums)] = route
        path.write_bytes(b"0" * 64 + body[64:])
        self.prepare(error="checksum does not match")
        path.write_bytes(body)
        (self.work / NEW_TAG / package).write_bytes(b"changed")
        self.prepare(error="SHA-256 check failed")
        self.assertEqual(list(self.entry.iterdir()), [])

    def test_prepare_rejects_unsafe_archive(self):
        manifest, sums, package = self.supervised_fixture()
        assets = self.work / NEW_TAG
        with tarfile.open(assets / package, "w:gz") as archive:
            archive.addfile(tarfile.TarInfo(package.removesuffix(".tar.gz") + "/../outside"))
        digest = sha256((assets / package).read_bytes()).hexdigest()
        record = json.loads((assets / manifest).read_text())
        record["assets"][0]["sha256"] = digest
        (assets / manifest).write_text(json.dumps(record))
        (assets / sums).write_text(f"{digest} *{package}\n")
        self.prepare(error="unexpected archive entries")
        self.assertEqual(list(self.entry.iterdir()), [])

    def test_supervised_space_sums_shared_filesystem(self):
        self.supervised_fixture()
        self.mock_tools("stat")
        self.prepare(late_collision="low-space", error="Not enough free space")
        self.assertEqual(self.requests, [])
        self.prepare()
        self.apply(late_collision="low-space", error="Not enough free space")
        self.assert_public(TAG)

    def test_apply_requires_exact_prepared_files(self):
        names = self.supervised_fixture()
        self.prepare()
        before = self.root_snapshot()
        for name in names:
            with self.subTest(name=name):
                path = self.entry / name
                original = path.read_bytes()
                path.write_bytes(original + b" ")
                self.apply(error="prepared tarball or install changed")
                path.unlink()
                self.apply(error="Missing or extra")
                path.write_bytes(original)
                path.chmod(0o600)
        extra = self.entry / ".partial"
        extra.touch()
        self.apply(error="Missing or extra")
        extra.unlink()
        os.link(path, self.work / "copy")
        self.apply(error="Invalid candidate file")
        path.unlink()
        path.symlink_to(self.work / "copy")
        self.apply(error="Too many levels of symbolic links")
        self.assertEqual(self.root_snapshot(), before)
        self.assertFalse((self.work / "probes").exists())

    def test_apply_binds_tag_architecture_and_store(self):
        self.supervised_fixture()
        self.prepare()
        self.apply(tag="v9.0.3", error="Missing or extra")
        self.apply(arch="aarch64", error="Missing or extra")
        original = self.store.rename(self.work / "old-store")
        shutil.copytree(original, self.store, symlinks=True)
        self.apply(error="prepared tarball or install changed")
        self.assertEqual(os.readlink(self.current), self.base)
        self.assertFalse((self.work / "probes").exists())

    def test_apply_rejects_changed_base_and_missing_link(self):
        self.supervised_fixture()
        self.prepare()
        binary = self.current / "bin/rex-tui"
        original = binary.read_bytes()
        binary.write_text("changed")
        self.apply(error="selected tarball is missing or changed")
        binary.write_bytes(original)
        link = self.bin / "rex-gui"
        link.unlink()
        self.apply(error="handoff is incomplete")
        self.assertFalse(link.is_symlink())
        link.symlink_to(self.current / "bin/rex-gui")
        self.run_installer("--update", tag=NEW_TAG)
        before = self.root_snapshot()
        self.apply(error="selected tarball changed")
        self.assertEqual(self.root_snapshot(), before)

    def test_apply_requires_newer_release_and_both_versions(self):
        self.supervised_fixture(broken=True)
        self.prepare(tag=TAG)
        self.apply(tag=TAG, error="not newer")
        shutil.rmtree(self.entry)
        (self.work / "probes").unlink()
        self.prepare()
        self.apply(error="Could not run rex-tui")
        self.assertEqual(self.packet, "")
        self.assert_public(TAG)

    def prepare_with_rollback(self):
        self.publish(LEGACY_TAG)
        self.run_installer("--tarball", tag=LEGACY_TAG)
        self.supervised_fixture()
        self.prepare()
        self.assertTrue((self.current / ".previous").is_symlink())

    def test_apply_requires_commit_for_this_pair(self):
        self.prepare_with_rollback()
        before = self.root_snapshot()
        for vote in ("veto", "eof", "stale"):
            with self.subTest(vote=vote):
                self.apply(vote=vote, error="No commit permission")
                self.assertTrue(self.packet.startswith("ready-v1 "))
                self.assertEqual(self.root_snapshot(), before)

    def test_apply_refuses_restored_stage_with_matching_inventory(self):
        self.prepare_with_rollback()
        before = self.root_snapshot()

        def restore(base, staged):
            # Keep the authorized release name and rollback link intact.
            for name in (*PAYLOAD, ".payload.sha256"):
                shutil.copy2(base / name, staged / name)
            return "commit"

        self.apply(vote=restore, error="staged tarball changed")
        self.assertEqual(self.renames, [])
        self.assertEqual(self.root_snapshot(), before)

    def test_apply_refuses_group_writable_stage_and_preserves_rollback(self):
        self.prepare_with_rollback()
        previous = os.readlink(self.current / ".previous")
        before = self.root_snapshot()

        def allow_group_writes(_base, staged):
            staged.chmod(0o775)
            return "commit"

        self.apply(vote=allow_group_writes, error="Directory is writable by other users")
        self.assertEqual(self.renames, [])
        self.assertEqual(self.root_snapshot(), before)
        result = self.run_installer("--rollback", tag=None)
        self.assertEqual(self.assert_selected(result, LEGACY_TAG), previous)

    def check_execute_loss(self, client, *, staged_release):
        self.prepare_with_rollback()
        previous = (self.current / ".previous").readlink()

        def remove_execute(base, staged):
            release = staged if staged_release else base
            (release / "bin" / client).chmod(0o600)
            return "commit"

        self.apply(vote=remove_execute, error=f"{client} is no longer executable")
        self.assertEqual(self.renames, [])
        self.assertEqual(os.readlink(self.current), self.base)
        self.assertEqual((self.current / ".previous").readlink(), previous)

    def test_apply_rechecks_staged_gui_execute_permission(self):
        self.check_execute_loss("rex-gui", staged_release=True)

    def test_apply_rechecks_staged_tui_execute_permission(self):
        self.check_execute_loss("rex-tui", staged_release=True)

    def test_apply_rechecks_base_gui_execute_permission(self):
        self.check_execute_loss("rex-gui", staged_release=False)

    def test_apply_rechecks_base_tui_execute_permission(self):
        self.check_execute_loss("rex-tui", staged_release=False)

    def test_apply_rechecks_selection_after_permission(self):
        self.supervised_fixture()
        self.prepare()

        def change_base(_base, _staged):
            self.current.unlink()
            return "commit"

        self.apply(vote=change_base, error="selected tarball changed")
        self.assertFalse(self.current.is_symlink())
        self.assertTrue((self.store / self.base).is_dir())

    def test_rollback_pair_refuses_either_mismatch(self):
        self.supervised_fixture()
        base = os.readlink(self.current)
        self.run_installer("--update", tag=NEW_TAG)
        selected = os.readlink(self.current)
        before = self.root_snapshot()
        self.run_installer("--rollback-pair", "release.aaaaaaaa", base, tag=None, error="selected tarball changed")
        self.run_installer("--rollback-pair", selected, "release.bbbbbbbb", tag=None, error="saved tarball changed")
        self.run_installer("--rollback-pair", selected, base, 'a' * 64, 'b' * 64, tag=None,
                           error="rollback pair changed")
        self.assertEqual(self.root_snapshot(), before)

    def test_update_switches_both_clients_and_rollback_uses_no_network_tools(self):
        self.publish()
        first = self.assert_selected(self.run_installer("--tarball", os_id="fedora"), TAG)
        self.publish(NEW_TAG)
        self.routes[f"{REPO}/releases/latest"] = (302, f"{REPO}/releases/tag/{NEW_TAG}")
        result = self.run_installer("--update", tag=None, os_id="fedora")
        second = self.assert_selected(result, NEW_TAG, previous=first)
        self.assert_rename(second, first)
        for client in ("rex-gui", "rex-tui"):
            result = subprocess.check_output([self.store / first / "bin" / client, "--version"], text=True)
            self.assertEqual(result.strip(), f"{client} {TAG[1:]}")
        result = self.run_installer("--update", tag=NEW_TAG, os_id="fedora")
        self.assertIn(b"already up to date", result.stderr)
        self.assertEqual(self.events, [])
        self.run_installer("--update", tag=TAG, os_id="fedora", error="not newer")
        self.assertEqual(self.events, [])
        for tool in ("curl", "jq", "getconf", "tar", "gzip", "install"):
            (self.tools / tool).unlink()
        result = self.run_installer("--rollback", tag=None, os_id="fedora")
        self.assert_selected(result, TAG)
        self.assert_rename(first, second)
        self.assertEqual(self.requests, [])
        self.run_installer("--rollback", tag=None, os_id="fedora", error="No previous tarball")

    def test_terminal_only_update_and_rollback_keep_the_profile(self):
        self.publish()
        first = self.assert_terminal(self.run_installer("--terminal-only", os_id="fedora"), TAG)
        self.publish(NEW_TAG, gui_broken=True)
        self.routes[f"{REPO}/releases/latest"] = (302, f"{REPO}/releases/tag/{NEW_TAG}")
        result = self.run_installer("--update", tag=None, os_id="fedora")
        second = self.assert_terminal(result, NEW_TAG, previous=first)
        self.assertIn(b"Kept the terminal-only install", result.stderr)
        self.assert_rename(second, first)
        result = self.run_installer(tag=None, os_id="fedora")
        self.assertIn(b"already up to date", result.stderr)
        self.assertIn(b"Kept the terminal-only install", result.stderr)
        self.assertEqual(self.assert_terminal(result, NEW_TAG, previous=first), second)
        self.assertEqual(self.events, [["curl", f"{REPO}/releases/latest"]])
        for tool in ("curl", "jq", "getconf", "tar", "gzip", "install"):
            (self.tools / tool).unlink()
        result = self.run_installer("--rollback", tag=None, os_id="fedora")
        self.assert_terminal(result, TAG)
        self.assert_rename(first, second)
        self.assertEqual(self.requests, [])

    def test_terminal_only_rollback_refuses_a_full_previous_release(self):
        self.publish()
        first = self.assert_terminal(self.run_installer("--terminal-only"), TAG)
        self.publish(NEW_TAG)
        self.assert_terminal(self.run_installer("--update", tag=NEW_TAG), NEW_TAG, previous=first)
        gui = self.store / first / "bin/rex-gui"
        gui.write_text(f"rex-gui {TAG[1:]}\n")
        gui.chmod(0o755)
        payload = self.store / first / ".payload.sha256"
        digest = sha256(gui.read_bytes()).hexdigest()
        payload.write_text(payload.read_text() + f"{digest}  bin/rex-gui\n")
        before = self.root_snapshot()
        for tool in ("curl", "jq", "getconf", "tar", "gzip", "install"):
            (self.tools / tool).unlink()
        self.run_installer("--rollback", tag=None,
                           error="The previous tarball has different clients. Nothing was switched.")
        self.assertEqual(self.root_snapshot(), before)
        self.assertEqual(self.renames, [])
        self.assertEqual(self.requests, [])

    def update_journal(self, phase):
        directory = self.data / '.rex-ox-update-v1'
        directory.mkdir(mode=0o700, exist_ok=True)
        journal = directory / 'transaction.json'
        journal.write_text(json.dumps(dict(schema=1, base='release.11111111', target='release.22222222',
                                           identity='a' * 64, receipt='b' * 64, previous=None,
                                           version='9.0.2', phase=phase)))
        journal.chmod(0o600)
        return journal

    def test_resumed_uninstall_retires_a_proposal_only_for_a_recorded_removal(self):
        self.publish()
        self.run_installer()
        journal = self.update_journal('Proposed')
        other = journal.parent / 'keep'
        other.write_text('Lab Alpha')
        stage = self.interrupt_removal()
        self.assertTrue(journal.is_file())
        self.run_installer('--uninstall', tag=None)
        self.assertFalse(stage.exists())
        self.assert_no_install()
        self.assertFalse(journal.exists())
        self.assertEqual(other.read_text(), 'Lab Alpha')

        self.update_journal('Proposed')
        self.run_installer('--uninstall', tag=None)
        self.assertTrue(journal.is_file())

    def test_uninstall_preserves_another_stores_download_default(self):
        self.publish()
        self.run_installer()
        foreign = (self.data / '.rex-ox-update-v1/fresh.json').read_bytes()
        for interrupted in (False, True):
            with self.subTest(interrupted=interrupted):
                self.set_roots(self.home / f'bin {interrupted}', self.home / f'data {interrupted}')
                self.run_installer()
                marker = self.data / '.rex-ox-update-v1/fresh.json'
                self.assertNotEqual(marker.read_bytes(), foreign)
                marker.write_bytes(foreign)
                if interrupted:
                    self.interrupt_removal()
                self.run_installer('--uninstall', tag=None)
                self.assert_no_install()
                self.assertEqual(marker.read_bytes(), foreign)

    def test_uninstall_retires_only_the_private_update_journal(self):
        self.publish()
        self.run_installer()
        journal = self.update_journal('Installed')
        failed = journal.parent / 'failed-launch.json'
        failed.write_text(json.dumps(dict(current=dict(name='release.22222222', identity='b' * 64, version='9.0.2'),
                                          previous=dict(name='release.11111111', identity='a' * 64, version='9.0.1'))))
        failed.chmod(0o600)
        other = journal.parent / 'keep'
        other.write_text('Lab Alpha')
        self.run_installer('--uninstall', tag=None)
        self.assertFalse(journal.exists())
        self.assertFalse(failed.exists())
        self.assertEqual(other.read_text(), 'Lab Alpha')
        self.run_installer()
        journal.symlink_to(other)
        self.run_installer('--uninstall', tag=None)
        self.assertTrue(journal.is_symlink())
        self.assertEqual(other.read_text(), 'Lab Alpha')

    def test_uninstall_removes_fresh_and_updated_tarballs_offline(self):
        self.publish()
        self.publish(NEW_TAG)
        for update in (False, True):
            with self.subTest(update=update):
                self.set_roots(self.home / f"bin {update}", self.home / f"data {update}")
                first = self.assert_selected(self.run_installer(), TAG)
                if update:
                    self.assert_selected(self.run_installer("--update", tag=NEW_TAG), NEW_TAG, previous=first)
                config = self.home / ".config/rex-gui/settings.json"
                state = self.home / ".local/state/rex-gui/attention.json"
                for file in (config, state):
                    file.parent.mkdir(parents=True, exist_ok=True)
                    file.write_text("Keep this file.\n")
                tools = ("curl", "getconf", "tar", "gzip", "install", "mkdir", "ln")
                for tool in tools:
                    (self.tools / tool).rename(self.tools / (tool + ".disabled"))
                result = self.run_installer("--uninstall", tag=None)
                self.assertIn(b"Removed the one-line tarball install", result.stderr)
                self.assertEqual(self.events, [])
                self.assert_no_install()
                for link in self.destinations().values():
                    self.assertFalse(os.path.lexists(link), link)
                    self.assertTrue(link.parent.is_dir(), link.parent)
                for file in (config, state):
                    self.assertEqual(file.read_text(), "Keep this file.\n")
                for tool in tools:
                    (self.tools / (tool + ".disabled")).rename(self.tools / tool)

    def test_uninstall_preserves_and_names_foreign_files_and_links(self):
        self.publish()
        self.run_installer()
        file = self.bin / "rex-gui"
        link = self.bin / "rex-tui"
        outside = self.work / "other-client"
        outside.write_text("Another client\n")
        for path in (file, link):
            path.unlink()
        file.write_text("Keep this client\n")
        link.symlink_to(outside)
        result = self.run_installer("--uninstall", tag=None)
        for path in (file, link):
            self.assertIn(b"Left " + os.fsencode(path) + b" in place", result.stderr)
        self.assertEqual(file.read_text(), "Keep this client\n")
        self.assertEqual(link.readlink(), outside)
        self.assertEqual(outside.read_text(), "Another client\n")
        self.assertFalse(self.store.exists())
        self.assertEqual(self.events, [])

    def test_terminal_only_uninstall_removes_its_links_and_keeps_foreign_rex_gui(self):
        self.publish()
        self.run_installer("--terminal-only")
        file = self.bin / "rex-gui"
        file.write_text("Keep this file.\n")
        result = self.run_installer("--terminal-only")
        self.assertEqual(file.read_text(), "Keep this file.\n")
        self.assertEqual(result.stdout.decode(), f"rex-tui {TAG[1:]}\n")
        for tool in ("curl", "getconf", "tar", "gzip", "install", "mkdir", "ln"):
            (self.tools / tool).unlink()
        result = self.run_installer("--uninstall", tag=None)
        self.assertIn(b"Left " + os.fsencode(file) + b" in place", result.stderr)
        self.assertEqual(file.read_text(), "Keep this file.\n")
        self.assertFalse(self.store.exists())
        self.assertFalse(os.path.lexists(self.bin / "rex-tui"))
        for name in ("doc/rex-ox/THIRD-PARTY-NOTICES.txt", "licenses/rex-ox/LICENSE"):
            self.assertFalse(os.path.lexists(self.data / name))
        self.assertFalse(os.path.lexists(self.data / DESKTOP.removeprefix("share/")))
        self.assertEqual(self.events, [])

    def test_uninstall_reruns_with_only_the_store_remaining(self):
        self.publish()
        self.run_installer()
        switch = self.store / ".switch.A1b2C3d4"
        switch.mkdir()
        # An incomplete first install can have a root record without a selector.
        self.current.unlink()
        for link in self.destinations().values():
            link.unlink()
        self.bin.rmdir()
        self.run_installer("--uninstall", tag=None)
        self.assert_no_install()
        self.assertFalse(self.bin.exists())
        self.assertEqual(self.events, [])

    def test_uninstall_reruns_after_partial_store_removal(self):
        self.publish()
        self.run_installer()
        release = self.current.readlink()
        stage = self.interrupt_removal()
        for link in self.destinations().values():
            self.assertFalse(os.path.lexists(link), link)
        self.assert_no_install()
        self.assertTrue((stage / "store" / release).is_dir())
        self.assertFalse((stage / "store" / release / ".payload.sha256").exists())
        result = self.run_installer("--uninstall", tag=None)
        self.assertIn(b"Nothing to remove at these roots.", result.stderr)
        self.assert_no_install()
        self.assertFalse(stage.exists())
        self.assertEqual(self.events, [])

    def test_uninstall_reruns_when_the_device_number_changes(self):
        self.publish()
        self.run_installer()
        release = self.current.readlink()
        self.mock_tools("stat", "find")
        # Rewrite the device numbers that stat and find report while recording and on retry.
        stage = self.interrupt_removal(device="51")
        tree = stage / "store"
        record = (stage / ".transaction").read_bytes().split(b"\n", 7)
        self.assertEqual(record[4], str(stage.stat().st_ino).encode())
        self.assertEqual(record[6], str(tree.stat().st_ino).encode())
        file = tree / release / DESKTOP
        entry = f"f {os.getuid()} {file.stat().st_ino} {release}/{DESKTOP}".encode()
        self.assertIn(entry, record[7].split(b"\0"))
        before = self.root_snapshot()
        # A different device among the entries is unsafe, even if the inode still matches.
        result = self.run_installer("--uninstall", tag=None, device="62", find_device="63",
                                    error="has unrecognized entries")
        self.assertIn(os.fsencode(file), result.stderr)
        self.assertEqual(self.root_snapshot(), before)
        self.run_installer("--uninstall", tag=None, device="62")
        self.assertFalse(stage.exists())
        self.assert_no_install()

    def test_install_prunes_a_pending_uninstall(self):
        self.publish()
        for data in (self.data, self.home):
            with self.subTest(data=data):
                self.set_roots(self.home / f"bin {data.name}", data)
                self.run_installer()
                stage = self.interrupt_removal()
                result = self.run_installer("--tarball", keep_stages=True)
                self.assertFalse(stage.exists(), result.stderr.decode())
                self.assertNotIn(b"Rerun --uninstall", result.stderr)
                self.assert_selected(result, TAG)
                self.run_installer("--uninstall", tag=None)
                self.assert_no_install()

    def test_uninstall_clears_empty_unrecognized_wrappers(self):
        stages = (self.data / ".rex-ox-stage.A1b2C3d4", self.data / ".rex-ox-stage.uninstall.A1b2C3d4")
        for stage in stages:
            stage.mkdir(parents=True)
        version = self.native_bin / "version"
        version.write_text(TAG[1:])
        self.run_installer("--uninstall", tag=None, error="sudo apt remove rex-ox")
        self.assertTrue(all(stage.is_dir() for stage in stages))
        version.unlink()
        self.run_installer("--uninstall", tag=None)
        self.assertTrue(all(not stage.exists() for stage in stages))

    def test_uninstall_keeps_unrecognized_stages_with_or_without_a_system_package(self):
        stages = (self.data / ".rex-ox-stage.A1b2C3d4", self.data / ".rex-ox-stage.uninstall.A1b2C3d4")
        for stage in stages:
            (stage / "store").mkdir(parents=True)
            (stage / "store/notes.txt").write_text("Unrelated files\n")
        before = self.root_snapshot()
        for package in (False, True):
            with self.subTest(package=package):
                if package:
                    (self.native_bin / "version").write_text(TAG[1:])
                result = self.run_installer("--uninstall", tag=None,
                                            error="sudo apt remove rex-ox" if package else None)
                if not package:
                    self.assertIn(b"Nothing to remove at these roots.", result.stderr)
                for stage in stages:
                    self.assertIn(b"Left " + os.fsencode(stage) + b" in place", result.stderr)
                self.assertEqual(result.stderr.count(b"Review its contents before removing it."), len(stages))
                self.assertEqual(self.root_snapshot(), before)
                self.assertEqual(self.events, [])

    def test_uninstall_refuses_unrecorded_entries_in_the_live_store(self):
        self.publish()
        self.run_installer()
        notes = self.store / "notes.txt"
        nested = self.current.resolve() / "bin/notes\nsecond line.txt"
        for path in (notes, nested):
            path.write_text("Unrelated files\n")
        before = self.root_snapshot()
        result = self.run_installer("--uninstall", tag=None, error="The store has unrecognized entries.")
        for path in (notes, nested):
            self.assertIn(os.fsencode(path), result.stderr)
        self.assertEqual(self.root_snapshot(), before)
        self.assertEqual(self.events, [])
        for path in (notes, nested):
            path.unlink()
        self.run_installer("--uninstall", tag=None)
        self.assert_no_install()

    def test_uninstall_rechecks_the_live_store_after_writing_the_record(self):
        self.publish()
        self.run_installer()
        self.mock_tools("find")
        before = self.root_snapshot()
        notes = self.store / "late-notes.txt"
        result = self.run_installer("--uninstall", tag=None, late_collision="new-file-after-stage-scan",
                                    error="The store has unrecognized entries. Nothing was removed.")
        self.assertIn(os.fsencode(notes), result.stderr)
        self.assertEqual(notes.read_text(), "Keep these notes.")
        notes.unlink()
        self.assertEqual(self.root_snapshot(), before)
        self.run_installer("--uninstall", tag=None)
        self.assert_no_install()

    def test_uninstall_reports_partial_progress_when_the_moved_store_has_new_entries(self):
        self.publish()
        self.run_installer()
        self.mock_tools("rm")
        result = self.run_installer("--uninstall", tag=None, late_collision="new-file-during-link-removal",
                                    error="has unrecognized entries")
        [trash] = self.data.glob(".rex-ox-stage.uninstall.*")
        notes = trash / "store/late-notes.txt"
        self.assertIn(os.fsencode(notes), result.stderr)
        self.assertIn(os.fsencode(f"Removed the install links and moved the store to {trash}. "
                                  "Move the named entries out, then rerun --uninstall."), result.stderr)
        self.assertNotIn(b"Nothing was removed", result.stderr)
        self.assertFalse(self.store.exists())
        self.assertTrue(all(not os.path.lexists(link) for link in self.destinations().values()))
        self.assertEqual(notes.read_text(), "Keep these notes.")
        self.run_installer("--uninstall", tag=None, error="has unrecognized entries")
        notes.rename(self.work / notes.name)
        self.run_installer("--uninstall", tag=None)
        self.assertFalse(trash.exists())

    def test_uninstall_cleans_up_a_failed_stage_record_write(self):
        self.publish()
        self.run_installer()
        self.mock_tools("find")
        before = self.root_snapshot()
        result = self.run_installer("--uninstall", tag=None, late_collision="during-stage-record",
                                    error="Could not record staging directory")
        self.assertIn(b"Synthetic stage record write failure", result.stderr)
        self.assertEqual(self.root_snapshot(), before)
        self.run_installer("--uninstall", tag=None)
        self.assert_no_install()

    def test_uninstall_accepts_a_release_with_no_remaining_payload_files(self):
        self.publish()
        self.publish(NEW_TAG)
        self.run_installer()
        first = self.current.resolve()
        self.run_installer("--update", tag=NEW_TAG)
        for name in PAYLOAD:
            (first / name).unlink()
        self.assertTrue((first / ".payload.sha256").is_file())
        result = self.run_installer("--uninstall", tag=None)
        self.assertNotIn(b"no file was verified", result.stderr)
        self.assertEqual(self.events, [])
        self.assert_no_install()

    def test_uninstall_refuses_a_changed_payload_file_in_the_live_store(self):
        self.publish()
        self.run_installer()
        payload = self.current.resolve() / DESKTOP
        payload.write_text("User replacement\n")
        before = self.root_snapshot()
        result = self.run_installer("--uninstall", tag=None, error="does not match its record")
        self.assertIn(os.fsencode(DESKTOP), result.stderr)
        self.assertEqual(self.root_snapshot(), before)
        self.assertEqual(self.events, [])

    def test_uninstall_refuses_new_entries_in_a_recorded_removal_stage(self):
        self.publish()
        self.run_installer()
        stage = self.interrupt_removal()
        notes = stage / "store/notes.txt"
        notes.write_text("Unrelated files\n")
        before = self.root_snapshot()
        for mode in ("--uninstall", "--tarball"):
            with self.subTest(mode=mode):
                result = self.run_installer(mode, tag=TAG if mode == "--tarball" else None,
                                            error="has unrecognized entries", keep_stages=True)
                self.assertIn(os.fsencode(notes), result.stderr)
                self.assertEqual(self.root_snapshot(), before)
        notes.unlink()
        self.run_installer("--uninstall", tag=None)
        self.assertFalse(stage.exists())

    def test_uninstall_refuses_a_replacement_file_in_a_recorded_removal_stage(self):
        self.publish()
        self.run_installer()
        release = self.current.readlink()
        stage = self.interrupt_removal()
        file = stage / "store" / release / DESKTOP
        original = self.work / "original launcher"
        file.rename(original)
        file.write_bytes(original.read_bytes())
        self.assertNotEqual(file.stat().st_ino, original.stat().st_ino)
        before = self.root_snapshot()
        result = self.run_installer("--uninstall", tag=None, error="has unrecognized entries")
        self.assertIn(os.fsencode(file), result.stderr)
        self.assertEqual(self.root_snapshot(), before)
        original.replace(file)
        self.run_installer("--uninstall", tag=None)
        self.assertFalse(stage.exists())

    def test_uninstall_keeps_a_replacement_store_inside_a_recorded_stage(self):
        self.publish()
        self.run_installer()
        stage = self.interrupt_removal()
        store = stage / "store"
        original = self.work / "original store"
        store.rename(original)
        store.mkdir()
        (store / "notes.txt").write_text("Unrelated files\n")
        (self.native_bin / "version").write_text(TAG[1:])
        before = self.root_snapshot()
        result = self.run_installer("--uninstall", tag=None, error="sudo apt remove rex-ox")
        self.assertIn(b"Left " + os.fsencode(stage) + b" in place", result.stderr)
        self.assertEqual(self.root_snapshot(), before)
        shutil.rmtree(store)
        original.rename(store)
        self.run_installer("--uninstall", tag=None)
        self.assertFalse(stage.exists())

    def test_uninstall_does_not_copy_or_delete_when_mv_refuses_rename(self):
        self.publish()
        self.run_installer()
        before = self.root_snapshot()
        self.mock_tools("rm")
        result = self.run_installer("--uninstall", tag=None, late_collision="store-rename",
                                    error="Could not move the tarball store")
        self.assertIn(b"Synthetic store rename refusal", result.stderr)
        [event] = self.events
        target = Path(event[1][-1])
        self.assertEqual(event, ["mv", ["--no-copy", "-T", "--", str(self.store), str(target)]])
        self.assertEqual(target.parent.parent, self.data)
        self.assertRegex(target.parent.name, r"^\.rex-ox-stage\.uninstall\.[a-zA-Z0-9]{8}$")
        self.assertEqual(target.name, "store")
        self.assertFalse(target.exists())
        self.assertEqual({p: v for p, v in self.root_snapshot().items() if p.is_relative_to(self.store)},
                         {p: v for p, v in before.items() if p.is_relative_to(self.store)})
        self.run_installer("--uninstall", tag=None)
        self.assert_no_install()
        self.assertFalse(target.parent.exists())

    def test_uninstall_prunes_stages_under_the_home_lock_and_refuses_mounts(self):
        self.set_roots(self.bin, self.home)
        self.publish()
        self.run_installer()
        trash = self.interrupt_removal()
        stale = self.interrupt_install(state_home="relative/state")
        shutil.rmtree(self.bin)
        mount_query = self.tools / "findmnt"
        mount_query.rename(self.tools / "findmnt.real")
        mounts = json.dumps({"filesystems": [{"target": str(trash / "mount")}]})
        mount_query.write_text(f"#!/bin/sh\nprintf '%s\\n' '{mounts}'\n")
        mount_query.chmod(0o755)
        self.run_installer("--uninstall", tag=None, error="Could not rule out mounts")
        self.assertTrue(stale.is_dir())
        self.assertTrue(trash.is_dir())
        (self.tools / "findmnt.real").replace(mount_query)
        result = self.run_installer("--uninstall", tag=None)
        self.assertIn(b"Nothing to remove at these roots.", result.stderr)
        self.assertFalse(stale.exists())
        self.assertFalse(trash.exists())
        self.assertFalse(self.bin.exists())

    def test_uninstall_refuses_locked_roots_invalid_records_and_unsafe_ancestors(self):
        self.publish()
        self.run_installer()
        fd = os.open(self.data, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.run_installer("--uninstall", tag=None, error="Another Rex Ox install is using the data root")
        finally:
            os.close(fd)
        record = self.store / "bin-root"
        record.write_text(str(self.work / "other-bin") + "\n")
        self.run_installer("--uninstall", tag=None, error="different roots or has missing records")
        record.write_text(str(self.bin) + "\n")
        release = self.current.readlink()
        self.current.unlink()
        missing = "release.ABCDEFGH" if release.name != "release.ABCDEFGH" else "release.abcdefgh"
        self.current.symlink_to(missing)
        self.run_installer("--uninstall", tag=None, error="The current tarball release is missing")
        self.current.unlink()
        self.current.symlink_to(release)
        before = self.root_snapshot()
        mount_query = self.tools / "findmnt"
        mount_query.rename(self.tools / "findmnt.real")
        mounts = json.dumps({"filesystems": [{"target": str(self.store / release)}]})
        mount_query.write_text(f"#!/bin/sh\nprintf '%s\\n' '{mounts}'\n")
        mount_query.chmod(0o755)
        self.run_installer("--uninstall", tag=None, error="Could not rule out mounts")
        self.assertEqual(self.root_snapshot(), before)
        (self.tools / "findmnt.real").replace(mount_query)
        parent = self.data / "applications"
        outside = self.work / "other-applications"
        parent.rename(outside)
        parent.symlink_to(outside, target_is_directory=True)
        before = self.root_snapshot()
        self.run_installer("--uninstall", tag=None, error=f"Expected a directory without symlinks at {parent}")
        self.assertEqual(self.root_snapshot(), before)
        self.assertEqual((outside / Path(DESKTOP).name).readlink(), self.current / DESKTOP)
        self.assertEqual(self.events, [])

    def test_uninstall_refuses_settings_or_state_inside_the_store(self):
        self.publish()
        self.run_installer()
        for variable, profile in (("config_home", "rex-gui"), ("state_home", "rex")):
            with self.subTest(variable=variable):
                internal = self.store / variable / profile
                internal.mkdir(parents=True)
                (internal / "fixture.json").write_text("Keep this profile.\n")
                external = self.home / variable
                external.mkdir()
                (external / profile).symlink_to(internal, target_is_directory=True)
                before = self.root_snapshot()
                for path in (internal.parent, external):
                    self.run_installer("--uninstall", tag=None, **{variable: path},
                                       error="contains a settings or state path")
                    self.assertEqual(self.root_snapshot(), before)
                    self.assertEqual(self.events, [])
        settings = self.home / ".config/rex-gui/settings.json"
        settings.parent.mkdir(parents=True)
        settings.symlink_to(self.store / "config_home/rex-gui/fixture.json")
        before = self.root_snapshot()
        self.run_installer("--uninstall", tag=None, error="contains a settings or state path")
        self.assertEqual(self.root_snapshot(), before)
        self.assertEqual(settings.read_text(), "Keep this profile.\n")

    def test_uninstall_refuses_a_relative_state_root(self):
        self.publish()
        self.run_installer()
        before = self.root_snapshot()
        self.run_installer("--uninstall", tag=None, state_home="relative/state",
                           error="XDG_STATE_HOME must be an absolute path")
        self.assertEqual(self.root_snapshot(), before)
        self.run_installer("--uninstall", tag=None, state_home=self.home / "state")
        self.assert_no_install()

    def test_uninstall_checks_both_literal_and_trimmed_state_roots(self):
        self.publish()
        self.run_installer()
        target = self.current.resolve() / DESKTOP
        for suffix in (" ", "\u00a0\t"):
            with self.subTest(suffix=suffix):
                trimmed = self.home / "state root"
                literal = self.home / ("state root" + suffix)
                for state in (trimmed, literal):
                    file = state / "rex/home.json"
                    file.parent.mkdir(parents=True, exist_ok=True)
                    file.symlink_to(target)
                    before = self.root_snapshot()
                    self.run_installer("--uninstall", tag=None, state_home=literal,
                                       error="contains a settings or state path")
                    self.assertEqual(self.root_snapshot(), before)
                    self.assertEqual(file.readlink(), target)
                    self.assertTrue(target.is_file())
                    file.unlink()
        self.run_installer("--uninstall", tag=None)
        self.assert_no_install()

    def test_uninstall_keeps_stage_referenced_by_nested_glyph_link(self):
        self.publish()
        stage = self.interrupt_install()
        target = stage / "payload" / DESKTOP
        content = target.read_bytes()
        config = self.home / "config root"
        glyphs = config / "rex-gui/glyphs"
        glyph = glyphs / "bell.svg"
        glyphs.mkdir(parents=True)
        glyph.symlink_to(target)
        # A profile can link back to itself or share its glyph directory.
        (glyphs / "again").symlink_to(glyphs, target_is_directory=True)
        before = self.root_snapshot()
        for shared in (False, True):
            with self.subTest(shared=shared):
                if shared:
                    shared_glyphs = self.home / "shared glyphs"
                    glyphs.rename(shared_glyphs)
                    glyphs.symlink_to(shared_glyphs, target_is_directory=True)
                self.run_installer("--uninstall", tag=None, config_home=config,
                                   error="contains a settings or state path")
                self.assertEqual(self.root_snapshot(), before)
                self.assertEqual(glyph.readlink(), target)
                self.assertEqual(glyph.read_bytes(), content)

    @unittest.skipIf(os.geteuid() == 0, "root bypasses directory mode bits")
    def test_uninstall_keeps_stage_when_a_profile_ancestor_cannot_be_searched(self):
        self.publish()
        stage = self.interrupt_install()
        target = stage / "payload" / DESKTOP
        content = target.read_bytes()
        private = self.home / "private"
        alias = self.home / "alias"
        alias.symlink_to(Path("private/../config"), target_is_directory=True)
        profile_alias = self.home / "profile alias"
        profile_alias.mkdir()
        (profile_alias / "rex-gui").symlink_to(Path("../private/../config/rex-gui"), target_is_directory=True)
        for config in (private / "config", private / "../config", alias, profile_alias):
            with self.subTest(config=config):
                private.mkdir(exist_ok=True)
                glyph = config / "rex-gui/glyphs/bell.svg"
                glyph.parent.mkdir(parents=True, exist_ok=True)
                if not glyph.is_symlink():
                    glyph.symlink_to(target)
                before = self.root_snapshot()
                old_mode = private.stat().st_mode & 0o777
                private.chmod(0o600)
                try:
                    self.run_installer("--uninstall", tag=None, config_home=config,
                                       error="Cannot search the profile path")
                finally:
                    private.chmod(old_mode)
                self.assertEqual(self.root_snapshot(), before)
                self.assertEqual(glyph.read_bytes(), content)

    def test_uninstall_ignores_its_own_links_inside_a_profile(self):
        profile = self.home / ".config/rex-gui"
        self.set_roots(profile / "bin", profile / "share")
        self.publish()
        self.run_installer()
        settings = profile / "settings.json"
        settings.symlink_to(self.bin / "rex-gui")
        before = self.root_snapshot()
        self.run_installer("--uninstall", tag=None, error="contains a settings or state path")
        self.assertEqual(self.root_snapshot(), before)
        settings.unlink()
        self.run_installer("--uninstall", tag=None)
        self.assert_no_install()

    @unittest.skipIf(os.geteuid() == 0, "root bypasses directory mode bits")
    def test_uninstall_checks_directory_access_before_removing_links(self):
        self.publish()
        self.run_installer()
        applications = self.data / "applications"
        before = self.root_snapshot()
        for path, permissions, message in (
            (self.data, 0o500, "Cannot remove the store from"),
            (self.current.resolve() / "bin", 0o500, "Cannot remove the directory at"),
            (applications, 0o500, "Cannot remove the install link at"),
            (applications, 0o600, "Cannot search the directory at"),
        ):
            with self.subTest(path=path, permissions=permissions):
                mode = path.stat().st_mode & 0o777
                path.chmod(permissions)
                try:
                    self.run_installer("--uninstall", tag=None, error=message)
                    self.assertEqual(self.events, [])
                finally:
                    path.chmod(mode)
                self.assertEqual(self.root_snapshot(), before)
        self.run_installer("--uninstall", tag=None)
        self.assert_no_install()

    def test_uninstall_native_advice_leaves_source_receipt_and_package_alone(self):
        self.publish()
        stage = self.interrupt_install()
        shutil.rmtree(self.bin)
        (self.data / MARKER).write_text('{"schema":1,"kind":"source"}\n')
        for tool in ("apt", "dnf", "sudo"):
            (self.tools / tool).unlink()
        version = self.native_bin / "version"
        version.write_text(TAG[1:])
        before = self.root_snapshot()
        for manager, query in (("apt", "dpkg-query"), ("dnf", "rpm")):
            with self.subTest(manager=manager):
                for state in (("installed", "unpacked") if query == "dpkg-query" else ("installed",)):
                    self.run_installer("--uninstall", tag=None, deb_state=state, error=f"sudo {manager} remove rex-ox")
                    self.assertEqual(self.events, [])
                    self.assertEqual(self.root_snapshot(), before)
                    self.assertEqual(version.read_text(), TAG[1:])
                (self.tools / query).unlink()
        self.assertTrue(stage.is_dir())
        self.assertFalse(self.bin.exists())

    def test_uninstall_finishes_pending_tarball_removal_with_a_system_package(self):
        self.publish()
        self.run_installer()
        stage = self.interrupt_removal()
        stale = self.interrupt_install(state_home="relative/state")
        version = self.native_bin / "version"
        version.write_text(TAG[1:])
        before = self.root_snapshot()
        original_bin = self.bin
        self.set_roots(self.home / "other bin", self.data)
        result = self.run_installer("--uninstall", tag=None, error="sudo apt remove rex-ox")
        self.assertIn(os.fsencode(stage), result.stderr)
        self.set_roots(original_bin, self.data)
        self.assertEqual(self.root_snapshot(), before)
        self.run_installer("--uninstall", tag=None)
        self.assertFalse(stage.exists())
        self.assertFalse(stale.exists())
        self.assertEqual(version.read_text(), TAG[1:])
        self.run_installer("--uninstall", tag=None, error="sudo apt remove rex-ox")
        self.assertEqual(self.events, [])

    def test_uninstall_clears_a_recorded_wrapper_without_its_store_with_a_system_package(self):
        self.publish()
        self.run_installer()
        stage = self.interrupt_removal()
        shutil.rmtree(stage / "store")
        version = self.native_bin / "version"
        version.write_text(TAG[1:])
        self.run_installer("--uninstall", tag=None)
        self.assertFalse(stage.exists())
        self.assertEqual(version.read_text(), TAG[1:])
        self.assertEqual(self.events, [])

    def test_uninstall_refuses_legacy_layout_and_other_options(self):
        self.legacy_fixture(LEGACY_TAG)
        before = self.root_snapshot()
        help_text = self.run_installer("--help", tag=None).stdout
        self.assertIn(b"sh install.sh --uninstall", help_text)
        self.assertIn(b"--terminal-only", help_text)
        self.run_installer("--uninstall", tag=None, error="with --update before running --uninstall")
        self.run_installer("--uninstall", error="cannot be combined with --version")
        self.run_installer("--uninstall", "--tarball", tag=None, error="or --tarball")
        for option in ("--update", "--rollback"):
            self.run_installer(option, "--uninstall", tag=None, error="Choose only one")
        self.assertEqual(self.events, [])
        self.assertEqual(self.root_snapshot(), before)

    def test_terminal_only_refuses_a_full_install_and_bad_combinations(self):
        self.publish()
        self.run_installer()
        before = self.root_snapshot()
        for args in (("--terminal-only",), ("--update", "--terminal-only")):
            with self.subTest(args=args):
                self.run_installer(*args, error="These roots have both Rex Ox clients")
                self.assertEqual(self.root_snapshot(), before)
                self.assertEqual(self.events, [])
        self.run_installer("--update", "--package", "--terminal-only",
                           error="Choose either --package or --terminal-only.")
        self.run_installer("--rollback", "--terminal-only", tag=None, error="Run it without --terminal-only")
        self.run_installer("--uninstall", "--terminal-only", tag=None, error="cannot be combined with --terminal-only")
        self.assertEqual(self.events, [])
        self.assertEqual(self.root_snapshot(), before)
        self.set_roots(self.home / "legacy bin", self.home / "legacy data")
        self.legacy_fixture(LEGACY_TAG)
        before = self.root_snapshot()
        self.run_installer("--terminal-only", error="both Rex Ox clients")
        self.assertEqual(self.events, [])
        self.assertEqual(self.root_snapshot(), before)

    def test_failed_explicit_update_preserves_active_and_previous_tarballs(self):
        self.publish()
        first = self.assert_selected(self.run_installer(), TAG)
        self.publish(NEW_TAG)
        second = self.assert_selected(self.run_installer("--update", tag=NEW_TAG), NEW_TAG, previous=first)
        newer = "v9.0.3"
        self.publish(newer, broken=True)
        self.run_installer("--update", tag=newer, error="Could not run rex-tui --version")
        self.assertEqual(self.renames, [])
        self.publish(newer)
        self.run_installer("--update", tag=newer, late_collision="switch", error="selector rename failure")
        self.assertEqual(self.current.readlink(), Path(second))
        self.assertCountEqual(self.store.glob("release.*"), [self.store / first, self.store / second])
        self.assert_selected(self.run_installer("--rollback", tag=None), TAG)

    def test_interrupted_switch_keeps_only_one_rollback_on_the_next_run(self):
        newer = "v9.0.3"
        for tag in (TAG, NEW_TAG, newer):
            self.publish(tag)
        for rerun in (False, True):
            with self.subTest(rerun=rerun):
                self.set_roots(self.home / f"bin {rerun}", self.home / f"data {rerun}")
                first = self.assert_selected(self.run_installer(), TAG)
                second = self.assert_selected(self.run_installer("--update", tag=NEW_TAG), NEW_TAG, previous=first)
                self.run_installer("--update", tag=newer, late_collision="after-switch", error="")
                third = self.current.readlink().name
                self.assertNotIn(third, (first, second))
                self.assertTrue((self.store / first).is_dir())
                if rerun:
                    result = self.run_installer("--update", tag=newer)
                    self.assertEqual(self.assert_selected(result, newer, previous=second), third)
                    self.assertEqual(self.assert_selected(self.run_installer("--rollback", tag=None), NEW_TAG), second)
                else:
                    self.mock_tools("rm")
                    result = self.run_installer("--rollback", tag=None, refuse_remove=self.store / first)
                    self.assertIn(b"Could not remove the unused tarball", result.stderr)
                    self.assertTrue((self.store / first).is_dir())
                    self.assertEqual(self.current.readlink(), Path(second))
                self.run_installer("--rollback", tag=None, error="No previous tarball")

    def test_plain_rerun_keeps_the_previous_release_and_refuses_an_older_one(self):
        self.publish()
        self.publish(NEW_TAG)
        first = self.assert_selected(self.run_installer(), TAG)
        second = self.assert_selected(self.run_installer(tag=NEW_TAG), NEW_TAG, previous=first)
        self.run_installer(tag=TAG, error="Rex Ox 9.0.1 is not newer than the installed version (9.0.2).")
        self.assertEqual(self.events, [])
        self.assertEqual(self.current.readlink(), Path(second))
        self.assertEqual(self.assert_selected(self.run_installer("--rollback", tag=None), TAG), first)

    def test_rerun_removes_a_stage_left_by_a_killed_install(self):
        self.publish()
        stage = self.interrupt_install()
        unrelated = self.data / ".rex-ox-stage.A1b2C3d4"
        unrelated.mkdir()
        notes = unrelated / "notes"
        notes.write_text("Keep this file.\n")
        result = self.run_installer(keep_stages=True)
        self.assert_public(TAG)
        self.assertIn(os.fsencode(unrelated), result.stderr)
        self.assertFalse(os.path.lexists(stage))
        self.assertEqual(notes.read_text(), "Keep this file.\n")

    def test_install_update_and_rollback_keep_a_recorded_stage_with_a_relative_state_root(self):
        self.publish()
        self.publish(NEW_TAG)
        stage = self.interrupt_install()

        def stage_snapshot():
            return {path: value for path, value in self.root_snapshot().items() if path.is_relative_to(stage)}

        before = stage_snapshot()

        def run_with_relative_state(mode, tag):
            result = self.run_installer(mode, tag=tag, state_home="relative/state", keep_stages=True)
            self.assertIn(os.fsencode(f"Left {stage} in place: XDG_STATE_HOME is relative."), result.stderr)
            self.assertEqual(stage_snapshot(), before)
            return result

        first = self.assert_selected(run_with_relative_state("--tarball", TAG), TAG)
        self.assert_selected(run_with_relative_state("--update", NEW_TAG), NEW_TAG, previous=first)
        self.assertEqual(self.assert_selected(run_with_relative_state("--rollback", None), TAG), first)
        self.run_installer("--uninstall", tag=None, state_home=self.home / "state")
        self.assertFalse(stage.exists())
        self.assert_no_install()

    def test_rollback_refuses_changed_previous_tarball(self):
        self.publish()
        first = self.assert_selected(self.run_installer(), TAG)
        self.publish(NEW_TAG)
        second = self.assert_selected(self.run_installer("--update", tag=NEW_TAG), NEW_TAG, previous=first)
        (self.store / first / "bin/rex-tui").write_text("Changed previous client\n")
        self.run_installer("--rollback", tag=None, error="previous tarball has missing or changed files")
        self.assertEqual(self.renames, [])
        self.assertEqual(self.current.readlink(), Path(second))

    def test_explicit_tarball_update_requires_an_existing_install(self):
        self.run_installer("--update", tag=None, error="No intact one-line tarball install")
        self.assertEqual(self.events, [])
        self.assert_no_install()

    def test_broken_replacement_leaves_old_release_selected(self):
        self.publish()
        first = self.assert_selected(self.run_installer(), TAG)
        self.publish(NEW_TAG, broken=True)
        self.run_installer(tag=NEW_TAG, error="Could not run rex-tui --version")
        self.assertEqual(self.renames, [])
        self.assertEqual(self.current.readlink(), Path(first))
        self.assertEqual(list(self.store.glob("release.*")), [self.store / first])
        self.assertIn(TAG[1:], (self.bin / "rex-tui").read_text())
        self.assertIn(TAG, (self.data / DESKTOP.removeprefix("share/")).read_text())

    def legacy_fixture(self, tag):
        def seal(path, body, mode=0o400):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(body if isinstance(body, str) else json.dumps(body))
            path.chmod(mode)

        self.bin.mkdir()
        self.data.mkdir()
        legacy = self.bin / LEGACY_STORE
        legacy.mkdir(mode=0o700)
        key, view_id, arch = "a" * 32, "b" * 32, "x86_64"
        obj, view, origin = legacy / f"object-{key}", legacy / f"view-{view_id}", legacy / f"origin-{key}"
        marker = dict(schema=2, kind="tarball", bin=str(self.bin), data=str(self.data))
        floor = dict(version=tag[1:], digest="c" * 64)
        seal(view / "receipt.json", dict(install=marker, object=key, floor=floor, arch=arch, undo=None, confirm=None))
        (view / "payload").symlink_to(f"../object-{key}")
        members = (*PAYLOAD, "share/doc/rex-ox/README.md", "share/doc/rex-ox/CHANGELOG.md")
        for name in members:
            seal(obj / name, "Legacy fixture\n", 0o500 if name.startswith("bin/") else 0o400)
        files = {name: sha256((obj / name).read_bytes()).hexdigest() for name in members}
        seal(obj / ".files.json", dict(**floor, arch=arch, files=files))

        # Migration owns these names, but must not interpret the old proofs or execute recovery code.
        for path in (origin / "origin-manifest-v1.json", origin / "origin-manifest-v1.sigstore.json",
                     legacy / f"admitted-{key}.json", legacy / ("floor-" + "d" * 64 + ".json")):
            seal(path, {})
        seal(legacy / "recovery-v1.sh", "#!/bin/sh\nexit 99\n", 0o500)
        for path in legacy.rglob("*"):
            if not path.is_symlink() and path.is_dir():
                path.chmod(0o500)
        seal(legacy / "enrollment-v1.json", {})
        (legacy / "current").symlink_to(view.name)
        for name, link in self.destinations().items():
            link.parent.mkdir(parents=True, exist_ok=True)
            link.symlink_to(legacy / "current/payload" / name)
        for root in (self.bin, self.data):
            seal(root / MARKER, marker, 0o600)
        return legacy

    def root_snapshot(self):
        return {path: (path.lstat().st_mode, path.readlink() if path.is_symlink() else
                       path.read_bytes() if path.is_file() else None)
                for root in (self.bin, self.data) if os.path.lexists(root) for path in (root, *root.rglob("*"))}

    def test_adopts_legacy_tarballs_on_native_distros(self):
        tag = "v1.2.0"
        self.publish(tag)
        for old_tag, os_id in ((LEGACY_TAG, "ubuntu"), (tag, "fedora")):
            with self.subTest(old_tag=old_tag, os_id=os_id):
                self.set_roots(self.home / f"bin {old_tag} %", self.home / f"data {old_tag} %")
                legacy = self.legacy_fixture(old_tag)
                if old_tag == tag:
                    before = self.root_snapshot()
                    self.run_installer("--update", tag=LEGACY_TAG, os_id=os_id, error="not newer")
                    self.assertEqual(self.events, [])
                    self.assertEqual(self.root_snapshot(), before)
                (self.bin / "rex-tui").unlink()
                result = self.run_installer("--update", tag=tag, os_id=os_id,
                                            data_override=self.data.relative_to(self.work))
                self.assertIn(b"no previous version", result.stderr)
                first = self.assert_selected(result, tag)
                self.assertFalse(legacy.exists())
                self.assertFalse((self.data / '.rex-ox-update-v1/fresh.json').exists())
                self.assertFalse((self.data / MARKER).exists())
                self.assertCountEqual(self.bin.iterdir(), [self.bin / "rex-gui", self.bin / "rex-tui"])
                self.run_installer("--rollback", tag=None, error="No previous tarball")
                self.assertEqual(self.events, [])
                self.publish()
                self.assert_selected(self.run_installer("--update", os_id=os_id), TAG, previous=first)
                self.assertEqual(self.assert_selected(self.run_installer("--rollback", tag=None), tag), first)
                self.assertEqual(self.requests, [])

    def test_adoption_refuses_conflicting_last_destination(self):
        legacy = self.legacy_fixture(LEGACY_TAG)
        last = self.destinations()["share/licenses/rex-ox/LICENSE"]
        last.unlink()
        last.symlink_to(legacy / "current/payload/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt")
        before = self.root_snapshot()
        self.run_installer("--update", tag=None, os_id="ubuntu", error=str(last))
        self.assertEqual(self.events, [])
        self.assertEqual(self.root_snapshot(), before)

    def adopt_and_get_quarantine(self):
        self.publish()
        result = self.run_installer("--update", os_id="ubuntu")
        self.assert_selected(result, TAG)
        stores = list(self.bin.glob(".rex-ox-retired.*/store"))
        self.assertEqual(len(stores), 1, "The old store should have been left in quarantine")
        self.assertIn(os.fsencode(stores[0]), result.stderr)
        return stores[0]

    def test_unknown_file_is_left_in_quarantine(self):
        legacy = self.legacy_fixture(LEGACY_TAG)
        (legacy / "local-notes.txt").write_text("Keep this file.\n")
        retired = self.adopt_and_get_quarantine()
        self.assertEqual((retired / "local-notes.txt").read_text(), "Keep this file.\n")

    def test_changed_legacy_payload_is_left_in_quarantine(self):
        legacy = self.legacy_fixture(LEGACY_TAG)
        [member] = list(legacy.glob("object-*/share/licenses/rex-ox/LICENSE"))
        member.chmod(0o600)
        member.write_text("Keep this local copy.\n")
        member.chmod(0o400)
        preserved = self.adopt_and_get_quarantine() / member.relative_to(legacy)
        self.assertEqual(preserved.read_text(), "Keep this local copy.\n")
        self.assertEqual(preserved.parent.stat().st_mode & 0o777, 0o500)

    def test_incomplete_enrollment_requires_original_recovery(self):
        legacy = self.bin / LEGACY_STORE
        legacy.mkdir(mode=0o700, parents=True)
        self.data.mkdir()
        (legacy / "enrollment-preparation-v1.json").touch(mode=0o400)
        before = self.root_snapshot()
        self.run_installer("--update", tag=None, os_id="ubuntu", error="--recover")
        self.assertEqual(self.events, [])
        self.assertEqual(self.root_snapshot(), before)

    def test_interrupted_adoption_resumes_mixed_links_and_partial_marker_cleanup(self):
        names = self.publish()
        legacy = self.legacy_fixture("v1.2.0")
        self.run_installer("--update", os_id="fedora", late_collision="after-retarget", error="")
        self.assertEqual(self.requests, [asset_url(TAG, name) for name in names])
        selected = self.current.readlink().name
        self.assertEqual((self.bin / "rex-gui").readlink(), self.current / "bin/rex-gui")
        self.assertEqual((self.bin / "rex-tui").readlink(), legacy / "current/payload/bin/rex-tui")
        self.assertTrue((self.bin / "rex-gui").is_file())
        self.assertTrue((self.bin / "rex-tui").is_file())
        [binding] = list(self.current.glob(".adopted-from-*"))
        binding.unlink()
        before = self.root_snapshot()
        self.run_installer("--update", os_id="fedora", error="existing Rex Ox install records")
        self.assertEqual(self.events, [])
        self.assertEqual(self.root_snapshot(), before)
        binding.touch(mode=0o600)

        self.mock_tools("rm")
        self.run_installer("--update", os_id="fedora", late_collision="after-first-marker", error="")
        self.assertEqual(self.requests, [])
        self.assert_public(TAG)
        self.assertTrue(legacy.is_dir())
        markers = (self.bin / MARKER, self.data / MARKER)
        self.assertEqual(sum(path.is_file() for path in markers), 1)

        result = self.run_installer("--update", os_id="fedora")
        self.assertEqual(self.requests, [])
        self.assertEqual(self.assert_selected(result, TAG), selected)
        for path in (legacy, *markers):
            self.assertFalse(os.path.lexists(path), path)

    def test_strict_install_records_refuse(self):
        self.bin.mkdir()
        self.data.mkdir()
        for root in (self.bin, self.data):
            for name in (MARKER, LEGACY_STORE):
                with self.subTest(root=root.name, record=name):
                    record = root / name
                    if name == MARKER:
                        record.write_text('{"schema":1,"kind":"source"}\n')
                        record.chmod(0o600)
                    else:
                        record.symlink_to("missing-store")
                    before = self.root_snapshot()
                    flags = ("--tarball",) if record == self.data / MARKER else ()
                    self.run_installer(*flags, tag=None, os_id="fedora", error="roots")
                    self.assertEqual(self.events, [])
                    self.assertEqual(self.root_snapshot(), before)
                    record.unlink()

    def test_late_collision_is_not_replaced(self):
        self.publish()
        self.mock_tools("ln")
        for step, error in (("download", "Rex Ox files already exist"),
                            ("link", "Could not install the link")):
            with self.subTest(step=step):
                self.run_installer(late_collision=step, error=error)
                file = self.bin / "rex-gui"
                self.assertEqual(file.read_text(), "Do not replace this file.\n")
                self.assertFalse(os.path.lexists(self.current))
                self.assertEqual(self.renames, [])
                file.unlink()
                self.bin.rmdir()

    def test_new_link_directory_rejects_other_writers_even_with_the_sticky_bit(self):
        self.publish()
        mkdir = self.tools / "mkdir"
        mkdir.rename(self.tools / "mkdir.real")
        mkdir.write_text("""#!/bin/sh
mkdir.real "$@" || exit 1
if [ "$2" = "$XDG_DATA_HOME/applications" ]; then chmod 1777 -- "$2"; fi
""")
        mkdir.chmod(0o755)
        apps = self.data / "applications"
        self.run_installer("--tarball", error=f"Choose a user-owned directory that other users cannot write: {apps}")
        self.assertFalse(os.path.lexists(apps / Path(DESKTOP).name))
        self.assertFalse(os.path.lexists(self.current))

    def test_umask_cannot_make_created_roots_group_writable(self):
        self.publish()
        self.assert_selected(self.run_installer(umask=0o002), TAG)
        for root in (self.bin, self.data, self.data / "applications"):
            self.assertEqual(root.stat().st_mode & 0o022, 0)

    def test_rerun_repairs_modified_payload(self):
        self.publish()
        first = self.assert_selected(self.run_installer(), TAG)
        (self.bin / "rex-gui").write_text("Damaged client\n")
        second = self.assert_selected(self.run_installer(), TAG)
        self.assertNotEqual(second, first)
        self.assert_rename(second, first)

    def test_rerun_repairs_missing_desktop_file_and_receipt_line(self):
        self.publish()
        first = self.assert_selected(self.run_installer(), TAG)
        release = self.store / first
        (release / DESKTOP).unlink()
        receipt = release / ".payload.sha256"
        receipt.write_text("".join(line for line in receipt.read_text().splitlines(keepends=True)
                                   if not line.rstrip().endswith(DESKTOP)))
        second = self.assert_selected(self.run_installer(), TAG)
        self.assertNotEqual(second, first)
        self.assert_rename(second, first)

    def test_install_roots_cannot_overlap_file_destinations(self):
        self.bin = self.data / DESKTOP.removeprefix("share/") / "bin"
        self.run_installer(error="The bin root overlaps an install file")
        self.assertEqual(self.requests, [])
        self.assert_no_install()

    def test_tarball_honors_an_existing_root_lock(self):
        self.publish()
        self.data.mkdir()
        fd = os.open(self.data, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.run_installer(error="Another Rex Ox install is using the data root")
        finally:
            os.close(fd)
        self.assert_no_install()

    def test_failed_download_write_names_the_directory(self):
        manifest, _, _ = self.publish()
        self.routes[asset_url(TAG, manifest)] = (23, "")
        self.run_installer(error=f"Could not save {manifest} in {self.work.resolve()}. Check that it has free space.")
        self.assert_no_install()

    def test_redirect_allowlist(self):
        manifest, sums, package = self.publish()
        start = asset_url(TAG, manifest)
        for destination in ("https://example.invalid/manifest",
                            "https://objects.githubusercontent.com.example.invalid/manifest",
                            "http://release-assets.githubusercontent.com/manifest",
                            "https://objects.githubusercontent.com/manifest#fragment"):
            with self.subTest(destination=destination):
                self.routes[start] = (302, destination)
                self.run_installer(error=f"Could not download {manifest}")
                self.assertEqual(self.requests, [start])
                self.assert_no_install()
        release_assets = "https://release-assets.githubusercontent.com/fixture"
        objects = "https://objects.githubusercontent.com/fixture"
        self.routes[start] = (302, release_assets)
        self.routes[release_assets] = (307, objects)
        self.routes[objects] = (200, str(self.work / TAG / manifest))
        self.assert_selected(self.run_installer(tag=None), TAG)
        self.assertEqual(self.requests, [f"{REPO}/releases/latest", start, release_assets, objects,
                                         asset_url(TAG, sums), asset_url(TAG, package)])


def run_coordinator(binary, test, arch, *options):
    # A separate test process keeps the mock transport and profile private to this install.
    fixture = InstallTests()
    try:
        fixture.setUp()
        for tag in (TAG, NEW_TAG, 'v9.0.3', 'v9.0.4'):
            fixture.publish(tag, arch=arch)
        symlinked = '--symlinked-home' in options
        if symlinked:
            fixture.use_symlinked_home()
        fixture.run_installer('--tarball', arch=arch, default_roots=symlinked)
        if '--renumber' in options:
            stat = fixture.tools / 'stat'
            stat.unlink()
            stat.write_text('''#!/bin/sh
if [ "$1" = -c ] && [ "$2" = '%d:%i' ]; then
    shift 2
    exec "$STAT" -c "$(cat "$HOME/device"):%i" "$@"
fi
exec "$STAT" "$@"
''')
            stat.chmod(0o755)
            (fixture.home / 'device').write_text('51')
        saved = fixture.work / 'install.sh'
        saved.write_bytes(fixture.installer)
        env = dict(fixture.env, REX_TEST_INSTALLER=str(saved), XDG_DATA_HOME=str(fixture.data))
        result = subprocess.run([binary, '--exact', test, '--nocapture'], env=env, cwd=fixture.work,
                                stdout=subprocess.PIPE, timeout=90, check=True)
        fixture.assertIn(b'1 passed', result.stdout)
    finally:
        fixture.doCleanups()


class InstallerShard(unittest.TestLoader):
    def __init__(self, shard):
        super().__init__()
        self.index, self.count = map(int, shard.split('/'))
        if not 1 <= self.index <= self.count:
            raise ValueError('Choose an installer test shard from 1 through the shard count.')

    def getTestCaseNames(self, testCaseClass):
        names = super().getTestCaseNames(testCaseClass)
        return names[self.index - 1::self.count]


if __name__ == "__main__":
    if sys.argv[1:2] == ['--coordinator']:
        run_coordinator(*sys.argv[2:])
    elif sys.argv[1:2] == ['--shard']:
        unittest.main(testLoader=InstallerShard(sys.argv[2]), argv=[sys.argv[0], *sys.argv[3:]])
    else:
        unittest.main()
