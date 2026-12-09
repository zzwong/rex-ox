#!/usr/bin/env bash
# Exercise the release wrappers without an engine, network, package manager or Rex.
set -eu
exec python3 -I -B - "$(dirname -- "$0")" "$@" <<'PY'
import io
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest

SCRIPTS = Path(sys.argv.pop(1)).resolve()
VERSION, COMMIT = "0.0.0", "abcdef0"
ARCHES = {"amd64": ("x86_64", 62), "arm64": ("aarch64", 183)}
RPM_ABIS = {"amd64": "libc6,x86-64", "arm64": "libc6,AArch64"}
BASES = {
    "amd64": "docker.io/library/ubuntu:24.04@sha256:9a04f13b3f80ef056361e30868593b1cfd2279fe19e4081cb93a90bf56819d6a",
    "arm64": "docker.io/library/ubuntu@sha256:0441d7a15b4d567b3e581c598cea45bd2f38cb2834c3b706550c8bebf075064f",
}
PINS = {
    "amd64": ["5edbd023e837b88cc376b547ac0c8408091930ba61cb941e5b429da1e22a19ac",
              "302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f"],
    "arm64": ["8668f9a895c444e18c6df83094e290cdb920c5ae7cbc92eb4d3e12fc10d05cea",
              "cfaf772e5aeb287a3ed871efe7cdea42ef73829888110de8047df97567486535"],
}
LIBRARIES = ("libEGL.so.1 libvulkan.so.1 libwayland-client.so.0 libwayland-egl.so.1 "
             "libX11-xcb.so.1 libXcursor.so.1 libXi.so.6 libfontconfig.so.1")
README = "share/doc/rex-ox/README.md"
LEGAL = ("share/licenses/rex-ox/LICENSE", "share/doc/rex-ox/THIRD-PARTY-NOTICES.txt")

