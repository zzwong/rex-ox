#!/usr/bin/env python3
"""Durable user tarball activation. The current link selects payload and state together."""

from contextlib import contextmanager, ExitStack
import ctypes
import errno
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
import uuid

import release_ownership as ownership
import release_payload as payload


STORE = ownership.RELEASE_STORE
PLAN = "transaction.json"
CANCELLED = "cancelled"
ID = re.compile(r"[0-9a-f]{32}")
COMMIT = re.compile(r"[0-9a-f]{7,40}")
MAX_STATE = 128 * 1024
BLOCKED = "The install files do not match. Leave them in place and choose new install roots."
RECOVER = "Run the signed installer with --recover or --rollback."
DIR_FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
ENROLLMENT_RESERVED = ("enrollment-v1.json", "enrollment-preparation-v1.json", "recovery-v1.sh")
NO_SPACE = (errno.ENOSPC, errno.EDQUOT)
MB = 1000 * 1000


def rename_noreplace(src, dst, *, src_dir_fd, dst_dir_fd):
    # Linking then unlinking would leave two names for a durable record on interruption.
    try:
        rename = ctypes.CDLL(None, use_errno=True).renameat2
    except AttributeError:
        raise OSError(errno.ENOSYS, "renameat2 is unavailable") from None
    if rename(src_dir_fd, os.fsencode(src), dst_dir_fd, os.fsencode(dst), 1) != 0:  # RENAME_NOREPLACE
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code), dst)


def identifier() -> str:
    return uuid.uuid4().hex


def valid_id(value):
    return isinstance(value, str) and ID.fullmatch(value)


def version_key(version: str) -> tuple[tuple[int, str], ...]:
    # Canonical components have no leading zeroes. Length and bytes compare
    # numerically without converting arbitrary signed input to integers.
    return tuple((len(component), component) for component in version.split("."))


@contextmanager
def directory(path, *, create=False):
    """Anchor each step of the descent; do not open through a symlink ancestor."""
    fd = os.open("/", DIR_FLAGS)
    try:
        for part in path.parts[1:]:
            try:
                child = os.open(part, DIR_FLAGS, dir_fd=fd)
            except FileNotFoundError:
                if not create:
                    raise
                try:
                    os.mkdir(part, 0o755, dir_fd=fd)
                except FileExistsError:
                    pass
                child = os.open(part, DIR_FLAGS, dir_fd=fd)
            if create:
                try:
                    # A previous process may have been interrupted just after mkdir.
                    os.fsync(fd)
                except OSError:
                    os.close(child)
                    raise
            os.close(fd)
            fd = child
            info = os.fstat(fd)
            if info.st_uid not in (0, os.getuid()) or (info.st_mode & 0o022 and not info.st_mode & stat.S_ISVTX):
                raise ValueError(BLOCKED)
        yield fd
    finally:
        os.close(fd)


def require_user(fd: int) -> None:
    if os.fstat(fd).st_uid != os.getuid():
        raise ValueError(BLOCKED)


def readlink(fd, name):
    try:
        return os.readlink(name, dir_fd=fd)
    except FileNotFoundError:
        return None


def read_regular(fd, name, mode):
    # Nonblocking open also lets us reject a FIFO without waiting for a writer.
    stream = os.fdopen(os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd), "rb")
    info = os.fstat(stream.fileno())
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
            or info.st_nlink != 1 or stat.S_IMODE(info.st_mode) != mode):
        stream.close()
        raise ValueError(BLOCKED)
    return stream


def read_state(fd, name, mode=0o400):
    with read_regular(fd, name, mode) as stream:
        data = stream.read(MAX_STATE + 1)
    if len(data) > MAX_STATE:
        raise ValueError(BLOCKED)
    try:
        value = json.loads(data)
    except (ValueError, RecursionError) as error:
        raise ValueError(BLOCKED) from error
    if not isinstance(value, dict) or ownership.receipt_bytes(value) != data:
        raise ValueError(BLOCKED)
    return value


