"""Read and check release inputs for packaging and signing."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import tempfile

from release_manifest import MAX_BYTES, parse_manifest
from release_payload import CHUNK_BYTES, MAX_ARCHIVE_BYTES


SIGNER = "rex-ox-release"
NAMESPACE = "rex-ox-release-v1"
MAX_SIGNATURE_BYTES = 4096
MAX_BUNDLE_BYTES = 128 * 1024
MAX_TRUSTED_ROOT_BYTES = 256 * 1024
BUNDLE_TYPE = "application/vnd.dev.sigstore.bundle.v0.3+json"
BUNDLE_ERROR = "The release proof could not be verified. Get the manifest and its proof for the exact release."
# A private child of the system's sticky directory cannot be renamed by
# another user. TMPDIR can put the same child under a writable ancestor.
SNAPSHOT_BASE = "/var/tmp"


def open_regular(path):
    stream = os.fdopen(os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW), "rb")
    try:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError(f"{path.name} must be a regular file.")
    except BaseException:
        stream.close()
        raise
    return stream


def _read_bounded(path, limit, label):
    with open_regular(path) as stream:
        data = stream.read(limit + 1)
    if not 0 < len(data) <= limit:
        raise ValueError(f"The release {label} is empty or exceeds its size limit.")
    return data


def verify_manifest(manifest, signature, allowed_signers, *, version, arch):
    """Verify the exact manifest bytes, then check the requested release and target."""
    ssh_keygen = shutil.which("ssh-keygen")
    if ssh_keygen is None:
        raise ValueError("Release verification needs OpenSSH ssh-keygen with SSH signature support.")
    data = _read_bounded(manifest, MAX_BYTES, "manifest")
    signed = _read_bounded(signature, MAX_SIGNATURE_BYTES, "signature")

    # Give OpenSSH the same bounded signature bytes even for mutable local inputs.
    with tempfile.TemporaryDirectory(prefix="rex-ox-signature-", dir=SNAPSHOT_BASE) as tmp:
        checked_signature = Path(tmp) / "manifest.sig"
        checked_signature.write_bytes(signed)
        result = subprocess.run(
            [ssh_keygen, "-Y", "verify", "-f", allowed_signers, "-I", SIGNER,
             "-n", NAMESPACE, "-s", checked_signature],
            input=data, capture_output=True, env={"LC_ALL": "C"},
        )
    if result.returncode:
        raise ValueError("The release manifest signature did not verify with the trusted signers.")
    return parse_manifest(data, version=version, arch=arch)


def _json_object(data, message):
    def unique(pairs):
        result = dict(pairs)
        if len(result) != len(pairs):
            raise ValueError(message)
        return result

    try:
        value = json.loads(data.decode("utf-8"), object_pairs_hook=unique)
    except (UnicodeError, json.JSONDecodeError, RecursionError):
        raise ValueError(message) from None
    if not isinstance(value, dict):
        raise ValueError(message)
    return value


def _require_blob_proof(data):
    bundle = _json_object(data, BUNDLE_ERROR)
    try:
        material = bundle["verificationMaterial"]
        entry, = material["tlogEntries"]
        proof = entry["inclusionProof"]
        valid = (
            bundle.keys() == {"mediaType", "verificationMaterial", "messageSignature"}
            and bundle["mediaType"] == BUNDLE_TYPE
            and {"certificate", "tlogEntries"} <= material.keys()
            and material.keys() <= {"certificate", "tlogEntries", "timestampVerificationData"}
            and entry["kindVersion"] == {"kind": "hashedrekord", "version": "0.0.1"}
            and bool(proof["checkpoint"]["envelope"])
            and bool(entry["inclusionPromise"]["signedEntryTimestamp"])
        )
    except (AttributeError, KeyError, TypeError, ValueError):
        valid = False
    # Cosign can verify some bundles with only a signed timestamp. Require the
    # inclusion proof as well; Cosign validates both against the pinned log.
    if not valid:
        raise ValueError(BUNDLE_ERROR)
    return bundle


def asset_record(manifest, kind):
    records = (manifest["asset"],) if manifest.get("purpose") == "debian-package" else manifest["assets"]
    for record in records:
        if record["kind"] == kind:
            return record
    raise ValueError(f"The signed manifest has no {kind} package for {manifest['arch']}.")


def verify_asset(stream, name, record):
    """Check an open package against a verified record and rewind on success.

    Callers that stage the verified stream must keep it under exclusive control.
    """
    if name != record["name"]:
        raise ValueError("The local asset name does not match the signed package record.")
    metadata = os.fstat(stream.fileno())
    remaining = metadata.st_size
    if not stat.S_ISREG(metadata.st_mode) or not 0 < remaining <= MAX_ARCHIVE_BYTES:
        raise ValueError("Choose a regular release asset within the compressed size limit.")

    stream.seek(0)
    digest = hashlib.sha256()
    while remaining:
        chunk = stream.read(min(CHUNK_BYTES, remaining))
        if not chunk:
            break
        digest.update(chunk)
        remaining -= len(chunk)
    if remaining or stream.read(1) or digest.hexdigest() != record["sha256"]:
        raise ValueError("The release asset digest does not match the signed manifest.")
    stream.seek(0)
