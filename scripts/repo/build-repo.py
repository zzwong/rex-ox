#!/usr/bin/env python3
"""Build the unsigned APT and DNF repository tree from verified release assets.

  build-repo.py select LISTING > STAGE/plan.json
      Choose the releases to serve from a GitHub release listing (the JSON
      array from the releases API, or a list of its pages).
  build-repo.py verify STAGE
      Check every staged package against its Sigstore manifest with the
      pinned Cosign and the production trust root. Needs no network.
  build-repo.py build STAGE OUT [--summary FILE]
      Write the unsigned tree for STAGE/plan.json to OUT, which must not exist.

STAGE holds plan.json and one directory per tag with the assets the plan
lists under "downloads". The tree depends only on those files and
config.json, so the same inputs give the same bytes.
"""

import argparse
from contextlib import ExitStack
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parent
# Isolated Python omits the script directory from its import path.
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import release_verify  # noqa: E402
from release_manifest import _asset_name, _deb_asset_name, deb_manifest_name, manifest_name  # noqa: E402

CONFIG = HERE / "config.json"
TRUSTED_ROOT = SCRIPTS / "release" / "sigstore-trusted-root.json"
PRODUCT = "rex-ox"
# (RPM and manifest architecture, Debian architecture)
TARGETS = (("x86_64", "amd64"), ("aarch64", "arm64"))
TAG = re.compile(r"v(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})")
PUBLISHED = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z")
FINGERPRINT = re.compile(r"[0-9A-F]{40}")
PROOF_SUFFIX = ".sigstore.json"
RPM_BASEURL = f"https://github.com/{release_verify.PRODUCTION_REPOSITORY}/releases/download/"
# apt refuses to update from a source whose Origin, Label, Suite or Codename
# changed until the user accepts the change, so these stay fixed.
APT_RELEASE = (("Origin", "Rex Ox"), ("Label", "Rex Ox"), ("Suite", "stable"), ("Codename", "stable"))
APT_DIST = "apt/dists/stable"
APT_COMPONENT = "main"
APT_POOL = f"pool/{APT_COMPONENT}/r/{PRODUCT}"
# The files sign-repo.py signs; its SIGNED table must name the same paths.
SIGNED_INDEXES = (f"{APT_DIST}/Release", *(f"rpm/{arch}/repodata/repomd.xml" for arch, _ in TARGETS))
CONTROL_FIELDS_ADDED = {"Filename", "Size", "MD5sum", "SHA1", "SHA256", "SHA512"}
DAYS = ("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")
MONTHS = ("Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec")


def _unique_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("The JSON document repeats a key.")
    return result


def read_json(path):
    try:
        return json.loads(Path(path).read_text(encoding="utf-8"), object_pairs_hook=_unique_object)
    except (UnicodeError, json.JSONDecodeError) as error:
        raise ValueError(f"{path} is not valid JSON: {error}") from None


def version_key(tag):
    match = TAG.fullmatch(tag) if isinstance(tag, str) else None
    if match is None:
        raise ValueError(f"{tag!r} is not a release tag of the form vX.Y.Z.")
    return tuple(int(part) for part in match.groups())


def load_config(path=CONFIG):
    config = read_json(path)
    if not isinstance(config, dict) or config.keys() != {"schema", "floor", "keep", "withdrawn",
                                                          "archive_key_fingerprint"}:
        raise ValueError(f"{path} must have exactly schema, floor, keep, withdrawn and archive_key_fingerprint.")
    if config["schema"] != 1 or type(config["schema"]) is not int:
        raise ValueError(f"{path} has an unknown schema.")
    version_key(config["floor"])
    if type(config["keep"]) is not int or not 1 <= config["keep"] <= 10:
        raise ValueError(f"{path}: keep must be a whole number from 1 to 10.")
    withdrawn = config["withdrawn"]
    if not isinstance(withdrawn, list) or len(set(withdrawn)) != len(withdrawn):
        raise ValueError(f"{path}: withdrawn must be a list of distinct tags.")
    for tag in withdrawn:
        version_key(tag)
    fingerprint = config["archive_key_fingerprint"]
    if fingerprint is not None and not (isinstance(fingerprint, str) and FINGERPRINT.fullmatch(fingerprint)):
        raise ValueError(f"{path}: archive_key_fingerprint must be null or 40 uppercase hexadecimal digits.")
    return config