def same_record(actual: object, expected: object) -> bool:
    # Python equality also accepts different JSON types, such as 2.0 for schema 2.
    return ownership.receipt_bytes(actual) == ownership.receipt_bytes(expected)


def write_state(fd, name, value, mode=0o400):
    data = ownership.receipt_bytes(value)
    if len(data) > MAX_STATE:
        raise ValueError("The selected install paths are too long. Choose shorter paths.")
    file_fd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, mode, dir_fd=fd)
    try:
        with os.fdopen(file_fd, "wb") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
    except BaseException:
        unlink_if_present(fd, name)
        raise


class PayloadChanged(ValueError):
    def __init__(self, version):
        self.version = version
        super().__init__(f"Release v{version} is missing or changed.")


class InsufficientSpace(ValueError):
    def __init__(self, needed, free, root):
        super().__init__(f"Not enough disk space for the update. It needs about {-(-needed // MB)} MB free on the "
                         f"disk that holds {root}, and {free // MB} MB are free. Free some space, then try again. "
                         "Nothing changed.")


def file_digest(fd, name, mode):
    with read_regular(fd, name, mode) as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def public_mode(name):
    return 0o755 if name.startswith("bin/") else 0o644


def object_mode(name):
    return 0o500 if name.startswith("bin/") else 0o400


def member_for(name):
    return "share/" + name.removeprefix("data/") if name.startswith("data/") else name


def rewrite_launcher(stage, bin_dir):
    desktop = stage / payload.DESKTOP
    text = desktop.read_text(encoding="utf-8")
    rewritten = ownership.launcher_text(text, bin_dir)
    if rewritten == text or len(re.findall(r"^Exec=", rewritten, re.MULTILINE)) != 1:
        raise ValueError("Could not set the desktop launcher. Choose a different bin path.")
    desktop.write_text(rewritten, encoding="utf-8")


def preflight(root, version, arch, expected_commit=None):
    identities = []
    for client in ownership.CLIENTS:
        name = f"bin/{client}"
        with (root / name).open("rb") as stream:
            payload._check_content(stream, name, os.fstat(stream.fileno()).st_size, arch)
        try:
            result = subprocess.run([root / name, "--version"], stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=10, check=True)
        except (OSError, subprocess.SubprocessError) as error:
            raise ValueError(f"{client} could not start. The install was not switched.") from error
        line = re.fullmatch(rb"([a-z-]+) ([0-9.]+) \(([0-9a-f]{7,40})\)\n", result.stdout)
        if not line or line[1] != client.encode() or line[2] != version.encode():
            raise ValueError(f"{client} did not report the expected version. The install was not switched.")
        identities.append(line[3].decode())
    if identities[0] != identities[1] or (expected_commit and not expected_commit.startswith(identities[0])):
        raise ValueError("The clients do not match the expected build. The install was not switched.")
    return identities[0]


