#!/usr/bin/env python3
"""Assemble the exact Linux release inventory from verified handoffs."""

import argparse
from dataclasses import dataclass
import importlib.util
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile
from zipfile import BadZipFile

sys.path[:0] = [str(Path(__file__).resolve().parent), str(Path(__file__).resolve().parents[1])]
from release_verify import open_regular
from release_inputs import (
    DIGEST, POSITIVE, REPO, SCRIPTS, WORKFLOW, artifact_bindings, check_artifacts, check_ci, check_source, current_attempt,
    draft_environment, fields,
)
from release_draft_api import GitHubReleaseAPI, write_and_audit


def load(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


packages = load("prepare-manifests")
proofs = load("check-proofs")
receipt = packages.receipt

# Reviewed recipient instructions must land with the production installer policy.
RECIPIENT_VERIFICATION_NOTES = """### Authenticate the installer first

Obtain a separate record from a release authority you already trust. It must identify the exact tag, full source commit, first invalid UTC date, installer and policy SHA-256 digests, trusted root SHA-256, and native Cosign version and SHA-256 pins. The GitHub release and its assets cannot establish that trust. If the record is unavailable, expired, or does not match, do not start a new install or package verification. Do not install on the strength of the compatibility checksums above. After expiry or rotation, get a replacement record through the independent trust path.

Obtain the installer and policy through the release authority. They are not package attachments. Compare both hashes with the record before running the installer:

```sh
sha256sum rex-ox-install.sh sigstore-policy-v1.json
```

For install and package verification, use system Python 3.11 or newer with `cryptography` and the reviewed Linux Cosign 3.1.6. Use `cosign-linux-amd64` on x86-64 or `cosign-linux-arm64` on AArch64. Check its digest against the native pin in the trust record, then put it on `PATH` as `cosign`. The installer embeds the policy and Sigstore root. Do not take replacement trust or a verifier from the package download directory.

### Install a fresh tarball

Set `tag` to the exact `vX.Y.Z` from the trusted record. Install `curl` and, on systems with RPM, Bubblewrap (`bwrap`) for the install ownership check. Run the verified script as a file. It downloads and authenticates the native tarball before installing. Use bin and data roots with no existing Rex Ox install. There is no `latest`, update, or migration mode.

```sh
sh ./rex-ox-install.sh "$tag"
sh ./rex-ox-install.sh --status
```

If the first install stops, check `--status`. Status and prepared-install recovery need neither Cosign nor a network connection. Keep the original verified script and use the same install roots (`REX_OX_BIN` and `XDG_DATA_HOME` if set):

```sh
sh ./rex-ox-install.sh --recover
```

### Verify downloaded packages offline

Set `directory` to the absolute path to a directory you control. Put the exact package from the table, its `MANIFEST`, and `MANIFEST.sigstore.json` (append `.sigstore.json` to the manifest filename) there. The verifier selects the native architecture and does not install anything. Check a tarball on x86-64 or AArch64 before unpacking:

```sh
sh ./rex-ox-install.sh --verify-only "$tag" "$directory" tar
```

For an RPM on Fedora x86-64, or a `.deb` on amd64 Ubuntu or Debian, set `version=${tag#v}`. Run the matching pair of commands. Install only the same file after verification succeeds:

```sh
sh ./rex-ox-install.sh --verify-only "$tag" "$directory" rpm &&
    sudo dnf install "$directory/rex-ox-${version}-1.x86_64.rpm"
```

```sh
sh ./rex-ox-install.sh --verify-only "$tag" "$directory" deb &&
    sudo apt install "$directory/rex-ox_${version}-1_amd64.deb"
```"""
RECIPIENT_VERIFICATION_PLACEHOLDER = (
    "**Do not publish: recipient signature verification instructions are pending.** "
    "Replace this placeholder in reviewed source after the production installer policy is approved."
)


@dataclass(frozen=True)
class Attachment:
    path: Path
    size: int
    digest: str

    @property
    def name(self):
        return self.path.name


@dataclass(frozen=True)
class Draft:
    mode: str
    tag: str
    commit: str
    title: str
    notes: str
    assets: tuple[Attachment, ...]


def notes(version, commit, x86_receipt, arm_receipt):
    # A change to package qualification must not silently change what the notes claim.
    install_checks = {
        "x86_64": ["debian-13-deb-fresh", "debian-13-deb-upgrade", "fedora-44-rpm", "ubuntu-24.04-deb-fresh",
                   "ubuntu-24.04-deb-regression", "ubuntu-24.04-deb-upgrade", "ubuntu-24.04-tar-r30"],
        "aarch64": ["ubuntu-24.04-tar-r20", "ubuntu-24.04-tar-r30"],
    }
    for source_receipt in (x86_receipt, arm_receipt):
        if sorted(source_receipt["qualification"]) != install_checks[source_receipt["arch"]]:
            raise ValueError("The release notes install checks do not match the verified package receipts.")
    x86_glibc, arm_glibc = x86_receipt["glibc"], arm_receipt["glibc"]
    x86, arm = (proofs.documents(version)[arch][0] for arch in ("x86", "arm"))
    deb = proofs.documents(version)["deb"][0]
    x86_tar = f"rex-ox-{version}-linux-x86_64.tar.gz"
    arm_tar = f"rex-ox-{version}-linux-aarch64.tar.gz"
    rpm = f"rex-ox-{version}-1.x86_64.rpm"
    deb_package = f"rex-ox_{version}-1_amd64.deb"
    return f"""These Linux packages contain `rex-gui` and `rex-tui`. They do not contain Rex Server.

Source commit: [`{commit}`](https://github.com/{REPO}/commit/{commit}). `v1.0.0` was source only and has no signed binary manifests.

## Packages and install checks

| Package | Minimum client glibc | Checks passed on this build |
|---|---|---|
| x86-64 tarball | {x86_glibc} | Ubuntu 24.04 with Rex Server 1.0.1 at API r30 |
| AArch64 tarball | {arm_glibc} | Ubuntu 24.04 with Rex Server 1.0.1 at API r30 and with a client cap at r20 |
| Fedora x86-64 RPM | {x86_glibc} | Install, run with Rex Server 1.0.1, and remove on Fedora 44 |
| amd64 Debian package | {x86_glibc} | Fresh install and upgrade from the source-built `v1.0.0` baseline on Ubuntu 24.04 and Debian 13; package regression checks on Ubuntu 24.04 |

The glibc versions describe the client binaries. The RPM and Debian package managers also check system dependencies. There is no AArch64 RPM or Debian package. The desktop checks use X11 in containers; they do not qualify Wayland or hardware rendering.

## Verify before installing

Download `PACKAGE`, `MANIFEST`, and `MANIFEST.sigstore.json` from the release assets. The compatibility checksums do not authenticate these packages.

| Package | File (`PACKAGE`) | Compatibility checksum | `ARCH KIND` | Signed manifest (`MANIFEST`) |
|---|---|---|---|---|
| x86-64 tarball | `{x86_tar}` | `SHA256SUMS` | `x86_64 tar` | `{x86}` |
| AArch64 tarball | `{arm_tar}` | `SHA256SUMS-aarch64` | `aarch64 tar` | `{arm}` |
| Fedora x86-64 RPM | `{rpm}` | `{rpm}.sha256` | `x86_64 rpm` | `{x86}` |
| amd64 Debian package | `{deb_package}` | `{deb_package}.sha256` | `x86_64 deb` | `{deb}` |

{RECIPIENT_VERIFICATION_NOTES or RECIPIENT_VERIFICATION_PLACEHOLDER}

As an extra check with GitHub CLI 2.102.0 or later, run:

```sh
gh attestation verify PACKAGE --repo {REPO} --signer-workflow {REPO}/{WORKFLOW} --source-ref refs/tags/v{version}
```

This command rejects attestations from rehearsal refs. GitHub build provenance does not replace the signed manifests or approve installer trust.
"""


def assemble(scratch, env):
    mode, tag, version, commit = source(env)
    downloads = scratch / "downloads"
    handoffs = packages.read_packages(downloads / "x86", downloads / "arm", scratch, env | {"PACKAGE_SHA": commit})
    expected = proofs.documents(version)
    manifest_bytes = proofs.restore_documents(downloads / "manifest", {name for name, _ in expected.values()},
                                               env["MANIFEST_DIGEST"], member_limit=proofs.MAX_BYTES, label="manifest")
    proof_bytes = proofs.restore_documents(downloads / "proof", {proofs.proof_name(name) for name in manifest_bytes},
                                            env["PROOF_DIGEST"], member_limit=proofs.MAX_BUNDLE_BYTES, label="proof")
    manifests, bundles = scratch / "manifests", scratch / "proofs"
    manifests.mkdir(mode=0o700)
    bundles.mkdir(mode=0o700)
    assets = []
    for key, name, raw, _, _ in packages.manifest_documents(handoffs):
        if manifest_bytes[name] != raw:
            raise ValueError(f"The unsigned artifact differs from the regenerated manifest {name}.")
        proofs.require_approved_digest(raw, env[f"{key.upper()}_MANIFEST_SHA"])
        proof_name = proofs.proof_name(name)
        data = proof_bytes[proof_name]
        if proofs.digest(data) != env[f"{key.upper()}_PROOF_SHA"]:
            raise ValueError(f"The proof differs from the signing job's digest for {name}.")
        for path, content in ((manifests / name, raw), (bundles / proof_name, data)):
            with path.open("xb") as stream:
                stream.write(content)
            assets.append(Attachment(path, len(content), proofs.digest(content)))
    proofs.verify_set(mode, tag, version, commit, manifests, bundles, expected=env,
                      search_path=str(scratch), scratch_parent=scratch)

    for source_receipt, *_ in handoffs:
        pairs, _ = receipt.handoff_limits(source_receipt, reading=True)
        for name in (*pairs, *pairs.values()):
            path = scratch / source_receipt["arch"] / name
            # read_packages checked these exact files against the canonical receipt.
            assets.append(Attachment(path, path.stat().st_size, source_receipt["files"][name]))
    if len(assets) != 14 or len({asset.name for asset in assets}) != 14:
        raise ValueError("Expected exactly 14 distinct release attachments.")
    for asset in assets:
        asset.path.chmod(0o400)
    x86, arm = (handoff[0] for handoff in handoffs)
    return Draft(mode, tag, commit, f"Rex Ox v{version}", notes(version, commit, x86, arm),
                 tuple(sorted(assets, key=lambda asset: asset.name)))


def source(env):
    inputs = tuple(env[key] for key in ("MODE", "TAG", "VERSION", "SOURCE_SHA"))
    proofs.ref_for(*inputs)
    return inputs


def admit(env, *, writing):
    mode, tag, _, commit = source(env)
    ref = f"refs/tags/{tag}"
    if (env.get("GITHUB_SERVER_URL") != "https://github.com" or env.get("GITHUB_REPOSITORY") != REPO
            or env.get("GITHUB_EVENT_NAME") != "workflow_dispatch" or env.get("GITHUB_REF_TYPE") != "tag"
            or env.get("GITHUB_REF_PROTECTED") != "true" or env.get("GITHUB_REF") != ref
            or env.get("GITHUB_SHA") != commit or env.get("GITHUB_WORKFLOW_SHA") != commit
            or env.get("GITHUB_WORKFLOW_REF") != f"{REPO}/{WORKFLOW}@{ref}"):
        raise ValueError("Use the release workflow from the admitted protected tag in zzwong/rex-ox.")
    if env.get("CLEARED_SOURCE") != f"{ref}@{commit}":
        raise ValueError("Set LINUX_CANDIDATE_PUBLIC_REF only after reviewing privacy and redistribution for this tag and commit.")
    fields(env, ("CI_RUN", "CI_ATTEMPT"), POSITIVE)
    artifact_bindings(env, signed=True)
    if writing:
        if (mode != "release" or env.get("GITHUB_JOB") != "draft" or env.get("ENABLE_BINARY_DRAFTS") != "true"
                or env.get("PROOF_ATTEMPT") != env["GITHUB_RUN_ATTEMPT"]):
            raise ValueError("Draft creation requires ENABLE_BINARY_DRAFTS=true and a signed release inventory from this attempt.")
        fields(env, ("REVIEW_SHA",), DIGEST)
        if not RECIPIENT_VERIFICATION_NOTES:
            raise ValueError("Draft creation is blocked until reviewed recipient signature verification instructions replace the release notes placeholder.")


def check_run(env, *, writing):
    repo_id = current_attempt(env, writing=writing)
    check_artifacts(env, signed=True, repo_id=repo_id)
    if env["MODE"] == "release" and env.get("ENABLE_BINARY_DRAFTS") == "true" and RECIPIENT_VERIFICATION_NOTES:
        return draft_environment(env, writing=writing)
    return ""


def review_digest(plan, env, environment):
    inputs = artifact_bindings(env, signed=True)
    run = [env[key] for key in ("GITHUB_RUN_ID", "GITHUB_RUN_ATTEMPT", "CI_RUN", "CI_ATTEMPT")]
    inventory = [(item.name, item.size, item.digest) for item in plan.assets]
    content = [plan.mode, plan.tag, plan.commit, plan.title, plan.notes, inventory, run, inputs, environment]
    return proofs.digest(json.dumps(content, sort_keys=True).encode("utf-8"))


def summary(plan, env, review, *, url=None):
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as stream:
        if url:
            print(f"## [Draft release]({url})\n\nRead-back passed for all 14 attachments. The draft is unpublished. "
                  "Review the notes and check the live tag and attachment digests again before using **Publish release**.\n", file=stream)
        elif plan.mode == "rehearse":
            print("## Rehearsal: proposed release draft\n\nNo release or draft was created. "
                  "The proposed notes describe the version, but these proofs authenticate the rehearsal tag only.\n", file=stream)
        else:
            print("## Verified release inventory\n\nNo release or draft was created. Review this exact run attempt, "
                  "the attachment digests, and the notes. Draft approval, when enabled, permits one new unpublished draft.\n", file=stream)
        print(f"Source: `{plan.tag}` at `{plan.commit}`. Build run {env['GITHUB_RUN_ID']}, attempt {env['GITHUB_RUN_ATTEMPT']}. "
              f"Tag CI run {env['CI_RUN']}, attempt {env['CI_ATTEMPT']}. Review SHA-256: `{review}`.\n", file=stream)
        print("| Handoff | Artifact ID | Archive SHA-256 |\n|---|---:|---|", file=stream)
        for label, (identifier, digest, _) in artifact_bindings(env, signed=True).items():
            print(f"| {label} | {identifier} | `{digest}` |", file=stream)
        print("\n| Attachment | Bytes | SHA-256 |\n|---|---:|---|", file=stream)
        for asset in plan.assets:
            print(f"| `{asset.name}` | {asset.size} | `{asset.digest}` |", file=stream)
        print(f"\n## Release notes: {plan.title}\n\n{plan.notes}", file=stream)


def open_asset(asset):
    stream = open_regular(asset.path)
    try:
        if os.fstat(stream.fileno()).st_size != asset.size or receipt.stream_sha256(stream, asset.size) != asset.digest:
            raise ValueError(f"The staged bytes changed for {asset.name}.")
        stream.seek(0)
        return stream
    except BaseException:
        stream.close()
        raise


def record_id(identifier, env):
    print(f"GitHub returned draft release ID {identifier}.", flush=True)
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as stream:
        print(f"Draft release ID: `{identifier}`. Do not publish without a successful read-back.\n", file=stream)


def finish(scratch, env, *, writing):
    admit(env, writing=writing)
    plan = assemble(scratch, env)
    check_source(env, scratch)
    environment = check_run(env, writing=writing)
    review = review_digest(plan, env, environment)
    if not writing:
        check_ci(env)
        summary(plan, env, review)
        with open(env["GITHUB_OUTPUT"], "a", encoding="ascii") as output:
            print(f"attempt={env['GITHUB_RUN_ATTEMPT']}\nreview-sha={review}", file=output)
            # Actions string comparisons ignore case. Only report readiness
            # after validating the environment under the exact lowercase opt-in.
            print(f"draft-ready={'true' if environment else 'false'}", file=output)
        return
    if review != env["REVIEW_SHA"]:
        raise ValueError("The draft no longer matches the reviewed environment, inputs, notes or attachments. Dispatch again.")

    def last_check():
        # GitHub enforces deployment approval on this job. Recheck the same
        # prerequisites before listing releases for the create-only request.
        admit(env, writing=True)
        if check_run(env, writing=True) != environment:
            raise ValueError("The draft environment or reviewer changed after review. Dispatch again.")
        check_source(env, scratch)
        check_ci(env)

    write_and_audit(GitHubReleaseAPI(env), plan, last_check=last_check, open_asset=open_asset,
                    hash_stream=receipt.stream_sha256, record_id=lambda identifier: record_id(identifier, env),
                    confirm_source=lambda: check_source(env, scratch),
                    report_success=lambda url: summary(plan, env, review, url=url))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("preflight", "check", "create"))
    parser.add_argument("--write-job", action="store_true", help="require draft-job guards during preflight")
    parser.add_argument("--scratch", type=Path, help="private directory from preflight")
    args = parser.parse_args()
    env = os.environ.copy()
    if args.write_job and args.phase != "preflight":
        parser.error("--write-job applies only to preflight.")
    writing = args.phase == "create" or args.write_job
    try:
        runner = Path(env["RUNNER_TEMP"]).resolve(strict=True)
        if args.phase == "preflight":
            admit(env, writing=writing)
            check_run(env, writing=writing)
            scratch = tempfile.mkdtemp(prefix="release-draft.", dir=runner)
            with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
                print(f"scratch={scratch}", file=output)
        else:
            scratch = args.scratch
            if scratch is None or scratch.parent != runner or not re.fullmatch(r"release-draft\.[a-z0-9_]{8}", scratch.name):
                raise ValueError("Use the private directory created during draft preflight.")
            info = scratch.lstat()
            if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid() or stat.S_IMODE(info.st_mode) != 0o700:
                raise ValueError("Use the private directory created during draft preflight.")
            finish(scratch, env, writing=writing)
    except KeyError:
        sys.exit("Check release draft: Required workflow inputs are missing.")
    except (OSError, subprocess.SubprocessError, BadZipFile):
        sys.exit("Check release draft: Could not read the approved files, write the summary, or complete a GitHub check. Inspect the run and releases before starting a new dispatch; do not retry a write step.")
    except ValueError as error:
        sys.exit(f"Check release draft: {error}")


if __name__ == "__main__":
    main()
