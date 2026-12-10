"""Apply an exact checked offer with the existing generation writer and recovery ABI."""

from contextlib import ExitStack, contextmanager, redirect_stdout
from dataclasses import asdict
import fcntl
from hashlib import sha256
import io
import os
from pathlib import Path
import shutil
import stat
import struct
import tempfile
import time

import release_enrollment as enrollment
import release_generations as generations
from release_discovery_trust import verify_discovered_release
from release_install_status import (compare_discovered, file_id, inspect, locked_roots,
                                    require_policy_binding, root_descriptors, selector_identity)
from release_manifest import VERSION
import release_ownership as ownership
import release_payload as payload
from release_update_feed import Feed, FeedError, _glibc_compatible
from release_verify import MAX_COSIGN_BYTES, verify_asset


VERIFY_MARGIN = 16 * 1000 * 1000


class Stop(ValueError):
    def __init__(self, kind):
        self.kind = kind


def install_roots(expected):
    paths = (expected["bin"], expected["data"])
    roots = tuple(Path(path) for path in paths)
    if any(not root.is_absolute() or str(root) != path or ownership.absolute(root) != root
           for path, root in zip(paths, roots, strict=True)):
        raise Stop("changed")
    ownership.require_owned_roots(*roots)
    return roots


@contextmanager
def writer(expected):
    bin_dir, data_dir = install_roots(expected)
    try:
        # install-release.sh locks HOME with its symlinks resolved, so lock
        # the same directory. The roots are still opened without following any.
        home = Path.home().resolve(strict=True)
    except (OSError, RuntimeError, KeyError) as error:
        raise Stop("changed") from error
    if home == Path("/"):
        raise Stop("changed")
    install = generations.Install(bin_dir, data_dir)
    # A publisher may still be releasing locks after the GUI acknowledged
    # its reply. Wait only for locks; never repeat a write.
    deadline = time.monotonic() + 0.25
    while True:
        with ExitStack() as stack:
            try:
                home_fd = stack.enter_context(generations.directory(home))
                generations.require_user(home_fd)
                fcntl.flock(home_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                descriptors = stack.enter_context(root_descriptors(bin_dir, data_dir, exclusive=True, home_fd=home_fd))
            except (ValueError, BlockingIOError) as error:
                if not isinstance(error, BlockingIOError) and not isinstance(error.__cause__, BlockingIOError):
                    raise
                if time.monotonic() >= deadline:
                    # Another writer, such as install-release.sh --update, holds the locks.
                    raise Stop("busy") from error
            else:
                roots = {name: file_id(os.fstat(fd)) for name, fd in descriptors.items()}
                if not generations.same_record(roots, expected["roots"]):
                    raise Stop("changed")
                install.fd = os.open(ownership.RELEASE_STORE, generations.DIR_FLAGS, dir_fd=descriptors["bin"])
                stack.callback(os.close, install.fd)
                info = os.fstat(install.fd)
                if info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o700:
                    raise Stop("changed")
                yield install, (bin_dir, data_dir, roots), stack
                return
        time.sleep(0.01)


def require_bound(install, expected):
    # A flock stays on its inode even if someone moves the directory away.
    # Do not publish through an orphaned store or an identically named copy.
    try:
        for name in ("bin", "data"):
            with generations.directory(Path(expected[name])) as fd:
                if file_id(os.fstat(fd)) != expected["roots"][name]:
                    raise Stop("changed")
        with generations.directory(install.store) as fd:
            if not os.path.samestat(os.fstat(fd), os.fstat(install.fd)):
                raise Stop("changed")
        if selector_identity(install) != expected["selector"]:
            raise Stop("changed")
    except Stop:
        raise
    except (OSError, ValueError) as error:
        raise Stop("changed") from error


def require_expected(fd, expected, locked, **inputs):
    status = inspect(fd, writer=locked, **inputs)
    if not generations.same_record(status["identity"], expected):
        raise Stop("changed")
    return status


def private_stage(install, prefix):
    # Keep scratch on this store even if its public name changes. Cosign runs
    # in a subprocess, so use the writer's PID, not /proc/self, in its paths.
    return tempfile.TemporaryDirectory(prefix=prefix, dir=f"/proc/{os.getpid()}/fd/{install.fd}")


def unexpired(deadline):
    if type(deadline) is not int or not 0 < deadline - time.monotonic_ns() <= 300_000_000_000:
        raise Stop("expired")


def require_update_space(install, expected, offer, launch_path):
    """Refuse before verification copies Cosign into the store.

    The copy is gone before the download starts, so the two never need room
    together. The margin covers the proof and the verifier's scratch files.
    """
    cosign = shutil.which("cosign", path=launch_path)
    try:
        needed = min(os.stat(cosign).st_size, MAX_COSIGN_BYTES) + VERIFY_MARGIN if cosign else 0
    except OSError:
        needed = 0
    arch = expected["effective_floor"]["arch"]
    floor = enrollment.floor_name(arch, offer["tag"][1:], offer["tarball_sha256"])
    try:
        os.stat(floor, dir_fd=install.fd, follow_symlinks=False)
    except FileNotFoundError:
        # No earlier attempt admitted this release, so it will be downloaded.
        needed = max(needed, install.update_space(expected["selected_object"]))
    install.require_space(needed)


def no_space(error):
    return isinstance(error, generations.InsufficientSpace) or getattr(error, "errno", None) in generations.NO_SPACE


def cancellation_point(cancelled):
    if cancelled():
        raise Stop("canceled")


# One record per write on the --progress-fd pipe: a magic, the phase, bytes
# done and bytes expected (0 when the server did not say). Each record is far
# below PIPE_BUF, so the reader never sees a torn one.
PROGRESS = struct.Struct("<4sIQQ")
PROGRESS_MAGIC = b"RXP1"
DOWNLOADING, VERIFYING, SWITCHING = 1, 2, 3
PROGRESS_INTERVAL = 0.25


class Progress:
    """Advisory progress for the GUI. A full or closed pipe drops records; the install goes on."""

    def __init__(self, fd=None):
        self.fd = fd
        self.phase = None
        self.sent = 0.0
        if fd is not None:
            try:
                os.set_blocking(fd, False)
            except OSError:
                self.fd = None

    def report(self, phase, done, total):
        now = time.monotonic()
        if self.fd is None or phase == self.phase and now - self.sent < PROGRESS_INTERVAL:
            return
        try:
            os.write(self.fd, PROGRESS.pack(PROGRESS_MAGIC, phase, done, total))
        except TimeoutError:
            # The download's stall timer fired during this write.
            raise
        except OSError:
            return
        self.phase, self.sent = phase, now


class CancellableOutput:
    def __init__(self, output, cancelled, progress):
        self.output = output
        self.cancelled = cancelled
        self.progress = progress
        self.done = 0
        self.total = 0
        self.full = False

    def expect(self, total):
        self.total = total or 0
        self.progress.report(DOWNLOADING, 0, self.total)

    def write(self, data):
        cancellation_point(self.cancelled)
        try:
            written = self.output.write(data)
        except OSError as error:
            # The feed reports every failed write as a lost connection.
            self.full = error.errno in generations.NO_SPACE
            raise
        self.done += len(data)
        self.progress.report(DOWNLOADING, self.done, max(self.total, self.done) if self.total else 0)
        return written


def reuse_snapshots(install, admitted, manifest, bundle):
    """Require a reused production admission to keep its signed manifest and proof.

    compare_discovered already matched the admission's manifest digest to the
    release just verified, so these bytes can restore snapshots that are gone.
    """
    try:
        enrollment.read_origin_snapshots(install, admitted)
    except FileNotFoundError:
        enrollment.validate_origin_bytes(admitted, manifest, bundle)
        enrollment.publish_origin_snapshots(install, admitted["object"], manifest, bundle)


def prepare(install, expected, record, release, transport, cancelled, manifest, bundle, progress):
    version, digest, arch = release.tag[1:], release.tarball_sha256, release.arch
    floor = {"version": version, "digest": digest}
    # Production admissions keep the signed manifest and proof, as enrollment does.
    signed = {"manifest": manifest, "bundle": bundle} if release.policy.profile == "production" else {}
    admitted = enrollment.read_floor(install, floor, arch, record, missing=True)
    if admitted is not None:
        # A stopped writer may already have published a verified, unused admission.
        enrollment.validate_origin(install, admitted)
        if signed:
            reuse_snapshots(install, admitted, manifest, bundle)
        return admitted["object"], floor
    install.require_space(install.update_space(expected["selected_object"]))
    with private_stage(install, "stage-") as staging, tempfile.TemporaryFile(dir=staging) as archive:
        output = CancellableOutput(archive, cancelled, progress)
        try:
            transport.archive(release, output)
        except ValueError:
            cancellation_point(cancelled)
            if output.full:
                raise Stop("insufficient_space") from None
            raise
        cancellation_point(cancelled)
        progress.report(VERIFYING, output.done, output.done)
        archive.flush()
        verify_asset(archive, release.asset_name, {"name": release.asset_name, "sha256": digest})
        stage = payload.stage_payload(archive, Path(staging), version=version, arch=arch)
        cancellation_point(cancelled)
        require_bound(install, expected)
        # The recovery engine checks canonical paths without symlink ancestors.
        stage = install.store / stage.relative_to(Path(staging).parent)
        key = install.seal(stage, version, digest, arch, release.commit)
    require_bound(install, expected)
    enrollment.admit(install, key, enrollment.Origin(release.tag, arch, release.commit, release.manifest_sha256, digest),
                     release.policy.policy_sha256, **signed)
    return key, floor


# Feed failures the GUI names. Anything else from the feed is a plain failure.
FEED_FAILURES = {"offline", "rate_limited", "timed_out", "download_failed"}


def apply(fd, request, *, cancelled, retain=None, progress=None, **inputs):
    progress = progress or Progress()
    committed = False
    try:
        if request.keys() != {"identity", "offer", "expires_ns"} or not inputs.get("discovery_trust"):
            raise Stop("changed")
        expected, offer, deadline = (request[name] for name in ("identity", "offer", "expires_ns"))
        unexpired(deadline)
        cancellation_point(cancelled)
        with writer(expected) as (install, locked, locks):
            before = require_expected(fd, expected, locked, **inputs)
            unexpired(deadline)
            if not before["capabilities"]["update"]:
                raise Stop("changed")
            tag, arch = offer["tag"], expected["effective_floor"]["arch"]
            if not enrollment.matches(rf"v{VERSION}", tag) or len(tag) > 63 or arch != offer["arch"]:
                raise Stop("changed")
            require_update_space(install, expected, offer, inputs.get("launch_path"))
            # The manifest and its proof, redirects included, share this budget.
            transport = Feed(seconds=150)
            manifest, proof = transport.tag_metadata(tag, arch)
            require_bound(install, expected)
            with private_stage(install, "verify-") as verifier:
                release = verify_discovered_release(tag, arch, manifest, proof, trust=inputs["discovery_trust"],
                                                    search_path=inputs.get("launch_path"), scratch_parent=verifier)
            if not generations.same_record(asdict(release), offer):
                raise Stop("changed")
            if not _glibc_compatible(release.min_glibc):
                raise Stop("failed")
            require_bound(install, expected)
            base = expected["selector"]["view"]
            if install.plan() is not None:
                raise Stop("changed")
            record = expected["enrollment"]
            view = install.view(base)
            admitted = enrollment.validate_referenced_views(install, record, base, None).selected
            if compare_discovered(install, record, admitted, expected["effective_floor"], release,
                                  require_policy_binding(record, inputs["discovery_trust"])) != "available":
                raise Stop("changed")
            cancellation_point(cancelled)
            key, floor = prepare(install, expected, record, release, transport, cancelled, manifest, proof, progress)
            progress.report(SWITCHING, 0, 0)
            target = install.reserve_update(key, floor, arch, view["object"])
            # All evidence the offline script needs is durable before the journal can exist.
            os.fsync(install.fd)
            cancellation_point(cancelled)
            enrollment.validate_referenced_views(install, record, base, {"base": base, "target": target})
            install.selected(install.view(target))
            require_expected(fd, expected, locked, **inputs)
            cancellation_point(cancelled)
            require_bound(install, expected)
            if install.plan() is not None:
                raise Stop("changed")
            committed = True
            install.journal(target, base=base, exclusive=True)
            require_bound(install, expected)
            install.recover()
            after = inspect(fd, writer=locked, **inputs)
            identity = after["identity"]
            if not identity or identity["selected_object"] != key or identity["selector"]["view"] != target:
                raise Stop("unknown")
            require_bound(install, identity)
            if retain is not None:
                retain(locks)
            return {"kind": "installed", "status": after}
    except Stop as error:
        return {"kind": "unknown" if committed else error.kind}
    except FeedError as error:
        if committed:
            return {"kind": "unknown"}
        if cancelled():
            return {"kind": "canceled"}
        return error.result if error.result["kind"] in FEED_FAILURES else {"kind": "failed"}
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError) as error:
        return {"kind": "unknown" if committed else "canceled" if cancelled() else
                "insufficient_space" if no_space(error) else "failed"}


