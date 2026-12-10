#!/bin/sh
# Generate a standalone installer with make-release-installer.py and independently trusted inputs.
set -eu
umask 077
scratch=
case ${1:-} in
    --status|--recover|--rollback|--confirm|--previous-bin) ;;
    *)
        # The embedded signers and verified payload must stay in a private
        # directory whose parent cannot be replaced through TMPDIR.
        scratch=$(mktemp -d -- /var/tmp/rex-ox-signed-install.XXXXXX)
        trap 'rm -rf -- "$scratch"' EXIT
        ;;
esac

# Read the trusted script itself so offline recovery does not need a writable
# scratch directory, including for shells that put large here-documents on disk.
python3 -I -B -c '
import sys
with open(sys.argv.pop(1), "rb") as installer:
    code = installer.read().split(b"\n# REX_OX_INSTALL_CODE\n", 1)[1]
exec(compile(code.rsplit(b"\nREX_OX_INSTALL_PYTHON\n", 1)[0], "<signed installer>", "exec"))
' "$0" "$scratch" "$@"
exit 0
# shellcheck disable=SC2317 # The embedded Python is read from the script file.
: <<'REX_OX_INSTALL_PYTHON'
# REX_OX_INSTALL_CODE
from contextlib import contextmanager
import errno
from hashlib import file_digest, sha256
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from types import ModuleType


scratch = Path(sys.argv[1]).resolve() if sys.argv[1] else None
# @EMBED_TRUSTED_FILES@


def load_embedded(name):
    module = ModuleType(name)
    module.__file__ = f"<embedded {name}>"
    sys.modules[name] = module
    exec(compile(trusted_files[f"{name}.py"], module.__file__, "exec"), module.__dict__)
    return module


for name in ("release_manifest", "release_payload", "release_ownership", "release_verify", "release_generations",
             "release_enrollment"):
    load_embedded(name)
import release_enrollment as enrollment
import release_generations as generations
import release_manifest as manifest
import release_ownership as ownership
import release_payload as payload
import release_verify as verify


RELEASES = "https://github.com/zzwong/rex-ox/releases/download"
LATEST = "https://api.github.com/repos/zzwong/rex-ox/releases/latest"
SIGSTORE_POLICY = trusted_files.get("sigstore-policy-v1.json")
RESCUE = trusted_files.get("recovery-v1.sh")
MIGRATION_RESCUE = trusted_files.get("migration-rescue")
RECOVERY_PINS = frozenset(trusted_files["recovery-pins-v1"].decode("ascii").splitlines())
DISCOVERY_BINDING = json.loads(trusted_files.get("discovery-identity.json", b"null"))
if trusted_files.get("sigstore-profile") == b"test":
    RELEASES = "https://release.example.invalid/download"


def fetch(url, name, limit, description, failure):
    path = scratch / name
    command = ["curl", "--disable", "--fail", "--silent", "--show-error", "--location",
               "--proto", "=https", "--proto-redir", "=https", "--", url]
    with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as curl:
        try:
            remaining = limit
            with path.open("xb") as output:
                while chunk := curl.stdout.read(min(payload.CHUNK_BYTES, remaining + 1)):
                    remaining -= len(chunk)
                    if remaining < 0:
                        raise ValueError(f"The release {description} exceeds its size limit.")
                    output.write(chunk)
            if curl.wait():
                raise ValueError(failure)
        finally:
            if curl.poll() is None:
                curl.kill()
    return path


def download(tag, name, limit, description):
    return fetch(f"{RELEASES}/{tag}/{name}", name, limit, description,
                 f"Could not download {name} from {tag}. A signed Linux release for this architecture is required.")


def latest_tag():
    path = fetch(LATEST, "latest.json", 1024 * 1024, "release listing",
                 "Could not find a public release. Check your connection or choose an exact release tag.")
    try:
        result = json.loads(path.read_bytes())
    except (UnicodeError, json.JSONDecodeError):
        return None
    return result.get("tag_name") if isinstance(result, dict) else None


