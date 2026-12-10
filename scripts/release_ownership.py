"""Record and check the files a source install owns."""

from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile


APP_ID = "io.github.zzwong.RexOx"
CLIENTS = ("rex-gui", "rex-tui")
DESKTOP = f"applications/{APP_ID}.desktop"
HICOLOR = "icons/hicolor"
ICONS = tuple(f"{HICOLOR}/{size}x{size}/apps/{APP_ID}.png" for size in (16, 24, 32, 48, 64, 128, 256, 512))
LEGAL = ("doc/rex-ox/THIRD-PARTY-NOTICES.txt", "licenses/rex-ox/LICENSE")
DATA_FILES = {"source": (DESKTOP, *ICONS), "tarball": (DESKTOP, *ICONS, *LEGAL)}
RECEIPT = ".rex-ox-install-v1.json"
TARBALL_STORES = (".rex-ox-releases-v1", ".rex-ox-installer-v1")
MAX_RECEIPT_BYTES = 64 * 1024
SHA256 = re.compile(r"[0-9a-f]{64}")
VERSION = re.compile(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}")
SYSTEM_ROOTS = tuple(Path(path) for path in (
    "/bin", "/boot", "/dev", "/etc", "/lib", "/lib64", "/nix", "/opt", "/proc", "/run", "/sbin",
    "/sys", "/usr", "/var/lib",
))
MIGRATION = "Choose empty bin and data roots, or back up and move the existing Rex Ox files first."


def absolute(path: str | os.PathLike[str]) -> Path:
    return Path(os.path.abspath(path))


def install_roots():
    home = Path(os.environ["HOME"])
    bin_dir = Path(os.environ.get("CARGO_INSTALL_ROOT") or os.environ.get("CARGO_HOME") or home / ".cargo") / "bin"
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


def record(bin_dir, data_dir, version):
    kind = "source"
    validate_identity(kind, version, None)
    contents = receipt_bytes({
        "schema": 1, "kind": kind, "bin": str(bin_dir), "data": str(data_dir), "version": version,
        "archive_sha256": None, "files": hashes(kind, bin_dir, data_dir),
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
    }


def occupied_path(bin_dir, data_dir):
    for path in inventory(bin_dir, data_dir).values():
        # Existing symlink ancestors are collisions even when their targets are missing.
        directory(path.parent)
        if os.path.lexists(path):
            return path
    return None


def occupied_tarball_path(bin_dir, data_dir):
    for root in (bin_dir, data_dir):
        for name in TARBALL_STORES:
            if name in root.parts:
                return root
            if os.path.lexists(root / name):
                return root / name
    # A public link can outlive its store or point into a different root.
    for path in inventory(bin_dir, data_dir).values():
        try:
            target = path.readlink()
        except OSError:
            continue
        if any(name in target.parts for name in TARBALL_STORES):
            return path
    return None


def inspect(bin_dir, data_dir):
    tarball_path = occupied_tarball_path(bin_dir, data_dir)
    if tarball_path is not None:
        return "release store", (f"Managed tarball store or link at {tarball_path}. Leave it in place. "
                                 "Choose empty bin and data roots for the source install.")
    try:
        directory(bin_dir)
        directory(data_dir)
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


def require_destinations(bin_dir, data_dir):
    for path in (*destinations("source", bin_dir, data_dir).values(), *receipt_paths(bin_dir, data_dir)):
        if bin_dir.is_relative_to(path) or data_dir.is_relative_to(path):
            raise ValueError(f"Install roots overlap a file destination: {path}")
        user_directory(path.parent)


def require_roots(bin_dir, data_dir):
    require_owned_roots(bin_dir, data_dir)
    require_destinations(bin_dir, data_dir)


def require_install(bin_dir, data_dir):
    label, detail = inspect(bin_dir, data_dir)
    if label in ("unknown", "release store"):
        raise ValueError(detail)
    require_roots(bin_dir, data_dir)
    if label in ("empty", "source/local"):
        return label
    raise ValueError("These roots belong to a managed user tarball. Leave it in place and choose empty bin and data roots.")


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