def published_epoch(value):
    if not isinstance(value, str) or not PUBLISHED.fullmatch(value):
        raise ValueError(f"{value!r} is not a UTC publication time like 2026-01-02T03:04:05Z.")
    return int(datetime.strptime(value, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc).timestamp())


def rfc2822(epoch):
    # strftime would follow the process locale; apt expects English names.
    moment = datetime.fromtimestamp(epoch, timezone.utc)
    return (f"{DAYS[moment.weekday()]}, {moment.day:02d} {MONTHS[moment.month - 1]} {moment.year} "
            f"{moment:%H:%M:%S} UTC")


def eligible(tag, config):
    return version_key(tag) >= version_key(config["floor"]) and tag not in config["withdrawn"]


def package_assets(tag, kinds=("deb", "rpm")):
    """Yield (kind, manifest arch, package name, manifest name) for each package of a release."""
    version = tag[1:]
    for arch, deb_arch in TARGETS:
        if "deb" in kinds:
            yield "deb", arch, _deb_asset_name(version, deb_arch), deb_manifest_name(version, deb_arch)
        if "rpm" in kinds:
            yield "rpm", arch, _asset_name("rpm", version, arch), manifest_name(version, arch)


def release_kinds(plan, tag):
    # Releases kept only for the previous generation's by-hash indexes need
    # their Debian packages alone.
    return ("deb", "rpm") if tag in [entry["tag"] for entry in plan["current"]] else ("deb",)


def plan_downloads(plan):
    downloads = {}
    for tag in dict.fromkeys(entry["tag"] for entry in plan["current"] + plan["previous"]):
        names = set()
        for _, _, package, manifest in package_assets(tag, release_kinds(plan, tag)):
            names.update((package, manifest, manifest + PROOF_SUFFIX))
        downloads[tag] = sorted(names)
    return downloads


def select_releases(listing, config):
    """Return the plan for a GitHub release listing.

    "current" is the newest `keep` eligible releases by version, newest first.
    "previous" is the set the repository served before the latest of them was
    published, which need not be the highest version.
    """
    if isinstance(listing, list) and listing and all(isinstance(page, list) for page in listing):
        listing = [item for page in listing for item in page]
    if not isinstance(listing, list):
        raise ValueError("The release listing must be a JSON array of releases.")
    published = {}
    for item in listing:
        if not isinstance(item, dict) or not isinstance(item.get("tag_name"), str):
            raise ValueError("Each release in the listing needs a tag_name.")
        tag = item["tag_name"]
        if type(item.get("draft")) is not bool or type(item.get("prerelease")) is not bool:
            raise ValueError(f"{tag}: the listing must say whether the release is a draft or prerelease.")
        if item["draft"] or item["prerelease"] or not TAG.fullmatch(tag) or not eligible(tag, config):
            continue
        if tag in published:
            raise ValueError(f"The listing names {tag} twice.")
        published_epoch(item.get("published_at"))
        assets = item.get("assets")
        if not isinstance(assets, list):
            raise ValueError(f"{tag}: the listing has no asset list.")
        names = {asset.get("name") for asset in assets if isinstance(asset, dict)}
        published[tag] = (item["published_at"], names)
    ordered = sorted(published, key=version_key, reverse=True)
    if not ordered:
        raise ValueError(f"No published release at or above {config['floor']} can be served.")
    keep = config["keep"]
    latest = max(ordered, key=lambda tag: (published_epoch(published[tag][0]), version_key(tag)))
    plan = {"schema": 1,
            "current": [{"tag": tag, "published_at": published[tag][0]} for tag in ordered[:keep]],
            "previous": [{"tag": tag, "published_at": published[tag][0]}
                         for tag in [tag for tag in ordered if tag != latest][:keep]]}
    plan["downloads"] = plan_downloads(plan)
    for tag, names in plan["downloads"].items():
        missing = sorted(set(names) - published[tag][1])
        if missing:
            raise ValueError(f"{tag} is missing {', '.join(missing)}. Withdraw it in config.json or publish the assets.")
    return plan


def newest_epoch(plan):
    """The latest publication time among the current releases: the tree's Date and revision."""
    return max(published_epoch(entry["published_at"]) for entry in plan["current"])