def check_glibc(required):
    current = os.confstr("CS_GNU_LIBC_VERSION") or ""
    if not re.fullmatch(rf"glibc {manifest.GLIBC}", current):
        raise ValueError(f"This release needs glibc {required} or newer.")
    # A missing patch component represents zero in the signed glibc floor.
    version = tuple(map(int, (current.removeprefix("glibc ") + ".0").split(".")[:3]))
    floor = tuple(map(int, (required + ".0").split(".")[:3]))
    if version < floor:
        raise ValueError(f"This release needs glibc {required} or newer. This system has {current}.")


def install(stage, version, digest, bin_dir, data_dir):
    desktop = ownership.launcher_text((stage / payload.DESKTOP).read_text(encoding="utf-8"), bin_dir)
    entry = scratch / "launcher.desktop"
    entry.write_text(desktop, encoding="utf-8")

    files = [(stage / name, bin_dir / Path(name).name, "755") for name in sorted(payload.CLIENTS)]
    for name in sorted(payload.ICONS) + [payload.NOTICES, "share/licenses/rex-ox/LICENSE"]:
        files.append((stage / name, data_dir / name.removeprefix("share/"), "644"))
    files.append((entry, data_dir / payload.DESKTOP.removeprefix("share/"), "644"))
    for source, destination, mode in files:
        subprocess.run(["install", "-DTm", mode, "--", source, destination], check=True)

    ownership.finish_desktop(data_dir, ownership.APP_ID)
    ownership.record("tarball", bin_dir, data_dir, version, digest)
    print(f"installed rex-gui {version} and rex-tui in {bin_dir}")
    ownership.warn_shadowing(bin_dir)


def host_arch():
    arch = subprocess.check_output(["uname", "-m"], text=True).removesuffix("\n")
    if arch not in manifest.KINDS:
        raise ValueError(f"No Linux release supports this architecture: {arch}.")
    return arch


def signed_release(args, arch):
    if not shutil.which("curl"):
        raise ValueError("Release downloads need curl. Install curl and try again.")
    if SIGSTORE_POLICY is not None:
        tag = args[0] if args else None
        root = trusted_files["sigstore-root.json"]
        policy = verify.sigstore_policy(SIGSTORE_POLICY, root)
        verify.pinned_commit(policy, tag)
        name = manifest.manifest_name(tag[1:], arch)
        with verify.pinned_cosign() as cosign:
            metadata = download(tag, name, manifest.MAX_BYTES, "manifest")
            bundle = download(tag, name + ".sigstore.json", verify.MAX_BUNDLE_BYTES, "proof")
            # Downloads live in installer-private scratch. Retain the digest of the verified bytes.
            signed_bytes = metadata.read_bytes() if RESCUE is not None else None
            signed = verify.verify_sigstore_manifest(metadata, bundle, policy, root, cosign, version=tag[1:], arch=arch)
            if signed_bytes is not None and metadata.read_bytes() != signed_bytes:
                raise ValueError("The release manifest changed during verification.")
        digest = sha256(signed_bytes).hexdigest() if signed_bytes is not None else None
        return tag, signed, verify.asset_record(signed, "tar"), digest

    tag = args[0] if args else latest_tag()
    if not isinstance(tag, str) or not re.fullmatch(rf"v{manifest.VERSION}", tag):
        raise ValueError("Choose an exact numeric release tag (vX.Y.Z).")

    version = tag[1:]
    name = manifest.manifest_name(version, arch)
    metadata = download(tag, name, manifest.MAX_BYTES, "manifest")
    signature = download(tag, name + ".sig", verify.MAX_SIGNATURE_BYTES, "signature")
    signers = scratch / "allowed-signers-v1"
    signers.write_bytes(trusted_files["allowed-signers-v1"])
    signed = verify.verify_manifest(metadata, signature, signers, version=version, arch=arch)
    return tag, signed, verify.asset_record(signed, "tar"), None


@contextmanager
def verified_archive(tag, record):
    check_glibc(record["min_glibc"])
    archive = download(tag, record["name"], payload.MAX_ARCHIVE_BYTES, "archive")
    with verify.open_regular(archive) as stream:
        try:
            verify.verify_asset(stream, archive.name, record)
        except ValueError:
            if SIGSTORE_POLICY is None:
                raise
            raise ValueError("The download does not match the signed release. Download the package again.") from None
        yield stream


