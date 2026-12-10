#!/usr/bin/env python3
"""Sign the package repositories with the archive key, or verify a signed site.

  sign-repo.py digests DIR
      Print SHA-256 lines, in sha256sum format, for the files to sign under
      DIR: apt/dists/stable/Release and the original RPMs at
      rpm/ARCH/NAME.rpm.
  sign-repo.py sign --secret-key FILE|- --expect FILE DIR OUT
      Copy the files under DIR once and refuse to sign unless the copies
      match the approved digests in FILE (the output of digests). Sign the
      RPM copies with rpmsign, index them with createrepo_c at
      rpm/ARCH/Packages/SHA256/NAME.rpm, sign Release and each repomd.xml,
      verify everything against the archive certificate and write the
      signatures, signed RPMs and DNF metadata to OUT, which must not exist.
  sign-repo.py verify SITE
      Verify the APT and DNF signatures under SITE, the signature on every
      RPM, and that the DNF metadata lists exactly the served RPMs.
  sign-repo.py fingerprint
      Check the committed archive certificate against config.json and print
      its primary fingerprint.

The archive certificate is packaging/repo/rex-ox-archive-key.asc, pinned by
archive_key_fingerprint in config.json. --test-key with --certificate and
--fingerprint uses a throwaway key instead; the publishing job must never
pass it. The secret key is an export of signing subkeys only
(gpg --export-secret-subkeys). Needs GnuPG (gpg, gpgv, gpg-agent), and for
RPMs rpmsign, rpmkeys and createrepo_c.
"""

import argparse
from contextlib import ExitStack, contextmanager
from email.utils import parsedate_to_datetime
import gzip
import hashlib
import lzma
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ElementTree

HERE = Path(__file__).resolve().parent
# Isolated Python omits the script directory from its import path.
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

from repo_config import CONFIG, FINGERPRINT, load_config  # noqa: E402

ARCHIVE_KEY = HERE.parent.parent / "packaging" / "repo" / "rex-ox-archive-key.asc"
RELEASE = "apt/dists/stable/Release"
IN_RELEASE = "apt/dists/stable/InRelease"
RELEASE_GPG = "apt/dists/stable/Release.gpg"
ARCHES = ("x86_64", "aarch64")
VERSION = r"(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})"
INPUT = re.compile(rf"{re.escape(RELEASE)}|rpm/(?P<arch>{'|'.join(ARCHES)})/rex-ox-{VERSION}-1\.(?P=arch)\.rpm")
SERVED_RPM = re.compile(rf"Packages/(?P<sha256>[0-9a-f]{{64}})/rex-ox-{VERSION}-1\.(?P<arch>{'|'.join(ARCHES)})\.rpm")
# config.json allows keep up to 10.
MAX_RPMS_PER_ARCH = 10
MAX_KEY_BYTES = 64 * 1024
MAX_INDEX_BYTES = 1024 * 1024
MAX_PACKAGE_BYTES = 512 * 1024 * 1024
# GitHub Pages refuses a site larger than 1 GB.
MAX_SITE_BYTES = 1024 * 1024 * 1024
# Status keywords gpgv prints for a signature it did not accept.
REJECTED = {"BADSIG", "ERRSIG", "EXPSIG", "EXPKEYSIG", "REVKEYSIG", "NO_PUBKEY"}
# rpm 4.18 prints "Header V4 EdDSA/SHA512 Signature, key ID <subkey ID>: OK";
# rpm 6 prints "Header OpenPGP V4 ... signature, key fingerprint: <primary>: OK".
RPM_SIGNATURE = re.compile(r"^\s*Header .*signature, key (?:ID|fingerprint:) ([0-9a-f]+): OK$", re.I | re.M)
RPM_REJECTED = re.compile(r": (BAD|NOKEY|NOTTRUSTED|NOTFOUND)\b")
REPO_NS = {"repo": "http://linux.duke.edu/metadata/repo", "common": "http://linux.duke.edu/metadata/common"}
XML_BASE = "{http://www.w3.org/XML/1998/namespace}base"


def tool_env(home):
    # HOME keeps the user's ~/.rpmmacros away from rpmsign and rpmkeys.
    return {"LC_ALL": "C", "TZ": "UTC", "GNUPGHOME": str(home), "HOME": str(home),
            "PATH": os.environ.get("PATH", os.defpath)}


