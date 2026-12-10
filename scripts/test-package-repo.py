#!/usr/bin/env python3
"""Exercise the APT and DNF repository generator and its signing wrapper offline.

Tests that build packages or repository metadata need dpkg-deb, rpmbuild,
createrepo_c or GnuPG. Without them they skip, except under GitHub Actions,
where `scripts/ci.sh packages scripts` installs them for the dependencies job.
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
import urllib.error
import urllib.request
import xml.etree.ElementTree as ElementTree
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED, ZIP_STORED

SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
sys.path.insert(0, str(SCRIPTS))
import release_manifest  # noqa: E402
import release_verify  # noqa: E402


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), SCRIPTS / "repo" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


build = load("build-repo")
sign = load("sign-repo")
artifact = load("artifact")
_spec = importlib.util.spec_from_file_location("test_repo_upgrades", SCRIPTS / "test-repo-upgrades.py")
upgrades = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(upgrades)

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
from contextlib import contextmanager
from pathlib import Path
spec = importlib.util.spec_from_file_location("build_repo", sys.argv[1])
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
verify = build.release_verify
verify._require_blob_proof = lambda proof: {}
verify._verify_blob_signature = lambda *args, **kwargs: None
commit = sys.argv[2]
verify.production_commit = lambda proof, tag: commit
verify.check_expiry = lambda expires: None
@contextmanager
def pinned_cosign(**kwargs):
    yield Path("/nonexistent/cosign")
verify.pinned_cosign = pinned_cosign
sys.argv = [sys.argv[1], *sys.argv[3:]]
build.main()
"""


def sigstore_stubs(record=None):
    """The release_verify functions the offline tests replace: the Cosign calls and the claims they would return.

    Manifest parsing, the trust root pin and the package digest checks still
    run. record, if given, collects the manifest path of each stubbed Cosign call.
    """
    def verify_blob(*args, **kwargs):
        if record is not None:
            record.append(args[0])

    return (("_require_blob_proof", lambda proof: {}), ("_verify_blob_signature", verify_blob),
            ("production_commit", lambda proof, tag: COMMIT), ("check_expiry", lambda expires: None))


def write_stage(stage, plan, packages, *, real=("deb", "rpm")):
    """Write plan.json and the plan's downloads; kinds not in real get placeholder bytes."""
    stage = Path(stage)
    stage.mkdir()
    (stage / "plan.json").write_text(json.dumps(plan, indent=2))
    for tag in plan["downloads"]:
        (stage / tag).mkdir()
        for kind, arch, package, manifest in build.package_assets(tag, build.release_kinds(plan, tag)):
            if kind in real:
                deb_arch = release_manifest.DEB_ARCH[arch]
                source = packages.deb(tag[1:], deb_arch) if kind == "deb" else packages.rpm(tag[1:], arch)
                shutil.copyfile(source, stage / tag / package)
            else:
                (stage / tag / package).write_bytes(f"synthetic {package}".encode())
        write_manifests(stage, tag, build.release_kinds(plan, tag))
    return stage


def write_manifests(stage, tag, kinds):
    version = tag[1:]
    for arch, deb_arch in build.TARGETS:
        tarball = sha256(f"synthetic tarball {arch}".encode())
        if "deb" in kinds:
            package = stage / tag / release_manifest._deb_asset_name(version, deb_arch)
            data = release_manifest.encode_deb_manifest(
                version=version, arch=deb_arch, commit=COMMIT, tar_sha256=tarball,
                sha256=sha256(package.read_bytes()), min_glibc="2.17")
            (stage / tag / release_manifest.deb_manifest_name(version, deb_arch)).write_bytes(data)
        if "rpm" in kinds:
            package = stage / tag / release_manifest._asset_name("rpm", version, arch)
            data = release_manifest.encode_manifest(
                version=version, arch=arch, commit=COMMIT, min_glibc="2.17",
                digests={"tar": tarball, "rpm": sha256(package.read_bytes())})
            (stage / tag / release_manifest.manifest_name(version, arch)).write_bytes(data)
    for manifest in (stage / tag).glob("*manifest-v1.json"):
        (stage / tag / (manifest.name + build.PROOF_SUFFIX)).write_text("{}\n")


def make_test_key(home, uid):
    """Create a throwaway archive key shaped like the real one: a certifying primary and a signing subkey.

    Returns (armored certificate, primary fingerprint, armored subkey-only
    secret export, armored full secret export). home must be a new private
    directory; the caller stops its agent.
    """
    gpg = ["gpg", "--homedir", str(home), "--batch", "--pinentry-mode", "loopback", "--passphrase", ""]
    subprocess.run([*gpg, "--quick-gen-key", uid, "ed25519", "cert", "never"], check=True, capture_output=True)
    listing = subprocess.run([*gpg, "--with-colons", "--list-keys"], check=True, capture_output=True, text=True)
    fingerprint = next(line.split(":")[9] for line in listing.stdout.splitlines() if line.startswith("fpr"))
    subprocess.run([*gpg, "--quick-add-key", fingerprint, "ed25519", "sign", "never"], check=True,
                   capture_output=True)
    certificate = subprocess.run([*gpg, "--armor", "--export", fingerprint], check=True, capture_output=True).stdout
    subkeys, full = (subprocess.run([*gpg, "--armor", export, fingerprint], check=True, capture_output=True).stdout
                     for export in ("--export-secret-subkeys", "--export-secret-keys"))
    return certificate, fingerprint, subkeys, full


