#!/usr/bin/env python3
"""Bind bootstrap and native recipient qualification to the verified workflow attempt."""

from datetime import date, datetime, timezone
import hashlib
import importlib.util
from io import BytesIO
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
from zipfile import BadZipFile, ZipFile, ZIP_STORED

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
from release_inputs import DIGEST, POSITIVE, api_get, fields

BOOTSTRAP_FILES = {"sigstore-policy-v1.json": 16 * 1024, "rex-ox-install.sh": 4 * 1024 * 1024}
RECIPIENTS = {"x86_64": "X86", "aarch64": "ARM"}


def load(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


inventory = load("assemble-draft")
from release_verify import COSIGN_SHA256, COSIGN_VERSION, _read_bounded


def proof_binding(env):
    source = inventory.source(env)
    fields(env, ("GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT"), POSITIVE)
    fields(env, ("REVIEW_SHA",), DIGEST)
    if env["PROOF_ATTEMPT"] != env["GITHUB_RUN_ATTEMPT"]:
        raise ValueError("The verified inventory must be from this run attempt.")
    expiry = env["BOOTSTRAP_EXPIRY"]
    if not re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", expiry):
        raise ValueError("Supply the explicitly approved bootstrap expiry as YYYY-MM-DD (UTC).")
    if not datetime.now(timezone.utc).date() < date.fromisoformat(expiry) <= inventory.proofs.ROOT_REVIEW_EXPIRES:
        raise ValueError("Bootstrap expiry must be in the future and cannot outlast the signing trust review.")
    return source


def bootstrap_binding(env):
    mode, tag, version, commit = proof_binding(env)
    fields(env, ("POLICY_SHA", "INSTALLER_SHA"), DIGEST)
    if env["BOOTSTRAP_ATTEMPT"] != env["GITHUB_RUN_ATTEMPT"] or env["BOOTSTRAP_REVIEW_SHA"] != env["REVIEW_SHA"]:
        raise ValueError("Bootstrap must use the same attempt and reviewed inventory.")
    identifier, digest = env["BOOTSTRAP_ID"], env["BOOTSTRAP_DIGEST"]
    if mode == "release":
        fields(env, ("BOOTSTRAP_ID",), POSITIVE)
        fields(env, ("BOOTSTRAP_DIGEST",), DIGEST)
    elif identifier or digest:
        raise ValueError("A rehearsal must not emit a production bootstrap artifact.")
    return [mode, tag, version, commit, env["GITHUB_RUN_ID"], env["GITHUB_RUN_ATTEMPT"], env["REVIEW_SHA"],
            env["BOOTSTRAP_EXPIRY"], identifier, digest, env["POLICY_SHA"], env["INSTALLER_SHA"]]


def qualification_digest(binding, arch):
    return hashlib.sha256(json.dumps(["native-recipient-v1", binding, arch]).encode("ascii")).hexdigest()


def recheck(scratch, env):
    proof_binding(env)
    inventory.admit(env, writing=False)
    plan = inventory.assemble(scratch, env)
    inventory.check_source(env, scratch)
    environment = inventory.check_run(env, writing=False)
    inventory.check_ci(env)
    if inventory.review_digest(plan, env, environment) != env["REVIEW_SHA"]:
        raise ValueError("The signed inventory no longer matches the reviewed inputs. Dispatch again.")
    return plan


def render(output, mode, tag, version, commit, expires):
    output.mkdir(mode=0o700)
    if mode == "release":
        subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "render-bootstrap.py", "--tag", tag, "--commit", commit,
                        "--expires", expires, "--output-dir", output], check=True)
    else:
        # The version policy is only a local negative control. There is no approved production tag in a rehearsal.
        renderer = load("render-bootstrap")
        renderer.render_from_commit(renderer.SOURCE, f"v{version}", commit, expires, output)
    if {path.name for path in output.iterdir()} != BOOTSTRAP_FILES.keys():
        raise ValueError("The renderer must emit only the policy and installer.")
    subprocess.run(["/bin/sh", "-n", output / "rex-ox-install.sh"], check=True)
    return tuple(_read_bounded(output / name, limit, "bootstrap file")
                 for name, limit in BOOTSTRAP_FILES.items())


