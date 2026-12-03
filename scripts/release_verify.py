#!/usr/bin/env python3
"""Authenticate a local release manifest and package with a trusted signer list."""

import argparse
import hashlib
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile

# Isolated Python omits the script directory from its import path.
if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from release_manifest import KINDS, MAX_BYTES, parse_manifest
from release_payload import CHUNK_BYTES, MAX_ARCHIVE_BYTES


SIGNER = "rex-ox-release"
NAMESPACE = "rex-ox-release-v1"
MAX_SIGNATURE_BYTES = 4096


def open_regular(path):
    stream = os.fdopen(os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW), "rb")
    if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
        stream.close()
        raise ValueError(f"{path.name} must be a regular file.")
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
    with tempfile.TemporaryDirectory(prefix="rex-ox-signature-", dir=os.environ.get("TMPDIR") or "/var/tmp") as tmp:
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


def asset_record(manifest, kind):
    for record in manifest["assets"]:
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="expected numeric X.Y.Z without a leading v")
    parser.add_argument("arch", choices=KINDS)
    parser.add_argument("kind", choices=("tar", "rpm"))
    parser.add_argument("manifest", type=Path)
    parser.add_argument("signature", type=Path)
    parser.add_argument("asset", type=Path)
    parser.add_argument("--allowed-signers", required=True, type=Path, help="independently trusted OpenSSH signer list")
    args = parser.parse_args()
    try:
        manifest = verify_manifest(args.manifest, args.signature, args.allowed_signers,
                                   version=args.version, arch=args.arch)
        with open_regular(args.asset) as asset:
            verify_asset(asset, args.asset.name, asset_record(manifest, args.kind))
    except (OSError, ValueError) as error:
        sys.exit(f"release_verify: {error}")
    print(f"Verified {args.asset.name}")


if __name__ == "__main__":
    main()