class Fixture(unittest.TestCase):
    """A private scratch directory that also receives the tools' temporary files.

    Manifest parsing, the trust root pin and the package digest checks run
    for real; only the Cosign calls are stubbed.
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
        self.cosign_calls = []
        for name, value in sigstore_stubs(self.cosign_calls):
            self.enterContext(patch.object(release_verify, name, value))
        self.trust = {"trusted_root": build.TRUSTED_ROOT.read_bytes(), "cosign": Path("/nonexistent/cosign")}

    def tearDown(self):
        self.assertEqual(list(self.scratch.iterdir()), [], "a temporary directory was left behind")

    def stage(self, plan, *, real=("deb", "rpm"), name="stage"):
        """Write plan.json and the plan's downloads; kinds not in real get placeholder bytes."""
        stage = write_stage(self.root / name, plan, self.packages, real=real)
        for tag, names in plan["downloads"].items():
            self.assertEqual(sorted(path.name for path in (stage / tag).iterdir()), names)
        return stage

    write_manifests = staticmethod(write_manifests)

    def verified(self, stage, plan):
        private = Path(tempfile.mkdtemp(prefix="private-", dir=self.root))
        return build.verify_stage(stage, plan, private, **self.trust)

    @staticmethod
    def tree(root):
        return {path: (Path(root) / path).read_bytes() for path in build.tree_files(root)}


def tags(entries):
    return [entry["tag"] for entry in entries]


