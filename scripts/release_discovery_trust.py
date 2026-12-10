"""Authenticate candidate release metadata with locally approved discovery trust."""

from base64 import b64decode
from dataclasses import dataclass
from datetime import date, datetime, timezone
from hashlib import sha256
import os
import re

from release_manifest import COMMIT, KINDS, MAX_BYTES, SHA256, VERSION, parse_manifest
from release_verify import (BUNDLE_ERROR, GITHUB_ACTIONS_ISSUER, MAX_BUNDLE_BYTES, MAX_TRUSTED_ROOT_BYTES,
                            PRODUCTION_OWNER_ID, PRODUCTION_REPOSITORY, PRODUCTION_REPOSITORY_ID,
                            PRODUCTION_RUNNER_ENVIRONMENT, MissingPrerequisite, _check_cosign, _json_object,
                            _require_blob_proof, _verify_blob_signature, asset_record, pinned_cosign)
import release_verify


DISCOVERY_POLICY_ID = "sigstore-discovery-v1"
TAG_RULE = "refs/tags/v*"
NEWER_RELEASE = "Download a newer release of Rex Ox from its releases page."
POLICY_ERROR = f"Rex Ox can't verify updates for this copy. {NEWER_RELEASE}"
NOT_APPROVED = f"This copy isn't set up to verify updates. {NEWER_RELEASE}"
DETAILS_ERROR = "The signed release details do not match this package. Check the exact tag and architecture."
FULCIO_OID = "1.3.6.1.4.1.57264.1"


@dataclass(frozen=True)
class DiscoveryTrust:
    """Build input for update verification, never taken from a feed or runtime setting."""

    profile: str
    policy: bytes
    trusted_root: bytes
    approved_policy_sha256: str | None

    @property
    def enrolled_profile(self):
        """The profile an install verified with this trust is enrolled under."""
        signer = SIGNERS.get(self.profile)
        return self.profile if signer is None else signer.enrolled_profile


@dataclass(frozen=True)
class Signer:
    """Which workflow signs a non-production profile's releases, and from which ref."""

    repository: str
    ref_rule: str
    enrolled_profile: str

    def check_policy(self, policy):
        """Refuse a policy this signer cannot stand behind."""

    def signing_ref(self, tag, leaf):
        """The ref whose exact workflow identity Cosign must find in the leaf."""
        return f"refs/tags/{tag}"


# Private test builds render further signers in beside this module. A
# release build's helper has only production trust and never loads them.
SIGNERS = {"test": Signer("release-fixture/rex-ox", TAG_RULE, "test")}


# The helper is rendered with the committed policy and root bytes, never a
# path. This pin, not the caller, approves those bytes. It repeats the
# enrollment binding's digest so the signing checker does not load the
# generation engine; a test keeps the two equal.
PRODUCTION_POLICY_SHA256 = "3219814c53af00ac3ec16c31e416c721411b842b9bbd7ccc67140edeba2123d8"


