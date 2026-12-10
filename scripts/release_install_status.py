#!/usr/bin/env python3
"""Report JSON install status for an inherited, open rex-gui executable."""

import argparse
from collections import Counter
import configparser
from contextlib import ExitStack, contextmanager, nullcontext
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import stat
import subprocess
import sys
import time

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
import release_enrollment as enrollment
import release_generations as generations
import release_ownership as ownership
import release_payload as payload


FLATPAK_INFO = Path("/.flatpak-info")
NIX_OUTPUT = re.compile(r"[0123456789abcdfghijklmnpqrsvwxyz]{32}-.+")
PACKAGE_TOOL_PATH = ownership.SYSTEM_TOOL_PATH
PUBLICATION_NS = 2_000_000_000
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
    "architecture_mismatch": "This copy isn't supported on this computer. Look for a Rex Ox download for your computer.",
    "fixture_enrollment": "This is a test install. It can't check for updates. Use the installer you used for this copy.",
    "fixture_discovery_ready": "This is a test build. Use Check for updates to look for a test release.",
    "discovery_ready": "Rex Ox can check GitHub for a newer version.",
    "production_enrollment": ("This version of Rex Ox can't check for updates for your installation. "
                              "Look for a newer version on the Rex Ox releases page on GitHub."),
    "discovery_not_approved": "This is a test install. It can't check for updates. Use the installer you used for this copy.",
    "install_busy": "Another update is running. Wait for it to finish, then reopen About Rex Ox.",
    "interrupted_install": ("The install didn't finish. Run sh install-release.sh --status using the installer you last "
                            "used for this copy and the same install locations. Follow the instructions it prints."),
    "invalid_enrollment": ("Rex Ox couldn't check how this copy was installed. Use the installer you last used for this copy "
                           "to check the install."),
    "rescue_unverified": ("The files Rex Ox needs to fix an interrupted install are missing or changed. "
                          "Use the installer you last used for this copy to check the install."),
    "unsupported_recovery": ("Rex Ox can't repair this copy from About Rex Ox. "
                             "Use the installer you last used for this copy to check the install."),
    "missing_receipt": "Could not identify this copy. Update it the same way you installed it.",
    "mixed_ownership": "Some of these files belong to a system package. Check with your package manager before updating.",
    "nix_registration_unavailable": "Rex Ox couldn't find this copy in Nix. Check how you installed it before updating.",
    "package_database_unavailable": "Rex Ox couldn't check who installed these files. Check with your package manager before updating.",
    "running_image_unavailable": "Rex Ox couldn't find the app file you opened. Close Rex Ox, then open the copy you want to check.",
    "selector_changed": "The installed copy changed while Rex Ox was checking it. Check again.",
    "source_rebuild": ("You built this copy from source. To update it, run scripts/install-local.sh from newer source code "
                       "with the same install locations."),
    "stale_running_generation": ("You're running a different version from the one that's installed. "
                                 "Restart Rex Ox to open the installed version."),
    "unconfirmed_generation": ("You haven't kept this update yet. Try both clients, then use the installer you last used for "
                               "this copy to keep this version or go back."),
    "unenrolled_generation": "This copy can't check for updates. Use the installer you used for this copy.",
    "unverified_provenance": ("Rex Ox couldn't verify where this copy came from. Install a fresh copy in a new location, "
                              "or back up your files before replacing this copy."),
}


class Refusal(ValueError):
    def __init__(self, reason):
        self.reason = reason


class DiscoveryRefusal(ValueError):
    pass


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


def absent_lines(manager, path):
    name = os.fsencode(path)
    expected = {
        "dpkg": b"dpkg-query: no path found matching pattern " + name,
        "rpm": b"file " + name + b" is not owned by any package",
        "pacman": b"error: No package owns " + name,
    }
    absent = [expected[manager]]
    if manager == "rpm":
        # RPM also uses this exact diagnostic for absent paths with no owner.
        absent.append(b"error: file " + name + b": No such file or directory")
    return absent


def output_lines(result):
    return [line for stream in (result.stdout, result.stderr) for line in stream.splitlines() if line]


def no_package(manager, path, result):
    lines = output_lines(result)
    return result.returncode == 1 and len(lines) == 1 and lines[0] in absent_lines(manager, path)


def none_owned(manager, paths, result):
    """Accept only one no-owner diagnostic per path. Anything else needs a query per path."""
    # RPM and pacman exit with the number of paths they could not match.
    lines = output_lines(result)
    if result.returncode <= 0 or len(lines) != len(paths):
        return False
    remaining = Counter(lines)
    for path in paths:
        line = next((line for line in absent_lines(manager, path) if remaining[line]), None)
        if line is None:
            return False
        remaining[line] -= 1
    return True


