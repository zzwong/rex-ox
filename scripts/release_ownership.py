#!/usr/bin/env python3
"""Inspect the ownership of a rex-ox installation without running the clients."""

import argparse
from contextlib import contextmanager
from datetime import datetime, timezone
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import shlex
import stat
import subprocess
import sys
import tempfile


APP_ID = "io.github.zzwong.RexOx"
OLD_APP_ID = "io.github.zzwong.RexLinux"
CLIENTS = ("rex-gui", "rex-tui")
DESKTOP = f"applications/{APP_ID}.desktop"
HICOLOR = "icons/hicolor"
ICONS = tuple(f"{HICOLOR}/{size}x{size}/apps/{APP_ID}.png" for size in (16, 24, 32, 48, 64, 128, 256, 512))
LEGAL = ("doc/rex-ox/THIRD-PARTY-NOTICES.txt", "licenses/rex-ox/LICENSE")
DATA_FILES = {"source": (DESKTOP, *ICONS), "tarball": (DESKTOP, *ICONS, *LEGAL)}
RECEIPT = ".rex-ox-install-v1.json"
RELEASE_STORE = ".rex-ox-releases-v1"
MAX_RECEIPT_BYTES = 64 * 1024
SHA256 = re.compile(r"[0-9a-f]{64}")
VERSION = re.compile(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}")
NIX_STORE = Path("/nix/store")
SYSTEM_ROOTS = tuple(Path(path) for path in (
    "/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/nix", "/opt", "/proc", "/run", "/sbin",
    "/sys", "/usr", "/var/lib",
))
GUIDANCE = {
    "dpkg": "You have a Debian package. Update it with apt, or download a newer .deb and install it with apt.",
    "rpm": "You have an RPM package. Update it with your package manager, or use it to install a newer RPM.",
    "pacman": "You have an Arch package. Update it with pacman, or use pacman -U to install a newer package file.",
    "nix": "You installed this copy with Nix. Update it the same way you installed it.",
}
PACKAGE_QUERIES = (
    ("dpkg", ("dpkg-query", "-S")),
    ("rpm", ("rpm", "-qf")),
    ("pacman", ("pacman", "-Qo")),
)
SYSTEM_TOOL_PATH = "/usr/bin:/bin:/usr/sbin:/sbin"
MIGRATION = "Choose empty bin and data roots, or back up and move the existing Rex Ox files first."


def absolute(path: str | os.PathLike[str]) -> Path:
    return Path(os.path.abspath(path))


def install_roots(kind):
    home = Path(os.environ["HOME"])
    if kind == "source":
        bin_dir = Path(os.environ.get("CARGO_INSTALL_ROOT") or os.environ.get("CARGO_HOME") or home / ".cargo") / "bin"
    else:
        bin_dir = os.environ.get("REX_OX_BIN") or home / ".local/bin"
    return absolute(bin_dir), absolute(os.environ.get("XDG_DATA_HOME") or home / ".local/share")


@contextmanager
def install_lock():
    # The source and tarball installers can share an XDG root even if their bin roots differ.
    fd = os.open(Path.home().resolve(), os.O_RDONLY | os.O_DIRECTORY)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise ValueError("Another install is running for this home directory.") from error
        yield
    finally:
        os.close(fd)


def package_owner(path):
    try:
        resolved = path.resolve(strict=True)
    except (OSError, RuntimeError):
        return None
    if not resolved.is_file():
        return None
    if resolved.is_relative_to(NIX_STORE):
        return "nix"
    for manager, command in PACKAGE_QUERIES:
        if not shutil.which(command[0]):
            continue
        try:
            result = subprocess.run(
                [*command, "--", resolved], stdin=subprocess.DEVNULL, capture_output=True,
                env={**os.environ, "LC_ALL": "C"}, timeout=3,
            )
        except (OSError, subprocess.TimeoutExpired):
            continue
        if result.returncode or not result.stdout.strip():
            continue
        if manager == "dpkg" and not dpkg_owns(result.stdout, resolved):
            # dpkg-query can match patterns and report diversions in addition to owners.
            continue
        return manager
    return None