def run(command, *, home, data=None, check=True):
    result = subprocess.run(command, input=data, capture_output=True, env=tool_env(home),
                            stdin=None if data is not None else subprocess.DEVNULL)
    if check and result.returncode:
        raise ValueError(f"{Path(command[0]).name} failed: {result.stderr.decode(errors='replace').strip()}")
    return result


@contextmanager
def gnupg_home():
    """A private GnuPG home that is deleted, agent and socket directory included, on exit."""
    home = Path(tempfile.mkdtemp(prefix="rex-ox-gpg-"))
    try:
        yield home
    finally:
        try:
            for action in (("--kill", "all"), ("--remove-socketdir",)):
                try:
                    subprocess.run(["gpgconf", "--homedir", str(home), *action], capture_output=True,
                                   stdin=subprocess.DEVNULL, env=tool_env(home))
                except OSError:
                    pass
        finally:
            shutil.rmtree(home, ignore_errors=True)


def gpg(home, *args, data=None):
    return run(["gpg", "--homedir", str(home), "--batch", "--no-tty", "--with-colons", *args], home=home, data=data)


def colon_records(text):
    """Split gpg --with-colons output, padded so every documented field can be read."""
    return [(line.split(":") + [""] * 21)[:max(21, line.count(":") + 1)] for line in text.splitlines()]


def signing_subkeys(records, kind):
    """Return the fingerprints of the usable signing subkeys among records of kind "sub" or "ssb"."""
    found, current = [], None
    for record in records:
        if record[0] in ("sub", "ssb"):
            # Field 2 is "r" or "e" for a revoked or expired key; field 15 is "#" for a secret stub.
            usable = (record[0] == kind and "s" in record[11] and record[1] not in ("r", "e")
                      and (kind == "sub" or record[14] != "#"))
            current = record if usable else None
        elif record[0] == "fpr" and current is not None:
            found.append(record[9])
            current = None
    return found


def certificate_fingerprint(certificate, home):
    """Return the primary fingerprint of a certificate that holds exactly one public key."""
    records = colon_records(gpg(home, "--show-keys", data=Path(certificate).read_bytes()).stdout.decode())
    kinds = [record[0] for record in records]
    if not kinds or kinds[0] != "pub" or kinds.count("pub") != 1 or "sec" in kinds or "ssb" in kinds:
        raise ValueError(f"{certificate} must hold exactly one public key and no secret key.")
    if len(records) < 2 or records[1][0] != "fpr" or not FINGERPRINT.fullmatch(records[1][9]):
        raise ValueError(f"GnuPG listed no fingerprint for the primary key in {certificate}.")
    return records[1][9]


def pinned_key(certificate=None, fingerprint=None, *, test_key=False):
    """Return the (certificate, fingerprint) to sign and verify with.

    Without test_key, only the committed archive certificate and the
    fingerprint in config.json are accepted.
    """
    if test_key:
        if certificate is None or fingerprint is None:
            raise ValueError("--test-key needs --certificate and --fingerprint.")
        return Path(certificate), fingerprint
    pinned = load_config(CONFIG)["archive_key_fingerprint"]
    if pinned is None or not ARCHIVE_KEY.is_file():
        raise ValueError("No archive key is pinned yet: commit the certificate and its fingerprint in config.json.")
    if certificate is not None and Path(certificate).resolve() != ARCHIVE_KEY.resolve():
        raise ValueError(f"Use the committed archive certificate, {ARCHIVE_KEY.name}, or pass --test-key.")
    if fingerprint is not None and fingerprint != pinned:
        raise ValueError("The fingerprint differs from config.json. Pass --test-key for a throwaway key.")
    return ARCHIVE_KEY, pinned


@contextmanager
def keyring(certificate, fingerprint):
    """Yield a GnuPG home, a gpgv keyring and an RPM database that hold only the certificate."""
    if not FINGERPRINT.fullmatch(fingerprint or ""):
        raise ValueError("Give the archive key's primary fingerprint as 40 uppercase hexadecimal digits.")
    with gnupg_home() as home:
        actual = certificate_fingerprint(certificate, home)
        if actual != fingerprint:
            raise ValueError(f"{certificate} has fingerprint {actual}, not the pinned {fingerprint}.")
        gpg(home, "--import", data=Path(certificate).read_bytes())
        path = home / "archive-keyring.gpg"
        gpg(home, "--output", str(path), "--export", fingerprint)
        yield home, path


