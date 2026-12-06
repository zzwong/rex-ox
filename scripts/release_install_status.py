#!/usr/bin/env python3
"""Report JSON install status for an inherited, open rex-gui executable."""

import argparse
import configparser
from contextlib import ExitStack, contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
import release_enrollment as enrollment
import release_generations as generations
import release_ownership as ownership
import release_payload as payload
from recovery_release import recovery_bytes


FLATPAK_INFO = Path("/.flatpak-info")
NIX_OUTPUT = re.compile(r"[0123456789abcdfghijklmnpqrsvwxyz]{32}-.+")
PACKAGE_TOOL_PATH = ownership.SYSTEM_TOOL_PATH
NIX_TOOL_PATH = f"{PACKAGE_TOOL_PATH}:/run/current-system/sw/bin:/nix/var/nix/profiles/default/bin"
RPM_DATABASE_FILES = {"sqlite": "rpmdb.sqlite", "bdb": "Packages", "bdb_ro": "Packages", "ndb": "Packages.db"}
PACKAGE_DATABASES = {
    "dpkg": (Path("/var/lib/dpkg"),),
    "rpm": (Path("/usr/lib/sysimage/rpm"), Path("/var/lib/rpm")),
    "pacman": (Path("/var/lib/pacman"),),
}
DATABASE_FILES = {"dpkg": ("status",), "rpm": tuple(RPM_DATABASE_FILES.values()),
                  "pacman": ("local/ALPM_DB_VERSION",)}
GUIDANCE = {
    "architecture_mismatch": "Use an installation built for this machine's architecture.",
    "fixture_enrollment": "Use recovery-v1.sh in the release store, or the original trusted installer. Updates are not enabled.",
    "install_busy": "Wait for the installer to finish, then check again.",
    "interrupted_install": "Use the original trusted installer to check or recover this installation offline.",
    "mixed_ownership": "Check which package owns these files. Do not install over them.",
    "nix_registration_unavailable": "Check this output through your local Nix installation.",
    "package_database_unavailable": "Check the local package database before changing these files.",
    "running_image_unavailable": "Close Rex Ox, then open the copy you want to check.",
    "selector_changed": "The selected release changed during inspection. Check again.",
    "source_rebuild": "Rebuild from source with scripts/install-local.sh and the original install roots.",
    "stale_running_generation": "Open Rex Ox again to run the selected release.",
    "unconfirmed_generation": "Open both clients, then use the original trusted installer to confirm or roll back.",
    "unenrolled_generation": "Use the original trusted installer. These local records do not prove update enrollment.",
    "unverified_provenance": "Use a trusted installer with empty roots, or back up the files before migrating.",
}


class Refusal(ValueError):
    def __init__(self, reason):
        self.reason = reason