def dpkg_owns(output, path):
    for line in output.splitlines():
        label, _, owned = line.partition(b": ")
        if owned == os.fsencode(path) and not label.startswith((b"diversion ", b"local diversion ")):
            return True
    return False


def directory(path):
    """Check the path in descent order and return the owner of the closest existing directory."""
    owner = None
    for parent in (*reversed(path.parents), path):
        try:
            info = parent.lstat()
        except FileNotFoundError:
            break
        if not stat.S_ISDIR(info.st_mode):
            raise ValueError(f"Expected a directory without symlinks at {parent}.")
        if info.st_uid not in (0, os.getuid()):
            raise ValueError(f"Directory belongs to another user: {parent}")
        if info.st_mode & 0o022 and not info.st_mode & stat.S_ISVTX:
            raise ValueError(f"Directory is writable by other users: {parent}")
        owner = info.st_uid
    return owner


def user_directory(path):
    if directory(path) != os.getuid():
        raise ValueError(f"Expected a user-owned install directory at {path}.")


def destinations(kind, bin_dir, data_dir):
    return {
        **{f"bin/{name}": bin_dir / name for name in CLIENTS},
        **{f"data/{name}": data_dir / name for name in DATA_FILES[kind]},
    }


@contextmanager
def file_info(path):
    user_directory(path.parent)
    if not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError(f"Expected a regular user-owned file at {path}.")
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        unsafe_modes = stat.S_ISUID | stat.S_ISGID | stat.S_ISVTX | stat.S_IWGRP | stat.S_IWOTH
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 1
                or info.st_mode & unsafe_modes):
            raise ValueError(f"Expected a regular user-owned file at {path}.")
        yield stream, info


def receipt_bytes(receipt):
    return (json.dumps(receipt, sort_keys=True, indent=2) + "\n").encode()


