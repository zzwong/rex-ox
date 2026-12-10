#!/usr/bin/env python3
"""Check apt and dnf against a signed repository in rootless Podman containers.

  test-repo-upgrades.py [--distro NAME]... [--results FILE]
      Build two generations of the repository from synthetic packages with
      build-repo.py (only the Cosign calls stubbed, as in
      test-package-repo.py), sign them with sign-repo.py --test-key and a
      throwaway key, serve them on loopback and run every case on Debian 13,
      Ubuntu 24.04 and Fedora 44 for this machine's architecture. The
      containers need no distribution mirror.
  test-repo-upgrades.py --tree DIR [--certificate FILE] [--distro NAME]...
      Serve a rehearsed site, such as the artifact of the repository
      rehearsal workflow, and run the cases that one signed generation
      allows. The certificate defaults to DIR/rex-ox-archive-key.asc. The
      containers install dependencies from their distribution mirrors, and
      dnf downloads the RPMs from GitHub Releases as the site directs.

Prints a table of cases by distribution and exits non-zero if any case
fails. Needs rootless Podman, network access to pull the pinned images, and
GnuPG. The synthetic build also needs dpkg-deb, rpmbuild and createrepo_c;
without them it runs in the pinned Fedora image, which installs them from
the Fedora mirrors.
"""

import argparse
from contextlib import ExitStack, contextmanager
from datetime import datetime, timedelta, timezone
from fnmatch import fnmatchcase
from functools import partial
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import itertools
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import threading
from typing import NamedTuple
from unittest.mock import patch
from urllib.parse import unquote, urlsplit
import xml.etree.ElementTree as ElementTree

SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
SIGN_REPO = SCRIPTS / "repo" / "sign-repo.py"
PAGES_URL = "https://zzwong.github.io/rex-ox"
SOURCES = ROOT / "packaging" / "repo" / "rex-ox.sources"
REPO_FILE = ROOT / "packaging" / "repo" / "rex-ox.repo"
ARCHIVE_KEY_NAME = "rex-ox-archive-key.asc"
# The images the Debian and RPM package checks already pin, per architecture.
IMAGES = {
    "x86_64": {
        "debian-13": "docker.io/library/debian@sha256:1c2fd3096624441883bc13fd646c376664b3ee8a990fde0f6246e567349512e9",
        "ubuntu-24.04": "docker.io/library/ubuntu@sha256:b7521181b30c566b297c6b60a0a59124213353c05552c67c76285ffef2866486",
        "fedora-44": "docker.io/library/fedora@sha256:b189269dfee735c54ebcd3b4e43ff2dc0d4a4b07855468970217c9df57968eb0",
    },
    "aarch64": {
        "debian-13": "docker.io/library/debian@sha256:5f7804931eafcc35b5b18ed000c1858c88a5773ff78e1316e6bb6d10d0615fa0",
        "ubuntu-24.04": "docker.io/library/ubuntu@sha256:0441d7a15b4d567b3e581c598cea45bd2f38cb2834c3b706550c8bebf075064f",
        "fedora-44": "docker.io/library/fedora@sha256:4388ba9b8c96a9c1af4026220ac17ea7a577c1352cc8855409e4615b9f1843f9",
    },
}
DISTROS = ("debian-13", "ubuntu-24.04", "fedora-44")
OS_RELEASE = {"debian-13": "debian:13", "ubuntu-24.04": "ubuntu:24.04", "fedora-44": "fedora:44"}
PLATFORM = {"x86_64": "linux/amd64", "aarch64": "linux/arm64"}
DEB_ARCH = {"x86_64": "amd64", "aarch64": "arm64"}
# Two synthetic releases: the previous one and the candidate.
SYNTHETIC = (("v9.1.0", "2026-01-05T10:00:00Z"), ("v9.2.0", "2026-02-02T10:00:00Z"))
REDIRECTED = "/redirected"
RELEASES = "/releases/download/"
PACKAGE_SUFFIXES = (".deb", ".rpm")
SIGNATURES = ("apt/dists/stable/InRelease", "apt/dists/stable/Release.gpg",
              "rpm/x86_64/repodata/repomd.xml.asc", "rpm/aarch64/repodata/repomd.xml.asc")


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


# Serving


