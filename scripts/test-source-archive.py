#!/usr/bin/env python3
"""Exercise the source archive checker against the bytes a recipient gets."""

import io
from pathlib import Path
import subprocess
import sys
import tarfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
IMAGE = "vendor/gpui-pre/examples/image/exif-orientation-rotate-180.jpg"
ARGS = "crates/gui/tests/fixtures/mac-setting-args.json"
ENUMS = "crates/gui/tests/fixtures/mac-setting-enums.json"
GIT_COLOUR_MARK = "crates/gui/assets/marks/colour/git.svg"
NEW_MASK = "crates/gui/assets/marks/openclaw.svg"
NEW_COLOUR_MARK = "crates/gui/assets/marks/colour/flutter.svg"


class SourceArchiveTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.source = subprocess.check_output(["git", "archive", "HEAD"], cwd=ROOT)

    def run_checker(self, *, omit=None, replace=None, contents=None):
        data = io.BytesIO()
        with tarfile.open(fileobj=io.BytesIO(self.source)) as original:
            with tarfile.open(fileobj=data, mode="w") as modified:
                for member in original:
                    if member.name == omit:
                        continue
                    if member.name == replace:
                        member.size = len(contents)
                        modified.addfile(member, io.BytesIO(contents))
                    else:
                        modified.addfile(member, original.extractfile(member) if member.isfile() else None)
        return subprocess.run(
            [sys.executable, "-I", "-B", str(ROOT / "scripts/check-source-archive.py")],
            input=data.getvalue(), capture_output=True, check=False,
        )

    def test_clean_archive(self):
        result = self.run_checker()
        self.assertEqual(result.returncode, 0, result.stderr.decode())

    def test_rejects_replaced_root_licence(self):
        for contents in (b"", b"MIT License\n"):
            with self.subTest(contents=contents):
                result = self.run_checker(replace="LICENSE", contents=contents)
                self.assertEqual(result.returncode, 1, result.stderr.decode())
                self.assertIn(b"differs from the reviewed file: LICENSE\n", result.stderr)

    def test_rejects_missing_or_truncated_third_party_notices(self):
        for path in (
            ".github/rust-matcher.LICENSE",
            "crates/gui/assets/glyphs/SOURCES.md",
            "crates/gui/assets/marks/SOURCES.md",
            "packaging/linux/notices/x11-rgb.txt",
        ):
            with self.subTest(path=path, change="omit"):
                result = self.run_checker(omit=path)
                self.assertEqual(result.returncode, 1, result.stderr.decode())
                self.assertIn(f"source archive lacks {path}\n".encode(), result.stderr)
            with self.subTest(path=path, change="truncate"):
                result = self.run_checker(replace=path, contents=b"")
                self.assertEqual(result.returncode, 1, result.stderr.decode())
                self.assertIn(f"differs from the reviewed file: {path}\n".encode(), result.stderr)

    def test_rejects_missing_colour_mark(self):
        result = self.run_checker(omit=GIT_COLOUR_MARK)
        self.assertEqual(result.returncode, 1, result.stderr.decode())
        self.assertIn(f"source archive lacks {GIT_COLOUR_MARK}\n".encode(), result.stderr)

    def test_rejects_changed_colour_mark(self):
        result = self.run_checker(replace=GIT_COLOUR_MARK, contents=b"<svg/>")
        self.assertEqual(result.returncode, 1, result.stderr.decode())
        self.assertIn(f"differs from the reviewed file: {GIT_COLOUR_MARK}\n".encode(), result.stderr)

    def test_rejects_missing_or_changed_new_batch_artwork(self):
        for path in (NEW_MASK, NEW_COLOUR_MARK):
            for mutation in ({"omit": path}, {"replace": path, "contents": b"<svg/>"}):
                with self.subTest(mutation=mutation):
                    result = self.run_checker(**mutation)
                    self.assertEqual(result.returncode, 1, result.stderr.decode())
                    change = "lacks" if "omit" in mutation else "differs from the reviewed file:"
                    self.assertIn(f"source archive {change} {path}\n".encode(), result.stderr)

    def test_rejects_replacement_image(self):
        result = self.run_checker(replace=IMAGE, contents=b"\x89PNG\r\n\x1a\n")
        self.assertEqual(result.returncode, 1, result.stderr.decode())
        self.assertIn(IMAGE.encode(), result.stderr)

    def test_rejects_missing_or_replaced_interface_vectors(self):
        for path in (ARGS, ENUMS):
            for mutation in ({"omit": path}, {"replace": path, "contents": b"{}"}):
                with self.subTest(mutation=mutation):
                    result = self.run_checker(**mutation)
                    self.assertEqual(result.returncode, 1, result.stderr.decode())
                    self.assertIn(path.encode(), result.stderr)


if __name__ == "__main__":
    unittest.main()
