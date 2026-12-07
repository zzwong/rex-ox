#!/usr/bin/env python3
"""Bind the qualified files to one tag, CI attempt and hosted build attempt."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys


RECEIPT = "package-receipt.json"
RECEIPT_LIMIT = 4096
DEB_QUALIFICATION = "qualification.json"
DEB_QUALIFICATION_LIMIT = 32 * 1024
VERSION = r"(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})"
DIGEST = r"[0-9a-f]{64}"
SHA = r"[0-9a-f]{40}"
POSITIVE = r"[1-9][0-9]{0,19}"
GLIBC = r"[0-9]{1,3}\.[0-9]{1,3}(?:\.[0-9]{1,3})?"


def checked(pattern, value, label):
    if not isinstance(value, str) or not re.fullmatch(pattern, value):
        raise ValueError(f"Invalid {label}.")
    return value


def identity(env):
    source = {
        "schema": 1,
        "product": "rex-ox",
        "mode": checked(r"release|rehearse", env["MODE"], "mode"),
        "commit": checked(SHA, env["PACKAGE_SHA"], "source commit"),
        "version": checked(VERSION, env["VERSION"], "version"),
        "arch": checked(r"x86_64|aarch64", env["ARCH"], "architecture"),
        "workflow_commit": checked(SHA, env["GITHUB_WORKFLOW_SHA"], "workflow commit"),
        "ci_run": checked(POSITIVE, env["CI_RUN"], "CI run ID"),
        "ci_attempt": checked(POSITIVE, env["CI_ATTEMPT"], "CI attempt"),
        "build_run": checked(POSITIVE, env["GITHUB_RUN_ID"], "build run ID"),
        "build_attempt": checked(POSITIVE, env["GITHUB_RUN_ATTEMPT"], "build attempt"),
    }
    if source["mode"] == "release":
        tag = "v" + source["version"]
        if env["TAG"] != tag or tag == "v1.0.0":
            raise ValueError("The release tag must match the candidate version and cannot be v1.0.0.")
    else:
        tag = checked(r"rehearsal-linux-[0-9]{1,64}", env["TAG"], "rehearsal tag")
    ref = f"refs/tags/{tag}"
    if env["GITHUB_REF"] != ref or env["GITHUB_SHA"] != source["commit"] or source["workflow_commit"] != source["commit"]:
        raise ValueError("The ref, build commit and workflow commit must match the admitted source.")
    return source | {"tag": tag, "ref": ref}


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def package_digests(directory, source, *, reading):
    version, arch = source["version"], source["arch"]
    tar = f"rex-ox-{version}-linux-{arch}.tar.gz"
    pairs = {tar: "SHA256SUMS" if arch == "x86_64" else "SHA256SUMS-aarch64"}
    if arch == "x86_64":
        for name in (f"rex-ox-{version}-1.x86_64.rpm", f"rex-ox_{version}-1_amd64.deb"):
            pairs[name] = f"{name}.sha256"
    names = set(pairs) | set(pairs.values())
    if arch == "x86_64":
        names.add(DEB_QUALIFICATION)
    if reading:
        names.add(RECEIPT)
    if any(path.is_symlink() for path in (directory, *directory.parents)):
        raise ValueError("Package directories must not be symlinks.")
    if {path.name for path in directory.iterdir()} != names:
        raise ValueError("Wrong package file set.")
    for name in sorted(names):
        path = directory / name
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            raise ValueError("Expected nonempty regular package files.")
    digests = {}
    for asset, sums in pairs.items():
        digest = sha256(directory / asset)
        line = f"{digest}  {asset}\n".encode("ascii")
        sidecar = directory / sums
        if sidecar.stat().st_size != len(line) or sidecar.read_bytes() != line:
            raise ValueError(f"{sums} does not match its package.")
        digests.update({asset: digest, sums: hashlib.sha256(line).hexdigest()})
    if arch == "x86_64":
        evidence = directory / DEB_QUALIFICATION
        if evidence.stat().st_size > DEB_QUALIFICATION_LIMIT:
            raise ValueError("The Debian qualification record is too large.")
        digests[DEB_QUALIFICATION] = sha256(evidence)
    return dict(sorted(digests.items()))


def qualification(arch):
    tests = ["ubuntu-24.04-tar-r30"]
    if arch == "aarch64":
        tests.append("ubuntu-24.04-tar-r20")
    else:
        tests += ["fedora-44-rpm", "ubuntu-24.04-deb-fresh", "ubuntu-24.04-deb-upgrade",
                  "debian-13-deb-fresh", "debian-13-deb-upgrade", "ubuntu-24.04-deb-regression"]
    return sorted(tests)


def encode(data):
    result = (json.dumps(data, sort_keys=True, separators=(",", ":")) + "\n").encode("ascii")
    if len(result) > RECEIPT_LIMIT:
        raise ValueError("The package receipt is too large.")
    return result


def record(directory, env):
    source = identity(env)
    data = source | {
        "glibc": checked(GLIBC, env["GLIBC"], "glibc requirement"),
        "qualification": qualification(source["arch"]),
        "files": package_digests(directory, source, reading=False),
    }
    path = directory / RECEIPT
    # upload-artifact accepts a path list. It must not pick up incidental files in the directory.
    directory = directory.absolute()
    if any(ord(char) < 32 or char in "*?[]{}!" for char in str(directory)):
        raise ValueError("The handoff path cannot be used in a literal upload list.")
    with path.open("xb") as stream:
        stream.write(encode(data))
    with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
        print(f"receipt-sha={sha256(path)}", file=stream)
        print(f'build-attempt={data["build_attempt"]}', file=stream)
        print("files<<RELEASE_FILES", file=stream)
        for name in sorted(data["files"].keys() | {RECEIPT}):
            print(directory / name, file=stream)
        print("RELEASE_FILES", file=stream)
    return data


def verify(directory, env):
    source = identity(env)
    digests = package_digests(directory, source, reading=True)
    path = directory / RECEIPT
    expected = checked(DIGEST, env["RECEIPT_SHA"], "receipt digest")
    if path.stat().st_size > RECEIPT_LIMIT:
        raise ValueError("The package receipt is too large.")
    raw = path.read_bytes()
    if hashlib.sha256(raw).hexdigest() != expected:
        raise ValueError("The receipt does not match the build job's digest.")
    data = json.loads(raw)
    if not isinstance(data, dict):
        raise ValueError("Expected a JSON object in the package receipt.")
    known = source | {
        "glibc": checked(GLIBC, data.get("glibc"), "glibc requirement"),
        "qualification": qualification(source["arch"]),
        "files": digests,
    }
    if encode(known) != raw:
        raise ValueError("The receipt does not match this source, CI attempt, build attempt and qualified file set.")
    return data


def show(data, env):
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        print(f'### Linux {data["arch"]} package receipt\n', file=summary)
        print(f'Ref: `{data["ref"]}` ({data["mode"]}). Version: `{data["version"]}`.\n', file=summary)
        print(f'Source and workflow commit: `{data["commit"]}`.\n', file=summary)
        print(f'Tag CI run {data["ci_run"]}, attempt {data["ci_attempt"]}. '
              f'Build run {data["build_run"]}, attempt {data["build_attempt"]}.\n', file=summary)
        print(f'The clients require glibc {data["glibc"]} or newer.\n', file=summary)
        print('Passed: ' + ', '.join(data["qualification"]) + '.\n', file=summary)
        for name, digest in data["files"].items():
            print(f'- `{name}`: `{digest}`', file=summary)
        print(file=summary)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("record", "verify"))
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        command = {"record": record, "verify": verify}[args.command]
        show(command(args.directory, os.environ), os.environ)
    except (KeyError, OSError, ValueError) as error:
        sys.exit(f"Package receipt: {error}")