class RepoServer:
    """Serve a repository tree on loopback, with faults switched between steps.

    tree is the site root (apt/, rpm/). assets, if set, answers
    /releases/download/ the way GitHub Releases does for the synthetic RPMs.
    With redirect, package downloads answer 302 to the same path under
    /redirected/. missing and edited are fnmatch patterns of request paths
    answered 404 or with one byte changed.
    """

    def __init__(self, port=0):
        self.lock = threading.Lock()
        self.tree = self.assets = None
        self.redirect = False
        self.missing = self.edited = ()
        self.log = []
        self.httpd = ThreadingHTTPServer(("127.0.0.1", port), partial(Handler, self))
        self.httpd.daemon_threads = True
        self.port = self.httpd.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}"

    def __enter__(self):
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *exc):
        self.httpd.shutdown()
        self.httpd.server_close()

    def configure(self, tree, *, assets=None, redirect=False, missing=(), edited=()):
        with self.lock:
            self.tree, self.assets = Path(tree), Path(assets) if assets else None
            self.redirect, self.missing, self.edited = redirect, tuple(missing), tuple(edited)
            self.log = []

    def requests(self):
        with self.lock:
            return list(self.log)

    def respond(self, raw_path):
        """Return (status, headers, body) for a GET of raw_path."""
        path = unquote(urlsplit(raw_path).path)
        with self.lock:
            tree, assets, redirect, missing, edited = self.tree, self.assets, self.redirect, self.missing, self.edited
        if tree is None or not path.startswith("/") or any(part in ("..", ".") for part in path.split("/")):
            return 404, {}, b""
        redirected = path.startswith(REDIRECTED + "/")
        target = path[len(REDIRECTED):] if redirected else path
        if redirect and not redirected and target.endswith(PACKAGE_SUFFIXES):
            return 302, {"Location": f"{self.url}{REDIRECTED}{target}"}, b""
        if any(fnmatchcase(path, pattern) for pattern in missing):
            return 404, {}, b""
        if target.startswith(RELEASES) and assets is not None:
            base, relative = assets, target[len(RELEASES):]
        else:
            base, relative = tree, target.lstrip("/")
        file = base / relative
        if (not relative or file.is_symlink() or not file.is_file()
                or not file.resolve().is_relative_to(base.resolve())):
            return 404, {}, b""
        data = file.read_bytes()
        if any(fnmatchcase(path, pattern) for pattern in edited):
            data = flip_last_byte(data)
        return 200, {"Content-Type": "application/octet-stream"}, data


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def __init__(self, state, *args, **kwargs):
        self.state = state
        super().__init__(*args, **kwargs)

    def answer(self, body_wanted):
        status, headers, body = self.state.respond(self.path)
        with self.state.lock:
            self.state.log.append((self.command, unquote(urlsplit(self.path).path), status))
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name, value)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if body_wanted:
            self.wfile.write(body)

    def do_GET(self):
        self.answer(True)

    def do_HEAD(self):
        self.answer(False)

    def log_message(self, format, *args):
        pass


# Tampering


def flip_last_byte(data):
    """The same length with the last byte changed, so only a digest check can notice."""
    if not data:
        raise ValueError("Cannot edit an empty file.")
    return data[:-1] + bytes([data[-1] ^ 0x01])


def replace_file(path, data):
    """Write a new file in place of path, leaving any hard-linked original untouched."""
    path = Path(path)
    path.unlink()
    path.write_bytes(data)


def link_tree(source, target):
    """Copy a tree with hard links where the filesystem allows, so a variant costs no package bytes."""
    def link(source, target):
        try:
            os.link(source, target)
        except OSError:
            shutil.copy2(source, target)

    shutil.copytree(source, target, copy_function=link)
    return Path(target)


def flip_hex_digit(data, prefix):
    """Change the first hexadecimal digit after the first occurrence of prefix."""
    start = data.find(prefix)
    match = re.compile(rb"[0-9a-f]").match(data, start + len(prefix)) if start >= 0 else None
    if match is None:
        raise ValueError(f"No hexadecimal digit follows {prefix!r}.")
    return data[:match.start()] + (b"1" if match.group() == b"0" else b"0") + data[match.end():]


def tamper_release(tree):
    """Edit a digest in the signed body of Release and InRelease without signing again."""
    dist = Path(tree) / "apt/dists/stable"
    for name in ("Release", "InRelease"):
        replace_file(dist / name, flip_hex_digit((dist / name).read_bytes(), b"SHA256:\n "))


def tamper_packages(tree, gzip_stored):
    """Edit a package digest in every Packages index, by-hash copies included, leaving Release alone."""
    for directory in sorted((Path(tree) / "apt/dists/stable/main").glob("binary-*")):
        old = (directory / "Packages").read_bytes()
        new = flip_hex_digit(old, b"\nSHA256: ")
        replacements = {old: new, gzip_stored(old): gzip_stored(new)}
        replace_file(directory / "Packages", new)
        replace_file(directory / "Packages.gz", replacements[(directory / "Packages.gz").read_bytes()])
        for path in sorted((directory / "by-hash/SHA256").iterdir()):
            data = path.read_bytes()
            if data in replacements:
                replace_file(path, replacements[data])


