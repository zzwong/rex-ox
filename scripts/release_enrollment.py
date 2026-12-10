#!/usr/bin/env python3
"""Exact-tag enrollment and offline recovery."""

from hashlib import file_digest, sha256
import os
from pathlib import Path
import re
from typing import NamedTuple

import release_generations as generations
from release_manifest import MAX_BYTES as MAX_ORIGIN_MANIFEST, parse_manifest
import release_ownership as ownership
import release_payload as payload


ENROLLMENT, PREPARATION, RESCUE = generations.ENROLLMENT_RESERVED
ABI = 1
MAX_RESCUE = 512 * 1024
BOOTSTRAP = "sigstore-exact-tag-v1"
DISCOVERY = "sigstore-discovery-v1"
PRODUCTION_DISCOVERY_BINDING = {
    "policy_id": DISCOVERY,
    "profile": "production",
    "policy_sha256": "3219814c53af00ac3ec16c31e416c721411b842b9bbd7ccc67140edeba2123d8",
}
# The offline reader uses the verifier's bundle limit without loading its toolchain.
MAX_ORIGIN_BUNDLE = 128 * 1024
ORIGIN_MANIFEST = "origin-manifest-v1.json"
ORIGIN_BUNDLE = "origin-manifest-v1.sigstore.json"
BLOCKED = ("The enrollment evidence does not match. Leave the files in place and use the trusted installer "
           "from your last install or update, with the original roots, or choose empty roots.")
MISSING = ("There is no validated enrollment preparation at these paths. Nothing was adopted. "
           "Leave these files in place and choose empty install roots.")
MIGRATION_REFUSED = ("Could not authenticate this existing v1 tarball install. Leave the files in place and "
                     "install with the trusted installer into empty bin and data roots.")
RESCUE_MISMATCH = ("The enrollment evidence does not match: the recovery script is missing or damaged, "
                   "or the install came from a different installer release. Leave the files in place and use "
                   "the installer from the tag you installed. You can also restore a matching backup of both "
                   "install roots or choose empty roots.")
ACTIONS = {"--status", "--recover", "--confirm", "--rollback", "--previous-bin"}


class Origin(NamedTuple):
    tag: str
    arch: str
    commit: str
    manifest_sha256: str
    tarball_sha256: str


def record_digest(value):
    return sha256(ownership.receipt_bytes(value)).hexdigest()


def matches(pattern, value):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def read_optional(install, name):
    try:
        return generations.read_state(install.fd, name)
    except FileNotFoundError:
        return None


def open_private(fd, name):
    return os.fdopen(os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=fd), "wb")


def write_private(stream, data, mode):
    stream.write(data)
    stream.flush()
    os.fchmod(stream.fileno(), mode)
    os.fsync(stream.fileno())


def publish(install, name, data, mode):
    fd = install.fd
    tmp = ".enroll-" + generations.identifier()
    with open_private(fd, tmp) as stream:
        try:
            write_private(stream, data, mode)
            generations.rename_noreplace(tmp, name, src_dir_fd=fd, dst_dir_fd=fd)
        finally:
            generations.unlink_if_present(fd, tmp)
    os.fsync(fd)


def publish_record(install, name, value):
    data = ownership.receipt_bytes(value)
    if len(data) > generations.MAX_STATE:
        raise ValueError(BLOCKED)
    publish(install, name, data, 0o400)


def root_identity(install):
    roots = {}
    for name, path in (("bin", install.bin), ("data", install.data)):
        with generations.directory(path) as fd:
            generations.require_user(fd)
            info = os.fstat(fd)
            roots[name] = {"path": str(path), "dev": info.st_dev, "ino": info.st_ino}
    return roots


def admission_name(key):
    return f"admitted-{key}.json"


def admission(install, key, origin, policy_digest, *, bundle_sha256=None):
    with generations.directory(install.store / f"object-{key}") as fd:
        files_digest = generations.file_digest(fd, ".files.json", 0o400)
    result = {"schema": 1, "profile": "test" if bundle_sha256 is None else "production",
              "policy_sha256": policy_digest, "object": key, "files_sha256": files_digest, **origin._asdict()}
    if bundle_sha256 is not None:
        result["bundle_sha256"] = bundle_sha256
    return result


def origin_directory(key):
    if not generations.valid_id(key):
        raise ValueError(BLOCKED)
    return f"origin-{key}"


