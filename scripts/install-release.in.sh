#!/bin/sh
# Rendered by make-release-installer.py --production; scripts/install-release.sh is the committed output.
set -eu
umask 077
if [ ! -f "$0" ]; then
    printf '%s\n' 'install-release: Download the installer to a file first, then run it with sh.' >&2
    exit 1
fi
python3 -I -B -c '
import sys
if sys.version_info < (3, 11):
    sys.exit("install-release: Python 3.11 or newer is required.")
message = "install-release: Download the installer to a file first, then run it with sh."
try:
    with open(sys.argv.pop(1), "rb") as installer:
        raw = installer.read()
except OSError:
    sys.exit(message)
code = raw.partition(b"\n# REX_OX_INSTALL_CODE\n")[2]
end = b"\nREX_OX_INSTALL_PYTHON\n"
if not code.endswith(end):
    sys.exit(message)
exec(compile(code.removesuffix(end), "<release installer>", "exec"))
' "$0" "$@"
exit 0
# shellcheck disable=SC2317 # Python reads the code from the script file.
: <<'REX_OX_INSTALL_PYTHON'
# REX_OX_INSTALL_CODE
from contextlib import contextmanager, redirect_stdout
from datetime import date
import errno
from hashlib import sha256
from io import StringIO
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
from types import ModuleType
from urllib.parse import urlsplit

# @EMBED_TRUSTED_FILES@


def load_embedded(name):
    module = ModuleType(name)
    module.__file__ = f"<embedded {name}>"
    sys.modules[name] = module
    exec(compile(trusted_files[f"{name}.py"], module.__file__, "exec"), module.__dict__)
    return module


for name in ("release_manifest", "release_payload", "release_ownership", "release_verify", "release_generations",
             "release_enrollment", "release_discovery_trust", "release_install_status", "release_update_feed"):
    load_embedded(name)
import release_discovery_trust as discovery
import release_enrollment as enrollment
import release_generations as generations
import release_install_status as status
import release_manifest as manifest
import release_ownership as ownership
import release_payload as payload
import release_update_feed as feed
import release_verify as verify


RELEASES = "https://github.com/zzwong/rex-ox/releases/download"
LATEST = "https://api.github.com/repos/zzwong/rex-ox/releases/latest"
ASSET_HOSTS = {"release-assets.githubusercontent.com", "objects.githubusercontent.com"}
ROOT = trusted_files["sigstore-root.json"]
RESCUE = trusted_files["recovery-v1.sh"]
RECOVERY_PINS = frozenset(trusted_files["recovery-pins-v1"].decode("ascii").splitlines())
DISCOVERY = json.loads(trusted_files["discovery-identity.json"])
# The renderer checks that the discovery policy names the same repository,
# workflow, issuer and root as the exact-tag identity this installer verifies.
UPDATE_POLICY = discovery.PolicyIdentity(**DISCOVERY)
USAGE = """Usage: sh install-release.sh vX.Y.Z
       sh install-release.sh --update [vX.Y.Z]
       sh install-release.sh --confirm | --rollback | --previous-bin
       sh install-release.sh --verify-only vX.Y.Z DIRECTORY tar|rpm|deb [--snapshot-dir DIR]
       sh install-release.sh --status
       sh install-release.sh --recover

Install both clients for the exact release tag, or verify local packages offline.
--update installs the latest release, or the newer tag you name, beside the
selected one. Try it, then keep it with --confirm or go back with --rollback.
--previous-bin prints the directory of the earlier clients.
In a sandbox without /var/tmp, pass --snapshot-dir DIR using an absolute path
without symlinks or '..' to a private directory that allows executables to run.
Use the same bin and data roots for every command after the first install.
REX_OX_BIN defaults to ~/.local/bin. XDG_DATA_HOME defaults to ~/.local/share."""


def download(directory, tag, name, limit, description):
    return fetch(f"{RELEASES}/{tag}/{name}", directory / name, limit, description, f"{name} from {tag}",
                 f"Could not download {name} from {tag}. Check your direct HTTPS connection and confirm "
                 "that this release is public for your architecture.")


