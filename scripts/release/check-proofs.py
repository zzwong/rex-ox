#!/usr/bin/env python3
"""Check Linux release signing inputs and proofs. This is not an installer."""

import argparse
from datetime import date, datetime, timezone
import hashlib
from io import BytesIO
import os
from pathlib import Path
import re
import shutil
import stat
import sys
from zipfile import BadZipFile, ZipFile, ZIP_STORED

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from release_discovery_trust import _blob_leaf, _verified_source_commit
from release_manifest import COMMIT, DEB_ARCH, MAX_BYTES, SHA256, VERSION, deb_manifest_name, manifest_name, parse_deb_manifest, parse_manifest
from release_verify import (
    BUNDLE_ERROR, GITHUB_ACTIONS_ISSUER, MAX_BUNDLE_BYTES, MAX_TRUSTED_ROOT_BYTES, _json_object, _read_bounded,
    _verify_blob_signature, github_workflow_options, pinned_cosign,
)

REPOSITORY = "zzwong/rex-ox"
WORKFLOW = ".github/workflows/release-linux.yml"
ROOT = Path(__file__).with_name("sigstore-trusted-root.json")
ROOT_SHA256 = "6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66"
# Sigstore TUF signing_config.v0.2.json (target SHA-256
# 9711a6d5375706957a4859af31c5866a4474f81f0544f9f4b76c9c4f4c8a539c),
# with tsaUrls and tsaConfig removed to request only Rekor v1 proofs.
SIGNING_CONFIG = Path(__file__).with_name("sigstore-signing-config.json")
SIGNING_CONFIG_SHA256 = "12c877c486ae518aa1fd8765bb6908233facfcce72a30a9dbaed25d3d3c813b6"
# The first UTC date that requires a fresh review of this snapshot.
ROOT_REVIEW_EXPIRES = date(2027, 6, 1)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def trusted_root():
    if datetime.now(timezone.utc).date() >= ROOT_REVIEW_EXPIRES:
        raise ValueError("The signing trust review has expired. Review and pin current Sigstore roots before signing or verifying.")
    root = _read_bounded(ROOT, MAX_TRUSTED_ROOT_BYTES, "trusted root")
    if digest(root) != ROOT_SHA256:
        raise ValueError("The Sigstore trusted root does not match the reviewed SHA-256.")
    return root


def signing_config():
    data = _read_bounded(SIGNING_CONFIG, MAX_BYTES, "signing configuration")
    message = "Use the reviewed signing configuration with Fulcio v1 and Rekor v1 only, without a timestamp service."
    config = _json_object(data, message)
    urls = {"caUrls": "https://fulcio.sigstore.dev", "oidcUrls": "https://oauth2.sigstore.dev/auth",
            "rekorTlogUrls": "https://rekor.sigstore.dev"}
    if (config.keys() != urls.keys() | {"mediaType", "rekorTlogConfig"}
            or config["mediaType"] != "application/vnd.dev.sigstore.signingconfig.v0.2+json"
            or config["rekorTlogConfig"] != {"selector": "ANY"}):
        raise ValueError(message)
    for key, url in urls.items():
        services = config[key]
        if (not isinstance(services, list) or len(services) != 1 or not isinstance(services[0], dict)
                or services[0].get("url") != url or services[0].get("majorApiVersion") != 1):
            raise ValueError(message)
    if digest(data) != SIGNING_CONFIG_SHA256:
        raise ValueError("The Sigstore signing configuration does not match the reviewed SHA-256.")
    return data


def ref_for(mode, tag, version, sha):
    if (not re.fullmatch(VERSION, version) or max(map(len, version.split("."))) > 10
            or not re.fullmatch(COMMIT, sha)):
        raise ValueError("Use a canonical workspace version and a full lowercase source SHA.")
    if not ((mode == "rehearse" and re.fullmatch(r"rehearsal-linux-[0-9]{1,64}", tag))
            or (mode == "release" and tag == f"v{version}" and tag != "v1.0.0")):
        raise ValueError("Use a rehearsal-linux-<digits> tag in rehearse mode, or the exact workspace version tag (other than v1.0.0) in release mode.")
    return f"refs/tags/{tag}"


