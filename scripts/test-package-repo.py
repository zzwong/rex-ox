#!/usr/bin/env python3
"""Exercise the APT and DNF repository generator and its signing wrapper offline.

Tests that build packages or repository metadata need dpkg-deb, rpmbuild,
createrepo_c or GnuPG. Without them they skip, except under GitHub Actions,
where `scripts/ci.sh packages scripts` installs them for the dependencies job.
"""

import gzip
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ElementTree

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
NEWEST_EPOCH = 1803988800
ARCHIVE_KEY = ROOT / "packaging" / "repo" / "rex-ox-archive-key.asc"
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


class Fixture(unittest.TestCase):
    """A private scratch directory that also receives the tools' temporary files."""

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

    def tearDown(self):
        self.assertEqual(list(self.scratch.iterdir()), [], "a temporary directory was left behind")

    def stage(self, plan, *, packages=True, name="stage"):
        """Write plan.json and the plan's downloads; packages=False writes placeholder bytes."""
        stage = self.root / name
        stage.mkdir()
        (stage / "plan.json").write_text(json.dumps(plan, indent=2))
        for tag, names in plan["downloads"].items():
            (stage / tag).mkdir()
            for kind, arch, package, manifest in build.package_assets(tag, build.release_kinds(plan, tag)):
                if packages:
                    deb_arch = release_manifest.DEB_ARCH[arch]
                    source = self.packages.deb(tag[1:], deb_arch) if kind == "deb" else self.packages.rpm(tag[1:], arch)
                    shutil.copyfile(source, stage / tag / package)
                else:
                    (stage / tag / package).write_bytes(f"synthetic {package}".encode())
            self.write_manifests(stage, tag, build.release_kinds(plan, tag))
            self.assertEqual(sorted(path.name for path in (stage / tag).iterdir()), names)
        return stage

    @staticmethod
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

    @staticmethod
    def tree(root):
        return {path: (Path(root) / path).read_bytes() for path in build.tree_files(root)}


