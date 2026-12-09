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

Start in an empty directory only you can change. Download `scripts/install-release.sh` over HTTPS from `{tag}` in `zzwong/rex-ox`. Stop if the download fails. Do not follow redirects or pipe the script into a shell.

```sh
curl -q --proto '=https' --tlsv1.2 -fO "https://raw.githubusercontent.com/zzwong/rex-ox/refs/tags/{tag}/scripts/install-release.sh"
```

You trust GitHub and the project account that controls the tagged source. The installer script is unsigned. Signatures identify the workflow that signed the manifests. They cannot tell you whether the project account is compromised. Release notes remain editable even on immutable releases and can direct you to different downloads. If these notes differ from the tagged source, follow the tagged source. Starting on 2027-06-01 (00:00 UTC), this installer stops new installs and package verification; use a newer release or build from source.

The installer verifies the Sigstore proof for `.github/workflows/release-linux.yml` at `refs/tags/{tag}` in `zzwong/rex-ox` on a GitHub-hosted runner against its embedded Sigstore root. It takes the source commit from the verified certificate, checks that the signed manifest carries that commit, and checks the package against the manifest. It does not look up the live tag.

Install system Python 3.11 or newer with `cryptography` and [Cosign v3.1.6](https://github.com/sigstore/cosign/releases/tag/v3.1.6) (`cosign-linux-amd64` or `cosign-linux-arm64` on `PATH` as `cosign`). The installer checks Cosign's SHA-256 pin before running a private copy. Verification needs writable scratch space under `/var/tmp` that allows executables to run.

### Install a fresh tarball

Do not install a package with the `v1.0.0` checksum installer or the checksum files alone. Install `curl` and the clients' system runtime libraries: Fontconfig, X11 and XCB, xkbcommon, Wayland, EGL, and the Vulkan loader. On systems with an RPM database, install Bubblewrap (`bwrap`) for the ownership check. Downloads require direct HTTPS (the script strips proxy variables). Use empty Rex Ox bin and data roots. There is no `latest`, update, or migration mode.

```sh
sh install-release.sh {tag}
```

Keep `install-release.sh` from `{tag}` for offline status and first-install recovery, using the same `REX_OX_BIN` and `XDG_DATA_HOME` if set. Neither command needs Cosign or network access, even after 2027-06-01. Run `--status` first, and run `--recover` only if the first install stopped after preparation:

```sh
sh install-release.sh --status
sh install-release.sh --recover
```

### Verify downloaded packages offline

Download `PACKAGE`, `MANIFEST`, and `MANIFEST.sigstore.json` from the release assets into a private directory. The path must be absolute with no symlinks or `..`. You or root must own the directory, its parent directories, and the three regular files. Neither the directory nor the files may be group- or world-writable, and any shared writable parent must have the sticky bit set. `--verify-only` selects the native architecture and installs nothing. In a sandbox without `/var/tmp`, append `--snapshot-dir DIR` after the package kind and use a private directory with the same path restrictions.

Replace `/absolute/path/to/downloads` with your directory path. Check a tarball before unpacking:

```sh
sh install-release.sh --verify-only {tag} /absolute/path/to/downloads tar
```

For an RPM on Fedora or a `.deb` on Ubuntu or Debian, run the matching block for your system. The package manager opens the file again, so keep the file unchanged between verification and installation:

```sh
directory=/absolute/path/to/downloads
sh install-release.sh --verify-only {tag} "$directory" rpm &&
    sudo dnf install "$directory/rex-ox-{version}-1.$(uname -m).rpm"
```

```sh
directory=/absolute/path/to/downloads
sh install-release.sh --verify-only {tag} "$directory" deb &&
    sudo apt install "$directory/rex-ox_{version}-1_$(dpkg --print-architecture).deb"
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


def changelog_sections(changelog):
    # Split on top-level ATX headings without rewriting the Markdown in each section.
    lines = changelog.split("\n")
    title = None
    fence = ""
    comment = False
    block_column = 0
    list_columns = []
    for index, raw_line in enumerate(lines):
        line = raw_line.expandtabs(4)
        indent = len(line) - len(line.lstrip(" "))
        if line.strip():
            while list_columns and indent < list_columns[-1]:
                list_columns.pop()
            if indent < block_column:
                # Dedenting out of a list also ends blocks within that list.
                fence, comment = "", False
        if comment:
            comment = "-->" not in line
            continue
        if fence:
            marker = re.fullmatch(r" {0,3}(`{3,}|~{3,}) *", line[block_column:])
            if marker and marker[1].startswith(fence):
                fence = ""
            continue
        column = list_columns[-1] if list_columns else 0
        while item := re.match(r" {0,3}(?:[-+*]|[0-9]{1,9}[.)])(?:( {1,4})(?=\S)| *$)", line[column:]):
            # A marker without text uses one column of padding.
            column += item.end() if item[1] else len(item[0].rstrip()) + 1
            list_columns.append(column)
        content = line[column:]
        if (marker := re.fullmatch(r" {0,3}(`{3,}|~{3,})(.*)", content)) and (
            marker[1][0] == "~" or "`" not in marker[2]
        ):
            fence, block_column = marker[1], column
        elif opener := re.match(r" {0,3}<!--", content):
            comment, block_column = "-->" not in content[opener.end():], column
        elif column == 0 and (heading := re.fullmatch(r" {0,3}##(?: +(.*))?", content)):
            if title is not None:
                yield title, "\n".join(lines[body_start:index]), True
            title = re.sub(r"(?:^| +)#+ *$", "", heading[1] or "").rstrip()
            body_start = index + 1
    if title is not None:
        yield title, "\n".join(lines[body_start:]), not (fence or comment)


