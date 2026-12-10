#!/usr/bin/env python3
"""Exercise install ownership with isolated directories and package databases."""

from contextlib import contextmanager, redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import select
import shlex
import signal
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
import release_ownership as ownership
import release_payload as payload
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

    def install(self, kind):
        for name, path in ownership.destinations(kind, self.bin, self.data).items():
            self.write(path, name.encode(), 0o755 if name.startswith("bin/") else 0o644)
        ownership.record(kind, self.bin, self.data, "1.2.3", "a" * 64 if kind == "tarball" else None)

    def test_pre_receipt_backup_commands_round_trip_and_install(self):
        self.bin = self.home / "bin with ' quote"
        for path in ownership.inventory(self.bin, self.data).values():
            self.write(path)
        link = self.bin / "rex-linux"
        link.unlink()
        link.symlink_to(self.root / "missing")
        with self.assertRaises(ValueError) as refused:
            ownership.require_install("source", self.bin, self.data)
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
            ownership.require_install("source", self.bin, self.data)
        text = str(refused.exception)
        self.assertIn(f"{owned}: owned by dpkg", text)
        moved = [shlex.split(line)[3] for line in text.splitlines() if line.startswith("mv -n -- ")]
        self.assertNotIn(str(owned), moved)
        self.assertIn(str(other), moved)
        self.write(query, b"#!/bin/sh\nexit 2\n", 0o755)
        with self.assertRaises(ValueError) as refused:
            ownership.require_install("source", self.bin, self.data)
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

    def test_source_refuses_store_only(self):
        (self.bin / ownership.RELEASE_STORE).mkdir(parents=True, mode=0o700)
        self.assertEqual(ownership.inspect(self.bin, self.data, source=True)[0], "release store")
        self.assertEqual(ownership.inspect(self.bin, self.data)[0], "empty")
        with self.assertRaisesRegex(ValueError, "release store"):
            ownership.require_install("source", self.bin, self.data)

    def test_source_and_tarball_cannot_claim_each_others_files(self):
        self.install("source")
        self.assertEqual(ownership.inspect(self.bin, self.data), ("source/local", "1.2.3"))
        ownership.require_install("source", self.bin, self.data)
        with self.assertRaisesRegex(ValueError, "source install"):
            ownership.require_install("tarball", self.bin, self.data)
        # A second installation can use an independent root pair.
        self.bin, self.data = self.home / "second bin", self.home / "second data"
        self.install("tarball")
        self.assertEqual(ownership.inspect(self.bin, self.data), ("managed user tarball", "1.2.3"))
        with self.assertRaisesRegex(ValueError, "managed user tarball"):
            ownership.require_install("source", self.bin, self.data)
        with self.assertRaisesRegex(ValueError, "install receipt"):
            ownership.require_install("source", self.home / "fresh cargo bin", self.data)

    def test_manually_copied_files_and_mixed_pairs_are_unknown(self):
        self.write(self.bin / "rex-gui", mode=0o755)
        self.assertEqual(ownership.inspect(self.bin, self.data)[0], "unknown")
        self.install("tarball")
        self.write(self.bin / "rex-tui", b"replaced\n", 0o755)
        with self.assertRaisesRegex(ValueError, "Installed files differ"):
            ownership.require_install("tarball", self.bin, self.data)

    def test_data_only_collisions_are_not_adopted(self):
        for relative in (ownership.DESKTOP, *ownership.ICONS):
            with self.subTest(path=relative):
                path = self.data / relative
                self.write(path)
                for kind in ("source", "tarball"):
                    with self.assertRaisesRegex(ValueError, "No matching install receipt"):
                        ownership.require_install(kind, self.bin, self.data)
                self.assertEqual(path.read_bytes(), b"fixture\n")
                path.unlink()
        self.assertFalse(self.bin.exists())

    def test_moved_roots_do_not_inherit_receipt(self):
        self.install("tarball")
        new_bin, new_data = self.home / "moved bin", self.home / "moved data"
        self.bin.rename(new_bin)
        self.data.rename(new_data)
        with self.assertRaisesRegex(ValueError, "receipts refer to different roots"):
            ownership.require_install("tarball", new_bin, new_data)

    def test_edited_missing_or_linked_receipts_are_unknown(self):
        self.install("source")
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
            ownership.require_install("source", self.bin, self.data)
        self.assertEqual(list(outside.iterdir()), [])
        self.data.unlink()
        self.bin.mkdir()
        (self.bin / "rex-gui").symlink_to(outside / "absent")
        with self.assertRaisesRegex(ValueError, "No matching install receipt"):
            ownership.require_install("tarball", self.bin, self.data)

    def test_tarball_cannot_use_cargo_or_overlapping_file_destinations(self):
        cargo_bin, _ = ownership.install_roots("source")
        with self.assertRaisesRegex(ValueError, "outside Cargo"):
            ownership.require_install("tarball", cargo_bin, self.data)
        with self.assertRaisesRegex(ValueError, "overlap"):
            ownership.require_install("source", self.data / ownership.DESKTOP, self.data)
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
                    ownership.require_install("tarball", self.bin, self.data)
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
                ownership.require_install("source", self.bin, self.data)
            self.assertEqual(str(refusal.exception), ownership.GUIDANCE["nix"])
        self.assertFalse(self.data.exists())

    def test_path_shadowing_is_separate_from_selected_root_ownership(self):
        self.install("source")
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