def validate_origin_bytes(admitted, manifest, bundle):
    if (type(manifest) is not bytes or not 0 < len(manifest) <= MAX_ORIGIN_MANIFEST
            or type(bundle) is not bytes or not 0 < len(bundle) <= MAX_ORIGIN_BUNDLE
            or sha256(manifest).hexdigest() != admitted["manifest_sha256"]
            or sha256(bundle).hexdigest() != admitted["bundle_sha256"]):
        raise ValueError(BLOCKED)
    signed = parse_manifest(manifest, version=admitted["tag"][1:], arch=admitted["arch"], commit=admitted["commit"])
    if not any(asset["kind"] == "tar" and asset["sha256"] == admitted["tarball_sha256"] for asset in signed["assets"]):
        raise ValueError(BLOCKED)


def publish_origin_snapshots(install, key, manifest, bundle):
    name = origin_directory(key)
    tmp = ".origin-" + generations.identifier()
    os.mkdir(tmp, 0o700, dir_fd=install.fd)
    moved = False
    try:
        with generations.directory(install.store / tmp) as fd:
            for member, data in ((ORIGIN_MANIFEST, manifest), (ORIGIN_BUNDLE, bundle)):
                with open_private(fd, member) as stream:
                    write_private(stream, data, 0o400)
            os.fchmod(fd, 0o500)
            os.fsync(fd)
            generations.rename_noreplace(tmp, name, src_dir_fd=install.fd, dst_dir_fd=install.fd)
            moved = True
        os.fsync(install.fd)
    finally:
        if not moved:
            with generations.directory(install.store / tmp) as fd:
                os.fchmod(fd, 0o700)
                for member in (ORIGIN_MANIFEST, ORIGIN_BUNDLE):
                    generations.unlink_if_present(fd, member)
            os.rmdir(tmp, dir_fd=install.fd)


def read_origin_snapshots(install, admitted):
    """Return the original enrolled bytes, not a fresh cryptographic verification."""
    if admitted.get("profile") != "production":
        raise ValueError(BLOCKED)
    with generations.directory(install.store / origin_directory(admitted["object"])) as fd:
        generations.require_user(fd)
        if os.fstat(fd).st_mode & 0o7777 != 0o500:
            raise ValueError(BLOCKED)
        with os.scandir(fd) as entries:
            names = {entry.name for entry in (next(entries, None), next(entries, None)) if entry is not None}
            if names != {ORIGIN_MANIFEST, ORIGIN_BUNDLE} or next(entries, None) is not None:
                raise ValueError(BLOCKED)
        with generations.read_regular(fd, ORIGIN_MANIFEST, 0o400) as stream:
            manifest = stream.read(MAX_ORIGIN_MANIFEST + 1)
        with generations.read_regular(fd, ORIGIN_BUNDLE, 0o400) as stream:
            bundle = stream.read(MAX_ORIGIN_BUNDLE + 1)
    validate_origin_bytes(admitted, manifest, bundle)
    return manifest, bundle


def floor_name(arch, version, archive_sha256):
    return f"floor-{record_digest({'arch': arch, 'version': version, 'archive_sha256': archive_sha256})}.json"


def floor_binding(admitted):
    arch, version, digest = admitted["arch"], admitted["tag"][1:], admitted["tarball_sha256"]
    return (floor_name(arch, version, digest), {"schema": 1, "arch": arch, "version": version, "archive_sha256": digest,
            "admission": admitted["object"], "admission_sha256": record_digest(admitted)})


def enrollment(install, admitted, recovery_digest, discovery):
    initial = {key: admitted[key] for key in (*Origin._fields, "object")}
    return {"schema": 1, "kind": "tarball", "roots": root_identity(install),
            "bootstrap": {"id": BOOTSTRAP, "sha256": admitted["policy_sha256"]},
            "discovery": discovery, "initial": {**initial, "admission_sha256": record_digest(admitted)},
            "recovery": {"name": RESCUE, "abi": ABI, "sha256": recovery_digest}}


