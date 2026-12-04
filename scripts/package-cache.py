#!/usr/bin/env python3
"""Find trusted rehearsals and verify release package caches by target."""

import hashlib
from http.client import IncompleteRead
import json
import os
from pathlib import Path
import re
import sys
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


MAIN = "refs/heads/main"
X86 = "linux-x86_64"
ARM = "linux-aarch64"
ASSETS = Path("target/release-assets")
NUMBER = r"(?:0|[1-9][0-9]*)"
POSITIVE = r"[1-9][0-9]*"
DIGEST = r"([a-f0-9]{64})"
# Only parsed fields from an exact key may reach workflow outputs or release notes.
PRODUCER = rf"glibc-({NUMBER}\.{NUMBER}(?:\.{NUMBER})?)-run-({POSITIVE})-attempt-({POSITIVE})"
FIELDS = {
    X86: re.compile(rf"{DIGEST}-rpm-{DIGEST}-{PRODUCER}"),
    ARM: re.compile(rf"{DIGEST}-{PRODUCER}"),
}


def scope(event, ref, mode="legacy"):
    """Namespace, ref to read, permission to save after smoke."""
    if mode not in ("legacy", "hosted-preview"):
        raise ValueError("invalid package cache mode")
    preview = "preview" if mode == "legacy" else "hosted-preview"
    if event == "push" and ref.startswith("refs/tags/") and mode == "legacy":
        return "release", MAIN, False
    if event == "workflow_dispatch" and ref.startswith("refs/heads/"):
        if ref == MAIN:
            # Hosted rehearsals build fresh; only the retired tag job read these packages from main.
            return ("release", None, True) if mode == "legacy" else (preview, None, False)
        return preview, ref, True
    if event == "pull_request" and re.fullmatch(r"refs/pull/[1-9][0-9]*/merge", ref):
        # The preview job admits only same-repository, non-draft PRs.
        return preview, ref, True
    return "", None, False


def fields(target, prefix, key):
    if key.startswith(prefix) and (match := FIELDS[target].fullmatch(key[len(prefix):])):
        *digests, glibc, run, attempt = match.groups()
        return digests, glibc, run, attempt
    raise ValueError("invalid rehearsal cache key")


def lookup(repo, ref, target, prefix):
    query = urlencode(dict(ref=ref, key=prefix, sort="created_at", direction="desc", per_page=1))
    url = f'{os.environ["GITHUB_API_URL"]}/repos/{repo}/actions/caches?{query}'
    request = Request(url, headers={"Authorization": f'Bearer {os.environ["GH_TOKEN"]}'})
    try:
        with urlopen(request, timeout=30) as response:
            entries = json.load(response)["actions_caches"]
    except HTTPError as error:
        throttled = error.code == 403 and (
            error.headers.get("X-RateLimit-Remaining") == "0" or "Retry-After" in error.headers
        )
        if not throttled and error.code != 429 and not 500 <= error.code < 600:
            raise
        print(f"::warning::Cache lookup returned HTTP {error.code}; building from source")
        return None
    except (TimeoutError, ConnectionError, IncompleteRead, URLError):
        print("::warning::Cache lookup unavailable; building from source")
        return None
    if entries == []:
        return None
    entry, = entries
    if entry["ref"] != ref:
        raise ValueError("package cache entry belongs to a different ref")
    fields(target, prefix, entry["key"])
    return entry["key"]


def verify_file(asset, manifest, expected):
    with asset.open("rb") as file:
        digest = hashlib.file_digest(file, "sha256").hexdigest()
    if expected and expected != digest:
        raise ValueError(f"{asset.name} digest does not match the rehearsal key")
    checksum = f"{digest}  {asset.name}"
    line = (checksum + "\n").encode("ascii")
    if manifest.stat().st_size != len(line) or manifest.read_bytes() != line:
        raise ValueError(f"{manifest.name} does not match the expected asset name and digest")
    return digest, checksum


def verify(target, version, expected=None):
    directory = ASSETS / target
    archive = directory / f"rex-ox-{version}-{target}.tar.gz"
    manifest = directory / ("SHA256SUMS" if target == X86 else "SHA256SUMS-aarch64")
    files = [(archive, manifest)]
    if target == X86:
        rpm = directory / f"rex-ox-{version}-1.x86_64.rpm"
        files.append((rpm, directory / f"{rpm.name}.sha256"))
    paths = {path for pair in files for path in pair}
    if any(path.is_symlink() for path in (directory, *directory.parents, *paths)):
        raise ValueError("package files and directories must not be symlinks")
    if not all(path.is_file() for path in paths):
        raise ValueError("expected regular package and checksum files")
    if set(directory.iterdir()) != paths:
        raise ValueError("unexpected files in package directory")
    return [verify_file(asset, manifest, digest)
            for (asset, manifest), digest in zip(files, expected or [None] * len(files), strict=True)]