def check_signature(home, ring, fingerprint, label, signature, data, *, clearsigned=False):
    """Verify signature over the data bytes; for a clearsigned file, check it carries exactly data."""
    signed = home / "signature"
    signed.write_bytes(signature)
    body = home / "body"
    body.unlink(missing_ok=True)
    args = ["--output", str(body), str(signed)] if clearsigned else [str(signed), "-"]
    result = run(["gpgv", "--homedir", str(home), "--keyring", str(ring), "--status-fd", "1", *args],
                 home=home, data=None if clearsigned else data, check=False)
    statuses = [line.split()[1:] for line in result.stdout.decode(errors="replace").splitlines()
                if line.startswith("[GNUPG:] ") and len(line.split()) > 1]
    valid = [status for status in statuses if status[0] == "VALIDSIG"]
    # VALIDSIG ends with the primary key's fingerprint.
    if (result.returncode or len(valid) != 1 or valid[0][-1] != fingerprint
            or any(status[0] in REJECTED for status in statuses)):
        raise ValueError(f"{label} did not verify with the archive key.")
    if clearsigned and body.read_bytes() != data:
        raise ValueError(f"{label} does not carry the bytes of the signed index.")


def rpm_database(home, certificate):
    """Return an RPM database in home that trusts only the certificate."""
    database = home / "rpmdb"
    database.mkdir()
    # rpm 6 can keep keys outside the database; _keyring is ignored by rpm 4.18.
    run(["rpmkeys", "--define", "_keyring rpmdb", "--dbpath", str(database), "--import", str(certificate)], home=home)
    return database


def check_rpm_signature(home, database, fingerprint, subkeys, label, path):
    """Require a valid archive key signature on the RPM, not just intact digests."""
    result = run(["rpmkeys", "--define", "_keyring rpmdb", "--dbpath", str(database), "--checksig", "--verbose",
                  str(path)], home=home, check=False)
    output = result.stdout.decode(errors="replace")
    keys = [key.upper() for key in RPM_SIGNATURE.findall(output)]
    if (result.returncode or not keys or RPM_REJECTED.search(output)
            or not all(key == fingerprint or any(len(key) >= 8 and sub.endswith(key) for sub in subkeys)
                       for key in keys)):
        raise ValueError(f"{label} has no valid signature from the archive key.")


def read_file(directory, path, limit):
    full = Path(directory) / path
    if full.is_symlink() or not full.is_file():
        raise ValueError(f"{path} is missing.")
    data = full.read_bytes()
    if not 0 < len(data) <= limit:
        raise ValueError(f"{path} is empty or too large.")
    return data


def copy_file(source, target, limit):
    """Return the SHA-256 of a regular file that is not a link and holds at most limit bytes.

    With a target, also copy it there; the digest is of the bytes copied.
    """
    digest, size = hashlib.sha256(), 0
    descriptor = os.open(source, os.O_RDONLY | os.O_NOFOLLOW)
    with ExitStack() as files:
        stream = files.enter_context(open(descriptor, "rb"))
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError(f"{source} is not a regular file.")
        copy = None
        if target is not None:
            target.parent.mkdir(parents=True, exist_ok=True)
            copy = files.enter_context(open(target, "xb"))
        while chunk := stream.read(1 << 20):
            size += len(chunk)
            if size > limit:
                raise ValueError(f"{source} is too large.")
            digest.update(chunk)
            if copy is not None:
                copy.write(chunk)
    if not size:
        raise ValueError(f"{source} is empty.")
    return digest.hexdigest()


def input_files(directory):
    """Return the paths of the files to sign under directory, refusing anything else."""
    root = Path(directory)
    paths = []
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root).as_posix()
        if path.is_symlink() or not (path.is_dir() or path.is_file()):
            raise ValueError(f"{relative} is not a regular file or directory.")
        if path.is_file():
            if not INPUT.fullmatch(relative):
                raise ValueError(f"{relative} is not a file the repository signs.")
            paths.append(relative)
    if RELEASE not in paths:
        raise ValueError(f"{RELEASE} is missing.")
    for arch in ARCHES:
        if sum(path.startswith(f"rpm/{arch}/") for path in paths) > MAX_RPMS_PER_ARCH:
            raise ValueError(f"More than {MAX_RPMS_PER_ARCH} {arch} RPMs to sign.")
    return paths


def limit(path):
    return MAX_INDEX_BYTES if path == RELEASE else MAX_PACKAGE_BYTES


def digests(directory):
    """Return the files to sign under directory in sha256sum format."""
    return "".join(f"{copy_file(Path(directory) / path, None, limit(path))}  {path}\n"
                   for path in input_files(directory))


