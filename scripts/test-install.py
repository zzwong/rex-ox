#!/usr/bin/env python3
"""Run the public installer from stdin with offline release fixtures."""

import fcntl
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parent
REPO = "https://github.com/zzwong/rex-ox"
TAG, NEW_TAG = "v9.0.1", "v9.0.2"
APP = "io.github.zzwong.RexOx"
DESKTOP = f"share/applications/{APP}.desktop"
PAYLOAD = (
    "bin/rex-gui", "bin/rex-tui", DESKTOP,
    "share/doc/rex-ox/THIRD-PARTY-NOTICES.txt", "share/licenses/rex-ox/LICENSE",
    *(f"share/icons/hicolor/{n}x{n}/apps/{APP}.png" for n in (16, 24, 32, 48, 64, 128, 256, 512)),
)
MOCK = '''\
import json
import os
from pathlib import Path
import sys

name = Path(sys.argv[0]).name
args = sys.argv[1:]

def log(*fields):
    with open(os.environ["EVENTS"], "a") as stream:
        print(json.dumps([name, *fields]), file=stream)

if name == "uname":
    print({"-s": "Linux", "-m": os.environ["ARCH"]}[args[0]])
elif name == "getconf":
    assert args == ["GNU_LIBC_VERSION"]
    print(os.environ["LIBC"])
elif name == "id":
    assert args == ["-u"]
    print(os.getuid() or (1000 if os.environ["FORCE_SUDO"] else 0))
elif name == "awk":
    if args[-1:] == ["/etc/os-release"]:
        args[-1] = os.environ["OS_RELEASE"]
    os.execv(os.environ["AWK"], [name, *args])
elif name == "curl":
    url = args[-1]
    log(url)
    assert args[0] == "-q" and not {"-L", "--location", "--location-trusted"}.intersection(args)
    status, value = json.loads(Path(os.environ["ROUTES"]).read_text()).get(url, [404, ""])
    if status == 200:
        Path(args[args.index("--output") + 1]).write_bytes(Path(value).read_bytes())
        if url.endswith(".tar.gz") and os.environ["LATE_COLLISION"] == "download":
            collision = Path(os.environ["REX_OX_BIN"]) / "rex-gui"
            collision.parent.mkdir(parents=True)
            collision.write_text("Do not replace this file.\\n")
        value = ""
    print(f"{status} {value}", end="")
elif name == "cosign":
    log(args, *(Path(path).read_bytes().decode() for path in (args[2], args[4], args[-1])))
    sys.exit(int(os.environ["COSIGN_STATUS"]))
elif name == "ln":
    if os.environ["LATE_COLLISION"] == "link" and args[-1].endswith("/rex-gui"):
        Path(args[-1]).write_text("Do not replace this file.\\n")
    os.execv(os.environ["LN"], [name, *args])
elif name == "mv":
    current = Path(os.environ["CURRENT"])
    if args[-1] == str(current):
        log(args, os.readlink(current) if current.is_symlink() else None)
    os.execv(os.environ["MV"], [name, *args])
elif name == "sudo":
    assert args[0] in ("apt", "dnf")
    log(args)
    os.execv(Path(sys.argv[0]).with_name(args[0]), args)
elif name in ("apt", "dnf"):
    log(args)
    assert args[:2] == ["install", "-y"] and len(args) == 3
    assert Path(args[2]).read_bytes() == b"Synthetic native package\\n"
    for client in ("rex-gui", "rex-tui"):
        path = Path(os.environ["NATIVE_BIN"]) / client
        path.write_text("#!/bin/sh\\n[ \\"$1\\" = --version ] || exit 99\\necho " + client + " " + os.environ["VERSION"] + "\\n")
        path.chmod(0o755)
else:
    log(args)
    sys.exit(f"Unexpected command: {name}")
'''


def asset_url(tag, name):
    return f"{REPO}/releases/download/{tag}/{name}"


