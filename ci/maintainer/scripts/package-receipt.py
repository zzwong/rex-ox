#!/usr/bin/env python3
"""Bind a smoke-tested package set to one approved checkout and controller run."""

import hashlib
import json
import os
from pathlib import Path
import re
import sys


RECEIPT = "package-receipt.json"
VERSION = r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"
DIGEST = r"[0-9a-f]{64}"
SHA = r"[0-9a-f]{40}"
POSITIVE = r"[1-9][0-9]*"
GLIBC = r"[0-9]+\.[0-9]+(?:\.[0-9]+)?"


def checked(pattern, value, label):
    if not isinstance(value, str) or not re.fullmatch(pattern, value):
        raise ValueError(f"invalid {label}")
    return value


def identity(env):
    return {
        "commit": checked(SHA, env["PACKAGE_SHA"], "source commit"),
        "version": checked(VERSION, env["VERSION"], "version"),
        "arch": checked(r"x86_64|aarch64", env["ARCH"], "architecture"),
        "workflow_commit": checked(SHA, env["GITHUB_WORKFLOW_SHA"], "controller commit"),
        "run": checked(POSITIVE, env["GITHUB_RUN_ID"], "run"),
    }


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def package_digests(directory, source, *, reading):
    version, arch = source["version"], source["arch"]
    tar = f"rex-ox-{version}-linux-{arch}.tar.gz"
    pairs = {tar: "SHA256SUMS" if arch == "x86_64" else "SHA256SUMS-aarch64"}
    if arch == "x86_64":
        rpm = f"rex-ox-{version}-1.x86_64.rpm"
        pairs[rpm] = f"{rpm}.sha256"
    names = pairs.keys() | pairs.values() | ({RECEIPT} if reading else set())
    if any(path.is_symlink() for path in (directory, *directory.parents)):
        raise ValueError("package directories must not be symlinks")
    if {path.name for path in directory.iterdir()} != names:
        raise ValueError("wrong package file set")
    for name in names:
        path = directory / name
        if path.is_symlink() or not path.is_file():
            raise ValueError("expected regular package files")
    digests = {}
    for asset, sums in pairs.items():
        digest = sha256(directory / asset)
        line = f"{digest}  {asset}\n".encode("ascii")
        sidecar = directory / sums
        if sidecar.stat().st_size != len(line) or sidecar.read_bytes() != line:
            raise ValueError(f"{sums} does not match the package")
        digests[asset] = digest
    return digests


def record(directory, env):
    source = identity(env)
    data = source | {
        "attempt": checked(POSITIVE, env["GITHUB_RUN_ATTEMPT"], "attempt"),
        "glibc": checked(GLIBC, env["GLIBC"], "glibc requirement"),
        "packages": package_digests(directory, source, reading=False),
    }
    path = directory / RECEIPT
    with path.open("x", encoding="utf-8") as stream:
        json.dump(data, stream, sort_keys=True)
        stream.write("\n")
    with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
        print(f"receipt-sha={sha256(path)}", file=stream)
    return data


def verify(directory, env):
    source = identity(env)
    digests = package_digests(directory, source, reading=True)
    path = directory / RECEIPT
    expected = checked(DIGEST, env["RECEIPT_SHA"], "receipt digest")
    if path.stat().st_size > 4096 or sha256(path) != expected:
        raise ValueError("receipt does not match the build job")
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict) or any(data.get(key) != value for key, value in source.items()):
        raise ValueError("receipt does not match this run, source and target")
    attempt = checked(POSITIVE, data.get("attempt"), "producer attempt")
    if int(attempt) > int(checked(POSITIVE, env["GITHUB_RUN_ATTEMPT"], "attempt")):
        raise ValueError("receipt is from a future attempt")
    checked(GLIBC, data.get("glibc"), "glibc requirement")
    if data.get("packages") != digests:
        raise ValueError("package digests do not match the tested build")
    return data


def show(data, env):
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        print(f'### Linux {data["arch"]}\n', file=summary)
        print(f'Source commit: `{data["commit"]}`\n', file=summary)
        print(f'Controller commit: `{data["workflow_commit"]}`\n', file=summary)
        print(f'Build run {data["run"]}, attempt {data["attempt"]}. Requires glibc {data["glibc"]} or newer.\n', file=summary)
        for asset, digest in data["packages"].items():
            print(f'- `{asset}`: `{digest}`', file=summary)


if __name__ == "__main__":
    try:
        command = {"record": record, "verify": verify}[sys.argv[1]]
        show(command(Path(sys.argv[2]), os.environ), os.environ)
    except (IndexError, KeyError, OSError, ValueError) as error:
        sys.exit(f"Package verification failed: {error}")
