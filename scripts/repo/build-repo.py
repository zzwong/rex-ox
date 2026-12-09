#!/usr/bin/env python3
"""Build the unsigned APT and DNF repository tree from verified release assets.

  build-repo.py select LISTING > STAGE/plan.json
      Choose the releases to serve from a GitHub release listing (the JSON
      array from the releases API, or a list of its pages).
  build-repo.py build STAGE OUT [--summary FILE]
      Verify every staged package against its Sigstore manifest with the
      pinned Cosign and the production trust root, then write the unsigned
      tree for STAGE/plan.json to OUT, which must not exist. Needs no network.

STAGE holds plan.json and one directory per tag with the assets the plan
lists under "downloads". The tree depends only on those files and
config.json, so the same inputs give the same bytes.
"""

import argparse
from contextlib import ExitStack
from datetime import datetime, timezone
import gzip
import hashlib
import json
import lzma
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from typing import NamedTuple
import xml.etree.ElementTree as ElementTree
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
TIMESTAMP = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z")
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
REPO_NS = {"repo": "http://linux.duke.edu/metadata/repo", "common": "http://linux.duke.edu/metadata/common"}
XML_BASE = "{http://www.w3.org/XML/1998/namespace}base"


class Package(NamedTuple):
    """A verified private copy of a release package."""
    path: Path
    sha256: str
    size: int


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


def timestamp_epoch(value):
    if not isinstance(value, str) or not TIMESTAMP.fullmatch(value):
        raise ValueError(f"{value!r} is not a UTC time like 2026-01-02T03:04:05Z.")
    return int(datetime.strptime(value, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc).timestamp())


def load_config(path=CONFIG):
    config = read_json(path)
    if not isinstance(config, dict) or config.keys() != {"schema", "floor", "keep", "withdrawn",
                                                          "archive_key_fingerprint"}:
        raise ValueError(f"{path} must have exactly schema, floor, keep, withdrawn and archive_key_fingerprint.")
    if type(config["schema"]) is not int or config["schema"] != 1:
        raise ValueError(f"{path} has an unknown schema.")
    version_key(config["floor"])
    if type(config["keep"]) is not int or not 1 <= config["keep"] <= 10:
        raise ValueError(f"{path}: keep must be a whole number from 1 to 10.")
    withdrawn = config["withdrawn"]
    if not isinstance(withdrawn, list) or not all(
            isinstance(entry, dict) and entry.keys() == {"tag", "withdrawn_at"} for entry in withdrawn):
        raise ValueError(f"{path}: withdrawn must list objects with exactly a tag and withdrawn_at.")
    for entry in withdrawn:
        version_key(entry["tag"])
        timestamp_epoch(entry["withdrawn_at"])
    if len({entry["tag"] for entry in withdrawn}) != len(withdrawn):
        raise ValueError(f"{path}: withdrawn names a tag twice.")
    fingerprint = config["archive_key_fingerprint"]
    if fingerprint is not None and not (isinstance(fingerprint, str) and FINGERPRINT.fullmatch(fingerprint)):
        raise ValueError(f"{path}: archive_key_fingerprint must be null or 40 uppercase hexadecimal digits.")
    return config


def withdrawn_times(config):
    return {entry["tag"]: entry["withdrawn_at"] for entry in config["withdrawn"]}


def rfc2822(epoch):
    # strftime would follow the process locale; apt expects English names.
    moment = datetime.fromtimestamp(epoch, timezone.utc)
    return (f"{DAYS[moment.weekday()]}, {moment.day:02d} {MONTHS[moment.month - 1]} {moment.year} "
            f"{moment:%H:%M:%S} UTC")


def eligible(tag, config):
    return version_key(tag) >= version_key(config["floor"]) and tag not in withdrawn_times(config)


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


def plan_from_eligible(releases, config):
    """Return the plan for {tag: published_at} of every eligible release.

    "current" is the newest `keep` releases by version, newest first.
    "previous" is the set the repository served before the latest
    publication among all eligible releases, which need not be the highest
    version.
    """
    ordered = sorted(releases, key=version_key, reverse=True)
    if not ordered:
        raise ValueError(f"No published release at or above {config['floor']} can be served.")
    keep = config["keep"]
    latest = max(ordered, key=lambda tag: (timestamp_epoch(releases[tag]), version_key(tag)))

    def entries(tags):
        return [{"tag": tag, "published_at": releases[tag]} for tag in tags]

    plan = {"schema": 1, "eligible": entries(ordered), "current": entries(ordered[:keep]),
            "previous": entries([tag for tag in ordered if tag != latest][:keep])}
    plan["downloads"] = plan_downloads(plan)
    return plan


