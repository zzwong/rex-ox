#!/usr/bin/env python3
"""Sign or verify the repository index files with the archive key.

  sign-repo.py digests DIR
      Print SHA-256 lines for the files to sign, in sha256sum format.
  sign-repo.py sign --secret-key FILE|- --certificate CERT --fingerprint FPR [--expect FILE] DIR
      Sign the index files under DIR in a private GnuPG home, then verify
      the signatures against CERT. With --expect, refuse to sign unless the
      files match the digests in FILE (the output of digests).
  sign-repo.py verify --certificate CERT --fingerprint FPR DIR
      Verify the signatures under DIR against CERT.

DIR may hold only the index files at their paths in the tree. FPR is the
certificate's primary key fingerprint; the signature may come from any of its
signing subkeys. Needs only Python and GnuPG (gpg, gpgv, gpg-agent).
"""

import argparse
from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

# Index file: (clearsigned copy or None, detached signature). build-repo.py's
# SIGNED_INDEXES must name the same index files.
SIGNED = {
    "apt/dists/stable/Release": ("apt/dists/stable/InRelease", "apt/dists/stable/Release.gpg"),
    "rpm/x86_64/repodata/repomd.xml": (None, "rpm/x86_64/repodata/repomd.xml.asc"),
    "rpm/aarch64/repodata/repomd.xml": (None, "rpm/aarch64/repodata/repomd.xml.asc"),
}
FINGERPRINT = re.compile(r"[0-9A-F]{40}")
MAX_KEY_BYTES = 64 * 1024
# Status keywords gpgv prints for a signature it did not accept.
REJECTED = {"BADSIG", "ERRSIG", "EXPSIG", "EXPKEYSIG", "REVKEYSIG", "NO_PUBKEY"}


def run(command, *, home, data=None, check=True):
    env = {"LC_ALL": "C", "GNUPGHOME": str(home), "PATH": os.environ.get("PATH", os.defpath)}
    result = subprocess.run(command, input=data, capture_output=True, env=env,
                            stdin=None if data is not None else subprocess.DEVNULL)
    if check and result.returncode:
        raise ValueError(f"{Path(command[0]).name} failed: {result.stderr.decode(errors='replace').strip()}")
    return result


@contextmanager
def gnupg_home():
    """A private GnuPG home that is deleted, agent included, on exit."""
    home = Path(tempfile.mkdtemp(prefix="rex-ox-gpg-"))
    try:
        yield home
    finally:
        subprocess.run(["gpgconf", "--homedir", str(home), "--kill", "all"], capture_output=True,
                       stdin=subprocess.DEVNULL, env={"LC_ALL": "C", "PATH": os.environ.get("PATH", os.defpath)})
        shutil.rmtree(home, ignore_errors=True)


def gpg(home, *args, data=None):
    return run(["gpg", "--homedir", str(home), "--batch", "--no-tty", "--with-colons", *args], home=home, data=data)


def certificate_fingerprint(certificate, home):
    """Return the primary fingerprint of a certificate that holds exactly one public key."""
    data = Path(certificate).read_bytes()
    listing = gpg(home, "--show-keys", data=data).stdout.decode()
    records = [line.split(":") for line in listing.splitlines()]
    kinds = [record[0] for record in records]
    if kinds.count("pub") != 1 or "sec" in kinds or "ssb" in kinds or kinds[0] != "pub":
        raise ValueError(f"{certificate} must hold exactly one public key and no secret key.")
    return next(record[9] for record in records if record[0] == "fpr")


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


def check_signature(home, ring, fingerprint, label, *args):
    result = run(["gpgv", "--homedir", str(home), "--keyring", str(ring), "--status-fd", "1", *args],
                 home=home, check=False)
    statuses = [line.split()[1:] for line in result.stdout.decode(errors="replace").splitlines()
                if line.startswith("[GNUPG:] ") and len(line.split()) > 1]
    valid = [status for status in statuses if status[0] == "VALIDSIG"]
    # VALIDSIG ends with the primary key's fingerprint.
    if (result.returncode or len(valid) != 1 or valid[0][-1] != fingerprint
            or any(status[0] in REJECTED for status in statuses)):
        raise ValueError(f"{label} did not verify with the archive key.")


