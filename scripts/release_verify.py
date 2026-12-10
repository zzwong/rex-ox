#!/usr/bin/env python3
"""Verify a local release manifest and package with a release or test policy."""

import argparse
from contextlib import contextmanager
from datetime import date, datetime, timezone
import errno
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import subprocess
import sys
import tempfile

# Isolated Python omits the script directory from its import path.
if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from release_manifest import COMMIT, DEB_ARCH, KINDS, MAX_BYTES, SHA256, VERSION, parse_deb_manifest, parse_manifest
from release_payload import CHUNK_BYTES, MAX_ARCHIVE_BYTES


SIGNER = "rex-ox-release"
NAMESPACE = "rex-ox-release-v1"
MAX_SIGNATURE_BYTES = 4096
MAX_BUNDLE_BYTES = 128 * 1024
MAX_TRUSTED_ROOT_BYTES = 256 * 1024
MAX_COSIGN_BYTES = 256 * 1024 * 1024
BUNDLE_TYPE = "application/vnd.dev.sigstore.bundle.v0.3+json"
GITHUB_ACTIONS_ISSUER = "https://token.actions.githubusercontent.com"
PRODUCTION_TAG = r"v(?:0|[1-9][0-9]{0,9})(?:\.(?:0|[1-9][0-9]{0,9})){2}"
PRODUCTION_REPOSITORY = "zzwong/rex-ox"
PRODUCTION_REPOSITORY_ID = "1486766547"
PRODUCTION_OWNER_ID = "6979793"
PRODUCTION_RUNNER_ENVIRONMENT = "github-hosted"
PRODUCTION_WORKFLOW = ".github/workflows/release-linux.yml"
PRODUCTION_EXPIRES = "2027-06-01"
PRODUCTION_ROOT_SHA256 = "6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66"
COSIGN_VERSION = "3.1.6"
COSIGN_SHA256 = {
    "x86_64": "318a99ade4156a0c4113aa983b46c0a0830fa7896a096c63121ee47b610a94c6",
    "aarch64": "bbb2ebc765f483cf9fac42da8763dddc2b55b350ee12ea0c44a520a6d6d52334",
}
POLICY_ERROR = "The release verification policy is invalid."
BUNDLE_ERROR = "The release proof could not be verified. Get the manifest and its proof for the exact release."
# A private child of the system's sticky directory cannot be renamed by
# another user. TMPDIR can put the same child under a writable ancestor.
SNAPSHOT_BASE = "/var/tmp"


def open_regular(path, *, protected=False):
    try:
        stream = os.fdopen(os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW), "rb")
    except OSError as error:
        if protected and error.errno == errno.ELOOP:
            raise ValueError(f"Unsafe download file: {path.name}. Use a regular file, not a symlink.") from None
        raise
    try:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode):
            raise ValueError(f"{path.name} must be a regular file.")
        if protected and (info.st_uid not in (0, os.geteuid()) or info.st_mode & 0o022):
            raise ValueError(f"Unsafe download file: {path.name}. Use a file owned by you or root without group or world write permission.")
    except BaseException:
        stream.close()
        raise
    return stream


def _read_bounded(path, limit, label, *, protected=False):
    with open_regular(path, protected=protected) as stream:
        data = stream.read(limit + 1)
    if not 0 < len(data) <= limit:
        raise ValueError(f"The release {label} is empty or exceeds its size limit.")
    return data


def _trusted_snapshot_dir(path, *, private_leaf=False):
    return _trusted_directory(Path(path), "--snapshot-dir", "Unsafe signature snapshot directory", private_leaf=private_leaf)


def trusted_downloads_dir(path):
    return _trusted_directory(Path(path), "DIRECTORY", "Unsafe download directory", private_leaf=True)


def _trusted_directory(path, label, unsafe, *, private_leaf):
    if path.anchor != "/" or ".." in path.parts:
        raise ValueError(f"{label} must be an absolute directory without '..'.")
    # Check parents first so another user cannot replace a checked component.
    for directory in (*reversed(path.parents), path):
        info = directory.lstat()
        shared = bool(info.st_mode & (stat.S_IWGRP | stat.S_IWOTH))
        # The filesystem root is the anchor. In a Nix sandbox its owner
        # can be unmapped, but the root is not group- or world-writable.
        leaf = private_leaf and directory == path
        trusted_owner = info.st_uid in (0, os.geteuid()) or (not leaf and directory == Path("/") and not shared)
        if not stat.S_ISDIR(info.st_mode) or not trusted_owner or (shared and (leaf or not info.st_mode & stat.S_ISVTX)):
            raise ValueError(f"{unsafe}: {directory}.")
    return path


