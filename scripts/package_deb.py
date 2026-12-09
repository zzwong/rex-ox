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
CONTROL = "packaging/debian/control.in"
ARCH = "x86_64"
NATIVE_ARCHES = {
    "x86_64": ("amd64", "/lib64/ld-linux-x86-64.so.2"),
    "aarch64": ("arm64", "/lib/ld-linux-aarch64.so.1"),
}


def run(*command, cwd=ROOT, text=True):
    # Resolve libraries against the disposable builder's package inventory.
    env = dict(os.environ, LC_ALL="C")
    env.pop("LD_LIBRARY_PATH", None)
    return subprocess.check_output(command, cwd=cwd, env=env, text=text)


def committed_file(source, commit, path):
    return run("git", "--no-replace-objects", "show", f"{commit}:{path}", cwd=source, text=False)


def signed_inputs(args):
    manifest = verify_manifest(args.manifest, args.signature, args.allowed_signers,
                               version=args.version, arch=ARCH)
    commit = run("git", "rev-parse", "HEAD").strip()
    if commit != manifest["commit"]:
        raise ValueError("Check out the commit recorded in the signed manifest.")
    return commit, asset_record(manifest, "tar")


def stage_package(work, *, source, commit, version, archive, record, arch=ARCH):
    # The caller controls the tarball through both reads. Never reopen its path.
    with open_regular(archive) as stream:
        try:
            verify_asset(stream, archive.name, record)
        except ValueError as error:
            message = str(error).replace("signed package record", "expected tarball name")
            message = message.replace("signed manifest", "expected checksum")
            raise ValueError(message) from None
        usr = stage_payload(stream, work, version=version, arch=arch)

    binaries = [usr / "bin" / name for name in ("rex-gui", "rex-tui")]
    for binary in binaries:
        program_headers = run("readelf", "-lW", binary)
        interpreters = re.findall(r"Requesting program interpreter: ([^\]]+)", program_headers)
        if interpreters != [NATIVE_ARCHES[arch][1]]:
            raise ValueError(f"{binary.name} has an unexpected ELF interpreter.")
        dynamic = run("readelf", "-dW", binary)
        if re.search(r"\((?:RPATH|RUNPATH)\)|\(NEEDED\).*\[[^\]]*/", dynamic):
            raise ValueError(f"{binary.name} refers to build-machine library paths.")

    versions = run("readelf", "--version-info", *binaries)
    requirements = re.findall(rf"\bGLIBC_({GLIBC})\b", versions)
    floor = max(requirements, key=lambda value: tuple(map(int, value.split("."))), default=None)
    if floor != record["min_glibc"]:
        raise ValueError(f"The measured glibc requirement differs from the expected floor: "
                         f"measured {floor or 'no floor'}, expected {record['min_glibc']}.")

    package = work / "package"
    package.mkdir(mode=0o755)
    usr.rename(package / "usr")
    share = package / "usr/share"
    metainfo = share / "metainfo"
    metainfo.mkdir(mode=0o755)
    # Use metadata from the tar producer, not the wrapper checkout or working tree.
    (metainfo / f"{APP_ID}.metainfo.xml").write_bytes(committed_file(source, commit, METAINFO))
    docs = share / "doc/rex-ox"
    license_text = (share / "licenses/rex-ox/LICENSE").read_bytes()
    notices = (docs / "THIRD-PARTY-NOTICES.txt").read_bytes()
    (docs / "copyright").write_bytes(license_text + b"\n\n" + notices)

    run("desktop-file-validate", share / "applications" / f"{APP_ID}.desktop")
    run("appstreamcli", "validate-tree", "--strict", "--no-net", package)
    return package, floor


def dependencies(work, package, floor, *, deb_arch="amd64"):
    debian = work / "debian"
    debian.mkdir()
    (debian / "control").write_text(
        f"Source: rex-ox\n\nPackage: rex-ox\nArchitecture: {deb_arch}\n", encoding="utf-8",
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


def wrap(*, source, commit, version, archive, record, output, arch=ARCH):
    host = os.uname()
    if arch not in NATIVE_ARCHES:
        raise ValueError("Use a native amd64 or arm64 Debian-family builder.")
    deb_arch, _ = NATIVE_ARCHES[arch]
    if (host.sysname != "Linux" or host.machine != arch
            or run("dpkg", "--print-architecture").strip() != deb_arch):
        raise ValueError(f"Use a native {deb_arch} Debian-family builder.")
    output = output.resolve(strict=True)
    if not output.is_dir() or any(output.is_relative_to((checkout / "target/release-assets").resolve())
                                  for checkout in (ROOT, source)):
        raise ValueError("Choose an existing output directory outside target/release-assets.")

    with tempfile.TemporaryDirectory(prefix="rex-ox-package-deb-") as scratch:
        work = Path(scratch)
        package, floor = stage_package(work, source=source, commit=commit, version=version,
                                       archive=archive, record=record, arch=arch)
        shlibs = dependencies(work, package, floor, deb_arch=deb_arch)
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
        template = committed_file(source, commit, CONTROL).decode("utf-8")
        metadata = (template.replace("@VERSION@", version).replace("@SHLIBS@", shlibs)
                    .replace("@ARCHITECTURE@", deb_arch).replace("@INSTALLED_SIZE@", str(size)))
        if re.findall(r"^Architecture: (.*)$", metadata, re.MULTILINE) != [deb_arch]:
            raise ValueError(f"The committed control template must produce Architecture: {deb_arch}.")
        (control / "control").write_text(metadata, encoding="utf-8")

        destination = output / f"rex-ox_{version}-1_{deb_arch}.deb"
        # Build privately on the output filesystem and publish only the finished file.
        with tempfile.TemporaryDirectory(prefix=".rex-ox-deb-", dir=output) as staging:
            finished = Path(staging) / destination.name
            run("dpkg-deb", "--root-owner-group", "--build", package, finished)
            destination.hardlink_to(finished)
    return destination


def build(args):
    commit, record = signed_inputs(args)
    return wrap(source=ROOT, commit=commit, version=args.version, archive=args.archive, record=record,
                output=args.output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("version", help="expected numeric X.Y.Z without a leading v")
    parser.add_argument("archive", type=Path)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("signature", type=Path)
    parser.add_argument("output", type=Path, help="existing output directory")
    parser.add_argument("--allowed-signers", required=True, type=Path)
    args = parser.parse_args()
    os.umask(0o022)
    try:
        print(build(args))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"package-deb: {error}")


if __name__ == "__main__":
    main()
