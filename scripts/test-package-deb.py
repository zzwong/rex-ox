"""Check the local Debian wrapper with signed, inert ELF fixtures."""

import argparse
from configparser import ConfigParser
import hashlib
import importlib.util
import json
import os
from pathlib import Path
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


VERSION = "1.2.3"
ARCH = "x86_64"
DEB_TOOLS = ("dpkg", "dpkg-deb", "dpkg-shlibdeps")


class PackageDebTests(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-test-deb-")))
        self.output = self.work / "out"
        self.output.mkdir()
        self.stage = self.work / "stage"
        self.stage.mkdir(mode=0o700)
        self.stage.chmod(0o700)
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
    return 0;
}
""")
        self.marker = self.work / "executed"
        self.enterContext(patch.dict(os.environ, REX_DEB_TEST_EXECUTED=str(self.marker)))
        self.addCleanup(lambda: self.assertFalse(self.marker.exists(), "A package tool ran a fixture client."))

    def make_archive(self, *, extra_flags=(), omit=(), zlib=False):
        files = payload_tests.ReleasePayloadTests.fixture(ARCH)
        binaries = []
        for name in ("rex-gui", "rex-tui"):
            binary = self.work / name
            flags = ("-DTUI_NEEDS_ZLIB", "-lz") if zlib and name == "rex-tui" else ()
            deb.run("cc", self.source, "-o", binary, *extra_flags, *flags)
            files[f"bin/{name}"] = (0o755, binary.read_bytes())
            binaries.append(binary)

        fixture = payload_tests.ReleasePayloadTests()
        fixture.archive = self.archive
        fixture.write_archive(files, omit=omit)
        versions = deb.run("readelf", "--version-info", *binaries)
        self.floor = sorted(set(re.findall(r"Name: GLIBC_([0-9.]+)", versions)),
                            key=lambda value: list(map(int, value.split("."))))[-1]
        return files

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
        return deb.stage_package(args, self.stage)

    def assert_payload(self, directory, files):
        root = directory / "usr"
        expected_files = {str(path.relative_to(root)) for path in root.rglob("*") if path.is_file()}
        copyright_file = "share/doc/rex-ox/copyright"
        metadata_file = f"share/metainfo/{deb.APP_ID}.metainfo.xml"
        self.assertEqual(expected_files, files.keys() | {copyright_file, metadata_file})
        for path, (mode, content) in files.items():
            self.assertEqual(stat.S_IMODE((root / path).stat().st_mode), mode, path)
            self.assertEqual((root / path).read_bytes(), content, path)
        entry = ConfigParser(interpolation=None)
        entry.read(root / payload_tests.DESKTOP, encoding="utf-8")
        self.assertEqual(entry["Desktop Entry"]["Name"], "Rex Ox")
        metadata = (root / metadata_file).read_bytes()
        self.assertEqual(metadata, deb.run("git", "show", f"{self.commit}:{deb.METAINFO}", text=False))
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

    def test_rejects_inconsistent_or_unauthenticated_inputs(self):
        self.make_archive()
        for kwargs, message in (
            ({"arch": "aarch64"}, "requested release"),
            ({"version": "1.2.4"}, "requested release"),
            ({"commit": "b" * 40}, "Check out the commit"),
            ({"floor": "2.1"}, "measured glibc requirement"),
        ):
            with self.subTest(kwargs=kwargs), tempfile.TemporaryDirectory(dir=self.work) as stage:
                self.stage = Path(stage)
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

    def test_rejects_missing_notice_and_wrong_interpreter(self):
        self.make_archive(omit=(payload_tests.NOTICES,))
        self.sign()
        with self.assertRaisesRegex(ValueError, "archive is missing"):
            self.stage_package()

        self.make_archive(extra_flags=("-Wl,--dynamic-linker=/wrong/loader",))
        self.sign()
        with self.assertRaisesRegex(ValueError, "unexpected ELF interpreter"):
            self.stage_package()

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

    @unittest.skipUnless(all(shutil.which(tool) for tool in DEB_TOOLS),
                         "needs dpkg, dpkg-deb and dpkg-shlibdeps")
    def test_builds_and_inspects_root_owned_deb(self):
        files = self.make_archive(zlib=True)
        self.sign()
        deb.run(*self.cli)
        package = self.output / f"rex-ox_{VERSION}-1_amd64.deb"
        deb.run("dpkg-deb", "-I", package)
        deb.run("dpkg-deb", "-c", package)
        self.assertEqual(deb.run("dpkg-deb", "-f", package, "Architecture").strip(), "amd64")
        self.assertEqual(deb.run("dpkg-deb", "-f", package, "Version").strip(), f"{VERSION}-1")
        dependencies = deb.run("dpkg-deb", "-f", package, "Depends").strip().split(", ")
        libc = next(relation for relation in dependencies if relation.startswith("libc6 "))
        deb.run("dpkg", "--compare-versions", libc.split()[2].rstrip(")"), "ge", self.floor)
        self.assertTrue(any(dep.startswith("zlib1g") for dep in dependencies))
        self.assertIn("mesa-vulkan-drivers", dependencies)
        self.assertIn("openssh-client", dependencies)
        self.assertFalse(any(dep.startswith("rex") for dep in dependencies))

        extracted = self.work / "extracted"
        deb.run("dpkg-deb", "-x", package, extracted)
        self.assert_payload(extracted, files)
        control = self.work / "control"
        deb.run("dpkg-deb", "-e", package, control)
        self.assertEqual({path.name for path in control.iterdir()}, {"control", "md5sums"})
        checksums = dict(line.split("  ", 1)[::-1] for line in (control / "md5sums").read_text().splitlines())
        self.assertEqual(set(checksums), {str(path.relative_to(extracted))
                                         for path in extracted.rglob("*") if path.is_file()})
        for name, digest in checksums.items():
            self.assertEqual(hashlib.md5((extracted / name).read_bytes(), usedforsecurity=False).hexdigest(), digest)
        process = subprocess.Popen(["dpkg-deb", "--fsys-tarfile", package], stdout=subprocess.PIPE)
        with process.stdout, tarfile.open(fileobj=process.stdout, mode="r|") as members:
            for member in members:
                self.assertEqual((member.uid, member.gid), (0, 0), member.name)
                self.assertTrue(member.isdir() or member.isfile(), member.name)
                self.assertFalse(member.mode & 0o7000, member.name)
            process.stdout.read()
        self.assertEqual(process.wait(), 0)

        before = hashlib.sha256(package.read_bytes()).digest()
        result = subprocess.run(self.cli, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(hashlib.sha256(package.read_bytes()).digest(), before)
        self.assertEqual(list(self.output.iterdir()), [package])


if __name__ == "__main__":
    if "--require-dpkg" in sys.argv:
        sys.argv.remove("--require-dpkg")
        for tool in DEB_TOOLS:
            if not shutil.which(tool):
                sys.exit(f"test-package-deb: missing {tool}")
    unittest.main()
