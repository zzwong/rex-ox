#!/usr/bin/env python3
"""Exercise the standalone candidate and offline verifier using local releases."""

from contextlib import suppress
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
from shlex import quote
import shutil
import signal
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parent
VERSION = "1.2.3"
TAG = f"v{VERSION}"
NAMESPACE = "rex-ox-release-v1"
SIGNER = "rex-ox-release"
ARCH = "x86_64"
APP = "io.github.zzwong.RexOx"
RELEASES = "https://github.com/zzwong/rex-ox/releases/download"
LATEST = "https://api.github.com/repos/zzwong/rex-ox/releases/latest"
PAYLOAD_FIXTURE = runpy.run_path(str(SCRIPTS / "test-release-payload.py"))["ReleasePayloadTests"].fixture
EXECUTION_SENTINEL = b'#!/bin/sh\nprintf "executed\\n" > "$REX_TEST_EXECUTED"\n'


def run_install_command(command, *, cwd, env, timeout):
    with subprocess.Popen(command, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          text=True, start_new_session=True) as process:
        try:
            stdout, stderr = process.communicate(timeout=timeout)
        except subprocess.TimeoutExpired as error:
            # The installer child, not its wrapper shell, may hold the HOME lock.
            with suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
            error.stdout, error.stderr = process.communicate()
            raise
        return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


