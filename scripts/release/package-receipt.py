#!/usr/bin/env python3
"""Bind the qualified files to one tag, CI attempt and hosted build attempt."""

import argparse
from contextlib import ExitStack, contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys


RECEIPT = "package-receipt.json"
RECEIPT_LIMIT = 4096
DEB_QUALIFICATION = "qualification.json"
DEB_QUALIFICATION_LIMIT = 32 * 1024
PACKAGE_LIMIT = 257 * 1024 * 1024  # Same compressed size limit as the offline verifier.
VERSION = r"(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})\.(?:0|[1-9][0-9]{0,9})"
DIGEST = r"[0-9a-f]{64}"
SHA = r"[0-9a-f]{40}"
POSITIVE = r"[1-9][0-9]{0,19}"
GLIBC = r"[0-9]{1,3}\.[0-9]{1,3}(?:\.[0-9]{1,3})?"

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]
from deb_baseline import PROVENANCE, load_pins
from release_manifest import DEB_ARCH

ARM_UPGRADE_SKIP = "No published arm64 Debian upgrade baseline."


# Match qualify-linux-deb.sh and fetch-linux-smoke-fixture.sh.
DEB_GUESTS = {
    "ubuntu": ("24.04", "docker.io/library/ubuntu@sha256:b7521181b30c566b297c6b60a0a59124213353c05552c67c76285ffef2866486"),
    "debian": ("13", "docker.io/library/debian@sha256:1c2fd3096624441883bc13fd646c376664b3ee8a990fde0f6246e567349512e9"),
}
ARM_DEB_GUESTS = {
    "ubuntu": ("24.04", "docker.io/library/ubuntu@sha256:0441d7a15b4d567b3e581c598cea45bd2f38cb2834c3b706550c8bebf075064f"),
    "debian": ("13", "docker.io/library/debian@sha256:5f7804931eafcc35b5b18ed000c1858c88a5773ff78e1316e6bb6d10d0615fa0"),
}
REX_FIXTURE = {
    "rex_server_version": "1.0.1",
    "expected_api_revision": 31,
    "archive_sha256": "5edbd023e837b88cc376b547ac0c8408091930ba61cb941e5b429da1e22a19ac",
    "elf_sha256": "302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f",
}
ARM_REX_FIXTURE = REX_FIXTURE | {
    "archive_sha256": "8668f9a895c444e18c6df83094e290cdb920c5ae7cbc92eb4d3e12fc10d05cea",
    "elf_sha256": "cfaf772e5aeb287a3ed871efe7cdea42ef73829888110de8047df97567486535",
}
DEB_EVIDENCE = (
    "dpkg-config.txt", "remove-paths.txt", "base-packages.txt", "app-packages.txt", "smoke-packages.txt",
    "new-paths.txt", "new-owners.txt", "new-payload-sha256.txt", "new-verify.txt",
    "prompt-paths.txt", "prompt-owners.txt", "prompt-payload-sha256.txt", "prompt-verify.txt",
    "prompts/clients.txt", "prompts/gui-capture.txt", "prompts/tui-capture.txt", "prompts/shots/gui-before.png",
    "prompts/shots/gui-after.png", "prompts/tui.last-grid.json", "prompts/tui.raw", "prompts/tui.txt", "inputs.sha256",
)
DEB_MODE_EVIDENCE = {
    "fresh": ("tui-before-tools/capture.txt", "tui-before-tools/transcript.raw", "tui-before-tools/server.log",
              "prompts/gui-maps.txt", "gui-closure.tsv", "gui-mapped-libraries.tsv"),
    "upgrade": ("old-paths.txt", "old-owners.txt", "old-payload-sha256.txt", "old-verify.txt"),
}


def checked(pattern, value, label):
    if not isinstance(value, str) or not re.fullmatch(pattern, value):
        raise ValueError(f"Invalid {label}.")
    return value


def build_identity(env):
    return {
        "commit": checked(SHA, env["PACKAGE_SHA"], "source commit"),
        "version": checked(VERSION, env["VERSION"], "version"),
        "arch": checked(r"x86_64|aarch64", env["ARCH"], "architecture"),
        "build_run": checked(POSITIVE, env["GITHUB_RUN_ID"], "build run ID"),
        "build_attempt": checked(POSITIVE, env["GITHUB_RUN_ATTEMPT"], "build attempt"),
    }


