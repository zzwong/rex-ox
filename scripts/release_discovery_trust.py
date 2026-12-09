"""Authenticate candidate release metadata with locally approved discovery trust."""

from base64 import b64decode
from dataclasses import dataclass
from datetime import date, datetime, timezone
from hashlib import sha256
import re

from release_manifest import COMMIT, KINDS, MAX_BYTES, SHA256, VERSION, parse_manifest
from release_verify import (BUNDLE_ERROR, GITHUB_ACTIONS_ISSUER, MAX_BUNDLE_BYTES, MAX_TRUSTED_ROOT_BYTES,
                            PRODUCTION_OWNER_ID, PRODUCTION_REPOSITORY, PRODUCTION_REPOSITORY_ID,
                            PRODUCTION_RUNNER_ENVIRONMENT, MissingPrerequisite, _check_cosign, _json_object,
                            _require_blob_proof, _verify_blob_signature, asset_record, pinned_cosign)


DISCOVERY_POLICY_ID = "sigstore-discovery-v1"
TAG_RULE = "refs/tags/v*"
POLICY_ERROR = "The update trust policy is invalid. Get a reviewed copy from the release maintainers."
NOT_APPROVED = "Release maintainers have not approved update checks for this install."
DETAILS_ERROR = "The signed release details do not match this package. Check the exact tag and architecture."
FULCIO_OID = "1.3.6.1.4.1.57264.1"


@dataclass(frozen=True)
class DiscoveryTrust:
    """Build input for update verification, never taken from a feed or runtime setting."""

    profile: str
    policy: bytes
    trusted_root: bytes
    approved_policy_sha256: str | None


# The distributed checker binds these inputs, not a path to a policy or root.
# Review the policy, root and digest together before enabling production discovery.
PRODUCTION_DISCOVERY_TRUST = DiscoveryTrust("production", b"", b"", None)


@dataclass(frozen=True)
class PolicyIdentity:
    policy_id: str
    profile: str
    policy_sha256: str


@dataclass(frozen=True)
class DiscoveredRelease:
    tag: str
    commit: str
    arch: str
    manifest_sha256: str
    asset_name: str
    tarball_sha256: str
    min_glibc: str
    policy: PolicyIdentity