def download_and_install(args, managed, *, already):
    arch = host_arch()
    tag, signed, record, _ = signed_release(args, arch)
    with verified_archive(tag, record) as stream:
        staging = scratch / "staging"
        staging.mkdir(mode=0o700)
        stage = payload.stage_payload(stream, staging, version=signed["version"], arch=arch)
    with managed.lock_roots(create=True, already=already):
        ownership.require_install("tarball", managed.bin, managed.data)
        install(stage, signed["version"], record["sha256"], managed.bin, managed.data)


def install_generation(managed, stream, release, state, old):
    signed, record = release
    arch, version = signed["arch"], signed["version"]
    floor = {"version": version, "digest": record["sha256"]}
    with managed.staging() as staging:
        staged = payload.stage_payload(stream, staging, version=version, arch=arch)
        incoming = managed.seal(staged, version, floor["digest"], arch, signed["commit"])
    bootstrap = None
    previous = state["object"] if state else None
    if old:
        previous = managed.migrate(old, arch)
        bootstrap = managed.new_view(previous, {"version": old["version"], "digest": old["archive_sha256"]}, arch)
        managed.probe_migration(bootstrap, previous)
    target = managed.reserve_update(incoming, floor, arch, previous)
    managed.journal(target, base=managed.current(), bootstrap=bootstrap, old=old)
    managed.recover()
    print(f"Rex Ox {version} is ready. Run rex-gui from this install or choose Rex Ox in your launcher. "
          "Older versions may appear as Rex.")
    if previous:
        print("Open both clients. If they work, run --confirm. If they do not, run --rollback.")
    ownership.warn_shadowing(managed.bin)


def update_generation(managed, args, *, is_open, already=()):
    if is_open:
        if SIGSTORE_POLICY is not None:
            if managed.plan() is not None:
                raise ValueError("An update was interrupted. Run --recover before starting another update.")
        elif managed.recover():
            print("Finished the interrupted update. Check --status before starting another update.")
            return
    ownership.require_install("tarball", managed.bin, managed.data, allow_update=True)
    arch = host_arch()
    state = generations.candidate(managed, arch) if is_open else None
    old = None
    if state is None and any(os.path.lexists(path) for path in ownership.receipt_paths(managed.bin, managed.data)):
        old = ownership.read_receipt(managed.bin, managed.data)
    floor = state["floor"] if state else (
        {"version": old["version"], "digest": old["archive_sha256"]} if old else None)
    if is_open:
        floor = managed.replay_floor(floor, arch)
    tag, signed, record, _ = signed_release(args, arch)
    if not generations.accept_release(floor, signed["version"], record["sha256"]):
        print(f"Rex Ox {signed['version']} was already verified. Nothing changed.")
        return
    if state and state["confirm"]:
        raise ValueError("Try the installed release, then run --confirm or --rollback before updating again.")
    with verified_archive(tag, record) as stream:
        if is_open:
            install_generation(managed, stream, (signed, record), state, old)
        else:
            with managed.open(create=True, already=already):
                # Roots that did not exist when the download started are checked again under lock.
                ownership.require_install("tarball", managed.bin, managed.data, allow_update=True)
                if managed.current() or managed.plan() or (old and ownership.read_receipt(managed.bin, managed.data) != old):
                    raise ValueError("The install changed while downloading. Try again.")
                if not old and any(os.path.lexists(path) for path in ownership.receipt_paths(managed.bin, managed.data)):
                    raise ValueError("An install appeared while downloading. Try again.")
                install_generation(managed, stream, (signed, record), state, old)


def authorize_fixture(admitted, record):
    # Recovery checks the original build's bindings, even after the policies expire.
    if (admitted["policy_sha256"] != sha256(SIGSTORE_POLICY).hexdigest()
            or json.loads(SIGSTORE_POLICY)["tags"].get(admitted["tag"]) != admitted["commit"]
            or not generations.same_record(record["discovery"], DISCOVERY_BINDING)):
        raise ValueError(enrollment.BLOCKED)


def load_discovery():
    discovery = load_embedded("release_discovery_trust")
    if "release_rehearsal_trust.py" in trusted_files:
        load_embedded("release_rehearsal_trust")
    return discovery