def run_tool(executable, *args, tool_path):
    # Use system configuration rather than user tools, RPM macros, or database overrides in the environment.
    env = {"PATH": tool_path, "LC_ALL": "C", "HOME": "/"}
    return subprocess.run([executable, *args], env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=3)


def rpm_query(executable):
    # Ownership is in the RPM database, not in the installed file's stat data.
    # Even -qf can write a lock or SQLite sidecars. Protect all database paths,
    # including custom paths and symlink targets, with read-only mounts.
    bwrap = shutil.which("bwrap", path=PACKAGE_TOOL_PATH)
    if not bwrap:
        raise Refusal("package_database_unavailable")
    # The inner query timeout kills Bubblewrap, so tie RPM's lifetime to it.
    return (bwrap, "--die-with-parent", "--ro-bind", "/", "/", "--unshare-net", "--", executable, "--noplugins")


def configured_database(command, *args):
    result = run_tool(*command, *args, tool_path=PACKAGE_TOOL_PATH)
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


def dpkg_has_file_lists(root):
    directory = root / "info"
    try:
        directory.lstat()
    except FileNotFoundError:
        return False
    # Unlike glob, scandir reports unreadable metadata and dangling info symlinks.
    with os.scandir(directory) as entries:
        return any(entry.name.endswith(".list") for entry in entries)


def database_options(manager, command, roots, pacman_conf):
    if manager == "dpkg":
        root = roots[0]
        option, name = "--admindir", "status"
    elif manager == "rpm":
        values = configured_database(command, "--eval", "%{_dbpath}\n%{_db_backend}")
        if len(values) != 2 or values[1] not in RPM_DATABASE_FILES:
            raise Refusal("package_database_unavailable")
        root = Path(values[0])
        option, name = "--dbpath", RPM_DATABASE_FILES[values[1]]
    else:
        if not pacman_conf:
            raise Refusal("package_database_unavailable")
        values = configured_database((pacman_conf,), "DBPath")
        if len(values) != 1:
            raise Refusal("package_database_unavailable")
        root = Path(values[0])
        option, name = "--dbpath", "local/ALPM_DB_VERSION"
    if not root.is_absolute():
        raise Refusal("package_database_unavailable")
    # Some ownership tools can initialize a database. Require the active database to exist.
    # An empty dpkg status is valid only without installed-file lists.
    info = (root / name).stat()
    if (not stat.S_ISREG(info.st_mode)
            or (not info.st_size and (manager != "dpkg" or dpkg_has_file_lists(root)))):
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
                command = rpm_query(executable) if manager == "rpm" else (executable,)
                options = database_options(manager, command, roots, conf)
            except (OSError, subprocess.TimeoutExpired) as error:
                raise Refusal("package_database_unavailable") from error
            self.commands.append((manager, (*command, *options, flag, "--")))

    @staticmethod
    def require_literal(manager, path):
        if any(c in str(path) for c in "\n\r") or (manager == "dpkg" and any(c in str(path) for c in "[]*?\\")):
            raise Refusal("package_database_unavailable")

    def owner(self, path):
        if path not in self.owners:
            found = []
            for manager, command in self.commands:
                self.require_literal(manager, path)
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

    def prefetch(self, paths):
        """Record paths as unowned with one query per database when none has an owner.

        A store has dozens of files, and each query starts the package tool.
        Any other answer leaves the paths to owner(), which names the owner.
        """
        paths = [path for path in dict.fromkeys(paths) if path not in self.owners]
        if len(paths) < 2:
            return
        for manager, command in self.commands:
            for path in paths:
                self.require_literal(manager, path)
            try:
                result = run_tool(*command, *paths, tool_path=PACKAGE_TOOL_PATH)
            except (OSError, subprocess.TimeoutExpired) as error:
                raise Refusal("package_database_unavailable") from error
            if not none_owned(manager, paths, result):
                return
        self.owners.update(dict.fromkeys(paths))

    def require_unowned(self, paths):
        paths = list(paths)
        self.prefetch(paths)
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
def root_descriptors(bin_dir, data_dir, *, exclusive=False, home_fd=None):
    with ExitStack() as stack:
        roots = {}
        for name, path in sorted((("bin", bin_dir), ("data", data_dir)), key=lambda item: item[1]):
            fd = stack.enter_context(generations.directory(path))
            generations.require_user(fd)
            if home_fd is None or not os.path.samestat(os.fstat(fd), os.fstat(home_fd)):
                try:
                    fcntl.flock(fd, (fcntl.LOCK_EX if exclusive else fcntl.LOCK_SH) | fcntl.LOCK_NB)
                except BlockingIOError as error:
                    raise Refusal("install_busy") from error
            roots[name] = fd
        yield roots