def check_plan(plan, config):
    """Reject a plan that config.json would not have produced."""
    if not isinstance(plan, dict) or plan.keys() != {"schema", "current", "previous", "downloads"} or plan["schema"] != 1:
        raise ValueError("plan.json must have exactly schema 1, current, previous and downloads.")
    lists = {}
    for name in ("current", "previous"):
        entries = plan[name]
        if not isinstance(entries, list) or len(entries) > config["keep"]:
            raise ValueError(f"plan.json: {name} must list at most {config['keep']} releases.")
        for entry in entries:
            if not isinstance(entry, dict) or entry.keys() != {"tag", "published_at"}:
                raise ValueError(f"plan.json: each {name} release needs exactly a tag and published_at.")
            if not eligible(entry["tag"], config):
                raise ValueError(f"plan.json: {entry['tag']} is below the floor or withdrawn.")
            published_epoch(entry["published_at"])
        tags = [entry["tag"] for entry in entries]
        if tags != sorted(set(tags), key=version_key, reverse=True):
            raise ValueError(f"plan.json: {name} must list distinct releases, newest first.")
        lists[name] = tags
    current, previous = lists["current"], lists["previous"]
    if not current:
        raise ValueError("plan.json lists no release to serve.")
    times = {}
    for entry in plan["current"] + plan["previous"]:
        if times.setdefault(entry["tag"], entry["published_at"]) != entry["published_at"]:
            raise ValueError(f"plan.json gives {entry['tag']} two publication times.")
    # previous is current without its latest publication, refilled with the
    # next older release when current was full.
    dropped = [tag for tag in current if tag not in previous]
    added = [tag for tag in previous if tag not in current]
    if (len(dropped) > 1 or len(added) > 1
            or (dropped and published_epoch(times[dropped[0]]) != newest_epoch(plan))
            or (added and (not dropped or len(current) < config["keep"]
                           or version_key(added[0]) >= version_key(current[-1])))):
        raise ValueError("plan.json: previous must be current without its latest publication, "
                         "then at most one older release.")
    if plan["downloads"] != plan_downloads(plan):
        raise ValueError("plan.json: downloads do not match the releases it lists.")


def staged_file(stage, tag, name):
    path = Path(stage) / tag / name
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"{tag} is missing {name} in the staged assets.")
    return path


def verify_stage(stage, plan, *, trusted_root, cosign):
    """Verify each staged package against its manifest, as install-release.sh --verify-only does.

    trusted_root is the bytes of scripts/release/sigstore-trusted-root.json and
    cosign the path from release_verify.pinned_cosign().
    """
    for tag in plan["downloads"]:
        for kind, arch, package, manifest in package_assets(tag, release_kinds(plan, tag)):
            path = staged_file(stage, tag, manifest)
            data = release_verify.verify_sigstore_manifest(
                path, staged_file(stage, tag, manifest + PROOF_SUFFIX), None, trusted_root, cosign,
                version=tag[1:], arch=arch, kind=kind)
            with release_verify.open_regular(staged_file(stage, tag, package)) as stream:
                release_verify.verify_asset(stream, package, release_verify.asset_record(data, kind))


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        while chunk := stream.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def gzip_stored(data):
    """Gzip with stored deflate blocks.

    zlib and zlib-ng compress the same input to different bytes, so a
    compressed Packages.gz would make Release depend on the build host.
    Packages is a few kilobytes, so storing it costs nothing that matters.
    """
    header = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\xff"
    blocks = []
    for start in range(0, max(len(data), 1), 0xFFFF):
        chunk = data[start:start + 0xFFFF]
        final = start + 0xFFFF >= len(data)
        blocks.append(struct.pack("<BHH", final, len(chunk), len(chunk) ^ 0xFFFF) + chunk)
    return header + b"".join(blocks) + struct.pack("<II", zlib.crc32(data), len(data) & 0xFFFFFFFF)


def control_fields(text):
    fields = {}
    for line in text.splitlines():
        if line and not line[0].isspace():
            name, separator, value = line.partition(":")
            if not separator or name in fields:
                raise ValueError(f"Unreadable control field line: {line!r}.")
            fields[name] = value.strip()
    return fields


def deb_stanza(path, *, version, deb_arch, dpkg_deb):
    result = subprocess.run([dpkg_deb, "-f", str(path)], capture_output=True, stdin=subprocess.DEVNULL,
                            env={"LC_ALL": "C", "PATH": os.environ.get("PATH", os.defpath)})
    if result.returncode:
        raise ValueError(f"dpkg-deb could not read {path.name}: {result.stderr.decode(errors='replace').strip()}")
    control = result.stdout.decode("utf-8").rstrip("\n")
    fields = control_fields(control)
    expected = {"Package": PRODUCT, "Version": f"{version}-1", "Architecture": deb_arch}
    for name, value in expected.items():
        if fields.get(name) != value:
            raise ValueError(f"{path.name} has {name} {fields.get(name)!r}, not {value!r}.")
    if fields.keys() & CONTROL_FIELDS_ADDED:
        raise ValueError(f"{path.name} has archive fields in its control file.")
    filename = f"{APT_POOL}/{path.name}"
    return f"{control}\nFilename: {filename}\nSize: {path.stat().st_size}\nSHA256: {sha256_file(path)}\n"