def repodata_dirs(tree):
    return sorted((Path(tree) / "rpm").glob("*/repodata"))


def tamper_repomd(tree):
    """Change the revision in each repomd.xml without signing again."""
    for repodata in repodata_dirs(tree):
        replace_file(repodata / "repomd.xml", flip_hex_digit((repodata / "repomd.xml").read_bytes(), b"<revision>"))


def primary_file(repodata):
    namespace = {"repo": "http://linux.duke.edu/metadata/repo"}
    root = ElementTree.parse(repodata / "repomd.xml").getroot()
    hrefs = [location.get("href") for data in root.findall("repo:data", namespace) if data.get("type") == "primary"
             for location in data.findall("repo:location", namespace)]
    if len(hrefs) != 1:
        raise ValueError(f"{repodata}/repomd.xml must name one primary file.")
    return repodata.parent / hrefs[0]


def tamper_primary(tree):
    """Change one byte of each primary metadata file that repomd.xml lists."""
    for repodata in repodata_dirs(tree):
        primary = primary_file(repodata)
        replace_file(primary, flip_last_byte(primary.read_bytes()))


def drop_signatures(tree):
    for path in SIGNATURES:
        (Path(tree) / path).unlink()


def rewrite_url(text, base):
    """Point a committed .sources or .repo file at base instead of the Pages site."""
    if text.count(PAGES_URL) != 1:
        raise ValueError(f"Expected the Pages URL once in:\n{text}")
    return text.replace(PAGES_URL, base.rstrip("/"))


def served_version(tree, deb_arch):
    """The newest Version in the served Packages index."""
    text = (Path(tree) / f"apt/dists/stable/main/binary-{deb_arch}/Packages").read_text()
    versions = re.findall(r"(?m)^Version: (\S+)$", text)
    if not versions:
        raise ValueError("The Packages index lists no version.")
    return max(versions, key=lambda version: tuple(int(part) for part in re.findall(r"\d+", version)))


def prepare_variants(trees_dir, *, gzip_stored):
    """Add the tampered variants of trees_dir/new beside it and return {name: path}."""
    trees = {path.name: path for path in Path(trees_dir).iterdir()}
    for name, tamper in (("tampered-release", tamper_release),
                         ("tampered-packages", partial(tamper_packages, gzip_stored=gzip_stored)),
                         ("tampered-repomd", tamper_repomd), ("tampered-primary", tamper_primary),
                         ("unsigned", drop_signatures)):
        trees[name] = link_tree(trees["new"], Path(trees_dir) / name)
        tamper(trees[name])
    return trees


# Cases


class Step(NamedTuple):
    """One command in a running container, after the server switches to serve."""
    serve: dict
    command: str
    succeed: bool
    output: str = ""     # regex the command output must match
    requests: str = ""   # regex one logged request ("GET /path 200") must match
    notes: tuple = ()    # (regex, text): text is reported when the output matches; never a failure


class Case(NamedTuple):
    name: str
    steps: tuple


APT = ("apt-get -o Acquire::Retries=0 -o Acquire::AllowInsecureRepositories=false "
       "-o Acquire::AllowDowngradeToInsecureRepositories=false -o Acquire::AllowWeakRepositories=false "
       "-o APT::Get::AllowUnauthenticated=false")
APT_UPDATE = f"{APT} -o APT::Update::Error-Mode=any update"
APT_INSTALL = f"DEBIAN_FRONTEND=noninteractive {APT} install -y --no-install-recommends rex-ox"
APT_VERSION = "dpkg-query -W -f='installed ${Version}\\n' rex-ox"
# Fedora sets skip_if_unavailable=True, which turns a repository that fails
# verification into a warning. The test wants the failure.
DNF_OPTIONS = "--setopt=retries=0 --setopt=rex-ox.skip_if_unavailable=False"
DNF = f"dnf -y {DNF_OPTIONS}"
DNF_VERSION = "rpm -q --qf 'installed %{VERSION}-%{RELEASE}\\n' rex-ox"

# Failure reasons for apt 2.7 with gpgv, apt 3.0 with sqv, and dnf5.
APT_SIGNATURE = (r"NO_PUBKEY|BADSIG|signatures? (were|was) invalid|public key is not available"
                 r"|Missing key|[Bb]ad signature|Message has been manipulated")
