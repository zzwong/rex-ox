#!/usr/bin/env python3
"""Exercise notice provenance and package-content checks without modifying inputs."""

from contextlib import redirect_stdout
from hashlib import sha256
import io
from pathlib import Path
import runpy
import tarfile
import unittest
from unittest.mock import patch


HERE = Path(__file__).resolve().parent
GENERATOR = runpy.run_path(str(HERE / "generate-linux-notices.py"))
PACKAGE_CHECK = runpy.run_path(str(HERE / "check-linux-package-notices.py"))


class NoticeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.inputs = GENERATOR["INPUTS"]
        cls.review = GENERATOR["tomllib"].loads(GENERATOR["read"](cls.inputs / "review.toml"))
        cls.packages = GENERATOR["release_crates"]("x86_64-unknown-linux-gnu")
        kit, selected, defaults = GENERATOR["gpui_icons"](cls.packages, cls.review)
        cls.groups = GENERATOR["reviewed_file_sets"](cls.packages, kit, selected | defaults)

    def test_reviewed_file_sets(self):
        GENERATOR["verify_file_sets"](self.groups, self.review["file_set_sha256"])

    def test_text_wrapper_distribution_omits_borrowed_prose(self):
        for relative in (
            "vendor/gpui-pre/examples/text_wrapper.rs",
            "patches/gpui-pre-0.3.14-original-text-example.patch",
        ):
            with self.subTest(file=relative):
                text = (HERE.parent / relative).read_text()
                self.assertFalse("refers to a lung disease" in text, "borrowed prose is present")
                if relative.endswith(".patch"):
                    self.assertFalse(
                        any(line.startswith("-") and not line.startswith("--- ")
                            for line in text.splitlines()),
                        "the example patch must contain no deletion lines",
                    )

    def test_text_wrapper_uses_original_sample(self):
        source = (HERE.parent / "vendor/gpui-pre/examples/text_wrapper.rs").read_text()
        self.assertEqual(source.splitlines()[0], "// Modified by the rex-ox project; see patches/README.md.")
        self.assertIn("pneumonoultramicroscopicsilicovolcanoconiosis", source)
        self.assertIn("你好世界", source)
        self.assertIn("こんにちは", source)
        self.assertIn("plain-text URL https://example.com/", source)

    def test_release_graphs_do_not_include_kde_blur(self):
        for target in GENERATOR["TARGETS"]:
            with self.subTest(target=target):
                packages = (self.packages if target == "x86_64-unknown-linux-gnu"
                            else GENERATOR["release_crates"](target))
                self.assertNotIn("wayland-protocols-plasma", {p["name"] for p in packages.values()})

    def test_changed_bytes_and_missing_inputs_fail_review(self):
        real_read_bytes = Path.read_bytes
        for name, (parent, paths) in self.groups.items():
            # The published licence snapshots include attributions and the linked
            # subtexts. Check those individually rather than sampling the group.
            candidates = paths if name == "notice snapshots" else sorted(paths)[:1]
            for candidate in candidates:
                with self.subTest(group=name, file=candidate.name):
                    def changed_bytes(path):
                        original = real_read_bytes(path)
                        return bytes([original[0] ^ 1]) + original[1:] if path == candidate else original

                    groups = {name: (parent, paths)}
                    digest = {name: self.review["file_set_sha256"][name]}
                    with patch.object(Path, "read_bytes", changed_bytes), self.assertRaisesRegex(ValueError, "review changed"):
                        GENERATOR["verify_file_sets"](groups, digest)
                    with self.assertRaisesRegex(ValueError, "review changed"):
                        GENERATOR["verify_file_sets"]({name: (parent, [p for p in paths if p != candidate])}, digest)

    def test_full_uucode_subtexts_are_shipped(self):
        known_texts = {
            "LICENSE_Bjoern_Hoehrmann": "de219cece932aad5a817bf763393d8d149d378a15d2ad5320e3331eac07626dd",
            "LICENSE_unicode": "1eda5a3b026870c737b22e8bcd4954338612c790db688242e003f41a4fa95175",
        }
        with redirect_stdout(io.StringIO()) as output:
            GENERATOR["native_notices"](self.packages, self.review)
        for filename, digest in known_texts.items():
            with self.subTest(file=filename):
                text = (self.inputs / f"uucode-0.2.0-{filename}.txt").read_bytes()
                self.assertEqual(sha256(text).hexdigest(), digest)
                self.assertIn(f"uucode: licenses/{filename}\n\n" + text.decode().strip(), output.getvalue())


class PackageTests(unittest.TestCase):
    def test_rpm_payload_requires_one_copy_at_the_install_path(self):
        path = PACKAGE_CHECK["NOTICES"]
        expected = {path: b"notice"}
        for names, error in (
            (["./usr/" + path], None),
            (["./" + path], "missing from"),
            (["usr/" + path, "./usr/" + path], "appears twice"),
        ):
            with self.subTest(names=names):
                buf = io.BytesIO()
                with tarfile.open(fileobj=buf, mode="w") as package:
                    for name in names:
                        member = tarfile.TarInfo(name)
                        member.size = len(expected[path])
                        package.addfile(member, io.BytesIO(expected[path]))
                buf.seek(0)
                with tarfile.open(fileobj=buf, mode="r|") as package:
                    if error:
                        with self.assertRaisesRegex(ValueError, error):
                            PACKAGE_CHECK["check_files"](package, "usr/", expected)
                    else:
                        PACKAGE_CHECK["check_files"](package, "usr/", expected)

    def test_legal_files_must_exist_and_match(self):
        check_files = PACKAGE_CHECK["check_files"]
        expected = {PACKAGE_CHECK["APP_LICENSE"]: b"app licence", PACKAGE_CHECK["NOTICES"]: b"target notices"}
        for changed in (None, *expected):
            cases = ("unchanged",) if changed is None else ("missing", "truncated")
            for case in cases:
                with self.subTest(file=changed, case=case):
                    buf = io.BytesIO()
                    with tarfile.open(fileobj=buf, mode="w") as package:
                        for name, content in expected.items():
                            if name == changed:
                                if case == "missing":
                                    continue
                                content = content[:-1]
                            member = tarfile.TarInfo(f"package/{name}")
                            member.size = len(content)
                            package.addfile(member, io.BytesIO(content))
                    buf.seek(0)
                    with tarfile.open(fileobj=buf) as package:
                        if changed is None:
                            check_files(package, "package/", expected)
                        else:
                            with self.assertRaisesRegex(ValueError, "missing from|does not match"):
                                check_files(package, "package/", expected)


if __name__ == "__main__":
    unittest.main()