@contextmanager
def locked_roots(bin_dir, data_dir):
    # Coordinate with generation activation without creating lockfiles or using HOME.
    with root_descriptors(bin_dir, data_dir) as roots:
        yield {name: file_id(os.fstat(fd)) for name, fd in roots.items()}


def generation_key(path):
    obj = path.parent.parent
    if path.parent.name == "bin" and obj.name.startswith("stage-") and obj.parent.name == ownership.RELEASE_STORE:
        # A pruned release is renamed to stage-* first, and stays there if a file cannot be deleted.
        raise Refusal("running_image_unavailable")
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
            if ((plan is not None and plan["old"] is not None)
                    or enrollment.read_optional(install, enrollment.PREPARATION) is not None):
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


def recovery_record(record, install, digest):
    if not isinstance(record, dict):
        raise Refusal("invalid_enrollment")
    rescue = record.get("recovery")
    if (not isinstance(rescue, dict) or rescue.keys() != {"name", "abi", "sha256"}
            or rescue["name"] != enrollment.RESCUE or type(rescue["abi"]) is not int
            or not enrollment.matches(ownership.SHA256, rescue["sha256"])):
        raise Refusal("invalid_enrollment")
    if rescue["abi"] != enrollment.ABI:
        raise Refusal("unsupported_recovery")
    try:
        pin = enrollment.pinned_rescue(record, digest)
        enrollment.check_rescue(install, pin)
    except ValueError as error:
        raise Refusal("rescue_unverified") from error
    return pin


def inspect_preparation(install, prep, selector, plan, digest):
    target = selector["view"]
    record = prep.get("enrollment")
    pin = recovery_record(record, install, digest)
    expected = enrollment.prepared_plan(install, prep, pin)
    admitted = prep["admission"]
    if expected["target"] != target or (plan is not None and not generations.same_record(plan, expected)):
        raise ValueError(enrollment.BLOCKED)
    published = enrollment.check_record(install, enrollment.ENROLLMENT, record, missing=True)
    if published and plan is not None:
        raise ValueError(enrollment.BLOCKED)
    enrollment.require_reservation(install, target, ready=False)
    enrollment.check_record(install, enrollment.admission_name(admitted["object"]), admitted)
    enrollment.check_record(install, *enrollment.floor_binding(admitted))
    return record, admitted, published


def intact_view_payload(install, key, queries, arch):
    try:
        view = install.view(key)
        obj = install.selected(view)
        if view["arch"] != arch:
            return False
        root = install.store / f"object-{view['object']}"
        check_clients(root / "bin", arch, generation=True)
    except (OSError, ValueError):
        return False
    queries.require_unowned(root / name for name in obj["files"])
    return True


def enrollment_recovery_actions(install, plan, prep, selector, view, queries, arch):
    if prep is not None:
        return ["--recover"], "first_install", ("The first install didn't finish. You can finish it, "
                                                "but there's no earlier version to go back to.")
    target = plan["target"]
    if install.pointer(generations.CANCELLED) == target:
        return ["--recover"], "cancellation", ("The update stopped while it was being canceled. "
                                               "You can finish canceling it and keep the earlier version.")
    if selector["view"] != target and not intact_view_payload(install, target, queries, arch):
        return ["--rollback"], "update", "The update files are missing or changed. You can use the earlier version."
    if selector["view"] == target and not intact_view_payload(install, view["undo"], queries, arch):
        return ["--recover"], "earlier_missing", "The earlier version is missing or changed. You can still finish the update."
    return ["--recover", "--rollback"], "update", "The update didn't finish. You can finish it or use the earlier version."


