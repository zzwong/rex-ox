#!/usr/bin/env python3
"""Fixture exact-tag enrollment and offline first-install recovery."""

from hashlib import sha256
import os
from pathlib import Path
import re
from typing import NamedTuple

import release_generations as generations
import release_ownership as ownership
import release_payload as payload


ENROLLMENT, PREPARATION, RESCUE = generations.ENROLLMENT_RESERVED
ABI = 1
MAX_RESCUE = 512 * 1024
BOOTSTRAP = "sigstore-exact-tag-v1"
BLOCKED = ("The enrollment evidence does not match. Leave the files in place and use the original "
           "trusted installer with the original roots, or choose empty roots.")
MISSING = ("There is no validated enrollment preparation at these paths. Nothing was adopted. "
           "Leave these files in place and choose empty install roots.")
RESCUE_MISMATCH = ("The enrollment evidence does not match: the recovery script is missing or damaged. "
                   "Leave the files in place and restore a matching backup of both install roots, or choose empty roots.")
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


def publish(install, name, data, mode):
    fd = install.fd
    tmp = ".enroll-" + generations.identifier()
    with os.fdopen(os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=fd), "wb") as stream:
        try:
            stream.write(data)
            stream.flush()
            os.fchmod(stream.fileno(), mode)
            os.fsync(stream.fileno())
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


def admission(install, key, origin, policy_digest):
    with generations.directory(install.store / f"object-{key}") as fd:
        files_digest = generations.file_digest(fd, ".files.json", 0o400)
    return {"schema": 1, "profile": "test", "policy_sha256": policy_digest,
            "object": key, "files_sha256": files_digest, **origin._asdict()}


def floor_binding(admitted):
    release = {"arch": admitted["arch"], "version": admitted["tag"][1:], "archive_sha256": admitted["tarball_sha256"]}
    return (f"floor-{record_digest(release)}.json",
            {"schema": 1, **release, "admission": admitted["object"], "admission_sha256": record_digest(admitted)})


def enrollment(install, admitted, recovery_digest):
    initial = {key: admitted[key] for key in (*Origin._fields, "object")}
    return {"schema": 1, "kind": "tarball", "roots": root_identity(install),
            "bootstrap": {"id": BOOTSTRAP, "sha256": admitted["policy_sha256"]},
            "discovery": None, "initial": {**initial, "admission_sha256": record_digest(admitted)},
            "recovery": {"name": RESCUE, "abi": ABI, "sha256": recovery_digest}}


def validate_origin(install, admitted):
    if (not isinstance(admitted, dict) or admitted.keys() != {
            "schema", "profile", "policy_sha256", "object", "files_sha256", *Origin._fields}
            or type(admitted["schema"]) is not int or admitted["schema"] != 1 or admitted["profile"] != "test"
            or not generations.valid_id(admitted["object"])
            or not matches(rf"v{ownership.VERSION.pattern}", admitted["tag"])
            or not matches(r"[0-9a-f]{40}", admitted["commit"])
            or any(not matches(ownership.SHA256, admitted[name])
                   for name in ("policy_sha256", "manifest_sha256", "tarball_sha256", "files_sha256"))):
        raise ValueError(BLOCKED)
    key = admitted["object"]
    obj = install.object(key, verify=True)
    if (obj["files"].keys() != set(payload.FILES) or obj["arch"] != admitted["arch"]
            or obj["version"] != admitted["tag"][1:] or obj["digest"] != admitted["tarball_sha256"]
            or not admitted["commit"].startswith(obj["commit"])
            or not generations.same_record(admitted, admission(
                install, key, Origin(*(admitted[field] for field in Origin._fields)), admitted["policy_sha256"]))):
        raise ValueError(BLOCKED)


def validate_record(install, record, admitted, recovery_digest):
    validate_origin(install, admitted)
    if not generations.same_record(record, enrollment(install, admitted, recovery_digest)):
        raise ValueError(BLOCKED)


def validate_view(install, target, admitted):
    view = install.view(target)
    if (view["object"] != admitted["object"] or view["arch"] != admitted["arch"]
            or view["floor"] != {"version": admitted["tag"][1:], "digest": admitted["tarball_sha256"]}
            or view["undo"] is not None or view["confirm"] is not None or install.pointer(generations.CANCELLED) is not None):
        raise ValueError(BLOCKED)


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


