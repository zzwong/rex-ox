#!/usr/bin/env python3
"""Exercise install ownership with isolated directories."""

import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import release_ownership as ownership


class ReleaseOwnershipTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-ownership-")))
        self.home = self.root / "isolated home"
        self.home.mkdir()
        self.bin = self.home / "client bin"
        self.data = self.home / "desktop data"
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.enterContext(patch.dict(os.environ, {"HOME": str(self.home), "PATH": str(self.tools)}, clear=True))

    def write(self, path, data=b"fixture\n", mode=0o644):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        path.chmod(mode)

    def write_install_files(self, kind):
        for name, path in ownership.destinations(kind, self.bin, self.data).items():
            self.write(path, name.encode(), 0o755 if name.startswith("bin/") else 0o644)

    def install_source(self):
        self.write_install_files("source")
        ownership.record(self.bin, self.data, "1.2.3")

    def test_source_refuses_partial_tarball_stores(self):
        for store in (self.bin / ".rex-ox-releases-v1", self.data / ".rex-ox-installer-v1"):
            with self.subTest(store=store.name):
                store.mkdir(parents=True, mode=0o700)
                self.assertEqual(ownership.inspect(self.bin, self.data)[0], "release store")
                with self.assertRaisesRegex(ValueError, "Managed tarball store"):
                    ownership.require_install(self.bin, self.data)
                store.rmdir()
                store.symlink_to(self.home / "missing")
                with self.assertRaisesRegex(ValueError, "Managed tarball store"):
                    ownership.require_install(self.bin, self.data)
                store.unlink()

    def test_source_does_not_offer_to_move_orphaned_tarball_links(self):
        self.write(self.bin / "rex-gui")
        link = self.bin / "rex-tui"
        for store in (".rex-ox-releases-v1/current/payload", ".rex-ox-installer-v1/current"):
            with self.subTest(store=store):
                target = self.home / "other root" / store / "bin/rex-tui"
                link.symlink_to(target)
                with self.assertRaisesRegex(ValueError, "Managed tarball store or link") as refused:
                    ownership.require_install(self.bin, self.data)
                self.assertNotIn("back up", str(refused.exception))
                self.assertEqual(link.readlink(), target)
                link.unlink()

    def test_source_accepts_its_receipt_and_refuses_legacy_tarball_receipts(self):
        self.install_source()
        self.assertEqual(ownership.inspect(self.bin, self.data), ("source/local", "1.2.3"))
        ownership.require_install(self.bin, self.data)
        self.bin, self.data = self.home / "second bin", self.home / "second data"
        self.write_install_files("tarball")
        contents = ownership.receipt_bytes({
            "schema": 1, "kind": "tarball", "bin": str(self.bin), "data": str(self.data), "version": "1.2.3",
            "archive_sha256": "a" * 64, "files": ownership.hashes("tarball", self.bin, self.data),
        })
        for path in ownership.receipt_paths(self.bin, self.data):
            self.write(path, contents, 0o600)
        self.assertEqual(ownership.inspect(self.bin, self.data), ("managed user tarball", "1.2.3"))
        with self.assertRaisesRegex(ValueError, "managed user tarball"):
            ownership.require_install(self.bin, self.data)
        with self.assertRaisesRegex(ValueError, "install receipt"):
            ownership.require_install(self.home / "fresh cargo bin", self.data)

    def test_manually_copied_files_and_mixed_pairs_are_unknown(self):
        self.write(self.bin / "rex-gui", mode=0o755)
        self.assertEqual(ownership.inspect(self.bin, self.data)[0], "unknown")
        self.install_source()
        self.write(self.bin / "rex-tui", b"replaced\n", 0o755)
        with self.assertRaisesRegex(ValueError, "Installed files differ"):
            ownership.require_install(self.bin, self.data)

    def test_data_only_collisions_are_not_adopted(self):
        for relative in (ownership.DESKTOP, *ownership.ICONS):
            with self.subTest(path=relative):
                path = self.data / relative
                self.write(path)
                with self.assertRaisesRegex(ValueError, "No matching install receipt"):
                    ownership.require_install(self.bin, self.data)
                self.assertEqual(path.read_bytes(), b"fixture\n")
                path.unlink()
        self.assertFalse(self.bin.exists())

    def test_moved_roots_do_not_inherit_receipt(self):
        self.install_source()
        new_bin, new_data = self.home / "moved bin", self.home / "moved data"
        self.bin.rename(new_bin)
        self.data.rename(new_data)
        with self.assertRaisesRegex(ValueError, "receipts refer to different roots"):
            ownership.require_install(new_bin, new_data)

    def test_edited_missing_or_linked_receipts_are_unknown(self):
        self.install_source()
        receipt, duplicate = ownership.receipt_paths(self.bin, self.data)
        original = receipt.read_bytes()
        unrelated = self.root / "marker"
        self.write(unrelated, original, 0o600)
        for mutation in ("edit", "remove", "symlink", "hardlink", "public"):
            with self.subTest(mutation=mutation):
                receipt.unlink()
                if mutation == "edit":
                    self.write(receipt, original.replace(b"1.2.3", b"2.0.0"), 0o600)
                elif mutation == "symlink":
                    receipt.symlink_to(unrelated)
                elif mutation == "hardlink":
                    receipt.hardlink_to(unrelated)
                elif mutation == "public":
                    self.write(receipt, original)
                self.assertEqual(ownership.inspect(self.bin, self.data)[0], "unknown")
                self.assertEqual(unrelated.read_bytes(), original)
                self.assertEqual(duplicate.read_bytes(), original)
                receipt.unlink(missing_ok=True)
                self.write(receipt, original, 0o600)
        edited = original.replace(b'"schema": 1', b'"schema": 9')
        self.write(receipt, edited, 0o600)
        self.write(duplicate, edited, 0o600)
        self.assertEqual(ownership.inspect(self.bin, self.data)[0], "unknown")

    def test_symlink_ancestors_and_executable_links_are_refused(self):
        outside = self.root / "outside"
        outside.mkdir()
        self.data.symlink_to(outside, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "without symlinks"):
            ownership.require_install(self.bin, self.data)
        self.assertEqual(list(outside.iterdir()), [])
        self.data.unlink()
        self.bin.mkdir()
        (self.bin / "rex-gui").symlink_to(outside / "absent")
        with self.assertRaisesRegex(ValueError, "No matching install receipt"):
            ownership.require_install(self.bin, self.data)

    def test_source_refuses_overlapping_file_destinations(self):
        with self.assertRaisesRegex(ValueError, "overlap"):
            ownership.require_install(self.data / ownership.DESKTOP, self.data)
        self.assertEqual(list(self.home.iterdir()), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
