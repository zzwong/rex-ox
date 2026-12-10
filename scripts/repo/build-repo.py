#!/usr/bin/env python3
"""Build the unsigned APT and DNF repository tree from verified release assets.

  build-repo.py select --latest TAG LISTING > STAGE/plan.json
      Choose the releases to serve from a GitHub release listing (the JSON
      array from the releases API, or a list of its pages). TAG is the
      release GitHub marks as latest; nothing newer is served.
  build-repo.py build STAGE OUT [--summary FILE]
      Verify every staged package against its Sigstore manifest with the
      Cosign on PATH and the production trust root, then write the unsigned
      tree for STAGE/plan.json to OUT, which must not exist. Needs no network.

STAGE holds plan.json and one directory per tag with the assets the plan
lists under "downloads". The build uses those files and config.json.
Package indexes are generated with apt-ftparchive, gzip and createrepo_c.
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
import subprocess
import sys
import tempfile
import time
from typing import NamedTuple
import xml.etree.ElementTree as ElementTree

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE.parent
# Isolated Python omits the script directory from its import path.
for directory in (HERE, SCRIPTS):
    if str(directory) not in sys.path:
        sys.path.insert(0, str(directory))

import release_verify  # noqa: E402
from repo_config import CONFIG, TAG, read_json, timestamp_epoch, version_key, withdrawn_times  # noqa: E402,F401
from repo_config import load_config  # noqa: E402
from release_manifest import DEB_ARCH, _asset_name, _deb_asset_name, deb_manifest_name, manifest_name, parse_deb_manifest, parse_manifest  # noqa: E402
from release.sigstore import REPOSITORY, ROOT, verify_blob  # noqa: E402

PRODUCT = "rex-ox"
# (RPM and manifest architecture, Debian architecture)
TARGETS = (("x86_64", "amd64"), ("aarch64", "arm64"))
PROOF_SUFFIX = ".sigstore.json"
RPM_BASEURL = f"https://github.com/{REPOSITORY}/releases/download/"
# apt refuses to update from a source whose Origin, Label, Suite or Codename
# changed until the user accepts the change, so these stay fixed.
APT_RELEASE = (("Origin", "Rex Ox"), ("Label", "Rex Ox"), ("Suite", "stable"), ("Codename", "stable"))
APT_DIST = "apt/dists/stable"
APT_COMPONENT = "main"
APT_POOL = f"pool/{APT_COMPONENT}/r/{PRODUCT}"
# The files sign-repo.py signs; its SIGNED table must name the same paths.
SIGNED_INDEXES = (f"{APT_DIST}/Release", *(f"rpm/{arch}/repodata/repomd.xml" for arch, _ in TARGETS))
INDEX_FIELDS = re.compile(r"^(Architecture|Filename|Package|SHA256|Size|Version):([^\n]*)", re.I | re.M)
DAYS = ("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")
MONTHS = ("Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec")
REPO_NS = {"repo": "http://linux.duke.edu/metadata/repo", "common": "http://linux.duke.edu/metadata/common"}
XML_BASE = "{http://www.w3.org/XML/1998/namespace}base"


class Package(NamedTuple):
    """A verified private copy of a release package."""
    path: Path
    sha256: str
    size: int


def rfc2822(epoch: float) -> str:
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


def plan_from_eligible(releases, config, latest_publication):
    """Return the plan for {tag: published_at} of every eligible release.

    latest_publication is the latest publication time of any published
    release in the listing, eligible or not.

    "current" is the newest `keep` releases by version, newest first.
    "previous" drops the most recently published eligible release before
    applying `keep`. This estimates the prior selection from publication
    order, without a record of which tag GitHub marked as latest then.
    """
    ordered = sorted(releases, key=version_key, reverse=True)
    if not ordered:
        raise ValueError(f"No published release at or above {config['floor']} can be served.")
    keep = config["keep"]
    latest = max(ordered, key=lambda tag: (timestamp_epoch(releases[tag]), version_key(tag)))

    def entries(tags):
        return [{"tag": tag, "published_at": releases[tag]} for tag in tags]

    if timestamp_epoch(latest_publication) < timestamp_epoch(releases[latest]):
        raise ValueError(f"{latest} was published after the latest publication time in the plan.")
    plan = {"schema": 1, "latest_publication": latest_publication,
            "eligible": entries(ordered), "current": entries(ordered[:keep]),
            "previous": entries([tag for tag in ordered if tag != latest][:keep])}
    plan["downloads"] = plan_downloads(plan)
    return plan


def select_releases(listing, config, *, latest=None, now=None):
    """Return the plan for a GitHub release listing.

    latest is the tag of the release GitHub marks as latest. Releases with
    a higher version are left out: the installer and the update notice
    follow GitHub's latest release, and a release published as "not
    latest" must not reach enrolled machines through the repository first.
    They still count toward Date, which may only move forward.

    now (epoch seconds, default the current time) bounds withdrawal times,
    so a mistyped future time cannot hold Date ahead of real publications.
    """
    ceiling = None if latest is None else version_key(latest)
    latest_listed = False
    if isinstance(listing, list) and listing and all(isinstance(page, list) for page in listing):
        listing = [item for page in listing for item in page]
    if not isinstance(listing, list):
        raise ValueError("The release listing must be a JSON array of releases.")
    withdrawals = withdrawn_times(config)
    now = time.time() if now is None else now
    for tag, withdrawn_at in withdrawals.items():
        if timestamp_epoch(withdrawn_at) > now:
            raise ValueError(f"config.json withdraws {tag} at {withdrawn_at}, which is in the future.")
    published, assets, latest_publication = {}, {}, None
    for item in listing:
        if not isinstance(item, dict) or not isinstance(item.get("tag_name"), str):
            raise ValueError("Each release in the listing needs a tag_name.")
        tag = item["tag_name"]
        if type(item.get("draft")) is not bool or type(item.get("prerelease")) is not bool:
            raise ValueError(f"{tag}: the listing must say whether the release is a draft or prerelease.")
        if item["draft"] or item["prerelease"] or not TAG.fullmatch(tag):
            continue
        # Every publication counts toward Date, even one below the floor or
        # past keep, so changing either never moves Date back.
        moment = timestamp_epoch(item.get("published_at"))
        if latest_publication is None or moment > timestamp_epoch(latest_publication):
            latest_publication = item["published_at"]
        if tag in withdrawals and timestamp_epoch(withdrawals[tag]) < timestamp_epoch(item.get("published_at")):
            raise ValueError(f"config.json withdraws {tag} before it was published. Use the time of the withdrawal.")
        latest_listed = latest_listed or tag == latest
        if ceiling is not None and version_key(tag) > ceiling:
            continue
        if not eligible(tag, config):
            continue
        if tag in published:
            raise ValueError(f"The listing names {tag} twice.")
        timestamp_epoch(item.get("published_at"))
        if not isinstance(item.get("assets"), list):
            raise ValueError(f"{tag}: the listing has no asset list.")
        published[tag] = item["published_at"]
        assets[tag] = {asset.get("name") for asset in item["assets"] if isinstance(asset, dict)}
    if latest is not None and not latest_listed:
        raise ValueError(f"The listing has no published release {latest}, which GitHub marks as latest.")
    if not published:
        raise ValueError(f"No published release at or above {config['floor']} can be served.")
    plan = plan_from_eligible(published, config, latest_publication)
    for tag, names in plan["downloads"].items():
        missing = sorted(set(names) - assets[tag])
        if missing:
            raise ValueError(f"{tag} is missing {', '.join(missing)}. Withdraw it in config.json or publish the assets.")
    return plan


def check_plan(plan, config):
    """Reject a plan that config.json and select_releases would not have produced."""
    if (not isinstance(plan, dict)
            or plan.keys() != {"schema", "latest_publication", "eligible", "current", "previous", "downloads"}
            or type(plan["schema"]) is not int or plan["schema"] != 1):
        raise ValueError("plan.json must have exactly schema 1, latest_publication, eligible, current, previous "
                         "and downloads.")
    timestamp_epoch(plan["latest_publication"])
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
    if plan != plan_from_eligible(releases, config, plan["latest_publication"]):
        raise ValueError("plan.json does not match the selection for its eligible releases and config.json.")


def newest_epoch(plan, config):
    """The tree's Date and DNF revision.

    The latest publication of any release in the listing or withdrawal in
    config.json. Raising the floor, lowering keep or withdrawing the newest
    release must not move Date back: apt keeps its old index without an
    error when Date goes backwards.
    """
    times = [plan["latest_publication"], *withdrawn_times(config).values()]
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


def verify_stage(stage, plan, private):
    """Copy each staged package into private and verify the copy against its manifest.

    Returns {(tag, name): Package}. Every later step reads only these
    copies, so the bytes indexed are the bytes verified.
    """
    packages = {}
    for tag in plan["downloads"]:
        documents = Path(private) / "manifests" / tag
        documents.mkdir(parents=True)
        for kind, arch, name, manifest in package_assets(tag, release_kinds(plan, tag)):
            path, bundle = documents / manifest, documents / (manifest + PROOF_SUFFIX)
            raw = release_verify._read_bounded(staged_file(stage, tag, path.name), release_verify.MAX_BYTES, "manifest")
            proof = release_verify._read_bounded(staged_file(stage, tag, bundle.name), release_verify.MAX_BUNDLE_BYTES, "proof")
            path.write_bytes(raw)
            bundle.write_bytes(proof)
            if kind == "deb":
                data = parse_deb_manifest(raw, version=tag[1:], arch=DEB_ARCH[arch])
            else:
                data = parse_manifest(raw, version=tag[1:], arch=arch)
            verify_blob(path, bundle, tag, ROOT, commit=data["commit"])
            record = release_verify.asset_record(data, kind)
            copy = Path(private) / ("deb" if kind == "deb" else f"rpm/{arch}") / tag / name
            snapshot(staged_file(stage, tag, name), copy)
            with release_verify.open_regular(copy) as stream:
                release_verify.verify_asset(stream, name, record)
                size = os.fstat(stream.fileno()).st_size
            packages[tag, name] = Package(copy, record["sha256"], size)
    return packages


def index_command(*args, cwd=None, data=None):
    env = {"LC_ALL": "C", "TZ": "UTC", "PATH": os.environ.get("PATH", os.defpath)}
    result = subprocess.run(args, cwd=cwd, env=env, input=data, capture_output=True,
                            stdin=None if data is not None else subprocess.DEVNULL)
    if result.returncode:
        raise ValueError(f"{args[0]} failed: {result.stderr.decode(errors='replace').strip()}")
    return result.stdout


def apt_indexes(apt, served, packages, tags, *, apt_ftparchive):
    for _, arch in TARGETS:
        pool = Path(APT_POOL) / arch
        (apt / pool).mkdir(parents=True)
        expected = []
        for tag in tags:
            name = _deb_asset_name(tag[1:], arch)
            filename = pool / name
            package = packages[tag, name]
            target = served / filename
            if not target.exists():
                shutil.copyfile(package.path, target)
            if apt != served:
                os.link(target, apt / filename)
            expected.append([("architecture", arch), ("filename", filename.as_posix()), ("package", PRODUCT),
                             ("sha256", package.sha256), ("size", str(package.size)), ("version", f"{tag[1:]}-1")])
        body = index_command(apt_ftparchive, "-a", arch, "packages", pool.as_posix(), cwd=apt)
        actual = [sorted((name.lower(), value.strip()) for name, value in INDEX_FIELDS.findall(stanza))
                  for stanza in body.decode("utf-8").strip().split("\n\n")]
        if sorted(actual) != sorted(expected):
            raise ValueError(f"The {arch} Packages index does not list exactly the verified packages for {', '.join(tags)}.")
        yield arch, (("Packages", body), ("Packages.gz", index_command("gzip", "-n", "-c", data=body)))


def write_file(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "xb") as stream:
        stream.write(data)


def write_by_hash(directory, data):
    digest = hashlib.sha256(data).hexdigest()
    target = directory / "by-hash" / "SHA256" / digest
    if not target.exists():
        write_file(target, data)


def build_apt(packages, plan, config, out, *, apt_ftparchive="apt-ftparchive"):
    """Write current indexes and rebuild by-hash indexes and pool files for both selections."""
    apt = Path(out) / "apt"
    dist = Path(out) / APT_DIST
    dist.mkdir(parents=True)
    current = [entry["tag"] for entry in plan["current"]]
    previous = [entry["tag"] for entry in plan["previous"]]
    for arch, variants in apt_indexes(apt, apt, packages, current, apt_ftparchive=apt_ftparchive):
        directory = dist / APT_COMPONENT / f"binary-{arch}"
        for name, data in variants:
            write_file(directory / name, data)

    # Scan before writing Release and by-hash files so the digest list covers only the current indexes.
    settings = (*APT_RELEASE, ("Date", rfc2822(newest_epoch(plan, config))),
                ("Architectures", " ".join(arch for _, arch in TARGETS)),
                ("Components", APT_COMPONENT), ("Acquire-By-Hash", "yes"),
                # Advertise only the hash algorithm the by-hash directories serve.
                ("MD5", "false"), ("SHA1", "false"), ("SHA512", "false"), ("SHA256", "true"))
    options = [arg for key, value in settings for arg in ("-o", f"APT::FTPArchive::Release::{key}={value}")]
    release = index_command(apt_ftparchive, *options, "release", dist.relative_to(apt).as_posix(), cwd=apt)
    write_file(dist / "Release", release)
    for _, arch in TARGETS:
        directory = dist / APT_COMPONENT / f"binary-{arch}"
        for name in ("Packages", "Packages.gz"):
            write_by_hash(directory, (directory / name).read_bytes())

    if previous:
        # The older selection needs its own scan tree, but its URLs must still point into the served pool.
        with tempfile.TemporaryDirectory(dir=apt) as older:
            for arch, variants in apt_indexes(Path(older), apt, packages, previous, apt_ftparchive=apt_ftparchive):
                for _, data in variants:
                    write_by_hash(dist / APT_COMPONENT / f"binary-{arch}", data)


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


def primary_locations(repodata):
    """Return [(xml:base, href, sha256)] for each package in repodata's primary.xml."""
    repomd = ElementTree.parse(repodata / "repomd.xml").getroot()
    hrefs = []
    for data in repomd.findall("repo:data", REPO_NS):
        if data.get("type") != "primary":
            continue
        location = data.find("repo:location", REPO_NS)
        if location is None:
            raise ValueError(f"{repodata}/repomd.xml has a primary entry without a location.")
        hrefs.append(location.get("href"))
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