def validate_origin(install, admitted, *, verify=True):
    if not isinstance(admitted, dict) or admitted.get("profile") not in ("test", "production"):
        raise ValueError(BLOCKED)
    fields = {"schema", "profile", "policy_sha256", "object", "files_sha256", *Origin._fields}
    if admitted["profile"] == "production":
        fields.add("bundle_sha256")
        if not matches(ownership.SHA256, admitted.get("bundle_sha256")):
            raise ValueError(BLOCKED)
    if (admitted.keys() != fields or type(admitted["schema"]) is not int or admitted["schema"] != 1
            or not generations.valid_id(admitted["object"])
            or not matches(rf"v{ownership.VERSION.pattern}", admitted["tag"])
            or not matches(r"[0-9a-f]{40}", admitted["commit"])
            or any(not matches(ownership.SHA256, admitted[name])
                   for name in ("policy_sha256", "manifest_sha256", "tarball_sha256", "files_sha256"))):
        raise ValueError(BLOCKED)
    key = admitted["object"]
    obj = install.object(key, verify=verify)
    if (obj["files"].keys() != set(payload.FILES) or obj["arch"] != admitted["arch"]
            or obj["version"] != admitted["tag"][1:] or obj["digest"] != admitted["tarball_sha256"]
            or not admitted["commit"].startswith(obj["commit"])
            or not generations.same_record(admitted, admission(
                install, key, Origin(*(admitted[field] for field in Origin._fields)), admitted["policy_sha256"],
                bundle_sha256=admitted.get("bundle_sha256")))):
        raise ValueError(BLOCKED)


def validate_discovery(admitted, discovery):
    if admitted["profile"] == "production" and not generations.same_record(discovery, PRODUCTION_DISCOVERY_BINDING):
        raise ValueError(BLOCKED)
    if discovery is not None and (not isinstance(discovery, dict)
            or discovery.keys() != {"policy_id", "profile", "policy_sha256"}
            or discovery["policy_id"] != DISCOVERY or discovery["profile"] != admitted["profile"]
            or not matches(ownership.SHA256, discovery["policy_sha256"])
            or discovery["policy_sha256"] == admitted["policy_sha256"]):
        raise ValueError(BLOCKED)


def validate_record(install, record, admitted, recovery_digest, *, verify_payload=True):
    validate_origin(install, admitted, verify=verify_payload)
    discovery = record.get("discovery") if isinstance(record, dict) else None
    validate_discovery(admitted, discovery)
    if not generations.same_record(record, enrollment(install, admitted, recovery_digest, discovery)):
        raise ValueError(BLOCKED)
    if admitted["profile"] == "production":
        try:
            read_origin_snapshots(install, admitted)
        except OSError as error:
            raise ValueError(BLOCKED) from error


def validate_prepared_view(install, target, admitted):
    view = install.view(target)
    if (view["object"] != admitted["object"] or view["arch"] != admitted["arch"]
            or view["floor"] != {"version": admitted["tag"][1:], "digest": admitted["tarball_sha256"]}
            or view["undo"] is not None or view["confirm"] is not None or install.pointer(generations.CANCELLED) is not None):
        raise ValueError(BLOCKED)


def pinned_rescue(record, supported):
    pin = record.get("recovery") if isinstance(record, dict) else None
    digest = pin.get("sha256") if isinstance(pin, dict) else None
    if (not matches(ownership.SHA256, digest)
            or not (digest == supported if isinstance(supported, str) else digest in supported)):
        raise ValueError(RESCUE_MISMATCH)
    return digest


def check_rescue(install, digest, *, missing=False):
    try:
        with generations.read_regular(install.fd, RESCUE, 0o500) as stream:
            code = stream.read(MAX_RESCUE + 1)
    except (OSError, ValueError) as error:
        if missing and isinstance(error, FileNotFoundError):
            return False
        raise ValueError(RESCUE_MISMATCH) from error
    if len(code) > MAX_RESCUE or sha256(code).hexdigest() != digest:
        raise ValueError(RESCUE_MISMATCH)
    return True


def check_record(install, name, expected, *, missing=False):
    actual = read_optional(install, name)
    if actual is None and missing:
        return False
    if not generations.same_record(actual, expected):
        raise ValueError(BLOCKED)
    return True


