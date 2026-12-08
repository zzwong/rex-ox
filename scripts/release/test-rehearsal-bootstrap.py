#!/usr/bin/env python3
"""Qualify a native installer with approved handoff bytes in an offline QA sandbox."""

import argparse
from hashlib import file_digest
import importlib.util
import os
from pathlib import Path
import platform
import re
import shutil
import socket
import subprocess
import sys
import tarfile
from types import ModuleType
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import release_manifest as manifest
import release_payload as payload
import release_verify as verify


INSTALLER = Path("/bootstrap/rex-ox-install.sh")
ASSETS = Path("/assets")
MANIFESTS, PROOFS = Path("/manifests"), Path("/proofs")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def rehearsal_verifier(tag, expected_version, commit):
    spec = importlib.util.spec_from_file_location("proof_check", Path(__file__).with_name("check-proofs.py"))
    checker = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(checker)
    documents = checker.documents(expected_version)
    manifests = {key: verify._read_bounded(MANIFESTS / name, manifest.MAX_BYTES, "manifest")
                 for key, (name, _) in documents.items()}
    # Bind the adapter to the bytes Cosign authenticated for the rehearsal ref.
    expected = {f"{key.upper()}_MANIFEST_SHA": checker.digest(data) for key, data in manifests.items()}
    verified = checker.verify_set("rehearse", tag, expected_version, commit, MANIFESTS, PROOFS, expected=expected)
    snapshots = {name: (manifests[key], *verified[key][1:]) for key, (name, _) in documents.items()}
    root = checker.trusted_root()

    def authenticate(data, bundle, policy, trusted_root, cosign, *, version, arch, kind):
        require(version == expected_version and root == trusted_root,
                "The rehearsal authority does not match the installer inputs.")
        name = manifest.deb_manifest_name(version) if kind == "deb" else manifest.manifest_name(version, arch)
        expected_data, expected_bundle, parsed = snapshots[name]
        require((data, bundle) == (expected_data, expected_bundle), "The input differs from the authenticated rehearsal bytes.")
        require(parsed["commit"] == commit, "The authenticated manifest has the wrong rehearsal source commit.")
        return parsed

    return authenticate, snapshots


def reject_rehearsal_proof(installer, tag, rehearsal_tag, commit, data, proof):
    repo = "zzwong/rex-ox"
    workflow = f"https://github.com/{repo}/.github/workflows/release-linux.yml"
    ref = f"refs/tags/{tag}"
    identity = f"{workflow}@{ref}"
    rehearsal_identity = f"{workflow}@refs/tags/{rehearsal_tag}"
    real_run = subprocess.run
    runs = []

    def record_cosign(command, **kwargs):
        argv = command[1:]
        require(len(argv) >= 12, "Expected a production Cosign verify-blob command.")
        root, bundle, metadata = argv[3], argv[5], argv[-1]
        options = ["verify-blob", "--new-bundle-format=true", "--trusted-root", root, "--bundle", bundle,
                   "--certificate-oidc-issuer", "https://token.actions.githubusercontent.com",
                   "--certificate-identity", identity]
        github_claims = ["--certificate-github-workflow-repository", repo, "--certificate-github-workflow-ref", ref]
        require(argv in ([*options, "--", metadata], [*options, *github_claims, "--", metadata]),
                "Cosign must verify the exact production identity without bypass flags.")
        require((Path(metadata).read_bytes(), Path(bundle).read_bytes(), Path(root).read_bytes())
                == (data, proof, installer.ROOT), "Cosign must check the same rehearsal snapshots against the pinned root.")
        result = real_run(command, **kwargs)
        runs.append(result)
        return result

    # The extraction stub cannot make Cosign reject the proof. Record the
    # unmodified subprocess result to distinguish ref mismatch from early exits.
    with (patch.object(installer.verify, "production_commit", return_value=commit) as extract,
          patch.object(installer.verify.subprocess, "run", record_cosign)):
        try:
            installer.main(["--verify-only", tag, str(ASSETS), "tar"])
        except ValueError as error:
            if str(error) != installer.verify.BUNDLE_ERROR:
                raise
        else:
            raise ValueError("The production installer accepted a rehearsal proof.")
    mismatch = f'expected SAN value "{identity}", got "{rehearsal_identity}"'.encode("ascii")
    require(len(runs) == 1 and runs[0].returncode != 0 and mismatch in runs[0].stderr and not extract.called,
            "Cosign must reject the rehearsal ref before the installer extracts the source commit.")


