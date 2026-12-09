#!/usr/bin/env python3
"""Sign or verify the repository index files with the archive key.

  sign-repo.py digests DIR
      Print SHA-256 lines for the files to sign, in sha256sum format.
  sign-repo.py sign --secret-key FILE|- --expect FILE DIR
      Read each index file once, refuse to sign unless it matches the
      approved digests in FILE (the output of digests), sign those bytes in
      a private GnuPG home, verify the signatures against the archive
      certificate and write them under DIR.
  sign-repo.py verify DIR
      Verify the signatures under DIR against the archive certificate.
  sign-repo.py fingerprint
      Check the committed archive certificate against config.json and print
      its primary fingerprint.

The archive certificate is packaging/repo/rex-ox-archive-key.asc, pinned by
archive_key_fingerprint in config.json. --test-key with --certificate and
--fingerprint uses a throwaway key instead; the publishing job must never
pass it. DIR may hold only the index files at their paths in the tree. The
secret key is an export of signing subkeys only (gpg --export-secret-subkeys).
Needs only Python and GnuPG (gpg, gpgv, gpg-agent).
"""

import argparse
from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
# Isolated Python omits the script directory from its import path.
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

from repo_config import CONFIG, FINGERPRINT, load_config  # noqa: E402

ARCHIVE_KEY = HERE.parent.parent / "packaging" / "repo" / "rex-ox-archive-key.asc"
# Index file: (clearsigned copy or None, detached signature). build-repo.py's
# SIGNED_INDEXES must name the same index files.
SIGNED = {
    "apt/dists/stable/Release": ("apt/dists/stable/InRelease", "apt/dists/stable/Release.gpg"),
    "rpm/x86_64/repodata/repomd.xml": (None, "rpm/x86_64/repodata/repomd.xml.asc"),
    "rpm/aarch64/repodata/repomd.xml": (None, "rpm/aarch64/repodata/repomd.xml.asc"),
}
MAX_KEY_BYTES = 64 * 1024
MAX_INDEX_BYTES = 1024 * 1024
# Status keywords gpgv prints for a signature it did not accept.
REJECTED = {"BADSIG", "ERRSIG", "EXPSIG", "EXPKEYSIG", "REVKEYSIG", "NO_PUBKEY"}


def tool_env(home):
    return {"LC_ALL": "C", "GNUPGHOME": str(home), "PATH": os.environ.get("PATH", os.defpath)}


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
    """Yield a gpgv keyring holding only the certificate, after checking its fingerprint."""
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
    """Verify signature over the data bytes; for a clearsigned file, return its body."""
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


def check_signatures(indexes, signatures, certificate, fingerprint):
    """Check {path: bytes} signatures over {index: bytes} against the certificate."""
    with keyring(certificate, fingerprint) as (home, ring):
        for index, (inline, detached) in SIGNED.items():
            if inline:
                check_signature(home, ring, fingerprint, inline, signatures[inline], indexes[index], clearsigned=True)
            check_signature(home, ring, fingerprint, detached, signatures[detached], indexes[index])


def read_file(directory, path, limit):
    full = Path(directory) / path
    if full.is_symlink() or not full.is_file():
        raise ValueError(f"{path} is missing.")
    data = full.read_bytes()
    if not 0 < len(data) <= limit:
        raise ValueError(f"{path} is empty or too large.")
    return data


def read_indexes(directory):
    return {index: read_file(directory, index, MAX_INDEX_BYTES) for index in SIGNED}


def digests(indexes):
    return "".join(f"{hashlib.sha256(data).hexdigest()}  {index}\n" for index, data in indexes.items())


def check_secret_key(home, fingerprint):
    """Require a subkey-only export: the primary is a stub, a signing subkey is present."""
    records = colon_records(gpg(home, "--list-secret-keys", "--with-fingerprint").stdout.decode())
    primaries = [index for index, record in enumerate(records) if record[0] == "sec"]
    if len(primaries) != 1 or primaries[0] + 1 >= len(records) or records[primaries[0] + 1][0] != "fpr":
        raise ValueError("GnuPG listed no single primary key with a fingerprint in the secret key.")
    if records[primaries[0] + 1][9] != fingerprint:
        raise ValueError("The secret key does not belong to the pinned archive key.")
    # Field 15 is "#" when only a stub of the secret key is present.
    if records[primaries[0]][14] != "#":
        raise ValueError("The secret key holds the primary key. Export only the signing subkey.")
    if not any(record[0] == "ssb" and "s" in record[11] and record[14] != "#" for record in records):
        raise ValueError("The secret key holds no signing subkey.")


def sign_tree(directory, secret_key, certificate, fingerprint, *, expect):
    """Sign the index files under directory and write the verified signatures beside them.

    secret_key is the armored export of the signing subkey. expect is the
    digests() text approved for these files; the bytes read for that check
    are the bytes signed and verified.
    """
    if not 0 < len(secret_key) <= MAX_KEY_BYTES:
        raise ValueError("The secret key is empty or too large.")
    indexes = read_indexes(directory)
    if digests(indexes) != expect:
        raise ValueError("The index files differ from the approved digests. Nothing was signed.")
    signatures = {}
    with gnupg_home() as home:
        gpg(home, "--import", data=secret_key)
        check_secret_key(home, fingerprint)
        sign = ("--yes", "--digest-algo", "SHA512", "--local-user", fingerprint, "--output", "-")
        for index, (inline, detached) in SIGNED.items():
            if inline:
                signatures[inline] = gpg(home, *sign, "--clearsign", data=indexes[index]).stdout
            signatures[detached] = gpg(home, *sign, "--armor", "--detach-sign", data=indexes[index]).stdout
    check_signatures(indexes, signatures, certificate, fingerprint)
    for path, data in signatures.items():
        target = Path(directory) / path
        partial = target.with_name(target.name + ".partial")
        partial.unlink(missing_ok=True)
        partial.write_bytes(data)
        partial.replace(target)


def committed_fingerprint():
    """Check the committed archive certificate against config.json and return its fingerprint."""
    certificate, fingerprint = pinned_key()
    with keyring(certificate, fingerprint):
        return fingerprint


def verify_tree(directory, certificate, fingerprint):
    """Check every signature under directory against the certificate."""
    signatures = {path: read_file(directory, path, MAX_INDEX_BYTES)
                  for pair in SIGNED.values() for path in pair if path}
    check_signatures(read_indexes(directory), signatures, certificate, fingerprint)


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
            command.add_argument("--secret-key", required=True, help="armored secret subkey file, or - for stdin")
            command.add_argument("--expect", type=Path, required=True, help="approved output of the digests command")
    args = parser.parse_args()
    try:
        if args.command == "digests":
            sys.stdout.write(digests(read_indexes(args.directory)))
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
            sign_tree(args.directory, secret, certificate, fingerprint, expect=args.expect.read_text())
            print("Signed and verified " + ", ".join(SIGNED) + ".")
        else:
            verify_tree(args.directory, certificate, fingerprint)
            print("Verified the signatures on " + ", ".join(SIGNED) + ".")
    except (OSError, ValueError) as error:
        sys.exit(f"sign-repo: {error}")


if __name__ == "__main__":
    main()
