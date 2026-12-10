#!/usr/bin/env python3
"""Exercise install ownership with isolated directories and package databases."""

from contextlib import redirect_stdout
import io
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import release_ownership as ownership
import install_local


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
        self.enterContext(patch.object(ownership, "SYSTEM_TOOL_PATH", ""))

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

    def test_pre_receipt_backup_commands_round_trip_and_install(self):
        self.bin = self.home / "bin with ' quote"
        for path in ownership.inventory(self.bin, self.data).values():
            self.write(path)
        link = self.bin / "rex-linux"
        link.unlink()
        link.symlink_to(self.root / "missing")
        with self.assertRaises(ValueError) as refused:
            ownership.require_install(self.bin, self.data)
        text = str(refused.exception)
        self.assertIn("No matching install receipt", text)
        commands = "\n".join(line for line in text.splitlines() if line.startswith(("mkdir ", "mv ")))
        self.assertEqual(commands.count("mv -n -- "), len(ownership.inventory(self.bin, self.data)))
        subprocess.run(["/bin/sh", "-eu", "-c", commands], check=True, env={**os.environ, "PATH": "/usr/bin:/bin"})
        backup = next((self.home / ".local/state/rex-ox").iterdir())
        for relative, path in ownership.inventory(self.bin, self.data).items():
            self.assertFalse(os.path.lexists(path))
            self.assertTrue(os.path.lexists(backup / relative))
        self.assertTrue((backup / "bin/rex-linux").is_symlink())
        real_run = subprocess.run

        def run(args, **kwargs):
            if Path(args[0]).name == "build-cache.sh":
                client = args[args.index("--path") + 1].name
                self.write(self.bin / f"rex-{client}", mode=0o755)
                return subprocess.CompletedProcess(args, 0)
            return real_run(args, **kwargs)

        with patch.object(install_local.subprocess, "run", side_effect=run), patch.dict(os.environ, {"PATH": "/usr/bin:/bin"}):
            install_local.install(self.bin, self.data)
        self.assertEqual(ownership.inspect(self.bin, self.data)[0], "source/local")

    def test_backup_omits_package_owned_and_indeterminate_paths(self):
        owned = self.bin / "rex-gui"
        other = self.bin / "rex-tui"
        self.write(owned)
        self.write(other)
        query = self.tools / "dpkg-query"
        self.write(query, b'''#!/bin/sh
case "$3" in
  *rex-gui) printf 'rex-ox: %s\\n' "$3" ;;
  *) printf 'dpkg-query: no path found matching pattern %s\\n' "$3" >&2; exit 1 ;;
esac
''', 0o755)
        with self.assertRaises(ValueError) as refused:
            ownership.require_install(self.bin, self.data)
        text = str(refused.exception)
        self.assertIn(f"{owned}: owned by dpkg", text)
        moved = [shlex.split(line)[3] for line in text.splitlines() if line.startswith("mv -n -- ")]
        self.assertNotIn(str(owned), moved)
        self.assertIn(str(other), moved)
        self.write(query, b"#!/bin/sh\nexit 2\n", 0o755)
        with self.assertRaises(ValueError) as refused:
            ownership.require_install(self.bin, self.data)
        self.assertIn("owner could not be determined", str(refused.exception))
        self.assertNotIn("mv -n --", str(refused.exception))

    def test_backup_query_can_run_helpers_on_the_system_path(self):
        path = self.bin / "rex-gui"
        self.write(path)
        system_tools = self.root / "system tools"
        self.write(system_tools / "rpm", b'#!/bin/sh\nexec rpm-helper "$@"\n', 0o755)
        self.write(system_tools / "rpm-helper", b'#!/bin/sh\nexit 1\n', 0o755)
        with patch.object(ownership, "SYSTEM_TOOL_PATH", str(system_tools)):
            self.assertIsNone(ownership.backup_owner(path))
            self.write(system_tools / "rpm-helper", b'#!/bin/sh\necho rex-ox\n', 0o755)
            self.assertEqual(ownership.backup_owner(path), "rpm")

    def test_relative_state_home_is_ignored(self):
        self.write(self.bin / "rex-gui")
        with patch.dict(os.environ, {"XDG_STATE_HOME": "relative"}):
            text = ownership.backup_guidance(self.bin, self.data)
        self.assertIn(str(self.home / ".local/state/rex-ox/install-backup-"), text)

    def test_source_refuses_partial_tarball_stores(self):
        for store in (self.bin / ".rex-ox-releases-v1", self.data / ".rex-ox-installer-v1"):
            with self.subTest(store=store.name):
                store.mkdir(parents=True, mode=0o700)
                self.assertEqual(ownership.inspect(self.bin, self.data, source=True)[0], "release store")
                with self.assertRaisesRegex(ValueError, "Managed tarball store"):
                    ownership.require_install(self.bin, self.data)
                store.rmdir()
                store.symlink_to(self.home / "missing")
                with self.assertRaisesRegex(ValueError, "Managed tarball store"):
                    ownership.require_install(self.bin, self.data)
                store.unlink()

    def test_status_reports_package_executables_with_a_tarball_data_store(self):
        (self.data / ".rex-ox-installer-v1").mkdir(parents=True)
        for name in ownership.CLIENTS:
            self.write(self.bin / name, mode=0o755)
        output = io.StringIO()
        with patch.dict(os.environ, {"PATH": str(self.bin)}), \
             patch.object(ownership, "package_owner", return_value="dpkg"), redirect_stdout(output):
            ownership.print_status(self.bin, self.data, source=True)
        self.assertIn(f"Install ownership: package manager. {ownership.GUIDANCE['dpkg']}", output.getvalue())
        for name in ownership.CLIENTS:
            self.assertIn(f"PATH {name}: {self.bin / name} (package manager)", output.getvalue())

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
                self.assertNotIn("mv -n --", str(refused.exception))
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

    def test_package_managers_report_upgrade_guidance_for_resolved_paths(self):
        package_bin = self.root / "package files" / "bin"
        self.bin.mkdir()
        for name in ownership.CLIENTS:
            self.write(package_bin / name, mode=0o755)
            (self.bin / name).symlink_to(package_bin / name)
        for manager, command in ownership.PACKAGE_QUERIES:
            with self.subTest(manager=manager):
                output = 'printf "rex-ox: %s\\n" "$3"' if manager == "dpkg" else 'printf "rex-ox\\n"'
                query = f'[ "$1" = "{command[1]}" ] && [ "$2" = -- ]\ncase "$3" in\n'
                query += f'    "{package_bin}"/rex-*) {output} ;;\n    *) exit 1 ;;\nesac\n'
                stub = self.tools / command[0]
                self.write(stub, ("#!/bin/sh\nset -eu\n" + query).encode(), 0o755)
                kind, detail = ownership.inspect(self.bin, self.data)
                self.assertEqual((kind, detail), ("package manager", ownership.GUIDANCE[manager]))
                with self.assertRaises(ValueError) as refusal:
                    ownership.require_install(self.bin, self.data)
                self.assertEqual(str(refusal.exception), detail)
                if manager == "dpkg":
                    (self.bin / "rex-tui").unlink()
                    self.write(self.bin / "rex-tui", mode=0o755)
                    self.assertIn("Mixed client ownership", ownership.inspect(self.bin, self.data)[1])
                    (self.bin / "rex-tui").unlink()
                    (self.bin / "rex-tui").symlink_to(package_bin / "rex-tui")
                stub.unlink()

    def test_nix_profile_links_are_classified_without_a_package_query(self):
        store = self.root / "fenced nix store"
        output = store / "store-hash-rex-ox"
        self.bin.mkdir()
        for name in ownership.CLIENTS:
            self.write(output / "bin" / name, mode=0o755)
            (self.bin / name).symlink_to(output / "bin" / name)
        with patch.object(ownership, "NIX_STORE", store):
            self.assertEqual(ownership.inspect(self.bin, self.data), ("package manager", ownership.GUIDANCE["nix"]))
            with self.assertRaises(ValueError) as refusal:
                ownership.require_install(self.bin, self.data)
            self.assertEqual(str(refusal.exception), ownership.GUIDANCE["nix"])
        self.assertFalse(self.data.exists())

    def test_path_shadowing_is_separate_from_selected_root_ownership(self):
        self.install_source()
        self.write(self.tools / "rex-gui", mode=0o755)
        with patch.dict(os.environ, {"PATH": f"{self.tools}:{self.bin}"}), redirect_stdout(io.StringIO()) as out:
            ownership.print_status(self.bin, self.data)
        self.assertIn("Install ownership: source/local", out.getvalue())
        self.assertIn(f"PATH rex-gui: {self.tools / 'rex-gui'} (outside the selected bin root", out.getvalue())
        self.assertIn("PATH resolves the clients from different bin directories.", out.getvalue())

    def test_status_command_does_not_create_install_roots(self):
        roots = ["--bin", str(self.bin), "--data", str(self.data)]
        result = subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "release_ownership.py", *roots],
                                capture_output=True, check=True, text=True)
        self.assertIn("Install ownership: empty", result.stdout)
        self.assertEqual(list(self.home.iterdir()), [])


if __name__ == "__main__":
    unittest.main(verbosity=2)