class SignedInstallTests(unittest.TestCase):
    installer_timeout = 20

    def set_up_paths(self, root):
        self.root = Path(root)
        self.home = self.root / "clean home"
        self.home.mkdir()
        self.bin = self.home / ".local/bin"
        self.data = self.home / "desktop data"
        self.tools = self.root / "tools"
        self.tools.mkdir()
        self.release = self.root / "release"
        self.release.mkdir()
        self.downloads = self.root / "requests"
        self.staged = self.root / "staged"
        self.executed = self.root / "executed"
        self.env = {"PATH": str(self.tools), "TMPDIR": str(self.root), "HOME": str(self.home),
                    "XDG_DATA_HOME": str(self.data), "XDG_CONFIG_HOME": str(self.home / "config"),
                    "XDG_CACHE_HOME": str(self.home / "cache"), "XDG_STATE_HOME": str(self.home / "state"),
                    "XDG_RUNTIME_DIR": str(self.home / "runtime"),
                    "REX_TEST_ARCH": ARCH, "REX_TEST_RELEASE": str(self.release), "REX_TEST_TAG": TAG,
                    "REX_TEST_REQUESTS": str(self.downloads), "REX_TEST_STAGED": str(self.staged),
                    "REX_TEST_EXECUTED": str(self.executed)}

    def setUp(self):
        self.set_up_fixture(self.enterContext(tempfile.TemporaryDirectory(prefix="rex-ox-signed-test-")))

    def set_up_fixture(self, root):
        self.set_up_paths(root)
        for name in ("dirname", "grep", "install", "mktemp", "ssh-keygen"):
            (self.tools / name).symlink_to(shutil.which(name))
        (self.tools / "python3").symlink_to(sys.executable)
        self.stub("uname", '[ "$*" = -m ]\nprintf \'%s\\n\' "$REX_TEST_ARCH"\n')
        self.stub("rm", f'''[ "$1 $2" = '-rf --' ]
for path in "$3/staging/"*; do
    [ ! -e "$path" ] || printf 'staged\\n' > "$REX_TEST_STAGED"
done
exec {shutil.which("rm")} "$@"
''')
        self.stub("curl", f'''[ "$1 $2 $3 $4 $5 $6 $7 $8 $9" = '--disable --fail --silent --show-error --location --proto =https --proto-redir =https' ]
shift 9
[ "$#" -eq 2 ] && [ "$1" = -- ]
case $2 in
    {LATEST})
        printf 'latest\\n' >> "$REX_TEST_REQUESTS"
        exec python3 -c 'import json, sys; print(json.dumps({{"tag_name": sys.argv[1]}}))' "$REX_TEST_TAG"
        ;;
    {RELEASES}/"$REX_TEST_TAG"/*)
        name=${{2##*/}}
        case $name in *[!a-zA-Z0-9_.-]*) exit 2 ;; esac
        printf '%s %s\\n' "$REX_TEST_TAG" "$name" >> "$REX_TEST_REQUESTS"
        exec {shutil.which("cat")} -- "$REX_TEST_RELEASE/$name"
        ;;
    *) exit 2 ;;
esac
''')
        self.old = self.key("old")
        self.new = self.key("new")
        self.allowed = self.signers("allowed", self.old)
        self.installer = self.render("standalone.sh", self.allowed)
        self.allowed.unlink()

    def stub(self, name, source):
        path = self.tools / name
        path.write_text("#!/bin/sh\nset -eu\n" + source)
        path.chmod(0o755)

    def key(self, name):
        key = self.root / name
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "release-fixture", "-f", key],
                       check=True, env=self.env)
        return key

    def signers(self, name, *keys, principal=SIGNER):
        path = self.root / name
        path.write_text("".join(f'{principal} namespaces="{NAMESPACE}" {key.with_suffix(".pub").read_text()}'
                                for key in keys))
        return path

    def render(self, name, allowed):
        output = self.root / name
        subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "make-release-installer.py", allowed, output],
                       check=True, env=self.env)
        return output

    def sign(self, metadata, key=None, namespace=NAMESPACE):
        result = subprocess.run(["ssh-keygen", "-Y", "sign", "-f", key or self.old, "-n", namespace],
                                input=metadata.read_bytes(), capture_output=True, check=True, env=self.env)
        metadata.with_suffix(".json.sig").write_bytes(result.stdout)

    def fixture(self, arch=ARCH, *, key=None, namespace=NAMESPACE, document_changes=None,
                asset_changes=None, legacy=False, invalid_payload=False):
        root = f"rex-ox-{VERSION}-linux-{arch}"
        archive = self.release / f"{root}.tar.gz"
        files = PAYLOAD_FIXTURE(arch)
        if legacy:
            files["bin/rex-gui"] = (0o755, EXECUTION_SENTINEL)
        if invalid_payload:
            del files["bin/rex-tui"]
        with tarfile.open(archive, "w:gz", format=tarfile.GNU_FORMAT) as stream:
            for directory in sorted({str(parent) for name in files for parent in Path(root, name).parents} - {"."}):
                entry = tarfile.TarInfo(directory)
                entry.type, entry.mode = tarfile.DIRTYPE, 0o755
                stream.addfile(entry)
            for name, (mode, data) in files.items():
                entry = tarfile.TarInfo(f"{root}/{name}")
                entry.mode, entry.size = mode, len(data)
                stream.addfile(entry, io.BytesIO(data))
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        if legacy:
            (self.release / "SHA256SUMS").write_text(f"{digest}  {archive.name}\n")
        assets = [{"kind": "tar", "name": archive.name, "sha256": digest, "min_glibc": "2.17"}]
        if arch == ARCH:
            rpm = self.release / f"rex-ox-{VERSION}-1.{arch}.rpm"
            rpm.write_bytes(b"fixture RPM")
            assets.append({"kind": "rpm", "name": rpm.name, "sha256": hashlib.sha256(rpm.read_bytes()).hexdigest(),
                           "min_glibc": "2.17"})
        for asset in assets:
            asset.update(asset_changes or {})
        document = {"schema": 1, "product": "rex-ox", "version": VERSION, "commit": "a" * 40,
                    "arch": arch, "assets": assets}
        document.update(document_changes or {})
        metadata = self.release / f"{root}.manifest-v1.json"
        if not legacy:
            metadata.write_text(json.dumps(document, sort_keys=True) + "\n")
            self.sign(metadata, key, namespace)
        return metadata, archive, files

    def run_installer(self, *args, installer=None):
        self.downloads.unlink(missing_ok=True)
        self.staged.unlink(missing_ok=True)
        result = run_install_command(["/bin/sh", installer or self.installer, *args], cwd=self.root,
                                     env=self.env, timeout=self.installer_timeout)
        self.assertFalse(list(self.root.glob("rex-ox-signed-install.*")))
        self.assertFalse(self.executed.exists())
        return result

    def requests(self):
        return self.downloads.read_text().splitlines() if self.downloads.exists() else []

    def assert_requests(self, *names, latest=False):
        expected = ["latest"] if latest else []
        self.assertEqual(self.requests(), expected + [f"{TAG} {name}" for name in names])

    def tree(self):
        return {path.relative_to(self.home): None if path.is_dir() else (path.read_bytes(), path.stat().st_mode)
                for path in self.home.rglob("*")}

    def reject(self, message, *args, installer=None):
        self.data.mkdir(parents=True, exist_ok=True)
        (self.data / "user-data").write_bytes(b"existing data")
        before = self.tree()
        result = self.run_installer(*args, installer=installer)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertFalse(self.staged.exists())
        self.assertEqual(self.tree(), before)

    def assert_installed(self, files):
        for name, (mode, data) in files.items():
            if name.startswith("bin/"):
                path = self.bin / Path(name).name
            elif name.startswith("share/icons/") or name.endswith(("LICENSE", "THIRD-PARTY-NOTICES.txt")):
                path = self.data / name.removeprefix("share/")
            else:
                continue
            self.assertEqual(path.read_bytes(), data, name)
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), mode, name)
        entry = self.data / "applications" / f"{APP}.desktop"
        self.assertIn(f'Exec="{self.bin}/rex-gui"', entry.read_text().splitlines())

    def test_explicit_x86_install_in_clean_home(self):
        metadata, asset, files = self.fixture()
        result = self.run_installer(TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_requests(metadata.name, metadata.name + ".sig", asset.name)
        self.assertTrue(self.staged.exists())
        self.assert_installed(files)
        receipt = self.bin / ".rex-ox-install-v1.json"
        self.assertEqual(receipt.read_bytes(), (self.data / receipt.name).read_bytes())
        self.assertEqual(stat.S_IMODE(receipt.stat().st_mode), 0o600)
        self.assertEqual(json.loads(receipt.read_text())["archive_sha256"], hashlib.sha256(asset.read_bytes()).hexdigest())
        before = self.tree()
        status = self.run_installer("--status")
        self.assertEqual(status.returncode, 0, status.stderr)
        self.assertIn("Install ownership: managed user tarball. 1.2.3", status.stdout)
        self.assert_requests()
        result = self.run_installer(TAG)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("managed user tarball", result.stderr)
        self.assert_requests()
        self.assertEqual(self.tree(), before)

    def test_installer_verification_ignores_unsafe_tmpdir(self):
        _, _, files = self.fixture()
        shared = self.root / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        unsafe = shared / "temp"
        unsafe.mkdir(mode=0o700)
        self.env["TMPDIR"] = str(unsafe)
        observed = self.root / "verification-paths"
        ssh_keygen = (self.tools / "ssh-keygen").resolve()
        (self.tools / "ssh-keygen").unlink()
        self.stub("ssh-keygen", f'''printf '%s\\n' "$4" "${{10}}" > "{observed}"
exec "{ssh_keygen}" "$@"
''')

        result = self.run_installer(TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_installed(files)
        paths = [Path(line) for line in observed.read_text().splitlines()]
        self.assertEqual([path.name for path in paths], ["allowed-signers-v1", "manifest.sig"])
        for path in paths:
            with self.subTest(snapshot=path.name):
                self.assertEqual(path.parent.parent, Path("/var/tmp"))
                self.assertFalse(path.parent.exists())

    def test_occupied_roots_stop_before_download_or_staging(self):
        for path in (self.bin / "rex-gui", self.data / "applications" / f"{APP}.desktop",
                     self.data / "icons/hicolor/16x16/apps" / f"{APP}.png"):
            with self.subTest(path=path):
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b"existing install")
                self.reject("No matching install receipt", TAG)
                self.assert_requests()
                path.unlink()

    def test_source_installer_cannot_claim_tarball_desktop_files(self):
        self.fixture()
        result = self.run_installer(TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        before = self.tree()
        cargo_root = self.home / "clean cargo root"
        result = subprocess.run(["/bin/sh", SCRIPTS / "install-local.sh"], capture_output=True, text=True,
                                env={**self.env, "CARGO_INSTALL_ROOT": str(cargo_root)})
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn("Missing install receipt", result.stderr)
        self.assertEqual(self.tree(), before)

    def test_failed_install_leaves_no_receipt(self):
        self.fixture()
        (self.tools / "install").unlink()
        self.stub("install", f'''case "$4" in
    */rex-tui) exit 1 ;;
esac
exec {shutil.which("install")} "$@"
''')
        result = self.run_installer(TAG)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertTrue((self.bin / "rex-gui").is_file())
        self.assertFalse((self.bin / ".rex-ox-install-v1.json").exists())
        self.assertFalse((self.data / ".rex-ox-install-v1.json").exists())

    def test_literal_percent_in_launcher_path(self):
        _, _, files = self.fixture()
        bin_dir = self.home / "100% local"
        self.env["REX_OX_BIN"] = str(bin_dir)
        result = self.run_installer(TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((bin_dir / "rex-gui").read_bytes(), files["bin/rex-gui"][1])
        entry = self.data / "applications" / f"{APP}.desktop"
        escaped = str(bin_dir).replace("%", "%%")
        self.assertIn(f'Exec=/usr/bin/env -- "{escaped}/rex-gui"', entry.read_text().splitlines())

    def test_latest_arm_install_resolves_tag_once(self):
        metadata, asset, files = self.fixture("aarch64")
        self.env["REX_TEST_ARCH"] = "aarch64"
        result = self.run_installer()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_requests(metadata.name, metadata.name + ".sig", asset.name, latest=True)
        self.assert_installed(files)

    def test_rotation_accepts_both_then_rejects_retired_signer(self):
        overlap = self.render("overlap.sh", self.signers("overlap", self.old, self.new))
        trusted_new = self.signers("new-only", self.new)
        rotated = self.render("rotated.sh", trusted_new)
        for key in (self.old, self.new):
            with self.subTest(key=key.name):
                self.fixture(key=key)
                self.env["REX_OX_BIN"] = str(self.home / (key.name + " bin"))
                self.env["XDG_DATA_HOME"] = str(self.home / (key.name + " data"))
                result = self.run_installer(TAG, installer=overlap)
                self.assertEqual(result.returncode, 0, result.stderr)
        del self.env["REX_OX_BIN"]
        self.env["XDG_DATA_HOME"] = str(self.data)
        self.env["REX_OX_ALLOWED_SIGNERS"] = str(trusted_new)
        self.reject("signature did not verify", TAG)
        result = self.run_installer(TAG, installer=rotated)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.env["REX_OX_BIN"] = str(self.home / "retired key bin")
        self.env["XDG_DATA_HOME"] = str(self.home / "retired key data")
        metadata, _, _ = self.fixture()
        self.reject("signature did not verify", TAG, installer=rotated)
        self.assert_requests(metadata.name, metadata.name + ".sig")

    def test_wrong_signer_namespace_or_principal_fails_before_archive_download(self):
        other_principal = self.render("other.sh", self.signers("other", self.old, principal="someone-else"))
        for key, namespace, installer in ((self.new, NAMESPACE, self.installer),
                                           (self.old, "different-namespace", self.installer),
                                           (self.old, NAMESPACE, other_principal)):
            with self.subTest(key=key.name, namespace=namespace, installer=installer.name):
                metadata, _, _ = self.fixture(key=key, namespace=namespace)
                self.reject("signature did not verify", TAG, installer=installer)
                self.assert_requests(metadata.name, metadata.name + ".sig")

    def test_signed_but_mismatched_manifest_fails_before_archive_download(self):
        for field, value in (("product", "different-product"), ("version", "1.2.4"), ("arch", "aarch64")):
            with self.subTest(field=field):
                metadata, _, _ = self.fixture(document_changes={field: value})
                self.reject("manifest does not match the requested release", TAG)
                self.assert_requests(metadata.name, metadata.name + ".sig")
        metadata, _, _ = self.fixture(asset_changes={"name": "../unsafe.tar.gz"})
        self.reject("package name or checksum is invalid", TAG)
        self.assert_requests(metadata.name, metadata.name + ".sig")
        metadata, _, _ = self.fixture(asset_changes={"min_glibc": "999.0"})
        self.reject("needs glibc 999.0 or newer", TAG)
        self.assert_requests(metadata.name, metadata.name + ".sig")

    def test_tampered_exact_manifest_and_archive_bytes_are_rejected(self):
        metadata, asset, _ = self.fixture()
        metadata.write_bytes(metadata.read_bytes() + b"\n")
        self.reject("signature did not verify", TAG)
        self.assert_requests(metadata.name, metadata.name + ".sig")
        self.sign(metadata)
        asset.write_bytes(asset.read_bytes() + b"tampered")
        self.reject("asset digest does not match", TAG)
        self.assert_requests(metadata.name, metadata.name + ".sig", asset.name)

    def test_signed_digest_with_invalid_tar_layout_is_rejected_before_extraction(self):
        metadata, asset, _ = self.fixture(invalid_payload=True)
        self.reject("missing", TAG)
        self.assert_requests(metadata.name, metadata.name + ".sig", asset.name)

    def test_missing_signature_tool_and_optional_arm_fail_closed(self):
        metadata, _, _ = self.fixture()
        signature = metadata.with_suffix(".json.sig")
        signature.unlink()
        self.reject("A signed Linux release for this architecture is required", TAG)
        self.assert_requests(metadata.name, signature.name)
        self.sign(metadata)
        (self.tools / "ssh-keygen").unlink()
        self.reject("needs OpenSSH ssh-keygen", TAG)
        self.assert_requests(metadata.name, signature.name)
        self.env["REX_TEST_ARCH"] = "aarch64"
        self.reject("A signed Linux release for this architecture is required", TAG)
        self.assert_requests(f"rex-ox-{VERSION}-linux-aarch64.manifest-v1.json")

    def test_metadata_is_bounded_during_transport(self):
        metadata, _, _ = self.fixture()
        signature = metadata.with_suffix(".json.sig")
        signature.write_bytes(b"x" * 4097)
        self.reject("signature exceeds its size limit", TAG)
        self.assert_requests(metadata.name, signature.name)
        metadata.write_bytes(b"x" * 16385)
        self.reject("manifest exceeds its size limit", TAG)
        self.assert_requests(metadata.name)

    def test_unsigned_historical_release_cannot_execute_candidate(self):
        metadata, _, _ = self.fixture(legacy=True)
        subprocess.run(["/bin/sh", "-s", "--", "--version"], input=EXECUTION_SENTINEL, env=self.env, check=True)
        self.assertTrue(self.executed.exists())
        self.executed.unlink()
        self.reject("A signed Linux release for this architecture is required", TAG)
        self.assert_requests(metadata.name)
        self.reject("A signed Linux release for this architecture is required")
        self.assert_requests(metadata.name, latest=True)

    def test_bad_tag_cannot_request_assets(self):
        self.reject("exact numeric release tag", "v1.2.*")
        self.assert_requests()
        self.env["REX_TEST_TAG"] = TAG + "\nother"
        self.reject("exact numeric release tag")
        self.assert_requests(latest=True)

    def offline_rpm_command(self):
        metadata, _, _ = self.fixture()
        signature = metadata.with_suffix(".json.sig")
        rpm = self.release / f"rex-ox-{VERSION}-1.x86_64.rpm"
        allowed = self.signers("offline", self.old)
        return [sys.executable, "-I", "-B", SCRIPTS / "release_verify.py", VERSION, ARCH, "rpm",
                metadata, signature, rpm, "--allowed-signers", allowed], signature, rpm

    def test_local_rpm_without_transport_or_package_manager(self):
        command, _, rpm = self.offline_rpm_command()
        (self.tools / "curl").unlink()
        result = subprocess.run(command, env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"Verified {rpm.name}", result.stdout)
        rpm.write_bytes(b"changed RPM")
        result = subprocess.run(command, env=self.env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("asset digest does not match", result.stderr)
        self.assert_requests()
        self.assertEqual(self.tree(), {})

    def test_offline_snapshot_override_is_used_and_cleaned(self):
        command, signature, _ = self.offline_rpm_command()
        snapshots = self.root / "signature snapshots"
        snapshots.mkdir(mode=0o700)
        tool = self.tools / "ssh-keygen"
        ssh_keygen = tool.resolve()
        tool.unlink()
        self.stub("ssh-keygen", f'''snapshot=${{10}}
private=${{snapshot%/*}}
[ "${{private%/*}}" = {quote(str(snapshots))} ]
[ -s "$snapshot" ]
exec {quote(str(ssh_keygen))} "$@"
''')
        command.extend(["--snapshot-dir", snapshots])
        result = subprocess.run(command, env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(list(snapshots.iterdir()), [])

        signature.write_bytes(b"not a signature")
        result = subprocess.run(command, env=self.env, capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("signature did not verify", result.stderr)
        self.assertEqual(list(snapshots.iterdir()), [])

    def test_offline_snapshot_override_rejects_unsafe_paths(self):
        command, _, _ = self.offline_rpm_command()
        writable = self.root / "writable"
        writable.mkdir()
        writable.chmod(0o777)
        snapshots = writable / "snapshots"
        snapshots.mkdir(mode=0o700)
        link = self.root / "linked"
        link.symlink_to(writable, target_is_directory=True)
        private = self.root / "private"
        private.mkdir(mode=0o700)
        private_link = self.root / "linked-private"
        private_link.symlink_to(private, target_is_directory=True)
        for directory, message in (
            ("relative", "must be an absolute directory"),
            (writable / "..", "without '..'"),
            (snapshots, f"Unsafe signature snapshot directory: {writable}"),
            (link / snapshots.name, f"Unsafe signature snapshot directory: {link}"),
            (private_link, f"Unsafe signature snapshot directory: {private_link}"),
        ):
            with self.subTest(directory=directory):
                result = subprocess.run([*command, "--snapshot-dir", directory], cwd=self.root,
                                        env=self.env, capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
        self.assertEqual(list(snapshots.iterdir()), [])

    def test_offline_snapshot_override_requires_ssh_mode(self):
        command, _, _ = self.offline_rpm_command()
        result = subprocess.run([*command[:-2], "--sigstore-policy", "policy", "--trusted-root", "root",
                                 "--snapshot-dir", self.root], env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn("--snapshot-dir requires --allowed-signers", result.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