# apt 3.0.4 and 2.8.4 print "The repository '... stable InRelease' is not signed."
# after a bad or unverifiable signature as well; only a missing signature
# leaves apt reading Release.
APT_UNSIGNED = r"The repository '[^']* Release' is not signed\."
APT_HASH = r"Hash Sum mismatch|[Hh]ashes do not match"
APT_FUTURE = r"not valid yet"
APT_NOT_FOUND = r"404\s+Not Found"
DNF_SIGNATURE = r"repomd\.xml GPG signature verification error"
DNF_UNSIGNED = r"GPG verification is enabled, but GPG signature is not available"
DNF_CHECKSUM = r"checksum doesn't match"
DNF_NOT_FOUND = r"Status code: 404"


def apt_enrol(key, *, mirrors):
    lines = ["set -eu", "install -d -m 0755 /etc/apt/keyrings",
             f"cp /harness/{key}.asc /etc/apt/keyrings/rex-ox.asc",
             "cp /harness/rex-ox.sources /etc/apt/sources.list.d/rex-ox.sources"]
    if not mirrors:
        lines.append("rm -f /etc/apt/sources.list /etc/apt/sources.list.d/debian.sources "
                     "/etc/apt/sources.list.d/ubuntu.sources")
    return "\n".join(lines)


def dnf_enrol(key, *, mirrors):
    lines = ["set -eu", f"cp /harness/{key}.asc /etc/pki/rpm-gpg/RPM-GPG-KEY-rex-ox",
             "cp /harness/rex-ox.repo /etc/yum.repos.d/rex-ox.repo"]
    if not mirrors:
        lines.append("find /etc/yum.repos.d -name '*.repo' ! -name rex-ox.repo -delete")
    return "\n".join(lines)


def installed(version):
    return rf"(?m:^installed {re.escape(version)}$)"


def cases(family, *, version_old, version_new, trees, mirrors, assets):
    """The cases for one package manager.

    trees names the variants the server can serve. version_old is None when
    only one generation exists, and assets is None when the RPMs come from
    GitHub Releases.
    """
    def serve(tree, **faults):
        return {"tree": tree, "assets": assets, **faults}

    def enrolled(key="archive"):
        return f"{enrol(key, mirrors=mirrors)}\n{update}"

    if family == "apt":
        enrol, update = apt_enrol, APT_UPDATE
        install = f"{APT_INSTALL}\n{APT_VERSION}"
        upgrade = f"{APT_UPDATE}\nDEBIAN_FRONTEND=noninteractive {APT} upgrade -y\n{APT_VERSION}"
        signature, unsigned, digest, not_found = APT_SIGNATURE, APT_UNSIGNED, APT_HASH, APT_NOT_FOUND
        packages, signed_tree, index_tree = "/apt/pool/*.deb", "tampered-release", "tampered-packages"
        unsigned_request = r"^GET /apt/dists/stable/Release\.gpg 404$"
    else:
        enrol, update = dnf_enrol, f"{DNF} makecache --refresh"
        install = f"{DNF} install rex-ox\n{DNF_VERSION}"
        upgrade = f"{DNF} --refresh upgrade rex-ox\n{DNF_VERSION}"
        signature, unsigned, digest, not_found = DNF_SIGNATURE, DNF_UNSIGNED, DNF_CHECKSUM, DNF_NOT_FOUND
        packages, signed_tree, index_tree = f"{RELEASES}*.rpm", "tampered-repomd", "tampered-primary"
        unsigned_request = r"^GET /rpm/[^/]+/repodata/repomd\.xml\.asc 404$"
    new = serve("new")
    result = [Case("install", (Step(serve("old" if version_old else "new"), f"{enrolled()}\n{install}", True,
                                    installed(version_old or version_new)),))]
    if version_old:
        result.append(Case("upgrade", (Step(serve("old"), f"{enrolled()}\n{install}", True, installed(version_old)),
                                       Step(new, upgrade, True, installed(version_new)))))
    result += [
        Case("signed", (Step(new, enrolled(), True),)),
        Case("wrong-key", (Step(new, enrolled("other"), False, signature),)),
        Case("tampered-signed", (Step(serve(signed_tree), enrolled(), False, signature),)),
        Case("tampered-index", (Step(serve(index_tree), enrolled(), False, digest),)),
        Case("unsigned", (Step(serve("unsigned"), enrolled(), False, unsigned, requests=unsigned_request),)),
    ]
    if version_old:
        # The previous, correctly signed generation, served after the client
        # saw the candidate. Asserted: the refresh succeeds and an upgrade
        # keeps the candidate. What each client did with the older index is
        # reported as a note, so a client that starts refusing it still passes.
        if family == "apt":
            replay = (f"set -eu\n{update}\nDEBIAN_FRONTEND=noninteractive {APT} upgrade -y\n{APT_VERSION}\n"
                      "apt-cache madison rex-ox | sed 's/^/listed /'")
            fetched = r"^GET /apt/dists/stable/InRelease 200$"
            notes = ((rf"(?m:^listed\s+rex-ox \|\s+{re.escape(version_new)} \|)",
                      f"apt kept the newer index: {version_new} is still listed"),)
        else:
            replay = (f"set -eu\n{update}\n{DNF} upgrade rex-ox\n{DNF_VERSION}\n"
                      f"dnf {DNF_OPTIONS} repoquery --available --qf 'listed %{{version}}-%{{release}}\\n' rex-ox\n"
                      f"dnf {DNF_OPTIONS} --assumeno distro-sync rex-ox "
                      "| sed -n 's/^ *Downgrading:.*/would downgrade/p'")
            fetched = r"^GET /rpm/[^/]+/repodata/repomd\.xml 200$"
            notes = ((rf"(?m:^listed {re.escape(version_old)}$)",
                      f"dnf accepted the older metadata: only {version_old} is listed"),
                     (r"(?m:^would downgrade$)", f"dnf distro-sync would downgrade to {version_old}"))
        result.append(Case("replay", (
            Step(new, f"{enrolled()}\n{install}", True, installed(version_new)),
            Step(serve("old"), replay, True, installed(version_new), requests=fetched, notes=notes))))
    if "future" in trees and family == "apt":
        result.append(Case("future", (Step(serve("future"), enrolled(), False, APT_FUTURE),)))
    if family == "apt" or assets:
        redirected = rf"^GET {re.escape(REDIRECTED)}/\S+\.(deb|rpm) 200$"
        result += [
            Case("missing-package", (Step(serve("new", missing=(packages,)), f"{enrolled()}\n{install}", False,
                                          not_found),)),
            Case("edited-package", (Step(serve("new", edited=(packages,)), f"{enrolled()}\n{install}", False,
                                         digest),)),
            Case("redirect", (Step(serve("new", redirect=True), f"{enrolled()}\n{install}", True,
                                   installed(version_new), requests=redirected),)),
            Case("redirect-edited", (Step(serve("new", redirect=True, edited=(f"{REDIRECTED}/*",)),
                                          f"{enrolled()}\n{install}", False, digest, requests=redirected),)),
        ]
    return result