class Install:
    def __init__(self, bin_dir, data_dir):
        self.bin = bin_dir
        self.data = data_dir
        self.store = bin_dir / STORE
        self.marker = {"schema": 2, "kind": "tarball", "bin": str(bin_dir), "data": str(data_dir)}
        self.paths = ownership.destinations("tarball", bin_dir, data_dir)
        self.fd = None

    @contextmanager
    def lock_roots(self, *, create=False, skip_missing=False, already=()):
        # The HOME lock coordinates with older installers. Lock the actual roots as
        # well so two invocations that choose a different HOME can't update them.
        home = Path.home().stat()
        seen = {(home.st_dev, home.st_ino), *already}
        with ExitStack() as stack:
            for root in sorted((self.bin, self.data)):
                try:
                    fd = stack.enter_context(directory(root, create=create))
                except FileNotFoundError:
                    if skip_missing:
                        continue
                    raise
                except PermissionError as error:
                    raise ValueError(f"Cannot open the install directory for locking: {root}. "
                                     "Give the directory read permission and try again.") from error
                require_user(fd)
                info = os.fstat(fd)
                key = (info.st_dev, info.st_ino)
                if key not in seen:
                    try:
                        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    except BlockingIOError as error:
                        raise ValueError("Another install is running. Try again when it finishes.") from error
                    seen.add(key)
            yield seen

    @contextmanager
    def open(self, *, create=False, lock=True, already=(), exclusive=False):
        with ExitStack() as stack:
            if lock:
                stack.enter_context(self.lock_roots(create=create, already=already))
            if create:
                with directory(self.bin) as bin_fd:
                    try:
                        os.mkdir(STORE, 0o700, dir_fd=bin_fd)
                    except FileExistsError:
                        if exclusive:
                            raise
                    os.fsync(bin_fd)
            self.fd = stack.enter_context(directory(self.store))
            info = os.fstat(self.fd)
            if info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o700:
                raise ValueError(BLOCKED)
            try:
                yield self
            finally:
                self.fd = None

    def sync(self) -> None:
        # Only called inside open(), which holds the store descriptor.
        assert self.fd is not None
        os.fsync(self.fd)

    def present(self):
        return os.path.lexists(self.store)

    def enrollment_reserved(self):
        for name in ENROLLMENT_RESERVED:
            try:
                os.stat(name, dir_fd=self.fd, follow_symlinks=False)
            except FileNotFoundError:
                continue
            return True
        return False

    def public_link(self, name):
        return str(self.store / "current/payload" / member_for(name))

    def verify_links(self):
        for path in ownership.receipt_paths(self.bin, self.data):
            with directory(path.parent) as fd:
                if not same_record(read_state(fd, path.name, 0o600), self.marker):
                    raise ValueError(BLOCKED)
        for name, path in self.paths.items():
            with directory(path.parent) as fd:
                if readlink(fd, path.name) != self.public_link(name):
                    raise ValueError(BLOCKED)

    def check_link(self, fd, entry, object_key, name):
        expected = self.store / f"object-{object_key}" / member_for(name)
        try:
            followed = os.stat(entry, dir_fd=fd)
        except OSError as error:
            if error.errno == errno.ELOOP:
                raise ValueError("An install directory does not allow following symlinks. Choose different install roots.") from error
            raise
        if not os.path.samestat(followed, expected.stat(follow_symlinks=False)):
            raise ValueError(BLOCKED)

    def probe_link(self, fd, target, object_key, name):
        temporary = ".rex-ox-link-" + identifier()
        os.symlink(target, temporary, dir_fd=fd)
        try:
            self.check_link(fd, temporary, object_key, name)
        finally:
            os.unlink(temporary, dir_fd=fd)

    def probe_migration(self, bootstrap, object_key):
        # The reserved selector already follows the same chain as current will.
        # Test it from every public parent before recording an interrupted update.
        for name, path in self.paths.items():
            target = self.store / f"ready-{bootstrap}" / "payload" / member_for(name)
            with directory(path.parent) as fd:
                require_user(fd)
                self.probe_link(fd, target, object_key, name)

    def current(self):
        return self.pointer("current")

    def pointer(self, name):
        target = readlink(self.fd, name)
        if target is None:
            return None
        if not target.startswith("view-") or not valid_id(target.removeprefix("view-")):
            raise ValueError(BLOCKED)
        return target.removeprefix("view-")

    def view(self, key):
        if not valid_id(key):
            raise ValueError(BLOCKED)
        path = self.store / f"view-{key}"
        with directory(path) as fd:
            value = read_state(fd, "receipt.json")
            if (value.keys() != {"install", "object", "floor", "arch", "undo", "confirm"}
                    or not same_record(value["install"], self.marker) or not isinstance(value["arch"], str)
                    or value["arch"] not in payload.ELF_MACHINE
                    or not valid_id(value["object"]) or not isinstance(value["floor"], dict)
                    or value["floor"].keys() != {"version", "digest"}
                    or any(value[k] is not None and not valid_id(value[k]) for k in ("undo", "confirm"))
                    or readlink(fd, "payload") != f"../object-{value['object']}"):
                raise ValueError(BLOCKED)
            ownership.validate_identity("tarball", value["floor"]["version"], value["floor"]["digest"])
            return value

    def object(self, key, *, verify):
        if not valid_id(key):
            raise ValueError(BLOCKED)
        root = self.store / f"object-{key}"
        with directory(root) as fd:
            value = read_state(fd, ".files.json")
        if (value.keys() != {"version", "digest", "commit", "arch", "files"}
                or not isinstance(value["arch"], str) or value["arch"] not in payload.ELF_MACHINE
                or not isinstance(value["commit"], str)
                or not COMMIT.fullmatch(value["commit"]) or not isinstance(value["files"], dict)
                or value["files"].keys() not in (set(payload.FILES), {member_for(k) for k in self.paths})):
            raise ValueError(BLOCKED)
        ownership.validate_identity("tarball", value["version"], value["digest"])
        if verify:
            try:
                for name, expected in value["files"].items():
                    path = root / name
                    with directory(path.parent) as fd:
                        if file_digest(fd, path.name, object_mode(name)) != expected:
                            raise ValueError(BLOCKED)
            except (OSError, ValueError) as error:
                raise PayloadChanged(value["version"]) from error
        return value

    def selected(self, state, *, verify=True):
        installed = self.object(state["object"], verify=verify)
        floor = state["floor"]
        if (installed["arch"] != state["arch"] or version_key(installed["version"]) > version_key(floor["version"])
                or (installed["version"] == floor["version"] and installed["digest"] != floor["digest"])):
            raise ValueError(BLOCKED)
        return installed

    def new_view(self, object_key, floor, arch, *, undo=None, confirm=None, key=None):
        key = key or identifier()
        name = f"view-{key}"
        os.mkdir(name, 0o700, dir_fd=self.fd)
        with directory(self.store / name) as fd:
            os.symlink(f"../object-{object_key}", "payload", dir_fd=fd)
            write_state(fd, "receipt.json", {"install": self.marker, "object": object_key,
                                             "floor": floor, "arch": arch, "undo": undo, "confirm": confirm})
            os.fchmod(fd, 0o500)
            os.fsync(fd)
        os.symlink(name, f"ready-{key}", dir_fd=self.fd)
        return key

    def reserve_update(self, object_key, floor, arch, previous):
        undo = self.new_view(previous, floor, arch) if previous else None
        confirm = self.new_view(object_key, floor, arch, undo=undo) if undo else None
        return self.new_view(object_key, floor, arch, undo=undo, confirm=confirm)

    def switch(self, target, *, exclusive=False):
        # Source and destination are in one directory, on the generation filesystem.
        # Rollback and confirmation use links allocated before activation, not new writes.
        source = f"ready-{target}"
        if self.pointer(source) != target:
            raise ValueError(BLOCKED)
        rename = rename_noreplace if exclusive else os.replace
        rename(source, "current", src_dir_fd=self.fd, dst_dir_fd=self.fd)
        self.sync()

    @contextmanager
    def staging(self):
        with tempfile.TemporaryDirectory(prefix="stage-", dir=self.store) as root:
            yield Path(root)

    def seal(self, stage, version, digest, arch, commit, *, legacy=False, exclusive=False):
        if not legacy:
            rewrite_launcher(stage, self.bin)
        commit = preflight(stage, version, arch, commit)
        return self.publish_object(stage, version, digest, arch, commit, legacy=legacy, exclusive=exclusive)

    def publish_object(self, stage, version, digest, arch, commit, *, legacy=False, exclusive=False):
        """Seal the private image after checking both client identities and rewriting its launcher."""
        files = {}
        names = {member_for(k) for k in self.paths} if legacy else payload.FILES
        for name in sorted(names):
            with (stage / name).open("rb") as stream:
                files[name] = hashlib.file_digest(stream, "sha256").hexdigest()
                os.fchmod(stream.fileno(), object_mode(name))
                os.fsync(stream.fileno())
        with directory(stage) as fd:
            write_state(fd, ".files.json", {"version": version, "digest": digest, "commit": commit,
                                            "arch": arch, "files": files})
        # Keep owner write permission on stage directories until every file is flushed.
        # After sealing, a failed publication must not remove an already referenced object.
        key = identifier()
        with directory(stage.parent) as source:
            rename = rename_noreplace if exclusive else os.rename
            rename(stage.name, f"object-{key}", src_dir_fd=source, dst_dir_fd=self.fd)
            os.fsync(source)
        root = self.store / f"object-{key}"
        # Every directory that holds validated files must be durable before a
        # view can name this object. A scan could silently omit an unreadable child.
        directories = {parent for name in files for parent in Path(name).parents}
        for path in sorted(directories, key=lambda path: (-len(path.parts), path)):
            with directory(root / path) as fd:
                os.fchmod(fd, 0o500)
                os.fsync(fd)
        self.sync()
        return key

    def migrate(self, receipt, arch):
        # v1 installed only the owned entrypoints. Copy exactly that tree, not unrelated
        # files from the shared XDG directories or documentation that v1 did not install.
        with self.staging() as stage:
            old = stage / "old"
            for name, path in self.paths.items():
                destination = old / member_for(name)
                destination.parent.mkdir(parents=True, exist_ok=True)
                with ownership.file_info(path) as (source, _), destination.open("xb") as output:
                    shutil.copyfileobj(source, output)
                destination.chmod(public_mode(name))
                with destination.open("rb") as stream:
                    if hashlib.file_digest(stream, "sha256").hexdigest() != receipt["files"][name]:
                        raise ValueError(BLOCKED)
            desktop = old / payload.DESKTOP
            text = desktop.read_text(encoding="utf-8")
            original = re.sub(r"^Exec=.*$", "Exec=rex-gui", text, flags=re.MULTILINE)
            payload._check_desktop(original.encode())
            if ownership.launcher_text(original, self.bin) != text:
                raise ValueError("The old desktop launcher has changed. Choose new install roots.")
            return self.seal(old, receipt["version"], receipt["archive_sha256"], arch, None, legacy=True)

    def journal(self, target, *, base, bootstrap=None, old=None, exclusive=False):
        # The plan records which public names may still be regular files. Each
        # conversion is its own atomic rename and both forms select the same bytes.
        value = {"target": target, "base": base, "bootstrap": bootstrap, "old": old, "install": self.marker}
        name = "plan-" + identifier()
        write_state(self.fd, name, value)
        rename = rename_noreplace if exclusive else os.replace
        rename(name, PLAN, src_dir_fd=self.fd, dst_dir_fd=self.fd)
        self.sync()

    def keep_cancelled_floor(self, target):
        self.view(target)
        if self.pointer(CANCELLED) != target:
            # Repurpose the reserved activation link; cancellation needs no new space.
            source = f"ready-{target}"
            if self.pointer(source) != target:
                raise ValueError(BLOCKED)
            os.replace(source, CANCELLED, src_dir_fd=self.fd, dst_dir_fd=self.fd)
        self.sync()

    def replay_floor(self, floor, arch):
        key = self.pointer(CANCELLED)
        if key is None:
            return floor
        state = self.view(key)
        if state["arch"] != arch:
            raise ValueError(BLOCKED)
        saved = state["floor"]
        if floor is None or version_key(saved["version"]) > version_key(floor["version"]):
            return saved
        if saved["version"] == floor["version"] and saved != floor:
            raise ValueError(BLOCKED)
        return floor

    def plan(self):
        try:
            value = read_state(self.fd, PLAN)
        except FileNotFoundError:
            return None
        if (value.keys() != {"target", "base", "bootstrap", "old", "install"}
                or not same_record(value["install"], self.marker) or not valid_id(value["target"])
                or any(value[k] is not None and not valid_id(value[k]) for k in ("base", "bootstrap"))):
            raise ValueError(BLOCKED)
        old = value["old"]
        # In-place enrollment converts v1 files to the initial selector. A
        # separate bootstrap selector is only needed when changing releases.
        if value["bootstrap"] is not None and old is None:
            raise ValueError(BLOCKED)
        if old is not None:
            if (value["base"] is not None or not isinstance(old, dict) or old.keys() != {
                    "schema", "kind", "bin", "data", "version", "archive_sha256", "files"
                } or not same_record({key: old[key] for key in self.marker}, {**self.marker, "schema": 1})
                    or not isinstance(old["files"], dict) or old["files"].keys() != self.paths.keys()
                    or any(not isinstance(digest, str) or not ownership.SHA256.fullmatch(digest)
                           for digest in old["files"].values())):
                raise ValueError(BLOCKED)
            ownership.validate_identity("tarball", old["version"], old["archive_sha256"])
        return value

    def convert(self, old, object_key, *, exclusive=False):
        # Validate all remaining names before touching any. A stopped conversion
        # can have a mixture of regular files and links, never a mixture of builds.
        with ExitStack() as stack:
            directories = {}
            def parent(path):
                if path.parent not in directories:
                    fd = stack.enter_context(directory(path.parent, create=old is None))
                    require_user(fd)
                    directories[path.parent] = fd
                return directories[path.parent]

            receipts = []
            for path in ownership.receipt_paths(self.bin, self.data):
                fd = parent(path)
                try:
                    existing = read_state(fd, path.name, 0o600)
                except FileNotFoundError:
                    existing = None
                if not (same_record(existing, old) or same_record(existing, self.marker)):
                    raise ValueError(BLOCKED)
                receipts.append((fd, path.name, existing))
            links = []
            for key, path in self.paths.items():
                fd = parent(path)
                target = self.public_link(key)
                try:
                    link = readlink(fd, path.name)
                except OSError as error:
                    if (error.errno != errno.EINVAL or old is None
                            or file_digest(fd, path.name, public_mode(key)) != old["files"][key]):
                        raise ValueError(BLOCKED) from error
                    link = None
                else:
                    if link != target and (link is not None or old is not None):
                        raise ValueError(BLOCKED)
                links.append((fd, path.name, target, link))
                # A mount can allow creating a symlink but refuse to follow it.
                # Test every destination directory before replacing any v1 file.
                if link == target:
                    self.check_link(fd, path.name, object_key, key)
                else:
                    self.probe_link(fd, target, object_key, key)

            # Reserve each root against the historical and source installers
            # before exposing any new entrypoint in a fresh install.
            for fd, name, existing in receipts:
                if not same_record(existing, self.marker):
                    temporary = ".rex-ox-link-" + identifier()
                    write_state(fd, temporary, self.marker, 0o600)
                    try:
                        rename = rename_noreplace if exclusive and existing is None else os.replace
                        rename(temporary, name, src_dir_fd=fd, dst_dir_fd=fd)
                    finally:
                        unlink_if_present(fd, temporary)
                os.fsync(fd)
            for fd, name, target, existing in links:
                if existing != target:
                    if old is None:
                        # Exclusive creation protects an entry that appears after preflight.
                        os.symlink(target, name, dir_fd=fd)
                    else:
                        temporary = ".rex-ox-link-" + identifier()
                        try:
                            os.symlink(target, temporary, dir_fd=fd)
                            os.replace(temporary, name, src_dir_fd=fd, dst_dir_fd=fd)
                        finally:
                            unlink_if_present(fd, temporary)
                os.fsync(fd)

    def clear_journal(self):
        os.unlink(PLAN, dir_fd=self.fd)
        self.sync()

    def recover(self, *, cancel=False, exclusive=False):
        plan = self.plan()
        if plan is None:
            return False
        # A previous fsync may have failed after publishing the journal or pointer.
        self.sync()
        target, base, bootstrap, old = (plan[k] for k in ("target", "base", "bootstrap", "old"))
        current = self.current()
        if current not in (target, base, bootstrap) or (base is not None and current is None):
            raise ValueError(BLOCKED)
        if cancel or self.pointer(CANCELLED) == target:
            # Once the cancellation rename happens, recovery must not activate the plan.
            if current == target:
                raise ValueError(BLOCKED)
            if base is None and bootstrap is None:
                raise ValueError("This is a first install. Run --recover to finish it.")
            if current is None:
                # Until migration publishes a selector, the regular v1 files
                # are still the selected release.
                try:
                    unchanged = same_record(ownership.read_receipt(self.bin, self.data), old)
                except (OSError, ValueError) as error:
                    raise PayloadChanged(old["version"]) from error
                if not unchanged:
                    raise ValueError(BLOCKED)
            else:
                state = self.view(current)
                self.selected(state)
                if current == bootstrap:
                    self.convert(old, state["object"])
                self.verify_links()
            self.keep_cancelled_floor(target)
            self.clear_journal()
            return True
        self.selected(self.view(target))
        # In a migration the links are already durable when the final switch occurs.
        if base is None and not (bootstrap and current == target):
            if current is None:
                initial = bootstrap or target
                self.selected(self.view(initial))
                self.switch(initial, exclusive=exclusive)
                current = initial
            if current != target and current != bootstrap:
                raise ValueError(BLOCKED)
            self.convert(old, self.view(current)["object"], exclusive=exclusive)
        self.verify_links()
        if current != target:
            self.switch(target)
        self.clear_journal()
        return True

    def undo_view(self, state):
        if state["undo"] is None:
            return None
        saved = self.view(state["undo"])
        if saved["floor"] != state["floor"] or saved["arch"] != state["arch"]:
            raise ValueError(BLOCKED)
        return saved

    def rollback(self, key, plan):
        if plan and key != plan["target"]:
            self.recover(cancel=True)
            print("Stopped the interrupted update. The earlier release is still installed.")
            return
        if key is None:
            raise ValueError("There is no earlier release to return to. Check --status.")
        state = self.view(key)
        saved = self.undo_view(state)
        if saved is None:
            if not self.recover():
                self.verify_links()
                self.selected(state)
                # A prior attempt may have switched the pointer without flushing it.
                self.sync()
            print("There is no earlier release to return to.")
            return
        self.verify_links()
        installed = self.selected(saved)
        target = state["undo"]
        if self.pointer(f"ready-{target}") != target:
            raise ValueError(BLOCKED)
        if plan:
            # Complete the journal without requiring the payload we are leaving.
            if self.pointer(CANCELLED) == key:
                raise ValueError(BLOCKED)
            self.selected(state, verify=False)
            # Flush the interrupted switch before removing its recovery record.
            self.sync()
            self.clear_journal()
        self.switch(target)
        print(f"Switched back to Rex Ox {installed['version']}. "
              "Run rex-gui from this install or choose Rex Ox in your launcher. Older versions may appear as Rex.")

    def offline(self, action):
        key = self.current()
        if action == "--rollback":
            self.rollback(key, self.plan())
            return
        recovered = self.recover()
        if action == "--confirm" and recovered and self.current() != key:
            print("Interrupted update finished. Open both clients before running --confirm again.")
            return
        key = self.current()
        if key is None:
            if action == "--recover":
                print("No interrupted update to finish. The install was not switched.")
                return
            raise ValueError("There is no earlier release to return to. Check --status.")
        self.verify_links()
        state = self.view(key)
        # A completed recovery already checked the payload left selected.
        installed = self.selected(state, verify=not recovered)
        if action == "--confirm":
            if state["confirm"]:
                confirmed = self.view(state["confirm"])
                if confirmed != {**state, "confirm": None}:
                    raise ValueError(BLOCKED)
                self.switch(state["confirm"])
            else:
                self.sync()
            print(f"Confirmed Rex Ox {installed['version']}.")
        else:
            print(f"Rex Ox {installed['version']} is ready." if recovered else "No interrupted update to finish.")

    def update_space(self, selected):
        """Return the free space an update needs for its download and unpacked copy.

        The signed manifest names no sizes. A new release is close to the size
        of the selected one, and its archive is smaller than its files (36 MB
        against 99 MB for 1.2.0). Twice the selected release therefore holds
        the download and the unpacked copy, with room for a release that grows
        by about half. A release that outgrows this stops when the disk fills.
        """
        root = self.store / f"object-{selected}"
        size = 0
        for name in self.object(selected, verify=False)["files"]:
            path = root / name
            with directory(path.parent) as fd:
                size += os.lstat(path.name, dir_fd=fd).st_size
        return min(2 * size, payload.MAX_ARCHIVE_BYTES + payload.MAX_PAYLOAD_BYTES)

    def require_space(self, needed):
        assert self.fd is not None
        info = os.fstatvfs(self.fd)
        if info.f_bavail * info.f_frsize < needed:
            raise InsufficientSpace(needed, info.f_bavail * info.f_frsize, self.bin)

    def prune(self, keep):
        """Delete every view, reservation and object not in keep, and leftover staging.

        Nothing reads an entry that keep omits. A release is renamed to stage-*
        in one step before its files go, so an interrupted prune never leaves
        a partly deleted release under its own name. Return False if an entry
        could not be deleted; the next prune tries it again.
        """
        assert self.fd is not None
        with os.scandir(self.fd) as entries:
            found = {entry.name: entry.is_dir(follow_symlinks=False) for entry in entries}
        complete = True
        for name, is_dir in found.items():
            kind, _, key = name.partition("-")
            try:
                if kind == "ready" and valid_id(key) and f"view-{key}" not in keep:
                    os.unlink(name, dir_fd=self.fd)
                elif kind in ("view", "object") and valid_id(key) and name not in keep:
                    staged = "stage-" + identifier()
                    rename_noreplace(name, staged, src_dir_fd=self.fd, dst_dir_fd=self.fd)
                    remove_entry(self.fd, staged, is_dir)
                elif kind in ("stage", "verify") and key:
                    remove_entry(self.fd, name, is_dir)
            except OSError:
                complete = False
        self.sync()
        return complete

    def previous(self):
        # Read-only fallback for a filesystem that refuses even a reserved rename.
        state = self.view(self.current())
        saved = self.undo_view(state)
        if saved is None:
            raise ValueError("There is no earlier release to open.")
        self.selected(saved)
        print(self.store / f"object-{saved['object']}" / "bin")