def _matches(pattern, value):
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def _load_policy(trust):
    if trust.profile == "production":
        repository = "zzwong/rex-ox"
        # A caller cannot turn a replacement digest into production approval.
        if PRODUCTION_DISCOVERY_TRUST.approved_policy_sha256 is None or trust != PRODUCTION_DISCOVERY_TRUST:
            raise ValueError(NOT_APPROVED)
    elif trust.profile == "test":
        repository = "release-fixture/rex-ox"
    else:
        raise ValueError(POLICY_ERROR)
    if (not _bounded(trust.policy, MAX_BYTES) or not _bounded(trust.trusted_root, MAX_TRUSTED_ROOT_BYTES)
            or not _matches(SHA256, trust.approved_policy_sha256)
            or sha256(trust.policy).hexdigest() != trust.approved_policy_sha256):
        raise ValueError(POLICY_ERROR)

    policy = _json_object(trust.policy, POLICY_ERROR)
    if (policy.keys() != {"schema", "purpose", "profile", "expires", "repository", "issuer", "workflow", "ref_rule",
                          "trusted_root_sha256"}
            or type(policy["schema"]) is not int or policy["schema"] != 1 or policy["purpose"] != "discovery"
            or policy["profile"] != trust.profile or policy["repository"] != repository
            or policy["issuer"] != GITHUB_ACTIONS_ISSUER or policy["ref_rule"] != TAG_RULE
            or not _matches(r"\.github/workflows/[a-zA-Z0-9_-][a-zA-Z0-9_.-]*\.ya?ml", policy["workflow"])
            or policy["trusted_root_sha256"] != sha256(trust.trusted_root).hexdigest()
            or not _matches(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", policy["expires"])):
        raise ValueError(POLICY_ERROR)
    try:
        expires = date.fromisoformat(policy["expires"])
    except ValueError:
        raise ValueError(POLICY_ERROR) from None
    if datetime.now(timezone.utc).date() >= expires:
        raise ValueError("The update trust policy has expired. Get a newer reviewed copy from the release maintainers.")
    return policy


def discovery_policy_identity(trust):
    """Check the approved binding and return the identity to match against enrollment."""
    _load_policy(trust)
    return PolicyIdentity(DISCOVERY_POLICY_ID, trust.profile, trust.approved_policy_sha256)


def _bounded(data, limit):
    return type(data) is bytes and 0 < len(data) <= limit


def _blob_leaf(proof):
    material = _require_blob_proof(proof)["verificationMaterial"]
    try:
        cert = material["certificate"]
        entry, = material["tlogEntries"]
        inclusion = entry["inclusionProof"]
        # Use the v1 log time only, and one unambiguous JSON spelling for the
        # leaf, inclusion proof and signed entry timestamp passed to Cosign.
        if (material.keys() != {"certificate", "tlogEntries"} or cert.keys() != {"rawBytes"}
                or entry.keys() != {"logIndex", "logId", "kindVersion", "integratedTime", "canonicalizedBody",
                                    "inclusionPromise", "inclusionProof"}
                or inclusion.keys() - {"hashes"} != {"logIndex", "rootHash", "treeSize", "checkpoint"}
                or inclusion["checkpoint"].keys() != {"envelope"}
                or entry["inclusionPromise"].keys() != {"signedEntryTimestamp"}):
            raise ValueError
        return b64decode(cert["rawBytes"], validate=True)
    except (AttributeError, KeyError, TypeError, ValueError):
        raise ValueError(BUNDLE_ERROR) from None


def _der_utf8(text):
    # Fulcio encodes modern claim values as complete DER UTF8Strings.
    data = text.encode("utf-8")
    size = len(data)
    if size < 128:
        return bytes((0x0c, size)) + data
    width = (size.bit_length() + 7) // 8
    return bytes((0x0c, 0x80 | width)) + size.to_bytes(width, "big") + data


def _x509_reader():
    try:
        # The system package is optional at runtime and is not a dependency here.
        from cryptography import x509  # ty: ignore[import-not-found]
    except ImportError:
        raise MissingPrerequisite("cryptography_unavailable", "Release verification needs the system Python "
                                  "cryptography package. Install it and try again.") from None
    return x509


def require_discovery_prerequisites(*, search_path=None):
    """Check local dependencies without running Cosign or writing a snapshot."""
    _check_cosign(search_path=search_path)
    _x509_reader()


def _verified_source_commit(leaf, repository, ref):
    # Read exact Fulcio claims; callers must also authenticate the leaf with Cosign.
    x509 = _x509_reader()
    try:
        cert = x509.load_der_x509_certificate(leaf)
        claims = {ext.oid.dotted_string: ext.value.value for ext in cert.extensions
                  if isinstance(ext.value, x509.UnrecognizedExtension)}
        for modern, legacy, expected, raw in (
            (8, 1, GITHUB_ACTIONS_ISSUER, GITHUB_ACTIONS_ISSUER),
            (12, 5, f"https://github.com/{repository}", repository),
            (14, 6, ref, ref),
        ):
            raw = raw.encode("ascii")
            if (claims.get(f"{FULCIO_OID}.{modern}") != _der_utf8(expected)
                    or claims.get(f"{FULCIO_OID}.{legacy}", raw) != raw):
                raise ValueError
        if repository == PRODUCTION_REPOSITORY:
            for oid, expected in ((15, PRODUCTION_REPOSITORY_ID), (17, PRODUCTION_OWNER_ID),
                                  (11, PRODUCTION_RUNNER_ENVIRONMENT)):
                if claims.get(f"{FULCIO_OID}.{oid}") != _der_utf8(expected):
                    raise ValueError
        # This is the source repository digest, not the build signer or
        # workflow definition digest. The legacy SHA is optional raw ASCII.
        source = claims[f"{FULCIO_OID}.13"]
        if not re.fullmatch(rb"\x0c\x28" + COMMIT.encode("ascii"), source):
            raise ValueError
        commit = source[2:]
        if claims.get(f"{FULCIO_OID}.3", commit) != commit:
            raise ValueError
    except (ValueError, KeyError, x509.DuplicateExtension, x509.InvalidVersion, x509.UnsupportedGeneralNameType):
        raise ValueError(BUNDLE_ERROR) from None
    return commit.decode("ascii")


def verify_discovered_release(tag, arch, manifest, bundle, *, trust, search_path=None, scratch_parent=None):
    """Verify immutable metadata bytes; never fetch, stage or run a package.

    The enrolled checker supplies its built-in trust and compares the result
    with the effective install floor. Bootstrap and rollback do not call this.
    """
    policy = _load_policy(trust)
    if (not isinstance(tag, str) or len(tag) > MAX_BYTES or not _matches(rf"v{VERSION}", tag)
            or not isinstance(arch, str) or arch not in KINDS):
        raise ValueError("Choose an exact numeric release tag and a supported Linux architecture.")
    if not _bounded(manifest, MAX_BYTES) or not _bounded(bundle, MAX_BUNDLE_BYTES):
        raise ValueError(BUNDLE_ERROR)
    leaf = _blob_leaf(bundle)
    repo = policy["repository"]
    ref = f"refs/tags/{tag}"
    identity = f"https://github.com/{repo}/{policy['workflow']}@{ref}"
    with pinned_cosign(search_path=search_path, scratch_parent=scratch_parent) as cosign:
        _verify_blob_signature(manifest, bundle, trust.trusted_root, cosign,
                               issuer=policy["issuer"], identities=(identity,), scratch_parent=scratch_parent)
    commit = _verified_source_commit(leaf, repo, ref)
    try:
        signed = parse_manifest(manifest, version=tag[1:], arch=arch, commit=commit)
    except ValueError:
        raise ValueError(DETAILS_ERROR) from None
    tarball = asset_record(signed, "tar")
    return DiscoveredRelease(tag, commit, arch, sha256(manifest).hexdigest(), tarball["name"],
                             tarball["sha256"], tarball["min_glibc"],
                             PolicyIdentity(DISCOVERY_POLICY_ID, trust.profile, trust.approved_policy_sha256))