def inspect_generation(status, path, info, install, key, queries, arch, bootstrap_policy_sha256, discovery_trust,
                       compare_release, rescue_digest, bootstrap_tags, launch_path):
    ownership.require_destinations("tarball", install.bin, install.data)
    with install.open(lock=False):
        plan = install.plan()
        try:
            prep = enrollment.read_optional(install, enrollment.PREPARATION)
        except (OSError, ValueError, RecursionError) as error:
            status["pending"] = "interrupted"
            raise Refusal("invalid_enrollment") from error
        interrupted = plan is not None or prep is not None
        if interrupted:
            status["pending"] = "interrupted"
        if prep is not None and type(prep.get("schema")) is int and prep["schema"] == 2:
            # The preserved recovery script cannot finish a v1 conversion.
            raise Refusal("interrupted_install")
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
        identity = {"object": key, "selected_object": view["object"], "selector": selector}
        if plan is not None:
            # Each reservation gets a fresh target, so a request made for one
            # interrupted update can't settle a later one at the same selector.
            identity["plan"] = plan["target"]
        reason = ("interrupted_install" if interrupted else "stale_running_generation" if view["object"] != key else
                  "unconfirmed_generation" if view["confirm"] else "unenrolled_generation")
        update = False
        recovery, commands = "unverified", []
        if install.enrollment_reserved():
            try:
                if prep is not None:
                    record, initial, published = inspect_preparation(install, prep, selector, plan, rescue_digest)
                    admitted = floor = initial
                    evidence = {enrollment.PREPARATION, "current", f"view-{selector['view']}/receipt.json",
                                f"view-{selector['view']}/payload"}
                    if published:
                        evidence.add(enrollment.ENROLLMENT)
                    if plan is not None:
                        evidence.add(generations.PLAN)
                else:
                    recovery_record(enrollment.read_optional(install, enrollment.ENROLLMENT), install, rescue_digest)
                    record, initial = enrollment.validate_initial(install, rescue_digest)
                    referenced = enrollment.validate_referenced_views(install, record, selector["view"], plan)
                    admitted = referenced.selected
                    bound = install.replay_floor(view["floor"], arch)
                    floor = enrollment.read_floor(install, bound, arch, record)
                    if not generations.same_record(floor, referenced.effective_floor):
                        raise ValueError(enrollment.BLOCKED)
                    evidence = referenced.evidence | {enrollment.ENROLLMENT}
                    if initial["profile"] == "production":
                        updates = production_admissions(install, record, initial, key, running,
                                                        referenced.admissions, arch, evidence)
            except Refusal:
                raise
            except (OSError, ValueError, RecursionError) as error:
                raise Refusal("invalid_enrollment") from error
            key_initial = initial["object"]
            root = f"object-{key_initial}"
            evidence |= {
                enrollment.RESCUE, enrollment.admission_name(key_initial),
                enrollment.floor_binding(initial)[0], f"{root}/.files.json", *(f"{root}/{name}" for name in payload.FILES),
            }
            production = initial["profile"] == "production"
            if production:
                if prep is not None and (key != key_initial or view["object"] != key_initial):
                    raise Refusal("invalid_enrollment")
                try:
                    authorize_production(initial, record)
                except ValueError as error:
                    raise Refusal("invalid_enrollment") from error
                for object_key in {key_initial, *(updates if prep is None else ())}:
                    origin = enrollment.origin_directory(object_key)
                    evidence.update((origin, f"{origin}/{enrollment.ORIGIN_MANIFEST}",
                                     f"{origin}/{enrollment.ORIGIN_BUNDLE}"))
            queries.require_unowned(install.store / name for name in sorted(evidence))
            identity.update(enrollment=record, enrollment_sha256=enrollment.record_digest(record),
                            selected_admission_sha256=enrollment.record_digest(admitted),
                            effective_floor=floor_identity(floor))
            recovery = "verified"
            trusted = getattr(discovery_trust, "profile", None)
            # A helper changes only installs enrolled under its own trust profile.
            # Elsewhere the guidance names the installer commands instead.
            if trusted != initial["profile"] and (production or trusted is not None):
                if prep is not None:
                    status["guidance"] = ("The first install didn't finish, and there's no earlier version. "
                                          "Run sh install-release.sh --recover using the installer and locations you used "
                                          "for this copy.")
                elif interrupted:
                    status["guidance"] = ("The update didn't finish. Run sh install-release.sh --status using the installer "
                                          "you updated with and the same install locations. Follow the instructions it prints.")
                elif production:
                    # Other profiles keep their state's default guidance.
                    reason = "production_enrollment"
                    guidance = GUIDANCE["stale_running_generation"] + " " if view["object"] != key else ""
                    if view["confirm"] is not None:
                        guidance += ("You haven't kept this update yet. Try both clients. Use the installer you updated with "
                                     "and the same install locations. Run sh install-release.sh --confirm to keep this version. "
                                     "If the earlier version is still available, you can run sh install-release.sh --rollback to go back.")
                    else:
                        guidance += GUIDANCE["production_enrollment"]
                    status["guidance"] = guidance

            elif interrupted:
                commands, status["interrupted"], status["guidance"] = enrollment_recovery_actions(
                    install, plan, prep, selector, view, queries, arch)
            elif view["confirm"] is not None:
                commands = ["--confirm"]
                guidance = GUIDANCE[reason] + " " if reason == "stale_running_generation" else ""
                if intact_view_payload(install, view["undo"], queries, arch):
                    commands.append("--rollback")
                    guidance += "You haven't kept this update yet. Try both clients, then choose whether to keep it or go back."
                else:
                    guidance += ("The earlier version is missing or changed, so you can't go back. "
                                 "Try both clients before you keep this version.")
                status["guidance"] = guidance
            if reason == "unenrolled_generation":
                reason = "fixture_enrollment"
                if record["discovery"] is not None:
                    # authorize_production checked a production bootstrap above.
                    if discovery_trust is None or not production and (
                            record["bootstrap"]["sha256"] != bootstrap_policy_sha256
                            or (bootstrap_tags is not None and bootstrap_tags.get(initial["tag"]) != initial["commit"])):
                        reason = "discovery_not_approved"
                    else:
                        try:
                            policy = require_policy_binding(record, discovery_trust)
                            from release_discovery_trust import require_discovery_prerequisites
                            require_discovery_prerequisites(search_path=launch_path)
                        except ValueError as error:
                            reason = "discovery_unavailable"
                            status["guidance"] = str(error)
                        else:
                            if compare_release is not None:
                                compare_release(install, record, admitted, identity["effective_floor"], policy)
                            reason, update = "discovery_ready" if production else "fixture_discovery_ready", True
        if not same_file(path, info):
            raise Refusal("running_image_unavailable")
        if not same_file(install.store, os.fstat(install.fd)) or selector_identity(install) != selector:
            raise Refusal("selector_changed")
        status.update(recovery=recovery, actions=commands,
                      capabilities={"recover": "--recover" in commands, "update": update})
        status.update(kind="generation", reason=reason, running_version=running["version"],
                      selected_version=selected["version"], pending=pending)
        return identity