class SelectionTests(unittest.TestCase):
    def test_keeps_the_newest_three_at_or_above_the_floor_in_version_order(self):
        extra = [release_entry("v1.12.0", draft=True), release_entry("v1.12.0", prerelease=True),
                 {**release_entry("v1.12.0"), "tag_name": "nightly"}]
        plan = build.select_releases(FULL_LISTING + extra, CONFIG)
        self.assertEqual(plan["current"], [{"tag": tag, "published_at": PUBLISHED[tag]}
                                           for tag in ("v1.11.0", "v1.10.0", "v1.9.0")])
        self.assertEqual([entry["tag"] for entry in plan["previous"]], ["v1.10.0", "v1.9.0", "v1.2.0"])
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
        plan = build.select_releases(FULL_LISTING + [patch_release], CONFIG)
        self.assertEqual([entry["tag"] for entry in plan["current"]], ["v1.11.0", "v1.10.0", "v1.9.1"])
        # The patch release was published last, so the live tree before it held v1.9.0.
        self.assertEqual([entry["tag"] for entry in plan["previous"]], ["v1.11.0", "v1.10.0", "v1.9.0"])
        self.assertEqual(build.rfc2822(build.newest_epoch(plan)), "Tue, 09 Mar 2027 08:00:00 UTC")
        build.check_plan(plan, CONFIG)
        # A redeploy with nothing new still keeps the generation before the latest release.
        plan = build.select_releases(FULL_LISTING, CONFIG)
        self.assertEqual(build.newest_epoch(plan), NEWEST_EPOCH)

    def test_accepts_a_paginated_listing(self):
        pages = [FULL_LISTING[:2], FULL_LISTING[2:]]
        self.assertEqual(build.select_releases(pages, CONFIG), build.select_releases(FULL_LISTING, CONFIG))

    def test_withdrawn_release_leaves_both_generations(self):
        config = {**CONFIG, "withdrawn": ["v1.10.0"]}
        plan = build.select_releases(FULL_LISTING, config)
        self.assertEqual([entry["tag"] for entry in plan["current"]], ["v1.11.0", "v1.9.0", "v1.2.0"])
        self.assertEqual([entry["tag"] for entry in plan["previous"]], ["v1.9.0", "v1.2.0"])
        # A plan made before the withdrawal is refused once config.json withdraws the release.
        with self.assertRaisesRegex(ValueError, "v1.10.0 is below the floor or withdrawn"):
            build.check_plan(build.select_releases(FULL_LISTING, CONFIG), config)

    def test_first_publication_has_no_previous_generation(self):
        plan = build.select_releases(listing("v1.1.0", "v1.2.0"), CONFIG)
        self.assertEqual([entry["tag"] for entry in plan["current"]], ["v1.2.0"])
        self.assertEqual(plan["previous"], [])
        build.check_plan(plan, CONFIG)

    def test_rejects_a_release_missing_one_of_its_four_packages(self):
        broken = [entry for entry in FULL_LISTING if entry["tag_name"] != "v1.10.0"]
        broken.append(release_entry("v1.10.0", drop=["rex-ox-1.10.0-1.aarch64.rpm"]))
        with self.assertRaisesRegex(ValueError, r"v1\.10\.0 is missing rex-ox-1\.10\.0-1\.aarch64\.rpm"):
            build.select_releases(broken, CONFIG)
        # Withdrawing it is the way past.
        plan = build.select_releases(broken, {**CONFIG, "withdrawn": ["v1.10.0"]})
        self.assertNotIn("v1.10.0", plan["downloads"])

    def test_rejects_unclear_listings(self):
        cases = {
            "names v1.2.0 twice": listing("v1.2.0", "v1.2.0"),
            "not a UTC publication time": [{**release_entry("v1.2.0"), "published_at": "2026-12-09 07:14:58"}],
            "draft or prerelease": [{key: value for key, value in release_entry("v1.2.0").items() if key != "draft"}],
            "no asset list": [{key: value for key, value in release_entry("v1.2.0").items() if key != "assets"}],
            "No published release at or above v1.2.0": listing("v1.1.0"),
        }
        for message, releases in cases.items():
            with self.subTest(message), self.assertRaisesRegex(ValueError, message):
                build.select_releases(releases, CONFIG)

    def test_rejects_edited_plans(self):
        plan = build.select_releases(FULL_LISTING, CONFIG)
        edits = {
            "newest first": lambda p: p["current"].reverse(),
            "previous must be": lambda p: p["previous"].pop(0),
            "without its latest publication": lambda p: p["previous"].__setitem__(
                0, {"tag": "v1.11.0", "published_at": PUBLISHED["v1.11.0"]}),
            "downloads do not match": lambda p: p["downloads"]["v1.11.0"].pop(),
            "two publication times": lambda p: p["previous"][0].update(published_at="2027-02-02T09:30:01Z"),
            "at most 3": lambda p: p["current"].append({"tag": "v1.2.0", "published_at": PUBLISHED["v1.2.0"]}),
        }
        for message, edit in edits.items():
            edited = json.loads(json.dumps(plan))
            edit(edited)
            with self.subTest(message), self.assertRaisesRegex(ValueError, message):
                build.check_plan(edited, CONFIG)
        # Only a full current set leaves an older release in the previous generation.
        short = build.select_releases(listing("v1.9.0", "v1.10.0"), CONFIG)
        short["previous"].append({"tag": "v1.2.0", "published_at": PUBLISHED["v1.2.0"]})
        with self.assertRaisesRegex(ValueError, "then at most one older release"):
            build.check_plan(short, CONFIG)

    def test_dates_use_english_names_in_utc(self):
        self.assertEqual(build.published_epoch(PUBLISHED["v1.11.0"]), NEWEST_EPOCH)
        self.assertEqual(build.rfc2822(NEWEST_EPOCH), NEWEST_DATE)
        self.assertEqual(build.rfc2822(build.published_epoch(PUBLISHED["v1.2.0"])), "Wed, 09 Dec 2026 07:14:58 UTC")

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
        self.assertEqual(config["withdrawn"], [])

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
        for edit in ({"keep": 0}, {"floor": "1.2.0"}, {"withdrawn": ["v1.3.0", "v1.3.0"]},
                     {"archive_key_fingerprint": "abc"}, {"extra": True}):
            path = root / "config.json"
            path.write_text(json.dumps({**CONFIG, **edit}))
            with self.subTest(edit), self.assertRaises(ValueError):
                build.load_config(path)

    def test_signer_and_generator_name_the_same_index_files(self):
        self.assertEqual(sorted(build.SIGNED_INDEXES), sorted(sign.SIGNED))