# An allowlisted PATH prevents an unstubbed guest command from reaching the host.
STUB = r'''
import json
import os
from pathlib import Path
import shutil
import sys

cmd, *args = sys.argv[1:]
env = os.environ
root = Path(env["STUB_ROOT"])
guest = root / "guest"

def log(*call):
    with (root / "calls").open("a") as f:
        print(json.dumps(call), file=f)


def real(tool, argv):
    os.execv(env["REAL_" + tool], [tool, *argv])


log(cmd, *args)
if cmd in ("docker", "podman"):
    if args[0] == "build":
        print("synthetic-image")
    elif args[0] == "run":
        # Execute the actual entrypoint from stdin with the same stubs.
        i = args.index("synthetic-image")
        assert args[i + 1] == "bash", args
        os.execv("/bin/bash", args[i + 1:])
    else:
        raise AssertionError(args)
elif cmd == "uname":
    assert args == ["-m"], args
    print(env["STUB_UNAME"])
elif cmd == "dpkg":
    print({"--print-architecture": env["STUB_DPKG"],
           "--print-foreign-architectures": env.get("STUB_FOREIGN", "")}[args[0]])
elif cmd == "curl":
    option = "--output" if "--output" in args else "-o"
    shutil.copyfile(env["STUB_BLOB"], args[args.index(option) + 1])
    sys.exit(int(env.get("STUB_DOWNLOAD_STATUS", 0)))
elif cmd == "sha256sum":
    pin, name = sys.stdin.read().rstrip("\n").split(maxsplit=1)
    log("hash-input", name, pin)
    assert args in (["--check", "--status"], ["-c", "-"]), args
    if args == ["--check", "--status"]:
        expected = env["STUB_BLOB" if name == "archive.tar.gz" else "STUB_ELF"]
        assert Path(name).read_bytes() == Path(expected).read_bytes()
    sys.exit(name == env.get("STUB_BAD_HASH"))
elif cmd == "ln":
    if env.get("STUB_PUBLISH_RACE"):
        Path(args[-1]).symlink_to("missing")
    real(cmd, args)
elif cmd == "python3":
    os.execv(sys.executable, [sys.executable, *args])
elif cmd in ("tar", "readelf"):
    real(cmd, args)
elif cmd == "rm":
    if env.get("STUB_SCRATCH_REMOVE_FAIL") and Path(args[-1]).name.startswith("rex-package."):
        sys.exit(39)
    real(cmd, args)
elif cmd == "qemu-aarch64":
    assert args == ["--version"], args
    print("synthetic QEMU")
elif cmd == "env":
    # Stop at the first client version probe. No client or server can run.
    sys.exit(73)
elif cmd == "useradd":
    assert args == ["--no-create-home", "--shell", "/bin/sh", "rex-smoke"], args
elif cmd == "runuser":
    if args[:3] == ["-u", "nobody", "--"]:
        scratch = Path(next(arg.removeprefix("TMPDIR=") for arg in args if arg.startswith("TMPDIR=")))
        lab = scratch / "rex-lab" / "rpm-installed"
        if any(a.endswith("/check-installed-prompts.sh") for a in args):
            lab.mkdir(parents=True)
            sys.exit(int(env["STUB_PROMPT_STATUS"]))
        assert args[-5:-2] == ["-I", "-B", str(guest / "scripts/../tools/lab/lab.py")], args
        assert args[-2] == "rpm-installed" and args[-1] in ("down", "check"), args
        assert lab.is_dir(), args
        sys.exit(39 if args[-1] == env.get("STUB_LAB_FAIL") else 0)
    assert args[:3] == ["-u", "rex-smoke", "--"], args
elif cmd in ("dnf", "rpm", "ldconfig", "install"):
    files = root / "payload"
    db = root / "rpm-installed"
    legal = env.get("STUB_LEGAL", "").split()
    if cmd == "dnf":
        if "install" in args:
            if args[-1].endswith(".rpm"):
                shutil.copytree(files, guest / "usr", dirs_exist_ok=True)
                db.touch()
        elif args[-3:] == ["remove", "--noautoremove", "rex-ox"]:
            if not env.get("STUB_RPM_DB_RESIDUAL"):
                db.unlink()
            for path in files.rglob("*"):
                if path.is_file() and str(path.relative_to(files)) != env.get("STUB_RESIDUAL"):
                    (guest / "usr" / path.relative_to(files)).unlink()
            # Report a late failure while leaving the database and payload clean.
            if env.get("STUB_DNF_REMOVE_FAIL"):
                print("Synthetic DNF remove failure", file=sys.stderr)
                sys.exit(39)
        else:
            raise AssertionError(args)
    elif cmd == "rpm":
        if args == ["--eval", "%{_arch}"]:
            print(env.get("STUB_RPM_ARCH", env["STUB_UNAME"]))
        elif args[0] == "-qa":
            if db.exists():
                print("rex-ox")
        elif args[:2] == ["-q", "rex-ox"]:
            assert db.exists()
            print(env["STUB_NEVRA"])
        elif args[0] == "-q":
            assert "mesa-vulkan-drivers" in args, args
        elif args[:3] == ["-qp", "--qf", r"%{NAME}-%{VERSION}-%{RELEASE}.%{ARCH}\n"]:
            print(env["STUB_NEVRA"])
        elif args[:3] == ["-qp", "--qf", r"[%{FILEMODES:perms}\t%{FILENAMES}\n]"]:
            for path in sorted(files.rglob("*")):
                if path.is_file():
                    print(f"-rw-r--r--\t{guest}/usr/{path.relative_to(files)}")
        elif args[:2] == ["-qp", "--licensefiles"]:
            print(*(guest / "usr" / name for name in legal), sep="\n")
        elif args[:3] == ["-qp", "--qf", r"License: %{LICENSE}\n"]:
            print("License: Synthetic")
        elif args[0] == "--root" and "--excludedocs" in args:
            for name in legal:
                dest = Path(args[1]) / "usr" / name
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(files / name, dest)
        else:
            raise AssertionError(args)
    elif cmd == "ldconfig":
        assert args == ["-p"], args
        for lib in env["STUB_LIBRARIES"].split():
            print(f"{lib} ({env['STUB_LIBRARY_ABI']}) => /lib64/{lib}")
    else:
        if "-o" in args:
            i = args.index("-o")
            assert args[i + 1] == "nobody", args
            del args[i:i + 2]
        real(cmd, args)
elif cmd not in ("appstreamcli", "desktop-file-validate"):
    raise AssertionError(cmd)
'''


def elf(arch, kind=2):
    return struct.pack("<16sHHIQQQIHHHHHH", b"\x7fELF\x02\x01\x01", kind, ARCHES[arch][1],
                       1, 0, 0, 0, 0, 64, 0, 0, 0, 0, 0)