def read_floor(install, floor, arch, record, *, missing=False):
    version, digest = floor["version"], floor["digest"]
    name = floor_name(arch, version, digest)
    try:
        binding = generations.read_state(install.fd, name)
    except FileNotFoundError:
        if missing:
            return None
        raise
    key = binding.get("admission")
    if ((binding.get("arch"), binding.get("version"), binding.get("archive_sha256")) != (arch, version, digest)
            or not generations.valid_id(key)):
        raise ValueError(BLOCKED)
    admitted = generations.read_state(install.fd, admission_name(key))
    validate_origin(install, admitted, verify=False)
    expected_name, expected = floor_binding(admitted)
    if name != expected_name or key != admitted["object"] or not generations.same_record(binding, expected):
        raise ValueError(BLOCKED)
    initial = record["initial"]
    if arch != initial["arch"]:
        raise ValueError(BLOCKED)
    if key == initial["object"]:
        if binding["admission_sha256"] != initial["admission_sha256"]:
            raise ValueError(BLOCKED)
    elif (record["discovery"] is None or admitted["profile"] != record["discovery"]["profile"]
          or admitted["policy_sha256"] != record["discovery"]["policy_sha256"]
          or generations.version_key(version) <= generations.version_key(initial["tag"][1:])):
        raise ValueError(BLOCKED)
    return admitted


def admit(install, key, origin, policy_digest, *, manifest=None, bundle=None):
    """Bind a sealed update object to its verified origin and raise the replay floor.

    A production admission keeps the signed manifest and proof beside the
    object, as enrollment does for the initial release.
    """
    production = manifest is not None or bundle is not None
    if production and (type(manifest) is not bytes or type(bundle) is not bytes):
        raise ValueError(BLOCKED)
    admitted = admission(install, key, origin, policy_digest,
                         bundle_sha256=sha256(bundle).hexdigest() if bundle is not None else None)
    if production:
        validate_origin(install, admitted, verify=False)
        validate_origin_bytes(admitted, manifest, bundle)
        publish_origin_snapshots(install, key, manifest, bundle)
    publish_record(install, admission_name(key), admitted)
    publish_record(install, *floor_binding(admitted))
    return admitted


def require_reservation(install, key, *, ready):
    name = f"ready-{key}"
    if install.pointer(name) != (key if ready else None):
        raise ValueError(BLOCKED)
    return name


class ReferencedViews(NamedTuple):
    current: dict
    selected: dict
    effective_floor: dict
    pending: dict | None
    evidence: set
    admissions: tuple


def validate_referenced_views(install, record, current, plan):
    """Check roles and sealed metadata without inspecting any payload files."""
    evidence = {"current"}
    admissions = {}

    def bound(floor, arch):
        name = floor_name(arch, floor["version"], floor["digest"])
        if name not in admissions:
            admitted = read_floor(install, floor, arch, record)
            key = admitted["object"]
            evidence.update((name, admission_name(key), f"object-{key}/.files.json"))
            admissions[name] = admitted
        return admissions[name]

    def read_view(key, *, ready):
        view = install.view(key)
        evidence.update((f"view-{key}/receipt.json", f"view-{key}/payload"))
        name = require_reservation(install, key, ready=ready)
        if ready:
            evidence.add(name)
        obj = install.selected(view, verify=False)
        selected = bound({"version": obj["version"], "digest": obj["digest"]}, view["arch"])
        floor = bound(view["floor"], view["arch"])
        if selected["object"] != view["object"]:
            raise ValueError(BLOCKED)

        # Only a rollback view selects an older object. It cannot carry
        # reservations of its own or be used as an activation.
        older = selected["object"] != floor["object"]
        if older or selected["object"] == record["initial"]["object"]:
            if view["undo"] is not None or view["confirm"] is not None:
                raise ValueError(BLOCKED)
            role = "undo" if older else "initial"
        else:
            if view["undo"] is None:
                raise ValueError(BLOCKED)
            role = "activation" if view["confirm"] is not None else "confirmed"
        return view, selected, floor, role

    def check(key, *, ready=False, roles):
        view, selected, floor, role = read_view(key, ready=ready)
        if role not in roles:
            raise ValueError(BLOCKED)
        previous = None
        if view["undo"] is not None:
            undo, _, _, undo_role = read_view(view["undo"], ready=True)
            if undo_role != "undo" or undo["floor"] != view["floor"] or undo["arch"] != view["arch"]:
                raise ValueError(BLOCKED)
            previous = undo["object"]
        if view["confirm"] is not None:
            confirm, _, _, confirm_role = read_view(view["confirm"], ready=True)
            if confirm_role != "confirmed" or not generations.same_record(confirm, {**view, "confirm": None}):
                raise ValueError(BLOCKED)
        return view, selected, floor, previous

    settled = ("initial", "undo", "confirmed")
    view, selected, floor, _ = check(current, roles=(*settled, "activation"))
    base_view, base_floor = view, floor
    effective = floor
    cancelled = install.pointer(generations.CANCELLED)
    current_version = base_version = generations.version_key(view["floor"]["version"])
    cancelled_version = None
    if cancelled is not None:
        evidence.add(generations.CANCELLED)
        saved, _, saved_floor, saved_previous = check(cancelled, roles=("activation",))
        cancelled_version = generations.version_key(saved["floor"]["version"])
        if cancelled_version == current_version:
            raise ValueError(BLOCKED)
        if cancelled_version > current_version:
            effective = saved_floor

    pending = None
    if plan is not None:
        evidence.add(generations.PLAN)
        base, target = plan["base"], plan["target"]
        if base is None or current not in (base, target):
            raise ValueError(BLOCKED)
        base_view, _, base_floor, _ = check(base, roles=settled)
        base_version = generations.version_key(base_view["floor"]["version"])
        target_view, pending, _, previous = check(target, ready=target not in (current, cancelled), roles=("activation",))
        new = generations.version_key(target_view["floor"]["version"])
        if (previous != base_view["object"] or new <= base_version
                or (cancelled_version is not None and target != cancelled and new <= cancelled_version)):
            raise ValueError(BLOCKED)

    if cancelled_version is not None and cancelled_version > base_version:
        # A later switch does not change the journal's settled base. A rollback
        # can select an older object after cancellation, while retaining its floor.
        if base_view["confirm"] is not None or saved_previous not in (base_view["object"], base_floor["object"]):
            raise ValueError(BLOCKED)
    return ReferencedViews(view, selected, effective, pending, evidence, tuple(admissions.values()))