def validate_complete(install, digest, *, authorize=None):
    if read_optional(install, PREPARATION) is not None or install.plan() is not None:
        raise ValueError("Enrollment was interrupted. Run --recover with the original trusted installer.")
    record = read_optional(install, ENROLLMENT)
    if record is None:
        raise ValueError(MISSING)
    initial = record.get("initial")
    if not isinstance(initial, dict) or not generations.valid_id(initial.get("object")):
        raise ValueError(BLOCKED)
    admitted = read_optional(install, admission_name(initial["object"]))
    validate_record(install, record, admitted, digest)
    if authorize is not None:
        authorize(admitted)
    check_rescue(install, digest)
    check_record(install, *floor_binding(admitted))
    validate_view(install, install.current(), admitted)
    install.verify_links()
    return record


def prepare(install, key, origin, policy_digest, rescue):
    admitted = admission(install, key, origin, policy_digest)
    floor = {"version": origin.tag[1:], "digest": origin.tarball_sha256}
    target = install.reserve_update(key, floor, origin.arch, None)
    # The view and sealed object must survive independently of the preparation.
    os.fsync(install.fd)
    publish_record(install, PREPARATION, {"schema": 1, "target": target, "admission": admitted,
                                         "enrollment": enrollment(install, admitted, sha256(rescue).hexdigest())})


def recover(install, prep, digest, *, rescue=None, authorize=None):
    if (prep.keys() != {"schema", "target", "admission", "enrollment"}
            or type(prep["schema"]) is not int or prep["schema"] != 1 or not generations.valid_id(prep["target"])):
        raise ValueError(BLOCKED)
    target, admitted, record = (prep[name] for name in ("target", "admission", "enrollment"))
    validate_record(install, record, admitted, digest)
    if authorize is not None:
        authorize(admitted)
    validate_view(install, target, admitted)
    plan, current = install.plan(), install.current()
    if (current not in (None, target) or (plan is not None and not generations.same_record(plan, {
            "target": target, "base": None, "bootstrap": None, "old": None, "install": install.marker}))):
        raise ValueError(BLOCKED)
    published = check_record(install, ENROLLMENT, record, missing=True)
    if published and (plan is not None or current is None):
        raise ValueError(BLOCKED)
    if current is None and install.pointer(f"ready-{target}") != target:
        raise ValueError(BLOCKED)

    # Once the journal or selector exists, absent evidence is damage, not unfinished preparation.
    missing = current is None and plan is None
    has_rescue = check_rescue(install, digest, missing=missing)
    name = admission_name(admitted["object"])
    has_admission = check_record(install, name, admitted, missing=missing)
    floor_name, floor = floor_binding(admitted)
    has_floor = check_record(install, floor_name, floor, missing=missing)
    if missing:
        if (ownership.occupied_path(install.bin, install.data) is not None
                or any(os.path.lexists(path) for path in ownership.receipt_paths(install.bin, install.data))):
            raise ValueError(BLOCKED)
        if not has_rescue:
            if rescue is None or sha256(rescue).hexdigest() != digest:
                raise ValueError(BLOCKED)
            publish(install, RESCUE, rescue, 0o500)
        if not has_admission:
            publish_record(install, name, admitted)
        if not has_floor:
            publish_record(install, floor_name, floor)
        # An earlier attempt may have stopped just after a rename, before its fsync.
        os.fsync(install.fd)
        install.journal(target, base=None, exclusive=True)
    install.recover(exclusive=True)
    install.verify_links()
    os.fsync(install.fd)
    if not published:
        publish_record(install, ENROLLMENT, record)
    # Flush a preexisting final record before removing the ineligibility marker.
    os.fsync(install.fd)
    os.unlink(PREPARATION, dir_fd=install.fd)
    os.fsync(install.fd)


def offline(install, action, digest, *, rescue=None, authorize=None):
    prep = read_optional(install, PREPARATION)
    if prep is not None:
        if action == "--status":
            print("Enrollment was interrupted. Run --recover with the original trusted installer.")
            return
        if action == "--rollback":
            raise ValueError("This is a first install. There is no earlier release. Run --recover to finish it.")
        if action != "--recover":
            raise ValueError("Enrollment was interrupted. Run --recover before using this command.")
        recover(install, prep, digest, rescue=rescue, authorize=authorize)
        print("Finished fixture enrollment offline. Check --status before opening the clients.")
        return
    record = validate_complete(install, digest, authorize=authorize)
    if action == "--status":
        print(f"Fixture enrollment: {record['initial']['tag']}. Update authorization is not enabled.")
        print(f"Bin root: {install.bin}\nData root: {install.data}")
    elif action == "--previous-bin":
        install.previous()
    else:
        install.offline(action)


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