def fetch(url, destination, limit, description, label, failure):
    curl = shutil.which("curl")
    if not curl:
        raise ValueError("Release downloads need curl. Install curl and try again.")
    deadline = time.monotonic() + 1800
    timeout = f"The download of {label} stalled or timed out. Try again on a stable connection."
    for _ in range(4):
        remaining_time = deadline - time.monotonic()
        if remaining_time < 1:
            raise ValueError(timeout)
        # Do not let curl follow a redirect before the destination is checked.
        command = [curl, "--disable", "--silent", "--globoff", "--proto", "=https", "--noproxy", "*",
                   "--connect-timeout", "30", "--speed-limit", "1024", "--speed-time", "60",
                   "--max-time", str(int(remaining_time)),
                   "--write-out", "%{stderr}%{http_code}\n%{redirect_url}", "--", url]
        with tempfile.TemporaryFile(dir=destination.parent) as headers, subprocess.Popen(
                command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=headers,
                env={"LC_ALL": "C"}) as process:
            try:
                with destination.open("xb") as out:
                    remaining = limit
                    while chunk := process.stdout.read(min(payload.CHUNK_BYTES, remaining + 1)):
                        remaining -= len(chunk)
                        if remaining < 0:
                            raise ValueError(f"The release {description} exceeds its size limit.")
                        out.write(chunk)
                result = process.wait()
                if result == 28:
                    raise ValueError(timeout)
                if result:
                    break
                headers.seek(0)
                response = headers.read(16 * 1024 + 1)
                if len(response) > 16 * 1024:
                    break
            finally:
                if process.poll() is None:
                    process.kill()
        code, _, redirect = response.partition(b"\n")
        if code == b"200" and destination.stat().st_size > 0:
            return destination
        if code not in (b"301", b"302", b"303", b"307", b"308") or not redirect:
            break
        if not re.fullmatch(rb"[!-~]+", redirect) or b"\\" in redirect:
            break
        url = redirect.decode("ascii")
        parts = urlsplit(url)
        if parts.scheme != "https" or parts.netloc not in ASSET_HOSTS or parts.fragment or not parts.path.startswith("/"):
            break
        destination.unlink()
    raise ValueError(failure)


def latest_tag(directory, arch):
    listing = fetch(LATEST, directory / "latest-release.json", feed.MAX_LISTING, "listing", "the release listing",
                    "Could not read the latest release listing. Check your direct HTTPS connection, "
                    "or name a release with --update vX.Y.Z.")
    try:
        return feed.listed_release(verify._read_bounded(listing, feed.MAX_LISTING, "listing", protected=True), arch)
    except feed.FeedError as error:
        if error.result["kind"] == "no_package":
            raise ValueError(f"The latest release has no tarball for {arch}.") from None
        raise ValueError("The latest release listing is incomplete or invalid. "
                         "Try again later, or name a release with --update vX.Y.Z.") from None


def approved_tag(tag):
    if tag == "v1.0.0":
        raise ValueError("v1.0.0 is source only. It has no signed Linux packages.")
    if not re.fullmatch(verify.PRODUCTION_TAG, tag):
        raise ValueError("Choose an exact release tag (vX.Y.Z).")
    check_expiry()


def check_expiry():
    verify.check_expiry(date.fromisoformat(verify.PRODUCTION_EXPIRES))


def host_arch():
    arch = platform.machine()
    if platform.system() != "Linux" or arch not in manifest.KINDS:
        raise ValueError("This installer supports Linux on x86-64 and AArch64 only.")
    return arch


def check_glibc(required):
    try:
        current = os.confstr("CS_GNU_LIBC_VERSION") or ""
    except (OSError, ValueError):
        current = ""
    if not re.fullmatch(rf"glibc {manifest.GLIBC}", current):
        raise ValueError(f"This package needs glibc {required} or newer.")
    version = tuple(map(int, (current.removeprefix("glibc ") + ".0").split(".")[:3]))
    floor = tuple(map(int, (required + ".0").split(".")[:3]))
    if version < floor:
        raise ValueError(f"This package needs glibc {required} or newer. This system has {current}.")


def signed_metadata(tag, directory, arch, kind, *, online, scratch_parent=None):
    """Return the verified manifest, its exact bytes and proof, and the exact-tag policy digest."""
    version = tag[1:]
    metadata = (manifest.deb_manifest_name(version, manifest.DEB_ARCH[arch]) if kind == "deb"
                else manifest.manifest_name(version, arch))
    proof = metadata + ".sigstore.json"

    def path(name, limit, label):
        return download(directory, tag, name, limit, label) if online else directory / name

    scratch = {} if scratch_parent is None else {"scratch_parent": scratch_parent}
    with verify.pinned_cosign(**scratch) as cosign:
        data = verify._read_bounded(path(metadata, manifest.MAX_BYTES, "manifest"), manifest.MAX_BYTES, "manifest",
                                    protected=True)
        bundle = verify._read_bounded(path(proof, verify.MAX_BUNDLE_BYTES, "proof"), verify.MAX_BUNDLE_BYTES, "proof",
                                      protected=True)
        signed = verify.verify_sigstore_bytes(data, bundle, None, ROOT, cosign,
                                              version=version, arch=arch, kind=kind, **scratch)
    return signed, data, bundle, sha256(verify.production_policy(tag, signed["commit"])).hexdigest()