class InstallTests(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory(
            prefix="test-install-", dir=os.environ.get("TMPDIR") or "/var/tmp")))
        self.home, self.tools = self.work / "home", self.work / "tools"
        self.home.mkdir()
        self.tools.mkdir()
        self.bin, self.data = self.home / "bin", self.home / "data"
        self.native_bin, self.ostree = self.work / "system-bin", self.work / "ostree-booted"
        self.native_bin.mkdir()
        self.store = self.data / ".rex-ox-installer-v1"
        self.current = self.store / "current"
        self.routes = {f"{REPO}/releases/latest": (302, f"{REPO}/releases/tag/{TAG}")}
        self.mock = self.work / "command"
        self.mock.write_text(f"#!{sys.executable}\n" + MOCK)
        self.mock.chmod(0o755)
        for name in "curl uname getconf id awk ln mv apt dnf sudo rex-server".split():
            (self.tools / name).symlink_to(self.mock)
        # Only approved utilities are reachable on PATH, not a real cosign or client.
        utilities = "cat flock grep gzip head install jq mkdir mktemp readlink realpath rm sha256sum stat tar"
        for name in utilities.split():
            (self.tools / name).symlink_to(self.tool(name))
        self.installer = (SCRIPTS / "install.sh").read_bytes()
        # Keep absolute production paths out of the fixture without exposing a runtime override.
        for line, path in ((b"native_bin=/usr/bin", self.native_bin),
                           (b"ostree_marker=/run/ostree-booted", self.ostree)):
            self.assertEqual(self.installer.count(line + b"\n"), 1)
            self.installer = self.installer.replace(line + b"\n", line.split(b"=")[0] + b"='" + os.fsencode(path) + b"'\n")

    def tool(self, name):
        path = shutil.which(name)
        self.assertIsNotNone(path, f"Missing test prerequisite: {name}")
        return path

    def publish(self, tag=TAG, *, arch="x86_64", kind="tar", broken=False, floor="2.34"):
        version = tag[1:]
        stem = f"rex-ox-{version}-linux-{arch}"
        manifest = f"{stem}.manifest-v1.json"
        if kind == "deb":
            package = f"rex-ox_{version}-1_amd64.deb"
            manifest = f"rex-ox-{version}-linux-amd64.deb-manifest-v1.json"
        elif kind == "rpm":
            package = f"rex-ox-{version}-1.x86_64.rpm"
        else:
            package = f"{stem}.tar.gz"
        sums = {"x86_64": "SHA256SUMS", "aarch64": "SHA256SUMS-aarch64"}[arch]
        if kind != "tar":
            sums = f"{package}.sha256"
        assets = self.work / tag
        assets.mkdir(exist_ok=True)
        payload = assets / package
        if kind == "tar":
            with tarfile.open(payload, "w:gz") as archive:
                for name in PAYLOAD:
                    body = tag + "\n"
                    if name == DESKTOP:
                        body = f"[Desktop Entry]\nName=Fixture {tag}\nExec=rex-gui\n"
                    member = tarfile.TarInfo(f"{stem}/{name}")
                    if name.startswith("bin/"):
                        exit_code = 1 if broken and name == "bin/rex-tui" else 0
                        body = ('#!/bin/sh\n[ "$#" = 1 ] && [ "$1" = --version ] || exit 99\n'
                                f'echo "{Path(name).name} {version}"\nexit {exit_code}\n')
                        member.mode = 0o755
                    content = body.encode()
                    member.size = len(content)
                    archive.addfile(member, BytesIO(content))
        else:
            payload.write_bytes(b"Synthetic native package\n")
        digest = sha256(payload.read_bytes()).hexdigest()
        (assets / sums).write_text(f"{digest} *{package}\n")
        record = dict(kind=kind, name=package, sha256=digest, min_glibc=floor)
        manifest_arch = "amd64" if kind == "deb" else arch
        entries = {"asset": record} if kind == "deb" else {"assets": [record]}
        (assets / manifest).write_text(json.dumps(dict(schema=1, product="rex-ox", version=version,
                                                      arch=manifest_arch, **entries)))
        bundle = manifest + ".sigstore.json"
        (assets / bundle).write_text('{"fixture":"bundle"}\n')
        for name in (manifest, sums, package, bundle):
            self.routes[asset_url(tag, name)] = (200, str(assets / name))
        return manifest, sums, package

    def run_installer(self, *args, tag=TAG, os_id="generic", arch="x86_64", libc="glibc 2.40",
                      cosign_status=0, late_collision="", umask=0o022, force_sudo=False,
                      default_roots=False, data_override=None, error=None):
        routes, events, os_release = (self.work / name for name in ("routes", "events", "os-release"))
        routes.write_text(json.dumps(self.routes))
        events.write_text("")
        os_release.write_text(f'ID="{os_id}"\n')
        env = dict(PATH=os.pathsep.join(map(str, (self.bin, self.tools, self.native_bin))),
                   HOME=str(self.home), TMPDIR=str(self.work),
                   REX_OX_BIN=str(self.bin), XDG_DATA_HOME=str(self.data), CURRENT=str(self.current),
                   ROUTES=str(routes), EVENTS=str(events), OS_RELEASE=str(os_release),
                   ARCH=arch, LIBC=libc, AWK=self.tool("awk"), LN=self.tool("ln"), MV=self.tool("mv"),
                   COSIGN_STATUS=str(cosign_status), LATE_COLLISION=late_collision,
                   NATIVE_BIN=str(self.native_bin), VERSION=(tag or TAG)[1:], FORCE_SUDO="1" if force_sudo else "")
        if default_roots:
            del env["REX_OX_BIN"], env["XDG_DATA_HOME"]
        if data_override is not None:
            env["XDG_DATA_HOME"] = str(data_override)
        command = [self.tool("sh"), "-s", "--", *args]
        if tag is not None:
            command += ["--version", tag]
        result = subprocess.run(command, input=self.installer, capture_output=True, env=env,
                                cwd=self.work, timeout=30, umask=umask)
        self.events = [json.loads(line) for line in events.read_text().splitlines()]
        self.assertTrue(all(event[0] in ("curl", "cosign", "mv", "sudo", "apt", "dnf") for event in self.events),
                        self.events)
        self.requests = [event[1] for event in self.events if event[0] == "curl"]
        self.renames = [event[1:] for event in self.events if event[0] == "mv"]
        if error is None:
            self.assertEqual(result.returncode, 0, result.stderr.decode())
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr.decode())
        self.assertEqual(list(self.work.glob("rex-ox-install.*")), [])
        self.assertEqual(list(self.data.glob(".rex-ox-stage.*")), [])
        return result

    def assert_no_install(self):
        self.assertFalse(os.path.lexists(self.store))
        self.assertFalse(os.path.lexists(self.bin / "rex-gui"))
        self.assertFalse(os.path.lexists(self.bin / "rex-tui"))
        self.assertEqual(self.renames, [])

    def assert_selected(self, result, tag):
        self.assertEqual(result.stdout.decode(), f"rex-gui {tag[1:]}\nrex-tui {tag[1:]}\n")
        target = os.readlink(self.current)
        self.assertEqual(list(self.store.glob("release.*")), [self.store / target])
        for name in PAYLOAD:
            root, relative = name.split("/", 1)
            link = (self.bin if root == "bin" else self.data) / relative
            self.assertEqual(link.readlink(), self.current / name)
            self.assertIn(tag[1:] if root == "bin" else tag, link.read_text())
        self.assertIn(f'Exec="{self.bin / "rex-gui"}"\n',
                      (self.data / DESKTOP.removeprefix("share/")).read_text())
        return target

    def test_platform_selection(self):
        for os_id, arch, forced, kind in (
            ("ubuntu", "x86_64", False, "deb"), ("debian", "x86_64", False, "deb"),
            ("fedora", "x86_64", False, "rpm"), ("generic", "x86_64", False, "tar"),
            ("generic", "aarch64", False, "tar"), ("fedora", "aarch64", False, "tar"),
            ("ubuntu", "x86_64", True, "tar"),
        ):
            with self.subTest(os_id=os_id, arch=arch, forced=forced):
                names = self.publish(arch=arch, kind=kind)
                urls = [asset_url(TAG, name) for name in names]
                # Stop at the package request: no native package can reach a manager.
                self.routes = {url: self.routes[url] for url in urls[:-1]}
                self.run_installer(*(["--tarball"] if forced else []), arch=arch, os_id=os_id,
                                   error=f"Could not download {names[-1]}")
                self.assertEqual(self.requests, urls)
                self.assert_no_install()

    def test_failed_forced_tarball_leaves_fedora_on_rpm_path(self):
        self.publish(broken=True)
        self.run_installer("--tarball", os_id="fedora", error="Could not run rex-tui --version")
        self.assert_no_install()
        self.publish(kind="rpm")
        result = self.run_installer(os_id="fedora", force_sudo=True)
        self.assertIn(b"Using sudo", result.stderr)
        self.assertEqual([event[0] for event in self.events][-2:], ["sudo", "dnf"])
        self.assert_no_install()

    def test_fedora_atomic_uses_tarball_with_symlinked_home(self):
        self.ostree.touch()
        self.bin, self.data = self.home / ".local/bin", self.home / ".local/share"
        self.store = self.data / ".rex-ox-installer-v1"
        self.current = self.store / "current"
        alias = self.work / "alias"
        alias.symlink_to(self.home, target_is_directory=True)
        self.home = alias
        self.publish()
        result = self.run_installer(os_id="fedora", default_roots=True)
        self.assertIn(b"Fedora Atomic detected. Using a per-user tarball.", result.stderr)
        self.assert_selected(result, TAG)
        self.assertFalse(any(event[0] in ("sudo", "dnf") for event in self.events))

    def test_native_success_and_no_download_on_same_version(self):
        self.bin.mkdir()
        self.data.mkdir()
        (self.data / ".rex-ox-install-v1.json").write_text("Strict install record\n")
        self.store.mkdir()
        (self.store / "bin-root").write_text(str(self.bin) + "\n")
        shadow = self.bin / "rex-gui"
        shadow.write_text("#!/bin/sh\nexit 99\n")
        shadow.chmod(0o755)
        alias = self.work / "alias"
        alias.symlink_to(self.home, target_is_directory=True)
        self.home = alias
        for os_id, manager, kind in (("ubuntu", "apt", "deb"), ("fedora", "dnf", "rpm")):
            with self.subTest(os_id=os_id):
                for client in self.native_bin.iterdir():
                    client.unlink()
                names = self.publish(kind=kind)
                result = self.run_installer(os_id=os_id, force_sudo=True)
                self.assertEqual(result.stdout.decode(), "rex-gui 9.0.1\nrex-tui 9.0.1\n")
                self.assertIn(f"Warning: {shadow} takes precedence".encode(), result.stderr)
                self.assertEqual(self.requests, [asset_url(TAG, name) for name in names])
                self.assertEqual([event[0] for event in self.events][-2:], ["sudo", manager])
                self.assertIn(b"already up to date", self.run_installer(os_id=os_id, force_sudo=True).stderr)
                self.assertEqual(self.events, [])
        self.assertEqual(shadow.read_text(), "#!/bin/sh\nexit 99\n")
        self.assertFalse(self.current.exists())

    def test_missing_dependency_is_reported_before_latest_lookup(self):
        (self.tools / "sha256sum").unlink()
        self.run_installer(tag=None, error="Install sha256sum and run the installer again.")
        self.assertEqual(self.events, [])

    def test_normalized_data_root_selects_active_tarball(self):
        self.publish()
        override = self.home / "absent/../data"
        self.run_installer("--tarball", os_id="fedora", data_override=override)
        result = self.run_installer(os_id="fedora", data_override=override)
        self.assertIn(b"already up to date", result.stderr)
        self.assert_selected(result, TAG)
        self.assertEqual(self.events, [])

    def test_musl_and_old_glibc(self):
        manifest, _, _ = self.publish(floor="2.34.1")
        self.run_installer(libc="musl", error="Musl is not supported")
        self.assertEqual(self.requests, [])
        self.assert_no_install()
        self.run_installer(libc="glibc 2.34", error="needs glibc 2.34.1 or newer")
        self.assertEqual(self.requests, [asset_url(TAG, manifest)])
        self.assert_no_install()

    def test_checksum_mismatch_rejects_before_install(self):
        names = self.publish()
        (self.work / TAG / names[-1]).write_bytes(b"Tampered payload\n")
        self.run_installer(error="SHA-256 check failed")
        self.assertEqual(self.requests, [asset_url(TAG, name) for name in names])
        self.assert_no_install()

    def test_package_and_sums_must_match_manifest(self):
        manifest, sums, _ = self.publish()
        path = self.work / TAG / manifest
        record = json.loads(path.read_text())
        record["assets"][0]["sha256"] = "0" * 64
        path.write_text(json.dumps(record))
        self.run_installer(error="checksum does not match the manifest")
        self.assertEqual(self.requests, [asset_url(TAG, name) for name in (manifest, sums)])
        self.assert_no_install()

    def test_cosign_policy_and_failure(self):
        manifest, sums, package = self.publish()
        bundle = manifest + ".sigstore.json"
        (self.tools / "cosign").symlink_to(self.mock)
        for status in (1, 0):
            with self.subTest(cosign_status=status):
                result = self.run_installer(cosign_status=status,
                                            error="manifest signature did not verify" if status else None)
                manifest_request, bundle_request, verification, *rest = self.events
                self.assertEqual(manifest_request, ["curl", asset_url(TAG, manifest)])
                self.assertEqual(bundle_request, ["curl", asset_url(TAG, bundle)])
                command, argv, bundle_text, root_text, manifest_text = verification
                self.assertEqual(command, "cosign")
                scratch = Path(argv[-1]).parent
                self.assertEqual(argv, ["verify-blob", "--bundle", str(scratch / bundle),
                                        "--trusted-root", str(scratch / "trusted-root.json"),
                                        "--certificate-identity", f"{REPO}/.github/workflows/release-linux.yml@refs/tags/{TAG}",
                                        "--certificate-oidc-issuer", "https://token.actions.githubusercontent.com",
                                        str(scratch / manifest)])
                self.assertEqual(bundle_text, (self.work / TAG / bundle).read_text())
                self.assertEqual(manifest_text, (self.work / TAG / manifest).read_text())
                self.assertEqual(root_text.encode(), (SCRIPTS / "release/sigstore-trusted-root.json").read_bytes())
                if status:
                    self.assertEqual(rest, [])
                    self.assert_no_install()
                else:
                    self.assertEqual(rest[:2], [["curl", asset_url(TAG, name)] for name in (sums, package)])
                    self.assert_selected(result, TAG)

    def test_fresh_same_release_and_atomic_switch(self):
        self.publish()
        result = self.run_installer()
        first = self.assert_selected(result, TAG)
        self.assertIn(b"Signature not checked: cosign is not on PATH", result.stderr)
        self.assert_rename(first, None)

        (self.tools / "cosign").symlink_to(self.mock)
        result = self.run_installer(os_id="fedora", tag=None)
        self.assertIn(b"already up to date", result.stderr)
        self.assertEqual(self.assert_selected(result, TAG), first)
        self.assertEqual(self.events, [["curl", f"{REPO}/releases/latest"]])
        (self.tools / "cosign").unlink()

        self.publish(NEW_TAG)
        second = self.assert_selected(self.run_installer(tag=NEW_TAG), NEW_TAG)
        self.assertNotEqual(second, first)
        self.assert_rename(second, first)

    def assert_rename(self, new, old):
        args = ["-Tf", "--", str(self.store / new / "next"), str(self.current)]
        self.assertEqual(self.renames, [[args, old]])

    def test_broken_replacement_leaves_old_release_selected(self):
        self.publish()
        first = self.assert_selected(self.run_installer(), TAG)
        self.publish(NEW_TAG, broken=True)
        self.run_installer(tag=NEW_TAG, error="Could not run rex-tui --version")
        self.assertEqual(self.renames, [])
        self.assertEqual(self.current.readlink(), Path(first))
        self.assertEqual(list(self.store.glob("release.*")), [self.store / first])
        self.assertIn(TAG[1:], (self.bin / "rex-tui").read_text())
        self.assertIn(TAG, (self.data / DESKTOP.removeprefix("share/")).read_text())

    def test_strict_install_records_refuse(self):
        for root in (self.bin, self.data):
            root.mkdir()
            for name in (".rex-ox-install-v1.json", ".rex-ox-releases-v1"):
                with self.subTest(root=root.name, record=name):
                    record = root / name
                    marker = record
                    if name == ".rex-ox-releases-v1":
                        record.mkdir()
                        marker = record / "fixture"
                    marker.write_text("Keep this record\n")
                    self.run_installer(error="existing Rex Ox install records")
                    self.assertEqual(self.requests, [])
                    self.assert_no_install()
                    self.assertEqual(marker.read_text(), "Keep this record\n")
                    marker.unlink()
                    if record.is_dir():
                        record.rmdir()

    def test_late_collision_is_not_replaced(self):
        self.publish()
        for step, error in (("download", "Rex Ox files already exist"),
                            ("link", "Could not install the link")):
            with self.subTest(step=step):
                self.run_installer(late_collision=step, error=error)
                file = self.bin / "rex-gui"
                self.assertEqual(file.read_text(), "Do not replace this file.\n")
                self.assertFalse(os.path.lexists(self.current))
                self.assertEqual(self.renames, [])
                file.unlink()
                self.bin.rmdir()

    def test_umask_cannot_make_created_roots_group_writable(self):
        self.publish()
        self.assert_selected(self.run_installer(umask=0o002), TAG)
        for root in (self.bin, self.data, self.data / "applications"):
            self.assertEqual(root.stat().st_mode & 0o022, 0)

    def test_rerun_repairs_modified_payload(self):
        self.publish()
        first = self.assert_selected(self.run_installer(), TAG)
        (self.bin / "rex-gui").write_text("Damaged client\n")
        second = self.assert_selected(self.run_installer(), TAG)
        self.assertNotEqual(second, first)
        self.assert_rename(second, first)

    def test_rerun_repairs_missing_desktop_file_and_receipt_line(self):
        self.publish()
        first = self.assert_selected(self.run_installer(), TAG)
        release = self.store / first
        (release / DESKTOP).unlink()
        receipt = release / ".payload.sha256"
        receipt.write_text("".join(line for line in receipt.read_text().splitlines(keepends=True)
                                   if not line.rstrip().endswith(DESKTOP)))
        second = self.assert_selected(self.run_installer(), TAG)
        self.assertNotEqual(second, first)
        self.assert_rename(second, first)

    def test_install_roots_cannot_overlap_file_destinations(self):
        self.bin = self.data / DESKTOP.removeprefix("share/") / "bin"
        self.run_installer(error="The bin root overlaps an install file")
        self.assertEqual(self.requests, [])
        self.assert_no_install()

    def test_tarball_honors_an_existing_root_lock(self):
        self.publish()
        self.data.mkdir()
        fd = os.open(self.data, os.O_RDONLY | os.O_DIRECTORY)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.run_installer(error="Another Rex Ox install is using the data root")
        finally:
            os.close(fd)
        self.assert_no_install()

    def test_redirect_allowlist(self):
        manifest, sums, package = self.publish()
        start = asset_url(TAG, manifest)
        for destination in ("https://example.invalid/manifest",
                            "https://objects.githubusercontent.com.example.invalid/manifest",
                            "http://release-assets.githubusercontent.com/manifest",
                            "https://objects.githubusercontent.com/manifest#fragment"):
            with self.subTest(destination=destination):
                self.routes[start] = (302, destination)
                self.run_installer(error=f"Could not download {manifest}")
                self.assertEqual(self.requests, [start])
                self.assert_no_install()
        release_assets = "https://release-assets.githubusercontent.com/fixture"
        objects = "https://objects.githubusercontent.com/fixture"
        self.routes[start] = (302, release_assets)
        self.routes[release_assets] = (307, objects)
        self.routes[objects] = (200, str(self.work / TAG / manifest))
        self.assert_selected(self.run_installer(tag=None), TAG)
        self.assertEqual(self.requests, [f"{REPO}/releases/latest", start, release_assets, objects,
                                         asset_url(TAG, sums), asset_url(TAG, package)])


if __name__ == "__main__":
    unittest.main()