class RunningInstallTests(unittest.TestCase):
    VERSION = "1.2.3"
    ARCH = os.uname().machine

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-running-")))
        self.home = self.root / "fixture home"
        self.home.mkdir()
        self.bin = self.home / "custom bin"
        self.data = self.home / "custom data"
        self.tools = self.root / "package tools"
        self.tools.mkdir()
        self.databases = {manager: (self.root / f"{manager} default database",)
                          for manager, _ in ownership.PACKAGE_QUERIES}
        self.active_db = {manager: self.root / f"{manager} configured database" for manager in self.databases}
        self.active_db["dpkg"] = self.databases["dpkg"][0]
        decoy = self.home / "PATH decoy"
        self.write(decoy / "rex-gui", b"not this install", 0o755)
        self.write(decoy / "dpkg-query", b"#!/bin/sh\nexit 79\n", 0o755)
        self.enterContext(patch.dict(os.environ, {
            "HOME": str(self.home), "PATH": str(decoy), "XDG_DATA_HOME": str(self.home / "other data"),
            "XDG_CONFIG_HOME": str(self.home / "other config"), "XDG_STATE_HOME": str(self.home / "other state"),
            "XDG_CACHE_HOME": str(self.home / "other cache"), "CARGO_HOME": str(self.home / "other cargo"),
            "CARGO_INSTALL_ROOT": str(self.home / "other Cargo root"),
        }, clear=True))
        self.exe = self.bin / "rex-gui"

    def write(self, path, content, mode=0o644):
        ReleaseOwnershipTests.write(self, path, content, mode)

    def populate(self, kind):
        for name, path in ownership.destinations(kind, self.bin, self.data).items():
            if name.startswith("bin/"):
                header = b"\x7fELF\x02\x01\x01".ljust(16, b"\0") + struct.pack("<HHI", 3, payload.ELF_MACHINE[self.ARCH], 1)
                self.write(path, header.ljust(64, b"\0") + name.encode(), 0o755)
            else:
                self.write(path, name.encode())

    def receipt(self, kind):
        ownership.record(kind, self.bin, self.data, self.VERSION, "a" * 64 if kind == "tarball" else None)

    def generation(self):
        import release_generations as generations

        self.populate("tarball")
        install = generations.Install(self.bin, self.data)
        objects = []
        with install.open(create=True, lock=False):
            for key, version in (("a" * 32, self.VERSION), ("b" * 32, "1.2.4")):
                obj = install.store / f"object-{key}"
                objects.append(obj)
                files = {}
                for name, path in install.paths.items():
                    member = generations.member_for(name)
                    contents = path.read_bytes() + version.encode()
                    self.write(obj / member, contents, generations.object_mode(member))
                    files[member] = hashlib.sha256(contents).hexdigest()
                with generations.directory(obj) as fd:
                    generations.write_state(fd, ".files.json", {"version": version, "digest": "a" * 64,
                                                                  "arch": self.ARCH, "commit": "c" * 40, "files": files})
            first = install.new_view("a" * 32, {"version": self.VERSION, "digest": "a" * 64}, self.ARCH)
            second = install.reserve_update("b" * 32, {"version": "1.2.4", "digest": "a" * 64},
                                            self.ARCH, "a" * 32)
            install.switch(first)
            for path in ownership.receipt_paths(self.bin, self.data):
                self.write(path, ownership.receipt_bytes(install.marker), 0o600)
            for name, path in install.paths.items():
                path.unlink()
                path.symlink_to(install.public_link(name))
        return install, first, second, objects

    def snapshot(self):
        def item(path):
            info = path.lstat()
            contents = (os.readlink(path) if path.is_symlink() else
                        hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None)
            return (info.st_dev, info.st_ino, info.st_mode, info.st_mtime_ns, info.st_ctime_ns, contents)

        return {str(path.relative_to(self.root)): item(path) for path in self.root.rglob("*")}

    def check(self, kind, reason, *, path=None, fd=None, nix_store=None, no_queries=False):
        import release_install_status as status

        popen = subprocess.Popen

        def query(command, *args, **kwargs):
            executable = command[0]
            self.assertEqual(Path(executable).parent, self.tools)
            self.assertIn(Path(executable).name, {cmd[0] for _, cmd in ownership.PACKAGE_QUERIES}
                          | {"pacman-conf", "nix-store", "bwrap"})
            self.assertEqual(kwargs["env"], {"HOME": "/", "PATH": str(self.tools), "LC_ALL": "C"})
            return popen(command, *args, **kwargs)

        before = self.snapshot()
        with patch.object(status, "PACKAGE_TOOL_PATH", str(self.tools)), \
                patch.object(status, "NIX_TOOL_PATH", str(self.tools), create=True), \
                patch.object(ownership, "NIX_STORE", nix_store or self.root / "absent nix store"), \
                patch.object(status, "PACKAGE_DATABASES", self.databases), \
                patch.object(status, "FLATPAK_INFO", self.root / ".flatpak-info"), \
                patch.object(socket, "socket", side_effect=AssertionError("status attempted network I/O")) as network, \
                patch.object(subprocess, "Popen", side_effect=query) as run:
            if fd is None:
                with (path or self.exe).open("rb") as exe:
                    result = status.inspect(exe.fileno(), arch=self.ARCH)
            else:
                result = status.inspect(fd, arch=self.ARCH)
        network.assert_not_called()
        if no_queries or (self.root / ".flatpak-info").exists():
            run.assert_not_called()
        self.assertEqual(self.snapshot(), before)
        self.assertEqual((result["kind"], result["reason"]), (kind, reason), result)
        self.assertEqual(result["capabilities"], {"update": False, "recover": False})
        return result

    def database(self, manager):
        name = {"dpkg": "status", "rpm": "rpmdb.sqlite", "pacman": "local/ALPM_DB_VERSION"}[manager]
        return self.active_db[manager] / name

    def stub(self, manager, owned, *, error=False):
        _, command = next(pair for pair in ownership.PACKAGE_QUERIES if pair[0] == manager)
        db = shlex.quote(str(self.active_db[manager]))
        not_owned = {"dpkg": 'dpkg-query: no path found matching pattern $3',
                     "rpm": 'file $3 is not owned by any package', "pacman": 'error: No package owns $3'}[manager]
        line = 'printf "rex-ox: %s\\n" "$3"' if manager == "dpkg" else 'printf "rex-ox\\n"'
        option = "--admindir" if manager == "dpkg" else "--dbpath"
        body = (f'[ "$1" = {option} ] && [ "$2" = {db} ]\nshift 2\n'
                f'[ "$1" = "{command[1]}" ] && [ "$2" = -- ]\n'
                f'if [ "$3" = {shlex.quote(str(owned))} ]; then {line}; exit 0; fi\n'
                f'echo "{not_owned}" >&2\nexit 1\n')
        if manager == "rpm":
            self.write(self.tools / "bwrap", b'#!/bin/sh\nset -eu\n'
                       b'[ "$1 $2 $3 $4 $5 $6" = "--die-with-parent --ro-bind / / --unshare-net --" ]\n'
                       b'shift 6\nexec "$@"\n', 0o755)
            body = ('[ "$1" = --noplugins ]\nshift\n'
                    f'if [ "$1" = --eval ]; then printf "%s\\nsqlite\\n" {db}; exit 0; fi\n' + body)
        if manager == "pacman":
            self.write(self.tools / "pacman-conf", f'#!/bin/sh\n[ "$1" = DBPath ] && printf "%s/\\n" {db}\n'.encode(), 0o755)
        self.write(self.database(manager), b"synthetic database\n")
        path = self.tools / command[0]
        self.write(path, ("#!/bin/sh\nset -eu\n" + ("echo 'database unavailable' >&2\nexit 1\n" if error else body)).encode(), 0o755)
        return path

    def test_direct_build_and_legacy_copies_have_no_authority(self):
        self.write(self.exe, b"direct build", 0o755)
        self.check("unmanaged", "missing_receipt")
        # The checksum installer has no receipt. The detached-key installer has a
        # v1 receipt, but that local data does not prove a verified signature.
        self.populate("tarball")
        self.check("unmanaged", "missing_receipt")
        self.receipt("tarball")
        status = self.check("tarball_v1", "unverified_provenance")
        self.assertEqual(status["running_version"], self.VERSION)

    def test_source_uses_the_running_image_and_receipts_not_cargo_xdg_or_path(self):
        self.populate("source")
        self.receipt("source")
        status = self.check("source", "source_rebuild")
        self.assertEqual(status["running_version"], self.VERSION)
        self.assertEqual(status["identity"]["bin"], str(self.bin))
        self.assertEqual(status["identity"]["data"], str(self.data))
        self.assertTrue(status["path_shadowed"])

    def test_packages_report_owner_of_the_running_file(self):
        self.populate("source")
        self.receipt("source")
        package_exe = self.root / "package copy" / "bin/rex-gui"
        self.write(package_exe, b"package executable", 0o755)
        for manager, _ in ownership.PACKAGE_QUERIES:
            with self.subTest(manager=manager):
                stub = self.stub(manager, package_exe)
                self.check(manager, "package_manager", path=package_exe)
                stub.unlink()
                self.database(manager).unlink()

    def test_empty_or_unrelated_dpkg_database_does_not_mask_rpm_ownership(self):
        import release_install_status as status

        self.write(self.exe, b"package executable", 0o755)
        self.stub("dpkg", self.root / "unrelated")
        self.stub("rpm", self.exe)
        with patch.object(status, "PACKAGE_TOOL_PATH", str(self.tools)), \
                patch.object(status, "PACKAGE_DATABASES", self.databases):
            for contents, entry in ((b"", None), (b"", "format"),
                                    (b"Package: unrelated\nStatus: install ok installed\n", "unrelated.list")):
                with self.subTest(contents=contents, entry=entry):
                    self.write(self.database("dpkg"), contents)
                    if entry:
                        self.write(self.active_db["dpkg"] / "info" / entry, b"fixture\n")
                    queries = status.PackageQueries()
                    self.assertEqual(queries.owner(self.exe), "rpm")
                    self.assertIsNone(queries.owner(self.root / "unowned"))

    def test_empty_dpkg_status_refuses_inconsistent_or_unreadable_info(self):
        import release_install_status as status

        self.stub("dpkg", self.root / "unrelated")
        self.write(self.database("dpkg"), b"")
        info = self.active_db["dpkg"] / "info"
        with (patch.object(status, "PACKAGE_TOOL_PATH", str(self.tools)),
              patch.object(status, "PACKAGE_DATABASES", self.databases),
              patch.object(status, "run_tool", side_effect=AssertionError("queried inconsistent dpkg database"))):
            def assert_unavailable():
                with self.assertRaises(status.Refusal) as refused:
                    status.PackageQueries()
                self.assertEqual(refused.exception.reason, "package_database_unavailable")

            # An empty or dangling list entry is still evidence against an empty database.
            listing = info / "fixture.list"
            self.write(listing, b"")
            assert_unavailable()
            listing.unlink()
            listing.symlink_to(info / "missing")
            assert_unavailable()
            listing.unlink()
            with patch.object(status.os, "scandir", side_effect=PermissionError):
                assert_unavailable()
            info.rmdir()
            self.write(info, b"not a directory")
            assert_unavailable()
            info.unlink()
            info.symlink_to(self.root / "missing")
            assert_unavailable()

    def test_rpm_status_does_not_query_without_read_only_mounts(self):
        self.write(self.exe, b"package executable", 0o755)
        self.stub("rpm", self.exe)
        (self.tools / "bwrap").unlink()
        self.check("unknown", "package_database_unavailable", no_queries=True)

    def test_rpm_status_never_writes_to_the_database(self):
        import release_install_status as status

        tools = {name: shutil.which(name, path=ownership.SYSTEM_TOOL_PATH) for name in ("rpm", "rpmbuild", "bwrap")}
        if not all(tools.values()):
            self.skipTest("requires RPM, rpmbuild and Bubblewrap")
        env = {"HOME": str(self.home), "PATH": ownership.SYSTEM_TOOL_PATH, "LC_ALL": "C", "TMPDIR": str(self.root)}
        probe = subprocess.run([tools["bwrap"], "--ro-bind", "/", "/", "--unshare-net", "--", "/usr/bin/true"],
                               env=env, capture_output=True)
        if probe.returncode:
            self.skipTest("requires Bubblewrap mount and network namespaces")
        spec, build = self.root / "owner.spec", self.root / "build"
        spec.write_text("""Name: rex-lab-owner
Version: 1
Release: 1
Summary: Synthetic RPM owner
License: MIT
BuildArch: noarch
%description
Synthetic RPM owner
%install
mkdir -p %{buildroot}/usr/bin
touch %{buildroot}/usr/bin/rex-gui
%files
/usr/bin/rex-gui
""")
        subprocess.run([tools["rpmbuild"], "--define", f"_topdir {build}", "-bb", spec],
                       env=env, capture_output=True, check=True)
        database = self.active_db["rpm"]
        database.mkdir()
        subprocess.run([tools["rpm"], "--noplugins", "--dbpath", database, "-i", "--justdb", "--nodeps",
                        "--noscripts", next(build.glob("RPMS/noarch/*.rpm"))], env=env, capture_output=True, check=True)
        if not (database / "rpmdb.sqlite").is_file():
            self.skipTest("requires a SQLite RPM database")
        (database / ".rpm.lock").unlink(missing_ok=True)
        unowned = self.root / "unowned"
        self.write(unowned, b"synthetic unowned file")
        with patch.object(status.shutil, "which", side_effect=lambda name, **_: tools.get(name)), \
                patch.object(status, "PACKAGE_DATABASES", self.databases), \
                patch.object(status, "configured_database", return_value=[str(database), "sqlite"]):
            for mode in (0o700, 0o500):
                with self.subTest(mode=oct(mode)):
                    database.chmod(mode)
                    try:
                        before = self.snapshot()
                        queries = status.PackageQueries()
                        self.assertEqual(queries.owner(Path("/usr/bin/rex-gui")), "rpm")
                        self.assertIsNone(queries.owner(unowned))
                        self.assertEqual(self.snapshot(), before)
                    finally:
                        database.chmod(0o700)
            # Some RPM/SQLite versions require these files before opening a WAL database.
            # Regardless of whether the query can answer, it must not recreate them.
            for name in ("rpmdb.sqlite-wal", "rpmdb.sqlite-shm"):
                (database / name).unlink(missing_ok=True)
            before = self.snapshot()
            try:
                self.assertEqual(status.PackageQueries().owner(Path("/usr/bin/rex-gui")), "rpm")
            except status.Refusal as error:
                self.assertEqual(error.reason, "package_database_unavailable")
            self.assertEqual(self.snapshot(), before)

    def test_rpm_query_child_exits_on_inner_timeout(self):
        import release_install_status as status

        bwrap = shutil.which("bwrap", path=ownership.SYSTEM_TOOL_PATH)
        if not bwrap:
            self.skipTest("requires Bubblewrap")
        env = {"HOME": "/", "PATH": ownership.SYSTEM_TOOL_PATH, "LC_ALL": "C"}
        probe = subprocess.run([bwrap, "--ro-bind", "/", "/", "--unshare-net", "--", "/usr/bin/true"],
                               env=env, capture_output=True, timeout=3)
        if probe.returncode:
            self.skipTest("requires Bubblewrap mount and network namespaces")

        # Print the fixture's PID before blocking; do not spawn another process.
        rpm = self.tools / "rpm"
        self.write(rpm, b"#!/usr/bin/python3 -I\nimport os, time\nprint(os.getpid(), flush=True)\ntime.sleep(15)\n", 0o755)
        with patch.object(status, "PACKAGE_TOOL_PATH", ownership.SYSTEM_TOOL_PATH), \
                self.assertRaises(subprocess.TimeoutExpired) as timed_out:
            status.run_tool(*status.rpm_query(rpm), "-qf", "--", self.exe, tool_path=status.PACKAGE_TOOL_PATH)
        pid = int(timed_out.exception.stdout or b"")
        try:
            fd = os.pidfd_open(pid)
        except ProcessLookupError:
            return
        try:
            poller = select.poll()
            poller.register(fd, select.POLLIN)
            if not poller.poll(1000):
                # Clean up the fixture even when the assertion fails on a live child.
                cmdline = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
                if os.fsencode(rpm) in cmdline:
                    signal.pidfd_send_signal(fd, signal.SIGKILL)
                    poller.poll(1000)
                self.fail("RPM query child survived the inner timeout")
        finally:
            os.close(fd)

    def test_package_owned_data_and_unavailable_database_block_receipt(self):
        self.populate("tarball")
        self.receipt("tarball")
        icon = self.data / ownership.ICONS[0]
        stub = self.stub("dpkg", icon)
        self.check("unknown", "mixed_ownership")
        self.database("dpkg").unlink()
        self.check("unknown", "package_database_unavailable", no_queries=True)
        stub = self.stub("dpkg", icon, error=True)
        self.check("unknown", "package_database_unavailable")
        stub.unlink()
        self.check("unknown", "package_database_unavailable")

    def test_configured_database_missing_with_default_present(self):
        self.populate("tarball")
        self.receipt("tarball")
        for manager in ("rpm", "pacman"):
            with self.subTest(manager=manager):
                stub = self.stub(manager, self.exe)
                fallback = self.databases[manager][0] / self.database(manager).relative_to(self.active_db[manager])
                self.write(fallback, b"inactive database\n")
                self.check(manager, "package_manager")
                self.database(manager).unlink()
                self.check("unknown", "package_database_unavailable")
                stub.unlink()
                if manager == "pacman":
                    (self.tools / "pacman-conf").unlink()
                fallback.unlink()

    def test_flatpak_never_inspects_host_paths_or_queries_package_tools(self):
        self.write(self.root / ".flatpak-info", b"[Application]\nname=io.github.zzwong.RexOx\n")
        self.stub("dpkg", self.exe, error=True)
        self.check("flatpak", "package_manager", fd=-1)
        self.write(self.root / ".flatpak-info", b"[Application]\nname=example.invalid.Other\n")
        self.check("unknown", "sandbox_identity_unknown", fd=-1)

    def test_fd_command_documents_native_scope_and_busy_limit(self):
        docs = (SCRIPTS.parent / "docs/building.md").read_text()
        section = docs.split("### Check the copy you opened", 1)[1].split("\n### ", 1)[0]
        text = " ".join(section.split())
        self.assertIn("native `rex-gui` process in your namespace", text)
        self.assertIn("Do not use this command to inspect a Flatpak process from the host", text)
        self.assertIn("run the helper inside the launching sandbox", text)
        self.assertIn("does not detect a source rebuild that holds only the HOME lock", text)
        self.populate("source")
        self.receipt("source")
        with ownership.install_lock():
            self.assertEqual(self.check("source", "source_rebuild")["pending"], "none")

    def test_nix_profile_execs_the_registered_wrapped_image(self):
        store = self.root / "nix store"
        output = store / ("a" * 32 + "-rex-ox-1.2.3")
        wrapped = output / "bin/.rex-gui-wrapped"
        self.compile_client(wrapped)
        wrapper = wrapped.with_name("rex-gui")
        self.write(wrapper, f'#!/bin/sh\nexec {shlex.quote(str(wrapped))} "$@"\n'.encode(), 0o555)
        self.bin.mkdir()
        self.exe.symlink_to(wrapper)
        other = self.root / "bin/.rex-gui-wrapped"
        self.write(other, wrapped.read_bytes(), 0o755)
        self.check("unknown", "running_image_unavailable", path=other, nix_store=store, no_queries=True)
        with self.running(self.exe) as fd:
            self.assertEqual(Path(os.readlink(f"/proc/self/fd/{fd}")), wrapped)
            self.check("unknown", "nix_registration_unavailable", fd=fd, nix_store=store, no_queries=True)
            tool = self.tools / "nix-store"
            self.write(tool, b"#!/bin/sh\nexit 1\n", 0o755)
            self.check("unknown", "nix_registration_unavailable", fd=fd, nix_store=store)
            args = shlex.quote(f"--store daemon --check-validity -- {output}")
            self.write(tool, f'#!/bin/sh\n[ "$*" = {args} ]\n'.encode(), 0o755)
            self.check("nix", "package_manager", fd=fd, nix_store=store)
        unrelated = store / "not-a-Nix-output/bin/rex-gui"
        self.write(unrelated, b"untracked executable", 0o755)
        self.check("unmanaged", "missing_receipt", path=unrelated, nix_store=store)

    def test_deleted_running_image_is_not_the_replacement(self):
        self.populate("source")
        with self.exe.open("rb") as running:
            self.exe.unlink()
            self.write(self.exe, b"replacement", 0o755)
            self.check("unknown", "running_image_unavailable", fd=running.fileno())

    def compile_client(self, path):
        path.parent.mkdir(parents=True, exist_ok=True)
        env = {**os.environ, "PATH": "/usr/bin:/bin", "TMPDIR": str(self.root)}
        subprocess.run(["/usr/bin/cc", "-x", "c", "-", "-o", path], env=env, text=True, check=True,
                       input='#include <stdio.h>\nint main(void) { puts("ready"); fflush(stdout); getchar(); return 0; }\n')

    @contextmanager
    def running(self, path):
        with subprocess.Popen([path], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=os.environ) as client:
            try:
                self.assertEqual(client.stdout.readline(), b"ready\n")
                with Path(f"/proc/{client.pid}/exe").open("rb") as exe:
                    yield exe.fileno()
            finally:
                client.stdin.close()
                client.wait(timeout=5)

    def test_running_descriptor_survives_exec_and_private_pipe(self):
        import release_install_status as status

        self.populate("source")
        self.exe.unlink()
        self.compile_client(self.exe)
        self.receipt("source")
        before = self.snapshot()
        # Give the subprocess trusted test-only constants without adding a runtime override.
        with self.running(self.exe) as fd:
            driver = ('import socket, subprocess, sys\nfrom pathlib import Path\n'
                      'from unittest.mock import patch\n'
                      'sys.path.insert(0, sys.argv.pop(1))\nimport release_install_status as status\n'
                      'status.PACKAGE_TOOL_PATH = sys.argv.pop(1)\nstatus.PACKAGE_DATABASES = {}\n'
                      'status.FLATPAK_INFO = Path(sys.argv.pop(1))\n'
                      'with patch.object(socket, "socket", side_effect=AssertionError("network I/O")), '
                      'patch.object(subprocess, "Popen", side_effect=AssertionError("unexpected child")):\n'
                      '    status.main()\n')
            result = subprocess.run([sys.executable, "-I", "-B", "-c", driver, SCRIPTS, self.tools,
                                     self.root / ".flatpak-info", "--exe-fd", str(fd)],
                                    pass_fds=(fd,), stdin=subprocess.DEVNULL, env=os.environ,
                                    capture_output=True, text=True, check=True, timeout=5)
            report = json.loads(result.stdout)
            self.assertEqual(report["kind"], "source")
            self.assertEqual(report["identity"]["running"], status.file_id(os.fstat(fd)))
            self.assertTrue(report["path_shadowed"])
        self.assertEqual(self.snapshot(), before)

    def test_mismatched_and_forged_receipts_fail(self):
        self.populate("tarball")
        self.receipt("tarball")
        marker, duplicate = ownership.receipt_paths(self.bin, self.data)
        forged = {**json.loads(marker.read_bytes()), "data": str(self.home / "wrong data")}
        self.write(marker, ownership.receipt_bytes(forged), 0o600)
        self.check("unknown", "invalid_install")
        self.receipt("tarball")
        self.write(duplicate, duplicate.read_bytes().replace(b"1.2.3", b"2.0.0"), 0o600)
        self.check("unknown", "invalid_install")

    def test_changed_data_and_symlink_escape_fail(self):
        self.populate("tarball")
        self.receipt("tarball")
        for name in (*ownership.LEGAL, ownership.DESKTOP, ownership.ICONS[0]):
            with self.subTest(name=name):
                self.write(self.data / name, b"changed data")
                self.check("unknown", "invalid_install")
                self.write(self.data / name, f"data/{name}".encode())
        icon = self.data / ownership.ICONS[0]
        outside = self.home / "outside icon"
        self.write(outside, icon.read_bytes())
        icon.unlink()
        icon.symlink_to(outside)
        self.check("unknown", "invalid_install")
        icon.unlink()
        self.write(icon, outside.read_bytes())
        self.data.chmod(0o777)
        self.check("unknown", "invalid_install")

    def test_generation_public_link_must_select_the_expected_file(self):
        self.generation()
        entry = self.bin / "rex-tui"
        target = self.home / "copied TUI"
        self.write(target, entry.read_bytes(), 0o755)
        entry.unlink()
        entry.symlink_to(target)
        self.check("unknown", "invalid_install")

    def test_generation_marker_copies_must_match_exactly(self):
        self.generation()
        marker = self.data / ownership.RECEIPT
        self.write(marker, marker.read_bytes().replace(b'"schema": 2', b'"schema": 2.0'), 0o600)
        self.check("unknown", "invalid_install")

    def test_generation_embedded_markers_must_match_exactly(self):
        install, first, second, _ = self.generation()
        with install.open():
            install.journal(second, base=first)
        journal = install.store / "transaction.json"
        view = install.store / "current/receipt.json"
        for record in (journal, view):
            with self.subTest(record=record.name):
                original = record.read_bytes()
                try:
                    record.chmod(0o600)
                    self.write(record, original.replace(b'"schema": 2', b'"schema": 2.0'), 0o400)
                    report = self.check("unknown", "invalid_install")
                    self.assertIsNone(report["identity"])
                finally:
                    record.chmod(0o600)
                    self.write(record, original, 0o400)

    def test_receipt_executable_headers_follow_fixture_architecture(self):
        for arch in payload.ELF_MACHINE:
            with self.subTest(arch=arch), patch.object(self, "ARCH", arch):
                self.populate("source")
                self.receipt("source")
                self.check("source", "source_rebuild")

    def test_wrong_architecture_is_not_a_valid_generation(self):
        _, _, _, (root, _) = self.generation()
        tui = root / "bin/rex-tui"
        contents = bytearray(tui.read_bytes())
        other = next(machine for arch, machine in payload.ELF_MACHINE.items() if arch != self.ARCH)
        struct.pack_into("<H", contents, 18, other)
        tui.unlink()
        self.write(tui, contents, 0o500)
        state = root / ".files.json"
        record = json.loads(state.read_bytes())
        record["files"]["bin/rex-tui"] = hashlib.sha256(contents).hexdigest()
        state.unlink()
        self.write(state, ownership.receipt_bytes(record), 0o400)
        self.check("unknown", "invalid_install")

    def test_current_stale_busy_and_interrupted_generations(self):
        install, first, second, objects = self.generation()
        result = self.check("generation", "unenrolled_generation")
        self.assertEqual(result["running_version"], self.VERSION)
        self.assertEqual(result["selected_version"], self.VERSION)
        with install.open():
            self.assertEqual(self.check("generation", "install_busy")["pending"], "busy")
            install.journal(second, base=first)
        result = self.check("generation", "interrupted_install")
        self.assertEqual(result["pending"], "interrupted")
        with install.open():
            install.switch(second)
            (install.store / "transaction.json").unlink()
        new = self.check("generation", "unconfirmed_generation")
        self.assertEqual(new["pending"], "unconfirmed")
        self.assertNotEqual(new["identity"], result["identity"])
        self.assertNotEqual(new["identity"]["selector"], result["identity"]["selector"])
        old = self.check("generation", "stale_running_generation", path=objects[0] / "bin/rex-gui")
        self.assertEqual((old["running_version"], old["selected_version"]), (self.VERSION, "1.2.4"))


if __name__ == "__main__":
    unittest.main(verbosity=2)