@contextmanager
def package(tag, directory, kind, *, online, scratch_parent=None):
    arch = host_arch()
    if kind not in (*manifest.KINDS[arch], "deb"):
        raise ValueError(f"There is no {kind} package for {arch}.")
    signed, data, bundle, policy_sha = signed_metadata(tag, directory, arch, kind, online=online,
                                                       scratch_parent=scratch_parent)
    record = verify.asset_record(signed, kind)
    if kind == "tar":
        check_glibc(record["min_glibc"])
    archive = (download(directory, tag, record["name"], payload.MAX_ARCHIVE_BYTES, "package") if online
               else directory / record["name"])
    with verify.open_regular(archive, protected=True) as stream:
        verify.verify_asset(stream, archive.name, record)
        yield stream, signed, record, data, bundle, policy_sha


def authorize(admitted, record):
    # Recovery binds the original install without requiring current trust or a verifier.
    if admitted["profile"] != "production":
        raise ValueError(enrollment.BLOCKED)
    policy = verify.production_policy(admitted["tag"], admitted["commit"])
    if (admitted["policy_sha256"] != sha256(policy).hexdigest()
            or not generations.same_record(record["discovery"], DISCOVERY)):
        raise ValueError(enrollment.BLOCKED)


def require_empty(managed):
    if managed.present():
        raise ValueError("These roots already contain a release store. Run --status or choose empty install roots.")
    existing = ownership.occupied_path(managed.bin, managed.data)
    receipts = ownership.receipt_paths(managed.bin, managed.data)
    if existing is not None or any(os.path.lexists(path) for path in receipts):
        raise ValueError("These roots already contain Rex Ox files. Choose empty install roots.")
    try:
        queries = status.PackageQueries()
        native_dirs = [Path("/usr/bin")]
        # dpkg records literal paths, including the short spelling on merged /usr.
        try:
            if Path("/bin").samefile(native_dirs[0]):
                native_dirs.append(Path("/bin"))
        except FileNotFoundError:
            pass
        for directory in native_dirs:
            for name in ownership.CLIENTS:
                path = directory / name
                if queries.owner(path):
                    raise ValueError(f"A system package owns {path}. Check that package in your package manager before installing.")
        queries.require_unowned((managed.bin, managed.data, managed.store, *managed.paths.values(), *receipts))
    except status.Refusal as error:
        raise ValueError(status.GUIDANCE[error.reason]) from error


def install(managed, tag):
    with ownership.install_lock(), managed.lock_roots(skip_missing=True) as locked:
        require_empty(managed)
        with tempfile.TemporaryDirectory(prefix="rex-ox-install-", dir=verify.SNAPSHOT_BASE) as tmp:
            directory = Path(tmp)
            with package(tag, directory, "tar", online=True) as (stream, signed, record, data, bundle, policy_sha):
                version, arch, commit = signed["version"], signed["arch"], signed["commit"]
                staging = directory / "staging"
                staging.mkdir(mode=0o700)
                stage = payload.stage_payload(stream, staging, version=version, arch=arch)
            generations.rewrite_launcher(stage, managed.bin)
            build = generations.preflight(stage, version, arch, commit)
            origin = enrollment.Origin(tag, arch, commit, sha256(data).hexdigest(), record["sha256"])
            # Roots that did not exist before verification are checked under their own locks.
            with managed.lock_roots(create=True, already=locked) as created:
                ownership.require_roots("tarball", managed.bin, managed.data)
                require_empty(managed)
                with managed.open(create=True, already=created, exclusive=True):
                    with managed.staging() as staging:
                        staged = staging / stage.name
                        shutil.copytree(stage, staged)
                        key = managed.publish_object(staged, version, origin.tarball_sha256, arch, build, exclusive=True)
                    enrollment.prepare(managed, key, origin, policy_sha, RESCUE, discovery=DISCOVERY,
                                       origin_manifest=data, origin_bundle=bundle)
                    with redirect_stdout(StringIO()):
                        enrollment.offline(managed, "--recover", RECOVERY_PINS, rescue=RESCUE, authorize=authorize)
    print(f"Installed Rex Ox {version}. Open rex-gui, rex-tui, or Rex Ox in your desktop launcher.")
    ownership.warn_shadowing(managed.bin)


