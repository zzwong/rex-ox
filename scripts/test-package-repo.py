#!/usr/bin/env python3
"""Exercise the APT and DNF repository generator and its signing wrapper offline.

On Debian or Ubuntu, install apt-utils, rpm, createrepo-c, gzip, gpg,
gpg-agent and gpgv. On Fedora, install rpm-build, rpm-sign, createrepo_c,
dpkg and gnupg2; apt-ftparchive is Debian-only, so the APT tests skip
there. The tests also use dpkg-deb and may need zstd with createrepo_c 1.x.
Tests skip if a required tool is missing, except under GitHub Actions.
"""

from email.utils import parsedate_to_datetime
import gzip
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import stat
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ElementTree
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED, ZIP_STORED

SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
sys.path.insert(0, str(SCRIPTS))
import release_manifest  # noqa: E402


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), SCRIPTS / "repo" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


build = load("build-repo")
sign = load("sign-repo")
artifact = load("artifact")

CONFIG = {"schema": 1, "floor": "v1.2.0", "keep": 3, "withdrawn": [], "archive_key_fingerprint": None}
COMMIT = "c" * 40
PUBLISHED = {
    "v1.1.0": "2026-11-20T10:00:00Z",
    "v1.2.0": "2026-12-09T07:14:58Z",
    "v1.9.0": "2027-01-05T10:00:00Z",
    "v1.10.0": "2027-02-02T09:30:00Z",
    "v1.11.0": "2027-03-02T12:00:00Z",
}
NEWEST_DATE = "Tue, 02 Mar 2027 12:00:00 UTC"
# The fixture releases are dated in 2027; selection runs as if after them.
NOW = 1811808000  # 2027-06-01T00:00:00Z
NEWEST_EPOCH = 1803988800
ARCHIVE_KEY = ROOT / "packaging" / "repo" / "rex-ox-archive-key.asc"
PAGES_URL = "https://zzwong.github.io/rex-ox"
CI_TOOLS = "the CI dependencies job installs it with scripts/ci.sh packages scripts"


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def require(test, *tools):
    missing = [tool for tool in tools if shutil.which(tool) is None]
    if missing:
        message = f"needs {', '.join(missing)}; {CI_TOOLS}"
        if os.environ.get("GITHUB_ACTIONS") == "true":
            test.fail(message)
        test.skipTest(message)


def release_entry(tag, *, draft=False, prerelease=False, drop=()):
    names = {name for kind, _, package, manifest in build.package_assets(tag)
             for name in (package, manifest, manifest + build.PROOF_SUFFIX)}
    assets = [{"name": name} for name in sorted(names - set(drop))]
    return {"tag_name": tag, "published_at": PUBLISHED.get(tag, "2027-04-01T00:00:00Z"), "draft": draft,
            "prerelease": prerelease, "assets": assets}


def select(releases, config):
    return build.select_releases(releases, config, now=NOW)


def listing(*tags):
    return [release_entry(tag) for tag in tags]


FULL_LISTING = listing("v1.10.0", "v1.1.0", "v1.11.0", "v1.2.0", "v1.9.0")


class Packages:
    """Synthetic .deb and .rpm fixtures, built once per name."""

    def __init__(self, root):
        self.root = Path(root)
        self.built = {}

    def deb(self, version, deb_arch, *, control_version=None):
        key = ("deb", version, deb_arch, control_version)
        if key not in self.built:
            tree = self.root / "deb-tree" / "-".join(filter(None, (version, deb_arch, control_version)))
            (tree / "DEBIAN").mkdir(parents=True)
            # dpkg-deb refuses a control directory that a strict umask left private.
            (tree / "DEBIAN").chmod(0o755)
            (tree / "usr/share/rex-ox-fixture").mkdir(parents=True)
            (tree / "usr/share/rex-ox-fixture/version").write_text(version + "\n")
            (tree / "DEBIAN/control").write_text(
                f"Package: rex-ox\nVersion: {control_version or version}-1\nArchitecture: {deb_arch}\n"
                "Maintainer: Lab Alpha <lab-alpha@example.invalid>\nInstalled-Size: 1\nSection: x11\n"
                "Priority: optional\nDescription: Synthetic terminal client\n"
                " Fixture package for the repository tests.\n .\n Second paragraph.\n")
            output = self.root / "debs" / tree.name / release_manifest._deb_asset_name(version, deb_arch)
            output.parent.mkdir(parents=True)
            subprocess.run(["dpkg-deb", "--root-owner-group", "--build", str(tree), str(output)], check=True,
                           capture_output=True, env=os.environ | {"SOURCE_DATE_EPOCH": "1704110400"})
            self.built[key] = output
        return self.built[key]

    def rpm(self, version, arch):
        key = ("rpm", version, arch)
        if key not in self.built:
            top = self.root / "rpmbuild"
            spec = self.root / "rex-ox.spec"
            if not spec.exists():
                self.root.mkdir(parents=True, exist_ok=True)
                spec.write_text(
                    "Name: rex-ox\nVersion: %{fixture_version}\nRelease: 1\nSummary: Synthetic terminal client\n"
                    "License: MIT\n%description\nFixture package for the repository tests.\n"
                    "%install\nmkdir -p %{buildroot}/usr/share/rex-ox-fixture\n"
                    "echo %{version} > %{buildroot}/usr/share/rex-ox-fixture/version\n"
                    "%files\n/usr/share/rex-ox-fixture/version\n")
            subprocess.run(
                ["rpmbuild", "--quiet", "--target", arch, "-bb", str(spec),
                 "--define", f"_topdir {top}", "--define", f"fixture_version {version}",
                 "--define", "_buildhost build-01.example.invalid", "--define", "debug_package %{nil}",
                 "--define", "use_source_date_epoch_as_buildtime 1", "--define", "clamp_mtime_to_source_date_epoch 1"],
                check=True, capture_output=True,
                env=os.environ | {"SOURCE_DATE_EPOCH": "1704110400", "HOME": str(self.root)})
            self.built[key] = top / "RPMS" / arch / release_manifest._asset_name("rpm", version, arch)
        return self.built[key]


# Runs build-repo.py's command line with only the Cosign calls stubbed, as Fixture does.
DRIVER = """
import importlib.util, sys
spec = importlib.util.spec_from_file_location("build_repo", sys.argv[1])
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
build.verify_blob = lambda *args, **kwargs: None
sys.argv = sys.argv[1:]
build.main()
"""