def flatpak_status():
    # Never examine an executable, receipt or package database outside the sandbox.
    try:
        fd = os.open(FLATPAK_INFO, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as stream:
            if stat.S_ISREG(os.fstat(fd).st_mode):
                data = stream.read(64 * 1024 + 1)
                if len(data) <= 64 * 1024:
                    info = configparser.ConfigParser(interpolation=None)
                    info.read_string(data.decode())
                    if info.get("Application", "name", fallback=None) == ownership.APP_ID:
                        return "flatpak", "package_manager"
    except FileNotFoundError:
        if "FLATPAK_ID" not in os.environ:
            return None
    except (OSError, UnicodeError, configparser.Error):
        pass
    return "unknown", "sandbox_identity_unknown"


def same_file(path, info, *, follow=False):
    try:
        return os.path.samestat(path.stat(follow_symlinks=follow), info)
    except (OSError, ValueError):
        return False


def running_file(fd):
    try:
        info = os.fstat(fd)
        path = Path(os.readlink(f"/proc/self/fd/{fd}"))
    except (OSError, OverflowError) as error:
        raise Refusal("running_image_unavailable") from error
    if (not stat.S_ISREG(info.st_mode) or not info.st_nlink or not path.is_absolute()
            or not same_file(path, info)):
        raise Refusal("running_image_unavailable")
    return path, info


def nix_owns(path):
    if not path.is_relative_to(ownership.NIX_STORE):
        return False
    parts = path.relative_to(ownership.NIX_STORE).parts
    if (len(parts) != 3 or parts[1] != "bin" or path.name not in ("rex-gui", ".rex-gui-wrapped")
            or not NIX_OUTPUT.fullmatch(parts[0])):
        return False
    # Query registration through the local daemon so the helper never opens the store database for writing.
    tool = shutil.which("nix-store", path=NIX_TOOL_PATH)
    try:
        if tool:
            result = run_tool(tool, "--store", "daemon", "--check-validity", "--", path.parents[1],
                              tool_path=NIX_TOOL_PATH)
            if result.returncode == 0:
                return True
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Refusal("nix_registration_unavailable") from error
    raise Refusal("nix_registration_unavailable")


def no_package(manager, path, result):
    name = os.fsencode(path)
    lines = [line for line in (result.stdout + result.stderr).splitlines() if line]
    expected = {
        "dpkg": b"dpkg-query: no path found matching pattern " + name,
        "rpm": b"file " + name + b" is not owned by any package",
        "pacman": b"error: No package owns " + name,
    }
    return result.returncode == 1 and lines == [expected[manager]]


def run_tool(executable, *args, tool_path):
    # Use system configuration rather than user tools, RPM macros, or database overrides in the environment.
    env = {"PATH": tool_path, "LC_ALL": "C", "HOME": "/"}
    return subprocess.run([executable, *args], env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=3)


def configured_database(executable, *args):
    result = run_tool(executable, *args, tool_path=PACKAGE_TOOL_PATH)
    if result.returncode or result.stderr:
        raise Refusal("package_database_unavailable")
    text = os.fsdecode(result.stdout).removesuffix("\n")
    if "\0" in text or "\r" in text:
        raise Refusal("package_database_unavailable")
    return text.split("\n")


def database_present(path):
    try:
        path.stat()
    except FileNotFoundError:
        return False
    return True


def database_options(manager, executable, roots, pacman_conf):
    if manager == "dpkg":
        root = roots[0]
        option, name = "--admindir", "status"
    elif manager == "rpm":
        values = configured_database(executable, "--eval", "%{_dbpath}\n%{_db_backend}")
        if len(values) != 2 or values[1] not in RPM_DATABASE_FILES:
            raise Refusal("package_database_unavailable")
        root = Path(values[0])
        option, name = "--dbpath", RPM_DATABASE_FILES[values[1]]
    else:
        if not pacman_conf:
            raise Refusal("package_database_unavailable")
        values = configured_database(pacman_conf, "DBPath")
        if len(values) != 1:
            raise Refusal("package_database_unavailable")
        root = Path(values[0])
        option, name = "--dbpath", "local/ALPM_DB_VERSION"
    if not root.is_absolute():
        raise Refusal("package_database_unavailable")
    # Some ownership tools can initialize a database. Require existing data in the active location first.
    info = (root / name).stat()
    if not stat.S_ISREG(info.st_mode) or not info.st_size:
        raise Refusal("package_database_unavailable")
    return option, root


class PackageQueries:
    def __init__(self):
        self.commands = []
        self.owners = {}
        for manager, (tool, flag) in ownership.PACKAGE_QUERIES:
            roots = PACKAGE_DATABASES.get(manager, ())
            executable = shutil.which(tool, path=PACKAGE_TOOL_PATH)
            conf = shutil.which("pacman-conf", path=PACKAGE_TOOL_PATH) if manager == "pacman" else None
            try:
                if not executable:
                    if conf or any(database_present(root / name) for root in roots for name in DATABASE_FILES[manager]):
                        raise Refusal("package_database_unavailable")
                    continue
                options = database_options(manager, executable, roots, conf)
            except (OSError, subprocess.TimeoutExpired) as error:
                raise Refusal("package_database_unavailable") from error
            self.commands.append((manager, (executable, *options, flag, "--")))

    def owner(self, path):
        if path not in self.owners:
            found = []
            for manager, command in self.commands:
                if any(c in str(path) for c in "\n\r") or (
                        manager == "dpkg" and any(c in str(path) for c in "[]*?\\")):
                    raise Refusal("package_database_unavailable")
                try:
                    result = run_tool(*command, path, tool_path=PACKAGE_TOOL_PATH)
                except (OSError, subprocess.TimeoutExpired) as error:
                    raise Refusal("package_database_unavailable") from error
                if no_package(manager, path, result):
                    continue
                if (result.returncode or result.stderr or not result.stdout.strip()
                        or (manager == "dpkg" and not ownership.dpkg_owns(result.stdout, path))):
                    raise Refusal("package_database_unavailable")
                found.append(manager)
            if len(found) > 1:
                raise Refusal("mixed_ownership")
            self.owners[path] = found[0] if found else None
        return self.owners[path]

    def require_unowned(self, paths):
        if any(self.owner(path) for path in paths):
            raise Refusal("mixed_ownership")


def marker_hint(bin_dir):
    with generations.directory(bin_dir) as fd:
        generations.require_user(fd)
        return generations.read_state(fd, ownership.RECEIPT, 0o600)


def data_hint(marker, bin_dir):
    data = marker.get("data")
    if (not isinstance(data, str) or not data.startswith("/") or data.startswith("//")
            or marker.get("bin") != str(bin_dir)):
        raise ValueError("Invalid install roots.")
    data_dir = ownership.absolute(data)
    if str(data_dir) != data:
        raise ValueError("Noncanonical install roots.")
    ownership.require_owned_roots(bin_dir, data_dir)
    return data_dir


def file_id(info):
    return {"device": info.st_dev, "inode": info.st_ino}


@contextmanager
def locked_roots(bin_dir, data_dir):
    # Coordinate with generation activation without creating lockfiles or using HOME.
    with ExitStack() as stack:
        identity = {}
        for name, path in sorted((("bin", bin_dir), ("data", data_dir)), key=lambda item: item[1]):
            fd = stack.enter_context(generations.directory(path))
            generations.require_user(fd)
            info = os.fstat(fd)
            try:
                fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
            except BlockingIOError as error:
                raise Refusal("install_busy") from error
            identity[name] = file_id(info)
        yield identity


def generation_key(path):
    obj = path.parent.parent
    key = obj.name.removeprefix("object-")
    if (path.parent.name == "bin" and obj.name == f"object-{key}" and generations.valid_id(key)
            and obj.parent.name == ownership.RELEASE_STORE):
        return key
    return None


def check_clients(bin_dir, arch, *, generation=False):
    for name in ownership.CLIENTS:
        path = bin_dir / name
        if generation:
            with generations.directory(bin_dir) as fd:
                with generations.read_regular(fd, name, 0o500) as stream:
                    payload._check_content(stream, f"bin/{name}", os.fstat(stream.fileno()).st_size, arch)
        else:
            with ownership.file_info(path) as (stream, info):
                payload._check_content(stream, f"bin/{name}", info.st_size, arch)


def inspect_regular(status, path, info, install, marker, queries, arch):
    if install.present():
        with install.open(lock=False):
            plan = install.plan()
            if plan is not None and plan["old"] is not None:
                status["pending"] = "interrupted"
                raise Refusal("interrupted_install")
        raise ValueError("Unexpected release store.")
    receipt = ownership.read_receipt(install.bin, install.data)
    if receipt != marker:
        raise ValueError("Unexpected receipt.")
    kind = receipt["kind"]
    ownership.require_destinations(kind, install.bin, install.data)
    check_clients(install.bin, arch)
    # A source receipt does not cover legal files left by other installs.
    extras = []
    if kind == "source":
        for name in ownership.LEGAL:
            extra = install.data / name
            ownership.directory(extra.parent)
            if os.path.lexists(extra):
                with ownership.file_info(extra):
                    extras.append(extra)
    queries.require_unowned((*ownership.destinations(kind, install.bin, install.data).values(),
                             *ownership.receipt_paths(install.bin, install.data), *extras))
    if not same_file(path, info):
        raise Refusal("running_image_unavailable")
    status.update(kind="source" if kind == "source" else "tarball_v1", pending="none", recovery="not_applicable",
                  reason="source_rebuild" if kind == "source" else "unverified_provenance",
                  running_version=receipt["version"], selected_version=receipt["version"])
    return {"receipt_sha256": hashlib.sha256(ownership.receipt_bytes(receipt)).hexdigest()}


def selector_identity(install):
    info = os.stat("current", dir_fd=install.fd, follow_symlinks=False)
    return {**file_id(info), "view": install.current()}


def inspect_generation(status, path, info, install, key, queries, arch):
    ownership.require_destinations("tarball", install.bin, install.data)
    with install.open(lock=False):
        interrupted = (install.plan() is not None
                       or enrollment.read_optional(install, enrollment.PREPARATION) is not None)
        if interrupted:
            status["pending"] = "interrupted"
        selector = selector_identity(install)
        view = install.view(selector["view"])
        pending = "interrupted" if interrupted else "unconfirmed" if view["confirm"] else "none"
        if pending != "none":
            status["pending"] = pending
        selected = install.selected(view)
        running = selected if view["object"] == key else install.object(key, verify=True)
        if view["arch"] != arch or running["arch"] != arch:
            raise Refusal("architecture_mismatch")
        install.verify_links()
        for name, entry in install.paths.items():
            with generations.directory(entry.parent) as fd:
                generations.require_user(fd)
                install.check_link(fd, entry.name, view["object"], name)
        paths = [*install.paths.values(), *ownership.receipt_paths(install.bin, install.data)]
        for object_key, obj in {key: running, view["object"]: selected}.items():
            root = install.store / f"object-{object_key}"
            check_clients(root / "bin", arch, generation=True)
            paths.extend(root / member for member in obj["files"])
        queries.require_unowned(paths)
        if not same_file(path, info):
            raise Refusal("running_image_unavailable")
        if selector_identity(install) != selector:
            raise Refusal("selector_changed")
        identity = {"object": key, "selector": selector}
        reason = ("interrupted_install" if interrupted else "stale_running_generation" if view["object"] != key else
                  "unconfirmed_generation" if view["confirm"] else "unenrolled_generation")
        if reason == "unenrolled_generation" and install.enrollment_reserved():
            digest = hashlib.sha256(recovery_bytes()).hexdigest()
            identity["enrollment"] = enrollment.validate_complete(install, digest)
            status["recovery"] = "verified"
            status["capabilities"]["recover"] = True
            reason = "fixture_enrollment"
        status.update(kind="generation", reason=reason, running_version=running["version"],
                      selected_version=selected["version"], pending=pending)
        return identity


def path_shadowed(bin_dir):
    try:
        return any(not same_file(Path(found), (bin_dir / name).stat(), follow=True)
                   for name in ownership.CLIENTS if (found := shutil.which(name)) is not None)
    except OSError:
        return None


def inspect(fd, *, arch=None):
    status = {"schema": 1, "kind": "unknown", "reason": "invalid_install", "guidance": ownership.MIGRATION,
              "running_version": None, "selected_version": None, "pending": "unknown", "recovery": "unverified",
              "identity": None, "path_shadowed": None, "capabilities": {"update": False, "recover": False}}
    sandbox = flatpak_status()
    if sandbox:
        kind, reason = sandbox
        guidance = ("Update Rex Ox through Flatpak." if kind == "flatpak" else
                    "The Flatpak app could not be identified. Check the installation outside the sandbox.")
        status.update(kind=kind, reason=reason, guidance=guidance, pending="none", recovery="not_applicable")
        return status
    try:
        path, info = running_file(fd)
        manager = "nix" if nix_owns(path) else None
        if manager is None:
            if path.name != "rex-gui":
                raise Refusal("running_image_unavailable")
            queries = PackageQueries()
            manager = queries.owner(path)
        if not same_file(path, info):
            raise Refusal("running_image_unavailable")
        if manager:
            status.update(kind=manager, reason="package_manager", guidance=ownership.GUIDANCE[manager],
                          pending="none", recovery="not_applicable")
            return status

        key = generation_key(path)
        bin_dir = path.parents[3] if key else path.parent
        try:
            marker = marker_hint(bin_dir)
        except FileNotFoundError:
            if key:
                with generations.directory(bin_dir / ownership.RELEASE_STORE) as store:
                    store_info = os.fstat(store)
                    if store_info.st_uid == os.getuid() and stat.S_IMODE(store_info.st_mode) == 0o700:
                        try:
                            generations.read_state(store, enrollment.PREPARATION)
                        except FileNotFoundError:
                            pass
                        else:
                            status.update(pending="interrupted", reason="interrupted_install",
                                          guidance=GUIDANCE["interrupted_install"])
            elif not os.path.lexists(bin_dir / ownership.RELEASE_STORE):
                status.update(kind="unmanaged", reason="missing_receipt", pending="none", recovery="not_applicable")
            return status
        data_dir = data_hint(marker, bin_dir)
        install = generations.Install(bin_dir, data_dir)
        arch = arch or os.uname().machine
        if arch not in payload.ELF_MACHINE:
            raise Refusal("architecture_mismatch")
        with locked_roots(bin_dir, data_dir) as roots:
            if key:
                if not generations.same_record(marker, install.marker):
                    raise ValueError("Invalid generation marker.")
                identity = inspect_generation(status, path, info, install, key, queries, arch)
            else:
                identity = inspect_regular(status, path, info, install, marker, queries, arch)
        status["identity"] = {"bin": str(bin_dir), "data": str(data_dir), "roots": roots,
                              "running": file_id(info), **identity}
        status["path_shadowed"] = path_shadowed(bin_dir)
    except Refusal as error:
        status["reason"] = error.reason
        if error.reason == "install_busy":
            status.update(kind="generation" if key else "unknown", pending="busy")
    except (OSError, ValueError, RecursionError):
        pass
    if status["reason"] == "invalid_install" and status["pending"] == "interrupted":
        status["guidance"] = GUIDANCE["interrupted_install"]
    else:
        status["guidance"] = GUIDANCE.get(status["reason"], status["guidance"])
    return status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe-fd", type=int, required=True, help="inherited executable descriptor (3 or higher)")
    args = parser.parse_args()
    if args.exe_fd < 3:
        parser.error("--exe-fd must be at least 3")
    print(json.dumps(inspect(args.exe_fd), sort_keys=True))


if __name__ == "__main__":
    main()