def fresh_discovery_binding():
    if DISCOVERY_BINDING is None:
        return None
    discovery = load_discovery()
    policy = trusted_files["discovery-policy.json"]
    identity = discovery.discovery_policy_identity(discovery.DiscoveryTrust(
        json.loads(policy)["profile"], policy, trusted_files["discovery-root.json"],
        DISCOVERY_BINDING["policy_sha256"]))
    if not generations.same_record(vars(identity), DISCOVERY_BINDING):
        raise ValueError(enrollment.BLOCKED)
    return vars(identity)


def migration_rescue(stage, commit):
    # A source commit alone does not identify a GUI's build-time trust inputs.
    # Check the exact reviewed program in the authenticated payload before preflight.
    if MIGRATION_RESCUE is not None and commit.encode("ascii") == trusted_files["migration-commit"]:
        helper = trusted_files["migration-helper"]
        tail = b""
        with (stage / "bin/rex-gui").open("rb") as stream:
            while chunk := stream.read(payload.CHUNK_BYTES):
                window = tail + chunk
                if helper in window:
                    return MIGRATION_RESCUE
                tail = window[1 - len(helper):]
    raise ValueError("This build does not have a reviewed update helper with the installer's trust inputs.")


def migrate_installed(managed, tag, discovery):
    with managed.lock_roots(skip_missing=True) as locked:
        # The tag is explicit and must be independently approved. Local
        # receipts are only compared to the authenticated installation image.
        try:
            if managed.present():
                raise ValueError("These roots already contain a release store.")
            if not all(os.path.lexists(path) for path in ownership.receipt_paths(managed.bin, managed.data)):
                raise ValueError("Both v1 install receipts are required.")
            tag, signed, record, manifest_digest = signed_release([tag], host_arch())
            with verified_archive(tag, record) as stream:
                staging = scratch / "migration"
                staging.mkdir(mode=0o700)
                stage = payload.stage_payload(stream, staging, version=signed["version"], arch=signed["arch"])
            generations.rewrite_launcher(stage, managed.bin)
            files = {}
            for member in map(generations.member_for, managed.paths):
                with (stage / member).open("rb") as stream:
                    files[member] = file_digest(stream, "sha256").hexdigest()
            old = enrollment.v1_receipt(managed, signed["version"], record["sha256"], files)
            enrollment.check_v1_install(managed, old)
            rescue = migration_rescue(stage, signed["commit"])
            status = load_embedded("release_install_status")
            try:
                status.PackageQueries().require_unowned((*managed.paths.values(),
                                                         *ownership.receipt_paths(managed.bin, managed.data)))
            except status.Refusal as error:
                raise ValueError(status.GUIDANCE[error.reason]) from error
            # Run only the authenticated archive clients, never the local v1 files.
            build = generations.preflight(stage, signed["version"], signed["arch"], signed["commit"])
        except (OSError, ValueError, RecursionError, subprocess.CalledProcessError) as error:
            raise ValueError(f"{enrollment.MIGRATION_REFUSED} {error}") from error

        origin = enrollment.Origin(tag, signed["arch"], signed["commit"], manifest_digest, record["sha256"])
        with managed.open(create=True, already=locked, exclusive=True):
            with managed.staging() as staging:
                staged = staging / stage.name
                shutil.copytree(stage, staged)
                key = managed.publish_object(staged, signed["version"], origin.tarball_sha256, origin.arch, build,
                                             exclusive=True)
            enrollment.prepare(managed, key, origin, sha256(SIGSTORE_POLICY).hexdigest(), rescue,
                               discovery=discovery, migrate=True)
            enrollment.offline(managed, "--recover", RECOVERY_PINS, rescue=rescue, authorize=authorize_fixture)
        ownership.warn_shadowing(managed.bin)