CASE_LABELS = {
    "install": "fresh enrolment and install",
    "upgrade": "upgrade previous to candidate",
    "signed": "signed index verifies",
    "wrong-key": "another key pinned",
    "tampered-signed": "edited InRelease or repomd.xml",
    "tampered-index": "edited Packages or primary.xml",
    "unsigned": "signature missing",
    "replay": "older generation replayed: upgrade keeps candidate",
    "future": "Release Date in the future",
    "missing-package": "package answers 404",
    "edited-package": "package bytes edited",
    "redirect": "package URL redirects",
    "redirect-edited": "redirect target edited",
}


def format_table(results, distros, notes=()):
    """results maps (case, distro) to an outcome; a pair with no result is n/a.

    notes lists (case, distro, text). A noted cell gets an asterisk, and the
    notes follow the table. They describe behaviour; they are not results.
    """
    noted = {(case, distro) for case, distro, _ in notes}
    rows = [["case", *distros]] + [
        [label, *(results.get((case, distro), "n/a") + ("*" if (case, distro) in noted else "") for distro in distros)]
        for case, label in CASE_LABELS.items() if any((case, distro) in results for distro in distros)]
    widths = [max(len(row[column]) for row in rows) for column in range(len(rows[0]))]
    lines = ["| " + " | ".join(cell.ljust(width) for cell, width in zip(row, widths)) + " |" for row in rows]
    lines.insert(1, "| " + " | ".join("-" * width for width in widths) + " |")
    if notes:
        lines.append("")
        lines += [f"* {distro} {case}: {text}" for case, distro, text in notes]
    return "\n".join(lines)


def check_step(step, status, output, requests):
    """Return None if the step behaved as expected, else why not."""
    if status is None:
        return output
    if step.succeed and status != 0:
        return f"exited {status}"
    if not step.succeed and status == 0:
        return "succeeded but should have failed"
    if step.output and not re.search(step.output, output):
        return f"output does not match {step.output!r}"
    if step.requests and not any(re.search(step.requests, f"{method} {path} {code}")
                                 for method, path, code in requests):
        return f"no request matches {step.requests!r}"
    return None