def production_discovery_trust(policy, trusted_root):
    return DiscoveryTrust("production", policy, trusted_root, PRODUCTION_POLICY_SHA256)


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
    signer = SIGNERS.get(trust.profile)
    if trust.profile == "production":
        repository, rule = "zzwong/rex-ox", TAG_RULE
        # A caller cannot turn a replacement digest into production approval.
        # The pinned policy in turn pins the root's digest.
        if trust.approved_policy_sha256 != PRODUCTION_POLICY_SHA256:
            raise ValueError(NOT_APPROVED)
    elif signer is not None:
        repository, rule = signer.repository, signer.ref_rule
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
            or policy["issuer"] != GITHUB_ACTIONS_ISSUER or policy["ref_rule"] != rule
            or not _matches(r"\.github/workflows/[a-zA-Z0-9_-][a-zA-Z0-9_.-]*\.ya?ml", policy["workflow"])
            or policy["trusted_root_sha256"] != sha256(trust.trusted_root).hexdigest()
            or not _matches(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", policy["expires"])):
        raise ValueError(POLICY_ERROR)
    if signer is not None:
        signer.check_policy(policy)
    try:
        expires = date.fromisoformat(policy["expires"])
    except ValueError:
        raise ValueError(POLICY_ERROR) from None
    if datetime.now(timezone.utc).date() >= expires:
        raise ValueError(f"This copy is too old to verify updates. {NEWER_RELEASE}")
    return policy


def discovery_policy_identity(trust):
    """Check the approved binding and return the identity to match against enrollment."""
    _load_policy(trust)
    return PolicyIdentity(DISCOVERY_POLICY_ID, trust.enrolled_profile, trust.approved_policy_sha256)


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


def _der(data, offset, tag):
    """Return the contents of the DER element with this tag at offset, and the offset after it."""
    if data[offset:offset + 1] != bytes((tag,)) or offset + 2 > len(data):
        raise ValueError
    size, start = data[offset + 1], offset + 2
    if size & 0x80:
        width = size & 0x7f
        # Indefinite, zero-padded and needlessly long forms are not DER.
        if width == 0 or start + width > len(data) or data[start] == 0:
            raise ValueError
        size = int.from_bytes(data[start:start + width], "big")
        start += width
        if size < 0x80:
            raise ValueError
    if start + size > len(data):
        raise ValueError
    return data[start:start + size], start + size


def _oid_text(data):
    arcs, arc = [], 0
    for byte in data:
        if arc == 0 and byte == 0x80:
            raise ValueError
        arc = arc << 7 | byte & 0x7f
        if not byte & 0x80:
            arcs.append(arc)
            arc = 0
    if not arcs or data[-1] & 0x80:
        raise ValueError
    first = min(arcs[0] // 40, 2)
    return ".".join(map(str, (first, arcs[0] - 40 * first, *arcs[1:])))


def _extension_values(leaf):
    """Return each X.509 v3 extension's raw extnValue bytes by dotted OID.

    This checks DER framing down to the extensions only. It does not check
    the signature, names or key; Cosign authenticates the certificate.
    """
    cert, end = _der(leaf, 0, 0x30)
    tbs, offset = _der(cert, 0, 0x30)
    _, offset = _der(cert, offset, 0x30)  # signatureAlgorithm
    _, offset = _der(cert, offset, 0x03)  # signatureValue
    version, position = _der(tbs, 0, 0xa0)
    if end != len(leaf) or offset != len(cert) or version != b"\x02\x01\x02":
        raise ValueError
    # Serial number, signature, issuer, validity, subject and public key.
    for tag in (0x02, 0x30, 0x30, 0x30, 0x30, 0x30):
        _, position = _der(tbs, position, tag)
    for tag in (0x81, 0x82):  # Optional issuer and subject unique IDs.
        if tbs[position:position + 1] == bytes((tag,)):
            _, position = _der(tbs, position, tag)
    explicit, position = _der(tbs, position, 0xa3)
    extensions, end = _der(explicit, 0, 0x30)
    if position != len(tbs) or end != len(explicit):
        raise ValueError
    values, position = {}, 0
    while position < len(extensions):
        extension, position = _der(extensions, position, 0x30)
        oid, offset = _der(extension, 0, 0x06)
        if extension[offset:offset + 1] == b"\x01":
            # DER omits a false critical flag and spells true as 0xff.
            critical, offset = _der(extension, offset, 0x01)
            if critical != b"\xff":
                raise ValueError
        value, offset = _der(extension, offset, 0x04)
        oid = _oid_text(oid)
        if offset != len(extension) or oid in values:
            raise ValueError
        values[oid] = value
    return values


def require_discovery_prerequisites(*, search_path=None):
    """Check local dependencies without running Cosign or writing a snapshot."""
    _check_cosign(search_path=search_path)
    # Checks run their private Cosign copy from here. On a noexec mount it
    # cannot start, which would otherwise read as a release that failed to verify.
    scratch = release_verify.SNAPSHOT_BASE
    try:
        noexec = os.statvfs(scratch).f_flag & os.ST_NOEXEC
    except OSError:
        noexec = False
    if noexec:
        raise MissingPrerequisite("scratch_noexec", f"Rex Ox can't check releases because {scratch} is mounted noexec. "
                                  "Allow programs to run there, then check again.")


def _verified_source_commit(leaf, repository, ref):
    # Read exact Fulcio claims; callers must also authenticate the leaf with Cosign.
    try:
        claims = _extension_values(leaf)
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
    except (ValueError, KeyError):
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
    signer = SIGNERS.get(trust.profile)
    ref = f"refs/tags/{tag}" if signer is None else signer.signing_ref(tag, leaf)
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
                             PolicyIdentity(DISCOVERY_POLICY_ID, trust.enrolled_profile, trust.approved_policy_sha256))
