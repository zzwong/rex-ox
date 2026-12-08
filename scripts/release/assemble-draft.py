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

# Keep these instructions in sync with the tagged installer.
RECIPIENT_VERIFICATION_NOTES = """### Download the installer from tagged source

Get the installer over HTTPS from the exact tag in the `zzwong/rex-ox` repository on GitHub. Start in an empty directory only you can change. Stop if the download fails. Do not follow redirects or pipe the script into a shell.

```sh
tag={tag}
curl --proto '=https' --tlsv1.2 -fO "https://raw.githubusercontent.com/zzwong/rex-ox/refs/tags/$tag/scripts/install-release.sh"
```

The script itself is unsigned. You trust GitHub to serve the tagged source over HTTPS and the maintainers to control that source. Release notes remain editable on immutable releases. If the notes differ, use the instructions in tagged source. Verification does not protect against control of a maintainer's GitHub account.

Cosign verifies the manifest signature and Sigstore proof against the pinned root. It checks the GitHub Actions issuer `https://token.actions.githubusercontent.com` and the exact identity for `zzwong/rex-ox`, workflow `.github/workflows/release-linux.yml`, and `refs/tags/{tag}`. After Cosign succeeds, the installer checks the authenticated leaf for source repository ID `1486766547`, source repository owner ID `6979793`, and runner environment `github-hosted`. It requires the source commit from that leaf to match the commit in the signed manifest, then checks the package name and digest against that manifest. It does not look up the live tag during verification.

For install and package verification, use system Python 3.11 or newer with `cryptography` and [Cosign v3.1.6](https://github.com/sigstore/cosign/releases/tag/v3.1.6). Put the Linux binary for your architecture (`cosign-linux-amd64` or `cosign-linux-arm64`) on `PATH` as `cosign`. The installer checks the native pin before running a private copy. Starting at `2027-06-01` 00:00 UTC, the installer refuses new installs and package verification. Use a newer release with renewed trust inputs or build from source.

### Install a fresh tarball

Do not use the checksum installer from a `v1.0.0` checkout or the compatibility checksums to install a package.

Install `curl` and, on systems with RPM, Bubblewrap (`bwrap`) for the install ownership check. The script downloads and verifies the native tarball before installing. Its downloads require direct HTTPS access: the script strips proxy environment variables. Use bin and data roots with no existing Rex Ox install. There is no `latest`, update, or migration mode.

```sh
sh install-release.sh "$tag"
```

For offline status and recovery, keep the installer from the tag you installed. If the first install stops, use the installer from the tag you tried to install. Run `--status` first. Use `--recover` only if the install stopped after preparation. Neither command needs Cosign or a network connection, even after the trust review expires. Use the same install roots (`REX_OX_BIN` and `XDG_DATA_HOME` if set):

```sh
sh install-release.sh --status
sh install-release.sh --recover
```

### Verify downloaded packages offline

Download the exact `PACKAGE`, `MANIFEST`, and `MANIFEST.sigstore.json` (append `.sigstore.json` to the manifest filename) from the release assets. Set `directory` to the absolute path to a trusted directory without symlinks or `..`. The directory and the three files must be owned by you or root and must not be group- or world-writable. The verifier selects the native architecture and installs nothing. Check a tarball on x86-64 or AArch64 before unpacking:

```sh
sh install-release.sh --verify-only "$tag" "$directory" tar
```

For an RPM on Fedora x86-64, or a `.deb` on amd64 Ubuntu or Debian, set `version=${{tag#v}}`. Run the matching pair of commands. The package manager opens the file again; verification does not prevent replacement between the check and installation. Keep the file unchanged and install only that file after verification succeeds.

```sh
sh install-release.sh --verify-only "$tag" "$directory" rpm &&
    sudo dnf install "$directory/rex-ox-${{version}}-1.x86_64.rpm"
```

```sh
sh install-release.sh --verify-only "$tag" "$directory" deb &&
    sudo apt install "$directory/rex-ox_${{version}}-1_amd64.deb"
```"""
RECIPIENT_VERIFICATION_PLACEHOLDER = (
    "**Do not publish: recipient signature verification instructions are pending.** "
    "Review the tagged installer's verification instructions before creating a draft."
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
    tag = f"v{version}"
    recipient_notes = (RECIPIENT_VERIFICATION_NOTES.format(tag=tag) if RECIPIENT_VERIFICATION_NOTES
                       else RECIPIENT_VERIFICATION_PLACEHOLDER)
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

| Package | File (`PACKAGE`) | `ARCH KIND` | Signed manifest (`MANIFEST`) |
|---|---|---|---|
| x86-64 tarball | `{x86_tar}` | `x86_64 tar` | `{x86}` |
| AArch64 tarball | `{arm_tar}` | `aarch64 tar` | `{arm}` |
| Fedora x86-64 RPM | `{rpm}` | `x86_64 rpm` | `{x86}` |
| amd64 Debian package | `{deb_package}` | `x86_64 deb` | `{deb}` |

{recipient_notes}

### Check GitHub attestations (optional)

For extra online checks with GitHub CLI 2.102.0 or later, replace `PACKAGE` with the downloaded package's path:

```sh
gh release verify-asset "$tag" PACKAGE --repo {REPO}
gh attestation verify PACKAGE --repo {REPO} --signer-workflow {REPO}/{WORKFLOW} --source-ref refs/tags/{tag}
```

The first command checks that the file matches GitHub's release attestation for the exact tag. The second checks build provenance from the release workflow on that ref and rejects rehearsal refs. Neither replaces the signed manifest check or authenticates the installer or release notes.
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
                  "Before using **Publish release**, confirm that release immutability is still enabled, review the notes, "
                  "and recheck the live tag and attachment digests. After publishing, confirm `.immutable` is `true` "
                  "and run `gh release verify` for the exact tag.\n", file=stream)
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