# Podman


class Podman:
    def __init__(self, command, arch):
        self.command, self.arch = command, arch
        self.names = itertools.count(1)

    def run(self, *args, timeout=600, check=True):
        result = subprocess.run([self.command, *args], capture_output=True, text=True, timeout=timeout,
                                stdin=subprocess.DEVNULL)
        if check and result.returncode:
            raise RuntimeError(f"podman {args[0]} failed: {result.stdout}{result.stderr}")
        return result

    def pull(self, image):
        self.run("pull", "--quiet", "--platform", PLATFORM[self.arch], image, timeout=1800)
        inspected = self.run("image", "inspect", "--format",
                             "{{.Os}}/{{.Architecture}}{{range .RepoDigests}} {{.}}{{end}}", image).stdout.split()
        if not inspected or inspected[0] != PLATFORM[self.arch] or image not in inspected[1:]:
            raise RuntimeError(f"{image} is not the pinned {PLATFORM[self.arch]} image.")

    @contextmanager
    def container(self, image, mounts=()):
        name = f"rex-ox-repo-test-{os.getpid()}-{next(self.names)}"
        args = ["run", "--detach", "--rm", "--pull=never", "--name", name, "--network", "host",
                "--security-opt", "label=disable", "--platform", PLATFORM[self.arch]]
        for source, target in mounts:
            args += ["--volume", f"{source}:{target}:ro"]
        try:
            self.run(*args, image, "sleep", "7200")
            yield name
        finally:
            self.run("rm", "--force", "--time", "0", name, check=False)

    def exec(self, name, script, timeout):
        """Return (exit status, output); the status is None when the command timed out."""
        try:
            result = self.run("exec", name, "sh", "-c", script, timeout=timeout, check=False)
        except subprocess.TimeoutExpired:
            return None, f"timed out after {timeout} seconds"
        return result.returncode, result.stdout + result.stderr


# Building


def host_has_build_tools():
    return all(shutil.which(tool) for tool in ("dpkg-deb", "rpmbuild", "createrepo_c", "gpg", "gpgv", "gpg-agent"))


def sign_tree(tree, key_dir):
    """Sign a tree with sign-repo.py --test-key, as the rehearsal workflow does, and verify it."""
    fingerprint = (key_dir / "archive.fingerprint").read_text().strip()
    test_key = ["--test-key", "--certificate", str(key_dir / "archive.asc"), "--fingerprint", fingerprint]
    command = [sys.executable, "-I", "-B", str(SIGN_REPO)]
    approved = key_dir / "approved.sha256"
    approved.write_bytes(subprocess.run([*command, "digests", str(tree)], check=True, capture_output=True).stdout)
    for action in (["sign", *test_key, "--secret-key", str(key_dir / "archive.secret"), "--expect", str(approved)],
                   ["verify", *test_key]):
        result = subprocess.run([*command, *action, str(tree)], capture_output=True, text=True)
        if result.returncode:
            raise RuntimeError(result.stderr)
    approved.unlink()


def make_keys(test, key_dir, names=("archive", "other")):
    """Throwaway keys: archive signs, other is the wrong key a client may pin."""
    key_dir.mkdir(mode=0o700)
    uids = {"archive": "Lab Alpha Archive <archive@example.invalid>",
            "other": "Lab Beta Archive <beta@example.invalid>"}
    for name in names:
        home = Path(tempfile.mkdtemp(prefix="rex-ox-repo-key-"))
        try:
            certificate, fingerprint, subkeys, _ = test.make_test_key(home, uids[name])
        finally:
            subprocess.run(["gpgconf", "--homedir", str(home), "--kill", "all"], capture_output=True)
            shutil.rmtree(home, ignore_errors=True)
        (key_dir / f"{name}.asc").write_bytes(certificate)
        (key_dir / f"{name}.fingerprint").write_text(fingerprint + "\n")
        if name == "archive":
            secret = key_dir / "archive.secret"
            secret.touch(mode=0o600)
            secret.write_bytes(subkeys)


def release_listing(build, releases):
    """A GitHub release listing for (tag, published_at) pairs with every package asset."""
    return [{"tag_name": tag, "published_at": published, "draft": False, "prerelease": False,
             "assets": [{"name": name} for _, _, package, manifest in build.package_assets(tag)
                        for name in (package, manifest, manifest + build.PROOF_SUFFIX)]}
            for tag, published in releases]


