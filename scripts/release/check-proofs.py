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
from release_discovery_trust import _blob_leaf, _verified_source_commit, _x509_reader
from release_manifest import COMMIT, MAX_BYTES, SHA256, VERSION, deb_manifest_name, manifest_name, parse_deb_manifest, parse_manifest
from release_verify import (
    BUNDLE_ERROR, GITHUB_ACTIONS_ISSUER, MAX_BUNDLE_BYTES, MAX_TRUSTED_ROOT_BYTES, _json_object, _read_bounded,
    _verify_blob_signature, github_workflow_options, pinned_cosign,
)

REPOSITORY = "zzwong/rex-ox"
WORKFLOW = ".github/workflows/release-linux.yml"
ROOT = Path(__file__).with_name("sigstore-trusted-root.json")
ROOT_SHA256 = "6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66"
# The first UTC date that requires a fresh review of this snapshot.
ROOT_REVIEW_EXPIRES = date(2027, 6, 1)
MAX_ENVELOPE_BYTES = 3 * MAX_BYTES + 64 * 1024


def digest(data):
    return hashlib.sha256(data).hexdigest()


def trusted_root():
    if datetime.now(timezone.utc).date() >= ROOT_REVIEW_EXPIRES:
        raise ValueError("The signing trust review has expired. Review and pin current Sigstore roots before signing.")
    root = _read_bounded(ROOT, MAX_TRUSTED_ROOT_BYTES, "trusted root")
    if digest(root) != ROOT_SHA256:
        raise ValueError("The Sigstore trusted root does not match the reviewed SHA-256.")
    try:
        _x509_reader()
    except ValueError:
        raise ValueError("Proof checks need the system Python cryptography package.") from None
    return root


def ref_for(mode, tag, version, sha):
    if (not re.fullmatch(VERSION, version) or max(map(len, version.split("."))) > 10
            or not re.fullmatch(COMMIT, sha)):
        raise ValueError("Use the admitted workspace version and its full lowercase source SHA.")
    if not ((mode == "rehearse" and re.fullmatch(r"rehearsal-linux-[0-9]{1,64}", tag))
            or (mode == "release" and tag == f"v{version}" and tag != "v1.0.0")):
        raise ValueError("Use a rehearsal tag in rehearse mode or the exact workspace version tag in release mode.")
    return f"refs/tags/{tag}"


def documents(version):
    return {
        "x86": (manifest_name(version, "x86_64"), "x86_64"),
        "arm": (manifest_name(version, "aarch64"), "aarch64"),
        "deb": (deb_manifest_name(version), None),
    }


def parse(data, version, sha, arch):
    if arch is None:
        parse_deb_manifest(data, version=version, commit=sha)
    else:
        parse_manifest(data, version=version, arch=arch, commit=sha)


def _run_source(env):
    source = tuple(env[name] for name in ("MODE", "TAG", "VERSION", "SOURCE_SHA"))
    ref_for(*source)
    return source


def require_approved_digest(data, expected):
    if not re.fullmatch(SHA256, expected) or digest(data) != expected:
        raise ValueError("A manifest differs from the approved SHA-256. Start a new candidate run.")


def stage(scratch, env):
    trusted_root()
    _, _, version, sha = _run_source(env)
    expected = documents(version)
    download = scratch / "download"
    if download.is_symlink():
        raise ValueError("Expected a private manifest download directory.")
    with os.scandir(download) as entries:
        entry = next(entries, None)
        if entry is None or next(entries, None) is not None:
            raise ValueError("Expected one downloaded manifest archive.")
    envelope = _read_bounded(Path(entry.path), MAX_ENVELOPE_BYTES, "manifest archive")
    if digest(envelope) != env["MANIFEST_DIGEST"]:
        raise ValueError("The manifest archive differs from the approved artifact SHA-256.")
    contents = {}
    with ZipFile(BytesIO(envelope)) as archive:
        members = archive.infolist()
        names = {name for name, _ in expected.values()}
        if len(members) != len(names) or {member.filename for member in members} != names:
            raise ValueError("The archive must contain only the three approved manifest names.")
        for member in members:
            if (member.orig_filename != member.filename or not stat.S_ISREG(member.external_attr >> 16)
                    or member.compress_type != ZIP_STORED or member.compress_size != member.file_size
                    or not 0 < member.file_size <= MAX_BYTES or member.flag_bits & 1):
                raise ValueError("The archive must contain only bounded, uncompressed regular files.")
        for label, (name, arch) in expected.items():
            data = archive.read(name)
            require_approved_digest(data, env[f"{label.upper()}_MANIFEST_SHA"])
            parse(data, version, sha, arch)
            contents[name] = data

    staged = scratch / "documents"
    staged.mkdir(mode=0o700)
    for name, data in contents.items():
        path = staged / name
        path.write_bytes(data)
        path.chmod(0o400)


def proof_name(name):
    return name + ".sigstore.json"