def prune(install, record):
    """Delete the releases a settled selection can no longer reach.

    Keeps the initial release, whose files enrollment checks, every view the
    selection or a newer cancellation reaches with their objects and floors,
    and each release admitted above the floor, which an interrupted update
    reuses. Admission, floor and origin records stay: they hold the replay floor.
    Return False if some files could not be deleted.
    """
    if install.plan() is not None:
        return True
    current = install.current()
    views = validate_referenced_views(install, record, current, None)
    if views.current["confirm"] is not None:
        return True
    cancelled = install.pointer(generations.CANCELLED)
    if cancelled is not None and (generations.version_key(install.view(cancelled)["floor"]["version"])
                                  < generations.version_key(views.current["floor"]["version"])):
        # The selection's own floor is higher, so the cancellation no longer raises it.
        os.unlink(generations.CANCELLED, dir_fd=install.fd)
        install.sync()
        views = validate_referenced_views(install, record, current, None)
    keep = {name.split("/", 1)[0] for name in views.evidence}
    keep.add(f"object-{record['initial']['object']}")
    floor = generations.version_key(views.effective_floor["tag"][1:])
    with os.scandir(install.fd) as entries:
        names = [entry.name for entry in entries if entry.name.startswith("admitted-")]
    for name in names:
        key = name.removeprefix("admitted-").removesuffix(".json")
        if not generations.valid_id(key) or name != admission_name(key):
            continue
        try:
            tag = generations.read_state(install.fd, name).get("tag")
            older = matches(rf"v{ownership.VERSION.pattern}", tag) and generations.version_key(tag[1:]) <= floor
        except (OSError, ValueError):
            older = False
        if not older:
            keep.add(f"object-{key}")
    complete = install.prune(keep)
    return prune_leftovers(install) and complete


def prune_leftovers(install):
    """Delete scratch that a stopped writer left, and snapshots no admission names.

    The caller holds the store lock, so no writer is between creating one of
    these names and renaming or deleting it. An origin directory is published
    just before its admission, so one without an admission was never used.
    """
    with os.scandir(install.fd) as entries:
        found = {entry.name: entry.is_dir(follow_symlinks=False) for entry in entries}
    complete = True
    for name, is_dir in found.items():
        kind, _, key = name.partition("-")
        if not generations.valid_id(key):
            continue
        try:
            if kind in ("plan", ".enroll", ".origin"):
                generations.remove_entry(install.fd, name, is_dir)
            elif kind == "origin" and is_dir and admission_name(key) not in found:
                staged = "stage-" + generations.identifier()
                generations.rename_noreplace(name, staged, src_dir_fd=install.fd, dst_dir_fd=install.fd)
                generations.remove_entry(install.fd, staged, True)
        except OSError:
            complete = False
    install.sync()
    return complete