def handoff_parts(env, target, sha):
    if env["GITHUB_EVENT_NAME"] != "push" or not env["GITHUB_REF"].startswith("refs/tags/"):
        raise ValueError("release handoff is only available on a tag push")
    run, attempt = env["GITHUB_RUN_ID"], env["GITHUB_RUN_ATTEMPT"]
    if not all(re.fullmatch(POSITIVE, value) for value in (run, attempt)):
        raise ValueError("expected a numeric handoff run and attempt")
    return f"rex-ox-release-{run}-", attempt, f"-package-{sha}-{target}"


def check_handoff_key(env, target, sha):
    prefix, attempt, suffix = handoff_parts(env, target, sha)
    key = env["HANDOFF_KEY"]
    match = re.fullmatch(rf"{re.escape(prefix)}({POSITIVE}){re.escape(suffix)}", key)
    # Partial reruns retain successful jobs' outputs from earlier attempts.
    if not match or int(match[1]) > int(attempt):
        raise ValueError("expected a release handoff key from this run and checkout")
    return key


def verify_handoff(env, target, version, key):
    if env["CACHE_HIT"] != "true" or env["MATCHED_KEY"] != key:
        raise ValueError("restore did not return the exact release handoff key")
    trusted = [env["CHECKSUM"]]
    if target == X86:
        trusted.append(env["RPM_CHECKSUM"])
    checksums = [checksum for _, checksum in verify(target, version)]
    if checksums != trusted:
        raise ValueError("package checksums do not match the trusted handoff checksums")


def output(**fields):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as file:
        for key, value in fields.items():
            print(f"{key.replace('_', '-')}={value}", file=file)


def main(command):
    env = os.environ
    target, sha = env["PACKAGE_TARGET"], env["PACKAGE_SHA"]
    if target not in FIELDS:
        raise ValueError("expected PACKAGE_TARGET to be linux-x86_64 or linux-aarch64")
    if not re.fullmatch("[a-f0-9]{40}", sha):
        raise ValueError("expected a full checkout SHA")
    if command == "handoff-key":
        output(key="".join(handoff_parts(env, target, sha)))
        return
    if command == "check-handoff-key":
        output(key=check_handoff_key(env, target, sha))
        return

    version = env["VERSION"]
    if not re.fullmatch(rf"{NUMBER}\.{NUMBER}\.{NUMBER}", version):
        raise ValueError("expected a numeric workspace version")
    if command == "verify-handoff":
        verify_handoff(env, target, version, check_handoff_key(env, target, sha))
        return

    namespace, ref, can_save = scope(env["GITHUB_EVENT_NAME"], env["GITHUB_REF"], env.get("PACKAGE_CACHE_MODE", "legacy"))
    prefix = f"rex-ox-package-v2-{namespace}-{sha}-{target}-{version}-"
    if command == "lookup":
        if ref and (key := lookup(env["GITHUB_REPOSITORY"], ref, target, prefix)):
            output(key=key)
        return

    expected = None
    if env["CACHE_HIT"] == "true":
        if not ref or env["MATCHED_KEY"] != env["CANDIDATE"]:
            raise ValueError("restore did not return the exact rehearsal key")
        expected, glibc, run, attempt = fields(target, prefix, env["CANDIDATE"])
    else:
        if env.get("MATCHED_KEY"):
            raise ValueError("restore did not return the exact rehearsal key")
        glibc, run, attempt = env["BUILD_GLIBC"], env["GITHUB_RUN_ID"], env["GITHUB_RUN_ATTEMPT"]
    (tar_digest, checksum), *rpm = verify(target, version, expected)
    rpm_digest, rpm_checksum = rpm[0] if rpm else ("", "")
    digests = f"{tar_digest}-rpm-{rpm_digest}" if rpm else tar_digest
    key = f"{prefix}{digests}-glibc-{glibc}-run-{run}-attempt-{attempt}"
    fields(target, prefix, key)
    output(requires=f"glibc {glibc} or newer", checksum=checksum, rpm_checksum=rpm_checksum, producer_run=run,
           producer_attempt=attempt, save_key=key if can_save and not expected else "")
    source = f'{env["GITHUB_SERVER_URL"]}/{env["GITHUB_REPOSITORY"]}/actions/runs/{run}/attempts/{attempt}'
    message = f"{'Restored from' if expected else 'Built in'} [run {run}, attempt {attempt}]({source}). Requires glibc {glibc} or newer.\n\n    {checksum}"
    if rpm_checksum:
        message += f"\n    {rpm_checksum}"
    print(message)
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        print(message, file=summary)


if __name__ == "__main__":
    commands = ("lookup", "verify", "handoff-key", "check-handoff-key", "verify-handoff")
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        sys.exit("usage: package-cache.py " + " | ".join(commands))
    try:
        main(sys.argv[1])
    except (KeyError, OSError, ValueError) as error:
        sys.exit(f"package-cache: {error}")