def verify_manifest(manifest, signature, allowed_signers, *, version, arch, snapshot_dir=None):
    """Verify the exact manifest bytes, then check the requested release and target."""
    ssh_keygen = shutil.which("ssh-keygen")
    if ssh_keygen is None:
        raise ValueError("Release verification needs OpenSSH ssh-keygen with SSH signature support.")
    data = _read_bounded(manifest, MAX_BYTES, "manifest")
    signed = _read_bounded(signature, MAX_SIGNATURE_BYTES, "signature")

    # Give OpenSSH the same bounded signature bytes even for mutable local inputs.
    base = SNAPSHOT_BASE if snapshot_dir is None else _trusted_snapshot_dir(snapshot_dir)
    with tempfile.TemporaryDirectory(prefix="rex-ox-signature-", dir=base) as tmp:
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


def read_sigstore_trust(policy, root):
    return (_read_bounded(policy, MAX_BYTES, "trust policy"),
            _read_bounded(root, MAX_TRUSTED_ROOT_BYTES, "trusted roots"))


def production_policy(tag, commit) -> bytes:
    policy = {"schema": 1, "profile": "production", "expires": PRODUCTION_EXPIRES,
              "repository": PRODUCTION_REPOSITORY, "workflows": [PRODUCTION_WORKFLOW], "tags": {tag: commit},
              "trusted_root_sha256": PRODUCTION_ROOT_SHA256}
    return (json.dumps(policy, indent=2, sort_keys=True) + "\n").encode("ascii")