def packages_indexes(stage, tags, *, dpkg_deb):
    """Return {Debian architecture: Packages bytes} with releases oldest first."""
    indexes = {}
    for arch, deb_arch in TARGETS:
        stanzas = []
        for tag in sorted(tags, key=version_key):
            name = _deb_asset_name(tag[1:], deb_arch)
            stanzas.append(deb_stanza(staged_file(stage, tag, name), version=tag[1:], deb_arch=deb_arch,
                                      dpkg_deb=dpkg_deb))
        indexes[deb_arch] = "\n".join(stanzas).encode("utf-8")
    return indexes


def write_file(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "xb") as stream:
        stream.write(data)


def build_apt(stage, plan, out, *, dpkg_deb="dpkg-deb"):
    """Write apt/ under out: Packages for the current releases, by-hash copies for both generations."""
    current = [entry["tag"] for entry in plan["current"]]
    previous = [entry["tag"] for entry in plan["previous"]]
    dist = Path(out) / APT_DIST
    listed = []
    for generation, tags in (("current", current), ("previous", previous)):
        if not tags:
            continue
        for deb_arch, body in packages_indexes(stage, tags, dpkg_deb=dpkg_deb).items():
            directory = dist / APT_COMPONENT / f"binary-{deb_arch}"
            for name, data in (("Packages", body), ("Packages.gz", gzip_stored(body))):
                digest = hashlib.sha256(data).hexdigest()
                by_hash = directory / "by-hash" / "SHA256" / digest
                if not by_hash.exists():
                    write_file(by_hash, data)
                if generation == "current":
                    write_file(directory / name, data)
                    listed.append((f"{APT_COMPONENT}/binary-{deb_arch}/{name}", digest, len(data)))
    for tag in current:
        for _, deb_arch in TARGETS:
            name = _deb_asset_name(tag[1:], deb_arch)
            target = Path(out) / "apt" / APT_POOL / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(staged_file(stage, tag, name), target)
    date = newest_epoch(plan)
    lines = [f"{name}: {value}" for name, value in APT_RELEASE]
    lines += [f"Date: {rfc2822(date)}",
              f"Architectures: {' '.join(deb_arch for _, deb_arch in TARGETS)}",
              f"Components: {APT_COMPONENT}",
              "Acquire-By-Hash: yes",
              "SHA256:"]
    lines += [f" {digest} {size:>16} {path}" for path, digest, size in sorted(listed)]
    write_file(dist / "Release", ("\n".join(lines) + "\n").encode("ascii"))


def createrepo_version(createrepo_c):
    result = subprocess.run([createrepo_c, "--version"], capture_output=True, text=True,
                            env={"LC_ALL": "C", "PATH": os.environ.get("PATH", os.defpath)})
    if result.returncode or not result.stdout.strip():
        raise ValueError("createrepo_c --version failed.")
    return result.stdout.strip().splitlines()[0]


def build_rpm(stage, plan, out, *, createrepo_c="createrepo_c"):
    """Write rpm/<arch>/repodata/ under out, pointing each package at its release download.

    createrepo_c stamps primary.xml with each RPM's mtime and repomd.xml with
    the wall clock unless told otherwise, and ignores SOURCE_DATE_EPOCH.
    Copies of the RPMs get the latest publication time instead.
    """
    epoch = newest_epoch(plan)
    env = {"LC_ALL": "C", "TZ": "UTC", "PATH": os.environ.get("PATH", os.defpath)}
    with tempfile.TemporaryDirectory(prefix="rex-ox-createrepo-") as scratch:
        for arch, _ in TARGETS:
            work = Path(scratch) / arch
            for entry in plan["current"]:
                tag = entry["tag"]
                name = _asset_name("rpm", tag[1:], arch)
                # Each release downloads from its own tag directory, and xml:base
                # is one value per repository, so the tag is part of the href.
                copy = work / tag / name
                copy.parent.mkdir(parents=True)
                shutil.copyfile(staged_file(stage, tag, name), copy)
                os.utime(copy, (epoch, epoch))
            # No sqlite databases: 1.x omits them by default and 0.x writes them
            # with build-time content.
            result = subprocess.run(
                [createrepo_c, "--quiet", "--no-database", "--revision", str(epoch), "--set-timestamp-to-revision",
                 "--baseurl", RPM_BASEURL, str(work)],
                capture_output=True, text=True, env=env, stdin=subprocess.DEVNULL)
            if result.returncode:
                raise ValueError(f"createrepo_c failed for {arch}: {result.stderr.strip()}")
            shutil.copytree(work / "repodata", Path(out) / "rpm" / arch / "repodata")