def validate_initial(install, digest, *, authorize=None, verify_payload=True):
    record = read_optional(install, ENROLLMENT)
    if record is None:
        raise ValueError(MISSING)
    initial = record.get("initial")
    if not isinstance(initial, dict) or not generations.valid_id(initial.get("object")):
        raise ValueError(BLOCKED)
    admitted = read_optional(install, admission_name(initial["object"]))
    digest = pinned_rescue(record, digest)
    validate_record(install, record, admitted, digest, verify_payload=verify_payload)
    if authorize is not None:
        authorize(admitted, record)
    check_rescue(install, digest)
    check_record(install, *floor_binding(admitted))
    install.verify_links()
    return record, admitted


def v1_receipt(install, version, archive_digest, files):
    return {**install.marker, "schema": 1, "version": version, "archive_sha256": archive_digest,
            "files": {name: files[generations.member_for(name)] for name in install.paths}}


def check_v1_install(install, expected):
    for path in ownership.receipt_paths(install.bin, install.data):
        with generations.directory(path.parent) as fd:
            generations.require_user(fd)
            if not generations.same_record(generations.read_state(fd, path.name, 0o600), expected):
                raise ValueError("The v1 receipts do not match the authenticated archive.")
    for name, path in install.paths.items():
        with generations.directory(path.parent) as fd:
            generations.require_user(fd)
            with generations.read_regular(fd, path.name, generations.public_mode(name)) as stream:
                if (os.fstat(stream.fileno()).st_size > payload.MAX_PAYLOAD_BYTES
                        or file_digest(stream, "sha256").hexdigest() != expected["files"][name]):
                    raise ValueError("The installed files do not match the authenticated archive.")


def prepare(install, key, origin, policy_digest, rescue, *, discovery=None, migrate=False,
            origin_manifest=None, origin_bundle=None):
    """Prepare an install from authenticated inputs under the caller's root locks."""
    production = origin_manifest is not None or origin_bundle is not None
    if production and (migrate or type(origin_manifest) is not bytes or type(origin_bundle) is not bytes
                       or not 0 < len(origin_manifest) <= MAX_ORIGIN_MANIFEST
                       or not 0 < len(origin_bundle) <= MAX_ORIGIN_BUNDLE):
        raise ValueError(BLOCKED)
    bundle_digest = sha256(origin_bundle).hexdigest() if origin_bundle is not None else None
    admitted = admission(install, key, origin, policy_digest, bundle_sha256=bundle_digest)
    validate_discovery(admitted, discovery)
    if production:
        if (install.enrollment_reserved() or install.current() is not None or install.plan() is not None
                or install.pointer(generations.CANCELLED) is not None):
            raise ValueError(BLOCKED)
        validate_origin(install, admitted, verify=False)
        validate_origin_bytes(admitted, origin_manifest, origin_bundle)
        publish_origin_snapshots(install, key, origin_manifest, origin_bundle)
    floor = {"version": origin.tag[1:], "digest": origin.tarball_sha256}
    target = install.reserve_update(key, floor, origin.arch, None)
    # The view and sealed object must survive independently of the preparation.
    os.fsync(install.fd)
    publish_record(install, PREPARATION, {"schema": 2 if migrate else 1, "target": target, "admission": admitted,
                                         "enrollment": enrollment(install, admitted, sha256(rescue).hexdigest(),
                                                                  discovery)})


class Preparation(NamedTuple):
    target: str
    admitted: dict
    record: dict
    current: str | None
    published: bool
    unjournaled: bool
    absent: tuple[str, ...]
    old: dict | None
    rescue_digest: str