class VerifyStageTests(Fixture):
    """Runs the manifest and digest checks with only the Cosign call stubbed."""

    def setUp(self):
        super().setUp()
        self.calls = []
        for name, value in (("_require_blob_proof", lambda proof: {}),
                            ("_verify_blob_signature", lambda *args, **kwargs: self.calls.append(args[0])),
                            ("production_commit", lambda proof, tag: COMMIT),
                            ("check_expiry", lambda expires: None)):
            self.enterContext(patch.object(release_verify, name, value))
        self.plan = build.select_releases(FULL_LISTING, CONFIG)
        self.staged = self.stage(self.plan, packages=False)
        self.trusted_root = build.TRUSTED_ROOT.read_bytes()

    def verify(self):
        build.verify_stage(self.staged, self.plan, trusted_root=self.trusted_root, cosign=Path("/nonexistent/cosign"))

    def test_checks_every_package_the_plan_lists(self):
        self.verify()
        self.assertEqual(len(self.calls), 3 * 4 + 2)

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
        self.trusted_root += b" "
        with self.assertRaisesRegex(ValueError, "policy is invalid"):
            self.verify()


class AptTests(Fixture):
    def setUp(self):
        super().setUp()
        require(self, "dpkg-deb")
        self.plan = build.select_releases(FULL_LISTING, CONFIG)
        self.staged = self.stage(self.plan, packages=False)
        for tag in self.plan["downloads"]:
            for _, deb_arch in build.TARGETS:
                shutil.copyfile(self.packages.deb(tag[1:], deb_arch),
                                self.staged / tag / release_manifest._deb_asset_name(tag[1:], deb_arch))
        self.out = self.root / "out"
        build.build_apt(self.staged, self.plan, self.out)
        self.dist = self.out / "apt/dists/stable"

    def expected_packages(self, deb_arch, tags):
        stanzas = []
        for tag in sorted(tags, key=build.version_key):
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
            for tags in (["v1.9.0", "v1.10.0", "v1.11.0"], ["v1.2.0", "v1.9.0", "v1.10.0"]):
                body = self.expected_packages(deb_arch, tags)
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

    def test_same_inputs_give_identical_bytes(self):
        for path in self.staged.rglob("*"):
            os.utime(path, (1, 1))
        again = self.root / "again"
        build.build_apt(self.staged, self.plan, again)
        self.assertEqual(self.tree(again), self.tree(self.out))

    def test_rejects_a_package_whose_control_file_disagrees(self):
        name = "rex-ox_1.10.0-1_arm64.deb"
        shutil.copyfile(self.packages.deb("1.10.0", "arm64", control_version="1.10.1"), self.staged / "v1.10.0" / name)
        with self.assertRaisesRegex(ValueError, f"{name} has Version '1.10.1-1', not '1.10.0-1'"):
            build.build_apt(self.staged, self.plan, self.root / "rejected")

    def test_rejects_a_missing_package(self):
        (self.staged / "v1.2.0" / "rex-ox_1.2.0-1_amd64.deb").unlink()
        with self.assertRaisesRegex(ValueError, "v1.2.0 is missing rex-ox_1.2.0-1_amd64.deb"):
            build.build_apt(self.staged, self.plan, self.root / "rejected")