def hashes(kind, bin_dir, data_dir):
    result = {}
    for name, path in destinations(kind, bin_dir, data_dir).items():
        with file_info(path) as (stream, info):
            if bool(info.st_mode & stat.S_IXUSR) != name.startswith("bin/"):
                raise ValueError(f"Unexpected executable permission at {path}.")
            result[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    return result


def receipt_paths(bin_dir, data_dir):
    return bin_dir / RECEIPT, data_dir / RECEIPT


def read_receipt(bin_dir, data_dir):
    copies = []
    for path in receipt_paths(bin_dir, data_dir):
        try:
            with file_info(path) as (stream, info):
                if stat.S_IMODE(info.st_mode) != 0o600:
                    raise ValueError(f"Install receipt must be private: {path}")
                copies.append(stream.read(MAX_RECEIPT_BYTES + 1))
        except FileNotFoundError as error:
            raise ValueError(f"Missing install receipt: {path}") from error
    first, second = copies
    if len(first) > MAX_RECEIPT_BYTES or first != second:
        raise ValueError("Install receipts disagree or exceed the size limit.")
    receipt = json.loads(first)
    if (not isinstance(receipt, dict) or receipt.keys() != {
            "schema", "kind", "bin", "data", "version", "archive_sha256", "files"
    } or type(receipt["schema"]) is not int or receipt["schema"] != 1
            or receipt_bytes(receipt) != first):
        raise ValueError("Invalid install receipt.")
    kind, version, digest = receipt["kind"], receipt["version"], receipt["archive_sha256"]
    validate_identity(kind, version, digest)
    if receipt["bin"] != str(bin_dir) or receipt["data"] != str(data_dir):
        raise ValueError("Install receipts refer to different roots.")
    if hashes(kind, bin_dir, data_dir) != receipt["files"]:
        raise ValueError("Installed files differ from the receipt.")
    return receipt


def validate_identity(kind, version, digest):
    if kind not in ("source", "tarball") or not isinstance(version, str) or not VERSION.fullmatch(version):
        raise ValueError("Invalid install kind or version.")
    if kind == "source" and digest is None:
        return
    if kind == "tarball" and isinstance(digest, str) and SHA256.fullmatch(digest):
        return
    raise ValueError("Invalid install archive digest.")


def record(kind, bin_dir, data_dir, version, digest=None):
    validate_identity(kind, version, digest)
    contents = receipt_bytes({
        "schema": 1, "kind": kind, "bin": str(bin_dir), "data": str(data_dir), "version": version,
        "archive_sha256": digest, "files": hashes(kind, bin_dir, data_dir),
    })
    if len(contents) > MAX_RECEIPT_BYTES:
        raise ValueError("Install receipt exceeds the size limit.")
    for path in receipt_paths(bin_dir, data_dir):
        # Replace whole receipts so interruption leaves either matching copies or a refusal.
        fd, temporary = tempfile.mkstemp(prefix=RECEIPT + ".", dir=path.parent)
        try:
            with os.fdopen(fd, "wb") as stream:
                stream.write(contents)
                stream.flush()
                os.fsync(stream.fileno())
            os.replace(temporary, path)
        finally:
            Path(temporary).unlink(missing_ok=True)


def inventory(bin_dir, data_dir):
    return {
        **destinations("tarball", bin_dir, data_dir),
        "bin/rex-linux": bin_dir / "rex-linux",
        f"data/applications/{OLD_APP_ID}.desktop": data_dir / f"applications/{OLD_APP_ID}.desktop",
    }


def occupied_path(bin_dir, data_dir):
    for path in inventory(bin_dir, data_dir).values():
        # Existing symlink ancestors are collisions even when their targets are missing.
        directory(path.parent)
        if os.path.lexists(path):
            return path
    return None


def inspect(bin_dir, data_dir, *, source=False):
    """Classify explicit install roots independently of which clients win on PATH."""
    managers = [package_owner(bin_dir / name) for name in CLIENTS]
    if any(managers):
        guidance = " ".join(GUIDANCE[manager] for manager in dict.fromkeys(filter(None, managers)))
        if managers[0] == managers[1]:
            return "package manager", guidance
        return "unknown", f"Mixed client ownership. {guidance}"
    try:
        directory(bin_dir)
        directory(data_dir)
        if os.path.lexists(bin_dir / RELEASE_STORE):
            import release_generations
            state = release_generations.inspect(bin_dir, data_dir)
            if state is not None:
                return state
            if source:
                return "release store", "These roots contain a release store. " + MIGRATION
        if any(os.path.lexists(path) for path in receipt_paths(bin_dir, data_dir)):
            receipt = read_receipt(bin_dir, data_dir)
            label = "source/local" if receipt["kind"] == "source" else "managed user tarball"
            return label, receipt["version"]
        path = occupied_path(bin_dir, data_dir)
        if path is not None:
            return "unknown", f"No matching install receipt for {path}. {MIGRATION}"
    except (OSError, ValueError, RecursionError) as error:
        return "unknown", f"{error} {MIGRATION}"
    return "empty", "No Rex Ox files at these destinations."


def require_owned_roots(bin_dir, data_dir):
    for root in (bin_dir, data_dir):
        if any(root.is_relative_to(system) for system in SYSTEM_ROOTS):
            raise ValueError(f"Cannot install into a system directory: {root}")
        user_directory(root)
    if bin_dir == data_dir:
        raise ValueError("Choose separate bin and data roots for the install receipts.")


def require_destinations(kind, bin_dir, data_dir):
    for path in (*destinations(kind, bin_dir, data_dir).values(), *receipt_paths(bin_dir, data_dir)):
        if bin_dir.is_relative_to(path) or data_dir.is_relative_to(path):
            raise ValueError(f"Install roots overlap a file destination: {path}")
        user_directory(path.parent)
    if bin_dir != data_dir and data_dir.is_relative_to(bin_dir / RELEASE_STORE):
        raise ValueError("Choose a data root outside the release storage directory.")


def require_roots(kind, bin_dir, data_dir):
    require_owned_roots(bin_dir, data_dir)
    if kind == "tarball":
        cargo_bin, _ = install_roots("source")
        if any(root.is_relative_to(cargo_root) for root in (bin_dir, data_dir)
               for cargo_root in (cargo_bin.parent, Path.home() / ".cargo")):
            raise ValueError("Choose release install roots outside Cargo's install directories.")
    require_destinations(kind, bin_dir, data_dir)


def backup_owner(path):
    """Return a package manager, None, or 'undetermined' when a query fails."""
    try:
        info = path.lstat()
        if not (stat.S_ISREG(info.st_mode) or stat.S_ISLNK(info.st_mode)):
            return "undetermined"
        candidates = [path]
        try:
            resolved = path.resolve(strict=True)
            if resolved.is_relative_to(NIX_STORE):
                return "nix"
            if resolved != path:
                candidates.append(resolved)
        except (OSError, RuntimeError):
            pass
        # A reduced build PATH must not hide package tools or their helpers (such as Bash for RPM).
        tool_path = os.pathsep.join(filter(None, (os.environ.get("PATH"), SYSTEM_TOOL_PATH)))
        env = {**os.environ, "PATH": tool_path, "LC_ALL": "C"}
        for manager, command in PACKAGE_QUERIES:
            tool = shutil.which(command[0], path=tool_path)
            if not tool:
                continue
            for candidate in candidates:
                result = subprocess.run([tool, *command[1:], "--", candidate], stdin=subprocess.DEVNULL,
                                        capture_output=True, env=env, timeout=3)
                if result.returncode not in (0, 1):
                    return "undetermined"
                if result.returncode == 1 and result.stderr.strip():
                    expected = {"dpkg": b"no path found matching pattern",
                                "rpm": b"is not owned by any package",
                                "pacman": b"No package owns"}
                    if expected[manager] not in result.stderr:
                        return "undetermined"
                if result.returncode == 0 and result.stdout.strip():
                    if manager != "dpkg" or dpkg_owns(result.stdout, candidate):
                        return manager
        return None
    except (OSError, subprocess.TimeoutExpired):
        return "undetermined"


def backup_guidance(bin_dir, data_dir):
    state = os.environ.get("XDG_STATE_HOME", "")
    state_dir = Path(state) if state and os.path.isabs(state) else Path(os.environ["HOME"]) / ".local/state"
    backup = state_dir / "rex-ox" / ("install-backup-" + datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ"))
    moves, skipped = [], []
    for relative, path in inventory(bin_dir, data_dir).items():
        try:
            directory(path.parent)
            if not os.path.lexists(path):
                continue
            owner = backup_owner(path)
        except (OSError, ValueError):
            owner = "undetermined"
        if owner:
            skipped.append(f"  {path}: " + ("owner could not be determined" if owner == "undetermined" else f"owned by {owner}"))
        else:
            moves.append((path, backup / relative))
    lines = []
    if skipped:
        lines += ["Not included in the commands:", *skipped]
    if moves:
        lines += ["To move the unrecognised files aside, review and run:",
                  f"mkdir -m 700 -p -- {shlex.quote(str(backup))}"]
        made = set()
        for path, target in moves:
            if target.parent not in made:
                lines.append(f"mkdir -p -- {shlex.quote(str(target.parent))}")
                made.add(target.parent)
            lines.append(f"mv -n -- {shlex.quote(str(path))} {shlex.quote(str(target))}")
    return "\n".join(lines)


def require_install(kind, bin_dir, data_dir, *, allow_update=False):
    label, detail = inspect(bin_dir, data_dir, source=kind == "source")
    if label in ("package manager", "unknown", "release store"):
        if (kind == "source" and label == "unknown"
                and not any(os.path.lexists(path) for path in (*receipt_paths(bin_dir, data_dir), bin_dir / RELEASE_STORE))):
            guidance = backup_guidance(bin_dir, data_dir)
            if guidance:
                detail += "\n" + guidance
        raise ValueError(detail)
    require_roots(kind, bin_dir, data_dir)
    if label == "empty" or (kind == "source" and label == "source/local"):
        return label
    if kind == "tarball" and allow_update and label == "managed user tarball":
        return label
    if label == "source/local":
        raise ValueError("These roots belong to a source install. Rebuild it with scripts/install-local.sh. " + MIGRATION)
    raise ValueError("These roots belong to a managed user tarball. " + MIGRATION)


def print_status(bin_dir, data_dir, *, source=False):
    label, detail = inspect(bin_dir, data_dir, source=source)
    print(f"Install ownership: {label}. {detail}")
    print(f"Bin root: {bin_dir}")
    print(f"Data root: {data_dir}")
    found = [shutil.which(name) for name in CLIENTS]
    for name, path in zip(CLIENTS, found):
        if path is None:
            print(f"PATH {name}: missing")
        elif absolute(path) == bin_dir / name:
            print(f"PATH {name}: {path} ({label})")
        else:
            manager = package_owner(absolute(path))
            ownership = f"package manager, {manager}" if manager else "ownership unknown"
            print(f"PATH {name}: {path} (outside the selected bin root, {ownership})")
            if manager:
                print(GUIDANCE[manager])
    if len({absolute(path).parent for path in found if path}) > 1:
        print("PATH resolves the clients from different bin directories.")


def launcher_text(text, bin_dir):
    launcher = str(bin_dir / "rex-gui")
    if any(ord(character) < 32 for character in launcher):
        raise ValueError("The launcher path contains a control character.")
    # Exec quoting follows desktop value escaping, so backslashes pass through both layers.
    quoted = re.sub(r'([\\"\x60$])', r'\\\1', launcher).replace("\\", "\\\\").replace("%", "%%")
    command = f'"{quoted}"'
    if "%" in launcher:
        # GLib checks the executable path before expanding literal percent signs.
        command = f"/usr/bin/env -- {command}"
    return re.sub(r"^[ \t]*Exec[ \t]*=.*$", lambda _: f"Exec={command}", text, flags=re.MULTILINE)


def finish_desktop(data_dir, *legacy_ids):
    kept_icons = False
    for app_id in legacy_ids:
        path = data_dir / HICOLOR / f"scalable/apps/{app_id}.svg"
        try:
            user_directory(path.parent)
            if not os.path.lexists(path):
                continue
            with file_info(path) as (stream, _):
                checksum = hashlib.file_digest(stream, "sha256").hexdigest()
            if checksum == "f2fd368807931aa7e9e85b8b4a54a1e5f6bf81d859be1ed7d779f086f3389b4e":
                path.unlink()
                continue
        except (OSError, ValueError):
            pass
        kept_icons = True
    if kept_icons:
        print(f"note: kept custom icons in {data_dir / HICOLOR}")
    for tool, flags, target in (
        ("update-desktop-database", "-q", "applications"),
        ("gtk-update-icon-cache", "-qtf", HICOLOR),
    ):
        if shutil.which(tool):
            subprocess.run([tool, flags, data_dir / target])


def warn_shadowing(bin_dir):
    for name in CLIENTS:
        found = shutil.which(name)
        if found is None:
            print(f"note: {bin_dir} is not on PATH")
        elif absolute(found) != bin_dir / name:
            print(f"note: {found} comes first on PATH for {name}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=absolute, help="bin root (defaults to the tarball install root)")
    parser.add_argument("--data", type=absolute, help="data root (defaults to XDG_DATA_HOME)")
    args = parser.parse_args()
    bin_dir, data_dir = install_roots("tarball")
    print_status(args.bin or bin_dir, args.data or data_dir)


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    main()