class Fixture(unittest.TestCase):
    """A private scratch directory that also receives the tools' temporary files.

    Manifest parsing and the package digest checks run for real.
    """

    @classmethod
    def setUpClass(cls):
        cls.class_root = Path(tempfile.mkdtemp(prefix="rex-ox-repo-test-"))
        cls.addClassCleanup(shutil.rmtree, cls.class_root, ignore_errors=True)
        cls.packages = Packages(cls.class_root / "packages")

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir=self.class_root)))
        self.scratch = self.root / "tmp"
        self.scratch.mkdir()
        self.enterContext(patch.object(tempfile, "tempdir", str(self.scratch)))
        self.cosign_calls = self.enterContext(patch.object(build, "verify_blob"))

    def tearDown(self):
        self.assertEqual(list(self.scratch.iterdir()), [], "a temporary directory was left behind")

    def stage(self, plan, *, real=("deb", "rpm"), name="stage"):
        """Write plan.json and the plan's downloads; kinds not in real get placeholder bytes."""
        stage = self.root / name
        stage.mkdir()
        (stage / "plan.json").write_text(json.dumps(plan, indent=2))
        for tag, names in plan["downloads"].items():
            (stage / tag).mkdir()
            for kind, arch, package, _ in build.package_assets(tag):
                if kind in real:
                    deb_arch = release_manifest.DEB_ARCH[arch]
                    source = self.packages.deb(tag[1:], deb_arch) if kind == "deb" else self.packages.rpm(tag[1:], arch)
                    shutil.copyfile(source, stage / tag / package)
                else:
                    (stage / tag / package).write_bytes(f"synthetic {package}".encode())
            self.write_manifests(stage, tag)
            self.assertEqual(sorted(path.name for path in (stage / tag).iterdir()), names)
        return stage

    @staticmethod
    def write_manifests(stage, tag):
        version = tag[1:]
        for arch, deb_arch in build.TARGETS:
            tarball = sha256(f"synthetic tarball {arch}".encode())
            package = stage / tag / release_manifest._deb_asset_name(version, deb_arch)
            data = release_manifest.encode_deb_manifest(
                version=version, arch=deb_arch, commit=COMMIT, tar_sha256=tarball,
                sha256=sha256(package.read_bytes()), min_glibc="2.17")
            (stage / tag / release_manifest.deb_manifest_name(version, deb_arch)).write_bytes(data)
            package = stage / tag / release_manifest._asset_name("rpm", version, arch)
            data = release_manifest.encode_manifest(
                version=version, arch=arch, commit=COMMIT, min_glibc="2.17",
                digests={"tar": tarball, "rpm": sha256(package.read_bytes())})
            (stage / tag / release_manifest.manifest_name(version, arch)).write_bytes(data)
        for manifest in (stage / tag).glob("*manifest-v1.json"):
            (stage / tag / (manifest.name + build.PROOF_SUFFIX)).write_text("{}\n")

    def verified(self, stage, plan):
        private = Path(tempfile.mkdtemp(prefix="private-", dir=self.root))
        return build.verify_stage(stage, plan, private)

    @staticmethod
    def tree(root):
        return {path: (Path(root) / path).read_bytes() for path in build.tree_files(root)}


def tags(entries):
    return [entry["tag"] for entry in entries]


class SelectionTests(unittest.TestCase):
    def test_keeps_the_newest_three_at_or_above_the_floor_in_version_order(self):
        extra = [release_entry("v1.12.0", draft=True), release_entry("v1.12.0", prerelease=True),
                 {**release_entry("v1.12.0"), "tag_name": "nightly"}]
        releases = [entry for entry in FULL_LISTING if entry["tag_name"] != "v1.2.0"]
        releases.append({**release_entry("v1.2.0"), "assets": []})
        plan = select(releases + extra, CONFIG)
        self.assertEqual(plan["current"], [{"tag": tag, "published_at": PUBLISHED[tag]}
                                           for tag in ("v1.11.0", "v1.10.0", "v1.9.0")])
        self.assertEqual(tags(plan["eligible"]), ["v1.11.0", "v1.10.0", "v1.9.0", "v1.2.0"])
        self.assertEqual({tag: len(names) for tag, names in plan["downloads"].items()},
                         {"v1.11.0": 12, "v1.10.0": 12, "v1.9.0": 12})
        build.check_plan(plan, CONFIG)

    def test_serves_nothing_newer_than_the_latest_release(self):
        plan = build.select_releases(FULL_LISTING, CONFIG, latest="v1.10.0", now=NOW)
        self.assertEqual(tags(plan["current"]), ["v1.10.0", "v1.9.0", "v1.2.0"])
        self.assertEqual(tags(plan["eligible"]), ["v1.10.0", "v1.9.0", "v1.2.0"])
        self.assertNotIn("v1.11.0", plan["downloads"])
        # The newer publication still counts, so Date never moves back when it becomes latest.
        self.assertEqual(build.newest_epoch(plan, CONFIG), NEWEST_EPOCH)
        build.check_plan(plan, CONFIG)
        self.assertEqual(build.select_releases(FULL_LISTING, CONFIG, latest="v1.11.0", now=NOW),
                         select(FULL_LISTING, CONFIG))

    def test_rejects_a_latest_release_the_listing_does_not_publish(self):
        for name, releases in (("absent", FULL_LISTING),
                               ("prerelease", FULL_LISTING + [release_entry("v1.12.0", prerelease=True)]),
                               ("draft", FULL_LISTING + [release_entry("v1.12.0", draft=True)])):
            with self.subTest(name), self.assertRaisesRegex(ValueError, "no published release v1.12.0"):
                build.select_releases(releases, CONFIG, latest="v1.12.0", now=NOW)
        with self.assertRaisesRegex(ValueError, "No published release at or above v1.2.0"):
            build.select_releases(FULL_LISTING, CONFIG, latest="v1.1.0", now=NOW)
        with self.assertRaisesRegex(ValueError, "not a release tag"):
            build.select_releases(FULL_LISTING, CONFIG, latest="latest", now=NOW)

    def test_accepts_a_paginated_listing(self):
        pages = [FULL_LISTING[:2], FULL_LISTING[2:]]
        self.assertEqual(select(pages, CONFIG), select(FULL_LISTING, CONFIG))

    def test_withdrawn_release_is_not_downloaded(self):
        config = {**CONFIG, "withdrawn": [{"tag": "v1.10.0", "withdrawn_at": "2027-03-05T00:00:00Z"}]}
        plan = select(FULL_LISTING, config)
        self.assertEqual(tags(plan["current"]), ["v1.11.0", "v1.9.0", "v1.2.0"])
        self.assertNotIn("v1.10.0", plan["downloads"])
        build.check_plan(plan, config)
        # A plan made before the withdrawal is refused once config.json withdraws the release.
        with self.assertRaisesRegex(ValueError, "v1.10.0 is below the floor or withdrawn"):
            build.check_plan(select(FULL_LISTING, CONFIG), config)

    def test_withdrawing_the_newest_release_never_moves_date_back(self):
        before = build.newest_epoch(select(FULL_LISTING, CONFIG), CONFIG)
        for withdrawn_at in (PUBLISHED["v1.11.0"], "2027-03-10T00:00:00Z"):
            config = {**CONFIG, "withdrawn": [{"tag": "v1.11.0", "withdrawn_at": withdrawn_at}]}
            plan = select(FULL_LISTING, config)
            self.assertEqual(tags(plan["current"]), ["v1.10.0", "v1.9.0", "v1.2.0"])
            with self.subTest(withdrawn_at):
                self.assertEqual(build.newest_epoch(plan, config), build.timestamp_epoch(withdrawn_at))
                self.assertGreaterEqual(build.newest_epoch(plan, config), before)
        config = {**CONFIG, "withdrawn": [{"tag": "v1.11.0", "withdrawn_at": "2027-03-01T00:00:00Z"}]}
        with self.assertRaisesRegex(ValueError, "withdraws v1.11.0 before it was published"):
            select(FULL_LISTING, config)

    def test_raising_the_floor_or_lowering_keep_never_moves_date_back(self):
        releases = [{**release_entry(tag), "published_at": published} for tag, published in (
            ("v1.2.0", "2027-01-01T00:00:00Z"), ("v1.3.0", "2027-02-01T00:00:00Z"),
            ("v1.4.0", "2027-03-01T00:00:00Z"), ("v1.2.1", "2027-03-05T00:00:00Z"))]
        releases.append({**release_entry("v1.5.0", prerelease=True), "published_at": "2027-04-01T00:00:00Z"})
        dates = {}
        for name, config in (("base", CONFIG), ("floor", {**CONFIG, "floor": "v1.3.0"}), ("keep", {**CONFIG, "keep": 1})):
            plan = select(releases, config)
            build.check_plan(plan, config)
            dates[name] = build.rfc2822(build.newest_epoch(plan, config))
        self.assertEqual(dates, dict.fromkeys(("base", "floor", "keep"), "Fri, 05 Mar 2027 00:00:00 UTC"))

    def test_rejects_a_withdrawal_in_the_future(self):
        config = {**CONFIG, "withdrawn": [{"tag": "v1.10.0", "withdrawn_at": "2027-06-01T00:00:01Z"}]}
        with self.assertRaisesRegex(ValueError, "withdraws v1.10.0 at 2027-06-01T00:00:01Z, which is in the future"):
            select(FULL_LISTING, config)
        self.assertEqual(tags(select(FULL_LISTING, {**config, "withdrawn": [
            {"tag": "v1.10.0", "withdrawn_at": "2027-06-01T00:00:00Z"}]})["current"]), ["v1.11.0", "v1.9.0", "v1.2.0"])

    def test_rejects_a_release_missing_one_of_its_four_packages(self):
        broken = [entry for entry in FULL_LISTING if entry["tag_name"] != "v1.10.0"]
        broken.append(release_entry("v1.10.0", drop=["rex-ox-1.10.0-1.aarch64.rpm"]))
        with self.assertRaisesRegex(ValueError, r"v1\.10\.0 is missing rex-ox-1\.10\.0-1\.aarch64\.rpm"):
            select(broken, CONFIG)
        # Withdrawing it is the way past.
        config = {**CONFIG, "withdrawn": [{"tag": "v1.10.0", "withdrawn_at": "2027-03-05T00:00:00Z"}]}
        self.assertNotIn("v1.10.0", select(broken, config)["downloads"])

    def test_rejects_unclear_listings(self):
        cases = {
            "names v1.2.0 twice": listing("v1.2.0", "v1.2.0"),
            "not a UTC time": [{**release_entry("v1.2.0"), "published_at": "2026-12-09 07:14:58"}],
            "draft or prerelease": [{key: value for key, value in release_entry("v1.2.0").items() if key != "draft"}],
            "no asset list": [{key: value for key, value in release_entry("v1.2.0").items() if key != "assets"}],
            "No published release at or above v1.2.0": listing("v1.1.0"),
        }
        for message, releases in cases.items():
            with self.subTest(message), self.assertRaisesRegex(ValueError, message):
                select(releases, CONFIG)

    def test_rejects_edited_plans(self):
        plan = select(FULL_LISTING, CONFIG)
        edits = {
            "does not match": [
                lambda p: p["current"].reverse(),
                lambda p: p["downloads"]["v1.11.0"].pop(),
                lambda p: p["downloads"].update({"v1.2.0": ["rex-ox_1.2.0-1_amd64.deb"]}),
                lambda p: p["eligible"].pop(0),
            ],
            "published after the latest publication": [lambda p: p.update(latest_publication="2027-03-02T11:59:59Z")],
            "not a UTC time": [lambda p: p.update(latest_publication="2027-03-02")],
            "lists v1.10.0 twice": [lambda p: p["eligible"].append({"tag": "v1.10.0", "published_at": PUBLISHED["v1.9.0"]})],
            "schema 1": [lambda p: p.update(schema=True)],
        }
        for message, changes in edits.items():
            for index, edit in enumerate(changes):
                edited = json.loads(json.dumps(plan))
                edit(edited)
                with self.subTest(message, index=index), self.assertRaisesRegex(ValueError, message):
                    build.check_plan(edited, CONFIG)

    def test_dates_use_english_names_in_utc(self):
        self.assertEqual(build.timestamp_epoch(PUBLISHED["v1.11.0"]), NEWEST_EPOCH)
        self.assertEqual(build.rfc2822(NEWEST_EPOCH), NEWEST_DATE)
        self.assertEqual(build.rfc2822(build.timestamp_epoch(PUBLISHED["v1.2.0"])), "Wed, 09 Dec 2026 07:14:58 UTC")


