#!/usr/bin/env python3
"""Write unsigned manifests from both verified Linux package handoffs."""

import argparse
import importlib.util
import os
from pathlib import Path
import shutil
import stat
import sys
import tempfile
from zipfile import BadZipFile, ZipFile, ZIP_STORED


SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
from release_manifest import (
    DEB_ARCH, deb_manifest_name, encode_deb_manifest, encode_manifest, manifest_name, parse_deb_manifest, parse_manifest,
)

spec = importlib.util.spec_from_file_location("package_receipt", SCRIPTS / "release/package-receipt.py")
receipt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(receipt)


def restore(download, directory, env, digest):
    _, limits = receipt.handoff_limits(receipt.identity(env), reading=True)
    # upload-artifact stores these files without ZIP compression. Leave room for its headers.
    archive_limit = sum(limits.values()) + 64 * 1024
    # The service selects the download basename. Require exactly one file and trust its bytes, not the name.
    with os.scandir(download) as entries:
        entry = next(entries, None)
        if entry is None or next(entries, None) is not None:
            raise ValueError("Expected one archive for each package download.")
    with receipt.open_handoff(download, {entry.name: archive_limit}) as files:
        stream = files[entry.name]
        if receipt.stream_sha256(stream, archive_limit) != digest:
            raise ValueError("The package archive does not match the build job's artifact digest.")
        stream.seek(0)
        with ZipFile(stream) as archive:
            members = archive.infolist()
            if len(members) != len(limits) or {member.filename for member in members} != limits.keys():
                raise ValueError("Wrong package file set in the downloaded archive.")
            for member in members:
                if (member.orig_filename != member.filename or not stat.S_ISREG(member.external_attr >> 16)
                        or member.compress_type != ZIP_STORED or member.compress_size != member.file_size
                        or member.flag_bits & 1):
                    raise ValueError("Expected uncompressed regular package files in the downloaded archive.")
                receipt.check_size(member.file_size, limits[member.filename], member.filename)
            directory.mkdir(mode=0o700)
            for member in members:
                with archive.open(member) as source, (directory / member.filename).open("xb") as destination:
                    shutil.copyfileobj(source, destination)


def read_packages(x86_download, arm_download, staging, env):
    artifact_ids = set()
    handoffs = []
    for arch, prefix, download in (("x86_64", "X86", x86_download), ("aarch64", "ARM", arm_download)):
        artifact_id = receipt.checked(receipt.POSITIVE, env[f"{prefix}_ID"], "package artifact ID")
        if artifact_id in artifact_ids:
            raise ValueError("Expected two distinct package artifact IDs.")
        artifact_ids.add(artifact_id)
        artifact_digest = receipt.checked(receipt.DIGEST, env[f"{prefix}_DIGEST"], "package artifact digest")
        receipt_sha = env[f"{prefix}_RECEIPT"]
        target = dict(env, ARCH=arch, RECEIPT_SHA=receipt_sha, GLIBC=env[f"{prefix}_GLIBC"])
        directory = staging / arch
        restore(download, directory, target, artifact_digest)
        handoffs.append((receipt.verify(directory, target), artifact_id, artifact_digest, receipt_sha))
    return handoffs


def manifest_documents(handoffs):
    for data, *_ in handoffs:
        arch = data["arch"]
        version = data["version"]
        files = data["files"]
        tar_sha = files[f"rex-ox-{version}-linux-{arch}.tar.gz"]
        common = dict(version=version, commit=data["commit"], min_glibc=data["glibc"])
        deb_arch = DEB_ARCH[arch]
        deb = dict(common, arch=deb_arch, tar_sha256=tar_sha, sha256=files[f"rex-ox_{version}-1_{deb_arch}.deb"])
        deb_key = "deb" if arch == "x86_64" else "arm-deb"
        yield deb_key, deb_manifest_name(version, deb_arch), encode_deb_manifest(**deb), parse_deb_manifest, deb
        target = dict(common, arch=arch, digests={"tar": tar_sha, "rpm": files[f"rex-ox-{version}-1.{arch}.rpm"]})
        key = "x86" if arch == "x86_64" else "arm"
        yield key, manifest_name(version, arch), encode_manifest(**target), parse_manifest, target | {"require_complete": True}