def production_admissions(install, record, initial, key, running, admissions, arch, evidence):
    """Check every update admission a production status names and return their object keys.

    The views name the selected release, its floor, an undo or confirm
    target, a cancelled update and a pending one. Updates come from the
    installer, so each admitted release beyond the first must keep the
    signed manifest and proof it was admitted with.
    """
    if key not in {initial["object"], *(admitted["object"] for admitted in admissions)}:
        # A copy still running after later updates was admitted when it was installed.
        admitted = enrollment.read_floor(install, {"version": running["version"], "digest": running["digest"]},
                                         arch, record)
        if admitted["object"] != key:
            raise ValueError(enrollment.BLOCKED)
        evidence.update((enrollment.admission_name(key), enrollment.floor_binding(admitted)[0],
                         f"object-{key}/.files.json"))
        admissions = (*admissions, admitted)
    keys = set()
    for admitted in admissions:
        if admitted["object"] != initial["object"]:
            enrollment.read_origin_snapshots(install, admitted)
            keys.add(admitted["object"])
    return keys


def floor_identity(admitted):
    """Describe the admission at the replay floor in the form compare_discovered reads."""
    return {"version": admitted["tag"][1:], "arch": admitted["arch"], "commit": admitted["commit"],
            "archive_sha256": admitted["tarball_sha256"], "manifest_sha256": admitted["manifest_sha256"]}


def require_policy_binding(record, trust):
    from release_discovery_trust import discovery_policy_identity

    identity = discovery_policy_identity(trust)
    if not generations.same_record(record["discovery"], vars(identity)):
        raise ValueError("Rex Ox can't check for updates for this copy. Use the installer you used for this copy.")
    return identity


def authorize_production(admitted, record):
    """Require the exact-tag policy a production installer enrolls with.

    Enrollment validation already requires the production discovery binding.
    """
    from release_verify import production_policy

    if admitted["profile"] != "production":
        return
    if admitted["policy_sha256"] != hashlib.sha256(production_policy(admitted["tag"], admitted["commit"])).hexdigest():
        raise ValueError(enrollment.BLOCKED)