class SelectionTests(unittest.TestCase):
    def test_keeps_the_newest_three_at_or_above_the_floor_in_version_order(self):
        extra = [release_entry("v1.12.0", draft=True), release_entry("v1.12.0", prerelease=True),
                 {**release_entry("v1.12.0"), "tag_name": "nightly"}]
        plan = select(FULL_LISTING + extra, CONFIG)
        self.assertEqual(plan["current"], [{"tag": tag, "published_at": PUBLISHED[tag]}
                                           for tag in ("v1.11.0", "v1.10.0", "v1.9.0")])
        self.assertEqual(tags(plan["previous"]), ["v1.10.0", "v1.9.0", "v1.2.0"])
        self.assertEqual(tags(plan["eligible"]), ["v1.11.0", "v1.10.0", "v1.9.0", "v1.2.0"])
        self.assertEqual(sorted(plan["downloads"]), ["v1.10.0", "v1.11.0", "v1.2.0", "v1.9.0"])
        self.assertEqual(len(plan["downloads"]["v1.11.0"]), 12)
        # The release kept only for the previous generation needs its Debian packages alone.
        self.assertEqual(plan["downloads"]["v1.2.0"], sorted([
            "rex-ox_1.2.0-1_amd64.deb", "rex-ox_1.2.0-1_arm64.deb",
            "rex-ox-1.2.0-linux-amd64.deb-manifest-v1.json", "rex-ox-1.2.0-linux-arm64.deb-manifest-v1.json",
            "rex-ox-1.2.0-linux-amd64.deb-manifest-v1.json.sigstore.json",
            "rex-ox-1.2.0-linux-arm64.deb-manifest-v1.json.sigstore.json"]))
        build.check_plan(plan, CONFIG)

    def test_previous_generation_follows_publication_order(self):
        patch_release = {**release_entry("v1.9.1"), "published_at": "2027-03-09T08:00:00Z"}
        plan = select(FULL_LISTING + [patch_release], CONFIG)
        self.assertEqual(tags(plan["current"]), ["v1.11.0", "v1.10.0", "v1.9.1"])
        # The patch release was published last, so the live tree before it held v1.9.0.
        self.assertEqual(tags(plan["previous"]), ["v1.11.0", "v1.10.0", "v1.9.0"])
        self.assertEqual(build.rfc2822(build.newest_epoch(plan, CONFIG)), "Tue, 09 Mar 2027 08:00:00 UTC")
        build.check_plan(plan, CONFIG)
        # A redeploy with nothing new still keeps the generation before the latest release.
        plan = select(FULL_LISTING, CONFIG)
        self.assertEqual(build.newest_epoch(plan, CONFIG), NEWEST_EPOCH)

    def test_serves_nothing_newer_than_the_latest_release(self):
        plan = build.select_releases(FULL_LISTING, CONFIG, latest="v1.10.0", now=NOW)
        self.assertEqual(tags(plan["current"]), ["v1.10.0", "v1.9.0", "v1.2.0"])
        self.assertEqual(tags(plan["previous"]), ["v1.9.0", "v1.2.0"])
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

    def test_withdrawn_release_leaves_both_generations(self):
        config = {**CONFIG, "withdrawn": [{"tag": "v1.10.0", "withdrawn_at": "2027-03-05T00:00:00Z"}]}
        plan = select(FULL_LISTING, config)
        self.assertEqual(tags(plan["current"]), ["v1.11.0", "v1.9.0", "v1.2.0"])
        self.assertEqual(tags(plan["previous"]), ["v1.9.0", "v1.2.0"])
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

    def test_first_publication_has_no_previous_generation(self):
        plan = select(listing("v1.1.0", "v1.2.0"), CONFIG)
        self.assertEqual(tags(plan["current"]), ["v1.2.0"])
        self.assertEqual(plan["previous"], [])
        build.check_plan(plan, CONFIG)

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
                lambda p: p["previous"].pop(0),
                lambda p: p["previous"].__setitem__(0, {"tag": "v1.11.0", "published_at": PUBLISHED["v1.11.0"]}),
                lambda p: p["downloads"]["v1.11.0"].pop(),
                lambda p: p["previous"][0].update(published_at="2027-02-02T09:30:01Z"),
                lambda p: p["eligible"].pop(),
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

    def test_stored_gzip_round_trips_without_a_timestamp(self):
        for size in (0, 17, 0xFFFF, 0xFFFF + 1, 200_000):
            data = bytes(index % 251 for index in range(size))
            packed = build.gzip_stored(data)
            with self.subTest(size=size):
                self.assertEqual(gzip.decompress(packed), data)
                self.assertEqual(packed[4:8], b"\0\0\0\0")
                self.assertLess(len(packed) - len(data), 40 + 5 * (size // 0xFFFF))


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

    def test_signer_and_generator_name_the_same_index_files(self):
        self.assertEqual(sorted(build.SIGNED_INDEXES), sorted(sign.SIGNED))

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
        # RPMs are the unsigned release assets; the signed repomd.xml vouches for their digests.
        self.assertEqual((settings["repo_gpgcheck"], settings["gpgcheck"]), ("1", "0"))
        # dnf imports a key without asking only from a file:/// URL under /etc/pki/rpm-gpg.
        self.assertEqual(settings["gpgkey"], "file:///etc/pki/rpm-gpg/RPM-GPG-KEY-rex-ox")
        self.assertEqual(settings["auto_import_local_keys"], "1")


class ArtifactTests(unittest.TestCase):
    INDEXES = sorted(sign.SIGNED)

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
        self.assertEqual(len(self.cosign_calls), 3 * 4 + 2)
        self.assertEqual(len(packages), 3 * 4 + 2)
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
        with self.assertRaisesRegex(ValueError, "do not match this package"):
            self.verify()

    def test_rejects_a_missing_proof(self):
        (self.staged / "v1.2.0" / "rex-ox-1.2.0-linux-amd64.deb-manifest-v1.json.sigstore.json").unlink()
        with self.assertRaisesRegex(ValueError, "v1.2.0 is missing rex-ox-1.2.0-linux-amd64"):
            self.verify()

    def test_uses_the_production_trust_root(self):
        self.trust["trusted_root"] += b" "
        with self.assertRaisesRegex(ValueError, "policy is invalid"):
            self.verify()


class AptTests(Fixture):
    def setUp(self):
        super().setUp()
        require(self, "dpkg-deb")
        self.plan = select(FULL_LISTING, CONFIG)
        self.staged = self.stage(self.plan, real=("deb",))
        self.out = self.root / "out"
        build.build_apt(self.verified(self.staged, self.plan), self.plan, CONFIG, self.out)
        self.dist = self.out / "apt/dists/stable"

    def expected_packages(self, deb_arch, releases):
        stanzas = []
        for tag in sorted(releases, key=build.version_key):
            name = release_manifest._deb_asset_name(tag[1:], deb_arch)
            data = (self.staged / tag / name).read_bytes()
            stanzas.append(
                f"Package: rex-ox\nVersion: {tag[1:]}-1\nArchitecture: {deb_arch}\n"
                "Maintainer: Lab Alpha <lab-alpha@example.invalid>\nInstalled-Size: 1\nSection: x11\n"
                "Priority: optional\nDescription: Synthetic terminal client\n"
                " Fixture package for the repository tests.\n .\n Second paragraph.\n"
                f"Filename: pool/main/r/rex-ox/{name}\nSize: {len(data)}\nSHA256: {sha256(data)}\n")
        return "\n".join(stanzas).encode()

    def test_packages_and_release_match_the_expected_text(self):
        lines = []
        for deb_arch in ("amd64", "arm64"):
            body = self.expected_packages(deb_arch, ["v1.9.0", "v1.10.0", "v1.11.0"])
            directory = self.dist / f"main/binary-{deb_arch}"
            self.assertEqual((directory / "Packages").read_text(), body.decode())
            self.assertEqual(gzip.decompress((directory / "Packages.gz").read_bytes()), body)
            for name in ("Packages", "Packages.gz"):
                data = (directory / name).read_bytes()
                lines.append(f" {sha256(data)} {len(data):>16} main/binary-{deb_arch}/{name}")
        self.assertEqual((self.dist / "Release").read_text(), "\n".join([
            "Origin: Rex Ox", "Label: Rex Ox", "Suite: stable", "Codename: stable", f"Date: {NEWEST_DATE}",
            "Architectures: amd64 arm64", "Components: main", "Acquire-By-Hash: yes", "SHA256:", *lines]) + "\n")
        self.assertNotIn("Valid-Until", (self.dist / "Release").read_text())

    def test_by_hash_holds_both_generations(self):
        for deb_arch in ("amd64", "arm64"):
            expected = set()
            for releases in (["v1.9.0", "v1.10.0", "v1.11.0"], ["v1.2.0", "v1.9.0", "v1.10.0"]):
                body = self.expected_packages(deb_arch, releases)
                expected |= {sha256(body), sha256(build.gzip_stored(body))}
            by_hash = self.dist / f"main/binary-{deb_arch}/by-hash/SHA256"
            self.assertEqual({path.name for path in by_hash.iterdir()}, expected)
            for path in by_hash.iterdir():
                self.assertEqual(sha256(path.read_bytes()), path.name)

    def test_pool_serves_the_release_bytes_of_current_releases_only(self):
        pool = self.out / "apt/pool/main/r/rex-ox"
        self.assertEqual(sorted(path.name for path in pool.iterdir()), sorted(
            release_manifest._deb_asset_name(version, deb_arch)
            for version in ("1.9.0", "1.10.0", "1.11.0") for deb_arch in ("amd64", "arm64")))
        for path in pool.iterdir():
            tag = "v" + path.name.split("_")[1].removesuffix("-1")
            self.assertEqual(path.read_bytes(), (self.staged / tag / path.name).read_bytes())

    def test_indexes_the_verified_copy_after_the_stage_changes(self):
        packages = self.verified(self.staged, self.plan)
        name = "rex-ox_1.11.0-1_amd64.deb"
        original = (self.staged / "v1.11.0" / name).read_bytes()
        shutil.copyfile(self.packages.deb("1.10.0", "amd64"), self.staged / "v1.11.0" / name)
        again = self.root / "again"
        build.build_apt(packages, self.plan, CONFIG, again)
        self.assertEqual((again / "apt/pool/main/r/rex-ox" / name).read_bytes(), original)
        self.assertEqual(self.tree(again), self.tree(self.out))

    def test_same_inputs_give_identical_bytes(self):
        for path in self.staged.rglob("*"):
            os.utime(path, (1, 1))
        again = self.root / "again"
        build.build_apt(self.verified(self.staged, self.plan), self.plan, CONFIG, again)
        self.assertEqual(self.tree(again), self.tree(self.out))

    def test_withdrawing_the_newest_release_moves_date_forward(self):
        config = {**CONFIG, "withdrawn": [{"tag": "v1.11.0", "withdrawn_at": "2027-03-10T00:00:00Z"}]}
        plan = select(FULL_LISTING, config)
        out = self.root / "withdrawn"
        build.build_apt(self.verified(self.stage(plan, real=("deb",), name="stage-withdrawn"), plan), plan, config, out)
        self.assertIn("\nDate: Wed, 10 Mar 2027 00:00:00 UTC\n", (out / "apt/dists/stable/Release").read_text())
        self.assertFalse((out / "apt/pool/main/r/rex-ox/rex-ox_1.11.0-1_amd64.deb").exists())

    def test_rejects_a_package_whose_control_file_disagrees(self):
        name = "rex-ox_1.10.0-1_arm64.deb"
        shutil.copyfile(self.packages.deb("1.10.0", "arm64", control_version="1.10.1"), self.staged / "v1.10.0" / name)
        self.write_manifests(self.staged, "v1.10.0", ("deb", "rpm"))
        with self.assertRaisesRegex(ValueError, f"{name} has Version '1.10.1-1', not '1.10.0-1'"):
            build.build_apt(self.verified(self.staged, self.plan), self.plan, CONFIG, self.root / "rejected")

    def test_rejects_a_missing_package(self):
        (self.staged / "v1.2.0" / "rex-ox_1.2.0-1_amd64.deb").unlink()
        with self.assertRaisesRegex(ValueError, "v1.2.0 is missing rex-ox_1.2.0-1_amd64.deb"):
            self.verified(self.staged, self.plan)


class TreeTests(Fixture):
    """The whole unsigned tree, DNF metadata included."""

    def setUp(self):
        super().setUp()
        require(self, "dpkg-deb", "rpmbuild", "createrepo_c")
        # createrepo_c 1.x writes zstd metadata, which Python reads only from 3.14.
        if (re.match(r"Version: [1-9]", build.createrepo_version())
                and importlib.util.find_spec("compression") is None):
            require(self, "zstd")
        self.plan = select(FULL_LISTING, CONFIG)
        self.staged = self.stage(self.plan)
        self.out = self.root / "out"
        self.summary = build.build_tree(self.staged, self.plan, CONFIG, self.out, **self.trust)

    @staticmethod
    def revision(out, arch):
        repomd = ElementTree.parse(out / "rpm" / arch / "repodata/repomd.xml").getroot()
        return repomd.findtext("repo:revision", namespaces=build.REPO_NS)

    def primary(self, arch):
        repodata = self.out / "rpm" / arch / "repodata"
        repomd = ElementTree.parse(repodata / "repomd.xml").getroot()
        location = next(data.find("repo:location", build.REPO_NS).get("href")
                        for data in repomd.findall("repo:data", build.REPO_NS) if data.get("type") == "primary")
        return ElementTree.fromstring(build.decompress(location, (self.out / "rpm" / arch / location).read_bytes()))

    def test_dnf_metadata_points_each_package_at_its_release_download(self):
        namespace = build.REPO_NS
        for arch in ("x86_64", "aarch64"):
            self.assertEqual(self.revision(self.out, arch), str(NEWEST_EPOCH))
            seen = []
            for package in self.primary(arch).findall("common:package", namespace):
                version = package.find("common:version", namespace).get("ver")
                name = release_manifest._asset_name("rpm", version, arch)
                location = package.find("common:location", namespace)
                self.assertEqual(location.get(build.XML_BASE), "https://github.com/zzwong/rex-ox/releases/download/")
                self.assertEqual(location.get("href"), f"v{version}/{name}")
                self.assertEqual(package.findtext("common:checksum", namespaces=namespace),
                                 sha256((self.staged / f"v{version}" / name).read_bytes()))
                self.assertEqual(package.find("common:time", namespace).get("file"), str(NEWEST_EPOCH))
                self.assertEqual(package.findtext("common:arch", namespaces=namespace), arch)
                seen.append(version)
            self.assertCountEqual(seen, ["1.9.0", "1.10.0", "1.11.0"])
        self.assertEqual([path for path in build.tree_files(self.out) if path.endswith(".rpm")], [])
        self.assertEqual({path.split("/")[0] for path in build.tree_files(self.out)}, {"apt", "rpm"})

    def test_same_inputs_give_identical_bytes(self):
        # Different paths, input mtimes and wall clock: none of them may reach the output.
        moved = self.root / "moved"
        shutil.copytree(self.staged, moved)
        for path in moved.rglob("*"):
            os.utime(path, (1_000_000_000, 1_000_000_000))
        time.sleep(1.1)
        again = self.root / "again"
        summary = build.build_tree(moved, self.plan, CONFIG, again, **self.trust)
        self.assertEqual(self.tree(again), self.tree(self.out))
        self.assertEqual(summary, self.summary)

    def test_withdrawing_the_newest_release_never_moves_date_or_revision_back(self):
        config = {**CONFIG, "withdrawn": [{"tag": "v1.11.0", "withdrawn_at": "2027-03-10T00:00:00Z"}]}
        plan = select(FULL_LISTING, config)
        out = self.root / "withdrawn"
        build.build_tree(self.stage(plan, name="stage-withdrawn"), plan, config, out, **self.trust)

        def date(tree):
            line = next(line for line in (tree / "apt/dists/stable/Release").read_text().splitlines()
                        if line.startswith("Date: "))
            return parsedate_to_datetime(line.removeprefix("Date: ")).timestamp()

        self.assertGreater(date(out), date(self.out))
        for arch in ("x86_64", "aarch64"):
            self.assertGreater(int(self.revision(out, arch)), int(self.revision(self.out, arch)))

    def test_refuses_metadata_that_does_not_list_the_verified_digests(self):
        private = Path(tempfile.mkdtemp(prefix="private-", dir=self.root))
        packages = build.verify_stage(self.staged, self.plan, private, **self.trust)
        key = ("v1.10.0", "rex-ox-1.10.0-1.aarch64.rpm")
        packages[key] = packages[key]._replace(sha256="0" * 64)
        with self.assertRaisesRegex(ValueError, "aarch64 primary.xml does not list exactly the verified packages"):
            build.build_rpm(packages, self.plan, CONFIG, self.root / "rejected", private)

    def test_summary_lists_every_served_file_and_the_files_to_sign(self):
        self.assertEqual([item["path"] for item in self.summary["files"]], build.tree_files(self.out))
        for item in self.summary["files"]:
            self.assertEqual(item["sha256"], sha256((self.out / item["path"]).read_bytes()))
        self.assertEqual(list(self.summary["signed"]), list(build.SIGNED_INDEXES))
        self.assertEqual(self.summary["signed"]["apt/dists/stable/Release"],
                         sha256((self.out / "apt/dists/stable/Release").read_bytes()))
        released = {item["path"]: item["release"] for item in self.summary["files"] if "release" in item}
        self.assertEqual(released["apt/pool/main/r/rex-ox/rex-ox_1.11.0-1_arm64.deb"], "v1.11.0")
        self.assertEqual(len(released), 6)
        self.assertTrue(self.summary["createrepo_c"])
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
        stubbed = [sys.executable, "-I", "-B", "-c", DRIVER, script, COMMIT, "build"]
        out, summary = self.root / "cli-out", self.root / "summary.json"
        result = subprocess.run([*stubbed, str(self.staged), str(out), "--summary", str(summary)],
                                capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.tree(out), self.tree(self.out))
        self.assertEqual(json.loads(summary.read_text()), self.summary)
        self.assertIn(f"{self.summary['signed']['apt/dists/stable/Release']}  apt/dists/stable/Release", result.stdout)
        self.assertIn(f"Release Date and DNF revision: {NEWEST_DATE}.", result.stdout)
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
            build.build_tree(self.staged, self.plan, CONFIG, out, **self.trust)
        package.unlink()
        with self.assertRaisesRegex(ValueError, "v1.9.0 is missing rex-ox-1.9.0-1.aarch64.rpm"):
            build.build_tree(self.staged, self.plan, CONFIG, out, **self.trust)
        self.assertFalse(out.exists())
        self.assertEqual(sorted(path.name for path in self.root.iterdir() if path.name.startswith(".")), [])


class SigningTests(Fixture):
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
            exported, fingerprint, subkeys, full = make_test_key(home, uid)
            certificate = cls.class_root / f"{name}.asc"
            certificate.write_bytes(exported)
            cls.keys[name] = (certificate, fingerprint, subkeys, full)

    def setUp(self):
        super().setUp()
        require(self, "gpg", "gpgv", "gpgconf", "gpg-agent")
        self.tree_dir = self.root / "indexes"
        for index in sign.SIGNED:
            path = self.tree_dir / index
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(f"Synthetic index {index}\nSHA256:\n {'0' * 64} 12 main/binary-amd64/Packages\n")

    def approved(self):
        return sign.digests(sign.read_indexes(self.tree_dir))

    def sign(self, signer="archive", *, secret=None, expect=None):
        certificate, fingerprint, *_ = self.keys["archive"]
        secret = self.keys[signer][2] if secret is None else secret
        sign.sign_tree(self.tree_dir, secret, certificate, fingerprint,
                       expect=self.approved() if expect is None else expect)

    def verify(self, key="archive"):
        certificate, fingerprint, *_ = self.keys[key]
        sign.verify_tree(self.tree_dir, certificate, fingerprint)

    def test_signatures_verify_with_the_archive_key_only(self):
        self.sign()
        self.verify()
        with self.assertRaisesRegex(ValueError, "did not verify"):
            self.verify("other")
        with self.assertRaisesRegex(ValueError, "not the pinned"):
            sign.verify_tree(self.tree_dir, self.keys["archive"][0], self.keys["other"][1])
        release = (self.tree_dir / "apt/dists/stable/Release").read_bytes()
        self.assertIn(release, (self.tree_dir / "apt/dists/stable/InRelease").read_bytes())

    def test_signing_subkey_makes_the_signatures(self):
        self.sign()
        certificate, fingerprint, *_ = self.keys["archive"]
        with sign.keyring(certificate, fingerprint) as (home, ring):
            result = subprocess.run(
                ["gpgv", "--homedir", str(home), "--keyring", str(ring), "--status-fd", "1",
                 str(self.tree_dir / "rpm/aarch64/repodata/repomd.xml.asc"),
                 str(self.tree_dir / "rpm/aarch64/repodata/repomd.xml")],
                capture_output=True, text=True)
        valid = next(line.split()[2:] for line in result.stdout.splitlines() if line.startswith("[GNUPG:] VALIDSIG"))
        self.assertEqual(valid[-1], fingerprint)
        self.assertNotEqual(valid[0], fingerprint)

    def test_changes_after_signing_fail(self):
        self.sign()
        release = self.tree_dir / "apt/dists/stable/Release"
        inline = self.tree_dir / "apt/dists/stable/InRelease"
        repomd = self.tree_dir / "rpm/x86_64/repodata/repomd.xml"
        for path, edit, message in (
                (release, lambda data: data + b"Valid-Until: never\n", "does not carry the bytes"),
                (inline, lambda data: data.replace(b"Synthetic", b"Edited"), "InRelease did not verify"),
                (repomd, lambda data: data.replace(b"0", b"1"), "repomd.xml.asc did not verify")):
            original = path.read_bytes()
            path.write_bytes(edit(original))
            with self.subTest(path.name), self.assertRaisesRegex(ValueError, message):
                self.verify()
            path.write_bytes(original)
        self.verify()
        (self.tree_dir / "rpm/aarch64/repodata/repomd.xml.asc").unlink()
        with self.assertRaisesRegex(ValueError, "aarch64/repodata/repomd.xml.asc is missing"):
            self.verify()

    def test_refuses_files_that_differ_from_the_approved_digests(self):
        approved = self.approved()
        (self.tree_dir / "rpm/x86_64/repodata/repomd.xml").write_text("Synthetic replacement\n")
        with self.assertRaisesRegex(ValueError, "Nothing was signed"):
            self.sign(expect=approved)
        self.assertFalse((self.tree_dir / "rpm/x86_64/repodata/repomd.xml.asc").exists())
        self.sign()
        self.verify()

    def test_refuses_secret_keys_other_than_the_archive_signing_subkey(self):
        for secret, message in ((self.keys["other"][2], "does not belong"),
                                (self.keys["archive"][3], "holds the primary key")):
            with self.subTest(message), self.assertRaisesRegex(ValueError, message):
                self.sign(secret=secret)
        self.assertFalse((self.tree_dir / "apt/dists/stable/InRelease").exists())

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
            sign.verify_tree(self.tree_dir, secret_certificate, self.keys["archive"][1])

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
        certificate, fingerprint, secret, _ = self.keys["archive"]
        command = [sys.executable, "-I", "-B", str(SCRIPTS / "repo/sign-repo.py")]
        env = os.environ | {"TMPDIR": str(self.scratch)}
        approved = self.root / "approved.sha256"
        digests = subprocess.run([*command, "digests", str(self.tree_dir)], capture_output=True, env=env, check=True)
        approved.write_bytes(digests.stdout)
        test_key = ["--test-key", "--certificate", str(certificate), "--fingerprint", fingerprint]
        missing = subprocess.run([*command, "sign", *test_key, "--secret-key", "-", str(self.tree_dir)],
                                 input=secret, capture_output=True, env=env)
        self.assertEqual(missing.returncode, 2)
        self.assertIn(b"--expect", missing.stderr)
        result = subprocess.run([*command, "sign", *test_key, "--secret-key", "-", "--expect", str(approved),
                                 str(self.tree_dir)], input=secret, capture_output=True, env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        result = subprocess.run([*command, "verify", *test_key, str(self.tree_dir)], capture_output=True, env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        other_certificate, other_fingerprint, *_ = self.keys["other"]
        result = subprocess.run([*command, "verify", "--test-key", "--certificate", str(other_certificate),
                                 "--fingerprint", other_fingerprint, str(self.tree_dir)],
                                capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode, 1)
        self.assertIn("sign-repo: apt/dists/stable/InRelease did not verify", result.stderr)
        fingerprint_result = subprocess.run([*command, "fingerprint"], capture_output=True, text=True, env=env)
        if not ARCHIVE_KEY.exists():
            result = subprocess.run([*command, "verify", "--certificate", str(certificate), "--fingerprint",
                                     fingerprint, str(self.tree_dir)], capture_output=True, text=True, env=env)
            self.assertEqual(result.returncode, 1)
            self.assertIn("No archive key is pinned yet", result.stderr)
            self.assertEqual(fingerprint_result.returncode, 1)
            self.assertIn("No archive key is pinned yet", fingerprint_result.stderr)
        else:
            self.assertEqual(fingerprint_result.returncode, 0, fingerprint_result.stderr)
            self.assertEqual(fingerprint_result.stdout, build.load_config()["archive_key_fingerprint"] + "\n")


class UpgradeHarnessTests(unittest.TestCase):
    """The parts of scripts/test-repo-upgrades.py that need no containers."""

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))

    def test_images_are_the_pins_the_package_checks_use(self):
        qualify = (SCRIPTS / "qualify-linux-deb.sh").read_text()
        hosted = (SCRIPTS / "release/build-hosted.sh").read_text()
        for arch, label in (("x86_64", "x86_64:amd64"), ("aarch64", "aarch64:arm64")):
            deb = qualify.split(f"    {label})\n", 1)[1].split(";;", 1)[0]
            rpm = hosted.split(f"    {arch})\n", 1)[1].split(";;", 1)[0]
            with self.subTest(arch=arch):
                self.assertEqual(upgrades.IMAGES[arch], {
                    "debian-13": re.search(r"debian=(\S+)", deb).group(1),
                    "ubuntu-24.04": re.search(r"ubuntu=(\S+)", deb).group(1),
                    "fedora-44": re.search(r"fedora=(\S+)", rpm).group(1)})
                for image in upgrades.IMAGES[arch].values():
                    self.assertRegex(image, r"^docker\.io/library/\w+@sha256:[0-9a-f]{64}$")

    def get(self, server, path):
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            with opener.open(server.url + path, timeout=10) as response:
                return response.status, response.read()
        except urllib.error.HTTPError as error:
            error.close()
            return error.code, b""

    def test_server_serves_the_tree_with_faults_and_redirects(self):
        tree, assets = self.root / "tree", self.root / "assets"
        deb = tree / "apt/pool/main/r/rex-ox/rex-ox_9.2.0-1_amd64.deb"
        rpm = assets / "v9.2.0/rex-ox-9.2.0-1.x86_64.rpm"
        for path, data in ((tree / "apt/dists/stable/Release", b"Release\n"), (deb, b"synthetic deb"),
                           (rpm, b"synthetic rpm"), (self.root / "outside", b"private")):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        (tree / "link").symlink_to(self.root / "outside")
        with upgrades.RepoServer() as server:
            server.configure(tree, assets=assets)
            self.assertEqual(self.get(server, "/apt/dists/stable/Release"), (200, b"Release\n"))
            self.assertEqual(self.get(server, "/releases/download/v9.2.0/rex-ox-9.2.0-1.x86_64.rpm"),
                             (200, b"synthetic rpm"))
            for path in ("/link", "/apt/../outside", "/apt/%2e%2e/outside", "/apt", "/missing"):
                with self.subTest(path=path):
                    self.assertEqual(self.get(server, path)[0], 404)
            pool = "/apt/pool/main/r/rex-ox/rex-ox_9.2.0-1_amd64.deb"
            server.configure(tree, missing=("/apt/pool/*.deb",))
            self.assertEqual(self.get(server, pool)[0], 404)
            server.configure(tree, edited=("/apt/pool/*.deb",))
            self.assertEqual(self.get(server, pool), (200, b"synthetic dec"))
            server.configure(tree, assets=assets, redirect=True)
            self.assertEqual(self.get(server, pool), (200, b"synthetic deb"))
            self.assertEqual(self.get(server, "/releases/download/v9.2.0/rex-ox-9.2.0-1.x86_64.rpm"),
                             (200, b"synthetic rpm"))
            self.assertEqual(self.get(server, "/apt/dists/stable/Release"), (200, b"Release\n"))
            self.assertEqual(server.requests(), [
                ("GET", pool, 302), ("GET", f"/redirected{pool}", 200),
                ("GET", "/releases/download/v9.2.0/rex-ox-9.2.0-1.x86_64.rpm", 302),
                ("GET", "/redirected/releases/download/v9.2.0/rex-ox-9.2.0-1.x86_64.rpm", 200),
                ("GET", "/apt/dists/stable/Release", 200)])
            server.configure(tree, redirect=True, edited=("/redirected/*",))
            self.assertEqual(self.get(server, pool), (200, b"synthetic dec"))

    def synthetic_tree(self):
        tree = self.root / "new"
        packages = ("Package: rex-ox\nVersion: 9.2.0-1\nFilename: pool/main/r/rex-ox/rex-ox_9.2.0-1_amd64.deb\n"
                    f"SHA256: {'a' * 64}\n").encode()
        release = (f"Origin: Rex Ox\nSHA256:\n {'b' * 64} {len(packages):>16} main/binary-amd64/Packages\n").encode()
        repomd = (b'<?xml version="1.0"?>\n<repomd xmlns="http://linux.duke.edu/metadata/repo">\n'
                  b"  <revision>1770026400</revision>\n  <data type=\"primary\">\n"
                  b'    <location href="repodata/0f-primary.xml.zst"/>\n  </data>\n</repomd>\n')
        files = {
            "apt/dists/stable/Release": release,
            "apt/dists/stable/InRelease": b"-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA512\n\n" + release
            + b"-----BEGIN PGP SIGNATURE-----\nsynthetic\n-----END PGP SIGNATURE-----\n",
            "apt/dists/stable/Release.gpg": b"synthetic signature\n",
            "apt/dists/stable/main/binary-amd64/Packages": packages,
            "apt/dists/stable/main/binary-amd64/Packages.gz": build.gzip_stored(packages),
            f"apt/dists/stable/main/binary-amd64/by-hash/SHA256/{sha256(packages)}": packages,
            f"apt/dists/stable/main/binary-amd64/by-hash/SHA256/{sha256(build.gzip_stored(packages))}":
                build.gzip_stored(packages),
            f"apt/dists/stable/main/binary-amd64/by-hash/SHA256/{'c' * 64}": b"previous generation\n",
        }
        for arch in ("x86_64", "aarch64"):
            files[f"rpm/{arch}/repodata/repomd.xml"] = repomd
            files[f"rpm/{arch}/repodata/repomd.xml.asc"] = b"synthetic signature\n"
            files[f"rpm/{arch}/repodata/0f-primary.xml.zst"] = b"synthetic primary"
        for path, data in files.items():
            (tree / path).parent.mkdir(parents=True, exist_ok=True)
            (tree / path).write_bytes(data)
        return tree, files

    def test_each_variant_changes_only_its_files_and_keeps_their_size(self):
        tree, files = self.synthetic_tree()
        trees = upgrades.prepare_variants(self.root, gzip_stored=build.gzip_stored)
        # Variants are hard-linked copies; editing one never reaches the original.
        self.assertEqual(self.tree(tree), files)
        expected = {
            "tampered-release": {"apt/dists/stable/Release", "apt/dists/stable/InRelease"},
            "tampered-packages": {path for path in files if "/binary-amd64/" in path and "c" * 64 not in path},
            "tampered-repomd": {f"rpm/{arch}/repodata/repomd.xml" for arch in ("x86_64", "aarch64")},
            "tampered-primary": {f"rpm/{arch}/repodata/0f-primary.xml.zst" for arch in ("x86_64", "aarch64")},
        }
        for name, changed in expected.items():
            variant = self.tree(trees[name])
            with self.subTest(name):
                self.assertEqual(variant.keys(), files.keys())
                self.assertEqual({path for path in files if variant[path] != files[path]}, changed)
                for path in changed:
                    self.assertEqual(len(variant[path]), len(files[path]))
        self.assertEqual(set(self.tree(trees["unsigned"])), set(files) - set(upgrades.SIGNATURES))
        edited = self.tree(trees["tampered-packages"])
        packages = "apt/dists/stable/main/binary-amd64/Packages"
        self.assertEqual(gzip.decompress(edited[packages + ".gz"]), edited[packages])
        self.assertEqual(edited[packages].replace(b"SHA256: 0", b"SHA256: a"), files[packages])
        release = self.tree(trees["tampered-release"])["apt/dists/stable/Release"]
        self.assertEqual(release.replace(b"\n 0", b"\n b"), files["apt/dists/stable/Release"])
        self.assertIn(release, self.tree(trees["tampered-release"])["apt/dists/stable/InRelease"])
        self.assertIn(b"<revision>0770026400</revision>",
                      self.tree(trees["tampered-repomd"])["rpm/x86_64/repodata/repomd.xml"])
        self.assertEqual(upgrades.served_version(tree, "amd64"), "9.2.0-1")

    def test_digit_and_byte_edits_refuse_what_they_cannot_change(self):
        self.assertEqual(upgrades.flip_hex_digit(b"SHA256: 0a", b"SHA256: "), b"SHA256: 1a")
        with self.assertRaisesRegex(ValueError, "No hexadecimal digit"):
            upgrades.flip_hex_digit(b"SHA256: zz", b"SHA256: ")
        with self.assertRaisesRegex(ValueError, "No hexadecimal digit"):
            upgrades.flip_hex_digit(b"nothing", b"SHA256: ")
        self.assertEqual(upgrades.flip_last_byte(b"abc"), b"abb")
        with self.assertRaises(ValueError):
            upgrades.flip_last_byte(b"")

    @staticmethod
    def tree(root):
        return {path: (Path(root) / path).read_bytes() for path in build.tree_files(root)}

    def test_client_files_are_the_committed_files_pointed_at_the_server(self):
        url = "http://127.0.0.1:8123"
        for name in ("rex-ox.sources", "rex-ox.repo"):
            committed = (ROOT / "packaging/repo" / name).read_text()
            rewritten = upgrades.rewrite_url(committed, url)
            with self.subTest(name):
                self.assertEqual(rewritten.replace(url, PAGES_URL), committed)
                self.assertNotIn(PAGES_URL, rewritten)
        with self.assertRaisesRegex(ValueError, "Pages URL once"):
            upgrades.rewrite_url("baseurl=https://example.invalid/rpm\n", url)

    def test_cases_cover_each_mode(self):
        every = list(upgrades.CASE_LABELS)
        trees = {"old", "new", "future", "tampered-release", "tampered-packages", "tampered-repomd",
                 "tampered-primary", "unsigned"}
        synthetic = {"version_old": "9.1.0-1", "version_new": "9.2.0-1", "trees": trees, "mirrors": False,
                     "assets": self.root}
        rehearsed = {"version_old": None, "version_new": "1.2.0-1", "trees": trees - {"old", "future"},
                     "mirrors": True, "assets": None}
        one_generation = {"upgrade", "replay", "future"}
        packages = {"missing-package", "edited-package", "redirect", "redirect-edited"}
        for family, options, names in (
                ("apt", synthetic, every), ("dnf", synthetic, [name for name in every if name != "future"]),
                ("apt", rehearsed, [name for name in every if name not in one_generation]),
                ("dnf", rehearsed, [name for name in every if name not in one_generation | packages])):
            found = upgrades.cases(family, **options)
            with self.subTest(family=family, mirrors=options["mirrors"]):
                self.assertEqual([case.name for case in found], names)
                for case in found:
                    for step in case.steps:
                        self.assertIn(step.serve["tree"], options["trees"])
                        if not step.succeed:
                            self.assertTrue(step.output, case.name)
                        removes_mirrors = "rm -f /etc/apt/sources.list" in step.command or "-delete" in step.command
                        self.assertEqual(removes_mirrors, not options["mirrors"] and "cp /harness/" in step.command)
                        # Every dnf call turns Fedora's skip_if_unavailable off for the repository.
                        for call in re.findall(r"(?m)(?:^|\| )dnf .*", step.command):
                            self.assertIn("--setopt=rex-ox.skip_if_unavailable=False", call)
                replay = [case for case in found if case.name == "replay"]
                for case in replay:
                    # The refresh after the older generation is served must itself succeed.
                    self.assertTrue(case.steps[1].command.startswith("set -eu\n"))
                    self.assertTrue(case.steps[1].succeed)
                    # Passing needs only the refresh and an upgrade that keeps the
                    # candidate. What the client did with the older index is a note.
                    self.assertEqual(case.steps[1].output, upgrades.installed(options["version_new"]))
                    self.assertTrue(case.steps[1].notes)
                    self.assertNotIn("would downgrade", case.steps[1].output)

    def test_unsigned_reason_is_not_the_bad_signature_reason(self):
        missing = "E: The repository 'http://127.0.0.1:8123/apt stable Release' is not signed."
        refused = "E: The repository 'http://127.0.0.1:8123/apt stable InRelease' is not signed."
        self.assertRegex(missing, upgrades.APT_UNSIGNED)
        self.assertNotRegex(refused, upgrades.APT_UNSIGNED)
        self.assertNotRegex(refused, upgrades.DNF_UNSIGNED)

    def test_steps_check_exit_status_output_and_requests(self):
        step = upgrades.Step({"tree": "new"}, "true", False, r"Hash Sum mismatch", r"^GET /redirected/\S+ 200$")
        log = [("GET", "/redirected/apt/pool/a.deb", 200)]
        self.assertIsNone(upgrades.check_step(step, 100, "E: Hash Sum mismatch", log))
        self.assertEqual(upgrades.check_step(step, 0, "E: Hash Sum mismatch", log), "succeeded but should have failed")
        self.assertRegex(upgrades.check_step(step, 100, "E: 404", log), "output does not match")
        self.assertRegex(upgrades.check_step(step, 100, "E: Hash Sum mismatch", log[:0]), "no request matches")
        self.assertEqual(upgrades.check_step(step._replace(succeed=True), 1, "", log), "exited 1")
        self.assertEqual(upgrades.check_step(step, None, "timed out after 9 seconds", log), "timed out after 9 seconds")
        table = upgrades.format_table({("install", "debian-13"): "pass", ("future", "debian-13"): "FAIL"},
                                      ["debian-13", "fedora-44"], [("install", "debian-13", "synthetic note")])
        self.assertEqual(table.splitlines(), [
            "| case                        | debian-13 | fedora-44 |",
            "| --------------------------- | --------- | --------- |",
            "| fresh enrolment and install | pass*     | n/a       |",
            "| Release Date in the future  | FAIL      | n/a       |",
            "",
            "* debian-13 install: synthetic note"])


if __name__ == "__main__":
    unittest.main()
