"""Wrap a signed, qualified x86-64 release archive in a local Debian package."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))

from release_manifest import GLIBC
from release_payload import stage_payload
from release_verify import asset_record, open_regular, verify_asset, verify_manifest


ROOT = Path(__file__).resolve().parents[1]
APP_ID = "io.github.zzwong.RexOx"
METAINFO = f"packaging/linux/{APP_ID}.metainfo.xml"
ARCH = "x86_64"


def run(*command, cwd=ROOT, text=True):
    # Resolve libraries against the disposable builder's package inventory.
    env = dict(os.environ, LC_ALL="C")
    env.pop("LD_LIBRARY_PATH", None)
    return subprocess.check_output(command, cwd=cwd, env=env, text=text)


def stage_package(args, work):
    # Keep the OpenSSH policy until the Debian wrapper is qualified with Sigstore.
    # Staging must read the same open archive whose name and digest were verified.
    manifest = verify_manifest(args.manifest, args.signature, args.allowed_signers,
                               version=args.version, arch=ARCH)
    commit = run("git", "rev-parse", "HEAD").strip()
    if commit != manifest["commit"]:
        raise ValueError("Check out the commit recorded in the signed manifest.")

    record = asset_record(manifest, "tar")
    with open_regular(args.archive) as archive:
        verify_asset(archive, args.archive.name, record)
        usr = stage_payload(archive, work, version=args.version, arch=ARCH)

    binaries = [usr / "bin" / name for name in ("rex-gui", "rex-tui")]
    for binary in binaries:
        program_headers = run("readelf", "-lW", binary)
        interpreters = re.findall(r"Requesting program interpreter: ([^\]]+)", program_headers)
        if interpreters != ["/lib64/ld-linux-x86-64.so.2"]:
            raise ValueError(f"{binary.name} has an unexpected ELF interpreter.")
        dynamic = run("readelf", "-dW", binary)
        if re.search(r"\((?:RPATH|RUNPATH)\)|\(NEEDED\).*\[[^\]]*/", dynamic):
            raise ValueError(f"{binary.name} refers to build-machine library paths.")

    versions = run("readelf", "--version-info", *binaries)
    requirements = re.findall(rf"\bGLIBC_({GLIBC})\b", versions)
    floor = max(requirements, key=lambda value: tuple(map(int, value.split("."))), default=None)
    if floor != record["min_glibc"]:
        raise ValueError("The measured glibc requirement differs from the signed manifest.")

    package = work / "package"
    package.mkdir(mode=0o755)
    usr.rename(package / "usr")
    share = package / "usr/share"
    metainfo = share / "metainfo"
    metainfo.mkdir(mode=0o755)
    # Read the committed XML so local changes cannot silently enter the wrapper.
    (metainfo / f"{APP_ID}.metainfo.xml").write_bytes(run("git", "show", f"{commit}:{METAINFO}", text=False))
    docs = share / "doc/rex-ox"
    license_text = (share / "licenses/rex-ox/LICENSE").read_bytes()
    notices = (docs / "THIRD-PARTY-NOTICES.txt").read_bytes()
    (docs / "copyright").write_bytes(license_text + b"\n\n" + notices)

    run("desktop-file-validate", share / "applications" / f"{APP_ID}.desktop")
    run("appstreamcli", "validate-tree", "--strict", "--no-net", package)
    return package, floor


def dependencies(work, package, floor):
    debian = work / "debian"
    debian.mkdir()
    (debian / "control").write_text(
        "Source: rex-ox\n\nPackage: rex-ox\nArchitecture: amd64\n", encoding="utf-8",
    )
    output = run("dpkg-shlibdeps", "-O", f"-e{package / 'usr/bin/rex-gui'}",
                 f"-e{package / 'usr/bin/rex-tui'}", cwd=work).strip()
    prefix = "shlibs:Depends="
    if not output.startswith(prefix) or "\n" in output:
        raise ValueError("dpkg-shlibdeps did not return a dependency list.")

    relations = output.removeprefix(prefix).split(", ")
    for index, relation in enumerate(relations):
        libc = re.fullmatch(r"libc6 \(>= ([^ )]+)\)", relation)
        if libc:
            comparison = subprocess.run(["dpkg", "--compare-versions", libc[1], "ge", floor], check=False)
            if comparison.returncode == 1:
                relations[index] = f"libc6 (>= {floor})"
            else:
                comparison.check_returncode()
            return ", ".join(relations)
    raise ValueError("dpkg-shlibdeps did not report a versioned libc6 dependency.")


def build(args):
    if run("dpkg", "--print-architecture").strip() != "amd64":
        raise ValueError("Use a native amd64 Debian-family builder.")
    output = args.output.resolve(strict=True)
    if not output.is_dir() or output.is_relative_to((ROOT / "target/release-assets").resolve()):
        raise ValueError("Choose an existing output directory outside target/release-assets.")

    os.umask(0o022)
    with tempfile.TemporaryDirectory(prefix="rex-ox-package-deb-") as scratch:
        work = Path(scratch)
        package, floor = stage_package(args, work)
        shlibs = dependencies(work, package, floor)
        payload = sorted(package.rglob("*"))
        size = sum((path.stat().st_size + 1023) // 1024 if path.is_file() else 1 for path in payload)
        control = package / "DEBIAN"
        control.mkdir()
        with (control / "md5sums").open("w", encoding="utf-8") as sums:
            for path in payload:
                if path.is_file():
                    with path.open("rb") as stream:
                        digest = hashlib.file_digest(stream, lambda: hashlib.md5(usedforsecurity=False))
                    sums.write(f"{digest.hexdigest()}  {path.relative_to(package)}\n")
        template = (ROOT / "packaging/debian/control.in").read_text(encoding="utf-8")
        (control / "control").write_text(
            template.replace("@VERSION@", args.version).replace("@SHLIBS@", shlibs)
            .replace("@INSTALLED_SIZE@", str(size)), encoding="utf-8",
        )

        destination = output / f"rex-ox_{args.version}-1_amd64.deb"
        # Build privately on the output filesystem and publish only the finished file.
        with tempfile.TemporaryDirectory(prefix=".rex-ox-deb-", dir=output) as staging:
            finished = Path(staging) / destination.name
            run("dpkg-deb", "--root-owner-group", "--build", package, finished)
            destination.hardlink_to(finished)
    return destination


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="expected numeric X.Y.Z without a leading v")
    parser.add_argument("archive", type=Path)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("signature", type=Path)
    parser.add_argument("output", type=Path, help="existing output directory")
    parser.add_argument("--allowed-signers", required=True, type=Path)
    args = parser.parse_args()
    try:
        print(build(args))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"package-deb: {error}")


if __name__ == "__main__":
    main()