def record(env, filename, text):
    with open(env[filename], "a", encoding="utf-8") as stream:
        print(text, file=stream)


def bootstrap(scratch, env):
    recheck(scratch, env)
    mode, tag, version, commit = inventory.source(env)
    expiry = env["BOOTSTRAP_EXPIRY"]
    first, second = (render(scratch / directory, mode, tag, version, commit, expiry)
                     for directory in ("bootstrap", "repeat-bootstrap"))
    if first != second:
        raise ValueError("The bootstrap policy and installer did not render reproducibly.")
    policy_sha, installer_sha = (hashlib.sha256(data).hexdigest() for data in first)
    subject = "Release bootstrap" if mode == "release" else "Production rejection control (rehearsal only)"
    record(env, "GITHUB_STEP_SUMMARY", f"## {subject}\n\n"
           f"Source: `{tag}` at `{commit}`. Run {env['GITHUB_RUN_ID']}, attempt {env['GITHUB_RUN_ATTEMPT']}. "
           f"Inventory review SHA-256: `{env['REVIEW_SHA']}`.\n\n"
           f"First invalid UTC date: `{expiry}`. Both outputs matched on a second render.\n\n"
           f"- `sigstore-policy-v1.json` SHA-256: `{policy_sha}`\n"
           f"- `rex-ox-install.sh` SHA-256: `{installer_sha}`\n"
           f"- Reviewed Sigstore root SHA-256: `{inventory.proofs.ROOT_SHA256}`\n")
    record(env, "GITHUB_OUTPUT", f"attempt={env['GITHUB_RUN_ATTEMPT']}\nreview-sha={env['REVIEW_SHA']}\n"
           f"policy-sha={policy_sha}\ninstaller-sha={installer_sha}")


def check_bootstrap_artifact(env):
    fields(env, ("BOOTSTRAP_ID", "GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT"), POSITIVE)
    fields(env, ("BOOTSTRAP_DIGEST",), DIGEST)
    if env["MODE"] != "release" or env["BOOTSTRAP_ATTEMPT"] != env["GITHUB_RUN_ATTEMPT"]:
        raise ValueError("Only a release bootstrap artifact from this attempt can be downloaded.")
    identifier = int(env["BOOTSTRAP_ID"])
    name = f"linux-bootstrap-{env['SOURCE_SHA']}-attempt-{env['GITHUB_RUN_ATTEMPT']}"
    data = api_get(env, f"actions/artifacts/{identifier}")
    run = data.get("workflow_run") if isinstance(data, dict) else None
    if not (isinstance(data, dict) and data.get("id") == identifier and data.get("name") == name
            and data.get("expired") is False and data.get("digest") == f"sha256:{env['BOOTSTRAP_DIGEST']}"
            and isinstance(run, dict) and run.get("id") == int(env["GITHUB_RUN_ID"])
            and run.get("head_sha") == env["SOURCE_SHA"]):
        raise ValueError("The bootstrap artifact differs from the approved run, attempt or digest.")