def selected_release(managed, arch):
    """Check the enrollment and selection an update starts from, without using the network."""
    if enrollment.read_optional(managed, enrollment.PREPARATION) is not None:
        raise ValueError("The first install did not finish. Run --recover before updating.")
    record, _ = enrollment.validate_initial(managed, RECOVERY_PINS, authorize=authorize, verify_payload=False)
    if managed.plan() is not None:
        raise ValueError("An update was interrupted. Run --recover to finish it, or --rollback to keep "
                         "the earlier release, before updating again.")
    views = enrollment.validate_referenced_views(managed, record, managed.current(), None)
    if views.current["arch"] != arch:
        raise ValueError("This install belongs to another architecture. Choose new install roots.")
    if views.current["confirm"] is not None:
        raise ValueError("Try the installed release, then run --confirm to keep it or --rollback to switch "
                         "back before updating again.")
    managed.selected(views.current)
    return record, views


def stage_release(managed, record, release, data, bundle, selected_object):
    """Return the sealed, admitted object for a verified release, reusing one an earlier attempt admitted."""
    version, arch, digest = release.tag[1:], release.arch, release.tarball_sha256
    floor = {"version": version, "digest": digest}
    admitted = enrollment.read_floor(managed, floor, arch, record, missing=True)
    if admitted is not None:
        # The floor record for this archive exists, so this version cannot be
        # admitted again at these roots.
        refused = (f"The copy of Rex Ox {version} that an earlier update prepared here is missing or changed. "
                   "Nothing changed. Wait for a newer release, or install into new roots.")
        try:
            enrollment.validate_origin(managed, admitted)
            try:
                stored = enrollment.read_origin_snapshots(managed, admitted)[0]
            except FileNotFoundError:
                # The admission names these exact bytes, so the verified
                # copies can restore snapshots that are gone.
                enrollment.validate_origin_bytes(admitted, data, bundle)
                enrollment.publish_origin_snapshots(managed, admitted["object"], data, bundle)
                stored = enrollment.read_origin_snapshots(managed, admitted)[0]
        except (OSError, ValueError) as error:
            raise ValueError(refused) from error
        if stored != data:
            raise ValueError(refused)
        return admitted["object"], floor
    managed.require_space(managed.update_space(selected_object))
    # Download and unpack inside the store, so sealing renames the payload
    # into place on the same filesystem.
    with managed.staging() as staging:
        downloads, unpacked = staging / "download", staging / "payload"
        downloads.mkdir(mode=0o700)
        unpacked.mkdir(mode=0o700)
        archive = download(downloads, release.tag, release.asset_name, payload.MAX_ARCHIVE_BYTES, "package")
        with verify.open_regular(archive, protected=True) as stream:
            verify.verify_asset(stream, archive.name, {"name": release.asset_name, "sha256": digest})
            stage = payload.stage_payload(stream, unpacked, version=version, arch=arch)
        key = managed.seal(stage, version, digest, arch, release.commit)
    origin = enrollment.Origin(release.tag, arch, release.commit, release.manifest_sha256, digest)
    enrollment.admit(managed, key, origin, UPDATE_POLICY.policy_sha256, manifest=data, bundle=bundle)
    return key, floor