def select_releases(listing, config):
    """Return the plan for a GitHub release listing."""
    if isinstance(listing, list) and listing and all(isinstance(page, list) for page in listing):
        listing = [item for page in listing for item in page]
    if not isinstance(listing, list):
        raise ValueError("The release listing must be a JSON array of releases.")
    withdrawals = withdrawn_times(config)
    published, assets = {}, {}
    for item in listing:
        if not isinstance(item, dict) or not isinstance(item.get("tag_name"), str):
            raise ValueError("Each release in the listing needs a tag_name.")
        tag = item["tag_name"]
        if type(item.get("draft")) is not bool or type(item.get("prerelease")) is not bool:
            raise ValueError(f"{tag}: the listing must say whether the release is a draft or prerelease.")
        if item["draft"] or item["prerelease"] or not TAG.fullmatch(tag):
            continue
        if tag in withdrawals and timestamp_epoch(withdrawals[tag]) < timestamp_epoch(item.get("published_at")):
            raise ValueError(f"config.json withdraws {tag} before it was published. Use the time of the withdrawal.")
        if not eligible(tag, config):
            continue
        if tag in published:
            raise ValueError(f"The listing names {tag} twice.")
        timestamp_epoch(item.get("published_at"))
        if not isinstance(item.get("assets"), list):
            raise ValueError(f"{tag}: the listing has no asset list.")
        published[tag] = item["published_at"]
        assets[tag] = {asset.get("name") for asset in item["assets"] if isinstance(asset, dict)}
    plan = plan_from_eligible(published, config)
    for tag, names in plan["downloads"].items():
        missing = sorted(set(names) - assets[tag])
        if missing:
            raise ValueError(f"{tag} is missing {', '.join(missing)}. Withdraw it in config.json or publish the assets.")
    return plan


def check_plan(plan, config):
    """Reject a plan that config.json and select_releases would not have produced."""
    if (not isinstance(plan, dict) or plan.keys() != {"schema", "eligible", "current", "previous", "downloads"}
            or type(plan["schema"]) is not int or plan["schema"] != 1):
        raise ValueError("plan.json must have exactly schema 1, eligible, current, previous and downloads.")
    releases = {}
    if not isinstance(plan["eligible"], list):
        raise ValueError("plan.json: eligible must list releases.")
    for entry in plan["eligible"]:
        if not isinstance(entry, dict) or entry.keys() != {"tag", "published_at"}:
            raise ValueError("plan.json: each eligible release needs exactly a tag and published_at.")
        if not eligible(entry["tag"], config):
            raise ValueError(f"plan.json: {entry['tag']} is below the floor or withdrawn.")
        timestamp_epoch(entry["published_at"])
        if releases.setdefault(entry["tag"], entry["published_at"]) != entry["published_at"]:
            raise ValueError(f"plan.json lists {entry['tag']} twice.")
    if plan != plan_from_eligible(releases, config):
        raise ValueError("plan.json does not match the selection for its eligible releases and config.json.")


def newest_epoch(plan, config):
    """The tree's Date and DNF revision.

    The latest publication among the current releases or withdrawal in
    config.json. Withdrawing the newest release must not move Date back:
    apt keeps its old index without an error when Date goes backwards.
    """
    times = [entry["published_at"] for entry in plan["current"]] + list(withdrawn_times(config).values())
    return max(timestamp_epoch(value) for value in times)


def staged_file(stage, tag, name):
    path = Path(stage) / tag / name
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"{tag} is missing {name} in the staged assets.")
    return path


def snapshot(source, target):
    target.parent.mkdir(parents=True, exist_ok=True)
    with release_verify.open_regular(source) as stream, open(target, "xb") as copy:
        shutil.copyfileobj(stream, copy)


def verify_stage(stage, plan, private, *, trusted_root, cosign):
    """Copy each staged package into private and verify the copy against its manifest.

    Returns {(tag, name): Package}. Every later step reads only these
    copies, so the bytes indexed are the bytes verified. trusted_root is the
    bytes of scripts/release/sigstore-trusted-root.json and cosign the path
    from release_verify.pinned_cosign().
    """
    packages = {}
    for tag in plan["downloads"]:
        for kind, arch, name, manifest in package_assets(tag, release_kinds(plan, tag)):
            data = release_verify.verify_sigstore_manifest(
                staged_file(stage, tag, manifest), staged_file(stage, tag, manifest + PROOF_SUFFIX), None,
                trusted_root, cosign, version=tag[1:], arch=arch, kind=kind)
            record = release_verify.asset_record(data, kind)
            copy = Path(private) / ("deb" if kind == "deb" else f"rpm/{arch}") / tag / name
            snapshot(staged_file(stage, tag, name), copy)
            with release_verify.open_regular(copy) as stream:
                release_verify.verify_asset(stream, name, record)
                size = os.fstat(stream.fileno()).st_size
            packages[tag, name] = Package(copy, record["sha256"], size)
    return packages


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