def identity(env):
    source = build_identity(env) | {
        "schema": 1,
        "product": "rex-ox",
        "mode": checked(r"release|rehearse", env["MODE"], "mode"),
        "workflow_commit": checked(SHA, env["GITHUB_WORKFLOW_SHA"], "workflow commit"),
        "ci_run": checked(POSITIVE, env["CI_RUN"], "CI run ID"),
        "ci_attempt": checked(POSITIVE, env["CI_ATTEMPT"], "CI attempt"),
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


def stream_sha256(stream, limit):
    digest = hashlib.sha256()
    while chunk := stream.read(min(limit + 1, 1024 * 1024)):
        limit -= len(chunk)
        if limit < 0:
            raise ValueError("The package is too large.")
        digest.update(chunk)
    return digest.hexdigest()


def sha256(path):
    with path.open("rb") as stream:
        return stream_sha256(stream, PACKAGE_LIMIT)


def check_size(size, limit, name):
    if size > limit:
        label = {RECEIPT: "The package receipt", DEB_QUALIFICATION: "The Debian qualification record"}.get(name, name)
        raise ValueError(f"{label} is too large.")
    if size == 0:
        raise ValueError("Expected nonempty regular package files.")


@contextmanager
def open_handoff(directory, limits):
    directory = directory.absolute()
    if any(path.is_symlink() for path in (directory, *directory.parents)):
        raise ValueError("Package directories must not be symlinks.")
    with ExitStack() as stack:
        root = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        stack.callback(os.close, root)
        files = {}
        with os.scandir(root) as entries:
            for entry in entries:
                if entry.name not in limits or entry.name in files:
                    raise ValueError("Wrong package file set.")
                if not entry.is_file(follow_symlinks=False):
                    raise ValueError("Expected nonempty regular package files.")
                fd = os.open(entry.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=root)
                stream = stack.enter_context(os.fdopen(fd, "rb"))
                info = os.fstat(fd)
                if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                    raise ValueError("Expected nonempty regular package files without links.")
                check_size(info.st_size, limits[entry.name], entry.name)
                files[entry.name] = stream
        if files.keys() != limits.keys():
            raise ValueError("Wrong package file set.")
        yield files


def read_bounded(stream, limit, name):
    data = stream.read(limit + 1)
    check_size(len(data), limit, name)
    return data


def handoff_limits(source, *, reading):
    version, arch = source["version"], source["arch"]
    tar = f"rex-ox-{version}-linux-{arch}.tar.gz"
    pairs = {tar: "SHA256SUMS" if arch == "x86_64" else "SHA256SUMS-aarch64"}
    for name in (f"rex-ox-{version}-1.{arch}.rpm", f"rex-ox_{version}-1_{DEB_ARCH[arch]}.deb"):
        pairs[name] = f"{name}.sha256"
    limits = dict.fromkeys(pairs, PACKAGE_LIMIT)
    limits.update({sums: 64 + 2 + len(asset) + 1 for asset, sums in pairs.items()})
    limits[DEB_QUALIFICATION] = DEB_QUALIFICATION_LIMIT
    if reading:
        limits[RECEIPT] = RECEIPT_LIMIT
    return pairs, limits


def package_digests(directory, source, *, receipt_sha):
    pairs, limits = handoff_limits(source, reading=receipt_sha is not None)
    with open_handoff(directory, limits) as files:
        raw = None
        if receipt_sha is not None:
            raw = read_bounded(files[RECEIPT], RECEIPT_LIMIT, RECEIPT)
            if hashlib.sha256(raw).hexdigest() != receipt_sha:
                raise ValueError("The receipt does not match the build job's digest.")
        digests = {}
        for asset, sums in pairs.items():
            digest = stream_sha256(files[asset], limits[asset])
            line = f"{digest}  {asset}\n".encode("ascii")
            if read_bounded(files[sums], limits[sums], sums) != line:
                raise ValueError(f"{sums} does not match its package.")
            digests.update({asset: digest, sums: hashlib.sha256(line).hexdigest()})
        evidence = read_bounded(files[DEB_QUALIFICATION], DEB_QUALIFICATION_LIMIT, DEB_QUALIFICATION)
        verify_deb_qualification(evidence, source, digests)
        digests[DEB_QUALIFICATION] = hashlib.sha256(evidence).hexdigest()
    return dict(sorted(digests.items())), raw


def unique_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("Duplicate JSON key in the Debian qualification record.")
    return result


def match_fields(value, expected, label, *, extra=()):
    if (not isinstance(value, dict) or value.keys() != expected.keys() | set(extra)
            or any(type(value[key]) is not type(wanted) or value[key] != wanted for key, wanted in expected.items())):
        raise ValueError(f"Invalid {label} in the Debian qualification record.")


def deb_assets(version, commit, arch="x86_64"):
    return {"version": version, "commit": commit, "deb": f"rex-ox_{version}-1_{DEB_ARCH[arch]}.deb",
            "tar": f"rex-ox-{version}-linux-{arch}.tar.gz"}


def guest_inputs_sha256(candidate, fixture, pool_index, *, baseline=None):
    # The producer hashes the guest's sha256sum lines in mount argument order.
    packages = (baseline, candidate) if baseline is not None else (candidate,)
    inputs = [(package[f"{kind}_sha256"], f"/packages/{package[kind]}") for package in packages for kind in ("deb", "tar")]
    inputs += [(fixture["elf_sha256"], "/fixtures/rex"), (fixture["lab_grid_sha256"], "/fixtures/lab_grid"),
               (pool_index, "/pool/Packages")]
    return hashlib.sha256("".join(f"{digest}  {path}\n" for digest, path in inputs).encode("ascii")).hexdigest()


def check_evidence(evidence, names, label):
    match_fields(evidence, {}, f"{label} evidence file set", extra=names)
    for digest in evidence.values():
        checked(DIGEST, digest, f"{label} evidence digest")


def guest_context(suite, pool_index, arch="x86_64"):
    guests, fixture = (DEB_GUESTS, REX_FIXTURE) if arch == "x86_64" else (ARM_DEB_GUESTS, ARM_REX_FIXTURE)
    release, image = guests[suite]
    return {"suite": suite, "release": release, "image": image, "image_digest": image.split("@")[1],
            "pool_index_sha256": pool_index, "rex_sha256": fixture["elf_sha256"], "status": "pass"}


def verify_deb_qualification(raw, source, digests):
    try:
        data = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_object)
    except RecursionError as error:
        raise ValueError("The Debian qualification record is nested too deeply.") from error
    version, commit, arch = source["version"], source["commit"], source["arch"]
    has_baseline = arch == "x86_64"
    # This tag names the candidate version, even if the workflow used a rehearsal ref.
    match_fields(data, {"schema": 1, "purpose": "debian-package-qualification", "platform": f"linux/{DEB_ARCH[arch]}",
                        "host_arch": arch, "execution": "native", "tag": f"v{version}", "version": version,
                        "commit": commit, "github_run_id": int(source["build_run"]),
                        "github_run_attempt": int(source["build_attempt"])}, "metadata",
                 extra=("baseline", "candidate", "fixture", "rows", "regression"))

    baseline = data["baseline"]
    if has_baseline:
        pins = load_pins()
        baseline_version = pins["tag"][1:]
        if tuple(map(int, version.split("."))) <= tuple(map(int, baseline_version.split("."))) or commit == pins["commit"]:
            raise ValueError("The Debian candidate must be newer than and distinct from the pinned baseline.")
        match_fields(baseline, pins | {"version": baseline_version, "provenance": PROVENANCE}, "baseline")
    elif baseline is not None:
        raise ValueError(ARM_UPGRADE_SKIP)

    candidate = deb_assets(version, commit, arch)
    package_shas = {f"{kind}_sha256": digests[candidate[kind]] for kind in ("deb", "tar")}
    candidate.update(package_shas)
    match_fields(data["candidate"], candidate, "candidate packages")
    fixture = data["fixture"]
    match_fields(fixture, REX_FIXTURE if has_baseline else ARM_REX_FIXTURE, "Rex fixture", extra=("lab_grid_sha256",))
    grid = checked(DIGEST, fixture["lab_grid_sha256"], "lab_grid digest")

    rows = data["rows"]
    if not isinstance(rows, list) or len(rows) != 4:
        raise ValueError("Expected four unique Debian qualification rows.")
    pending = {(suite, mode) for suite in DEB_GUESTS for mode in DEB_MODE_EVIDENCE}
    pool_indexes = {}
    for row in rows:
        if not isinstance(row, dict):
            raise ValueError("Expected a Debian qualification row object.")
        suite = checked(r"ubuntu|debian", row.get("suite"), "qualification suite")
        mode = checked(r"fresh|upgrade", row.get("mode"), "qualification mode")
        name = f"{suite}-{mode}"
        if (suite, mode) not in pending:
            raise ValueError(f"Duplicate {name} qualification row.")
        pending.remove((suite, mode))
        if mode == "upgrade" and not has_baseline:
            match_fields(row, {"suite": suite, "release": DEB_GUESTS[suite][0], "mode": mode,
                               "status": "skipped", "reason": ARM_UPGRADE_SKIP}, f"{name} row")
            continue
        index = checked(DIGEST, row.get("pool_index_sha256"), f"{name} pool index digest")
        context = guest_context(suite, pool_indexes.setdefault(suite, index), arch)
        expected = context | package_shas | {"mode": mode, "lab_grid_sha256": grid}
        if mode == "upgrade":
            expected["baseline_commit"] = baseline["commit"]
        match_fields(row, expected, f"{name} row", extra=("evidence_sha256",))
        evidence = row["evidence_sha256"]
        check_evidence(evidence, {f"{name}.log"} | {
            f"{name}/{path}" for path in DEB_EVIDENCE + DEB_MODE_EVIDENCE[mode]
        }, name)
        if evidence[f"{name}/inputs.sha256"] != guest_inputs_sha256(
                candidate, fixture, index, baseline=baseline if mode == "upgrade" else None):
            raise ValueError(f"The {name} guest input digest does not match the Debian qualification record.")

    regression = data["regression"]
    match_fields(regression, guest_context("ubuntu", pool_indexes["ubuntu"], arch), "Ubuntu regression",
                 extra=("evidence_sha256",))
    check_evidence(regression["evidence_sha256"], {"ubuntu-regression.log"}, "Ubuntu regression")


