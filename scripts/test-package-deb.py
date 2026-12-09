"""Check both Debian wrapping entry points with inert ELF fixtures."""

import argparse
from configparser import ConfigParser
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch
from xml.etree import ElementTree


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))

import package_deb as deb

spec = importlib.util.spec_from_file_location("payload_tests", SCRIPTS / "test-release-payload.py")
payload_tests = importlib.util.module_from_spec(spec)
spec.loader.exec_module(payload_tests)
spec = importlib.util.spec_from_file_location("candidate", SCRIPTS / "wrap-linux-deb-candidate.py")
candidate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(candidate)


VERSION = "1.2.3"
ARCH = "x86_64"
DEB_TOOLS = ("dpkg", "dpkg-deb", "dpkg-shlibdeps")
OS_RELEASE = platform.freedesktop_os_release()
NOBLE_AMD64 = (platform.machine() == ARCH and OS_RELEASE.get("ID") == "ubuntu"
               and OS_RELEASE.get("VERSION_ID") == "24.04")
PACKAGE = f"rex-ox_{VERSION}-1_amd64.deb"


class PackageDebTests(unittest.TestCase):
    def test_control_contact_and_homepage(self):
        fields = (deb.ROOT / deb.CONTROL).read_text(encoding="utf-8").splitlines()
        index = fields.index("Maintainer: zzwong <6979793+zzwong@users.noreply.github.com>")
        self.assertEqual(fields[index + 1], "Homepage: https://github.com/zzwong/rex-ox")

    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-test-deb-")))
        self.output = self.work / "out"
        self.output.mkdir()
        self.archive = self.work / f"rex-ox-{VERSION}-linux-{ARCH}.tar.gz"
        self.manifest = self.work / "manifest.json"
        self.signature = self.manifest.with_suffix(".json.sig")
        self.signer = self.work / "fixture-key"
        self.allowed_signers = self.work / "allowed-signers"
        self.cli = [
            SCRIPTS / "package-deb.sh", VERSION, self.archive, self.manifest,
            self.signature, self.output, "--allowed-signers", self.allowed_signers,
        ]
        deb.run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "package-deb-test", "-f", self.signer)
        pubkey = self.signer.with_suffix(".pub").read_text()
        self.allowed_signers.write_text(f'rex-ox-release namespaces="rex-ox-release-v1" {pubkey}')
        self.commit = deb.run("git", "rev-parse", "HEAD").strip()
        self.source = self.work / "fixture.c"
        self.source.write_text("""
#include <stdio.h>
#include <stdlib.h>
int main(void) {
    const char *path = getenv("REX_DEB_TEST_EXECUTED");
    if (path) {
        FILE *marker = fopen(path, "w");
        if (marker) fclose(marker);
    }
#ifdef TUI_NEEDS_ZLIB
    extern const char *zlibVersion(void);
    puts(zlibVersion());
#endif
#ifdef TUI_NEEDS_GLIBC_2_38
    extern size_t strlcpy(char *, const char *, size_t);
    char copy[16];
    strlcpy(copy, "tui fixture", sizeof(copy));
    puts(copy);
#endif
    return 0;
}
""")
        self.marker = self.work / "executed"
        self.enterContext(patch.dict(os.environ, REX_DEB_TEST_EXECUTED=str(self.marker)))
        self.addCleanup(lambda: self.assertFalse(self.marker.exists(), "A package tool ran a fixture client."))

    def make_archive(self, *, extra_flags=(), tui_flags=(), omit=(), zlib=False):
        files = payload_tests.ReleasePayloadTests.fixture(ARCH)
        binaries = []
        for name in ("rex-gui", "rex-tui"):
            binary = self.work / name
            flags = tui_flags if name == "rex-tui" else ()
            if zlib and name == "rex-tui":
                flags += ("-DTUI_NEEDS_ZLIB", "-lz")
            deb.run("cc", self.source, "-o", binary, *extra_flags, *flags)
            files[f"bin/{name}"] = (0o755, binary.read_bytes())
            binaries.append(binary)

        self.write_archive(files, omit=omit)
        self.floor = self.glibc_floor(*binaries)
        return files

    @staticmethod
    def glibc_floor(*binaries):
        versions = deb.run("readelf", "--version-info", *binaries)
        return max(re.findall(r"Name: GLIBC_([0-9.]+)", versions),
                   key=lambda value: tuple(map(int, value.split("."))))

    def write_archive(self, files, **kwargs):
        fixture = payload_tests.ReleasePayloadTests()
        fixture.archive = self.archive
        fixture.write_archive(files, **kwargs)

    def producing_checkout(self):
        checkout = self.work / "producer"
        checkout.mkdir()
        deb.run("git", "init", "-q", cwd=checkout)
        (checkout / "Cargo.toml").write_text(f'[workspace.package]\nversion = "{VERSION}"\n')
        for name, marker in ((deb.METAINFO, b"\n<!-- Producing checkout -->\n"),
                             (deb.CONTROL, b" Producing checkout.\n")):
            path = checkout / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes((deb.ROOT / name).read_bytes() + marker)
        deb.run("git", "add", "Cargo.toml", "packaging", cwd=checkout)
        deb.run("git", "-c", "user.name=Package Fixture", "-c", "user.email=fixture@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "-qm", "Producing metadata", cwd=checkout)
        commit = deb.run("git", "rev-parse", "HEAD", cwd=checkout).strip()
        for name in (deb.METAINFO, deb.CONTROL, "Cargo.toml"):
            (checkout / name).write_text("uncommitted fixture change\n")
        return checkout, commit

    def candidate_cli(self, checkout, commit, /, **changes):
        args = dict(source=checkout, commit=commit, sha256=hashlib.sha256(self.archive.read_bytes()).hexdigest(),
                    min_glibc=self.floor, version=VERSION, archive=self.archive, output=self.output)
        args.update(changes)
        return [sys.executable, "-I", "-B", SCRIPTS / "wrap-linux-deb-candidate.py",
                "--source", args["source"], "--commit", args["commit"], "--sha256", args["sha256"],
                "--min-glibc", args["min_glibc"], args["version"], args["archive"], args["output"]]

    def assert_rejected(self, cli, message):
        result = subprocess.run(cli, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertEqual(list(self.output.iterdir()), [])

    def sign(self, *, commit=None, arch=ARCH, floor=None, version=VERSION):
        basename = f"rex-ox-{version}-linux-{arch}"
        assets = [{
            "kind": "tar", "name": f"{basename}.tar.gz",
            "sha256": hashlib.sha256(self.archive.read_bytes()).hexdigest(),
            "min_glibc": floor or self.floor,
        }]
        if arch == ARCH:
            assets.append({
                "kind": "rpm", "name": f"rex-ox-{version}-1.x86_64.rpm",
                "sha256": "a" * 64, "min_glibc": floor or self.floor,
            })
        self.manifest.write_text(json.dumps({
            "schema": 1, "product": "rex-ox", "version": version,
            "arch": arch, "commit": commit or self.commit, "assets": assets,
        }))
        self.signature.unlink(missing_ok=True)
        deb.run("ssh-keygen", "-Y", "sign", "-n", "rex-ox-release-v1", "-f",
                self.signer, self.manifest)

    def stage_package(self):
        args = argparse.Namespace(version=VERSION, archive=self.archive, manifest=self.manifest,
                                  signature=self.signature, allowed_signers=self.allowed_signers)
        commit, record = deb.signed_inputs(args)
        stage = Path(self.enterContext(tempfile.TemporaryDirectory(dir=self.work)))
        return deb.stage_package(stage, source=deb.ROOT, commit=commit, version=args.version,
                                 archive=args.archive, record=record)

    def assert_payload(self, directory, files, *, source=None):
        self.assertEqual({path.name for path in directory.iterdir()}, {"usr"})
        root = directory / "usr"
        actual_files = {str(path.relative_to(root)) for path in root.rglob("*") if path.is_file()}
        copyright_file = "share/doc/rex-ox/copyright"
        metadata_file = f"share/metainfo/{deb.APP_ID}.metainfo.xml"
        self.assertEqual(actual_files, files.keys() | {copyright_file, metadata_file})
        for path, (mode, content) in files.items():
            self.assertEqual(stat.S_IMODE((root / path).stat().st_mode), mode, path)
            self.assertEqual((root / path).read_bytes(), content, path)
        entry = ConfigParser(interpolation=None)
        entry.read(root / payload_tests.DESKTOP, encoding="utf-8")
        self.assertEqual(entry["Desktop Entry"]["Name"], "Rex Ox")
        metadata = (root / metadata_file).read_bytes()
        checkout, commit = source or (deb.ROOT, self.commit)
        self.assertEqual(metadata, deb.committed_file(checkout, commit, deb.METAINFO))
        component = ElementTree.fromstring(metadata)
        self.assertEqual(component.tag, "component")
        self.assertEqual(component.findtext("name"), "Rex Ox")
        self.assertEqual(component.findtext("id"), deb.APP_ID)
        self.assertEqual(component.findtext("launchable[@type='desktop-id']"), f"{deb.APP_ID}.desktop")
        self.assertEqual((root / copyright_file).read_bytes(),
                         files[payload_tests.LICENSE][1] + b"\n\n" + files[payload_tests.NOTICES][1])

    def test_stages_exact_signed_payload(self):
        files = self.make_archive()
        self.sign()
        package, floor = self.stage_package()
        self.assertEqual(floor, self.floor)
        self.assert_payload(package, files)

    def test_stages_the_open_archive_after_path_changes(self):
        files = self.make_archive()
        self.sign()
        original_verify = deb.verify_asset

        def move_archive(stream, name, record):
            original_verify(stream, name, record)
            self.archive.rename(self.work / "verified.tar.gz")
            self.archive.write_bytes(b"replacement")

        with (patch.object(deb, "verify_asset", side_effect=move_archive) as verify,
              patch.object(deb, "stage_payload", wraps=deb.stage_payload) as stage):
            package, _ = self.stage_package()
        self.assertIs(verify.call_args.args[0], stage.call_args.args[0])
        self.assert_payload(package, files)

    def test_local_cli_requires_a_signature(self):
        self.make_archive()
        self.sign()
        self.signature.unlink()
        self.assert_rejected(self.cli, self.signature.name)

    def test_rejects_inconsistent_or_unauthenticated_inputs(self):
        self.make_archive()
        for kwargs, message in (
            ({"arch": "aarch64"}, "requested release"),
            ({"version": "1.2.4"}, "requested release"),
            ({"commit": "b" * 40}, "Check out the commit"),
            ({"floor": "2.1"}, "measured glibc requirement"),
        ):
            with self.subTest(kwargs=kwargs):
                self.sign(**kwargs)
                with self.assertRaisesRegex(ValueError, message):
                    self.stage_package()

        self.sign()
        self.manifest.write_text(self.manifest.read_text() + "\n")
        with self.assertRaisesRegex(ValueError, "signature did not verify"):
            self.stage_package()
        self.sign()
        with self.archive.open("ab") as archive:
            archive.write(b"extra")
        with self.assertRaisesRegex(ValueError, "digest does not match"):
            self.stage_package()

    def test_rejects_missing_notice_and_unsafe_elf_paths(self):
        self.make_archive(omit=(payload_tests.NOTICES,))
        self.sign()
        with self.assertRaisesRegex(ValueError, "archive is missing"):
            self.stage_package()

        self.make_archive(extra_flags=("-Wl,--dynamic-linker=/wrong/loader",))
        self.sign()
        with self.assertRaisesRegex(ValueError, "unexpected ELF interpreter"):
            self.stage_package()

        self.make_archive(extra_flags=("-Wl,-rpath,/fixture/build/lib",))
        self.sign()
        with self.assertRaisesRegex(ValueError, "build-machine library paths"):
            self.stage_package()

    def test_candidate_requires_noble_and_matching_native_architectures(self):
        args = argparse.Namespace(version=VERSION, commit="a" * 40, sha256="b" * 64, min_glibc="2.39")
        for os_release in ({"ID": "debian", "VERSION_ID": "13"}, {"ID": "ubuntu", "VERSION_ID": "22.04"}):
            with self.subTest(os_release=os_release), patch.object(platform, "freedesktop_os_release", return_value=os_release):
                with self.assertRaisesRegex(ValueError, "Ubuntu 24.04"):
                    candidate.build(args)
        checkout, commit = self.producing_checkout()
        args.source, args.commit, args.archive, args.output = checkout, commit, self.archive, self.output
        real_run = deb.run
        for machine, userspace in (("aarch64", "amd64"), ("x86_64", "arm64")):
            def run(*command, **kwargs):
                return userspace if command[0] == "dpkg" else real_run(*command, **kwargs)

            with (self.subTest(machine=machine, userspace=userspace),
                  patch.object(platform, "freedesktop_os_release", return_value={"ID": "ubuntu", "VERSION_ID": "24.04"}),
                  patch.object(deb.os, "uname", return_value=argparse.Namespace(sysname="Linux", machine=machine)),
                  patch.object(deb, "run", side_effect=run)):
                with self.assertRaisesRegex(ValueError, f"native {deb.NATIVE_ARCHES[machine][0]}"):
                    candidate.build(args)

    @unittest.skipUnless(shutil.which("dpkg-deb"), "needs dpkg-deb")
    def test_candidate_wraps_arm64_payload_and_rejects_the_x86_loader(self):
        self.archive = self.work / f"rex-ox-{VERSION}-linux-aarch64.tar.gz"
        files = payload_tests.ReleasePayloadTests.fixture("aarch64")
        self.write_archive(files, arch="aarch64")
        checkout, commit = self.producing_checkout()
        args = argparse.Namespace(source=checkout, commit=commit, version=VERSION, archive=self.archive,
                                  sha256=hashlib.sha256(self.archive.read_bytes()).hexdigest(),
                                  min_glibc="2.39", output=self.output)
        real_run = deb.run
        interpreter = "/lib64/ld-linux-x86-64.so.2"

        def run(*command, **kwargs):
            if command == ("dpkg", "--print-architecture"):
                return "arm64\n"
            if command[:2] == ("readelf", "-lW"):
                return f"[Requesting program interpreter: {interpreter}]"
            if command[:2] == ("readelf", "-dW"):
                return ""
            if command[:2] == ("readelf", "--version-info"):
                return "Name: GLIBC_2.39"
            if command[0] == "dpkg-shlibdeps":
                control = kwargs["cwd"] / "debian/control"
                self.assertIn("Architecture: arm64\n", control.read_text())
                return "shlibs:Depends=libc6 (>= 2.39)"
            return real_run(*command, **kwargs)

        with (patch.object(platform, "freedesktop_os_release", return_value={"ID": "ubuntu", "VERSION_ID": "24.04"}),
              patch.object(deb.os, "uname", return_value=argparse.Namespace(sysname="Linux", machine="aarch64")),
              patch.object(deb, "run", side_effect=run)):
            with self.assertRaisesRegex(ValueError, "unexpected ELF interpreter"):
                candidate.build(args)
            self.assertEqual(list(self.output.iterdir()), [])
            interpreter = "/lib/ld-linux-aarch64.so.1"
            package = candidate.build(args)

        self.assertEqual(package.name, f"rex-ox_{VERSION}-1_arm64.deb")
        self.assertEqual(deb.run("dpkg-deb", "-f", package, "Architecture").strip(), "arm64")
        extracted = self.work / "extracted"
        deb.run("dpkg-deb", "-x", package, extracted)
        self.assert_payload(extracted, files, source=(checkout, commit))

    @unittest.skipUnless(NOBLE_AMD64 and shutil.which("dpkg"), "needs native Ubuntu 24.04 amd64 and dpkg")
    def test_candidate_cli_rejects_inconsistent_inputs(self):
        self.make_archive(tui_flags=("-DTUI_NEEDS_GLIBC_2_38",))
        gui_floor = self.glibc_floor(self.work / "rex-gui")
        self.assertEqual(self.floor, "2.38")
        self.assertNotEqual(gui_floor, self.floor)
        checkout, commit = self.producing_checkout()
        wrong_name = self.work / self.archive.name.replace(ARCH, "aarch64")
        wrong_name.hardlink_to(self.archive)
        symlink = self.work / "symlink" / self.archive.name
        symlink.parent.mkdir()
        symlink.symlink_to(self.archive)
        handoff = checkout / "target/release-assets/out"
        handoff.mkdir(parents=True)
        for changes, message in (
            ({"version": "v1.2.3"}, "numeric version"),
            ({"version": "1.2.4"}, "Cargo workspace version"),
            ({"commit": commit[:12]}, "full lowercase"),
            ({"commit": "b" * 40}, "root of the producing checkout"),
            ({"source": checkout / "packaging"}, "root of the producing checkout"),
            ({"sha256": "A" * 64}, "lowercase SHA-256"),
            ({"sha256": "b" * 64}, "digest does not match the expected checksum"),
            ({"archive": wrong_name}, "expected tarball name"),
            ({"archive": symlink}, "Too many levels of symbolic links"),
            ({"min_glibc": "glibc 2.39"}, "numeric glibc floor"),
            ({"min_glibc": "2.40"}, "must not exceed"),
            ({"min_glibc": gui_floor}, "measured glibc requirement"),
            ({"output": handoff}, "outside target/release-assets"),
        ):
            with self.subTest(changes=changes):
                self.assert_rejected(self.candidate_cli(checkout, commit, **changes), message)
        self.assertEqual(list(handoff.iterdir()), [])

    @unittest.skipUnless(NOBLE_AMD64 and shutil.which("dpkg"), "needs native Ubuntu 24.04 amd64 and dpkg")
    def test_candidate_cli_rejects_unsafe_payloads(self):
        files = self.make_archive()
        checkout, commit = self.producing_checkout()
        root = payload_tests.ReleasePayloadTests.root_name(VERSION, ARCH)
        entry = payload_tests.ReleasePayloadTests.entry
        traversal = entry(f"{root}/../../outside", 0o644, tarfile.REGTYPE)
        symlink = entry(f"{root}/bin/rex-tui", 0o755, tarfile.SYMTYPE)
        symlink.linkname = "../../outside"
        mode, tui = files["bin/rex-tui"]
        wrong_elf = files | {"bin/rex-tui": (mode, tui[:18] + b"\xb7\x00" + tui[20:])}
        for payload, options, message in (
            (files, {"extra": [traversal]}, "unexpected file"),
            (files, {"extra": [symlink], "omit": ["bin/rex-tui"]}, "unsupported member type"),
            (wrong_elf, {}, "matching 64-bit Linux ELF header"),
        ):
            with self.subTest(message=message):
                self.write_archive(payload, **options)
                self.assert_rejected(self.candidate_cli(checkout, commit), message)
        self.assertFalse((self.work / "outside").exists())

    def test_dependency_floor_uses_both_binaries(self):
        for scanned_floor, result in (("2.42", 0), ("2.40", 1)):
            with self.subTest(result=result), tempfile.TemporaryDirectory(dir=self.work) as tmp:
                work = Path(tmp)
                package = work / "package"
                output = f"shlibs:Depends=libc6 (>= {scanned_floor}), zlib1g\n"
                with (patch.object(deb, "run", return_value=output) as scan,
                      patch.object(deb.subprocess, "run",
                                   return_value=subprocess.CompletedProcess([], result)) as compare):
                    relations = deb.dependencies(work, package, "2.41")
                scan.assert_called_once_with(
                    "dpkg-shlibdeps", "-O", f"-e{package / 'usr/bin/rex-gui'}",
                    f"-e{package / 'usr/bin/rex-tui'}", cwd=work,
                )
                compare.assert_called_once_with(["dpkg", "--compare-versions", scanned_floor, "ge", "2.41"], check=False)
                expected = "2.41" if result else scanned_floor
                self.assertEqual(relations, f"libc6 (>= {expected}), zlib1g")

    def inspect_package(self, package, files, *, source=None):
        deb.run("dpkg-deb", "-I", package)
        deb.run("dpkg-deb", "-c", package)
        self.assertEqual(deb.run("dpkg-deb", "-f", package, "Architecture").strip(), "amd64")
        self.assertEqual(deb.run("dpkg-deb", "-f", package, "Version").strip(), f"{VERSION}-1")
        dependencies = deb.run("dpkg-deb", "-f", package, "Depends").strip().split(", ")
        libc = next(relation for relation in dependencies if relation.startswith("libc6 "))
        deb.run("dpkg", "--compare-versions", libc.split()[2].rstrip(")"), "ge", self.floor)
        self.assertTrue(any(dep.startswith("zlib1g") for dep in dependencies))
        self.assertFalse(any(dep.startswith("rex") for dep in dependencies))

        inspection = Path(self.enterContext(tempfile.TemporaryDirectory(dir=self.work)))
        extracted = inspection / "payload"
        deb.run("dpkg-deb", "-x", package, extracted)
        self.assert_payload(extracted, files, source=source)
        control = inspection / "control"
        deb.run("dpkg-deb", "-e", package, control)
        self.assertEqual({path.name for path in control.iterdir()}, {"control", "md5sums"})
        checksums = dict(line.split("  ", 1)[::-1] for line in (control / "md5sums").read_text().splitlines())
        self.assertEqual(set(checksums), {str(path.relative_to(extracted))
                                         for path in extracted.rglob("*") if path.is_file()})
        for name, digest in checksums.items():
            self.assertEqual(hashlib.md5((extracted / name).read_bytes(), usedforsecurity=False).hexdigest(), digest)
        for option in ("--fsys-tarfile", "--ctrl-tarfile"):
            with subprocess.Popen(["dpkg-deb", option, package], stdout=subprocess.PIPE) as process:
                with process.stdout, tarfile.open(fileobj=process.stdout, mode="r|") as members:
                    for member in members:
                        self.assertEqual((member.uid, member.gid), (0, 0), member.name)
                        self.assertTrue(member.isdir() or member.isfile(), member.name)
                        self.assertFalse(member.mode & 0o7000, member.name)
                    process.stdout.read()
                self.assertEqual(process.wait(), 0)
        return {path.relative_to(inspection): (stat.S_IMODE(path.stat().st_mode),
                                               path.read_bytes() if path.is_file() else None)
                for path in inspection.rglob("*")}

    def assert_no_overwrite(self, package, cli):
        before = hashlib.sha256(package.read_bytes()).digest()
        result = subprocess.run(cli, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("File exists", result.stderr)
        self.assertEqual(hashlib.sha256(package.read_bytes()).digest(), before)
        self.assertEqual(list(package.parent.iterdir()), [package])

    @unittest.skipUnless(all(shutil.which(tool) for tool in DEB_TOOLS),
                         "needs dpkg, dpkg-deb and dpkg-shlibdeps")
    def test_builds_and_inspects_root_owned_deb(self):
        files = self.make_archive(zlib=True)
        self.sign()
        deb.run(*self.cli)
        package = self.output / PACKAGE
        self.inspect_package(package, files)
        self.assert_no_overwrite(package, self.cli)

    @unittest.skipUnless(all(shutil.which(tool) for tool in DEB_TOOLS),
                         "needs dpkg, dpkg-deb and dpkg-shlibdeps")
    def test_does_not_publish_a_partial_deb(self):
        self.make_archive()
        self.sign()
        args = argparse.Namespace(version=VERSION, archive=self.archive, manifest=self.manifest,
                                  signature=self.signature, allowed_signers=self.allowed_signers, output=self.output)
        real_run = deb.run

        def fail_build(*command, **kwargs):
            if command[0] != "dpkg-deb":
                return real_run(*command, **kwargs)
            staged = command[-1]
            self.assertEqual(staged.parent.parent, self.output)
            staged.write_bytes(b"incomplete")
            self.assertFalse((self.output / PACKAGE).exists())
            raise subprocess.CalledProcessError(1, command)

        with patch.object(deb, "run", side_effect=fail_build):
            with self.assertRaises(subprocess.CalledProcessError):
                deb.build(args)
        self.assertEqual(list(self.output.iterdir()), [])

    @unittest.skipUnless(NOBLE_AMD64 and all(shutil.which(tool) for tool in DEB_TOOLS),
                         "needs native Ubuntu 24.04 amd64 and Debian packaging tools")
    def test_candidate_and_signed_cli_wrap_identical_trees_from_producer(self):
        files = self.make_archive(zlib=True)
        checkout, commit = self.producing_checkout()
        candidate_cli = self.candidate_cli(checkout, commit)
        deb.run(*candidate_cli)
        candidate_deb = self.output / PACKAGE
        candidate_tree = self.inspect_package(candidate_deb, files, source=(checkout, commit))
        self.assertIn(b"\n Producing checkout.\n", candidate_tree[Path("control/control")][1])
        self.assert_no_overwrite(candidate_deb, candidate_cli)

        # Run the signed CLI in the producer checkout, without changing the wrapper checkout.
        scripts = checkout / "scripts"
        scripts.mkdir()
        for name in ("package-deb.sh", "package_deb.py", "release_manifest.py", "release_payload.py", "release_verify.py"):
            shutil.copy2(SCRIPTS / name, scripts / name)
        signed_out = self.work / "signed-out"
        signed_out.mkdir()
        self.sign(commit=commit)
        signed_cli = [scripts / "package-deb.sh", VERSION, self.archive, self.manifest,
                      self.signature, signed_out, "--allowed-signers", self.allowed_signers]
        deb.run(*signed_cli)
        signed_tree = self.inspect_package(signed_out / PACKAGE, files, source=(checkout, commit))
        self.assertEqual(candidate_tree, signed_tree)


if __name__ == "__main__":
    if "--require-dpkg" in sys.argv:
        sys.argv.remove("--require-dpkg")
        for tool in DEB_TOOLS:
            if not shutil.which(tool):
                sys.exit(f"test-package-deb: missing {tool}")
    unittest.main()