def build_tree(stage, plan, config, out, *, dpkg_deb="dpkg-deb", createrepo_c="createrepo_c"):
    """Write the unsigned tree to out, which must not exist, and return its summary."""
    check_plan(plan, config)
    out = Path(out)
    if out.exists() or out.is_symlink():
        raise ValueError(f"{out} already exists. Choose a new output directory.")
    tool = createrepo_version(createrepo_c)
    with ExitStack() as cleanup:
        partial = Path(tempfile.mkdtemp(prefix=f".{out.name}.", dir=out.parent))
        cleanup.callback(shutil.rmtree, partial, ignore_errors=True)
        build_apt(stage, plan, partial, dpkg_deb=dpkg_deb)
        build_rpm(stage, plan, partial, createrepo_c=createrepo_c)
        partial.chmod(0o755)
        partial.rename(out)
    return summarize(out, plan, tool)


def tree_files(root):
    root = Path(root)
    return sorted(path.relative_to(root).as_posix() for path in root.rglob("*") if path.is_file())


def summarize(out, plan, tool):
    pool = {}
    for entry in plan["current"]:
        for _, deb_arch in TARGETS:
            pool[f"apt/{APT_POOL}/{_deb_asset_name(entry['tag'][1:], deb_arch)}"] = entry["tag"]
    files = [{"path": path, "size": (Path(out) / path).stat().st_size, "sha256": sha256_file(Path(out) / path),
              **({"release": pool[path]} if path in pool else {})} for path in tree_files(out)]
    by_path = {item["path"]: item["sha256"] for item in files}
    return {"current": [entry["tag"] for entry in plan["current"]],
            "previous": [entry["tag"] for entry in plan["previous"]],
            "createrepo_c": tool,
            "signed": {path: by_path[path] for path in SIGNED_INDEXES},
            "files": files}


def print_summary(summary):
    print(f"Repository tree for {', '.join(summary['current'])}"
          f" (previous generation: {', '.join(summary['previous']) or 'none'}).")
    print(f"DNF metadata from createrepo_c {summary['createrepo_c']}.")
    print("\nFiles to sign:\n")
    for path, digest in summary["signed"].items():
        print(f"    {digest}  {path}")
    print("\n| File | Release | Bytes | SHA-256 |\n| --- | --- | ---: | --- |")
    for item in summary["files"]:
        print(f"| `{item['path']}` | {item.get('release', '')} | {item['size']} | `{item['sha256']}` |")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--config", type=Path, default=CONFIG, help=argparse.SUPPRESS)
    commands = parser.add_subparsers(dest="command", required=True)
    select = commands.add_parser("select", help="print the plan for a release listing")
    select.add_argument("listing", type=Path)
    verify = commands.add_parser("verify", help="verify the staged packages against their manifests")
    verify.add_argument("stage", type=Path)
    build = commands.add_parser("build", help="write the unsigned repository tree")
    build.add_argument("stage", type=Path)
    build.add_argument("out", type=Path)
    build.add_argument("--summary", type=Path, help="also write the summary as JSON")
    args = parser.parse_args()
    try:
        config = load_config(args.config)
        if args.command == "select":
            print(json.dumps(select_releases(read_json(args.listing), config), indent=2))
            return
        plan = read_json(args.stage / "plan.json")
        check_plan(plan, config)
        if args.command == "verify":
            trusted_root = TRUSTED_ROOT.read_bytes()
            with release_verify.pinned_cosign() as cosign:
                verify_stage(args.stage, plan, trusted_root=trusted_root, cosign=cosign)
            print("Verified every staged package against its signed manifest.")
            return
        summary = build_tree(args.stage, plan, config, args.out)
        if args.summary:
            args.summary.write_text(json.dumps(summary, indent=2) + "\n")
        print_summary(summary)
    except (OSError, ValueError) as error:
        sys.exit(f"build-repo: {error}")


if __name__ == "__main__":
    main()
