#!/usr/bin/env python3
"""Exercise the release payload contract with local tarball fixtures."""

import gzip
import hashlib
import importlib.util
import io
import os
from pathlib import Path
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
PACKAGING = SCRIPTS.parent / "packaging/linux"
SPEC = importlib.util.spec_from_file_location("release_payload", SCRIPTS / "release_payload.py")
payload = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(payload)
VERSION = "1.2.3"
ARCH = "x86_64"
NOTICES = "share/doc/rex-ox/THIRD-PARTY-NOTICES.txt"
LICENSE = "share/licenses/rex-ox/LICENSE"
DESKTOP = "share/applications/io.github.zzwong.RexOx.desktop"
ICON = "share/icons/hicolor/16x16/apps/io.github.zzwong.RexOx.png"


class ReleasePayloadTests(unittest.TestCase):
    def setUp(self):
        self.scratch = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.archive = self.scratch / "fixture.tar.gz"
        self.staging = self.scratch / "staging"
        self.staging.mkdir(mode=0o700)
        self.sentinel = self.scratch / "untouched"
        self.sentinel.write_bytes(b"outside staging")

    @staticmethod
    def fixture(arch):
        elf = bytearray(64)
        elf[:7] = b"\x7fELF\x02\x01\x01"
        struct.pack_into("<HHI", elf, 16, 3, {"x86_64": 62, "aarch64": 183}[arch], 1)
        files = {
            "bin/rex-gui": (0o755, bytes(elf) + b"inert GUI fixture"),
            "bin/rex-tui": (0o755, bytes(elf) + b"inert TUI fixture"),
            "share/doc/rex-ox/README.md": (0o644, b"readme"),
            "share/doc/rex-ox/CHANGELOG.md": (0o644, b"changelog"),
            NOTICES: (0o644, f"rex-ox third-party notices\nTarget: {arch}-unknown-linux-gnu\nFixture\n".encode()),
            LICENSE: (0o644, b"license"),
            DESKTOP: (0o644, (PACKAGING / Path(DESKTOP).name).read_bytes()),
        }
        for size in (16, 24, 32, 48, 64, 128, 256, 512):
            icon = ICON.replace("16x16", f"{size}x{size}")
            files[icon] = (0o644, (PACKAGING / icon.removeprefix("share/")).read_bytes())
        return files

    @staticmethod
    def entry(name, mode, kind):
        member = tarfile.TarInfo(name)
        member.mode = mode
        member.type = kind
        member.uid = member.gid = 65534
        return member

    def write_archive(self, files=None, *, version=VERSION, arch=ARCH, omit=(), extra=(),
                      tar_format=tarfile.GNU_FORMAT):
        if files is None:
            files = self.fixture(arch)
        root = self.root_name(version, arch)
        directories = {parent for path in files for parent in Path(root, path).parents if parent != Path(".")}
        with tarfile.open(self.archive, "w:gz", format=tar_format) as archive:
            for path in sorted(directories):
                if str(path) not in omit:
                    archive.addfile(self.entry(str(path), 0o755, tarfile.DIRTYPE))
            for path, (mode, data) in files.items():
                if path not in omit:
                    member = self.entry(f"{root}/{path}", mode, tarfile.REGTYPE)
                    member.size = len(data)
                    archive.addfile(member, io.BytesIO(data))
            for member in extra:
                archive.addfile(member)

    @staticmethod
    def root_name(version, arch):
        return f"rex-ox-{version}-linux-{arch}"

    def stage(self, version=VERSION, arch=ARCH, staging=None):
        with self.archive.open("rb") as archive:
            archive.seek(0, os.SEEK_END)
            return payload.stage_payload(archive, staging or self.staging, version=version, arch=arch)

    def reject(self, message, **kwargs):
        with patch.object(payload, "_stage") as stage:
            with self.assertRaisesRegex(ValueError, message):
                self.stage(**kwargs)
            stage.assert_not_called()
        self.assertEqual(list(self.staging.iterdir()), [])
        self.assertEqual(self.sentinel.read_bytes(), b"outside staging")
        self.assertEqual(set(self.scratch.iterdir()), {self.archive, self.staging, self.sentinel})

    def assert_tree(self, directory, files):
        staged = {str(path.relative_to(directory)): path for path in directory.rglob("*")}
        directories = {str(parent) for path in files for parent in Path(path).parents} - {"."}
        self.assertEqual(staged.keys(), files.keys() | directories)
        for name in directories:
            path = staged[name]
            self.assertTrue(path.is_dir())
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o755)
        for name, (mode, data) in files.items():
            path = staged[name]
            self.assertTrue(path.is_file())
            self.assertEqual(hashlib.sha256(path.read_bytes()).digest(), hashlib.sha256(data).digest())
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), mode)
            self.assertEqual(path.stat().st_uid, os.geteuid())
            self.assertEqual(path.stat().st_gid, directory.stat().st_gid)

    def test_stages_both_architectures_with_exact_bytes_and_modes(self):
        for arch in ("x86_64", "aarch64"):
            with self.subTest(arch=arch), tempfile.TemporaryDirectory(dir=self.staging) as staging:
                files = self.fixture(arch)
                self.write_archive(files, arch=arch)
                umask = os.umask(0o077)
                try:
                    directory = self.stage(arch=arch, staging=Path(staging))
                finally:
                    os.umask(umask)
                self.assertEqual(directory, Path(staging) / self.root_name(VERSION, arch))
                self.assertEqual(stat.S_IMODE(directory.stat().st_mode), 0o755)
                self.assert_tree(directory, files)

    def test_resolves_gnu_long_names_and_ustar_prefixes(self):
        version = "1.2." + "3" * 90
        for tar_format in (tarfile.GNU_FORMAT, tarfile.USTAR_FORMAT):
            with self.subTest(tar_format=tar_format), tempfile.TemporaryDirectory(dir=self.staging) as staging:
                files = self.fixture(ARCH)
                self.write_archive(files, version=version, tar_format=tar_format)
                self.assert_tree(self.stage(version=version, staging=Path(staging)), files)

    def test_rejects_unexpected_and_duplicate_paths(self):
        root = self.root_name(VERSION, ARCH)
        cases = {
            "/untouched": "unexpected file",
            f"{root}/../../untouched": "unexpected file",
            f"{root}/bin//rex-gui": "unexpected file",
            f"./{root}/bin/rex-gui": "unexpected file",
            f"{root}/extra": "unexpected file",
            f"{root}/bin/rex-gui": "repeats a member",
        }
        for name, message in cases.items():
            with self.subTest(name=name):
                self.write_archive(extra=[self.entry(name, 0o644, tarfile.REGTYPE)])
                self.reject(message)

    def test_rejects_link_special_and_extension_records(self):
        for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.FIFOTYPE, tarfile.CHRTYPE, tarfile.BLKTYPE,
                     tarfile.GNUTYPE_SPARSE, tarfile.XHDTYPE, tarfile.XGLTYPE, tarfile.GNUTYPE_LONGLINK, b"Z"):
            with self.subTest(kind=kind):
                member = self.entry(f"{self.root_name(VERSION, ARCH)}/bin/rex-gui", 0o755, kind)
                if kind in (tarfile.SYMTYPE, tarfile.LNKTYPE):
                    member.linkname = "../untouched"
                self.write_archive(omit=["bin/rex-gui"], extra=[member])
                self.reject("unsupported member type")

    def test_rejects_oversize_gnu_name_before_reading_its_body(self):
        member = self.entry("././@LongLink", 0o644, tarfile.GNUTYPE_LONGNAME)
        member.size = 513
        self.archive.write_bytes(gzip.compress(member.tobuf(tarfile.GNU_FORMAT)))
        self.reject("invalid long-name metadata")

    def test_rejects_unsafe_modes_empty_files_and_missing_entries(self):
        for path, mode in (("bin/rex-gui", 0o4755), ("bin/rex-tui", 0o644), (LICENSE, 0o664), (ICON, 0o755)):
            with self.subTest(path=path, mode=mode):
                files = self.fixture(ARCH)
                files[path] = (mode, files[path][1])
                self.write_archive(files)
                self.reject("unexpected file, mode or size")
        files = self.fixture(ARCH)
        files[LICENSE] = (0o644, b"")
        self.write_archive(files)
        self.reject("unexpected file, mode or size")
        root = self.root_name(VERSION, ARCH)
        self.write_archive(omit=[root], extra=[self.entry(root, 0o1777, tarfile.DIRTYPE)])
        self.reject("unexpected directory or directory mode")
        for path in ("bin/rex-gui", "bin/rex-tui", DESKTOP, ICON, NOTICES, LICENSE,
                     "share/doc/rex-ox/README.md", "share/doc/rex-ox/CHANGELOG.md", f"{root}/bin", root):
            with self.subTest(missing=path):
                self.write_archive(omit=[path])
                self.reject("archive is missing")

    def test_rejects_wrong_release_or_target(self):
        self.write_archive(version="1.2.4")
        self.reject("unexpected directory")
        self.write_archive(arch="aarch64")
        self.reject("unexpected directory")
        self.write_archive()
        self.reject("Choose a numeric release version", version="../1.2.3")
        self.reject("supported Linux architecture", arch="amd64")

    def test_rejects_wrong_content_at_expected_paths(self):
        arm = self.fixture("aarch64")
        files = self.fixture(ARCH)
        cases = {
            "bin/rex-tui": (arm["bin/rex-tui"], "matching 64-bit Linux ELF header"),
            NOTICES: (arm[NOTICES], "not match the Linux target"),
            ICON: (files[ICON.replace("16x16", "24x24")], "expected square PNG header"),
            DESKTOP: ((0o644, files[DESKTOP][1].replace(b"Exec=rex-gui", b"Exec=rex-tui")), "launcher ID and command"),
        }
        for name, (replacement, message) in cases.items():
            with self.subTest(file=name):
                self.write_archive({**files, name: replacement})
                self.reject(message)

    def test_rejects_invalid_desktop_syntax(self):
        files = self.fixture(ARCH)
        mode, desktop = files[DESKTOP]
        for invalid in (desktop.replace(b"[Desktop Entry]", b"[Desktop Entry] trailing text"),
                        desktop + b";not a desktop entry comment\n"):
            with self.subTest(line=invalid):
                self.write_archive({**files, DESKTOP: (mode, invalid)})
                self.reject("desktop entry has invalid syntax")

    def test_bounds_compressed_and_unpacked_sizes(self):
        self.write_archive()
        with patch.object(payload, "MAX_ARCHIVE_BYTES", 1):
            self.reject("compressed size limit")
        files = self.fixture(ARCH)
        expanded = sum(len(data) for _, data in files.values())
        with patch.object(payload, "MAX_PAYLOAD_BYTES", expanded - 1):
            self.reject("unpacked release payload is too large")
        with patch.object(payload, "MAX_DESKTOP_BYTES", 16):
            self.reject("desktop entry is too large")
        member = self.entry(f"{self.root_name(VERSION, ARCH)}/bin/rex-gui", 0o755, tarfile.REGTYPE)
        member.size = payload.MAX_PAYLOAD_BYTES + 1
        self.archive.write_bytes(gzip.compress(member.tobuf(tarfile.GNU_FORMAT)))
        self.reject("unpacked release payload is too large")

    def test_rejects_bad_headers_truncation_and_data_after_end_marker(self):
        self.write_archive()
        compressed = self.archive.read_bytes()
        raw = gzip.decompress(compressed)
        for data, message in (
            (gzip.compress(b"x" + raw[1:]), "invalid tar, gzip or launcher data"),
            (gzip.compress(raw[:600]), "archive is truncated"),
            (gzip.compress(raw + b"extra"), "unexpected data after its end marker"),
            (gzip.compress(raw + bytes(tarfile.RECORDSIZE)), "unexpected data after its end marker"),
            (compressed[:-8], "invalid tar, gzip or launcher data"),
        ):
            with self.subTest(message=message):
                self.archive.write_bytes(data)
                self.reject(message)

    def test_refuses_non_private_nonempty_and_linked_staging(self):
        self.write_archive()
        self.staging.chmod(0o755)
        self.reject("empty staging directory")
        self.staging.chmod(0o700)
        sentinel = self.staging / "keep"
        sentinel.write_bytes(b"retain this")
        with self.assertRaisesRegex(ValueError, "empty staging directory"):
            self.stage()
        self.assertEqual(list(self.staging.iterdir()), [sentinel])
        self.assertEqual(sentinel.read_bytes(), b"retain this")
        link = self.scratch / "link"
        link.symlink_to(self.staging)
        with self.assertRaisesRegex(ValueError, "empty staging directory"):
            self.stage(staging=link)
        self.assertEqual(list(self.staging.iterdir()), [sentinel])

    def test_cleans_up_its_tree_on_write_failure(self):
        self.write_archive()
        with patch.object(payload.os, "fchmod", side_effect=OSError("injected write error")):
            with self.assertRaisesRegex(OSError, "injected write error"):
                self.stage()
        self.assertEqual(list(self.staging.iterdir()), [])
        self.assertEqual(self.sentinel.read_bytes(), b"outside staging")

    def test_cli_stages_the_archive(self):
        self.write_archive()
        result = subprocess.run(
            [sys.executable, "-I", "-B", SCRIPTS / "release_payload.py",
             VERSION, ARCH, self.archive, self.staging],
            text=True, capture_output=True, check=True,
        )
        path = self.staging / self.root_name(VERSION, ARCH)
        self.assertEqual(result.stdout.strip(), str(path))
        self.assert_tree(path, self.fixture(ARCH))


if __name__ == "__main__":
    unittest.main()