def restore_bootstrap(scratch, env):
    download = scratch / "downloads" / "bootstrap"
    files = list(download.iterdir())
    if len(files) != 1:
        raise ValueError("Expected exactly one bootstrap artifact archive.")
    raw = _read_bounded(files[0], sum(BOOTSTRAP_FILES.values()) + 64 * 1024, "bootstrap archive")
    if hashlib.sha256(raw).hexdigest() != env["BOOTSTRAP_DIGEST"]:
        raise ValueError("The downloaded bootstrap archive differs from its approved digest.")
    output = scratch / "bootstrap"
    output.mkdir(mode=0o700)
    with ZipFile(BytesIO(raw)) as archive:
        members = archive.infolist()
        if len(members) != len(BOOTSTRAP_FILES) or {entry.filename for entry in members} != BOOTSTRAP_FILES.keys():
            raise ValueError("The bootstrap archive must contain only the policy and installer.")
        for entry in members:
            if (entry.orig_filename != entry.filename or not stat.S_ISREG(entry.external_attr >> 16)
                    or entry.compress_type != ZIP_STORED or entry.compress_size != entry.file_size or entry.flag_bits & 1
                    or not 0 < entry.file_size <= BOOTSTRAP_FILES[entry.filename]):
                raise ValueError("The bootstrap archive must contain bounded, uncompressed regular files.")
        result = tuple(archive.read(name) for name in BOOTSTRAP_FILES)
    for name, content in zip(BOOTSTRAP_FILES, result, strict=True):
        with (output / name).open("xb") as stream:
            stream.write(content)
    return result


def sandbox(scratch, arch, version, plan):
    asset_dir, x86_only, writable = (scratch / name for name in ("assets", "x86-only", "recipient"))
    for path in (asset_dir, x86_only, writable):
        path.mkdir(mode=0o700)
    x86_manifest = inventory.proofs.documents(version)["x86"][0]
    for asset in plan.assets:
        os.link(asset.path, asset_dir / asset.name)
        if asset.name in (x86_manifest, inventory.proofs.proof_name(x86_manifest)) or asset.name.endswith("-x86_64.tar.gz"):
            os.link(asset.path, x86_only / asset.name)
    # The hosted fallback gives Bubblewrap privileges for setup only. The probe
    # and the test itself both require the original, unprivileged runner UID.
    bwrap = ["/usr/bin/bwrap"]
    probe = ["--unshare-net", "--ro-bind", "/", "/", "--clearenv", "--", "/usr/bin/id", "-u"]
    bare = {"PATH": "/usr/bin:/bin", "LC_ALL": "C"}
    uid, gid = os.getuid(), os.getgid()

    def works(command):
        result = subprocess.run([*command, *probe], env=bare, capture_output=True, text=True, timeout=15)
        return result.returncode == 0 and result.stdout.strip() == str(uid)

    if uid == 0 or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        raise ValueError("Use an unprivileged native GitHub-hosted runner.")
    if not works(bwrap):
        bwrap = ["/usr/bin/sudo", "-n", "/usr/bin/setpriv", "--ruid", str(uid), "--euid", "0", "--regid", str(gid),
                 "--clear-groups", "--", *bwrap]
        if not works(bwrap):
            raise ValueError("Bubblewrap could not establish network isolation as the runner user.")
    subprocess.run([
        *bwrap, "--unshare-net", "--unshare-pid", "--new-session", "--die-with-parent", "--tmpfs", "/",
        "--ro-bind", "/usr", "/usr", "--ro-bind", "/etc", "/etc", "--ro-bind", "/var/lib/dpkg", "/var/lib/dpkg",
        "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
        "--dev", "/dev", "--proc", "/proc", "--dir", "/tmp",
        "--ro-bind", SCRIPTS.parent, "/scripts", "--ro-bind", scratch / "cosign", "/tools/cosign",
        "--ro-bind", scratch / "bootstrap", "/bootstrap", "--ro-bind", scratch / "manifests", "/manifests",
        "--ro-bind", scratch / "proofs", "/proofs", "--ro-bind", asset_dir, "/assets",
        "--ro-bind", x86_only, "/x86-only", "--bind", writable, "/var/tmp",
        "--clearenv", "--setenv", "PATH", "/tools:/usr/bin:/bin", "--setenv", "LC_ALL", "C",
        "--chdir", "/var/tmp", "--", "/usr/bin/python3", "-I", "-B", "/scripts/release/test-rehearsal-bootstrap.py",
        plan.mode, plan.tag, version, plan.commit, arch, str(uid),
    ], check=True, env=bare, stdin=subprocess.DEVNULL, timeout=600)