def enroll_fixture(args, roots):
    action = args[0] if args else None
    managed = generations.Install(*roots)
    if action == "--status" and len(args) == 1 and not managed.present():
        ownership.print_status(*roots)
        return
    if action == "--update":
        raise ValueError("This installer enrolls test tarballs but does not install updates.")
    if action == "--enroll-installed":
        if len(args) != 2:
            raise ValueError("Use --enroll-installed vX.Y.Z with the exact installed release tag.")
        with ownership.install_lock():
            try:
                ownership.require_roots("tarball", *roots)
            except (OSError, ValueError) as error:
                raise ValueError(f"{enrollment.MIGRATION_REFUSED} {error}") from error
            migrate_installed(managed, args[1], fresh_discovery_binding())
        return
    if len(args) != 1:
        raise ValueError("Choose an exact approved release tag, or run --status or --recover.")
    with ownership.install_lock():
        ownership.require_roots("tarball", *roots)
        if action in enrollment.ACTIONS:
            if not managed.present():
                raise ValueError(enrollment.MISSING)
            with managed.open():
                rescue = RESCUE
                if action == "--recover":
                    prep = enrollment.read_optional(managed, enrollment.PREPARATION)
                    if prep is not None and prep.get("schema") == 2:
                        rescue = MIGRATION_RESCUE
                enrollment.offline(managed, action, RECOVERY_PINS, rescue=rescue, authorize=authorize_fixture)
            return
        discovery = fresh_discovery_binding()
        with managed.lock_roots(skip_missing=True) as locked:
            ownership.require_install("tarball", *roots)
            if managed.present():
                raise ValueError(enrollment.MISSING)
            tag, signed, record, manifest_digest = signed_release(args, host_arch())
            origin = enrollment.Origin(tag, signed["arch"], signed["commit"], manifest_digest, record["sha256"])
            with verified_archive(tag, record) as stream, managed.open(create=True, already=locked, exclusive=True):
                if (ownership.occupied_path(*roots) is not None
                        or any(os.path.lexists(path) for path in ownership.receipt_paths(*roots))):
                    raise ValueError(enrollment.BLOCKED)
                with managed.staging() as staging:
                    staged = payload.stage_payload(stream, staging, version=signed["version"], arch=origin.arch)
                    key = managed.seal(staged, signed["version"], origin.tarball_sha256, origin.arch, origin.commit,
                                       exclusive=True)
                enrollment.prepare(managed, key, origin, sha256(SIGSTORE_POLICY).hexdigest(), RESCUE,
                                   discovery=discovery)
                enrollment.offline(managed, "--recover", RECOVERY_PINS, rescue=RESCUE, authorize=authorize_fixture)
            ownership.warn_shadowing(managed.bin)


def main(args):
    if args[:2] == ["--status", "--exe-fd"]:
        load_discovery()
        load_embedded("release_install_status").embedded_main(args[1:], trusted_files)
        return
    roots = ownership.install_roots("tarball")
    if RESCUE is not None:
        enroll_fixture(args, roots)
        return
    if args == ["--status"]:
        ownership.print_status(*roots)
        return
    action = args[0] if args else None
    offline = {"--rollback", "--confirm", "--recover", "--previous-bin"}
    if action == "--update" and len(args) <= 2 or action in offline and len(args) == 1:
        with ownership.install_lock():
            ownership.require_roots("tarball", *roots)
            managed = generations.Install(*roots)
            if managed.present():
                with managed.open():
                    if managed.enrollment_reserved():
                        raise ValueError("Use the original trusted enrollment installer or offline recovery script.")
                    if action == "--update":
                        update_generation(managed, args[1:], is_open=True)
                    elif action == "--previous-bin":
                        managed.previous()
                    else:
                        managed.offline(action)
            elif action == "--update":
                with managed.lock_roots(skip_missing=True) as locked:
                    update_generation(managed, args[1:], is_open=False, already=locked)
            else:
                raise ValueError("There is no recoverable tarball install at these paths. Check --status.")
        return
    if len(args) > 1:
        raise ValueError("usage: signed installer [vX.Y.Z | --status | --update [vX.Y.Z] | --confirm | --recover | --rollback | --previous-bin]")
    with ownership.install_lock():
        ownership.require_roots("tarball", *roots)
        managed = generations.Install(*roots)
        with managed.lock_roots(skip_missing=True) as locked:
            ownership.require_install("tarball", *roots)
            download_and_install(args, managed, already=locked)


try:
    main(sys.argv[2:])
except OSError as error:
    if error.errno == errno.ENOSPC:
        sys.exit("install-release: The disk is full. Free some space and run --recover, or run --rollback.")
    sys.exit("install-release: An install file could not be read or saved. Check the install paths and run --status.")
except subprocess.CalledProcessError:
    sys.exit("install-release: A required command failed. Check your connection or choose an exact release tag.")
except (ValueError, TypeError, RecursionError) as error:
    sys.exit(f"install-release: {error}")
REX_OX_INSTALL_PYTHON