def qualification(arch):
    tests = ["ubuntu-24.04-tar-r31", "fedora-44-rpm", "ubuntu-24.04-deb-fresh",
             "debian-13-deb-fresh", "ubuntu-24.04-deb-regression"]
    if arch == "aarch64":
        tests.append("ubuntu-24.04-tar-r20")
    else:
        tests += ["ubuntu-24.04-deb-upgrade", "debian-13-deb-upgrade"]
    return sorted(tests)


def encode(data):
    result = (json.dumps(data, sort_keys=True, separators=(",", ":")) + "\n").encode("ascii")
    if len(result) > RECEIPT_LIMIT:
        raise ValueError("The package receipt is too large.")
    return result


def receipt_data(directory, env, *, receipt_sha=None):
    source = identity(env)
    glibc = checked(GLIBC, env.get("GLIBC"), "glibc requirement")
    digests, raw = package_digests(directory, source, receipt_sha=receipt_sha)
    return source | {"glibc": glibc, "qualification": qualification(source["arch"]), "files": digests}, raw


def record(directory, env):
    data, _ = receipt_data(directory, env)
    raw = encode(data)
    path = directory / RECEIPT
    # upload-artifact accepts a path list. It must not pick up incidental files in the directory.
    directory = directory.absolute()
    if any(ord(char) < 32 or char in "*?[]{}!" for char in str(directory)):
        raise ValueError("The handoff path cannot be used in a literal upload list.")
    with path.open("xb") as stream:
        stream.write(raw)
    with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
        print(f"receipt-sha={hashlib.sha256(raw).hexdigest()}", file=stream)
        print(f'build-attempt={data["build_attempt"]}', file=stream)
        print(f'glibc={data["glibc"]}', file=stream)
        print("files<<RELEASE_FILES", file=stream)
        for name in sorted(data["files"].keys() | {RECEIPT}):
            print(directory / name, file=stream)
        print("RELEASE_FILES", file=stream)
    return data


def verify(directory, env):
    expected = checked(DIGEST, env["RECEIPT_SHA"], "receipt digest")
    data, raw = receipt_data(directory, env, receipt_sha=expected)
    # Comparing the canonical bytes also rejects duplicate keys without parsing the receipt.
    if encode(data) != raw:
        raise ValueError("The receipt does not match this source, CI attempt, build attempt, "
                         "glibc floor and qualified file set.")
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
        if data["arch"] == "aarch64":
            print(f"Skipped: Ubuntu and Debian arm64 upgrades. {ARM_UPGRADE_SKIP}\n", file=summary)
        for name, digest in data["files"].items():
            print(f'- `{name}`: `{digest}`', file=summary)
        print(file=summary)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("check-qualification", "record", "verify"))
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "check-qualification":
            # A branch preview can check the same files but cannot issue a tag-bound receipt.
            package_digests(args.directory, build_identity(os.environ), receipt_sha=None)
            print("Verified the package checksums and Debian qualification for this build attempt.")
        else:
            command = {"record": record, "verify": verify}[args.command]
            show(command(args.directory, os.environ), os.environ)
    except (KeyError, OSError, ValueError) as error:
        sys.exit(f"Package receipt: {error}")