def build_synthetic(out, base_url):
    """Write keys/, assets/ and trees/{old,new,future} under out, with RPMs served from base_url."""
    test = load("test_package_repo", SCRIPTS / "test-package-repo.py")
    build = test.build
    out = Path(out)
    out.mkdir()
    make_keys(test, out / "keys")
    config = build.load_config()
    packages = test.Packages(out / "packages")
    (out / "trees").mkdir()
    with ExitStack() as stack:
        for name, value in test.sigstore_stubs():
            stack.enter_context(patch.object(test.release_verify, name, value))
        trust = {"trusted_root": build.TRUSTED_ROOT.read_bytes(), "cosign": Path("/nonexistent/cosign")}
        for generation, count in (("old", 1), ("new", 2)):
            releases = SYNTHETIC[:count]
            plan = build.select_releases(release_listing(build, releases), config, latest=releases[-1][0])
            stage = test.write_stage(out / f"stage-{generation}", plan, packages)
            tree = out / "trees" / generation
            build.build_tree(stage, plan, config, tree, **trust, rpm_baseurl=base_url + RELEASES)
            shutil.copyfile(out / "keys/archive.asc", tree / ARCHIVE_KEY_NAME)
            sign_tree(tree, out / "keys")
            for tag, _ in releases:
                for _, _, name, _ in build.package_assets(tag, ("rpm",)):
                    target = out / "assets" / tag / name
                    if not target.exists():
                        target.parent.mkdir(parents=True, exist_ok=True)
                        shutil.copyfile(stage / tag / name, target)
            shutil.rmtree(stage)
    shutil.rmtree(out / "packages")
    # The candidate generation again, dated a year ahead and signed again.
    future = link_tree(out / "trees/new", out / "trees/future")
    for path in SIGNATURES:
        (future / path).unlink()
    release = future / "apt/dists/stable/Release"
    date = build.rfc2822((datetime.now(timezone.utc) + timedelta(days=365)).timestamp())
    replace_file(release, re.sub(rb"(?m)^Date: .*$", f"Date: {date}".encode(), release.read_bytes(), count=1))
    sign_tree(future, out / "keys")
    return out


def build_in_container(podman, out, base_url):
    """Run build_synthetic in the pinned Fedora image, which installs the packaging tools."""
    image = IMAGES[podman.arch]["fedora-44"]
    podman.pull(image)
    out.mkdir()
    script = ("set -eu\n"
              "dnf -y -q install --setopt=install_weak_deps=False rpm-build createrepo_c dpkg gnupg2 python3 "
              ">/dev/null\n"
              f"exec python3 -I -B /src/scripts/test-repo-upgrades.py build-synthetic /out/build {base_url}\n")
    name = f"rex-ox-repo-build-{os.getpid()}"
    try:
        result = podman.run("run", "--rm", "--pull=never", "--name", name, "--security-opt", "label=disable",
                            "--platform", PLATFORM[podman.arch], "--volume", f"{ROOT}:/src:ro",
                            "--volume", f"{out}:/out", image, "sh", "-c", script, timeout=1800, check=False)
    finally:
        podman.run("rm", "--force", "--ignore", "--time", "0", name, check=False)
    if result.returncode:
        raise RuntimeError(f"The synthetic build failed in the Fedora image:\n{result.stdout}{result.stderr}")
    return out / "build"


# Running


def run_case(podman, server, image, distro, case, trees, client, log, timeout):
    """Run a case in a new container and return (why it failed or None, notes)."""
    transcript, outcome, notes = [], None, []
    with podman.container(image, mounts=[(client, "/harness")]) as name:
        _, output = podman.exec(name, '. /etc/os-release; echo "$ID:$VERSION_ID"', 60)
        if output.strip() != OS_RELEASE[distro]:
            outcome = f"the image reports {output.strip()!r}"
            transcript.append(outcome)
        for number, step in enumerate(case.steps if outcome is None else (), 1):
            server.configure(**{**step.serve, "tree": trees[step.serve["tree"]]})
            status, output = podman.exec(name, step.command, timeout)
            requests = server.requests()
            transcript.append(f"## step {number}: serve {step.serve}\n$ {step.command}\n{output}\n[exit {status}]\n"
                              + "".join(f"  {method} {path} {code}\n" for method, path, code in requests))
            outcome = check_step(step, status, output, requests)
            notes += [text for pattern, text in step.notes if re.search(pattern, output)]
            if outcome is not None:
                outcome = f"step {number} {outcome}"
                break
    log.write_text("\n".join(transcript))
    return outcome, notes