def documents(version):
    return {
        "x86": (manifest_name(version, "x86_64"), "x86_64"),
        "arm": (manifest_name(version, "aarch64"), "aarch64"),
        "deb": (deb_manifest_name(version, "amd64"), "amd64"),
        "arm-deb": (deb_manifest_name(version, "arm64"), "arm64"),
    }


def output_prefix(label):
    return label.replace("-", "_").upper()


def parse(data, version, sha, arch):
    if arch in DEB_ARCH.values():
        return parse_deb_manifest(data, version=version, arch=arch, commit=sha)
    return parse_manifest(data, version=version, arch=arch, commit=sha, require_complete=True)


def require_deb_bindings(manifests):
    for target, deb in (("x86", "deb"), ("arm", "arm-deb")):
        tarball = manifests[target]["assets"][0]
        package = manifests[deb]
        if (package["tar_sha256"] != tarball["sha256"]
                or package["asset"]["min_glibc"] != tarball["min_glibc"]):
            raise ValueError(f"The {package['arch']} Debian manifest does not match its tarball manifest.")


def _run_source(env):
    source = tuple(env[name] for name in ("MODE", "TAG", "VERSION", "SOURCE_SHA"))
    ref_for(*source)
    return source


def require_approved_digest(data, expected):
    if not re.fullmatch(SHA256, expected) or digest(data) != expected:
        raise ValueError("A manifest differs from the approved SHA-256. Start a new candidate run.")


def restore_documents(download, expected, envelope_digest, *, member_limit, label):
    if download.is_symlink():
        raise ValueError("Expected a private download directory.")
    with os.scandir(download) as entries:
        entry = next(entries, None)
        if entry is None or next(entries, None) is not None:
            raise ValueError(f"Expected one downloaded {label} archive.")
    envelope = _read_bounded(Path(entry.path), len(expected) * member_limit + 64 * 1024, f"{label} archive")
    if digest(envelope) != envelope_digest:
        raise ValueError(f"The {label} archive differs from the approved artifact SHA-256.")
    with ZipFile(BytesIO(envelope)) as archive:
        members = archive.infolist()
        if len(members) != len(expected) or {member.filename for member in members} != expected:
            raise ValueError(f"The archive must contain only the approved {label} names.")
        for member in members:
            if (member.orig_filename != member.filename or not stat.S_ISREG(member.external_attr >> 16)
                    or member.compress_type != ZIP_STORED or member.compress_size != member.file_size
                    or not 0 < member.file_size <= member_limit or member.flag_bits & 1):
                raise ValueError("The archive must contain only bounded, uncompressed regular files.")
        return {name: archive.read(name) for name in sorted(expected)}


def stage(scratch, env):
    root, config = trusted_root(), signing_config()
    _, _, version, sha = _run_source(env)
    expected = documents(version)
    contents = restore_documents(scratch / "download", {name for name, _ in expected.values()},
                                 env["MANIFEST_DIGEST"], member_limit=MAX_BYTES, label="manifest")
    parsed = {}
    for label, (name, arch) in expected.items():
        data = contents[name]
        require_approved_digest(data, env[f"{output_prefix(label)}_MANIFEST_SHA"])
        parsed[label] = parse(data, version, sha, arch)
    require_deb_bindings(parsed)

    staged = scratch / "documents"
    staged.mkdir(mode=0o700)
    snapshots = {staged / name: data for name, data in contents.items()}
    snapshots.update({scratch / ROOT.name: root, scratch / SIGNING_CONFIG.name: config})
    for path, data in snapshots.items():
        with path.open("xb") as stream:
            stream.write(data)
        path.chmod(0o400)
    return [name for name, _ in expected.values()]


def proof_name(name):
    return name + ".sigstore.json"