def prepared_plan(install, prep, digest, *, verify_payload=True):
    if (prep.keys() != {"schema", "target", "admission", "enrollment"}
            or type(prep["schema"]) is not int or prep["schema"] not in (1, 2)
            or not generations.valid_id(prep["target"])):
        raise ValueError(BLOCKED)
    target, admitted, record = (prep[name] for name in ("target", "admission", "enrollment"))
    validate_record(install, record, admitted, digest, verify_payload=verify_payload)
    validate_prepared_view(install, target, admitted)
    old = None
    if prep["schema"] == 2:
        if admitted["profile"] != "test":
            raise ValueError(BLOCKED)
        # Recovery gets the v1 file set from the already authenticated object.
        obj = install.object(admitted["object"], verify=False)
        old = v1_receipt(install, obj["version"], obj["digest"], obj["files"])
    return {"target": target, "base": None, "bootstrap": None, "old": old, "install": install.marker}


def validate_preparation(install, prep, digest, *, authorize=None):
    record = prep.get("enrollment")
    digest = pinned_rescue(record, digest)
    expected = prepared_plan(install, prep, digest, verify_payload=False)
    target, old = expected["target"], expected["old"]
    admitted = prep["admission"]
    if authorize is not None:
        authorize(admitted, record)
    plan, current = install.plan(), install.current()
    if current not in (None, target) or (plan is not None and not generations.same_record(plan, expected)):
        raise ValueError(BLOCKED)
    published = check_record(install, ENROLLMENT, record, missing=True)
    if published and (plan is not None or current is None):
        raise ValueError(BLOCKED)
    require_reservation(install, target, ready=current is None)

    # Once the journal or selector exists, absent evidence is damage, not unfinished preparation.
    unjournaled = current is None and plan is None
    has_rescue = check_rescue(install, digest, missing=unjournaled)
    name = admission_name(admitted["object"])
    floor_file, floor = floor_binding(admitted)
    has_admission = check_record(install, name, admitted, missing=unjournaled)
    has_floor = check_record(install, floor_file, floor, missing=unjournaled)
    if old is not None and current is None:
        check_v1_install(install, old)
    # A different bin root can claim shared data after the first journal is written.
    if current is None and old is None and (ownership.occupied_path(install.bin, install.data) is not None
                                           or any(os.path.lexists(path) for path in ownership.receipt_paths(install.bin, install.data))):
        raise ValueError(BLOCKED)
    if current is not None and plan is None:
        install.verify_links()
    absent = tuple(key for key, exists in ((RESCUE, has_rescue), (name, has_admission), (floor_file, has_floor))
                   if not exists)
    return Preparation(target, admitted, record, current, published, unjournaled, absent, old, digest)


def recover(install, prepared, *, rescue=None):
    target, admitted = prepared.target, prepared.admitted
    install.selected(install.view(target))
    if prepared.unjournaled:
        if prepared.old is not None:
            install.probe_migration(target, admitted["object"])
        if RESCUE in prepared.absent:
            if rescue is None or sha256(rescue).hexdigest() != prepared.rescue_digest:
                raise ValueError(BLOCKED)
            publish(install, RESCUE, rescue, 0o500)
        name = admission_name(admitted["object"])
        if name in prepared.absent:
            publish_record(install, name, admitted)
        name, floor = floor_binding(admitted)
        if name in prepared.absent:
            publish_record(install, name, floor)
        # An earlier attempt may have stopped just after a rename, before its fsync.
        os.fsync(install.fd)
        install.journal(target, base=None, old=prepared.old, exclusive=True)
    install.recover(exclusive=True)
    install.verify_links()
    os.fsync(install.fd)
    if not prepared.published:
        publish_record(install, ENROLLMENT, prepared.record)
    # Flush a preexisting final record before removing the ineligibility marker.
    os.fsync(install.fd)
    os.unlink(PREPARATION, dir_fd=install.fd)
    os.fsync(install.fd)


def print_release(label, admitted):
    print(f"{label} release: {admitted['tag']}")
    print(f"{label} archive SHA-256: {admitted['tarball_sha256']}")


def print_floor(floor):
    print(f"Updates must be newer than: {floor['tag']}")
    print(f"Archive SHA-256 at that limit: {floor['tarball_sha256']}")


def intact_payload(install, state, label):
    try:
        install.selected(state)
    except generations.PayloadChanged as error:
        print(f"The {label} release (v{error.version}) is missing or changed.")
        return False
    return True


def print_preparation_status(install, prepared):
    print("Enrollment was interrupted.")
    if prepared.current is None:
        print("No release is selected.")
        print_release("Prepared", prepared.admitted)
    else:
        print_release("Selected", prepared.admitted)
        print_floor(prepared.admitted)
    if intact_payload(install, install.view(prepared.target), "prepared" if prepared.current is None else "selected"):
        print("Run --recover with the original trusted installer.")