def run_matrix(args, work):
    arch = platform.machine()
    if arch not in IMAGES:
        raise RuntimeError("Run on x86-64 or AArch64 Linux.")
    podman = Podman(args.podman, arch)
    build = load("build_repo", SCRIPTS / "repo" / "build-repo.py")
    results, failures, notes = {}, [], []
    logs = work / "logs"
    logs.mkdir()
    with RepoServer() as server:
        trees_dir = work / "trees"
        if args.tree:
            mode = "rehearsed"
            certificate = args.certificate or args.tree / ARCHIVE_KEY_NAME
            trees_dir.mkdir()
            link_tree(args.tree, trees_dir / "new")
            make_keys(load("test_package_repo", SCRIPTS / "test-package-repo.py"), work / "keys", names=("other",))
            shutil.copyfile(certificate, work / "keys/archive.asc")
            assets, version_old = None, None
        else:
            mode = "synthetic"
            if host_has_build_tools():
                built = build_synthetic(work / "build", server.url)
            else:
                built = build_in_container(podman, work / "builder", server.url)
            shutil.move(built / "keys", work / "keys")
            shutil.move(built / "trees", trees_dir)
            assets, version_old = built / "assets", f"{SYNTHETIC[0][0][1:]}-1"
        trees = prepare_variants(trees_dir, gzip_stored=build.gzip_stored)
        version_new = served_version(trees["new"], DEB_ARCH[arch])
        client = work / "client"
        client.mkdir()
        (client / "rex-ox.sources").write_text(rewrite_url(SOURCES.read_text(), server.url))
        (client / "rex-ox.repo").write_text(rewrite_url(REPO_FILE.read_text(), server.url))
        for name in ("archive", "other"):
            shutil.copyfile(work / "keys" / f"{name}.asc", client / f"{name}.asc")
        print(f"Serving the {mode} repository at {server.url}: previous {version_old or 'none'}, "
              f"candidate {version_new}.", flush=True)
        for distro in args.distro:
            image = IMAGES[arch][distro]
            podman.pull(image)
            family = "dnf" if distro.startswith("fedora") else "apt"
            for case in cases(family, version_old=version_old, version_new=version_new, trees=trees,
                              mirrors=bool(args.tree), assets=assets):
                log = logs / f"{distro}-{case.name}.log"
                outcome, noted = run_case(podman, server, image, distro, case, trees, client, log, args.timeout)
                results[case.name, distro] = "pass" if outcome is None else "FAIL"
                notes += [(case.name, distro, text) for text in noted]
                print(f"{distro:13} {case.name:16} {outcome or 'pass'}", flush=True)
                if outcome is not None:
                    failures.append(f"{distro} {case.name}: {outcome} (log: {log})")
    return mode, arch, results, failures, notes


def main():
    # build_in_container runs this script again inside the Fedora image.
    if len(sys.argv) == 4 and sys.argv[1] == "build-synthetic":
        build_synthetic(Path(sys.argv[2]), sys.argv[3])
        return
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--tree", type=Path, help="a rehearsed site to serve instead of synthetic packages")
    parser.add_argument("--certificate", type=Path, help="the throwaway certificate that signed the rehearsed site")
    parser.add_argument("--distro", action="append", choices=DISTROS, help="run only this distribution (repeatable)")
    parser.add_argument("--results", type=Path, help="also write the results table to this file")
    parser.add_argument("--keep", action="store_true", help="keep the scratch directory and case logs")
    parser.add_argument("--podman", default="podman", help="the Podman command (default: podman)")
    parser.add_argument("--timeout", type=int, default=900, help="seconds allowed per container command")
    args = parser.parse_args()
    if args.certificate and not args.tree:
        parser.error("--certificate needs --tree")
    args.distro = args.distro or list(DISTROS)
    work = Path(tempfile.mkdtemp(prefix="rex-ox-repo-upgrades-"))
    keep = args.keep
    try:
        try:
            mode, arch, results, failures, notes = run_matrix(args, work)
        except (OSError, ValueError, KeyError, RuntimeError, ElementTree.ParseError,
                subprocess.SubprocessError) as error:
            print(f"test-repo-upgrades: {error}", file=sys.stderr)
            sys.exit(2)
        report = f"{mode} repository, {arch}\n\n{format_table(results, args.distro, notes)}\n"
        print("\n" + report)
        if args.results:
            args.results.write_text(report + "".join(f"\nFAIL {line}" for line in failures) + "\n")
        for line in failures:
            print(f"FAIL {line}", file=sys.stderr)
        keep = keep or bool(failures)
        if keep:
            print(f"Case logs: {work / 'logs'}")
        sys.exit(1 if failures else 0)
    finally:
        if not keep:
            shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