def unlink_if_present(fd: int, name: str) -> None:
    try:
        os.unlink(name, dir_fd=fd)
    except FileNotFoundError:
        pass


def remove_entry(parent: int, name: str, is_dir: bool) -> None:
    if not is_dir:
        os.unlink(name, dir_fd=parent)
        return
    fd = os.open(name, DIR_FLAGS, dir_fd=parent)
    try:
        # Sealed objects are read-only. Only a directory being emptied becomes writable.
        os.fchmod(fd, 0o700)
        with os.scandir(fd) as entries:
            children = [(entry.name, entry.is_dir(follow_symlinks=False)) for entry in entries]
        for child, child_is_dir in children:
            remove_entry(fd, child, child_is_dir)
    finally:
        os.close(fd)
    os.rmdir(name, dir_fd=parent)


def inspect(bin_dir, data_dir):
    install = Install(bin_dir, data_dir)
    with install.open(lock=False):
        if install.enrollment_reserved():
            return "release store", "Use the trusted installer you last installed or updated with to inspect this release store."
        if install.plan() is not None:
            return "managed user tarball", f"An update was interrupted. {RECOVER}"
        key = install.current()
        if key is None:
            return None
        install.verify_links()
        state = install.view(key)
        selected = install.selected(state)
        suffix = ". Open both clients, then run --confirm or --rollback" if state["confirm"] else ""
        return "managed user tarball", selected["version"] + suffix


def candidate(install, arch):
    """Read the replay floor before the installer requests metadata or an archive."""
    if install.current():
        install.verify_links()
        state = install.view(install.current())
        install.selected(state)
        if state["arch"] != arch:
            raise ValueError("This install belongs to another architecture. Choose new install roots.")
        return state
    return None


def accept_release(floor, version, digest):
    if floor is None:
        return True
    if version_key(version) < version_key(floor["version"]):
        raise ValueError("This release is older than one already installed. Choose a newer release, or run --rollback.")
    if version == floor["version"]:
        if digest != floor["digest"]:
            raise ValueError("This version has different files from the copy already verified. Choose a newer release.")
        return False
    return True
