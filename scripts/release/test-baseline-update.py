#!/usr/bin/env python3
"""Update a published baseline tarball install to the candidate in an offline sandbox."""

from contextlib import ExitStack
from hashlib import file_digest
import importlib.util
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))
import deb_baseline
import release_manifest as manifest
import release_payload as payload
import release_verify as verify


def load_bootstrap():
    spec = importlib.util.spec_from_file_location("rehearsal_bootstrap", HERE / "test-rehearsal-bootstrap.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


bootstrap = load_bootstrap()
require, expect = bootstrap.require, bootstrap.expect
BASELINE = Path("/baseline")
# Each installer runs in its own process, so the baseline and candidate
# installers never share their embedded modules.
CHILD = [sys.executable, "-I", "-B", __file__, "child"]
# The sandbox PATH carries the candidate's pinned verifier. Offline commands
# must not need it, and the baseline installer uses the Cosign it pins.
PATH = os.environ.get("PATH", "")
OFFLINE_PATH = "/usr/bin:/bin"
BASELINE_PATH = f"{BASELINE / deb_baseline.BASELINE_COSIGN.parent}:{OFFLINE_PATH}"
# The sandbox hides the system cryptography package from every process and
# mounts it here. Only the baseline child, whose installer needs it, adds it.
BASELINE_PYTHON = Path("/baseline-python")


def has_cryptography():
    try:
        from cryptography import x509  # noqa: F401
    except ImportError:
        return False
    return True


def baseline_inputs(arch):
    pins = deb_baseline.load_baseline((HERE / "deb-baseline-v2.json").read_bytes())
    tar = pins[manifest.DEB_ARCH[arch]]
    for name, digest in ((tar["tar"], tar["tar_sha256"]), (deb_baseline.INSTALLER, pins["installer_sha256"])):
        with verify.open_regular(BASELINE / name) as stream:
            require(file_digest(stream, "sha256").hexdigest() == digest, f"The local {name} does not match its pin.")
    return pins["tag"], pins["commit"], tar["tar"]


def child(role, mode, rehearsal_tag, version, commit, arch, refuse):
    """Run one installer with its downloads served from the local handoff."""
    if role == "baseline":
        tag, _, tar = baseline_inputs(arch)
        installer_path, source, argv = BASELINE / deb_baseline.INSTALLER, BASELINE, [tag]
        sys.path.insert(0, str(BASELINE_PYTHON))
        require(has_cryptography(), "The baseline installer needs the system Python cryptography package.")
    else:
        tag, tar = f"v{version}", manifest._asset_name("tar", version, arch)
        installer_path, source, argv = bootstrap.INSTALLER, bootstrap.ASSETS, ["--update", tag]
    metadata = manifest.manifest_name(tag[1:], arch)
    requests = [] if refuse else [metadata, metadata + ".sigstore.json", tar]
    raw = installer_path.read_bytes()
    installer = bootstrap.load_installer(raw)
    received = []

    def download(directory, requested_tag, name, limit, description):
        require(requested_tag == tag and len(received) < len(requests) and name == requests[len(received)],
                "The installer requested a file outside the native tarball handoff or before authentication.")
        destination = directory / name
        with verify.open_regular(source / name) as stream, destination.open("xb") as output:
            require(0 < os.fstat(stream.fileno()).st_size <= limit,
                    f"The local {description} exceeds the download limit.")
            shutil.copyfileobj(stream, output, payload.CHUNK_BYTES)
        received.append(name)
        return destination

    with ExitStack() as stack:
        stack.enter_context(patch.object(installer, "download", download))
        if role == "candidate" and mode == "rehearse" and not refuse:
            authenticate, _ = bootstrap.rehearsal_verifier(rehearsal_tag, version, commit)
            stack.enter_context(patch.object(installer.verify, "verify_sigstore_bytes", authenticate))
        installer.main(argv)
    require(received == requests and installer_path.read_bytes() == raw,
            "The update must use the unchanged installers and the exact handoff.")


def run(*args, path=None):
    env = os.environ | ({"PATH": path} if path else {})
    return subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=600, env=env)


def check_clients(directory, version, commit):
    for client in sorted(Path(member).name for member in payload.CLIENTS):
        result = run(directory / client, "--version")
        identity = re.fullmatch(rf"{client} {re.escape(version)} \(([0-9a-f]{{7,40}})\)\n", result.stdout)
        require(result.returncode == 0 and identity is not None and commit.startswith(identity[1]),
                f"{client} must report {version} at {commit[:12]} from {directory}.")


def profile(name):
    root = Path("/var/tmp") / name
    root.mkdir(mode=0o700)
    for key, leaf in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data"),
                      ("XDG_CACHE_HOME", "cache"), ("XDG_STATE_HOME", "state"), ("XDG_RUNTIME_DIR", "runtime"),
                      ("REX_OX_BIN", "bin"), ("TMPDIR", "tmp")):
        if leaf not in ("bin", "data"):
            (root / leaf).mkdir(mode=0o700)
        os.environ[key] = str(root / leaf)
    os.environ["PATH"] = f"{root / 'bin'}:{PATH}"
    os.umask(0o077)
    return root / "bin"


def step(case, text):
    print(f"{case}: {text}", flush=True)