def compare_discovered(install, record, selected, floor, release, policy):
    if release.policy != policy:
        raise DiscoveryRefusal("The release was not verified with this install's update policy.")
    if release.arch != floor["arch"]:
        raise DiscoveryRefusal("The release targets a different architecture.")
    version = generations.version_key(release.tag[1:])
    minimum = generations.version_key(floor["version"])
    if version < minimum:
        return "older"
    signed_details = (release.tarball_sha256, release.manifest_sha256, release.commit)
    if version == minimum:
        if signed_details != (floor["archive_sha256"], floor["manifest_sha256"], floor["commit"]):
            return "conflict"
        if selected["tag"] == release.tag and signed_details == (
                selected["tarball_sha256"], selected["manifest_sha256"], selected["commit"]):
            return "current"
        return "replay"

    # A reserved admission can predate the journal. It cannot raise the floor,
    # but it must not assign different signed details to the same archive key.
    try:
        same_archive = enrollment.read_floor(install, {"version": release.tag[1:], "digest": release.tarball_sha256},
                                             release.arch, record, missing=True)
    except (OSError, ValueError, RecursionError) as error:
        raise DiscoveryRefusal("This release has an inconsistent local floor binding.") from error
    if same_archive is not None and signed_details[1:] != (same_archive["manifest_sha256"], same_archive["commit"]):
        return "reserved_conflict"
    return "available"


def path_shadowed(bin_dir, search_path):
    try:
        return any(not same_file(Path(found), (bin_dir / name).stat(), follow=True)
                   for name in ownership.CLIENTS if (found := shutil.which(name, path=search_path)) is not None)
    except OSError:
        return None


def inspect(fd, *, arch=None, bootstrap_policy_sha256=None, discovery_trust=None, rescue_digest=None,
            bootstrap_tags=None, launch_path=None, compare_release=None, capture_publication=None, writer=None):
    # Compare authenticated metadata only while the same local evidence is locked.
    return _inspect(fd, arch, bootstrap_policy_sha256, discovery_trust, compare_release, rescue_digest,
                    bootstrap_tags, launch_path, capture_publication, writer)


def check_discovered_release(fd, release, *, bootstrap_policy_sha256, discovery_trust):
    """Re-read local state and compare authenticated metadata without writing an offer."""
    from release_discovery_trust import DiscoveredRelease

    if not isinstance(release, DiscoveredRelease):
        raise DiscoveryRefusal("Authenticate this release before checking its replay floor.")
    def require_newer(install, record, selected, floor, policy):
        result = compare_discovered(install, record, selected, floor, release, policy)
        if result != "available":
            raise DiscoveryRefusal({
                "older": "This release is older than the effective replay floor.",
                "conflict": "This release has conflicting signed details at the replay floor.",
                "reserved_conflict": "This release has conflicting signed details in a reserved admission.",
                "current": "This release was already verified and is at the replay floor.",
                "replay": "This release was already verified and is at the replay floor.",
            }[result])

    status = inspect(fd, bootstrap_policy_sha256=bootstrap_policy_sha256, discovery_trust=discovery_trust,
                     compare_release=require_newer)
    if status["capabilities"]["update"] is not True:
        raise DiscoveryRefusal(status["guidance"])
    return status["identity"]


def _inspect(fd, arch, bootstrap_policy_sha256, discovery_trust, compare_release, rescue_digest, bootstrap_tags,
             launch_path, capture_publication, writer):
    status = {"schema": 1, "kind": "unknown", "reason": "invalid_install",
              "guidance": "Rex Ox couldn't check these files. Back them up or install a fresh copy in a different location.",
              "running_version": None, "selected_version": None, "pending": "unknown", "recovery": "unverified",
              "identity": None, "path_shadowed": None, "actions": [], "capabilities": {"update": False, "recover": False}}
    sandbox = flatpak_status()
    if sandbox:
        kind, reason = sandbox
        guidance = ("You installed this copy with Flatpak. Use Flatpak to update it." if kind == "flatpak" else
                    "Rex Ox couldn't identify this Flatpak app. Check how you installed it before updating.")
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
        # A slow PATH lookup must not spend any of the publication window.
        shadowed = path_shadowed(bin_dir, launch_path) if capture_publication is not None else None
        with ExitStack() as locks:
            if writer is not None and (bin_dir, data_dir) != writer[:2]:
                raise Refusal("selector_changed")
            roots = locks.enter_context(locked_roots(bin_dir, data_dir) if writer is None else nullcontext(writer[2]))
            if key:
                if not generations.same_record(marker, install.marker):
                    raise ValueError("Invalid generation marker.")
                digest = rescue_digest
                if digest is None:
                    from recovery_release import recovery_digests
                    digest = recovery_digests()
                identity = inspect_generation(status, path, info, install, key, queries, arch,
                                              bootstrap_policy_sha256, discovery_trust, compare_release, digest,
                                              bootstrap_tags, launch_path)
            else:
                identity = inspect_regular(status, path, info, install, marker, queries, arch)
            try:
                current_roots = {name: file_id(root.stat(follow_symlinks=False))
                                 for name, root in (("bin", bin_dir), ("data", data_dir))}
            except OSError as error:
                raise Refusal("selector_changed") from error
            if current_roots != roots:
                raise Refusal("selector_changed")
            status["identity"] = {"bin": str(bin_dir), "data": str(data_dir), "roots": roots,
                                  "running": file_id(info), **identity}
            if capture_publication is not None:
                capture_publication(status, locks)
        status["path_shadowed"] = shadowed if capture_publication is not None else path_shadowed(bin_dir, launch_path)
    except Refusal as error:
        status["reason"] = error.reason
        if error.reason == "install_busy":
            status.update(kind="generation" if key else "unknown", pending="busy")
    except DiscoveryRefusal:
        raise
    except (OSError, ValueError, RecursionError):
        pass
    if status["identity"] is None:
        status.pop("interrupted", None)
        status.update(running_version=None, selected_version=None, recovery="unverified", actions=[],
                      capabilities={"update": False, "recover": False})
    if status["reason"] == "invalid_install" and status["pending"] == "interrupted":
        status["guidance"] = GUIDANCE["interrupted_install"]
    elif not status["actions"] and not (status["identity"] is not None
                                        and status["reason"] in ("interrupted_install", "production_enrollment")):
        status["guidance"] = GUIDANCE.get(status["reason"], status["guidance"])
    return status