def prepare(x86_download, arm_download, output, env):
    destination = output.resolve()
    downloads = (directory.resolve(strict=True) for directory in (x86_download, arm_download))
    if any(destination.is_relative_to(path) or path.is_relative_to(destination) for path in downloads):
        raise ValueError("Choose an output directory outside both package downloads.")
    if output.exists() or output.is_symlink():
        raise FileExistsError(output)
    output = destination
    if any(ord(char) < 32 or char in "*?[]{}!" for char in str(output)):
        raise ValueError("The output directory path contains a glob or control character.")
    with tempfile.TemporaryDirectory(prefix="package-handoffs-", dir=output.parent) as staging:
        handoffs = read_packages(x86_download, arm_download, Path(staging), env)

    output.mkdir(mode=0o700)
    try:
        written = []
        for key, name, raw, parse, expected in manifest_documents(handoffs):
            path = output / name
            with path.open("xb") as stream:
                stream.write(raw)
            parse(path.read_bytes(), **expected)
            written.append((key, path, receipt.sha256(path)))
        with (output / "summary.md").open("x", encoding="utf-8") as summary:
            summarize(summary, handoffs, written)
        with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
            for key, _, digest in written:
                print(f"{key}-manifest-sha={digest}", file=stream)
            print("files<<MANIFEST_FILES", file=stream)
            for _, path, _ in written:
                print(path, file=stream)
            print("MANIFEST_FILES", file=stream)
    except BaseException:
        shutil.rmtree(output)
        raise
    return written


def summarize(summary, handoffs, written):
    source = handoffs[0][0]
    print("## Unsigned Linux release manifests\n", file=summary)
    print("Both package handoffs passed verification. Nothing was signed or released.\n", file=summary)
    print(f'Source: `{source["ref"]}` at `{source["commit"]}` ({source["mode"]}).', file=summary)
    print(f'Tag CI run {source["ci_run"]}, attempt {source["ci_attempt"]}. '
          f'Build run {source["build_run"]}, attempt {source["build_attempt"]}.\n', file=summary)
    print("| Architecture | Artifact ID | Artifact SHA-256 | Receipt SHA-256 | Minimum glibc |", file=summary)
    print("|---|---|---|---|---|", file=summary)
    for data, artifact_id, artifact_digest, receipt_sha in handoffs:
        print(f'| {data["arch"]} | {artifact_id} | `{artifact_digest}` | `{receipt_sha}` | {data["glibc"]} |', file=summary)
    print("\n| Manifest | SHA-256 |\n|---|---|", file=summary)
    for _, path, digest in written:
        print(f"| `{path.name}` | `{digest}` |", file=summary)
    print(file=summary)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("x86_download", type=Path, help="directory containing the downloaded x86-64 package archive")
    parser.add_argument("arm_download", type=Path, help="directory containing the downloaded AArch64 package archive")
    parser.add_argument("output", type=Path, help="new directory outside both package downloads")
    args = parser.parse_args()
    try:
        prepare(args.x86_download, args.arm_download, args.output, os.environ)
    except KeyError as error:
        sys.exit(f"Prepare manifests: Missing {error.args[0]} from the workflow or package jobs.")
    except FileExistsError:
        sys.exit("Prepare manifests: The output directory already exists. Choose a new directory.")
    except BadZipFile:
        sys.exit("Prepare manifests: A downloaded package archive is not a valid ZIP file.")
    except (OSError, ValueError) as error:
        sys.exit(f"Prepare manifests: {error}")


if __name__ == "__main__":
    main()