def deb_stanza(package, name, *, version, deb_arch, dpkg_deb):
    result = subprocess.run([dpkg_deb, "-f", str(package.path)], capture_output=True, stdin=subprocess.DEVNULL,
                            env={"LC_ALL": "C", "PATH": os.environ.get("PATH", os.defpath)})
    if result.returncode:
        raise ValueError(f"dpkg-deb could not read {name}: {result.stderr.decode(errors='replace').strip()}")
    control = result.stdout.decode("utf-8").rstrip("\n")
    fields = control_fields(control)
    expected = {"Package": PRODUCT, "Version": f"{version}-1", "Architecture": deb_arch}
    for field, value in expected.items():
        if fields.get(field) != value:
            raise ValueError(f"{name} has {field} {fields.get(field)!r}, not {value!r}.")
    if fields.keys() & CONTROL_FIELDS_ADDED:
        raise ValueError(f"{name} has archive fields in its control file.")
    return f"{control}\nFilename: {APT_POOL}/{name}\nSize: {package.size}\nSHA256: {package.sha256}\n"


def packages_indexes(packages, tags, *, dpkg_deb):
    """Return {Debian architecture: Packages bytes} with releases oldest first."""
    indexes = {}
    for _, deb_arch in TARGETS:
        stanzas = []
        for tag in sorted(tags, key=version_key):
            name = _deb_asset_name(tag[1:], deb_arch)
            stanzas.append(deb_stanza(packages[tag, name], name, version=tag[1:], deb_arch=deb_arch,
                                      dpkg_deb=dpkg_deb))
        indexes[deb_arch] = "\n".join(stanzas).encode("utf-8")
    return indexes


def write_file(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "xb") as stream:
        stream.write(data)


def build_apt(packages, plan, config, out, *, dpkg_deb="dpkg-deb"):
    """Write apt/ under out: Packages for the current releases, by-hash copies for both generations."""
    current = [entry["tag"] for entry in plan["current"]]
    previous = [entry["tag"] for entry in plan["previous"]]
    dist = Path(out) / APT_DIST
    listed = []
    for generation, tags in (("current", current), ("previous", previous)):
        if not tags:
            continue
        for deb_arch, body in packages_indexes(packages, tags, dpkg_deb=dpkg_deb).items():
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
            shutil.copyfile(packages[tag, name].path, target)
    lines = [f"{name}: {value}" for name, value in APT_RELEASE]
    lines += [f"Date: {rfc2822(newest_epoch(plan, config))}",
              f"Architectures: {' '.join(deb_arch for _, deb_arch in TARGETS)}",
              f"Components: {APT_COMPONENT}",
              "Acquire-By-Hash: yes",
              "SHA256:"]
    lines += [f" {digest} {size:>16} {path}" for path, digest, size in sorted(listed)]
    write_file(dist / "Release", ("\n".join(lines) + "\n").encode("ascii"))


def createrepo_version(createrepo_c="createrepo_c"):
    result = subprocess.run([createrepo_c, "--version"], capture_output=True, text=True, stdin=subprocess.DEVNULL,
                            env={"LC_ALL": "C", "PATH": os.environ.get("PATH", os.defpath)})
    if result.returncode or not result.stdout.strip():
        raise ValueError("createrepo_c --version failed.")
    return result.stdout.strip().splitlines()[0]


def decompress(name, data):
    if name.endswith(".gz"):
        return gzip.decompress(data)
    if name.endswith(".xz"):
        return lzma.decompress(data)
    if name.endswith(".zst"):
        try:
            from compression import zstd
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


def primary_locations(repodata):
    """Return [(xml:base, href, sha256)] for each package in repodata's primary.xml."""
    repomd = ElementTree.parse(repodata / "repomd.xml").getroot()
    hrefs = [data.find("repo:location", REPO_NS).get("href")
             for data in repomd.findall("repo:data", REPO_NS) if data.get("type") == "primary"]
    if len(hrefs) != 1:
        raise ValueError(f"{repodata}/repomd.xml must name one primary file.")
    primary = ElementTree.fromstring(decompress(hrefs[0], (repodata.parent / hrefs[0]).read_bytes()))
    locations = []
    for package in primary.findall("common:package", REPO_NS):
        checksum = package.find("common:checksum", REPO_NS)
        location = package.find("common:location", REPO_NS)
        if checksum is None or location is None or checksum.get("type") != "sha256":
            raise ValueError(f"{hrefs[0]} lists a package without a SHA-256 location.")
        locations.append((location.get(XML_BASE), location.get("href"), checksum.text))
    return locations