def update(managed, requested):
    arch = host_arch()
    with ownership.install_lock():
        if not managed.present():
            raise ValueError("There is no exact-tag install at these paths. Install a release with its tag first, "
                             "or use the bin and data roots you installed into.")
        with managed.open():
            record, views = selected_release(managed, arch)
            selected, floor = views.selected, views.effective_floor
            # Check local verifier inputs before any request.
            discovery.require_discovery_prerequisites()
            with tempfile.TemporaryDirectory(prefix="rex-ox-update-", dir=verify.SNAPSHOT_BASE) as tmp:
                directory = Path(tmp)
                tag = requested or latest_tag(directory, arch)
                approved_tag(tag)
                version = tag[1:]
                # The floor survives rollback and cancellation, so it needs no download to refuse a replay.
                newest = generations.version_key(floor["tag"][1:])
                if generations.version_key(version) < newest:
                    raise ValueError(f"Rex Ox {version} is older than {floor['tag'][1:]}, which this install has "
                                     "already verified. Choose a newer release.")
                if generations.version_key(version) == newest:
                    if selected["tag"] == tag:
                        print(f"Rex Ox {version} is already installed. Nothing changed.")
                        return
                    raise ValueError(f"Rex Ox {version} was installed here before and then rolled back or "
                                     "cancelled. Choose a newer release.")
                signed, data, bundle, _ = signed_metadata(tag, directory, arch, "tar", online=True)
                tarball = verify.asset_record(signed, "tar")
                release = discovery.DiscoveredRelease(tag, signed["commit"], arch, sha256(data).hexdigest(),
                                                      tarball["name"], tarball["sha256"], tarball["min_glibc"],
                                                      UPDATE_POLICY)
                if status.compare_discovered(managed, record, selected, status.floor_identity(floor), release,
                                             UPDATE_POLICY) != "available":
                    raise ValueError(f"Rex Ox {version} has different signed details from a copy prepared "
                                     "earlier at these roots. Nothing changed.")
                check_glibc(release.min_glibc)
                key, target_floor = stage_release(managed, record, release, data, bundle, views.current["object"])
            base = managed.current()
            target = managed.reserve_update(key, target_floor, arch, views.current["object"])
            # Every record recovery reads is durable before the journal can name them.
            os.fsync(managed.fd)
            enrollment.validate_referenced_views(managed, record, base, {"base": base, "target": target})
            managed.selected(managed.view(target))
            managed.journal(target, base=base, exclusive=True)
            managed.recover()
    earlier = selected["tag"][1:]
    print(f"Installed Rex Ox {version}. Rex Ox {earlier} is kept.\n"
          "Close and reopen both clients to try the new release. Then run this installer with --confirm to keep "
          f"it, or with --rollback to switch back to {earlier}.")
    ownership.warn_shadowing(managed.bin)


def offline(managed, action):
    with ownership.install_lock():
        if not managed.present() and action == "--status":
            with managed.lock_roots(skip_missing=True):
                require_empty(managed)
            print(f"No Rex Ox release at these paths.\nBin root: {managed.bin}\nData root: {managed.data}")
            return
        if not managed.present():
            raise ValueError("There is no exact-tag install at these paths. Run --status.")
        with managed.open():
            enrollment.offline(managed, action, RECOVERY_PINS, rescue=RESCUE, authorize=authorize)


def main(args):
    if args == ["--help"]:
        print(USAGE)
        return
    if args and args[0] == "--verify-only":
        if (len(args) not in (4, 6) or args[3] not in ("tar", "rpm", "deb")
                or (len(args) == 6 and args[4] != "--snapshot-dir")):
            raise ValueError(USAGE)
        _, tag, directory, kind = args[:4]
        approved_tag(tag)
        downloads = verify.trusted_downloads_dir(Path(directory))
        scratch = verify._trusted_snapshot_dir(args[5], private_leaf=True) if len(args) == 6 else None
        with package(tag, downloads, kind, online=False, scratch_parent=scratch) as (_, _, record, _, _, _):
            print(f"Verified {record['name']}")
        return
    if args[:1] == ["--update"] and len(args) <= 2:
        requested = args[1] if len(args) == 2 else None
    elif len(args) != 1 or (args[0].startswith("-") and args[0] not in enrollment.ACTIONS):
        raise ValueError(USAGE)
    action = args[0]
    offline_action = action in enrollment.ACTIONS
    if action == "--update":
        if requested is None:
            # An expired installer must not reach the release listing either.
            check_expiry()
        else:
            approved_tag(requested)
    elif not offline_action:
        approved_tag(action)
    roots = ownership.install_roots("tarball")
    ownership.require_roots("tarball", *roots)
    managed = generations.Install(*roots)
    if action == "--update":
        update(managed, requested)
    elif offline_action:
        offline(managed, action)
    else:
        install(managed, action)


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except FileNotFoundError as error:
        sys.exit(f"install-release: Missing required file or directory: {error.filename}")
    except OSError as error:
        if error.errno in (errno.ENOSPC, errno.EDQUOT):
            sys.exit("install-release: The disk is full. Free space, then run --status.")
        sys.exit("install-release: Could not read or save an install file. Check your install paths.")
    except KeyError as error:
        if error.args == ("HOME",):
            sys.exit("install-release: Set HOME to your home directory and try again.")
        sys.exit("install-release: A required field is missing from the install data.")
    except (ValueError, TypeError, RecursionError) as error:
        sys.exit(f"install-release: {error}")
REX_OX_INSTALL_PYTHON