class TreeTests(Fixture):
    """The whole unsigned tree, DNF metadata included."""

    def setUp(self):
        super().setUp()
        require(self, "dpkg-deb", "rpmbuild", "createrepo_c")
        self.plan = build.select_releases(FULL_LISTING, CONFIG)
        self.staged = self.stage(self.plan)
        self.out = self.root / "out"
        self.summary = build.build_tree(self.staged, self.plan, CONFIG, self.out)

    def primary(self, arch):
        repodata = self.out / "rpm" / arch / "repodata"
        repomd = ElementTree.parse(repodata / "repomd.xml").getroot()
        namespace = {"repo": "http://linux.duke.edu/metadata/repo", "common": "http://linux.duke.edu/metadata/common"}
        self.assertEqual(repomd.findtext("repo:revision", namespaces=namespace), str(NEWEST_EPOCH))
        location = next(data.find("repo:location", namespace).get("href")
                        for data in repomd.findall("repo:data", namespace) if data.get("type") == "primary")
        raw = (self.out / "rpm" / arch / location).read_bytes()
        if location.endswith(".gz"):
            raw = gzip.decompress(raw)
        elif location.endswith(".zst"):
            try:
                from compression import zstd
            except ImportError:
                raw = subprocess.run(["zstd", "-dc"], input=raw, capture_output=True, check=True).stdout
            else:
                raw = zstd.decompress(raw)
        return ElementTree.fromstring(raw), namespace

    def test_dnf_metadata_points_each_package_at_its_release_download(self):
        for arch in ("x86_64", "aarch64"):
            primary, namespace = self.primary(arch)
            packages = primary.findall("common:package", namespace)
            seen = []
            for package in packages:
                version = package.find("common:version", namespace).get("ver")
                name = release_manifest._asset_name("rpm", version, arch)
                location = package.find("common:location", namespace)
                self.assertEqual(location.get("{http://www.w3.org/XML/1998/namespace}base"),
                                 "https://github.com/zzwong/rex-ox/releases/download/")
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
        summary = build.build_tree(moved, self.plan, CONFIG, again)
        self.assertEqual(self.tree(again), self.tree(self.out))
        self.assertEqual(summary, self.summary)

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

    def test_command_line_matches_the_library(self):
        listing_file = self.root / "listing.json"
        listing_file.write_text(json.dumps([FULL_LISTING[:2], FULL_LISTING[2:]]))
        command = [sys.executable, "-I", "-B", str(SCRIPTS / "repo/build-repo.py")]
        env = os.environ | {"TMPDIR": str(self.scratch)}
        selected = subprocess.run([*command, "select", str(listing_file)], capture_output=True, text=True, env=env)
        self.assertEqual(selected.returncode, 0, selected.stderr)
        self.assertEqual(json.loads(selected.stdout), self.plan)
        out, summary = self.root / "cli-out", self.root / "summary.json"
        result = subprocess.run([*command, "build", str(self.staged), str(out), "--summary", str(summary)],
                                capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.tree(out), self.tree(self.out))
        self.assertEqual(json.loads(summary.read_text()), self.summary)
        self.assertIn(f"{self.summary['signed']['apt/dists/stable/Release']}  apt/dists/stable/Release", result.stdout)
        again = subprocess.run([*command, "build", str(self.staged), str(out)], capture_output=True, text=True, env=env)
        self.assertNotEqual(again.returncode, 0)
        self.assertIn("already exists", again.stderr)

    def test_rejects_a_missing_rpm_and_leaves_nothing(self):
        (self.staged / "v1.9.0" / "rex-ox-1.9.0-1.aarch64.rpm").unlink()
        out = self.root / "rejected"
        with self.assertRaisesRegex(ValueError, "v1.9.0 is missing rex-ox-1.9.0-1.aarch64.rpm"):
            build.build_tree(self.staged, self.plan, CONFIG, out)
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
            gpg = ["gpg", "--homedir", str(home), "--batch", "--pinentry-mode", "loopback", "--passphrase", ""]
            subprocess.run([*gpg, "--quick-gen-key", uid, "ed25519", "cert", "never"], check=True, capture_output=True)
            listing = subprocess.run([*gpg, "--with-colons", "--list-keys"], check=True, capture_output=True, text=True)
            fingerprint = next(line.split(":")[9] for line in listing.stdout.splitlines() if line.startswith("fpr"))
            subprocess.run([*gpg, "--quick-add-key", fingerprint, "ed25519", "sign", "never"], check=True,
                           capture_output=True)
            certificate = cls.class_root / f"{name}.asc"
            certificate.write_bytes(subprocess.run([*gpg, "--armor", "--export", fingerprint], check=True,
                                                   capture_output=True).stdout)
            secret = subprocess.run([*gpg, "--armor", "--export-secret-subkeys", fingerprint], check=True,
                                    capture_output=True).stdout
            cls.keys[name] = (certificate, fingerprint, secret)

    def setUp(self):
        super().setUp()
        require(self, "gpg", "gpgv", "gpgconf", "gpg-agent")
        self.tree_dir = self.root / "indexes"
        for index in sign.SIGNED:
            path = self.tree_dir / index
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(f"Synthetic index {index}\nSHA256:\n {'0' * 64} 12 main/binary-amd64/Packages\n")

    def sign(self, signer="archive", certificate="archive", **kwargs):
        cert, fingerprint, _ = self.keys[certificate]
        sign.sign_tree(self.tree_dir, self.keys[signer][2], cert, fingerprint, **kwargs)

    def verify(self, key="archive"):
        certificate, fingerprint, _ = self.keys[key]
        sign.verify_tree(self.tree_dir, certificate, fingerprint)

    def test_signatures_verify_with_the_archive_key_only(self):
        self.sign()
        self.verify()
        with self.assertRaisesRegex(ValueError, "did not verify"):
            self.verify("other")
        certificate, _, _ = self.keys["archive"]
        with self.assertRaisesRegex(ValueError, "not the pinned"):
            sign.verify_tree(self.tree_dir, certificate, self.keys["other"][1])
        release = (self.tree_dir / "apt/dists/stable/Release").read_bytes()
        self.assertIn(release, (self.tree_dir / "apt/dists/stable/InRelease").read_bytes())

    def test_signing_subkey_makes_the_signatures(self):
        self.sign()
        certificate, fingerprint, _ = self.keys["archive"]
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
        with self.assertRaisesRegex(ValueError, "aarch64/repodata/repomd.xml.asc did not verify"):
            self.verify()

    def test_refuses_files_that_differ_from_the_approved_digests(self):
        approved = sign.digests(self.tree_dir)
        (self.tree_dir / "rpm/x86_64/repodata/repomd.xml").write_text("Synthetic replacement\n")
        with self.assertRaisesRegex(ValueError, "Nothing was signed"):
            self.sign(expect=approved)
        self.assertFalse((self.tree_dir / "rpm/x86_64/repodata/repomd.xml.asc").exists())
        self.sign(expect=sign.digests(self.tree_dir))

    def test_refuses_a_secret_key_from_another_certificate(self):
        with self.assertRaisesRegex(ValueError, "does not belong"):
            self.sign(signer="other")
        self.assertFalse((self.tree_dir / "apt/dists/stable/InRelease").exists())

    def test_refuses_a_certificate_with_secret_material(self):
        secret_certificate = self.root / "secret.asc"
        secret_certificate.write_bytes(self.keys["archive"][2])
        with self.assertRaisesRegex(ValueError, "no secret key"):
            sign.verify_tree(self.tree_dir, secret_certificate, self.keys["archive"][1])

    def test_command_line_reads_the_secret_key_from_stdin(self):
        certificate, fingerprint, secret = self.keys["archive"]
        command = [sys.executable, "-I", "-B", str(SCRIPTS / "repo/sign-repo.py")]
        env = os.environ | {"TMPDIR": str(self.scratch)}
        approved = self.root / "approved.sha256"
        digests = subprocess.run([*command, "digests", str(self.tree_dir)], capture_output=True, env=env, check=True)
        approved.write_bytes(digests.stdout)
        result = subprocess.run([*command, "sign", "--secret-key", "-", "--certificate", str(certificate),
                                 "--fingerprint", fingerprint, "--expect", str(approved), str(self.tree_dir)],
                                input=secret, capture_output=True, env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        result = subprocess.run([*command, "verify", "--certificate", str(self.keys["other"][0]),
                                 "--fingerprint", self.keys["other"][1], str(self.tree_dir)],
                                capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode, 1)
        self.assertIn("sign-repo: apt/dists/stable/InRelease did not verify", result.stderr)


if __name__ == "__main__":
    unittest.main()
