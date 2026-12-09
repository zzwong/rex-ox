#!/usr/bin/env python3
"""Compare each Linux package's licence files with fresh generator output."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import subprocess
import sys
import tarfile


ROOT = Path(__file__).resolve().parents[1]
APP_LICENSE = "share/licenses/rex-ox/LICENSE"
NOTICES = "share/doc/rex-ox/THIRD-PARTY-NOTICES.txt"


def check_files(package, prefix, expected):
    required = {prefix + name: content for name, content in expected.items()}
    seen = set()
    for member in package:
        path = member.name.removeprefix("./")
        if path not in required:
            continue
        if path in seen:
            raise ValueError(f"{path} appears twice in the package")
        if not member.isfile() or package.extractfile(member).read() != required[path]:
            raise ValueError(f"{path} does not match the reviewed licence content")
        seen.add(path)
    if missing := required.keys() - seen:
        raise ValueError(f"{', '.join(sorted(missing))} is missing from the package")


def check_tarball(path):
    name = path.name.removesuffix(".tar.gz")
    match = re.fullmatch(r"rex-ox-\d+\.\d+\.\d+-linux-(x86_64|aarch64)\.tar\.gz", path.name)
    if not match:
        raise ValueError(f"{path}: expected a release archive name")
    arch = match[1]
    target = f"{arch}-unknown-linux-gnu"
    command = [sys.executable, "-I", "-B", ROOT / "scripts/generate-linux-notices.py", target]
    notices = subprocess.check_output(command)
    if subprocess.check_output(command) != notices:
        raise ValueError(f"{target}: notices differ between runs")
    expected = {APP_LICENSE: (ROOT / "LICENSE").read_bytes(), NOTICES: notices}
    with tarfile.open(path, "r|gz") as package:
        check_files(package, f"{name}/", expected)
    print(f"{target}: two generations match {path.name} ({sha256(notices).hexdigest()})", flush=True)
    return arch, expected


def check_rpm(path, arch, expected):
    package = str(path.resolve())
    listed = subprocess.check_output(["rpm", "-qp", "--licensefiles", package], text=True).splitlines()
    if set(listed) != {f"/usr/{name}" for name in expected}:
        raise ValueError(f"{path}: expected both licence files in RPM metadata, got {listed}")
    spec = (ROOT / "packaging/linux/rex-ox.spec").read_text()
    expression = re.search(r"^License:\s*(.+)$", spec, re.M)[1]
    actual = subprocess.check_output(["rpm", "-qp", "--qf", "%{LICENSE}", package], text=True)
    if actual != expression:
        raise ValueError(f"{path}: RPM License tag differs from the spec: {actual!r}")
    # RPM can emit a tar stream directly on the Fedora versions we package for.
    with path.open("rb") as rpm, subprocess.Popen(
        ["rpm2archive", "--nocompression", "-"], stdin=rpm, stdout=subprocess.PIPE
    ) as archive:
        with tarfile.open(fileobj=archive.stdout, mode="r|") as payload:
            check_files(payload, "usr/", expected)
        archive.communicate()
        if archive.returncode:
            raise ValueError(f"{path}: rpm2archive exited with status {archive.returncode}")
    print(f"{path.name}: both licence files match the {arch} generator; License: {actual}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, nargs="+")
    parser.add_argument("--rpm", type=Path)
    args = parser.parse_args()
    expected_by_arch = dict(check_tarball(path) for path in args.archive)
    if args.rpm:
        arch = subprocess.check_output(["rpm", "-qp", "--qf", "%{ARCH}", str(args.rpm.resolve())], text=True)
        if arch not in expected_by_arch:
            parser.error(f"--rpm requires the matching {arch} tarball")
        check_rpm(args.rpm, arch, expected_by_arch[arch])


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, ValueError, tarfile.TarError, subprocess.CalledProcessError) as error:
        sys.exit(f"check-linux-package-notices: {error}")