def release_changes(version, commit, env):
    # Read the admitted commit rather than the index or working tree.
    try:
        changelog = subprocess.check_output(
            ["git", "cat-file", "blob", f"{commit}:CHANGELOG.md"], encoding="utf-8", stderr=subprocess.PIPE,
            env=env | {"GIT_NO_REPLACE_OBJECTS": "1", "GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": ""}, timeout=15,
        )
    except (OSError, subprocess.SubprocessError, UnicodeError):
        raise ValueError("Could not read CHANGELOG.md at the approved source commit.") from None

    heading = rf"\[{re.escape(version)}\](?:[ \t]+-[ \t]+[0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}})?"
    entries = [(body, closed) for title, body, closed in changelog_sections(changelog) if re.fullmatch(heading, title)]
    if len(entries) != 1:
        raise ValueError(f"CHANGELOG.md must contain exactly one section for {version}.")
    body, closed = entries[0]
    if not closed:
        raise ValueError(f"The CHANGELOG.md section for {version} has an unclosed code fence or comment.")
    text = re.sub(r"<!--.*?-->", "", body, flags=re.DOTALL)
    if not re.sub(r"^ {0,3}#{1,6}(?:[ \t]+.*)?$", "", text, flags=re.MULTILINE).strip():
        raise ValueError(f"The CHANGELOG.md section for {version} is empty.")
    return body.strip("\n")