def verify_tree(directory, certificate, fingerprint):
    """Check every signature under directory against the certificate."""
    directory = Path(directory)
    with keyring(certificate, fingerprint) as (home, ring):
        for index, (inline, detached) in SIGNED.items():
            data = directory / index
            if inline:
                body = home / "signed-body"
                body.unlink(missing_ok=True)
                check_signature(home, ring, fingerprint, inline, "--output", str(body), str(directory / inline))
                if body.read_bytes() != data.read_bytes():
                    raise ValueError(f"{inline} does not carry the bytes of {index}.")
            check_signature(home, ring, fingerprint, detached, str(directory / detached), str(data))


def digests(directory):
    lines = []
    for index in SIGNED:
        path = Path(directory) / index
        lines.append(f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {index}\n")
    return "".join(lines)


def sign_tree(directory, secret_key, certificate, fingerprint, *, expect=None):
    """Sign the index files under directory with the secret key, then verify against the certificate.

    secret_key is the armored export of the signing subkey. expect, if
    given, is the digests() text approved for these files.
    """
    directory = Path(directory)
    if not 0 < len(secret_key) <= MAX_KEY_BYTES:
        raise ValueError("The secret key is empty or too large.")
    if expect is not None and digests(directory) != expect:
        raise ValueError("The index files differ from the approved digests. Nothing was signed.")
    with gnupg_home() as home:
        gpg(home, "--import", data=secret_key)
        secret = [line.split(":") for line in gpg(home, "--list-secret-keys", "--with-fingerprint").stdout.decode()
                  .splitlines()]
        if not any(record[0] == "fpr" and record[9] == fingerprint for record in secret):
            raise ValueError("The secret key does not belong to the pinned archive key.")
        sign = ("--yes", "--digest-algo", "SHA512", "--local-user", fingerprint)
        for index, (inline, detached) in SIGNED.items():
            source = str(directory / index)
            if inline:
                gpg(home, *sign, "--clearsign", "--output", str(directory / inline), source)
            gpg(home, *sign, "--armor", "--detach-sign", "--output", str(directory / detached), source)
    verify_tree(directory, certificate, fingerprint)
    # The signatures cover the files as they are now; they must still be the approved ones.
    if expect is not None and digests(directory) != expect:
        raise ValueError("The index files changed while they were signed. Discard the signatures.")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    show = commands.add_parser("digests", help="print the digests of the files to sign")
    show.add_argument("directory", type=Path)
    for name in ("sign", "verify"):
        command = commands.add_parser(name)
        command.add_argument("--certificate", type=Path, required=True, help="the archive key's public certificate")
        command.add_argument("--fingerprint", required=True, help="the certificate's primary fingerprint")
        command.add_argument("directory", type=Path)
        if name == "sign":
            command.add_argument("--secret-key", required=True, help="armored secret subkey file, or - for stdin")
            command.add_argument("--expect", type=Path, help="approved output of the digests command")
    args = parser.parse_args()
    try:
        if args.command == "digests":
            sys.stdout.write(digests(args.directory))
        elif args.command == "sign":
            if args.secret_key == "-":
                secret = sys.stdin.buffer.read(MAX_KEY_BYTES + 1)
            else:
                secret = Path(args.secret_key).read_bytes()
            expect = args.expect.read_text() if args.expect else None
            sign_tree(args.directory, secret, args.certificate, args.fingerprint, expect=expect)
            print("Signed and verified " + ", ".join(SIGNED) + ".")
        else:
            verify_tree(args.directory, args.certificate, args.fingerprint)
            print("Verified the signatures on " + ", ".join(SIGNED) + ".")
    except (OSError, ValueError) as error:
        sys.exit(f"sign-repo: {error}")


if __name__ == "__main__":
    main()