def print_recovery_advice(install, current, state, plan):
    if plan is not None:
        if install.pointer(generations.CANCELLED) == plan["target"]:
            print("The update was cancelled.")
            if intact_payload(install, state, "earlier"):
                print("Run --recover to finish cancelling it.")
            return
        switched = current == plan["target"]
        print("The new release is already selected." if switched else "An update was interrupted.")
        incoming = state if switched else install.view(plan["target"])
        earlier = install.undo_view(state) if switched else state
        if intact_payload(install, incoming, "selected" if switched else "prepared"):
            print("Run --recover to finish the update.")
        if intact_payload(install, earlier, "earlier"):
            print(f"Run --rollback to {'use' if switched else 'keep'} the earlier release.")
    elif state["confirm"] is not None:
        if intact_payload(install, state, "selected"):
            print("Open both clients to try this release. Run --confirm to keep it.")
        if intact_payload(install, install.undo_view(state), "earlier"):
            print("Run --rollback to use the earlier release.")
    else:
        intact_payload(install, state, "selected")


def offline(install, action, digest, *, rescue=None, authorize=None):
    prep = read_optional(install, PREPARATION)
    if prep is not None:
        if action == "--rollback":
            raise ValueError("There is no earlier release. Run --recover to finish enrollment.")
        if action not in ("--recover", "--status"):
            raise ValueError("Enrollment was interrupted. Run --recover before using this command.")
        prepared = validate_preparation(install, prep, digest, authorize=authorize)
        if action == "--status":
            print_preparation_status(install, prepared)
            return
        recover(install, prepared, rescue=rescue)
        label = "fixture enrollment" if prepared.admitted["profile"] == "test" else "first-install recovery"
        print(f"Finished {label} offline. Check --status before opening the clients.")
        return
    # Check the bootstrap records and sealed index even if its files are no
    # longer in use. Generation recovery checks the files it selects or returns.
    record, _ = validate_initial(install, digest, authorize=authorize, verify_payload=False)
    plan, current = install.plan(), install.current()
    views = validate_referenced_views(install, record, current, plan)
    if action == "--status":
        print_release("Selected", views.selected)
        print_floor(views.effective_floor)
        if record["discovery"] is None:
            print("Update authorization is not enabled.")
        elif record["discovery"]["profile"] == "production" and plan is None and views.current["confirm"] is None:
            print("To install a newer release, run install-release.sh --update.")
        if plan is not None:
            print_release("Pending", views.pending)
        print_recovery_advice(install, current, views.current, plan)
        print(f"Bin root: {install.bin}\nData root: {install.data}")
    elif action == "--previous-bin":
        install.previous()
    else:
        install.offline(action)
        if action == "--confirm":
            try:
                complete = prune(install, record)
            except OSError:
                complete = False
            # The selection is already confirmed. The next --confirm retries the cleanup.
            if not complete:
                print("Some older release files could not be deleted. Run --confirm again later to remove them.")


def rescue_main(script, digest, args):
    if len(args) != 1 or args[0] not in ACTIONS:
        raise ValueError("usage: recovery-v1.sh [--status | --recover | --confirm | --rollback | --previous-bin]")
    if script.name != RESCUE or script.parent.name != generations.STORE:
        raise ValueError("Run the recovery script from its original release store.")
    bin_dir = script.parents[1]
    # The record is only a hint until both actual roots are locked and checked.
    with generations.directory(script.parent) as fd:
        try:
            hint = generations.read_state(fd, PREPARATION).get("enrollment")
        except FileNotFoundError:
            hint = generations.read_state(fd, ENROLLMENT)
    try:
        data = hint["roots"]["data"]["path"]
    except (TypeError, KeyError):
        raise ValueError(BLOCKED) from None
    if not isinstance(data, str) or not Path(data).is_absolute() or str(ownership.absolute(data)) != data:
        raise ValueError(BLOCKED)
    data_dir = Path(data)
    with ownership.install_lock():
        ownership.require_owned_roots(bin_dir, data_dir)
        ownership.require_destinations("tarball", bin_dir, data_dir)
        with generations.Install(bin_dir, data_dir).open() as install:
            check_rescue(install, digest)
            offline(install, args[0], digest)