class RuntimeInputs(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="rex-runtime-inputs.", dir=os.getenv("TMPDIR") or "/var/tmp")
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name).resolve()
        self.guest = self.root / "guest"
        self.tmp = self.root / "tmp"
        self.bin = self.root / "bin"
        home = self.root / "home"
        for path in (home, self.tmp, self.bin, self.guest):
            path.mkdir()
        self.env = {"PATH": str(self.bin), "HOME": str(home), "TMPDIR": str(self.tmp), "LC_ALL": "C",
                    "STUB_ROOT": str(self.root), "STUB_UNAME": "x86_64", "STUB_DPKG": "amd64",
                    "TEST_PYTHON": sys.executable}
        self.write("stub.py", STUB.encode())
        stub = self.write("stub", b'#!/bin/sh\nexec "$TEST_PYTHON" -I -B "$STUB_ROOT/stub.py" "${0##*/}" "$@"\n', True)
        real_commands = "bash awk chmod cmp grep gzip mkdir mktemp od realpath dirname sed tail sleep"
        logged_commands = {"ln", "tar", "install", "readelf", "rm"}
        for cmd in set(real_commands.split()) | logged_commands:
            path = shutil.which(cmd)
            self.assertIsNotNone(path, f"Missing test prerequisite: {cmd}")
            if cmd in logged_commands:
                self.env["REAL_" + cmd] = path
            else:
                (self.bin / cmd).symlink_to(path)
        stub_commands = ("docker podman uname dpkg curl sha256sum python3 qemu-aarch64 env useradd "
                         "runuser dnf rpm ldconfig appstreamcli desktop-file-validate")
        for cmd in set(stub_commands.split()) | logged_commands:
            (self.bin / cmd).symlink_to(stub)

    def write(self, name, data=b"synthetic\n", executable=False):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        if executable:
            path.chmod(0o755)
        return path

    def archive(self, path, files):
        with tarfile.open(path, "w:gz") as archive:
            for name, data in files.items():
                member = tarfile.TarInfo(name)
                member.mode = 0o755
                member.size = len(data)
                archive.addfile(member, io.BytesIO(data))
        return path

    def invoke(self, script, *args, status=0, message="", **env):
        log = self.root / "calls"
        log.unlink(missing_ok=True)
        result = subprocess.run(["/bin/bash", SCRIPTS / script, *map(str, args)], cwd=self.root,
                                env=self.env | env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                text=True, timeout=15)
        self.calls = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
        self.assertEqual(result.returncode, status, f"{result.stdout}\nCalls: {self.calls}")
        if message:
            self.assertIn(message, result.stdout)
        return result.stdout

    def calls_for(self, cmd):
        return [call[1:] for call in self.calls if call[0] == cmd]

    def no_calls(self, *commands):
        self.assertFalse({call[0] for call in self.calls}.intersection(commands), self.calls)

    def package(self, arch, other_client=None):
        name = f"rex-ox-{VERSION}-linux-{ARCHES[arch][0]}"
        return self.archive(self.root / f"{name}.tar.gz", {
            f"{name}/bin/rex-gui": elf(arch), f"{name}/bin/rex-tui": elf(other_client or arch),
        })

    def target(self, arch):
        return f"{ARCHES[arch][0]}-unknown-linux-gnu"

    def guest_arch(self, arch):
        return {"STUB_UNAME": ARCHES[arch][0], "STUB_DPKG": arch}

    def build_args(self, platform, mode, arch):
        return ["build", "--quiet", "--platform", f"linux/{platform}", "--build-arg", f"base={BASES[platform]}",
                "--build-arg", f"mode={mode}", "--build-arg", f"guest={arch}", "-f",
                str(SCRIPTS / "../packaging/linux/Dockerfile.smoke"), str(SCRIPTS / "../packaging/linux")]

    def test_native_prepare_and_run(self):
        script = "test-linux-package-runtime.sh"
        for arch, engine in (("amd64", "docker"), ("arm64", "podman")):
            with self.subTest(arch=arch):
                env = self.guest_arch(arch) | {"CONTAINER_ENGINE": engine}
                build = self.build_args(arch, "native", arch)
                self.invoke(script, "--native", "--prepare", self.target(arch), message="synthetic-image", **env)
                self.assertEqual(self.calls_for(engine), [build])
                self.no_calls("curl", "qemu-aarch64", "useradd", "runuser")
                archive = self.package(arch)
                fixture = self.write(f"{arch}/approved rex", elf(arch), True)
                self.invoke(script, "--native", "--rex", fixture, archive, VERSION, COMMIT, self.target(arch), **env)
                entry = [f"/package/{archive.name}", VERSION, COMMIT, self.target(arch)]
                calls = self.calls_for(engine)
                self.assertEqual(len(calls), 2, calls)
                self.assertEqual(calls[0], build)
                self.assertEqual(calls[1][:8], ["run", "--rm", "-i", "--platform", f"linux/{arch}",
                                                "--network=none", "--env", "TMPDIR=/var/tmp"])
                volumes = [b for a, b in zip(calls[1], calls[1][1:]) if a == "--volume"]
                self.assertIn(f"{fixture}:/fixture/rex:ro", volumes)
                self.assertIn(f"{archive}:{entry[0]}:ro", volumes)
                self.assertIn(f"{SCRIPTS}/smoke-linux-pixels.py:/src/scripts/smoke-linux-pixels.py:ro", volumes)
                self.assertEqual(calls[1][-12:], ["synthetic-image", "bash", "-se", "--", *entry,
                                                    "31", "", "/fixture/rex", "native"])
                self.assertEqual(self.calls_for("runuser"), [["-u", "rex-smoke", "--", "env", "-i",
                    "PATH=/usr/bin:/bin", f"TMPDIR={self.tmp}", "SMOKE_API_REVISION=31", "REX_OX_API_REVISION=",
                    "SMOKE_REX_BIN=/fixture/rex", "bash", "/src/scripts/smoke-linux-package.sh", "--native", *entry]])
                self.no_calls("curl", "qemu-aarch64")

    def test_runtime_revision_bounds(self):
        script = "test-linux-package-runtime.sh"
        archive = self.package("amd64")
        fixture = self.write("approved", elf("amd64"), True)
        args = ("--native", "--rex", fixture, archive, VERSION, COMMIT, self.target("amd64"))
        for pin in ("20", "30", "31", "39"):
            with self.subTest(pin=pin):
                self.invoke(script, *args, SMOKE_API_REVISION=pin, REX_OX_API_REVISION=pin)
                self.assertEqual(self.calls_for("docker")[-1][-4:], [pin, pin, "/fixture/rex", "native"])
        for key in ("SMOKE_API_REVISION", "REX_OX_API_REVISION"):
            for pin in ("19", "40"):
                with self.subTest(key=key, pin=pin):
                    self.invoke(script, *args, status=2, message="between 20 and 39", **{key: pin})
                    self.no_calls("docker", "podman", "runuser")

    def test_native_rejects_bad_host_inputs_before_engine(self):
        script = "test-linux-package-runtime.sh"
        archive = self.package("arm64")
        approved = self.write("approved", elf("arm64"), True)
        wrong = self.write("wrong", elf("amd64"), True)
        object_file = self.write("relocatable", elf("arm64", kind=1), True)
        installed = self.write("home/.local/bin/rex", elf("arm64"), True)
        alias = self.root / "installed-alias"
        os.link(installed, alias)
        entry = (archive, VERSION, COMMIT, self.target("arm64"))
        arm = self.guest_arch("arm64")
        for opts, args, env, message in (
            (("--rex", approved), entry, arm | {"STUB_UNAME": "x86_64"}, "aarch64 host"),
            (("--rex", approved), entry, arm | {"STUB_DPKG": "amd64"}, "dpkg architecture arm64"),
            ((), entry, arm | {"SMOKE_REX_BIN": str(approved)}, "requires --rex PATH"),
            (("--rex", wrong), entry, arm, "fixture must be a little-endian AArch64 ELF64"),
            (("--rex", object_file), entry, arm, "fixture must be a little-endian AArch64 ELF64"),
            (("--rex", alias), entry, arm, "not an installed rex"),
            (("--rex", approved), (self.package("amd64"), *entry[1:]), arm, "Expected a file named"),
        ):
            with self.subTest(message=message):
                self.invoke(script, "--native", *opts, *args, status=2, message=message, **env)
                self.no_calls("docker", "podman", "curl", "qemu-aarch64", "runuser")

    def test_legacy_harness_stays_on_amd64_with_preview_fixture(self):
        blob = self.archive(self.root / "preview.tar.gz", {"rex": elf("amd64")})
        for arch in ARCHES:
            with self.subTest(arch=arch):
                archive = self.package(arch)
                self.invoke("test-linux-package-runtime.sh", archive, VERSION, COMMIT, self.target(arch),
                            STUB_BLOB=str(blob))
                build, run = self.calls_for("docker")
                self.assertEqual(build, self.build_args("amd64", "legacy", arch))
                self.assertEqual(run[:5], ["run", "--rm", "-i", "--platform", "linux/amd64"])
                self.assertFalse(any(a.startswith("--network") for a in run), run)
                self.assertEqual(run[-4:], ["24", "", "", "legacy"])
                curl, = self.calls_for("curl")
                self.assertTrue(any(re.fullmatch(r"https://[^/]+/download/rex/preview/[^/]+/rex-linux-amd64.tar.gz", a)
                                    for a in curl), curl)
                (name, pin), = self.calls_for("hash-input")
                self.assertEqual(Path(name).name, "rex")
                self.assertRegex(pin, r"^[0-9a-f]{64}$")
                runuser, = self.calls_for("runuser")
                self.assertIn("SMOKE_API_REVISION=24", runuser)
                self.assertIn(f"SMOKE_REX_BIN={name}", runuser)
                self.assertNotIn("--native", runuser)

    def guest_smoke(self, cleanup_body=None):
        # Relocate only guest paths so the fixture and ICD guards still run.
        script = (SCRIPTS / "smoke-linux-package.sh").read_text()
        for path in ("/fixture/rex", "/usr/share/vulkan"):
            script = script.replace(path, "${STUB_ROOT}/guest" + path)
        if cleanup_body is not None:
            # Replace the smoke work after trap registration with a synthetic success.
            boundary = '\nname="rex-ox-'
            self.assertIn(boundary, script)
            script = script.split(boundary, 1)[0] + "\n" + cleanup_body + "\nexit 0\n"
        self.write("guest/scripts/smoke-linux-pixels.py")
        self.write("guest/tools/lab/relay.py")
        return self.write("guest/scripts/smoke-linux-package.sh", script.encode())

    def test_guest_cleanup_kills_a_process_that_ignores_sigterm_and_fails(self):
        child = self.write("stubborn.py", b'''import os
from pathlib import Path
import signal

root = Path(os.environ["STUB_ROOT"])
signal.signal(signal.SIGTERM, lambda *_: (root / "term").touch())
signal.alarm(12)  # Do not outlive the parent if cleanup regresses.
(root / "ready").touch()
while True:
    signal.pause()
''')
        script = self.guest_smoke('''
python3 "$STUB_ROOT/stubborn.py" &
pids+=("$!")
while [[ ! -e $STUB_ROOT/ready ]]; do sleep 0.01; done
wait() {
    local child_status=0
    builtin wait "${pids[0]}" || child_status=$?
    printf '%s\\n' "$child_status" > "$STUB_ROOT/child-status"
}
''')
        output = self.invoke(script, self.package("amd64"), VERSION, COMMIT, status=1,
                             message="did not stop after SIGTERM", SMOKE_REX_BIN=str(child))
        self.assertTrue((self.root / "term").exists())
        self.assertEqual((self.root / "child-status").read_text(), "137\n")
        self.assertNotIn("Smoke processes stopped and scratch was removed.", output)
        self.assertEqual(list(self.tmp.iterdir()), [])

    def test_guest_cleanup_fails_when_scratch_cannot_be_removed(self):
        script = self.guest_smoke("")
        archive = self.package("amd64")
        rex = self.write("approved")
        self.invoke(script, archive, VERSION, COMMIT, message="scratch was removed", SMOKE_REX_BIN=str(rex))
        self.assertEqual(list(self.tmp.iterdir()), [])
        output = self.invoke(script, archive, VERSION, COMMIT, status=1,
                             message="Could not remove smoke scratch directory", SMOKE_REX_BIN=str(rex),
                             STUB_SCRATCH_REMOVE_FAIL="1")
        self.assertNotIn("Smoke processes stopped and scratch was removed.", output)
        (scratch,) = self.tmp.iterdir()
        self.assertEqual(self.calls_for("rm"), [["-rf", "--", str(scratch)]])

    def test_guest_native_runs_direct_and_legacy_selects_qemu_only_for_arm(self):
        script = self.guest_smoke()
        for mode in ("native", "legacy"):
            for arch in ARCHES:
                with self.subTest(mode=mode, arch=arch):
                    native = mode == "native"
                    fixture = self.write("guest/fixture/rex", elf(arch if native else "amd64"), True)
                    self.write(f"guest/usr/share/vulkan/icd.d/lvp_icd.{ARCHES[arch][0]}.json")
                    args = [self.package(arch), VERSION, COMMIT]
                    if native or arch == "arm64":
                        args.append(self.target(arch))
                    qemu = mode == "legacy" and arch == "arm64"
                    executor = (f"Native executor: linux/{arch}" if native else
                                "QEMU executor: synthetic QEMU" if qemu else "Legacy executor: linux/amd64 (direct)")
                    opts = ["--native"] if native else []
                    self.invoke(script, *opts, *args, status=73, message=executor, SMOKE_REX_BIN=str(fixture),
                                **self.guest_arch(arch if native else "amd64"))
                    self.assertEqual(self.calls_for("qemu-aarch64"), [["--version"]] if qemu else [])
                    probe, = self.calls_for("env")
                    client_args = probe[probe.index("30s") + 1:]
                    self.assertEqual(client_args[:-2], ["qemu-aarch64", "-L", "/"] if qemu else [])
                    self.assertEqual([Path(client_args[-2]).name, client_args[-1]], ["rex-gui", "--version"])
                    self.assertEqual(list(self.tmp.iterdir()), [])

    def test_guest_rejects_wrong_arch_or_fixture_before_any_client_or_server(self):
        script = self.guest_smoke()
        approved = self.write("guest/fixture/rex", elf("arm64"), True)
        elsewhere = self.write("elsewhere", elf("arm64"), True)
        self.write("guest/usr/share/vulkan/icd.d/lvp_icd.aarch64.json")
        archive = self.package("arm64")
        arm = self.guest_arch("arm64") | {"SMOKE_REX_BIN": str(approved)}
        for override, message in (({"STUB_UNAME": "x86_64"}, "dpkg architecture arm64"),
                                  ({"STUB_DPKG": "amd64"}, "dpkg architecture arm64"),
                                  ({"STUB_FOREIGN": "amd64"}, "no foreign architectures"),
                                  ({"SMOKE_REX_BIN": str(elsewhere)}, "Mount the approved executable")):
            with self.subTest(override=override):
                self.invoke(script, "--native", archive, VERSION, COMMIT, self.target("arm64"),
                            status=2, message=message, **(arm | override))
                self.no_calls("tar", "env", "qemu-aarch64")
        approved.unlink()
        approved.symlink_to(elsewhere)
        self.invoke(script, "--native", archive, VERSION, COMMIT, self.target("arm64"),
                    status=2, message="Mount the approved executable", **arm)
        self.no_calls("tar", "env", "qemu-aarch64")
        approved.unlink()
        self.write("guest/fixture/rex", elf("amd64"), True)
        self.invoke(script, "--native", archive, VERSION, COMMIT, self.target("arm64"),
                    status=1, message=f"ELF64 executable: {approved}", **arm)
        self.no_calls("env", "qemu-aarch64")
        self.write("guest/fixture/rex", elf("arm64"), True)
        archive = self.package("arm64", other_client="amd64")
        self.invoke(script, "--native", archive, VERSION, COMMIT, self.target("arm64"),
                    status=1, message="Expected a little-endian AArch64 ELF64 executable:", **arm)
        self.assertEqual([Path(args[-1]).name for args in self.calls_for("readelf")], ["rex", "rex-gui", "rex-tui"])
        self.no_calls("env", "qemu-aarch64")
        self.assertEqual(list(self.tmp.iterdir()), [])

    def fetch(self, arch, data=None, *, status=0, message="", **env):
        data = elf(arch) if data is None else data
        payload = self.write("fixture-elf", data)
        blob = self.archive(self.root / "download.tar.gz", {"rex": data})
        output = self.root / "publish/rex"
        output.parent.mkdir(exist_ok=True)
        self.invoke("fetch-linux-smoke-fixture.sh", arch, output, status=status, message=message,
                    STUB_BLOB=str(blob), STUB_ELF=str(payload), **env)
        self.assertEqual(list(self.tmp.iterdir()), [])
        self.assertEqual(list(output.parent.glob(".rex-smoke-fixture.*")), [])
        return output

    def test_fetch_reports_the_stable_client_selection(self):
        for arch in ARCHES:
            with self.subTest(arch=arch):
                pins = self.invoke("fetch-linux-smoke-fixture.sh", "--pins", arch)
                self.assertEqual(pins.strip().split("\t"), ["1.0.1", "31", *PINS[arch]])
                self.assertEqual(self.calls, [])

    def test_fetch_publishes_both_synthetic_architectures(self):
        for arch in ARCHES:
            with self.subTest(arch=arch):
                output = self.fetch(arch)
                self.assertEqual(output.read_bytes(), elf(arch))
                self.assertEqual(output.stat().st_mode & 0o777, 0o755)
                curl, = self.calls_for("curl")
                self.assertEqual(curl[:3], ["--disable", "--fail", "--silent"])
                self.assertTrue(curl[-1].endswith(f"/rex-linux-{arch}.tar.gz"), curl)
                self.assertIn("/stable/", curl[-1])
                self.assertEqual(self.calls_for("hash-input"),
                                 [["archive.tar.gz", PINS[arch][0]], ["rex", PINS[arch][1]]])
                self.assertEqual([c[0] for c in self.calls if c[0] in ("sha256sum", "python3", "install", "ln")],
                                 ["sha256sum", "python3", "sha256sum", "install", "ln"])
                output.unlink()

    def test_fetch_stops_at_download_archive_hash_exe_hash_and_elf_failures(self):
        for env, data, message, wanted in (
            ({"STUB_DOWNLOAD_STATUS": "22"}, None, "Could not download", ["curl"]),
            ({"STUB_BAD_HASH": "archive.tar.gz"}, None, "Archive SHA-256", ["curl", "sha256sum"]),
            ({"STUB_BAD_HASH": "rex"}, None, "Executable SHA-256", ["curl", "sha256sum", "python3", "sha256sum"]),
            ({}, elf("amd64"), "Expected a 64-bit arm64 ELF", ["curl", "sha256sum", "python3", "sha256sum"]),
        ):
            with self.subTest(message=message):
                output = self.fetch("arm64", data, status=1, message=message, **env)
                self.assertFalse(os.path.lexists(output))
                self.assertEqual([c[0] for c in self.calls if c[0] not in ("hash-input", "rm")], wanted)

    def test_fetch_does_not_replace_existing_file_or_dangling_symlink(self):
        output = self.write("publish/rex", b"keep")
        self.fetch("amd64", status=1, message="Output already exists")
        self.assertEqual(output.read_bytes(), b"keep")
        self.assertEqual(self.calls, [])
        output.unlink()
        output.symlink_to("missing")
        self.fetch("amd64", status=1, message="Output already exists")
        self.assertEqual(output.readlink(), Path("missing"))
        self.assertEqual(self.calls, [])
        output.unlink()
        self.fetch("amd64", status=1, message="Could not publish", STUB_PUBLISH_RACE="1")
        self.assertEqual(output.readlink(), Path("missing"))
        self.assertTrue(self.calls_for("ln"))

    def rpm_inputs(self, deb_arch="amd64"):
        arch, _ = ARCHES[deb_arch]
        # Model the guest filesystem and EUID in a scratch copy. Keep the guard
        # predicates and the installed smoke/cleanup code intact.
        script = (SCRIPTS / "smoke-linux-rpm.sh").read_text()

        def project(match):
            prefix = "${STUB_ROOT}/guest"
            # Bare paths need quoting if the parent TMPDIR contains spaces.
            if script[match.start() - 1].isspace():
                prefix = f'"{prefix}"'
            return prefix + match[0]

        script = re.sub(r"(?<![\w/])(?<!PATH=)/(?:usr|root|\.dockerenv|run/\.containerenv|etc/os-release)\b",
                        project, script)
        script = script.replace("$EUID", "$STUB_EUID")
        script = script.replace("/var/tmp/rex-ox-rpm-smoke.", '"$TMPDIR"/rex-ox-rpm-smoke.')
        script = script.replace("$root/nodocs$legal", "$root/nodocs${legal#${STUB_ROOT}/guest}")
        script = self.write("guest/scripts/smoke-linux-rpm.sh", script.encode())
        self.write("guest/.dockerenv")
        self.write("guest/etc/os-release", b"ID=fedora\nVERSION_ID=44\n")
        self.write(f"guest/usr/share/vulkan/icd.d/lvp_icd.{arch}.json")
        self.write("guest/tools/lab/check-installed-prompts.sh", executable=True)
        self.write("guest/tools/lab/lab.py")
        name = f"rex-ox-{VERSION}-linux-{arch}"
        nevra = f"rex-ox-{VERSION}-1.{arch}"
        app = "io.github.zzwong.RexOx"
        files = {
            README: b"Synthetic README\n",
            **dict.fromkeys(LEGAL, b"Synthetic license\n"),
            f"share/applications/{app}.desktop": b"[Desktop Entry]\nName=Rex Ox\n",
            f"share/metainfo/{app}.metainfo.xml": (
                f'<component><id>{app}</id><name>Rex Ox</name>'
                f'<launchable type="desktop-id">{app}.desktop</launchable></component>'
            ).encode(),
        }
        for size in (16, 24, 32, 48, 64, 128, 256, 512):
            files[f"share/icons/hicolor/{size}x{size}/apps/{app}.png"] = b"Synthetic icon\n"
        for bin_name in ("rex-gui", "rex-tui"):
            files[f"bin/{bin_name}"] = f"#!/bin/sh\nprintf '%s\\n' '{bin_name} {VERSION} ({COMMIT})'\n".encode()
        for path, data in files.items():
            self.write(f"payload/{path}", data, path.startswith("bin/"))
        archive = self.archive(self.root / f"{name}.tar.gz", {f"{name}/{p}": data for p, data in files.items()})
        rpm = self.write(f"{nevra}.rpm")
        fixture = self.write("approved", elf(deb_arch), True)
        grid = self.write("lab_grid", b"Synthetic grid\n", True)
        self.env.update(STUB_EUID="0", STUB_LEGAL=" ".join(LEGAL), STUB_NEVRA=nevra,
                        STUB_LIBRARIES=LIBRARIES, STUB_LIBRARY_ABI=RPM_ABIS[deb_arch], STUB_UNAME=arch)
        return script, "--installed-smoke", fixture, grid, archive, VERSION, COMMIT, rpm

    def test_fedora_aarch64_installed_smoke_uses_native_rpm_and_driver(self):
        args = self.rpm_inputs("arm64")
        self.invoke(*args, status=1, message="Use a native Fedora 44 container", STUB_RPM_ARCH="x86_64")
        self.no_calls("dnf", "runuser")
        self.invoke(*args, status=0, message="PASS: Both installed clients returned to a prompt.",
                    STUB_PROMPT_STATUS="0")
        prompt = self.calls_for("runuser")[0]
        self.assertEqual(prompt[prompt.index("--vulkan-driver") + 1],
                         str(self.guest / "usr/share/vulkan/icd.d/lvp_icd.aarch64.json"))
        self.assert_rpm_cleanup_order(args[2])
        self.assertFalse((self.root / "rpm-installed").exists())
        self.assertEqual(list(self.tmp.iterdir()), [])

    def test_fedora_rejects_wrong_runtime_abi_even_under_lib64(self):
        for arch, foreign in (("amd64", "arm64"), ("arm64", "amd64")):
            args = self.rpm_inputs(arch)
            for abi in ("libc6", RPM_ABIS[foreign]):
                with self.subTest(arch=arch, abi=abi):
                    self.invoke(*args, status=1, message="Missing runtime library libEGL.so.1",
                                STUB_LIBRARY_ABI=abi, STUB_PROMPT_STATUS="0")
                    install, remove = self.calls_for("dnf")
                    self.assertEqual(install[-2:], ["install", str(args[-1])])
                    self.assertEqual(remove[-3:], ["remove", "--noautoremove", "rex-ox"])
                    self.no_calls("runuser")
                    self.assertEqual(list(self.tmp.iterdir()), [])

    def test_fedora_installed_prompt_failure_still_removes_and_residual_fails(self):
        args = self.rpm_inputs()
        self.invoke(*args, status=1, message="Run installed smoke as root", STUB_EUID="1000")
        self.no_calls("rpm", "dnf", "runuser")
        passed = "PASS: Both installed clients returned to a prompt."
        for prompt, residual, status, message in ((0, "", 0, passed), (42, "", 42, "both binaries match"),
                                                  (0, README, 1, "FAIL: Unexpected RPM payload path:")):
            with self.subTest(prompt=prompt, residual=residual):
                output = self.invoke(*args, status=status, message=message,
                                     STUB_PROMPT_STATUS=str(prompt), STUB_RESIDUAL=residual)
                if status != 0:
                    self.assertNotIn(passed, output)
                self.assert_rpm_cleanup_order(args[2])
                self.assertFalse((self.root / "rpm-installed").exists())
                self.assertEqual(list(self.tmp.iterdir()), [])
                path = self.guest / "usr" / README
                self.assertEqual(path.exists(), bool(residual))
                if residual:
                    self.assertIn(str(path), output)

    def assert_rpm_cleanup_order(self, rex):
        prompt, down, check = self.calls_for("runuser")
        self.assertEqual(prompt[:5], ["-u", "nobody", "--", "env", "-i"])
        self.assertIn("rpm-installed", prompt)
        self.assertEqual(prompt[prompt.index("--rex") + 1], str(rex))
        self.assertEqual([down[-1], check[-1]], ["down", "check"])
        tmpdir = next(arg for arg in prompt if arg.startswith("TMPDIR="))
        self.assertIn(tmpdir, down)
        self.assertIn(tmpdir, check)
        (remove,) = [c for c in self.calls_for("dnf") if c[-3:] == ["remove", "--noautoremove", "rex-ox"]]
        query = ["rpm", "-qa", "--qf", r"%{NAME}\n", "rex-ox"]
        positions = [self.calls.index(call) for call in (
            ["runuser", *prompt], ["runuser", *down], ["runuser", *check], ["dnf", *remove], query)]
        self.assertEqual(positions, sorted(positions))

    def test_fedora_fails_on_lab_teardown_remove_or_remaining_rpm_entry(self):
        args = self.rpm_inputs()
        for env, message in (
            ({"STUB_LAB_FAIL": "down"}, "both binaries match"),
            ({"STUB_LAB_FAIL": "check"}, "both binaries match"),
            ({"STUB_DNF_REMOVE_FAIL": "1"}, "Synthetic DNF remove failure"),
            ({"STUB_RPM_DB_RESIDUAL": "1"}, "rex-ox is still in the RPM database"),
        ):
            with self.subTest(env=env):
                output = self.invoke(*args, status=1, message=message, STUB_PROMPT_STATUS="0", **env)
                self.assert_rpm_cleanup_order(args[2])
                self.assertNotIn("PASS: Both installed clients returned to a prompt.", output)
                self.assertNotIn("Unexpected RPM payload path", output)
                self.assertFalse((self.guest / "usr" / README).exists())
                db = self.root / "rpm-installed"
                self.assertEqual(db.exists(), "STUB_RPM_DB_RESIDUAL" in env)
                db.unlink(missing_ok=True)
                self.assertEqual(list(self.tmp.iterdir()), [])


unittest.main(verbosity=2)
PY