def generate_rpm_metadata(packages_dir, destination, *, epoch, baseurl=None, createrepo_c="createrepo_c"):
    """Write repodata/ under destination for the RPMs in packages_dir."""
    destination.mkdir(parents=True, exist_ok=True)
    # createrepo_c 0.x defaults to writing sqlite databases with build-time content.
    options = ["--baseurl", baseurl] if baseurl is not None else []
    index_command(createrepo_c, "--quiet", "--no-database", "--revision", str(epoch), "--set-timestamp-to-revision",
                  "--outputdir", str(destination), *options, str(packages_dir))


def build_rpm(packages, plan, config, out, private, *, createrepo_c="createrepo_c"):
    """Write rpm/<arch>/repodata/ under out, pointing each package at its release download.

    createrepo_c stamps primary.xml with each RPM's mtime and repomd.xml with
    the wall clock unless told otherwise, and ignores SOURCE_DATE_EPOCH.
    The private copies get the tree's Date instead.
    """
    epoch = newest_epoch(plan, config)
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
        destination = Path(out) / "rpm" / arch
        generate_rpm_metadata(work, destination, epoch=epoch, baseurl=RPM_BASEURL, createrepo_c=createrepo_c)
        if sorted(primary_locations(destination / "repodata")) != sorted(expected):
            raise ValueError(f"The {arch} primary.xml does not list exactly the verified packages.")