def check_secret_key(home, fingerprint):
    """Require a subkey-only export of the pinned key and return its one signing subkey's fingerprint."""
    records = colon_records(gpg(home, "--list-secret-keys", "--with-fingerprint",
                                "--with-subkey-fingerprints").stdout.decode())
    primaries = [index for index, record in enumerate(records) if record[0] == "sec"]
    if len(primaries) != 1 or primaries[0] + 1 >= len(records) or records[primaries[0] + 1][0] != "fpr":
        raise ValueError("GnuPG listed no single primary key with a fingerprint in the secret key.")
    if records[primaries[0] + 1][9] != fingerprint:
        raise ValueError("The secret key does not belong to the pinned archive key.")
    # Field 15 is "#" when only a stub of the secret key is present.
    if records[primaries[0]][14] != "#":
        raise ValueError("The secret key holds the primary key. Export only the signing subkey.")
    subkeys = signing_subkeys(records, "ssb")
    if len(subkeys) != 1:
        raise ValueError("The secret key must hold exactly one usable signing subkey.")
    return subkeys[0]


def release_epoch(release):
    """The Release Date, which also stamps the DNF metadata so both move forward together."""
    for line in release.decode("utf-8").splitlines():
        if line.startswith("Date: "):
            return int(parsedate_to_datetime(line.removeprefix("Date: ")).timestamp())
    raise ValueError(f"{RELEASE} has no Date.")


def createrepo(repository, epoch):
    # createrepo_c stamps primary.xml with each RPM's mtime and repomd.xml with
    # the wall clock unless told otherwise, and ignores SOURCE_DATE_EPOCH.
    # 0.x also writes sqlite databases with build-time content by default.
    result = subprocess.run(["createrepo_c", "--quiet", "--no-database", "--checksum", "sha256",
                             "--revision", str(epoch), "--set-timestamp-to-revision", str(repository)],
                            capture_output=True, stdin=subprocess.DEVNULL,
                            env={"LC_ALL": "C", "TZ": "UTC", "PATH": os.environ.get("PATH", os.defpath)})
    if result.returncode:
        raise ValueError(f"createrepo_c failed: {result.stderr.decode(errors='replace').strip()}")


def rpmsign(home, subkey, path):
    gpg_path = shutil.which("gpg")
    if gpg_path is None:
        raise ValueError("gpg is not on PATH.")
    # Debian's rpm defaults to gpg2, which Ubuntu no longer ships.
    run(["rpmsign", "--define", f"__gpg {gpg_path}", "--define", f"_gpg_path {home}",
         "--define", f"_gpg_name {subkey}!", "--define", "_gpg_sign_cmd_extra_args --batch",
         "--addsign", str(path)], home=home)


def sign_tree(directory, out, secret_key, certificate, fingerprint, *, expect):
    """Sign copies of the files under directory and write the signed repository files to out.

    secret_key is the armored export of the signing subkey. expect is the
    digests() text approved for these files; the copies checked against it
    are the bytes signed. An architecture without RPMs gets no DNF tree.
    """
    if not 0 < len(secret_key) <= MAX_KEY_BYTES:
        raise ValueError("The secret key is empty or too large.")
    out = Path(out)
    if out.exists() or out.is_symlink():
        raise ValueError(f"{out} already exists. Choose a new output directory.")
    paths = input_files(directory)
    partial = Path(tempfile.mkdtemp(prefix=f".{out.name}.", dir=out.parent))
    try:
        private = partial / "inputs"
        approved = "".join(f"{copy_file(Path(directory) / path, private / path, limit(path))}  {path}\n"
                           for path in paths)
        if approved != expect:
            raise ValueError("The files to sign differ from the approved digests. Nothing was signed.")
        release = (private / RELEASE).read_bytes()
        epoch = release_epoch(release)
        site = partial / "site"
        arches = [arch for arch in ARCHES if any(path.startswith(f"rpm/{arch}/") for path in paths)]
        with gnupg_home() as home:
            gpg(home, "--import", data=secret_key)
            subkey = check_secret_key(home, fingerprint)
            sign = ("--yes", "--local-user", f"{subkey}!", "--output", "-")
            for path, data in ((IN_RELEASE, gpg(home, *sign, "--digest-algo", "SHA512", "--clearsign", data=release)),
                               (RELEASE_GPG, gpg(home, *sign, "--digest-algo", "SHA512", "--armor", "--detach-sign",
                                                 data=release))):
                (site / path).parent.mkdir(parents=True, exist_ok=True)
                (site / path).write_bytes(data.stdout)
            for arch in arches:
                repository = site / "rpm" / arch
                for package in sorted((private / "rpm" / arch).iterdir()):
                    rpmsign(home, subkey, package)
                    digest = hashlib.sha256(package.read_bytes()).hexdigest()
                    served = repository / "Packages" / digest / package.name
                    served.parent.mkdir(parents=True)
                    package.rename(served)
                    os.utime(served, (epoch, epoch))
                createrepo(repository, epoch)
                repomd = (repository / "repodata/repomd.xml").read_bytes()
                signature = gpg(home, *sign, "--digest-algo", "SHA512", "--armor", "--detach-sign", data=repomd)
                (repository / "repodata/repomd.xml.asc").write_bytes(signature.stdout)
        verify_tree(site, certificate, fingerprint, release=release, arches=arches)
        for folder in [site, *(path for path in site.rglob("*") if path.is_dir())]:
            folder.chmod(0o755)
        for path in site.rglob("*"):
            if path.is_file():
                path.chmod(0o644)
        site.rename(out)
    finally:
        shutil.rmtree(partial, ignore_errors=True)