def qualify(mode, rehearsal_tag, version, commit, arch, uid):
    require(os.getuid() == os.geteuid() == uid != 0 and {name for _, name in socket.if_nameindex()} == {"lo"},
            "Use an unprivileged sandbox without external network interfaces.")
    # Every candidate process, including the separate --status, --previous-bin,
    # --rollback and --confirm runs, uses this same system Python.
    probe = subprocess.run(["python3", "-I", "-c", "import cryptography"], stdin=subprocess.DEVNULL,
                           capture_output=True, text=True, timeout=60, env={"PATH": OFFLINE_PATH, "LC_ALL": "C"})
    require(not has_cryptography() and probe.returncode != 0 and "ModuleNotFoundError" in probe.stderr,
            "The candidate must run without cryptography. Hide the system package in the sandbox.")
    old_tag, old_commit, _ = baseline_inputs(arch)
    old, new = old_tag[1:], version
    require(manifest._version_key(new) > manifest._version_key(old), f"The candidate must be newer than {old_tag}.")
    installer = str(bootstrap.INSTALLER)
    common = [mode, rehearsal_tag, version, commit, arch]

    def update(*, refuse=False):
        return run(*CHILD, "candidate", *common, *(["--refuse"] if refuse else []))

    for case in ("rollback", "confirm"):
        bin_dir = profile(f"update-{case}")
        expect(run(*CHILD, "baseline", *common, path=f"{bin_dir}:{BASELINE_PATH}"), f"Installed Rex Ox {old}.")
        check_clients(bin_dir, old, old_commit)
        expect(run("/bin/sh", installer, "--status", path=OFFLINE_PATH), f"Selected release: {old_tag}")
        step(case, f"installed {old_tag} with its own installer; both clients report {old}")
        expect(update(), f"Installed Rex Ox {new}. Rex Ox {old} is kept.")
        check_clients(bin_dir, new, commit)
        status = run("/bin/sh", installer, "--status", path=OFFLINE_PATH)
        for text in (f"Selected release: v{new}", f"Updates must be newer than: v{new}", "Run --confirm to keep it."):
            expect(status, text)
        step(case, f"updated to {new}; both clients report {new}; --status shows it unconfirmed")
        if case == "rollback":
            previous = run("/bin/sh", installer, "--previous-bin", path=OFFLINE_PATH)
            expect(previous, str(bin_dir))
            earlier = Path(previous.stdout.strip())
            require(earlier.is_relative_to(bin_dir / ".rex-ox-releases-v1"), "--previous-bin must name the store.")
            check_clients(earlier, old, old_commit)
            step(case, f"--previous-bin names the kept {old} clients")
            expect(run("/bin/sh", installer, "--rollback", path=OFFLINE_PATH), f"Switched back to Rex Ox {old}")
            check_clients(bin_dir, old, old_commit)
            status = run("/bin/sh", installer, "--status", path=OFFLINE_PATH)
            expect(status, f"Selected release: {old_tag}")
            expect(status, f"Updates must be newer than: v{new}")
            step(case, f"--rollback without the verifier selected {old}; the floor stays at {new}")
            # The floor survives rollback, so the same candidate is refused without a request.
            expect(update(refuse=True), "rolled back or cancelled", succeeds=False)
            check_clients(bin_dir, old, old_commit)
            step(case, f"updating to {new} again was refused before any download")
        else:
            expect(run("/bin/sh", installer, "--confirm", path=OFFLINE_PATH), f"Confirmed Rex Ox {new}")
            check_clients(bin_dir, new, commit)
            status = run("/bin/sh", installer, "--status", path=OFFLINE_PATH)
            expect(status, f"Selected release: v{new}")
            require("--confirm" not in status.stdout, "A confirmed update must not offer --confirm again.")
            step(case, f"--confirm without the verifier kept {new}")
            expect(update(refuse=True), "already installed. Nothing changed.")
            step(case, f"updating to {new} again changed nothing and downloaded nothing")
            # Confirming keeps the earlier release until the next update.
            previous = run("/bin/sh", installer, "--previous-bin", path=OFFLINE_PATH)
            expect(previous, str(bin_dir))
            check_clients(Path(previous.stdout.strip()), old, old_commit)
            expect(run("/bin/sh", installer, "--rollback", path=OFFLINE_PATH), f"Switched back to Rex Ox {old}")
            check_clients(bin_dir, old, old_commit)
            step(case, f"--previous-bin and --rollback still reach the kept {old} clients after --confirm")
    print(f"PASS: {arch} updated the published {old_tag} tarball install to {new}, rolled back offline, refused the "
          "rolled-back version, and confirmed a second update that can still roll back.")


def main(args):
    if args[:1] == ["child"]:
        role, *rest = args[1:]
        refuse = rest[-1:] == ["--refuse"]
        rest = rest[:-1] if refuse else rest
        require(role in ("baseline", "candidate") and len(rest) == 5, "Expected ROLE MODE TAG VERSION COMMIT ARCH.")
        child(role, *rest, refuse)
        return
    require(len(args) == 6 and args[0] in ("release", "rehearse") and args[4] in ("x86_64", "aarch64"),
            "Expected MODE TAG VERSION COMMIT ARCH UID.")
    mode, rehearsal_tag, version, commit, arch, uid = args
    qualify(mode, rehearsal_tag, version, commit, arch, int(uid))


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"Baseline update: {error}")