RESTART_PROTOCOL = b"\0rex-ox-update-restart-lock-v1\0"


def restart_target(fd, expected, **inputs):
    try:
        bin_dir, data_dir = install_roots(expected)
        install = generations.Install(bin_dir, data_dir)
        with locked_roots(bin_dir, data_dir) as roots, install.open(lock=False):
            status = require_expected(fd, expected, (bin_dir, data_dir, roots), **inputs)
            # After a failed restart is rolled back, the selection is settled on
            # the running release, and the earlier client reopens from it.
            settled = status["pending"] == "none" and expected["object"] == expected["selected_object"]
            restartable = status["reason"] == "stale_running_generation" or settled
            if status["recovery"] != "verified" or not restartable:
                raise Stop("changed")
            member = "bin/rex-gui"
            object_key = expected["selected_object"]
            obj = install.object(object_key, verify=False)
            root = install.store / f"object-{object_key}" / "bin"
            with generations.directory(root) as parent, generations.read_regular(parent, "rex-gui", 0o500) as image:
                info = os.fstat(image.fileno())
                digest = sha256()
                tail, advertised = b"", False
                while chunk := image.read(1024 * 1024):
                    digest.update(chunk)
                    advertised = advertised or RESTART_PROTOCOL in tail + chunk
                    tail = chunk[-len(RESTART_PROTOCOL):]
                if digest.hexdigest() != obj["files"][member] or not os.path.samestat(info, (bin_dir / "rex-gui").stat()):
                    raise Stop("changed")
                require_bound(install, expected)
                return {"kind": "ready", "image": file_id(info)} if advertised else {"kind": "manual"}
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
        return {}