def committed_fingerprint():
    """Check the committed archive certificate against config.json and return its fingerprint."""
    certificate, fingerprint = pinned_key()
    with keyring(certificate, fingerprint):
        return fingerprint


def decompress(name, data):
    if name.endswith(".gz"):
        return gzip.decompress(data)
    if name.endswith(".xz"):
        return lzma.decompress(data)
    if name.endswith(".zst"):
        try:
            # Python 3.14 adds this module; ty checks against the 3.11 floor.
            from compression import zstd  # ty: ignore[import-not-found]
        except ImportError:
            try:
                result = subprocess.run(["zstd", "-dcq"], input=data, capture_output=True)
            except FileNotFoundError:
                raise ValueError("Reading zstd metadata needs Python 3.14 or the zstd command.") from None
            if result.returncode:
                raise ValueError(f"zstd could not read {name}.")
            return result.stdout
        return zstd.decompress(data)
    raise ValueError(f"Unknown compression for {name}.")


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        while chunk := stream.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def metadata_files(repository, repomd):
    """Return {href: sha256} for the metadata repomd.xml lists and the packages primary.xml lists."""
    root = ElementTree.fromstring(repomd)
    metadata, primary = {}, None
    for data in root.findall("repo:data", REPO_NS):
        location, checksum = data.find("repo:location", REPO_NS), data.find("repo:checksum", REPO_NS)
        if location is None or checksum is None or checksum.get("type") != "sha256" or location.get(XML_BASE):
            raise ValueError(f"{repository}/repodata/repomd.xml lists metadata without a local SHA-256 location.")
        href = location.get("href") or ""
        if not re.fullmatch(r"repodata/[\w.-]+", href) or href in metadata:
            raise ValueError(f"{repository}/repodata/repomd.xml lists an unexpected file {href!r}.")
        if sha256_file(repository / href) != checksum.text:
            raise ValueError(f"{repository}/{href} differs from repomd.xml.")
        metadata[href] = checksum.text
        if data.get("type") == "primary":
            if primary is not None:
                raise ValueError(f"{repository}/repodata/repomd.xml names more than one primary file.")
            primary = href
    if primary is None:
        raise ValueError(f"{repository}/repodata/repomd.xml names no primary file.")
    packages = {}
    for package in ElementTree.fromstring(decompress(primary, (repository / primary).read_bytes())).findall(
            "common:package", REPO_NS):
        checksum, location = package.find("common:checksum", REPO_NS), package.find("common:location", REPO_NS)
        if (checksum is None or location is None or checksum.get("type") != "sha256"
                or location.get(XML_BASE) or (location.get("href") or "") in packages):
            raise ValueError(f"{repository}/{primary} lists a package without a unique local SHA-256 location.")
        packages[location.get("href") or ""] = checksum.text
    return metadata, packages