def build_rpm(packages, plan, config, out, private, *, createrepo_c="createrepo_c"):
    """Write rpm/<arch>/repodata/ under out, pointing each package at its release download.

    createrepo_c stamps primary.xml with each RPM's mtime and repomd.xml with
    the wall clock unless told otherwise, and ignores SOURCE_DATE_EPOCH.
    The private copies get the tree's Date instead.
    """
    epoch = newest_epoch(plan, config)
    env = {"LC_ALL": "C", "TZ": "UTC", "PATH": os.environ.get("PATH", os.defpath)}
    for arch, _ in TARGETS:
        # Each release downloads from its own tag directory, and xml:base is
        # one value per repository, so the tag is part of the href.
        work = Path(private) / "rpm" / arch
        expected = set()
        for entry in plan["current"]:
            name = _asset_name("rpm", entry["tag"][1:], arch)
            package = packages[entry["tag"], name]
            os.utime(package.path, (epoch, epoch))
            expected.add((RPM_BASEURL, f"{entry['tag']}/{name}", package.sha256))
        # No sqlite databases: 1.x omits them by default and 0.x writes them
        # with build-time content.
        result = subprocess.run(
            [createrepo_c, "--quiet", "--no-database", "--revision", str(epoch), "--set-timestamp-to-revision",
             "--baseurl", RPM_BASEURL, str(work)],
            capture_output=True, text=True, env=env, stdin=subprocess.DEVNULL)
        if result.returncode:
            raise ValueError(f"createrepo_c failed for {arch}: {result.stderr.strip()}")
        if sorted(primary_locations(work / "repodata")) != sorted(expected):
            raise ValueError(f"The {arch} primary.xml does not list exactly the verified packages.")
        shutil.copytree(work / "repodata", Path(out) / "rpm" / arch / "repodata")


def build_tree(stage, plan, config, out, *, trusted_root, cosign, dpkg_deb="dpkg-deb", createrepo_c="createrepo_c"):
    """Verify the staged packages, write the unsigned tree to out, which must not exist, and return its summary."""
    check_plan(plan, config)
    out = Path(out)
    if out.exists() or out.is_symlink():
        raise ValueError(f"{out} already exists. Choose a new output directory.")
    tool = createrepo_version(createrepo_c)
    with ExitStack() as cleanup:
        private = cleanup.enter_context(tempfile.TemporaryDirectory(prefix="rex-ox-repo-build-"))
        packages = verify_stage(stage, plan, private, trusted_root=trusted_root, cosign=cosign)
        partial = Path(tempfile.mkdtemp(prefix=f".{out.name}.", dir=out.parent))
        cleanup.callback(shutil.rmtree, partial, ignore_errors=True)
        build_apt(packages, plan, config, partial, dpkg_deb=dpkg_deb)
        build_rpm(packages, plan, config, partial, private, createrepo_c=createrepo_c)
        partial.chmod(0o755)
        partial.rename(out)
    return summarize(out, plan, tool)


def tree_files(root):
    root = Path(root)
    return sorted(path.relative_to(root).as_posix() for path in root.rglob("*") if path.is_file())


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        while chunk := stream.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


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
    commands = parser.add_subparsers(dest="command", required=True)
    select = commands.add_parser("select", help="print the plan for a release listing")
    select.add_argument("listing", type=Path)
    build = commands.add_parser("build", help="verify the staged packages and write the unsigned repository tree")
    build.add_argument("stage", type=Path)
    build.add_argument("out", type=Path)
    build.add_argument("--summary", type=Path, help="also write the summary as JSON")
    args = parser.parse_args()
    try:
        config = load_config()
        if args.command == "select":
            print(json.dumps(select_releases(read_json(args.listing), config), indent=2))
            return
        plan = read_json(args.stage / "plan.json")
        trusted_root = TRUSTED_ROOT.read_bytes()
        with release_verify.pinned_cosign() as cosign:
            summary = build_tree(args.stage, plan, config, args.out, trusted_root=trusted_root, cosign=cosign)
        if args.summary:
            args.summary.write_text(json.dumps(summary, indent=2) + "\n")
        print_summary(summary)
    except (OSError, ValueError) as error:
        sys.exit(f"build-repo: {error}")


if __name__ == "__main__":
    main()