def parse_args(argv, *, embedded=False):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--exe-fd", type=int, required=True, help="inherited executable descriptor (3 or higher)")
    if embedded:
        mode = parser.add_mutually_exclusive_group()
        mode.add_argument("--check-fd", type=int, help="inherited descriptor with the previous install identity")
        mode.add_argument("--apply-fd", type=int, help="inherited descriptor with the exact offer")
        mode.add_argument("--select-fd", type=int, help="inherited descriptor with expected selection and action")
        mode.add_argument("--restart-fd", type=int, help="inherited descriptor with expected restart selection")
        parser.add_argument("--cancel-fd", type=int, help="inherited install cancellation descriptor")
        parser.add_argument("--progress-fd", type=int, help="inherited pipe for install progress records")
    args = parser.parse_args(argv)
    if args.exe_fd < 3:
        parser.error("--exe-fd must be at least 3")
    if embedded and any(value is not None and (value < 3 or value == args.exe_fd)
                        for value in (args.check_fd, args.apply_fd, args.select_fd, args.restart_fd)):
        parser.error("The request descriptor must be distinct and at least 3")
    if embedded and args.cancel_fd is not None and (
            args.apply_fd is None or args.cancel_fd < 3 or args.cancel_fd in (args.exe_fd, args.apply_fd)):
        parser.error("The cancellation descriptor must belong to an install and be distinct and at least 3")
    if embedded and args.progress_fd is not None and (
            args.apply_fd is None or args.progress_fd < 3
            or args.progress_fd in (args.exe_fd, args.apply_fd, args.cancel_fd)):
        parser.error("The progress descriptor must belong to an install and be distinct and at least 3")
    return args


def read_request(fd):
    with os.fdopen(fd, "rb") as stream:
        data = stream.read(16 * 1024 + 1)
    if len(data) > 16 * 1024:
        raise ValueError("invalid request size")
    return json.loads(data)


def embedded_trust(trusted_files):
    """Return the discovery trust and bootstrap inputs this helper was rendered with, if any."""
    from release_discovery_trust import DiscoveryTrust, PRODUCTION_POLICY_SHA256, production_discovery_trust

    binding = json.loads(trusted_files.get("discovery-identity.json", b"null"))
    policy, root = trusted_files.get("discovery-policy.json"), trusted_files.get("discovery-root.json")
    if binding is None or policy is None or root is None:
        return None, {}
    if binding["profile"] == "production":
        # The renderer checked these pins too. Checking them here, without the
        # policy's expiry, keeps a mismatched rendering from changing installs.
        if (not generations.same_record(binding, enrollment.PRODUCTION_DISCOVERY_BINDING)
                or hashlib.sha256(policy).hexdigest() != PRODUCTION_POLICY_SHA256
                or json.loads(policy).get("trusted_root_sha256") != hashlib.sha256(root).hexdigest()):
            return None, {}
        # Production bootstrap policies are checked per enrollment by authorize_production.
        return production_discovery_trust(policy, root), {}
    bootstrap = trusted_files.get("sigstore-policy-v1.json")
    if binding["profile"] != "test" or bootstrap is None:
        return None, {}
    return (DiscoveryTrust("test", policy, root, binding["policy_sha256"]),
            {"bootstrap_policy_sha256": hashlib.sha256(bootstrap).hexdigest(),
             "bootstrap_tags": json.loads(bootstrap)["tags"]})