def verify_repository(home, ring, database, fingerprint, subkeys, site, arch):
    """Check one architecture's DNF tree: signed repomd.xml, and exactly the signed RPMs it lists."""
    repository = Path(site) / "rpm" / arch
    repomd = read_file(site, f"rpm/{arch}/repodata/repomd.xml", MAX_INDEX_BYTES)
    check_signature(home, ring, fingerprint, f"rpm/{arch}/repodata/repomd.xml.asc",
                    read_file(site, f"rpm/{arch}/repodata/repomd.xml.asc", MAX_INDEX_BYTES), repomd)
    metadata, packages = metadata_files(repository, repomd)
    if not packages:
        raise ValueError(f"rpm/{arch} lists no packages.")
    for href, checksum in packages.items():
        match = SERVED_RPM.fullmatch(href)
        if match is None or match["arch"] != arch or match["sha256"] != checksum:
            raise ValueError(f"rpm/{arch} lists a package at {href!r}, not at its own digest.")
        if sha256_file(repository / href) != checksum:
            raise ValueError(f"rpm/{arch}/{href} differs from the digest the metadata lists.")
        check_rpm_signature(home, database, fingerprint, subkeys, f"rpm/{arch}/{href}", repository / href)
    if any(path.is_symlink() for path in repository.rglob("*")):
        raise ValueError(f"rpm/{arch} holds a symbolic link.")
    served = {path.relative_to(repository).as_posix() for path in repository.rglob("*") if not path.is_dir()}
    expected = {"repodata/repomd.xml", "repodata/repomd.xml.asc", *metadata, *packages}
    if served != expected:
        raise ValueError(f"rpm/{arch} serves files its metadata does not list: {', '.join(sorted(served - expected))}."
                         if served - expected else f"rpm/{arch} is missing {', '.join(sorted(expected - served))}.")


def verify_tree(site, certificate, fingerprint, *, release=None, arches=ARCHES):
    """Check the APT signatures and each architecture's DNF tree under site against the certificate.

    release defaults to the Release file in site.
    """
    release = read_file(site, RELEASE, MAX_INDEX_BYTES) if release is None else release
    with keyring(certificate, fingerprint) as (home, ring):
        check_signature(home, ring, fingerprint, IN_RELEASE, read_file(site, IN_RELEASE, MAX_INDEX_BYTES),
                        release, clearsigned=True)
        check_signature(home, ring, fingerprint, RELEASE_GPG, read_file(site, RELEASE_GPG, MAX_INDEX_BYTES), release)
        if arches:
            subkeys = signing_subkeys(colon_records(gpg(home, "--list-keys", "--with-subkey-fingerprints",
                                                        fingerprint).stdout.decode()), "sub")
            database = rpm_database(home, certificate)
            for arch in arches:
                verify_repository(home, ring, database, fingerprint, subkeys, site, arch)


def site_bytes(site):
    total = sum(path.stat().st_size for path in Path(site).rglob("*") if path.is_file())
    if total > MAX_SITE_BYTES:
        raise ValueError(f"The site holds {total} bytes, more than GitHub Pages serves.")
    return total


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    show = commands.add_parser("digests", help="print the digests of the files to sign")
    show.add_argument("directory", type=Path)
    commands.add_parser("fingerprint", help="check the committed archive certificate and print its fingerprint")
    for name in ("sign", "verify"):
        command = commands.add_parser(name)
        command.add_argument("--test-key", action="store_true",
                             help="use the throwaway key given by --certificate and --fingerprint")
        command.add_argument("--certificate", type=Path, help="public certificate (default: the archive key)")
        command.add_argument("--fingerprint", help="primary fingerprint (default: config.json)")
        command.add_argument("directory", type=Path)
        if name == "sign":
            command.add_argument("out", type=Path)
            command.add_argument("--secret-key", required=True, help="armored secret subkey file, or - for stdin")
            command.add_argument("--expect", type=Path, required=True, help="approved output of the digests command")
    args = parser.parse_args()
    try:
        if args.command == "digests":
            sys.stdout.write(digests(args.directory))
            return
        if args.command == "fingerprint":
            print(committed_fingerprint())
            return
        certificate, fingerprint = pinned_key(args.certificate, args.fingerprint, test_key=args.test_key)
        if args.command == "sign":
            if args.secret_key == "-":
                secret = sys.stdin.buffer.read(MAX_KEY_BYTES + 1)
            else:
                secret = Path(args.secret_key).read_bytes()
            sign_tree(args.directory, args.out, secret, certificate, fingerprint, expect=args.expect.read_text())
            print(f"Signed and verified the repository files in {args.out}.")
        else:
            verify_tree(args.directory, certificate, fingerprint)
            print(f"Verified the APT and DNF signatures and every RPM in {args.directory} "
                  f"({site_bytes(args.directory)} bytes).")
    except (OSError, ValueError) as error:
        sys.exit(f"sign-repo: {error}")


if __name__ == "__main__":
    main()