def load_installer(raw):
    marker, end = b"\n# REX_OX_INSTALL_CODE\n", b"\nREX_OX_INSTALL_PYTHON\n"
    require(raw.count(marker) == raw.count(end) == 1 and raw.endswith(end), "Expected the published installer code markers.")
    require(b"rehearsal-linux-" not in raw and b"test-rehearsal-bootstrap" not in raw,
            "The production installer must not contain the rehearsal identity or transport.")
    code = raw.split(marker, 1)[1].removesuffix(end)
    module = ModuleType("_rex_ox_recipient_qa")
    exec(compile(code, "<reviewed production installer>", "exec"), module.__dict__)
    require(callable(module.main) and callable(module.download), "Expected the reviewed installer entrypoint and download function.")
    return module


def run(*args):
    return subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=90)


def expect(result, text, *, succeeds=True):
    output = result.stdout if succeeds else result.stderr
    if (result.returncode == 0) != succeeds or text not in output:
        diagnostic = re.sub(r"[^\x20-\x7e]", " ", (result.stderr or result.stdout)[:1024])
        raise ValueError(f"Expected {text!r} (status {result.returncode}): {diagnostic}")


def qualify(args):
    require(os.getuid() == os.geteuid() == args.uid != 0 and {name for _, name in socket.if_nameindex()} == {"lo"},
            "Use an unprivileged sandbox without external network interfaces.")
    os_release = platform.freedesktop_os_release()
    require(platform.system() == "Linux" and platform.machine() == args.arch and os_release.get("ID") == "ubuntu"
            and os_release.get("VERSION_ID") == "24.04", "Use the matching native Ubuntu 24.04 recipient.")
    profile = Path("/var/tmp/profile")
    profile.mkdir(mode=0o700)
    for key, name in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
                      ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state"), ("XDG_RUNTIME_DIR", "runtime"),
                      ("REX_OX_BIN", "bin"), ("TMPDIR", "tmp")):
        path = profile / name
        if name not in ("bin", "data"):
            path.mkdir(mode=0o700)
        os.environ[key] = str(path)
    os.environ["PATH"] = f"{profile / 'bin'}:{os.environ['PATH']}"
    os.umask(0o077)

    kinds = ("tar", "rpm", "deb") if args.arch == "x86_64" else ("tar",)
    packages = {kind: manifest._deb_asset_name(args.version) if kind == "deb" else
                manifest._asset_name(kind, args.version, args.arch) for kind in kinds}
    tag = f"v{args.version}"
    rehearsal = args.mode == "rehearse"
    if rehearsal:
        expect(run("/bin/sh", INSTALLER, "--verify-only", args.tag, ASSETS, "tar"), "Choose an exact release tag",
               succeeds=False)
    for kind, name in packages.items():
        expect(run("/bin/sh", INSTALLER, "--verify-only", tag, ASSETS, kind),
               verify.BUNDLE_ERROR if rehearsal else f"Verified {name}", succeeds=not rehearsal)
    if args.arch == "aarch64":
        missing = manifest.manifest_name(args.version, args.arch)
        expect(run("/bin/sh", INSTALLER, "--verify-only", tag, "/x86-only", "tar"), missing, succeeds=False)

    tar = packages["tar"]
    metadata = manifest.manifest_name(args.version, args.arch)
    if rehearsal:
        authenticate, snapshots = rehearsal_verifier(args.tag, args.version, args.commit)
    raw = INSTALLER.read_bytes()
    installer = load_installer(raw)
    if rehearsal:
        data, proof, _ = snapshots[metadata]
        reject_rehearsal_proof(installer, tag, args.tag, args.commit, data, proof)
    require(not any((profile / name).exists() for name in ("bin", "data")),
            "Offline verification must not create install roots.")

    requests = [metadata, metadata + ".sigstore.json", tar]
    received = []

    def download(directory, requested_tag, name, limit, description):
        require(requested_tag == tag and len(received) < len(requests) and name == requests[len(received)],
                "The installer requested a file outside the native tarball handoff or before authentication.")
        source, destination = ASSETS / name, directory / name
        with verify.open_regular(source) as stream, destination.open("xb") as output:
            require(0 < os.fstat(stream.fileno()).st_size <= limit, f"The local {description} exceeds the download limit.")
            shutil.copyfileobj(stream, output, payload.CHUNK_BYTES)
        received.append(name)
        return destination

    with patch.object(installer, "download", download):
        if rehearsal:
            with (patch.object(installer.verify, "production_commit", return_value=args.commit),
                  patch.object(installer.verify, "verify_sigstore_bytes", authenticate)):
                for kind in kinds:
                    installer.main(["--verify-only", tag, str(ASSETS), kind])
                installer.main([tag])
        else:
            installer.main([tag])
    require(received == requests and INSTALLER.read_bytes() == raw, "Qualification must use the unchanged installer and exact handoff.")

    expect(run("/bin/sh", INSTALLER, "--status"), f"Selected release: {tag}")
    archive = ASSETS / tar
    with archive.open("rb") as stream:
        archive_sha = file_digest(stream, "sha256").hexdigest()
    admitted = installer.generations.Install(profile / "bin", profile / "data")
    with admitted.open():
        record, _ = installer.enrollment.validate_initial(admitted, installer.RECOVERY_PINS, authorize=installer.authorize)
        require(record["initial"]["tarball_sha256"] == archive_sha and record["initial"]["commit"] == args.commit,
                "The installed enrollment does not match the authenticated archive and full source commit.")
    for client in sorted(payload.CLIENTS):
        path = profile / client
        require(path.is_symlink(), "The installed public client entrypoint must select the sealed generation.")
        with path.open("rb") as stream:
            payload._check_content(stream, client, os.fstat(stream.fileno()).st_size, args.arch)
        result = run(path, "--version")
        identity = re.fullmatch(rf"{path.name} {re.escape(args.version)} \(([0-9a-f]{{7,40}})\)\n", result.stdout)
        require(result.returncode == 0 and identity is not None and args.commit.startswith(identity[1]),
                "The installed public client must report the expected version and source commit.")
    desktop = profile / "data" / payload.DESKTOP.removeprefix("share/")
    require(desktop.is_symlink() and str(profile / "bin/rex-gui") in desktop.read_text(encoding="utf-8"),
            "The desktop entry must launch the approved public client.")
    with tarfile.open(archive, "r:gz") as packaged:
        for member in (payload.NOTICES, "share/licenses/rex-ox/LICENSE", *payload.ICONS):
            installed = profile / "data" / member.removeprefix("share/")
            with packaged.extractfile(f"{tar.removesuffix('.tar.gz')}/{member}") as source, installed.open("rb") as target:
                require(installed.is_symlink() and file_digest(source, "sha256").digest() == file_digest(target, "sha256").digest(),
                        "The installed notices, license and icons must match the signed archive.")
    print(f"PASS: {args.arch} authenticated local packages, installed the native tarball, and checked offline status.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("release", "rehearse"))
    parser.add_argument("tag")
    parser.add_argument("version")
    parser.add_argument("commit")
    parser.add_argument("arch", choices=("x86_64", "aarch64"))
    parser.add_argument("uid", type=int)
    try:
        qualify(parser.parse_args())
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"Native recipient: {error}")