def select(fd, request, *, retain=None, **inputs):
    """Use the same offline engine, scoped to the selection the user saw.

    This is the helper's own embedded engine. It never runs the recovery
    script kept in the store, which an older installer may have written.
    """
    started = False
    try:
        if request.keys() != {"identity", "action"} or request["action"] not in ("--confirm", "--rollback", "--recover"):
            raise Stop("changed")
        expected, action = request["identity"], request["action"]
        with writer(expected) as (install, locked, locks):
            before = require_expected(fd, expected, locked, **inputs)
            # The status offers each action only in the pending state it applies to.
            if action not in before["actions"]:
                raise Stop("changed")
            if action == "--confirm" and expected["object"] != expected["selected_object"]:
                raise Stop("changed")
            with redirect_stdout(io.StringIO()):
                require_bound(install, expected)
                # --status runs the engine's checks without writing, so a refusal
                # there left the install as it was.
                enrollment.offline(install, "--status", inputs["rescue_digest"])
                started = True
                enrollment.offline(install, action, inputs["rescue_digest"])
            after = inspect(fd, writer=locked, **inputs)
            if after["identity"] is None:
                raise Stop("unknown")
            require_bound(install, after["identity"])
            if retain is not None:
                retain(locks)
            return {"kind": "selected", "status": after}
    except Stop as error:
        return {"kind": "unknown" if started else error.kind}
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
        return {"kind": "unknown" if started else "failed"}