def embedded_main(argv, trusted_files):
    trust, bootstrap = embedded_trust(trusted_files)
    args = parse_args(argv, embedded=True)
    if trust is None and any(value is not None for value in (args.apply_fd, args.select_fd, args.restart_fd)):
        print("This build does not modify or restart installs.", file=sys.stderr)
        sys.exit(2)
    fd = args.exe_fd
    os.set_inheritable(fd, False)
    inputs = {"rescue_digest": frozenset(trusted_files["recovery-pins-v1"].decode("ascii").splitlines()),
              "launch_path": os.environ.get("REX_OX_STATUS_LAUNCH_PATH")}
    if trust is None:
        status = inspect(fd, **inputs)
        if args.check_fd is None:
            print(json.dumps(status, sort_keys=True))
        else:
            # Keep the read-only reply protocol without opening the request or loading the feed.
            with socket.socket(fileno=os.dup(sys.stdout.fileno())) as channel:
                send_check_reply(channel, {"status": status, "result": {"kind": "ineligible"}}, None)
        return
    inputs.update(bootstrap, discovery_trust=trust)
    if args.restart_fd is not None:
        from release_apply_update import restart_target

        print(json.dumps(restart_target(fd, read_request(args.restart_fd), **inputs), sort_keys=True))
        return
    if args.apply_fd is not None or args.select_fd is not None:
        from release_apply_update import Progress, apply, select

        def terminate(*_):
            raise SystemExit(1)

        signal.signal(signal.SIGTERM, terminate)
        with socket.socket(fileno=os.dup(sys.stdout.fileno())) as channel, ExitStack() as locks:
            deadline = None

            def retain(writer_locks):
                nonlocal deadline
                deadline = time.monotonic_ns() + PUBLICATION_NS
                locks.enter_context(writer_locks.pop_all())

            if args.apply_fd is not None:
                cancel = args.cancel_fd
                for inherited in (cancel, args.progress_fd):
                    if inherited is not None:
                        os.set_inheritable(inherited, False)
                report = apply(fd, read_request(args.apply_fd), retain=retain, progress=Progress(args.progress_fd),
                               cancelled=lambda: cancel is not None and os.pread(cancel, 1, 0) == b"\x01", **inputs)
            else:
                report = select(fd, read_request(args.select_fd), retain=retain, **inputs)
            send_check_reply(channel, {"reply": report}, deadline)
        return
    if args.check_fd is None:
        print(json.dumps(inspect(fd, **inputs), sort_keys=True))
        return

    from release_update_feed import check

    def terminate(*_):
        # Unwind verifier snapshots and locks before the parent's hard kill deadline.
        raise SystemExit(1)

    signal.signal(signal.SIGTERM, terminate)
    expected = read_request(args.check_fd)
    # The socket carries the reply and lets the GUI acknowledge it or abandon it.
    with socket.socket(fileno=os.dup(sys.stdout.fileno())) as channel, ExitStack() as locks:
        deadline = None

        def retain(roots):
            nonlocal deadline
            # The GUI uses the same Linux CLOCK_MONOTONIC, including time in its queue.
            deadline = time.monotonic_ns() + PUBLICATION_NS
            locks.enter_context(roots.pop_all())

        report = check(fd, expected, retain_for_publication=retain, **inputs)
        send_check_reply(channel, report, deadline)


def send_check_reply(channel, report, deadline):
    report["publish_by_ns"] = deadline
    response = json.dumps(report, sort_keys=True).encode()
    try:
        channel.settimeout(2 if deadline is None else max(0, (deadline - time.monotonic_ns()) / 1e9))
        channel.sendall(response)
        channel.shutdown(socket.SHUT_WR)
        if deadline is not None:
            remaining = (deadline - time.monotonic_ns()) / 1e9
            if remaining > 0:
                channel.settimeout(remaining)
                channel.recv(1)
    except (TimeoutError, BlockingIOError, ConnectionError):
        pass


def main() -> None:
    print(json.dumps(inspect(parse_args(None).exe_fd), sort_keys=True))


if __name__ == "__main__":
    main()