def qualify(scratch, env):
    binding = bootstrap_binding(env)
    mode, tag, version, commit = binding[:4]
    arch = env["GITHUB_JOB"].removeprefix("recipient-")
    if arch not in RECIPIENTS or os.uname().machine != arch:
        raise ValueError("Qualification must run on the matching native architecture.")
    plan = recheck(scratch, env)
    files = (restore_bootstrap(scratch, env) if mode == "release"
             else render(scratch / "bootstrap", mode, tag, version, commit, env["BOOTSTRAP_EXPIRY"]))
    if [hashlib.sha256(data).hexdigest() for data in files] != [env["POLICY_SHA"], env["INSTALLER_SHA"]]:
        raise ValueError("The policy or installer differs from the reviewed bootstrap bytes.")
    sandbox(scratch, arch, version, plan)
    result = qualification_digest(binding, arch)
    glibc = os.confstr("CS_GNU_LIBC_VERSION")
    record(env, "GITHUB_STEP_SUMMARY", f"## Native recipient: {arch}\n\n"
           f"Ubuntu 24.04, `{glibc}`, Cosign `{COSIGN_VERSION}` "
           f"SHA-256 `{COSIGN_SHA256[arch]}`, Sigstore root SHA-256 `{inventory.proofs.ROOT_SHA256}`.\n\n"
           f"Verified local signed packages and installed both native tarball clients without network access. "
           f"{'The production installer rejected the rehearsal proof. ' if mode == 'rehearse' else ''}"
           f"Source: `{tag}` at `{commit}`. Run {env['GITHUB_RUN_ID']}, attempt {env['GITHUB_RUN_ATTEMPT']}. "
           f"Qualification SHA-256: `{result}`.\n")
    record(env, "GITHUB_OUTPUT", f"attempt={env['GITHUB_RUN_ATTEMPT']}\nqualification-sha={result}")


def confirm(env):
    binding = bootstrap_binding(env)
    for arch, prefix in RECIPIENTS.items():
        if (env[f"{prefix}_RECIPIENT_RESULT"] != "success" or env[f"{prefix}_RECIPIENT_ATTEMPT"] != env["GITHUB_RUN_ATTEMPT"]
                or env[f"{prefix}_QUALIFICATION_SHA"] != qualification_digest(binding, arch)):
            raise ValueError(f"A matching {arch} recipient result is required from this attempt.")
    if env["MODE"] == "rehearse":
        record(env, "GITHUB_STEP_SUMMARY", "## Signed installer rehearsal passed\n\n"
               "Both native recipients authenticated the signed rehearsal bytes without networking, installed the native "
               "tarball from the local handoff, and confirmed the production installer rejects rehearsal proofs. "
               "No production bootstrap, release or draft was published.\n")


def main():
    os.umask(0o077)
    env = os.environ.copy()
    command, *paths = sys.argv[1:]
    if command in ("confirm", "check-bootstrap-artifact") and not paths:
        {"confirm": confirm, "check-bootstrap-artifact": check_bootstrap_artifact}[command](env)
        return
    if command not in ("bootstrap", "qualify") or len(paths) != 1:
        raise ValueError("Use bootstrap SCRATCH, qualify SCRATCH, check-bootstrap-artifact, or confirm.")
    scratch = Path(paths[0])
    if (scratch.parent != Path(env["RUNNER_TEMP"]).resolve(strict=True)
            or not re.fullmatch(r"release-draft\.[a-z0-9_]{8}", scratch.name)):
        raise ValueError("Use the private directory created by the release handoff preflight.")
    info = scratch.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o700:
        raise ValueError("Use the private directory created by the release handoff preflight.")
    {"bootstrap": bootstrap, "qualify": qualify}[command](scratch, env)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, IndexError):
        sys.exit("Recipient gates: Required workflow inputs are missing.")
    except (OSError, ValueError, subprocess.SubprocessError, BadZipFile) as error:
        sys.exit(f"Recipient gates: {error}")