def verify_set(mode, tag, version, sha, manifests, proofs, *, expected=None, search_path=None, scratch_parent=None):
    ref = ref_for(mode, tag, version, sha)
    root = trusted_root()
    records = documents(version)
    names = {name for name, _ in records.values()}
    proof_names = {proof_name(name) for name in names}
    file_sets = ((manifests, names | proof_names),) if manifests == proofs else ((manifests, names), (proofs, proof_names))
    for directory, files in file_sets:
        if directory.is_symlink() or set(os.listdir(directory)) != files:
            raise ValueError("Expected only the four manifests and their matching proofs in the supplied directories.")
    identity = f"https://github.com/{REPOSITORY}/{WORKFLOW}@{ref}"
    verified = {}
    with pinned_cosign(search_path=search_path, scratch_parent=scratch_parent) as cosign:
        for label, (name, arch) in records.items():
            data = _read_bounded(manifests / name, MAX_BYTES, "manifest")
            if expected is not None:
                require_approved_digest(data, expected[f"{output_prefix(label)}_MANIFEST_SHA"])
            proof = _read_bounded(proofs / proof_name(name), MAX_BUNDLE_BYTES, "proof")
            try:
                leaf = _blob_leaf(proof)
            except ValueError:
                raise ValueError(f"The proof for {name} could not be verified. Expected a Sigstore v0.3 blob bundle "
                                 "with a leaf certificate, one Rekor v1 hashedrekord 0.0.1 entry, a signed entry timestamp, "
                                 "and an inclusion proof with a signed checkpoint, without RFC 3161 data.") from None
            _verify_blob_signature(data, proof, root, cosign, issuer=GITHUB_ACTIONS_ISSUER, identities=(identity,),
                                   certificate_options=github_workflow_options(REPOSITORY, ref, sha),
                                   scratch_parent=scratch_parent)
            if _verified_source_commit(leaf, REPOSITORY, ref) != sha:
                raise ValueError(BUNDLE_ERROR)
            verified[label] = (proof_name(name), proof, parse(data, version, sha, arch))
    require_deb_bindings({label: manifest for label, (_, _, manifest) in verified.items()})
    return verified


def subject_checksums(verified):
    # These package records came from the authenticated candidate manifests.
    records = [asset for _, _, doc in verified.values() for asset in (doc["assets"] if "assets" in doc else [doc["asset"]])]
    if len(records) != 6 or len({asset["name"] for asset in records}) != 6:
        raise ValueError("Expected six distinct packages for build provenance.")
    return "".join(f'{asset["sha256"]}  {asset["name"]}\n' for asset in sorted(records, key=lambda asset: asset["name"]))


def publish(scratch, env):
    docs = scratch / "documents"
    verified = verify_set(*_run_source(env), docs, docs, expected=env, search_path=str(scratch), scratch_parent=scratch)
    subjects = scratch / "package-checksums.txt"
    with subjects.open("x", encoding="ascii") as stream:
        stream.write(subject_checksums(verified))
    destination = scratch / "verified"
    destination.mkdir(mode=0o700)
    try:
        for name, data, _ in verified.values():
            (destination / name).write_bytes(data)
        with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
            for label, (_, data, _) in verified.items():
                print(f"{label}-proof-sha={digest(data)}", file=stream)
            print(f"subject-checksums={subjects}", file=stream)
    except BaseException:
        shutil.rmtree(destination)
        raise
    print("Verified all four proofs against the admitted tag, source commit and manifest bytes.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    verify = commands.add_parser("verify", help="verify the four local proofs offline with the pinned Sigstore root and Cosign")
    verify.add_argument("mode", choices=("rehearse", "release"))
    verify.add_argument("tag", help="independently supplied exact tag")
    verify.add_argument("version", help="independently supplied workspace version")
    verify.add_argument("sha", help="independently supplied full source commit")
    verify.add_argument("manifests", type=Path, help="directory with the four manifests only")
    verify.add_argument("proofs", type=Path, help="directory with the four matching bundles only")
    for name, help_text in (("stage", "check the unsigned artifact before signing"),
                            ("publish", "verify and stage the proofs for upload")):
        command = commands.add_parser(name, help=help_text)
        command.add_argument("scratch", type=Path, help="private signing directory from this workflow job")
    args = parser.parse_args()
    try:
        if args.command == "verify":
            for name, data, _ in verify_set(args.mode, args.tag, args.version, args.sha, args.manifests, args.proofs).values():
                print(f"{digest(data)}  {name}")
        elif args.command == "stage":
            print(*stage(args.scratch, os.environ), sep="\n")
        else:
            publish(args.scratch, os.environ)
    except BadZipFile:
        sys.exit("Check proofs: The unsigned manifest archive is not a valid ZIP file.")
    except KeyError as error:
        sys.exit(f"Check proofs: Missing workflow input {error.args[0]}.")
    except (OSError, ValueError) as error:
        sys.exit(f"Check proofs: {error}")


if __name__ == "__main__":
    main()