class ConfigTests(unittest.TestCase):
    def test_committed_config_matches_the_retention_policy(self):
        config = build.load_config()
        self.assertEqual((config["floor"], config["keep"]), ("v1.2.0", 3))

    def test_fingerprint_is_pinned_with_the_committed_archive_key(self):
        fingerprint = build.load_config()["archive_key_fingerprint"]
        if not ARCHIVE_KEY.exists():
            self.assertIsNone(fingerprint, f"Pin archive_key_fingerprint together with {ARCHIVE_KEY.relative_to(ROOT)}.")
            return
        require(self, "gpg")
        with sign.gnupg_home() as home:
            self.assertEqual(sign.certificate_fingerprint(ARCHIVE_KEY, home), fingerprint)

    def test_rejects_malformed_config(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        withdrawal = {"tag": "v1.3.0", "withdrawn_at": "2027-01-01T00:00:00Z"}
        for edit in ({"keep": 0}, {"floor": "1.2.0"}, {"schema": True}, {"withdrawn": ["v1.3.0"]},
                     {"withdrawn": [withdrawal, withdrawal]}, {"withdrawn": [{**withdrawal, "withdrawn_at": "2027-01-01"}]},
                     {"withdrawn": [{"tag": "v1.3.0"}]}, {"archive_key_fingerprint": "abc"}, {"extra": True}):
            path = root / "config.json"
            path.write_text(json.dumps({**CONFIG, **edit}))
            with self.subTest(edit), self.assertRaises(ValueError):
                build.load_config(path)

    def test_withdrawal_entries_are_never_removed(self):
        # Date relies on every withdrawal time, so history may only add entries.
        git = shutil.which("git")
        if git is None or subprocess.run([git, "-C", str(ROOT), "rev-parse", "--git-dir"],
                                         capture_output=True).returncode:
            self.skipTest("needs a git checkout of the repository")
        current = {(entry["tag"], entry["withdrawn_at"]) for entry in build.load_config()["withdrawn"]}
        commits = subprocess.run([git, "-C", str(ROOT), "log", "--format=%H", "--", "scripts/repo/config.json"],
                                 capture_output=True, text=True, check=True).stdout.split()
        for commit in commits:
            old = json.loads(subprocess.run([git, "-C", str(ROOT), "show", f"{commit}:scripts/repo/config.json"],
                                            capture_output=True, text=True, check=True).stdout)
            for entry in old["withdrawn"]:
                with self.subTest(commit=commit, entry=entry):
                    self.assertIn((entry["tag"], entry["withdrawn_at"]), current)

    def test_manual_setup_files_name_the_served_repository(self):
        sources = (ROOT / "packaging/repo/rex-ox.sources").read_text()
        fields = dict(line.split(": ", 1) for line in sources.splitlines())
        release = dict(build.APT_RELEASE)
        self.assertEqual(fields, {"Types": "deb", "URIs": f"{PAGES_URL}/{build.APT_DIST.split('/')[0]}",
                                  "Suites": release["Suite"], "Components": build.APT_COMPONENT,
                                  "Signed-By": "/etc/apt/keyrings/rex-ox.asc"})
        self.assertEqual(build.APT_DIST, f"apt/dists/{release['Suite']}")
        lines = (ROOT / "packaging/repo/rex-ox.repo").read_text().splitlines()
        self.assertEqual(lines[0], "[rex-ox]")
        settings = dict(line.split("=", 1) for line in lines[1:])
        self.assertEqual(settings["baseurl"], f"{PAGES_URL}/rpm/$basearch")
        self.assertEqual({arch for arch, _ in build.TARGETS}, {"x86_64", "aarch64"})
        # dnf checks both the signed repomd.xml and the archive signature on each RPM.
        self.assertEqual((settings["repo_gpgcheck"], settings["gpgcheck"]), ("1", "1"))
        # dnf imports a key without asking only from a file:/// URL under /etc/pki/rpm-gpg.
        self.assertEqual(settings["gpgkey"], "file:///etc/pki/rpm-gpg/RPM-GPG-KEY-rex-ox")
        self.assertEqual(settings["auto_import_local_keys"], "1")


class ArtifactTests(unittest.TestCase):
    INDEXES = ["apt/dists/stable/InRelease", "apt/dists/stable/Release.gpg", "rpm/x86_64/repodata/repomd.xml.asc"]

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))

    def download(self, members, name="download"):
        """Write a zip of {name: bytes or ZipInfo-and-bytes} into a new download directory and return its digest."""
        directory = self.root / name
        directory.mkdir()
        with ZipFile(directory / "artifact.zip", "w") as archive:
            for member, data in members.items():
                if isinstance(member, ZipInfo):
                    archive.writestr(member, data)
                else:
                    info = ZipInfo(member)
                    info.external_attr = (stat.S_IFREG | 0o644) << 16
                    info.compress_type = ZIP_STORED
                    archive.writestr(info, data)
        return directory, sha256((directory / "artifact.zip").read_bytes())

    def test_unpacks_exactly_the_named_files(self):
        members = {name: f"synthetic {name}\n".encode() for name in self.INDEXES}
        download, digest = self.download(members)
        out = self.root / "out"
        umask = os.umask(0o077)
        try:
            self.assertEqual(artifact.unpack(download, digest, out, self.INDEXES), self.INDEXES)
        finally:
            os.umask(umask)
        self.assertEqual(stat.S_IMODE(out.stat().st_mode), 0o755)
        for name, data in members.items():
            self.assertEqual((out / name).read_bytes(), data)
            self.assertEqual(stat.S_IMODE((out / name).stat().st_mode), 0o644)
        self.assertEqual(stat.S_IMODE((out / "apt/dists").stat().st_mode), 0o755)

    def test_adds_files_without_replacing_any(self):
        site, site_digest = self.download({"install.sh": b"#!/bin/sh\n", "apt/dists/stable/Release": b"Release\n"})
        signatures, signatures_digest = self.download({"apt/dists/stable/InRelease": b"signed\n"}, "signatures")
        out = self.root / "site"
        artifact.unpack(site, site_digest, out)
        artifact.unpack(signatures, signatures_digest, out, ["apt/dists/stable/InRelease"])
        self.assertEqual(build.tree_files(out), ["apt/dists/stable/InRelease", "apt/dists/stable/Release", "install.sh"])
        with self.assertRaises(FileExistsError):
            artifact.unpack(signatures, signatures_digest, out)

    def test_refuses_another_archive(self):
        download, digest = self.download({name: b"index\n" for name in self.INDEXES})
        out = self.root / "out"
        with self.assertRaisesRegex(ValueError, "differs from the digest"):
            artifact.unpack(download, "0" * 64, out, self.INDEXES)
        with self.assertRaisesRegex(ValueError, "64 lowercase hexadecimal"):
            artifact.unpack(download, digest.upper(), out, self.INDEXES)
        with self.assertRaisesRegex(ValueError, "must hold exactly"):
            artifact.unpack(download, digest, out, self.INDEXES[:2])
        (download / "second.zip").write_bytes(b"")
        with self.assertRaisesRegex(ValueError, "exactly one downloaded archive"):
            artifact.unpack(download, digest, out)
        broken, _ = self.download({}, "broken")
        (broken / "artifact.zip").write_bytes(b"not a zip")
        with self.assertRaisesRegex(ValueError, "damaged"):
            artifact.unpack(broken, sha256(b"not a zip"), out)
        self.assertFalse(out.exists())

    def test_refuses_unsafe_members(self):
        link = ZipInfo("apt/link")
        link.external_attr = (stat.S_IFLNK | 0o777) << 16
        folder = ZipInfo("apt/")
        folder.external_attr = (stat.S_IFDIR | 0o755) << 16
        encrypted = ZipInfo("apt/encrypted")
        encrypted.flag_bits |= 1
        cases = {"unsafe path": ["../escape", "/absolute", "apt//double", "apt\\windows", "./apt", ""],
                 "not a plain regular file": [link, folder, encrypted]}
        for index, (message, members) in enumerate(cases.items()):
            for number, member in enumerate(members):
                download, digest = self.download({member: b"data"}, f"case-{index}-{number}")
                with self.subTest(member=member), self.assertRaisesRegex(ValueError, message):
                    artifact.unpack(download, digest, self.root / "out")
        self.assertFalse((self.root / "escape").exists())
        self.assertFalse((self.root / "out").exists())

    def test_refuses_to_write_through_a_linked_folder(self):
        download, digest = self.download({"apt/dists/stable/InRelease": b"signed\n"})
        out, elsewhere = self.root / "site", self.root / "elsewhere"
        (out / "apt").mkdir(parents=True)
        elsewhere.mkdir()
        (out / "apt/dists").symlink_to(elsewhere)
        with self.assertRaisesRegex(ValueError, "is a symbolic link"):
            artifact.unpack(download, digest, out)
        self.assertEqual(list(elsewhere.iterdir()), [])

    def test_refuses_more_bytes_than_pages_serves(self):
        limit = artifact.MAX_ARCHIVE_BYTES
        self.addCleanup(setattr, artifact, "MAX_ARCHIVE_BYTES", limit)
        artifact.MAX_ARCHIVE_BYTES = 1 << 20
        members = {}
        for name in ("apt/pool/large-1", "apt/pool/large-2"):
            info = ZipInfo(name)
            info.external_attr = (stat.S_IFREG | 0o644) << 16
            info.compress_type = ZIP_DEFLATED
            members[info] = bytes(600 << 10)
        download, digest = self.download(members)
        self.assertLess((download / "artifact.zip").stat().st_size, artifact.MAX_ARCHIVE_BYTES)
        with self.assertRaisesRegex(ValueError, "too many bytes"):
            artifact.unpack(download, digest, self.root / "out")
        self.assertFalse((self.root / "out").exists())

    def test_command_line(self):
        download, digest = self.download({name: b"index\n" for name in self.INDEXES})
        command = [sys.executable, "-I", "-B", str(SCRIPTS / "repo/artifact.py"), "unpack", "--sha256"]
        only = [argument for name in self.INDEXES for argument in ("--only", name)]
        result = subprocess.run([*command, digest, *only, str(download), str(self.root / "out")],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Unpacked 3 files", result.stdout)
        result = subprocess.run([*command, "0" * 64, str(download), str(self.root / "again")],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertTrue(result.stderr.startswith("artifact: The artifact archive differs"), result.stderr)


class VerifyStageTests(Fixture):
    def setUp(self):
        super().setUp()
        self.plan = select(FULL_LISTING, CONFIG)
        self.staged = self.stage(self.plan, real=())

    def verify(self):
        return self.verified(self.staged, self.plan)

    def test_checks_and_copies_every_package_the_plan_lists(self):
        packages = self.verify()
        self.assertEqual(self.cosign_calls.call_count, 3 * 4)
        for call in self.cosign_calls.call_args_list:
            manifest, bundle, tag, root = call.args
            self.assertEqual((bundle.parent.name, bundle.name), (tag, manifest.name + build.PROOF_SUFFIX))
            self.assertEqual(root, SCRIPTS / "release/sigstore-trusted-root.json")
        self.assertEqual(len(packages), 3 * 4)
        for (tag, name), package in packages.items():
            data = (self.staged / tag / name).read_bytes()
            self.assertEqual(package.path.read_bytes(), data)
            self.assertNotEqual(package.path, self.staged / tag / name)
            self.assertEqual((package.sha256, package.size), (sha256(data), len(data)))

    def test_rejects_a_changed_package(self):
        package = self.staged / "v1.10.0" / "rex-ox-1.10.0-1.aarch64.rpm"
        package.write_bytes(package.read_bytes().replace(b"synthetic", b"Synthetic"))
        with self.assertRaisesRegex(ValueError, "digest does not match"):
            self.verify()

    def test_rejects_a_manifest_for_another_release(self):
        name = "rex-ox-{}-linux-arm64.deb-manifest-v1.json"
        shutil.copyfile(self.staged / "v1.10.0" / name.format("1.10.0"), self.staged / "v1.9.0" / name.format("1.9.0"))
        with self.assertRaisesRegex(ValueError, "does not match the requested release"):
            self.verify()

    def test_rejects_a_missing_proof(self):
        (self.staged / "v1.9.0" / "rex-ox-1.9.0-linux-amd64.deb-manifest-v1.json.sigstore.json").unlink()
        with self.assertRaisesRegex(ValueError, r"v1\.9\.0 is missing rex-ox-1\.9\.0-linux-amd64"):
            self.verify()

    def test_rejects_a_failed_signature_check(self):
        self.cosign_calls.side_effect = ValueError("The proof could not be verified.")
        with self.assertRaisesRegex(ValueError, "proof could not be verified"):
            self.verify()


class AptTests(Fixture):
    def setUp(self):
        super().setUp()
        require(self, "dpkg-deb", "apt-ftparchive", "gzip")
        self.plan = build.select_releases(FULL_LISTING, CONFIG, latest="v1.11.0", now=NOW)
        self.staged = self.stage(self.plan, real=("deb",))
        self.out = self.root / "out"
        build.build_apt(self.verified(self.staged, self.plan), self.plan, CONFIG, self.out)
        self.dist = self.out / "apt/dists/stable"

    def check_packages(self, body, arch):
        seen = []
        for stanza in body.decode().strip().split("\n\n"):
            fields = dict(line.split(":", 1) for line in stanza.splitlines() if not line.startswith((" ", "\t")))
            self.assertEqual(fields["Package"].strip(), "rex-ox")
            self.assertEqual(fields["Architecture"].strip(), arch)
            version = fields["Version"].strip()
            seen.append(version)
            filename = Path(fields["Filename"].strip())
            self.assertEqual(filename, Path(f"pool/main/r/rex-ox/{arch}/rex-ox_{version}_{arch}.deb"))
            data = (self.out / "apt" / filename).read_bytes()
            self.assertEqual(len(data), int(fields["Size"]))
            self.assertEqual(sha256(data), fields["SHA256"].strip())
            self.assertEqual(data, (self.staged / f"v{version.removesuffix('-1')}" / filename.name).read_bytes())
        self.assertCountEqual(seen, ["1.9.0-1", "1.10.0-1", "1.11.0-1"])

    def test_current_indexes_resolve_to_verified_packages_for_each_architecture(self):
        headers, digests = (self.dist / "Release").read_text().split("\nSHA256:\n")
        fields = dict(line.split(": ", 1) for line in headers.splitlines())
        self.assertEqual(parsedate_to_datetime(fields.pop("Date")).timestamp(), NEWEST_EPOCH)
        self.assertEqual(fields, {"Origin": "Rex Ox", "Label": "Rex Ox", "Suite": "stable", "Codename": "stable",
                                  "Architectures": "amd64 arm64", "Components": "main"})
        indexes = {}
        for row in digests.splitlines():
            digest, size, name = row.split()
            data = (self.dist / name).read_bytes()
            self.assertEqual((sha256(data), len(data)), (digest, int(size)))
            self.assertNotIn(name, indexes)
            indexes[name] = data
        self.assertEqual(set(indexes), {f"main/binary-{arch}/{name}"
                                       for arch in ("amd64", "arm64") for name in ("Packages", "Packages.gz")})
        self.assertEqual(set(build.tree_files(self.dist)), {"Release", *indexes})
        for arch in ("amd64", "arm64"):
            prefix = f"main/binary-{arch}/Packages"
            self.assertEqual(gzip.decompress(indexes[prefix + ".gz"]), indexes[prefix])
            self.check_packages(indexes[prefix], arch)

    def test_ignores_host_apt_configuration(self):
        host = self.root / "host-apt"
        fragments = host / "apt.conf.d"
        fragments.mkdir(parents=True)
        (host / "apt.conf").write_text('APT::FTPArchive::Release::Acquire-By-Hash "yes";\n')
        (fragments / "99hostile").write_text('APT::FTPArchive::Packages::SHA256 "false";\n'
                                             'APT::FTPArchive::Release::Default-Patterns "false";\n')
        startup = self.root / "apt-startup.conf"
        run = subprocess.run

        def run_with_host_apt_config(args, *, env, **kwargs):
            if args[0] == "apt-ftparchive":
                # Substitute for /etc/apt without changing the real host config or APT's load order.
                config = env.get("APT_CONFIG")
                startup.write_text(f'Dir::Etc "{host}";\n' + (Path(config).read_text() if config else ""))
                env = env | {"APT_CONFIG": str(startup)}
            return run(args, env=env, **kwargs)

        out = self.root / "hostile-out"
        with patch.object(build.subprocess, "run", side_effect=run_with_host_apt_config):
            build.build_apt(self.verified(self.staged, self.plan), self.plan, CONFIG, out)
        self.assertEqual(self.tree(out), self.tree(self.out))

    def test_indexes_the_verified_copy_after_the_stage_changes(self):
        packages = self.verified(self.staged, self.plan)
        name = "rex-ox_1.11.0-1_amd64.deb"
        original = (self.staged / "v1.11.0" / name).read_bytes()
        shutil.copyfile(self.packages.deb("1.10.0", "amd64"), self.staged / "v1.11.0" / name)
        again = self.root / "again"
        build.build_apt(packages, self.plan, CONFIG, again)
        self.assertEqual((again / "apt/pool/main/r/rex-ox/amd64" / name).read_bytes(), original)

    def test_withdrawing_the_newest_release_moves_date_forward(self):
        config = {**CONFIG, "withdrawn": [{"tag": "v1.11.0", "withdrawn_at": "2027-03-10T00:00:00Z"}]}
        plan = select(FULL_LISTING, config)
        out = self.root / "withdrawn"
        build.build_apt(self.verified(self.stage(plan, real=("deb",), name="stage-withdrawn"), plan), plan, config, out)
        self.assertIn("\nDate: Wed, 10 Mar 2027 00:00:00 UTC\n", (out / "apt/dists/stable/Release").read_text())
        self.assertFalse((out / "apt/pool/main/r/rex-ox/amd64/rex-ox_1.11.0-1_amd64.deb").exists())

    def test_rejects_a_package_whose_control_file_disagrees(self):
        name = "rex-ox_1.10.0-1_arm64.deb"
        shutil.copyfile(self.packages.deb("1.10.0", "arm64", control_version="1.10.1"), self.staged / "v1.10.0" / name)
        self.write_manifests(self.staged, "v1.10.0")
        with self.assertRaisesRegex(ValueError, "arm64 Packages index does not list exactly the verified packages"):
            build.build_apt(self.verified(self.staged, self.plan), self.plan, CONFIG, self.root / "rejected")

    def test_rejects_a_missing_package(self):
        (self.staged / "v1.9.0" / "rex-ox_1.9.0-1_amd64.deb").unlink()
        with self.assertRaisesRegex(ValueError, r"v1\.9\.0 is missing rex-ox_1\.9\.0-1_amd64\.deb"):
            self.verified(self.staged, self.plan)


class TreeTests(Fixture):
    """The unsigned APT tree and the RPMs staged for signing."""

    def setUp(self):
        super().setUp()
        require(self, "dpkg-deb", "apt-ftparchive", "gzip", "rpmbuild")
        self.plan = select(FULL_LISTING, CONFIG)
        self.staged = self.stage(self.plan)
        self.out = self.root / "out"
        self.summary = build.build_tree(self.staged, self.plan, CONFIG, self.out)

    def test_stages_only_the_verified_original_rpms_for_signing(self):
        for arch in ("x86_64", "aarch64"):
            names = sorted(release_manifest._asset_name("rpm", version, arch) for version in ("1.9.0", "1.10.0", "1.11.0"))
            self.assertEqual(sorted(path.name for path in (self.out / "rpm" / arch).iterdir()), names)
            for name in names:
                version = name.split("-")[2]
                self.assertEqual((self.out / "rpm" / arch / name).read_bytes(),
                                 (self.staged / f"v{version}" / name).read_bytes())
        # No DNF metadata before signing: it must index the signed bytes.
        self.assertEqual([path for path in build.tree_files(self.out / "rpm") if not path.endswith(".rpm")], [])
        self.assertEqual({path.split("/")[0] for path in build.tree_files(self.out)}, {"apt", "rpm"})

    def test_same_inputs_give_identical_bytes(self):
        # Different paths, input mtimes and wall clock: none of them may reach the output.
        moved = self.root / "moved"
        shutil.copytree(self.staged, moved)
        for path in moved.rglob("*"):
            os.utime(path, (1_000_000_000, 1_000_000_000))
        time.sleep(1.1)
        again = self.root / "again"
        summary = build.build_tree(moved, self.plan, CONFIG, again)
        self.assertEqual(self.tree(again), self.tree(self.out))
        self.assertEqual(summary, self.summary)

    def test_withdrawing_the_newest_release_never_moves_date_back(self):
        config = {**CONFIG, "withdrawn": [{"tag": "v1.11.0", "withdrawn_at": "2027-03-10T00:00:00Z"}]}
        plan = select(FULL_LISTING, config)
        out = self.root / "withdrawn"
        build.build_tree(self.stage(plan, name="stage-withdrawn"), plan, config, out)

        def date(tree):
            line = next(line for line in (tree / "apt/dists/stable/Release").read_text().splitlines()
                        if line.startswith("Date: "))
            return parsedate_to_datetime(line.removeprefix("Date: ")).timestamp()

        self.assertGreater(date(out), date(self.out))

    def test_summary_lists_every_file_and_the_release_of_each_package(self):
        self.assertEqual([item["path"] for item in self.summary["files"]], build.tree_files(self.out))
        for item in self.summary["files"]:
            self.assertEqual(item["sha256"], sha256((self.out / item["path"]).read_bytes()))
        released = {item["path"]: item["release"] for item in self.summary["files"] if "release" in item}
        self.assertEqual(released["apt/pool/main/r/rex-ox/arm64/rex-ox_1.11.0-1_arm64.deb"], "v1.11.0")
        self.assertEqual(released["rpm/aarch64/rex-ox-1.9.0-1.aarch64.rpm"], "v1.9.0")
        self.assertEqual(set(released.values()), {"v1.9.0", "v1.10.0", "v1.11.0"})
        self.assertEqual(set(released), {path for path in build.tree_files(self.out)
                                         if path.startswith(("apt/pool/", "rpm/"))})
        self.assertEqual(len(released), 12)
        self.assertEqual(self.summary["date"], NEWEST_DATE)

    def test_command_line_matches_the_library(self):
        listing_file = self.root / "listing.json"
        listing_file.write_text(json.dumps([FULL_LISTING[:2], FULL_LISTING[2:]]))
        script = str(SCRIPTS / "repo/build-repo.py")
        env = os.environ | {"TMPDIR": str(self.scratch)}
        selected = subprocess.run([sys.executable, "-I", "-B", script, "select", str(listing_file)],
                                  capture_output=True, text=True, env=env)
        self.assertEqual(selected.returncode, 2)
        self.assertIn("--latest", selected.stderr)
        selected = subprocess.run([sys.executable, "-I", "-B", script, "select", "--latest", "v1.11.0",
                                   str(listing_file)], capture_output=True, text=True, env=env)
        self.assertEqual(selected.returncode, 0, selected.stderr)
        self.assertEqual(json.loads(selected.stdout), self.plan)
        capped = subprocess.run([sys.executable, "-I", "-B", script, "select", "--latest", "v1.9.0",
                                 str(listing_file)], capture_output=True, text=True, env=env)
        self.assertEqual(capped.returncode, 0, capped.stderr)
        self.assertEqual(tags(json.loads(capped.stdout)["current"]), ["v1.9.0", "v1.2.0"])
        stubbed = [sys.executable, "-I", "-B", "-c", DRIVER, script, "build"]
        out, summary = self.root / "cli-out", self.root / "summary.json"
        result = subprocess.run([*stubbed, str(self.staged), str(out), "--summary", str(summary)],
                                capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.tree(out), self.tree(self.out))
        self.assertEqual(json.loads(summary.read_text()), self.summary)
        self.assertIn(f"Release Date and DNF revision: {NEWEST_DATE}.", result.stdout)
        total = sum(item["size"] for item in self.summary["files"])
        self.assertIn(f"Packages and indexes: {total} bytes before signing.", result.stdout)
        again = subprocess.run([*stubbed, str(self.staged), str(out)], capture_output=True, text=True, env=env)
        self.assertNotEqual(again.returncode, 0)
        self.assertIn("already exists", again.stderr)
        # Without the stub the proofs cannot verify, so nothing is built.
        unverified = subprocess.run([sys.executable, "-I", "-B", script, "build", str(self.staged),
                                     str(self.root / "unverified")], capture_output=True, text=True, env=env)
        self.assertNotEqual(unverified.returncode, 0)
        self.assertTrue(unverified.stderr.startswith("build-repo: "), unverified.stderr)
        self.assertFalse((self.root / "unverified").exists())

    def test_rejects_unverified_bytes_and_leaves_nothing(self):
        package = self.staged / "v1.9.0" / "rex-ox-1.9.0-1.aarch64.rpm"
        package.write_bytes(package.read_bytes() + b"\0")
        out = self.root / "rejected"
        with self.assertRaisesRegex(ValueError, "digest does not match"):
            build.build_tree(self.staged, self.plan, CONFIG, out)
        package.unlink()
        with self.assertRaisesRegex(ValueError, "v1.9.0 is missing rex-ox-1.9.0-1.aarch64.rpm"):
            build.build_tree(self.staged, self.plan, CONFIG, out)
        self.assertFalse(out.exists())
        self.assertEqual(sorted(path.name for path in self.root.iterdir() if path.name.startswith(".")), [])


class SigningTests(Fixture):
    RELEASE = (f"Origin: Rex Ox\nSuite: stable\nDate: {NEWEST_DATE}\nSHA256:\n"
               f" {'0' * 64} 12 main/binary-amd64/Packages\n").encode()
    VERSIONS = ("1.10.0", "1.11.0")

    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        cls.keys = {}
        if not all(shutil.which(tool) for tool in ("gpg", "gpgv", "gpgconf", "gpg-agent")):
            return
        for name, uid in (("archive", "Lab Alpha Archive <archive@example.invalid>"),
                          ("other", "Lab Beta Archive <beta@example.invalid>")):
            home = cls.class_root / f"gnupg-{name}"
            home.mkdir(mode=0o700)
            cls.addClassCleanup(subprocess.run, ["gpgconf", "--homedir", str(home), "--kill", "all"],
                                capture_output=True)
            gpg = ["gpg", "--homedir", str(home), "--batch", "--pinentry-mode", "loopback", "--passphrase", ""]
            subprocess.run([*gpg, "--quick-gen-key", uid, "ed25519", "cert", "never"], check=True, capture_output=True)
            listing = subprocess.run([*gpg, "--with-colons", "--list-keys"], check=True, capture_output=True, text=True)
            fingerprint = next(line.split(":")[9] for line in listing.stdout.splitlines() if line.startswith("fpr"))
            subprocess.run([*gpg, "--quick-add-key", fingerprint, "ed25519", "sign", "never"], check=True,
                           capture_output=True)
            certificate = cls.class_root / f"{name}.asc"
            certificate.write_bytes(subprocess.run([*gpg, "--armor", "--export", fingerprint], check=True,
                                                   capture_output=True).stdout)
            subkeys, full = (subprocess.run([*gpg, "--armor", export, fingerprint], check=True,
                                            capture_output=True).stdout
                             for export in ("--export-secret-subkeys", "--export-secret-keys"))
            cls.keys[name] = (certificate, fingerprint, subkeys, full)

    def setUp(self):
        super().setUp()
        require(self, "gpg", "gpgv", "gpgconf", "gpg-agent")
        self.inputs = self.root / "inputs"
        (self.inputs / "apt/dists/stable").mkdir(parents=True)
        (self.inputs / "apt/dists/stable/Release").write_bytes(self.RELEASE)
        self.out = self.root / "signed"

    def add_rpms(self):
        require(self, "rpmbuild", "rpmsign", "rpmkeys", "createrepo_c")
        # createrepo_c 1.x writes zstd metadata, which Python reads only from 3.14.
        version = subprocess.run(["createrepo_c", "--version"], capture_output=True, text=True).stdout
        if re.match(r"Version: [1-9]", version) and importlib.util.find_spec("compression") is None:
            require(self, "zstd")
        for arch, _ in build.TARGETS:
            (self.inputs / "rpm" / arch).mkdir(parents=True)
            for version in self.VERSIONS:
                source = self.packages.rpm(version, arch)
                shutil.copyfile(source, self.inputs / "rpm" / arch / source.name)

    def approved(self):
        return sign.digests(self.inputs)

    def sign(self, signer="archive", *, secret=None, expect=None):
        certificate, fingerprint, *_ = self.keys["archive"]
        secret = self.keys[signer][2] if secret is None else secret
        sign.sign_tree(self.inputs, self.out, secret, certificate, fingerprint,
                       expect=self.approved() if expect is None else expect)

    def site(self):
        """The signed files with the Release they sign, as the site serves them."""
        shutil.copyfile(self.inputs / "apt/dists/stable/Release", self.out / "apt/dists/stable/Release")
        return self.out

    def verify(self, key="archive"):
        certificate, fingerprint, *_ = self.keys[key]
        sign.verify_tree(self.out, certificate, fingerprint)

    def test_signs_rpm_copies_before_indexing_them(self):
        self.add_rpms()
        originals = {path: (self.inputs / path).read_bytes() for path in build.tree_files(self.inputs)}
        self.sign()
        self.site()
        self.verify()
        # The inputs are not changed; the site serves signed copies at their own digest.
        self.assertEqual({path: (self.inputs / path).read_bytes() for path in build.tree_files(self.inputs)}, originals)
        for arch, _ in build.TARGETS:
            repository = self.out / "rpm" / arch
            _, packages = sign.metadata_files(repository, (repository / "repodata/repomd.xml").read_bytes())
            self.assertEqual(sorted(Path(href).name for href in packages),
                             sorted(f"rex-ox-{version}-1.{arch}.rpm" for version in self.VERSIONS))
            for href, digest in packages.items():
                data = (repository / href).read_bytes()
                self.assertEqual(href, f"Packages/{sha256(data)}/{Path(href).name}")
                self.assertEqual(digest, sha256(data))
                self.assertNotEqual(data, originals[f"rpm/{arch}/{Path(href).name}"])
            repomd = ElementTree.parse(repository / "repodata/repomd.xml").getroot()
            self.assertEqual(repomd.findtext("repo:revision", namespaces=sign.REPO_NS), str(NEWEST_EPOCH))
        with self.assertRaisesRegex(ValueError, "did not verify"):
            self.verify("other")

    def test_refuses_an_unsigned_rpm_behind_signed_metadata(self):
        self.add_rpms()
        # Validly signed metadata over packages rpmsign never touched.
        with patch.object(sign, "rpmsign"), self.assertRaisesRegex(ValueError, "has no valid signature"):
            self.sign()
        self.assertFalse(self.out.exists())

    def test_refuses_an_rpm_signed_by_another_key(self):
        self.add_rpms()
        other_secret = self.keys["other"][2]
        sign_with = sign.rpmsign

        def sign_with_other_key(home, subkey, path):
            with sign.gnupg_home() as other:
                sign.gpg(other, "--import", data=other_secret)
                sign_with(other, sign.signing_subkeys(sign.colon_records(sign.gpg(
                    other, "--list-secret-keys", "--with-subkey-fingerprints").stdout.decode()), "ssb")[0], path)

        with patch.object(sign, "rpmsign", side_effect=sign_with_other_key):
            with self.assertRaisesRegex(ValueError, "has no valid signature"):
                self.sign()
        self.assertFalse(self.out.exists())

    def test_changes_after_signing_fail(self):
        self.add_rpms()
        self.sign()
        self.site()
        self.verify()
        repository = self.out / "rpm/x86_64"
        metadata, packages = sign.metadata_files(repository, (repository / "repodata/repomd.xml").read_bytes())
        package = repository / next(iter(packages))
        primary = repository / next(href for href in metadata if "primary" in href)
        for path, edit, message in (
                (self.out / "apt/dists/stable/Release", lambda data: data + b"Valid-Until: never\n",
                 "does not carry the bytes"),
                (self.out / "apt/dists/stable/InRelease", lambda data: data.replace(b"Rex Ox", b"Rex Oy"),
                 "InRelease did not verify"),
                (self.out / "apt/dists/stable/Release.gpg", lambda data: data[:-40] + data[-20:],
                 "Release.gpg did not verify"),
                (repository / "repodata/repomd.xml", lambda data: data.replace(b"<revision>", b"<revision>1"),
                 "repomd.xml.asc did not verify"),
                (primary, lambda data: data + b"\0", "differs from repomd.xml"),
                (package, lambda data: data + b"\0", "differs from the digest the metadata lists")):
            original = path.read_bytes()
            path.write_bytes(edit(original))
            with self.subTest(path.name), self.assertRaisesRegex(ValueError, message):
                self.verify()
            path.write_bytes(original)
        self.verify()
        (repository / "Packages/extra.rpm").write_bytes(b"extra")
        with self.assertRaisesRegex(ValueError, "serves files its metadata does not list: Packages/extra.rpm"):
            self.verify()
        (repository / "Packages/extra.rpm").unlink()
        (self.out / "rpm/aarch64/repodata/repomd.xml.asc").unlink()
        with self.assertRaisesRegex(ValueError, "aarch64/repodata/repomd.xml.asc is missing"):
            self.verify()

    def test_refuses_files_that_differ_from_the_approved_digests(self):
        self.add_rpms()
        approved = self.approved()
        package = self.inputs / "rpm/aarch64/rex-ox-1.11.0-1.aarch64.rpm"
        package.write_bytes(self.packages.rpm("1.10.0", "aarch64").read_bytes())
        with self.assertRaisesRegex(ValueError, "Nothing was signed"):
            self.sign(expect=approved)
        self.assertFalse(self.out.exists())

    def test_signs_only_the_release_and_rpms_it_expects(self):
        for path, message in (("rpm/x86_64/rex-ox-1.2.0-1.aarch64.rpm", "not a file the repository signs"),
                              ("rpm/x86_64/other.rpm", "not a file the repository signs"),
                              ("install.sh", "not a file the repository signs")):
            with self.subTest(path):
                (self.inputs / path).parent.mkdir(parents=True, exist_ok=True)
                (self.inputs / path).write_bytes(b"synthetic")
                with self.assertRaisesRegex(ValueError, message):
                    self.sign(expect="")
                (self.inputs / path).unlink()
        (self.inputs / "rpm/aarch64").mkdir(parents=True)
        (self.inputs / "rpm/aarch64/rex-ox-1.2.0-1.aarch64.rpm").symlink_to(self.inputs / "apt/dists/stable/Release")
        with self.assertRaisesRegex(ValueError, "not a regular file"):
            self.sign(expect="")
        (self.inputs / "rpm/aarch64/rex-ox-1.2.0-1.aarch64.rpm").unlink()
        for index in range(sign.MAX_RPMS_PER_ARCH + 1):
            (self.inputs / f"rpm/aarch64/rex-ox-1.{index}.0-1.aarch64.rpm").write_bytes(b"synthetic")
        with self.assertRaisesRegex(ValueError, "More than 10 aarch64 RPMs"):
            self.sign(expect="")
        self.assertFalse(self.out.exists())

    def test_signing_subkey_signs_a_release_without_rpms(self):
        # The key ceremony checks an export this way, with GnuPG alone.
        self.sign()
        self.assertEqual(build.tree_files(self.out), ["apt/dists/stable/InRelease", "apt/dists/stable/Release.gpg"])
        certificate, fingerprint, *_ = self.keys["archive"]
        sign.verify_tree(self.site(), certificate, fingerprint, arches=())
        with sign.keyring(certificate, fingerprint) as (home, ring):
            result = subprocess.run(
                ["gpgv", "--homedir", str(home), "--keyring", str(ring), "--status-fd", "1",
                 str(self.out / "apt/dists/stable/Release.gpg"), str(self.out / "apt/dists/stable/Release")],
                capture_output=True, text=True)
        valid = next(line.split()[2:] for line in result.stdout.splitlines() if line.startswith("[GNUPG:] VALIDSIG"))
        self.assertEqual(valid[-1], fingerprint)
        self.assertNotEqual(valid[0], fingerprint)
        self.assertIn(self.RELEASE, (self.out / "apt/dists/stable/InRelease").read_bytes())

    def test_refuses_secret_keys_other_than_the_archive_signing_subkey(self):
        for secret, message in ((self.keys["other"][2], "does not belong"),
                                (self.keys["archive"][3], "holds the primary key")):
            with self.subTest(message), self.assertRaisesRegex(ValueError, message):
                self.sign(secret=secret)
        self.assertFalse(self.out.exists())

    def test_refuses_a_secret_key_listing_without_a_fingerprint(self):
        listing = subprocess.CompletedProcess([], 0, stdout=b"sec:u:255:22:0000000000000000:1:::u:::scESC:::#:::ed25519:::0:\n")
        with patch.object(sign, "gpg", return_value=listing):
            with self.assertRaisesRegex(ValueError, "no single primary key with a fingerprint"):
                sign.check_secret_key(self.root, self.keys["archive"][1])

    def test_refuses_a_certificate_with_secret_material(self):
        self.sign()
        secret_certificate = self.root / "secret.asc"
        secret_certificate.write_bytes(self.keys["archive"][2])
        with self.assertRaisesRegex(ValueError, "no secret key"):
            sign.verify_tree(self.site(), secret_certificate, self.keys["archive"][1], arches=())

    def test_only_the_committed_key_is_accepted_without_test_key(self):
        certificate, fingerprint, *_ = self.keys["archive"]
        config = self.root / "config.json"
        config.write_text(json.dumps({**CONFIG, "archive_key_fingerprint": fingerprint}))
        self.enterContext(patch.object(sign, "CONFIG", config))
        self.enterContext(patch.object(sign, "ARCHIVE_KEY", certificate))
        self.assertEqual(sign.pinned_key(), (certificate, fingerprint))
        self.assertEqual(sign.pinned_key(certificate, fingerprint), (certificate, fingerprint))
        other_certificate, other_fingerprint, *_ = self.keys["other"]
        with self.assertRaisesRegex(ValueError, "pass --test-key"):
            sign.pinned_key(other_certificate)
        with self.assertRaisesRegex(ValueError, "Pass --test-key"):
            sign.pinned_key(fingerprint=other_fingerprint)
        self.assertEqual(sign.pinned_key(other_certificate, other_fingerprint, test_key=True),
                         (other_certificate, other_fingerprint))
        with self.assertRaisesRegex(ValueError, "--test-key needs"):
            sign.pinned_key(other_certificate, test_key=True)
        config.write_text(json.dumps(CONFIG))
        with self.assertRaisesRegex(ValueError, "No archive key is pinned yet"):
            sign.pinned_key()

    def test_committed_fingerprint_checks_the_certificate_against_config(self):
        certificate, fingerprint, *_ = self.keys["archive"]
        config = self.root / "config.json"
        self.enterContext(patch.object(sign, "CONFIG", config))
        self.enterContext(patch.object(sign, "ARCHIVE_KEY", certificate))
        config.write_text(json.dumps({**CONFIG, "archive_key_fingerprint": fingerprint}))
        self.assertEqual(sign.committed_fingerprint(), fingerprint)
        config.write_text(json.dumps({**CONFIG, "archive_key_fingerprint": self.keys["other"][1]}))
        with self.assertRaisesRegex(ValueError, "not the pinned"):
            sign.committed_fingerprint()
        config.write_text(json.dumps(CONFIG))
        with self.assertRaisesRegex(ValueError, "No archive key is pinned yet"):
            sign.committed_fingerprint()

    def test_gnupg_home_is_removed_without_gpgconf(self):
        with patch.object(sign.subprocess, "run", side_effect=FileNotFoundError("gpgconf")):
            with sign.gnupg_home() as home:
                (home / "S.gpg-agent").write_text("")
        self.assertFalse(home.exists())

    def test_command_line(self):
        self.add_rpms()
        certificate, fingerprint, secret, _ = self.keys["archive"]
        command = [sys.executable, "-I", "-B", str(SCRIPTS / "repo/sign-repo.py")]
        env = os.environ | {"TMPDIR": str(self.scratch)}
        approved = self.root / "approved.sha256"
        digests = subprocess.run([*command, "digests", str(self.inputs)], capture_output=True, env=env, check=True)
        approved.write_bytes(digests.stdout)
        self.assertEqual([line.split("  ")[1] for line in digests.stdout.decode().splitlines()],
                         build.tree_files(self.inputs))
        test_key = ["--test-key", "--certificate", str(certificate), "--fingerprint", fingerprint]
        missing = subprocess.run([*command, "sign", *test_key, "--secret-key", "-", str(self.inputs), str(self.out)],
                                 input=secret, capture_output=True, env=env)
        self.assertEqual(missing.returncode, 2)
        self.assertIn(b"--expect", missing.stderr)
        result = subprocess.run([*command, "sign", *test_key, "--secret-key", "-", "--expect", str(approved),
                                 str(self.inputs), str(self.out)], input=secret, capture_output=True, env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.site()
        result = subprocess.run([*command, "verify", *test_key, str(self.out)], capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Verified the APT and DNF signatures and every RPM", result.stdout)
        other_certificate, other_fingerprint, *_ = self.keys["other"]
        result = subprocess.run([*command, "verify", "--test-key", "--certificate", str(other_certificate),
                                 "--fingerprint", other_fingerprint, str(self.out)],
                                capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode, 1)
        self.assertIn("sign-repo: apt/dists/stable/InRelease did not verify", result.stderr)
        fingerprint_result = subprocess.run([*command, "fingerprint"], capture_output=True, text=True, env=env)
        if not ARCHIVE_KEY.exists():
            result = subprocess.run([*command, "verify", "--certificate", str(certificate), "--fingerprint",
                                     fingerprint, str(self.out)], capture_output=True, text=True, env=env)
            self.assertEqual(result.returncode, 1)
            self.assertIn("No archive key is pinned yet", result.stderr)
            self.assertEqual(fingerprint_result.returncode, 1)
            self.assertIn("No archive key is pinned yet", fingerprint_result.stderr)
        else:
            self.assertEqual(fingerprint_result.returncode, 0, fingerprint_result.stderr)
            self.assertEqual(fingerprint_result.stdout, build.load_config()["archive_key_fingerprint"] + "\n")


if __name__ == "__main__":
    unittest.main()
