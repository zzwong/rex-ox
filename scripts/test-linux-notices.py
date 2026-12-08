#!/usr/bin/env python3
"""Exercise notice provenance and package-content checks without modifying inputs."""

from contextlib import redirect_stdout
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import runpy
import shutil
import struct
import subprocess
import tarfile
from tempfile import TemporaryDirectory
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

    def test_text_wrapper_patch_has_no_deletions(self):
        text = (HERE.parent / "patches/gpui-pre-0.3.14-original-text-example.patch").read_text()
        self.assertFalse(
            any(line.startswith("-") and not line.startswith("--- ") for line in text.splitlines()),
            "the example patch must contain no deletion lines",
        )

    def test_vendor_replay_example_match_is_quiet(self):
        helper = Path(__file__).resolve().with_name("verify-vendor-example-match.sh")
        cases = (
            ("both absent", "absent", "absent", 0),
            ("identical", "ordinary", "ordinary", 0),
            ("mismatch", "ordinary", "different", 1),
            ("left absent", "absent", "ordinary", 1),
            ("right absent", "ordinary", "absent", 1),
            ("directory", "directory", "ordinary", 1),
            ("left dangling", "dangling", "absent", 1),
            ("right dangling", "absent", "dangling", 1),
            ("valid symlink", "symlink", "ordinary", 1),
        )
        for label, left, right, expected in cases:
            with self.subTest(case=label), TemporaryDirectory() as tmp:
                root = Path(tmp)
                target = root / "target"
                target.write_bytes(b"synthetic example\n")
                paths = (root / "left", root / "right")
                for path, kind in zip(paths, (left, right)):
                    if kind == "ordinary":
                        path.write_bytes(b"synthetic example\n")
                    elif kind == "different":
                        path.write_bytes(b"synthetic mismatch\n")
                    elif kind == "directory":
                        path.mkdir()
                    elif kind == "dangling":
                        path.symlink_to(root / "missing")
                    elif kind == "symlink":
                        path.symlink_to(target)
                result = subprocess.run(
                    ["sh", str(helper), *(str(path) for path in paths)],
                    capture_output=True,
                    timeout=5,
                    check=False,
                )
                self.assertFalse(bool(result.stdout), "comparison wrote stdout")
                self.assertFalse(bool(result.stderr), "comparison wrote stderr")
                self.assertEqual(result.returncode, expected)

    def test_text_wrapper_uses_original_sample(self):
        source_bytes = (HERE.parent / "vendor/gpui-pre/examples/text_wrapper.rs").read_bytes()
        self.assertEqual(
            sha256(source_bytes).hexdigest(),
            "409d2988ec584fcc5b3e6b89a8bf4f46a7cbd4fb4270d2438063cce6483d980e",
        )
        # Patch replay ignores leading prose, so pin the whole patch as well.
        patch_bytes = (HERE.parent / "patches/gpui-pre-0.3.14-original-text-example.patch").read_bytes()
        self.assertEqual(
            sha256(patch_bytes).hexdigest(),
            "df32a8739ade2e423ee6508f8d06b0c3b1eaf1f21b15972407faff66026602ac",
            "the text-wrapping example patch changed",
        )
        source = source_bytes.decode("utf-8")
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

    def test_client_runtime_has_no_ring_provider(self):
        lock = GENERATOR["tomllib"].loads((HERE.parent / "Cargo.lock").read_text())
        # Cargo rejects an inverse query for a crate absent from the lockfile.
        if not any(package["name"] == "ring" for package in lock["package"]):
            return
        for target in GENERATOR["TARGETS"]:
            with self.subTest(target=target):
                tree = GENERATOR["output"]("cargo", "tree", "--locked", "-e", "normal", "-p", "rex-gui", "-p",
                                           "rex-tui", "--target", target, "-i", "ring")
                self.assertFalse(tree.strip(), "Keep AWS-LC as the only runtime rustls provider: a second provider "
                                              f"makes ClientConfig::builder() panic.\n{tree}")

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
    def test_package_build_selects_forced_aws_lc_config(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            scripts = root / "scripts"
            scripts.mkdir()
            config = Path("packaging/linux/cargo-release.toml")
            (root / config).parent.mkdir(parents=True)
            shutil.copyfile(HERE / "package-linux.sh", scripts / "package-linux.sh")
            shutil.copyfile(HERE.parent / config, root / config)
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "1.0.0"\n')
            (root / "libghostty-vt.a").touch()
            message = json.dumps({"reason": "build-script-executed", "package_id": "registry+fixture#ghostty-vt-sys@0.9.0",
                                  "linked_libs": ["static=ghostty-vt"], "linked_paths": [f"native={root}"]})
            for name, text in (
                ("cargo", 'printf "%s\\n" "$@" >&2; env | grep "^AWS_LC_SYS_" >&2; printf "%s\\n" "$CARGO_MESSAGE"'),
                ("readelf", "printf '%s\\n' 'File: fixture' 'Machine: AArch64'"),
            ):
                tool = root / name
                tool.write_text(f"#!/bin/sh\n{text}\n")
                tool.chmod(0o755)
            forced = GENERATOR["tomllib"].loads((root / config).read_text())["env"]
            for target in GENERATOR["TARGETS"]:
                with self.subTest(target=target):
                    suffix = target.replace("-", "_")
                    result = subprocess.run(
                        ["sh", scripts / "package-linux.sh", "--compile-only"],
                        env={**os.environ, "PATH": f"{root}:{os.environ['PATH']}", "CARGO_BUILD_TARGET": target,
                             "CARGO_MESSAGE": message, "AWS_LC_SYS_USE_SYSTEM": "1", "AWS_LC_SYS_STATIC": "0"},
                        capture_output=True, check=True, text=True, timeout=5,
                    )
                    output = result.stderr.splitlines()
                    self.assertEqual(output[output.index("--config") + 1], str(root / config))
                    for name, value in (("AWS_LC_SYS_USE_SYSTEM", "0"), ("AWS_LC_SYS_STATIC", "1")):
                        self.assertIn(f"{name}={value}", output)
                        for key in (name, f"{name}_{suffix}"):
                            self.assertEqual(forced[key], {"value": value, "force": True})

    def test_arm_package_checks_the_archive_linked_by_cargo(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts").mkdir()
            package = root / "scripts/package-linux.sh"
            shutil.copyfile(HERE / package.name, package)
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "1.0.0"\n')
            cargo = root / "cargo"
            cargo.write_text('#!/bin/sh\nexec cat "$CARGO_MESSAGES"\n')
            cargo.chmod(0o755)
            zig_out = root / "split build" / "zig-out"
            lib_dir = zig_out / "lib"
            lib_dir.mkdir(parents=True)
            header = zig_out / "include/ghostty/vt.h"
            header.parent.mkdir(parents=True)
            header.touch()
            messages = root / "cargo.jsonl"
            messages.write_text(json.dumps({"reason": "build-script-executed",
                                            "package_id": "registry+fixture#ghostty-vt-sys@0.9.0",
                                            "linked_libs": ["static=ghostty-vt"],
                                            "linked_paths": [f"native={lib_dir}"],
                                            "out_dir": str(zig_out.parent)}) + "\nfixture build diagnostic\n")
            archive = lib_dir / "libghostty-vt.a"
            env = {**os.environ, "PATH": f"{root}:{os.environ['PATH']}", "CARGO_MESSAGES": str(messages),
                   "CARGO_BUILD_TARGET": "aarch64-unknown-linux-gnu"}
            env.pop("GHOSTTY_VT_LIB_DIR", None)
            output = root / "zig-out-path"
            for machines in ((183,), (62,), (183, 62)):
                with self.subTest(machines=machines):
                    objects = []
                    for i, machine in enumerate(machines):
                        obj = root / f"member{i}.o"
                        # ELF64 little-endian relocatable header; readelf needs no target toolchain.
                        ident = b"\x7fELF\x02\x01\x01".ljust(16, b"\0")
                        obj.write_bytes(struct.pack("<16sHHIQQQIHHHHHH", ident, 1, machine, 1,
                                                    0, 0, 0, 0, 64, 0, 0, 0, 0, 0))
                        objects.append(obj)
                    archive.unlink(missing_ok=True)
                    output.unlink(missing_ok=True)
                    subprocess.run(["ar", "rcS", archive, *objects], check=True, timeout=5)
                    result = subprocess.run(["sh", package, "--compile-only", "--ghostty-zig-out", output],
                                            env=env, capture_output=True, text=True, timeout=5)
                    if machines == (183,):
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertIn("1 AArch64 ELF members", result.stdout)
                        self.assertIn("fixture build diagnostic", result.stderr)
                        self.assertEqual(output.read_text(), f"{zig_out}\n")
                    else:
                        self.assertEqual(result.returncode, 1, result.stderr)
                        self.assertIn("wrong architecture in libghostty-vt.a", result.stderr)
                        self.assertFalse(output.exists())

    def test_needed_rejects_shared_tls_libraries_and_build_paths(self):
        with TemporaryDirectory() as tmp:
            readelf = Path(tmp) / "readelf"
            readelf.write_text('#!/bin/sh\nprintf "%s\\n" "$DYNAMIC"\n')
            readelf.chmod(0o755)
            for tags, error in (
                ("(NEEDED) Shared library: [libc.so.6]", None),
                ("(NEEDED) Shared library: [libsslhelper.so.1]", None),
                ("(NEEDED) Shared library: [libcrypto.so.3]", "links to a shared TLS library"),
                ("(NEEDED) Shared library: [libssl.so]", "links to a shared TLS library"),
                ("(NEEDED) Shared library: [libcrypto-awslc.so]", "links to a shared TLS library"),
                ("(NEEDED) Shared library: [libaws_lc_0_47_0_crypto.so]", "links to a shared TLS library"),
                ("(NEEDED) Shared library: [/fixture/libc.so.6]", "refers to build-machine library paths"),
                ("(RUNPATH) Library runpath: [/fixture]", "refers to build-machine library paths"),
            ):
                with self.subTest(tags=tags):
                    result = subprocess.run(["sh", HERE / "check-linux-needed.sh", "fixture"],
                                            env={**os.environ, "PATH": f"{tmp}:{os.environ['PATH']}", "DYNAMIC": tags},
                                            capture_output=True, text=True, timeout=5)
                    if error:
                        self.assertEqual(result.returncode, 1)
                        self.assertIn(error, result.stderr)
                    else:
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertEqual(result.stdout.strip(), tags)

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