def notes(version, commit, x86_receipt, arm_receipt, changes):
    # A change to package qualification must not silently change what the notes claim.
    install_checks = {
        "x86_64": ["debian-13-deb-fresh", "debian-13-deb-upgrade", "fedora-44-rpm", "ubuntu-24.04-deb-fresh",
                   "ubuntu-24.04-deb-regression", "ubuntu-24.04-deb-upgrade", "ubuntu-24.04-tar-r31"],
        "aarch64": ["debian-13-deb-fresh", "fedora-44-rpm", "ubuntu-24.04-deb-fresh",
                    "ubuntu-24.04-deb-regression", "ubuntu-24.04-tar-r20", "ubuntu-24.04-tar-r31"],
    }
    for source_receipt in (x86_receipt, arm_receipt):
        if sorted(source_receipt["qualification"]) != install_checks[source_receipt["arch"]]:
            raise ValueError("The release notes install checks do not match the verified package receipts.")
    x86_glibc, arm_glibc = x86_receipt["glibc"], arm_receipt["glibc"]
    x86, arm = (proofs.documents(version)[arch][0] for arch in ("x86", "arm"))
    deb, arm_deb = (proofs.documents(version)[key][0] for key in ("deb", "arm-deb"))
    x86_tar = f"rex-ox-{version}-linux-x86_64.tar.gz"
    arm_tar = f"rex-ox-{version}-linux-aarch64.tar.gz"
    rpm = f"rex-ox-{version}-1.x86_64.rpm"
    arm_rpm = f"rex-ox-{version}-1.aarch64.rpm"
    deb_package = f"rex-ox_{version}-1_amd64.deb"
    arm_deb_package = f"rex-ox_{version}-1_arm64.deb"
    baseline_tag = receipt.load_pins()["tag"]
    tag = f"v{version}"
    recipient_notes = (RECIPIENT_VERIFICATION_NOTES.format(tag=tag, version=version)
                       if RECIPIENT_VERIFICATION_NOTES else RECIPIENT_VERIFICATION_PLACEHOLDER)
    return f"""## What's new

{changes}

## Install

The one-line command installs the latest release, which may differ from this release. It needs `curl` and `jq`. It checks the manifest signature only if Cosign is on `PATH`. To install this exact release, follow [Verify before installing](#verify-before-installing).

```sh
curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh
```

These Linux packages contain `rex-gui` and `rex-tui`. They do not contain Rex Server.

To install a system package from this release, download the matching asset and [verify it](#verify-before-installing) before running the command.

On Ubuntu 24.04 or Debian 13 (x86-64):

```sh
sudo apt install ./{deb_package}
```

On Ubuntu 24.04 or Debian 13 (AArch64):

```sh
sudo apt install ./{arm_deb_package}
```

On Fedora 44 (x86-64):

```sh
sudo dnf install ./{rpm}
```

On Fedora 44 (AArch64):

```sh
sudo dnf install ./{arm_rpm}
```

Source commit: [`{commit}`](https://github.com/{REPO}/commit/{commit}). `v1.0.0` is source only.

## Packages and install checks

| Package | Minimum client glibc | Checks passed on this build |
|---|---|---|
| x86-64 tarball | {x86_glibc} | Ubuntu 24.04 with Rex Server 1.0.1 at API r31 |
| AArch64 tarball | {arm_glibc} | Ubuntu 24.04 with Rex Server 1.0.1 at API r31 and with a client cap at r20 |
| Fedora x86-64 RPM | {x86_glibc} | Install, run with Rex Server 1.0.1, and remove on Fedora 44 |
| Fedora AArch64 RPM | {arm_glibc} | Install, run with Rex Server 1.0.1, and remove on Fedora 44 |
| amd64 Debian package | {x86_glibc} | Fresh install and upgrade from the signed `{baseline_tag}` release on Ubuntu 24.04 and Debian 13; package regression checks on Ubuntu 24.04 |
| arm64 Debian package | {arm_glibc} | Fresh install on Ubuntu 24.04 and Debian 13; package regression checks on Ubuntu 24.04 |

The glibc versions describe the client binaries. The RPM and Debian package managers also check system dependencies. The desktop checks use X11 in containers; they do not qualify Wayland or hardware rendering.

The arm64 Debian upgrade checks were skipped. {receipt.ARM_UPGRADE_SKIP}

## Verify before installing

| Package | File (`PACKAGE`) | Signed manifest (`MANIFEST`) |
|---|---|---|
| x86-64 tarball | `{x86_tar}` | `{x86}` |
| AArch64 tarball | `{arm_tar}` | `{arm}` |
| Fedora x86-64 RPM | `{rpm}` | `{x86}` |
| Fedora AArch64 RPM | `{arm_rpm}` | `{arm}` |
| amd64 Debian package | `{deb_package}` | `{deb}` |
| arm64 Debian package | `{arm_deb_package}` | `{arm_deb}` |

{recipient_notes}

### Check GitHub attestations (optional)

For extra online checks with GitHub CLI 2.102.0 or later, replace `PACKAGE` with the downloaded package's path:

```sh
gh release verify-asset {tag} PACKAGE --repo {REPO}
gh attestation verify PACKAGE --repo {REPO} --signer-workflow {REPO}/{WORKFLOW} --source-ref refs/tags/{tag}
```

The first command checks that the file matches GitHub's release attestation for the exact tag. The second checks build provenance from the release workflow on that ref and rejects rehearsal refs. Neither replaces the signed manifest check or authenticates the installer or release notes.
"""


def assemble(scratch, env):
    mode, tag, version, commit = source(env)
    changes = release_changes(version, commit, env)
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
        prefix = proofs.output_prefix(key)
        proofs.require_approved_digest(raw, env[f"{prefix}_MANIFEST_SHA"])
        proof_name = proofs.proof_name(name)
        data = proof_bytes[proof_name]
        if proofs.digest(data) != env[f"{prefix}_PROOF_SHA"]:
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
    if len(assets) != 20 or len({asset.name for asset in assets}) != 20:
        raise ValueError("Expected exactly 20 distinct release attachments.")
    for asset in assets:
        asset.path.chmod(0o400)
    x86, arm = (handoff[0] for handoff in handoffs)
    return Draft(mode, tag, commit, f"Rex Ox v{version}", notes(version, commit, x86, arm, changes),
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
            print(f"## [Draft release]({url})\n\nRead-back passed for all {len(plan.assets)} attachments. The draft is unpublished. "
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