def sigstore_policy(policy_bytes, root_bytes):
    policy = _json_object(policy_bytes, POLICY_ERROR)
    if (policy.keys() != {"schema", "profile", "expires", "repository", "workflows", "tags", "trusted_root_sha256"}
            or type(policy["schema"]) is not int or policy["schema"] != 1):
        raise ValueError(POLICY_ERROR)
    if policy["profile"] == "production":
        if (policy["repository"] != PRODUCTION_REPOSITORY
                or policy["workflows"] != [PRODUCTION_WORKFLOW]
                or not isinstance(policy["tags"], dict) or len(policy["tags"]) != 1 or "v1.0.0" in policy["tags"]
                or not re.fullmatch(PRODUCTION_TAG, next(iter(policy["tags"])))
                or policy["trusted_root_sha256"] != PRODUCTION_ROOT_SHA256):
            raise ValueError(POLICY_ERROR)
        tag, commit = next(iter(policy["tags"].items()))
        if policy_bytes != production_policy(tag, commit):
            raise ValueError(POLICY_ERROR)
    elif policy["profile"] != "test" or policy["repository"] != "release-fixture/rex-ox":
        raise ValueError(POLICY_ERROR)

    def matches(pattern, value):
        return isinstance(value, str) and re.fullmatch(pattern, value) is not None

    if (not isinstance(policy["workflows"], list) or not 1 <= len(policy["workflows"]) <= 4
            or not all(matches(r"\.github/workflows/[a-zA-Z0-9_-][a-zA-Z0-9_.-]*\.ya?ml", name)
                       for name in policy["workflows"])
            or not isinstance(policy["tags"], dict) or not policy["tags"]
            or not all(matches(rf"v{VERSION}", tag) and matches(COMMIT, sha) for tag, sha in policy["tags"].items())
            or not matches(SHA256, policy["trusted_root_sha256"])
            or hashlib.sha256(root_bytes).hexdigest() != policy["trusted_root_sha256"]
            or not matches(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", policy["expires"])):
        raise ValueError(POLICY_ERROR)
    try:
        expires = date.fromisoformat(policy["expires"])
    except ValueError:
        raise ValueError(POLICY_ERROR) from None
    check_expiry(expires)
    return policy


def check_expiry(expires):
    if datetime.now(timezone.utc).date() >= expires:
        raise ValueError(f"Release verification expired on {expires.isoformat()} UTC. Use the installer from a newer release.")


class MissingPrerequisite(ValueError):
    """A local verifier input the user has to install. The reason is stable for status reports."""

    def __init__(self, reason, message):
        super().__init__(message)
        self.reason = reason


def _check_cosign(copy=None, *, search_path=None):
    path = shutil.which("cosign", path=search_path)
    message = (f"Rex Ox needs Cosign {COSIGN_VERSION} to check releases. Install the official Linux download of Cosign "
               "and make sure it's on your PATH before trying again.")
    expected = COSIGN_SHA256.get(platform.machine())
    if path is None or expected is None:
        raise MissingPrerequisite("cosign_unavailable", message)
    digest = hashlib.sha256()
    try:
        with open_regular(Path(path).resolve()) as source:
            remaining = MAX_COSIGN_BYTES
            while chunk := source.read(min(CHUNK_BYTES, remaining + 1)):
                remaining -= len(chunk)
                if remaining < 0:
                    raise ValueError(message)
                digest.update(chunk)
                if copy is not None:
                    copy.write(chunk)
    except OSError as error:
        # The private copy can fill the disk. That is not a missing verifier.
        if copy is not None and error.errno in (errno.ENOSPC, errno.EDQUOT):
            raise
        raise MissingPrerequisite("cosign_unavailable", message) from None
    except (ValueError, RuntimeError):
        raise MissingPrerequisite("cosign_unavailable", message) from None
    if digest.hexdigest() != expected:
        raise MissingPrerequisite("cosign_unavailable", message)


@contextmanager
def pinned_cosign(*, search_path=None, scratch_parent=None):
    # Hash the same bytes copied to the private executable; do not run the
    # PATH entry, which could change before the proof check.
    with tempfile.TemporaryDirectory(prefix="rex-ox-cosign-", dir=scratch_parent or SNAPSHOT_BASE) as tmp:
        snapshot = Path(tmp) / "cosign"
        with snapshot.open("xb") as output:
            _check_cosign(output, search_path=search_path)
        snapshot.chmod(0o500)
        yield snapshot


def pinned_commit(policy, tag):
    if tag not in policy["tags"]:
        raise ValueError("Choose an exact release tag listed in the verification policy.")
    return policy["tags"][tag]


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


def _verify_blob_signature(data, proof, trusted_root, cosign, *, issuer, identities, certificate_options=(),
                           scratch_parent=None, on_failure=None):
    """Use only the bounded, validated snapshots and the reviewed executable."""
    with tempfile.TemporaryDirectory(prefix="rex-ox-proof-", dir=scratch_parent or SNAPSHOT_BASE) as tmp:
        scratch = Path(tmp)
        metadata, checked_proof, root = (scratch / name for name in ("manifest.json", "proof.json", "root.json"))
        metadata.write_bytes(data)
        checked_proof.write_bytes(proof)
        root.write_bytes(trusted_root)
        # The pinned Cosign's bundle path uses only the explicit local root.
        # Do not inherit its environment overrides or the user's cached trust.
        env = {"LC_ALL": "C", **dict.fromkeys(("HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME", "TMPDIR"), str(scratch))}
        for identity in identities:
            try:
                result = subprocess.run(
                    [cosign, "verify-blob", "--new-bundle-format=true", "--trusted-root", root, "--bundle", checked_proof,
                     "--certificate-oidc-issuer", issuer, "--certificate-identity", identity,
                     *certificate_options, "--", metadata],
                    cwd=scratch, stdin=subprocess.DEVNULL, capture_output=True, timeout=30, env=env,
                )
            except (OSError, subprocess.TimeoutExpired):
                raise ValueError("Cosign could not run. Check the reviewed verifier and try again.") from None
            if result.returncode == 0:
                return
            if on_failure is not None:
                on_failure(result.stderr)
    raise ValueError(BUNDLE_ERROR)


def github_workflow_options(repository, ref, commit):
    return ("--certificate-github-workflow-repository", repository, "--certificate-github-workflow-ref", ref,
            "--certificate-github-workflow-sha", commit)


def production_commit(proof, tag):
    from release_discovery_trust import _blob_leaf, _verified_source_commit

    # Read claims only after Cosign has authenticated the proof for the exact tag identity.
    return _verified_source_commit(_blob_leaf(proof), PRODUCTION_REPOSITORY, f"refs/tags/{tag}")


def verify_sigstore_manifest(manifest, bundle, policy, trusted_root, cosign, *, version, arch, kind="tar"):
    """Use validated local trust and policy to verify exact bytes before parsing."""
    return verify_sigstore_bytes(_read_bounded(manifest, MAX_BYTES, "manifest"),
                                 _read_bounded(bundle, MAX_BUNDLE_BYTES, "proof"), policy, trusted_root, cosign,
                                 version=version, arch=arch, kind=kind)


def verify_sigstore_bytes(data, proof, policy, trusted_root, cosign, *, version, arch, kind="tar", scratch_parent=None):
    """Verify bounded snapshots. Without a policy, use the production identity for the exact tag."""
    if kind == "deb" and arch not in DEB_ARCH:
        raise ValueError("Choose x86_64 or aarch64 for Debian package verification.")
    if not 0 < len(data) <= MAX_BYTES or not 0 < len(proof) <= MAX_BUNDLE_BYTES:
        raise ValueError(BUNDLE_ERROR)
    tag = f"v{version}"
    production = policy is None or policy["profile"] == "production"
    ref = f"refs/tags/{tag}"
    if policy is None:
        if (not re.fullmatch(PRODUCTION_TAG, tag) or tag == "v1.0.0"
                or hashlib.sha256(trusted_root).hexdigest() != PRODUCTION_ROOT_SHA256):
            raise ValueError(POLICY_ERROR)
        check_expiry(date.fromisoformat(PRODUCTION_EXPIRES))
        commit, repo, workflows = None, PRODUCTION_REPOSITORY, (PRODUCTION_WORKFLOW,)
        # Source repository and ref claims are checked on the authenticated leaf below.
        options = ()
    else:
        commit, repo, workflows = pinned_commit(policy, tag), policy["repository"], policy["workflows"]
        options = github_workflow_options(repo, ref, commit)
    _require_blob_proof(proof)
    _verify_blob_signature(
        data, proof, trusted_root, cosign, issuer=GITHUB_ACTIONS_ISSUER,
        identities=(f"https://github.com/{repo}/{workflow}@{ref}" for workflow in workflows),
        certificate_options=options, scratch_parent=scratch_parent,
    )
    if production:
        authenticated = production_commit(proof, tag)
        if commit is not None and authenticated != commit:
            raise ValueError(BUNDLE_ERROR)
        commit = authenticated
    try:
        if kind == "deb":
            return parse_deb_manifest(data, version=version, arch=DEB_ARCH[arch], commit=commit)
        return parse_manifest(data, version=version, arch=arch, commit=commit)
    except ValueError:
        raise ValueError("The signed release details do not match this package. "
                         "Choose the manifest for the exact tag and architecture.") from None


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


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="expected numeric X.Y.Z without a leading v")
    parser.add_argument("arch", choices=KINDS)
    parser.add_argument("kind", choices=("tar", "rpm", "deb"))
    parser.add_argument("manifest", type=Path)
    parser.add_argument("signature", metavar="PROOF", type=Path, help="Sigstore bundle or OpenSSH detached signature")
    parser.add_argument("asset", type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--allowed-signers", type=Path, help="OpenSSH signer list for a release fixture")
    mode.add_argument("--sigstore-policy", type=Path, help="local Sigstore verification policy")
    parser.add_argument("--trusted-root", type=Path, help="local Sigstore trusted root pinned by the policy")
    parser.add_argument("--snapshot-dir", metavar="DIR", type=Path,
                        help="trusted absolute path to a directory with no symlinks for OpenSSH signature snapshots "
                             "(default: /var/tmp)")
    args = parser.parse_args()
    if bool(args.sigstore_policy) != bool(args.trusted_root):
        parser.error("Supply --sigstore-policy and --trusted-root together.")
    if args.snapshot_dir is not None and not args.allowed_signers:
        parser.error("--snapshot-dir requires --allowed-signers.")
    if args.kind == "deb" and not args.sigstore_policy:
        parser.error("To verify a Debian package, supply --sigstore-policy and --trusted-root.")
    try:
        if args.sigstore_policy:
            policy, root = read_sigstore_trust(args.sigstore_policy, args.trusted_root)
            policy = sigstore_policy(policy, root)
            with pinned_cosign() as cosign:
                manifest = verify_sigstore_manifest(args.manifest, args.signature, policy, root, cosign,
                                                    version=args.version, arch=args.arch, kind=args.kind)
        else:
            manifest = verify_manifest(args.manifest, args.signature, args.allowed_signers,
                                       version=args.version, arch=args.arch, snapshot_dir=args.snapshot_dir)
        with open_regular(args.asset) as asset:
            verify_asset(asset, args.asset.name, asset_record(manifest, args.kind))
    except (OSError, ValueError) as error:
        sys.exit(f"release_verify: {error}")
    print(f"Verified {args.asset.name}")


if __name__ == "__main__":
    main()