def proof_description(raw):
    def obj(value):
        return value if isinstance(value, dict) else {}

    def scalar(value):
        # Only print bounded labels, never raw certificates, proofs or claims.
        return f"`{value}`" if isinstance(value, str) and re.fullmatch(r"[a-zA-Z0-9./+_-]{1,96}", value) else "Unknown"

    def present(value):
        return "Yes" if value else "No"

    bundle = _json_object(raw, BUNDLE_ERROR)
    material = obj(bundle.get("verificationMaterial"))
    entries = material.get("tlogEntries")
    timestamps = obj(material.get("timestampVerificationData")).get("rfc3161Timestamps")
    basic = f"Media type: {scalar(bundle.get('mediaType'))}; RFC 3161 timestamps: {present(timestamps)}."
    if not isinstance(entries, list) or not entries:
        return [basic, "No transparency log entries."]
    summary = [basic, f"Transparency log entries: {len(entries)}."]
    for entry in entries[:8]:
        entry = obj(entry)
        kind = obj(entry.get("kindVersion"))
        promise = obj(entry.get("inclusionPromise"))
        inclusion = entry.get("inclusionProof")
        checkpoint = obj(obj(inclusion).get("checkpoint"))
        summary.append(f"- Kind/version: {scalar(kind.get('kind'))} / {scalar(kind.get('version'))}; "
                       f"SET: {present(promise.get('signedEntryTimestamp'))}; "
                       f"inclusion proof: {present(inclusion)}; checkpoint: {present(checkpoint.get('envelope'))}.")
    return summary


def report(scratch, env):
    _, _, version, _ = _run_source(env)
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        print("## Rehearsal bundle format\n", file=summary)
        print("These fields describe the emitted bundles before verification.\n", file=summary)
        for name, _ in documents(version).values():
            try:
                raw = _read_bounded(scratch / "documents" / proof_name(name), MAX_BUNDLE_BYTES, "proof")
                details = proof_description(raw)
            except (OSError, ValueError):
                details = ["No readable bundle within the size limit."]
            print(f"### `{name}`\n\n" + "\n".join(details) + "\n", file=summary)


def verify_set(mode, tag, version, sha, manifests, proofs, *, expected=None, search_path=None, scratch_parent=None):
    ref = ref_for(mode, tag, version, sha)
    root = trusted_root()
    records = documents(version)
    names = {name for name, _ in records.values()}
    proof_names = {proof_name(name) for name in names}
    file_sets = ((manifests, names | proof_names),) if manifests == proofs else ((manifests, names), (proofs, proof_names))
    for directory, files in file_sets:
        if directory.is_symlink() or set(os.listdir(directory)) != files:
            raise ValueError("Expected only the three manifests and their matching proofs in the supplied directories.")
    identity = f"https://github.com/{REPOSITORY}/{WORKFLOW}@{ref}"
    verified = {}
    with pinned_cosign(search_path=search_path, scratch_parent=scratch_parent) as cosign:
        for label, (name, arch) in records.items():
            data = _read_bounded(manifests / name, MAX_BYTES, "manifest")
            if expected is not None:
                require_approved_digest(data, expected[f"{label.upper()}_MANIFEST_SHA"])
            proof = _read_bounded(proofs / proof_name(name), MAX_BUNDLE_BYTES, "proof")
            try:
                leaf = _blob_leaf(proof)
            except ValueError:
                raise ValueError(f"The proof for {name} could not be verified. Expected a Sigstore v0.3 blob bundle "
                                 "with one Rekor v1 signed entry timestamp and a signed checkpoint, without RFC 3161 data.") from None
            _verify_blob_signature(data, proof, root, cosign, issuer=GITHUB_ACTIONS_ISSUER, identities=(identity,),
                                   certificate_options=github_workflow_options(REPOSITORY, ref, sha),
                                   scratch_parent=scratch_parent)
            if _verified_source_commit(leaf, REPOSITORY, ref) != sha:
                raise ValueError(BUNDLE_ERROR)
            parse(data, version, sha, arch)
            verified[label] = (proof_name(name), proof)
    return verified


def publish(scratch, env):
    docs = scratch / "documents"
    verified = verify_set(*_run_source(env), docs, docs, expected=env, search_path=str(scratch), scratch_parent=scratch)
    destination = scratch / "verified"
    destination.mkdir(mode=0o700)
    try:
        for name, data in verified.values():
            (destination / name).write_bytes(data)
        with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
            for label, (_, data) in verified.items():
                print(f"{label}-proof-sha={digest(data)}", file=stream)
    except BaseException:
        shutil.rmtree(destination)
        raise
    print("Verified all three proofs against the admitted tag, source commit and manifest bytes.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    verify = commands.add_parser("verify", help="verify the three local proofs offline with the pinned Sigstore root and Cosign")
    verify.add_argument("mode", choices=("rehearse", "release"))
    verify.add_argument("tag", help="independently supplied exact tag")
    verify.add_argument("version", help="independently supplied workspace version")
    verify.add_argument("sha", help="independently supplied full source commit")
    verify.add_argument("manifests", type=Path, help="directory with the three manifests only")
    verify.add_argument("proofs", type=Path, help="directory with the three matching bundles only")
    for name, help_text in (("stage", "check the unsigned artifact before signing"),
                            ("report", "summarize the rehearsal bundle format"),
                            ("publish", "verify and stage the proofs for upload")):
        command = commands.add_parser(name, help=help_text)
        command.add_argument("scratch", type=Path, help="private signing directory from this workflow job")
    args = parser.parse_args()
    try:
        if args.command == "verify":
            for name, data in verify_set(args.mode, args.tag, args.version, args.sha, args.manifests, args.proofs).values():
                print(f"{digest(data)}  {name}")
        else:
            {"stage": stage, "report": report, "publish": publish}[args.command](args.scratch, os.environ)
    except BadZipFile:
        sys.exit("Check proofs: The unsigned manifest archive is not a valid ZIP file.")
    except KeyError as error:
        sys.exit(f"Check proofs: Missing workflow input {error.args[0]}.")
    except (OSError, ValueError) as error:
        sys.exit(f"Check proofs: {error}")


if __name__ == "__main__":
    main()
