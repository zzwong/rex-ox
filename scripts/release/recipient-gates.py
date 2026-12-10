#!/usr/bin/env python3
"""Bind native recipient qualification to the verified workflow attempt."""

from datetime import date, datetime, timedelta, timezone
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
from release_inputs import DIGEST, POSITIVE, fields

INSTALLER = SCRIPTS.parent / "install-release.sh"
RECIPIENTS = {"x86_64": "X86", "aarch64": "ARM"}


def load(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


inventory = load("assemble-draft")
import deb_baseline
from release_verify import COSIGN_SHA256, COSIGN_VERSION, PRODUCTION_EXPIRES, _read_bounded


def require_recipient_margin(mode):
    if mode != "release":
        return
    expires = date.fromisoformat(PRODUCTION_EXPIRES)
    if expires - datetime.now(timezone.utc).date() < timedelta(days=90):
        raise ValueError(f"Installer trust expires on {PRODUCTION_EXPIRES} UTC. Releases require at least 90 days "
                         "of installer trust. Review and renew the trust pins before releasing.")


def recipient_binding(env):
    source = inventory.source(env)
    fields(env, ("GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT"), POSITIVE)
    fields(env, ("REVIEW_SHA",), DIGEST)
    if env["PROOF_ATTEMPT"] != env["GITHUB_RUN_ATTEMPT"]:
        raise ValueError("The verified inventory must be from this run attempt.")
    installer = _read_bounded(INSTALLER, 4 * 1024 * 1024, "installer")
    return [*source, env["GITHUB_RUN_ID"], env["GITHUB_RUN_ATTEMPT"], env["REVIEW_SHA"],
            hashlib.sha256(installer).hexdigest()]


def qualification_digest(binding, arch):
    return hashlib.sha256(json.dumps(["native-recipient-v1", binding, arch]).encode("ascii")).hexdigest()


def recheck(scratch, env):
    inventory.admit(env, writing=False)
    plan = inventory.assemble(scratch, env)
    inventory.check_source(env, scratch)
    environment = inventory.check_run(env, writing=False)
    inventory.check_ci(env)
    if inventory.review_digest(plan, env, environment) != env["REVIEW_SHA"]:
        raise ValueError("The signed inventory no longer matches the reviewed inputs. Dispatch again.")
    return plan


def record(env, filename, text):
    with open(env[filename], "a", encoding="utf-8") as stream:
        print(text, file=stream)


# Mounted over the system package so that every candidate process, including
# a bare `import cryptography`, behaves as if the package were not installed.
HIDDEN_CRYPTOGRAPHY = ('raise ModuleNotFoundError("The recipient sandbox hides cryptography from the candidate.", '
                       'name="cryptography")\n')
BASELINE_PYTHON = "/baseline-python"


def cryptography_package():
    """Find the system cryptography package that the baseline installer needs."""
    result = subprocess.run(["/usr/bin/python3", "-I", "-c", "import cryptography, os, sys; "
                             "sys.stdout.write(os.path.dirname(cryptography.__file__))"],
                            env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"}, capture_output=True, text=True, timeout=30)
    package = Path(result.stdout)
    if (result.returncode or not package.is_absolute() or not package.is_relative_to("/usr")
            or package.is_symlink() or not package.is_dir()):
        raise ValueError("Install the system Python cryptography package that the baseline installer needs.")
    return package


def sandbox(scratch, arch, version, plan):
    asset_dir, x86_only, writable = (scratch / name for name in ("assets", "x86-only", "recipient"))
    baseline = scratch / "baseline"
    if baseline.is_symlink() or not baseline.is_dir():
        raise ValueError("Fetch the published baseline tarball and its installer before qualifying.")
    cryptography = cryptography_package()
    hidden = scratch / "hidden-cryptography"
    for path in (asset_dir, x86_only, writable, hidden):
        path.mkdir(mode=0o700)
    (hidden / "__init__.py").write_text(HIDDEN_CRYPTOGRAPHY, encoding="utf-8")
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
    isolated = [
        *bwrap, "--unshare-net", "--unshare-pid", "--new-session", "--die-with-parent", "--tmpfs", "/",
        "--ro-bind", "/usr", "/usr", "--ro-bind", "/etc", "/etc", "--ro-bind", "/var/lib/dpkg", "/var/lib/dpkg",
        "--symlink", "usr/bin", "/bin", "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
        "--dev", "/dev", "--proc", "/proc", "--dir", "/tmp",
        "--ro-bind", SCRIPTS.parent, "/scripts", "--ro-bind", scratch / "cosign", "/tools/cosign",
        "--ro-bind", INSTALLER, "/release/install-release.sh", "--ro-bind", scratch / "manifests", "/manifests",
        "--ro-bind", scratch / "proofs", "/proofs", "--ro-bind", asset_dir, "/assets",
        "--ro-bind", x86_only, "/x86-only", "--ro-bind", baseline, "/baseline",
        "--bind", writable, "/var/tmp", "--ro-bind", hidden, cryptography,
    ]
    command = ["--clearenv", "--setenv", "PATH", "/tools:/usr/bin:/bin", "--setenv", "LC_ALL", "C",
               "--chdir", "/var/tmp", "--", "/usr/bin/python3", "-I", "-B"]
    # Install the candidate, then update the published baseline to it. Each
    # run uses its own install roots under the same private /var/tmp. Only the
    # baseline installer may use cryptography: the update script adds the real
    # package from its own directory to the baseline child's path.
    for script, extra, timeout in (("test-rehearsal-bootstrap.py", [], 600),
                                   ("test-baseline-update.py",
                                    ["--ro-bind", cryptography, f"{BASELINE_PYTHON}/cryptography"], 900)):
        subprocess.run([*isolated, *extra, *command, f"/scripts/release/{script}", plan.mode, plan.tag, version,
                        plan.commit, arch, str(uid)], check=True, env=bare, stdin=subprocess.DEVNULL, timeout=timeout)


def qualify(scratch, env):
    binding = recipient_binding(env)
    mode, tag, version, commit = binding[:4]
    require_recipient_margin(mode)
    arch = env["GITHUB_JOB"].removeprefix("recipient-")
    if arch not in RECIPIENTS or os.uname().machine != arch:
        raise ValueError("Qualification must run on the matching native architecture.")
    plan = recheck(scratch, env)
    sandbox(scratch, arch, version, plan)
    baseline_tag = deb_baseline.load_pins(deb_baseline.DEB_ARCH[arch])["tag"]
    result = qualification_digest(binding, arch)
    glibc = os.confstr("CS_GNU_LIBC_VERSION")
    record(env, "GITHUB_STEP_SUMMARY", f"## Native recipient: {arch}\n\n"
           f"Ubuntu 24.04, `{glibc}`, Cosign `{COSIGN_VERSION}` "
           f"SHA-256 `{COSIGN_SHA256[arch]}`, Sigstore root SHA-256 `{inventory.proofs.ROOT_SHA256}`.\n\n"
           f"Verified local signed packages and installed both native tarball clients without network access. "
           f"Installed the published `{baseline_tag}` tarball with its own installer, updated it to this candidate, "
           "rolled back offline, refused the rolled-back version, and confirmed a second update. "
           f"{'The production installer rejected the rehearsal proof. ' if mode == 'rehearse' else ''}"
           f"Source: `{tag}` at `{commit}`. Run {env['GITHUB_RUN_ID']}, attempt {env['GITHUB_RUN_ATTEMPT']}. "
           f"Qualification SHA-256: `{result}`.\n")
    record(env, "GITHUB_OUTPUT", f"attempt={env['GITHUB_RUN_ATTEMPT']}\nqualification-sha={result}")


def confirm(env):
    binding = recipient_binding(env)
    require_recipient_margin(binding[0])
    for arch, prefix in RECIPIENTS.items():
        if (env[f"{prefix}_RECIPIENT_RESULT"] != "success" or env[f"{prefix}_RECIPIENT_ATTEMPT"] != env["GITHUB_RUN_ATTEMPT"]
                or env[f"{prefix}_QUALIFICATION_SHA"] != qualification_digest(binding, arch)):
            raise ValueError(f"A matching {arch} recipient result is required from this attempt.")
    if env["MODE"] == "rehearse":
        record(env, "GITHUB_STEP_SUMMARY", "## Release installer rehearsal passed\n\n"
               "Both native recipients verified the signed rehearsal packages without networking, installed the native "
               "tarball from the local handoff, and confirmed the production installer rejects rehearsal proofs. "
               "Each also updated an install of the published baseline tarball to the candidate, rolled it back, "
               "and confirmed a second update. "
               "The rehearsal did not create a release or draft.\n")


def main():
    os.umask(0o077)
    env = os.environ.copy()
    command, *args = sys.argv[1:]
    if command == "check-margin" and args in (["release"], ["rehearse"]):
        require_recipient_margin(args[0])
        return
    if command == "confirm" and not args:
        confirm(env)
        return
    if command != "qualify" or len(args) != 1:
        raise ValueError("Use check-margin MODE, qualify SCRATCH, or confirm.")
    scratch = Path(args[0])
    if (scratch.parent != Path(env["RUNNER_TEMP"]).resolve(strict=True)
            or not re.fullmatch(r"release-draft\.[a-z0-9_]{8}", scratch.name)):
        raise ValueError("Use the private directory created by the release handoff preflight.")
    info = scratch.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o700:
        raise ValueError("Use the private directory created by the release handoff preflight.")
    qualify(scratch, env)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, IndexError):
        sys.exit("Recipient gates: Required workflow inputs are missing.")
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"Recipient gates: {error}")