def build_tree(stage, plan, config, out, *, apt_ftparchive="apt-ftparchive", createrepo_c="createrepo_c"):
    """Verify the staged packages, write the unsigned tree to out, which must not exist, and return its summary."""
    check_plan(plan, config)
    out = Path(out)
    if out.exists() or out.is_symlink():
        raise ValueError(f"{out} already exists. Choose a new output directory.")
    tool = createrepo_version(createrepo_c)
    with ExitStack() as cleanup:
        private = cleanup.enter_context(tempfile.TemporaryDirectory(prefix="rex-ox-repo-build-"))
        packages = verify_stage(stage, plan, private)
        partial = Path(tempfile.mkdtemp(prefix=f".{out.name}.", dir=out.parent))
        cleanup.callback(shutil.rmtree, partial, ignore_errors=True)
        build_apt(packages, plan, config, partial, apt_ftparchive=apt_ftparchive)
        build_rpm(packages, plan, config, partial, private, createrepo_c=createrepo_c)
        partial.chmod(0o755)
        partial.rename(out)
    return summarize(out, plan, config, tool)


def tree_files(root):
    root = Path(root)
    return sorted(path.relative_to(root).as_posix() for path in root.rglob("*") if path.is_file())


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        while chunk := stream.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def summarize(out, plan, config, tool):
    pool = {}
    for entry in plan["current"] + plan["previous"]:
        for _, deb_arch in TARGETS:
            pool[f"apt/{APT_POOL}/{deb_arch}/{_deb_asset_name(entry['tag'][1:], deb_arch)}"] = entry["tag"]
    files = [{"path": path, "size": (Path(out) / path).stat().st_size, "sha256": sha256_file(Path(out) / path),
              **({"release": pool[path]} if path in pool else {})} for path in tree_files(out)]
    by_path = {item["path"]: item["sha256"] for item in files}
    return {"date": rfc2822(newest_epoch(plan, config)),
            "current": [entry["tag"] for entry in plan["current"]],
            "previous": [entry["tag"] for entry in plan["previous"]],
            "createrepo_c": tool,
            "signed": {path: by_path[path] for path in SIGNED_INDEXES},
            "files": files}


def print_summary(summary):
    print(f"Repository tree for {', '.join(summary['current'])}"
          f" (previous generation: {', '.join(summary['previous']) or 'none'}).")
    print(f"Release Date and DNF revision: {summary['date']}.")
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
    select.add_argument("--latest", required=True, metavar="TAG", help="the release GitHub marks as latest")
    select.add_argument("listing", type=Path)
    build = commands.add_parser("build", help="verify the staged packages and write the unsigned repository tree")
    build.add_argument("stage", type=Path)
    build.add_argument("out", type=Path)
    build.add_argument("--summary", type=Path, help="also write the summary as JSON")
    args = parser.parse_args()
    try:
        config = load_config()
        if args.command == "select":
            print(json.dumps(select_releases(read_json(args.listing), config, latest=args.latest), indent=2))
            return
        plan = read_json(args.stage / "plan.json")
        summary = build_tree(args.stage, plan, config, args.out)
        if args.summary:
            args.summary.write_text(json.dumps(summary, indent=2) + "\n")
        print_summary(summary)
    except (OSError, ValueError) as error:
        sys.exit(f"build-repo: {error}")


if __name__ == "__main__":
    main()
