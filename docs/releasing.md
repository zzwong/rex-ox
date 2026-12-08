# Releasing

Use this guide to qualify and publish a release or to
[install a signed binary package](#installing-a-binary-release). For a
source build, see [Installing and building](building.md).

## Choosing the version

The workspace shares one version across `rex-gui`, `rex-tui` and
`rex-core`. Follow [Semantic Versioning](https://semver.org):

- Bump the major version for incompatible changes to settings, state,
  CLI behavior or the install layout, or for dropping support for an
  existing Rex API revision range.
- Bump the minor version for new features, backward-compatible behavior
  changes, new settings, added Rex API support that keeps existing support,
  or additions to what a package installs.
- Bump the patch version for bug fixes with nothing new to learn.

Use the numeric `X.Y.Z` in `Cargo.toml` and `Cargo.lock` and the exact tag
`vX.Y.Z`. If `Unreleased` in `CHANGELOG.md` has an Added or Changed entry,
bump at least the minor version. In the release change, rename
`Unreleased` to the version and date and add a fresh empty
`## [Unreleased]` section above it. Merge that change before tagging.

## Source releases

`v1.0.0` is source only and must stay that way. For a source-only release,
review the commit and selected history using the
[candidate privacy checklist](#candidate-privacy-checklist). Make the
archive with `git archive` from the exact tag, as in
[Build from an archive](building.md#build-from-an-archive). Do not archive a
working directory. Source releases do not use the binary signing workflow.

From a clean Ubuntu machine and a clean Fedora machine, without GitHub
credentials or local project state:

1. Clone the repository over HTTPS, check out the exact tag and run the
   [locked build and version checks](building.md#building).
2. Repeat from the tag's source archive in an empty directory. Both clients
   must report the Cargo version and the tagged commit's short hash from
   both builds.
3. Open **Project changelog** from **About Rex Ox** and from **Settings**.
   Check that both links open without signing in to GitHub.

Publish the source release against the checked tag. Do not attach binary
packages to a source-only release.

## Maintainer setup

Use the [Linux release candidate workflow](../.github/workflows/release-linux.yml)
in `zzwong/rex-ox`. Pushing a tag runs CI only. Dispatch the workflow
explicitly on the tag to build a candidate. It never publishes a release.

- Protect `main`. Add tag rulesets for `rehearsal-linux-*` and `v*` that
  restrict creation, updates and deletion. Limit who can create tags to
  people who can release reviewed code. Do not give a branch the same
  name as either tag or a tag the same name as `main`.
- Under **Settings > Environments**, create these environments. In each,
  set **Required reviewers** to one user (the maintainer). Turn off
  **Allow administrators to bypass configured protection rules**. Leave
  **Prevent self-review** off so the maintainer can dispatch and approve.
  Use **Selected branches and tags** with a single tag rule. Do not add a
  branch rule or use **Protected branches only**.

  | Environment | Tag rule |
  | --- | --- |
  | `rehearsal-sign` | `rehearsal-linux-*` |
  | `release-sign` | `v*` |
  | `release-draft` | `v*` |

- In **Settings > Actions > General**, check that Actions can run the
  pinned actions used by the workflow. The signing job needs GitHub Actions
  OIDC and build provenance attestations. The draft uses its job token.
  There is no signing key or release secret to install.
- Turn on **Enable release immutability** in the repository settings before
  any `release` dispatch. With authenticated GitHub CLI access, require
  this read-only check to return `true`. Use GitHub CLI 2.102.0 or later
  for the verification commands in this guide.

  ```sh
  gh api repos/zzwong/rex-ox/immutable-releases --jq .enabled
  ```

In the repository's **Settings > Secrets and variables > Actions**, set
these under **Variables** only when needed. Use the exact lowercase
value `true` for the three toggles; leave them unset when not in use.

| Variable | When to set it |
| --- | --- |
| `LINUX_CANDIDATE_PUBLIC_REF` | After privacy and redistribution review for the exact candidate, set `refs/tags/<tag>@<sha>` with its full lowercase commit SHA. |
| `ENABLE_REHEARSAL_SIGNING` | For a signed rehearsal after configuring `rehearsal-sign`. |
| `ENABLE_RELEASE_SIGNING` | For the release after the full signed rehearsal passes. |
| `ENABLE_BINARY_DRAFTS` | For the release after the full rehearsal passes and `release-draft` is configured. Set it before dispatch. |

Actions artifact uploads count as distribution. Record the review of the
exact candidate and its [package notices](package-notices.md) before
setting clearance. A passing build or a package's licence metadata does
not grant redistribution rights. Without a matching clearance, a
rehearsal can build and test but stops before the package uploads. Release
mode stops before building. Clear the variables when finished.

### What approval protects

GitHub pauses the signing and draft jobs at separate environment gates.
The maintainer approves manifest bytes first and the proposed notes and
attachment inventory later. Jobs check the configured reviewer and tag
policy; GitHub enforces the deployment approval. The workflow checks run
and attempt bindings. Approval history alone does not bind an approval to
an attempt, so review the summary for the exact pending attempt. To approve
from that run, open **Review deployments**, select the job's environment
and choose **Approve and deploy**.

This is a review pause for one account, not a separate person's approval.
It does not protect against a compromised maintainer account, changed
repository controls, or unreviewed workflow code allowed to run at a tag.
The recipient verifies the workflow identity and source claim, not its
contents or its deployment approvals. The draft job has `contents: write`
because GitHub does not offer a draft-only token. The reviewed workflow
limits its use of that token to creating and auditing one draft. Do not
run with another release writer active for the same tag.

## Rehearse the release

Keep production signing and drafts disabled until this rehearsal passes.
Use a reviewed commit on protected `main` with a workspace version newer
than `1.0.0` (the Debian upgrade baseline). Use a new protected
`rehearsal-linux-<digits>` tag, where the suffix has 1 to 64 digits. Set
`tag` to that tag and `sha` to the reviewed full lowercase commit SHA.

1. Review the installer and its inputs before tagging. From the reviewed
   checkout, set `output` to a new path in a private directory and run:

   ```sh
   python3 -I -B scripts/make-release-installer.py --production "$output"
   cmp "$output" scripts/install-release.sh
   ```

   If the files differ, review and commit the corrected installer before
   tagging. The workflow does not generate a public installer attachment.
2. Create and push the rehearsal tag, without force. With `origin` pointing
   to `zzwong/rex-ox`, run:

   ```sh
   git tag -a "$tag" -m "$tag" "$sha"
   git push origin "refs/tags/$tag"
   ```

   Wait for `checks` and `dependencies` to pass on the same current CI
   attempt for that tag push and SHA. Both must pass before dispatch.
3. Set clearance for this tag and set `ENABLE_REHEARSAL_SIGNING=true`.
   Dispatch **Linux release candidate** on the tag itself:

   ```sh
   gh workflow run release-linux.yml --repo zzwong/rex-ox --ref "$tag" \
       -f mode=rehearse -f sha="$sha"
   ```
4. Complete the [signing review](#review-the-build-and-approve-signing).
   Check the emitted bundle format and require verification of all three
   proofs. If signing fails, check the log and, if present, the five-day
   `unverified-rehearsal-bundles-<sha>-attempt-<N>` diagnostic artifact.
   It is not a release proof. If the bundle format changes, stop and
   qualify support on both native targets before enabling release signing.
5. Require **Verify signed release inventory** to show the proposed notes
   and all 14 attachments. Require both native recipient jobs and
   **Report complete release installer rehearsal** to pass for the same
   inventory and attempt. Both native jobs check the committed installer
   against a fresh render. They verify local packages and install the
   native tarball with no external network, using a local download stand-in.
   The rehearsal uses a test adapter for its signatures and checks that
   the unmodified production verification rejects them. It cannot
   authenticate a version tag and does not create a release or a draft.
6. Before enabling production signing, check the proofs offline on clean
   x86-64 and AArch64 systems with networking disabled. Use the reviewed
   source, system Python with `cryptography`, and the
   [pinned Cosign](#installing-a-binary-release). Download the unsigned
   manifest artifact and verified proof artifact. Set `manifests` to a
   directory containing only the three manifests and `proofs` to another
   containing only their three bundles. Set `version` from the reviewed
   workspace and use the `tag` and `sha` you dispatched:

   ```sh
   /usr/bin/python3 -I -B scripts/release/check-proofs.py verify \
       rehearse "$tag" "$version" "$sha" "$manifests" "$proofs"
   ```

   This checks the proofs against the reviewed ref and commit. A rehearsal
   proof does not authorize a public package.

### Review the build and approve signing

Use this review in both modes:

1. Check that the native Ubuntu 24.04 jobs built fresh and finished in the
   same attempt. The x86-64 job qualifies its tarball, Fedora 44 RPM and
   amd64 Debian package. The AArch64 job qualifies its tarball. Both
   tarballs exercise Rex Server 1.0.1 at r30; AArch64 also tests with a
   client cap at r20. The Debian gate requires fresh install and upgrade
   rows on Ubuntu 24.04 and Debian 13 plus an Ubuntu regression check.
   It binds the exact x86-64 tarball and `.deb` digests to those results.
   The upgrade baseline comes from `v1.0.0` source, not a release asset.
2. Review **Verify packages and prepare unsigned manifests**. Check the
   tag, full source and workflow SHAs, tag CI and build attempts, qualifying
   jobs, artifact IDs and the three manifest SHA-256 digests. Each package
   handoff binds the source, attempts and file digests in a receipt. The
   x86-64 handoff also binds `qualification.json`.
3. Approve **Approve and sign the three manifests** only for that run
   attempt and those digests. The job rechecks the inputs, signs the
   exact manifest bytes with GitHub Actions OIDC and Sigstore's public
   transparency log, then verifies the proofs with pinned trust. It
   attests build provenance for the four package digests from the verified
   manifests. It does not download or rebuild the packages.

If a job fails or an artifact expires, do not combine attempts or rerun
signing alone. Start a new dispatch and review and approve again. If tag
CI was rerun, wait for both jobs to pass on its new current attempt before
that dispatch. If the source changes, use a new tag; for a version tag,
choose a new version. A cleared x86-64 run can leave Debian failure
logs in `linux-x86_64-debian-failure-attempt-<N>` for five days.

## Publish a signed binary release

Use a new exact version tag on the reviewed commit on protected `main`.
The first binary release uses `v1.1.0`. Never run this procedure on
`v1.0.0`. Use the same installer render and compare check as in
[Rehearse the release](#rehearse-the-release) before tagging.

1. Complete the privacy and redistribution reviews. Set `tag` to the
   exact `vX.Y.Z` and `sha` to the reviewed full lowercase commit SHA.
   Create and push the tag with the two Git commands in the rehearsal
   procedure. Wait for `checks` and `dependencies` on the current tag CI
   attempt. Confirm release immutability is enabled and set clearance,
   `ENABLE_RELEASE_SIGNING=true` and `ENABLE_BINARY_DRAFTS=true`. Dispatch
   on the tag itself:

   ```sh
   gh workflow run release-linux.yml --repo zzwong/rex-ox --ref "$tag" \
       -f mode=release -f sha="$sha"
   ```

2. Complete the [signing review](#review-the-build-and-approve-signing).
   In **Verify signed release inventory**, check the tag, source SHA, CI
   run and attempt, build attempt, proposed title and notes, and each
   attachment name, size and SHA-256. Review the recipient instructions
   against the tagged installer. If the instructions need a source
   change, stop rather than editing an unreviewed draft.
3. Require **Qualify the native x86-64 recipient** and **Qualify the
   native AArch64 recipient** to pass for this attempt and inventory.
   The x86-64 recipient verifies its tarball, RPM and `.deb`; AArch64
   verifies its tarball. Both install the tarball from the local handoff
   with networking disabled. The native jobs do not install the RPM or
   `.deb`; the package jobs cover those installs. Approve **Approve and
   create a Linux release draft** only after both recipient jobs pass.
4. Wait for successful read-back before opening the draft. The job
   downloads and hashes all 14 attachments by ID. The attachment set is
   two tarballs, one RPM, one `.deb`, four single-package checksum files,
   three manifests and three Sigstore bundles. GitHub's source links are
   separate. The draft has no installer, receipts or build evidence.
5. Check the live tag, draft state, title, notes and all assets against
   the reviewed summary. With authenticated GitHub CLI access, set
   `release_id` to the draft ID from the summary:

   ```sh
   git ls-remote https://github.com/zzwong/rex-ox.git \
       "refs/tags/$tag" "refs/tags/$tag^{}"
   gh api "repos/zzwong/rex-ox/releases/$release_id"
   gh api --paginate "repos/zzwong/rex-ox/releases/$release_id/assets"
   ```

   Compare the peeled SHA (`^{}`) if present, or the tag SHA otherwise,
   with the reviewed commit. Require `draft: true`, `prerelease: false`
   and the exact tag, title and notes. Compare every asset's name, size
   and SHA-256. If GitHub omits a digest, set `asset_id` to the asset's
   `id` and hash the bytes. Set `file` to a fresh path for each download:

   ```sh
   gh api -H 'Accept: application/octet-stream' \
       "repos/zzwong/rex-ox/releases/assets/$asset_id" > "$file" &&
       sha256sum "$file"
   ```

   Download the installer over HTTPS using the URL in the notes. Compare
   it to `scripts/install-release.sh` in the reviewed checkout. Download
   the draft packages, manifests and bundles with authenticated access.
   Run the [offline verification checks](#verify-a-sigstore-release-offline)
   on the corresponding architectures without installing the packages.
   Stop on any discrepancy.
6. Confirm that release immutability is still enabled:

   ```sh
   gh api repos/zzwong/rex-ox/immutable-releases --jq .enabled
   ```

   Require `true`. Only the maintainer chooses **Publish release**.
7. Check the published release by tag:

   ```sh
   gh api "repos/zzwong/rex-ox/releases/tags/$tag" --jq .immutable
   gh release verify "$tag" --repo zzwong/rex-ox
   ```

   Require `true` and a successful verification. Open the release page
   without signing in and check the asset list, tagged installer link
   and download instructions. Verify a public download for each format
   (both architectures for the tarball). Hold the announcement if any
   check fails. GitHub's release attestation covers the tag and assets,
   not the editable release notes or the installer downloaded separately.

### If draft creation fails

An interruption can leave a draft with missing attachments. Use the
returned release ID to check its state. If the job did not confirm an ID,
use authenticated access to list releases including drafts and look for
that tag:

```sh
gh api --paginate repos/zzwong/rex-ox/releases
```

Do not retry a write with an unknown outcome. Do not rerun against the
draft, replace assets, delete it or publish it. Hold the draft for
investigation. Use a new version if needed. The workflow serializes runs
for one tag, but that does not prevent writes outside the workflow.

## Installing a binary release

If the [release](https://github.com/zzwong/rex-ox/releases) lists a package
for your system, verify it before installing. `v1.0.0` is source only. Do
not install with its checksum installer or rely on checksum files alone.
The packages contain both clients and no Rex server.

In an empty directory only you can change, download the installer from
the exact tag over HTTPS. Replace `vX.Y.Z` with the tag of your release:

```sh
tag=vX.Y.Z
curl -q --proto '=https' --tlsv1.2 -fO \
    "https://raw.githubusercontent.com/zzwong/rex-ox/refs/tags/$tag/scripts/install-release.sh"
```

Stop if the download fails or returns no script. Do not follow redirects
or pipe the script into a shell. The script itself is unsigned. You trust
GitHub and the project account that controls the tagged source. An edited
release page can direct you to different downloads; use the exact tagged
source above if the notes differ. There is no separate trust source.

Use system Python 3.11 or later with `cryptography`. The verifier needs
writable scratch space that allows executables to run under `/var/tmp`.
Install [Cosign v3.1.6](https://github.com/sigstore/cosign/releases/tag/v3.1.6)
on `PATH` as `cosign`: use `cosign-linux-amd64` on x86-64 and
`cosign-linux-arm64` on AArch64. The installer checks the SHA-256 of the
native Cosign binary and only runs a private copy of the pinned bytes.
Cosign is required for verification, not for running the clients.

### Install a fresh tarball

For either architecture, install `curl` and the clients' system runtime
libraries: Fontconfig, X11 and XCB, xkbcommon, Wayland, EGL and the Vulkan
loader. The installer runs both clients with `--version` before selecting
an install. It needs direct HTTPS access and does not use proxy variables.
On systems with an RPM database, the ownership check needs working
Bubblewrap (`bwrap`). Use bin and data roots with no existing Rex Ox
install, and run as your user:

```sh
sh install-release.sh "$tag"
```

The installer checks the manifest signature, package digest and glibc
floor before installing both clients in `~/.local/bin` (or `REX_OX_BIN`).
It puts the launcher, icons and legal files under `~/.local/share` (or
`XDG_DATA_HOME`). There is no `latest`, update or migration mode. For a
later release, choose different roots or back up and move the existing
install first. See [Check install ownership](building.md#check-install-ownership).

Keep the installer from the exact tag you installed or tried to install.
Use the original bin and data roots. Check status first. Run recovery only
if the first install stopped after preparation:

```sh
sh install-release.sh --status
sh install-release.sh --recover
```

Neither command needs Cosign or a network connection, even after expiry.
A first install has no previous release to roll back to.

### Verify a Sigstore release offline

Download the package, its manifest and `<manifest>.sigstore.json` from
that release. Set `version=${tag#v}`. The table uses `X.Y.Z` for that
version:

| Format | Package | Manifest |
| --- | --- | --- |
| x86-64 tarball | `rex-ox-X.Y.Z-linux-x86_64.tar.gz` | `rex-ox-X.Y.Z-linux-x86_64.manifest-v1.json` |
| AArch64 tarball | `rex-ox-X.Y.Z-linux-aarch64.tar.gz` | `rex-ox-X.Y.Z-linux-aarch64.manifest-v1.json` |
| Fedora 44 x86-64 RPM | `rex-ox-X.Y.Z-1.x86_64.rpm` | `rex-ox-X.Y.Z-linux-x86_64.manifest-v1.json` |
| Ubuntu 24.04 or Debian 13 amd64 package | `rex-ox_X.Y.Z-1_amd64.deb` | `rex-ox-X.Y.Z-linux-amd64.deb-manifest-v1.json` |

Use the installer and prerequisites above. Put the three regular files
in one directory and set `directory` to its absolute path, without
symlinks or `..`. You or root must own the directory, each file and the
parent directories. The files and the download directory must not be
writable by group or others. Any shared writable parent must have the
sticky bit set.
The installer selects the native architecture. `--verify-only` installs
nothing. Verify a tarball before unpacking it:

```sh
sh install-release.sh --verify-only "$tag" "$directory" tar
```

For an RPM or `.deb`, run only the matching block. The package manager opens
the file again. Keep the verified file unchanged until it is installed:

```sh
sh install-release.sh --verify-only "$tag" "$directory" rpm &&
    sudo dnf install "$directory/rex-ox-${version}-1.x86_64.rpm"
```

```sh
sh install-release.sh --verify-only "$tag" "$directory" deb &&
    sudo apt install "$directory/rex-ox_${version}-1_amd64.deb"
```

The package manager can need network access to install dependencies. It
puts both clients under `/usr/bin` and desktop files under `/usr/share`.
A per-user install can still take precedence. Use the package manager for
upgrades and removal.

Verification uses private directories under `/var/tmp`. In a sandbox
without `/var/tmp`, append `--snapshot-dir DIR` after the package kind.
Use an existing private absolute directory with space for Cosign that
allows executables to run. The same path and ownership restrictions
apply. Other users must not be able to replace any path component.

The installer uses its embedded Sigstore root, GitHub Actions issuer and
exact certificate identity for `zzwong/rex-ox`,
`.github/workflows/release-linux.yml` and `refs/tags/vX.Y.Z`. It checks
source repository and owner IDs, the GitHub-hosted runner claim, and the
source commit against the signed manifest. It does not look up the live
tag or download trust files. It requires a Sigstore v0.3 blob bundle with
one Rekor v1 `hashedrekord` 0.0.1 entry, a valid signed entry timestamp
and an inclusion proof with a signed checkpoint. The verifier rejects
Rekor v2 and RFC 3161 material. A tarball proof does not authenticate a
`.deb`; the `.deb` needs its own manifest and proof.

### Check GitHub attestations (optional)

With GitHub CLI 2.102.0 or later, set `package` to the downloaded package
file path. Run these online checks with the same exact `tag`:

```sh
gh release verify-asset "$tag" "$package" --repo zzwong/rex-ox
gh attestation verify "$package" --repo zzwong/rex-ox \
    --signer-workflow zzwong/rex-ox/.github/workflows/release-linux.yml \
    --source-ref "refs/tags/$tag"
```

The first checks the file against the immutable release's attestation.
The second checks build provenance from the release workflow on the
exact source ref and rejects rehearsal refs. Neither replaces the signed
manifest check or authenticates the installer or release notes.

## Expiry, renewal and rotation

This installer stops new installs and verification on 2027-06-01 at
00:00 UTC. The signing trust review expires at the same time. Release
mode requires at least 90 days before the installer cutoff. After expiry,
use a newer release or [build from source](building.md#building). Keep the
original installer for offline status and first install recovery. A
renewed installer does not manage the old install.

Before expiry or a planned signer, workflow or root change, review the
upstream Sigstore trust and signing service configuration. The tagged
verifier does not refresh TUF metadata. `scripts/release/check-proofs.py`
pins `sigstore-trusted-root.json` and `sigstore-signing-config.json` from
`scripts/release/`. The config selects Fulcio v1 and Rekor v1 without a
separate timestamp service. Check the published TUF targets, validity
and pinned Cosign bytes before changing any pin. Update the pinned
workflow identity if its path changes. For renewal, keep these inputs in sync:

- `PRODUCTION_EXPIRES` and the root and verifier pins in
  `scripts/release_verify.py` and `ROOT_REVIEW_EXPIRES` and any changed
  digests in `scripts/release/check-proofs.py`.
- `expires` and any changed identity or root digest in
  `scripts/release/sigstore-discovery-v1.json` and its digest in
  `PRODUCTION_DISCOVERY_BINDING` in `scripts/release_enrollment.py`.
  This binding does not enable public update checks.
- The reviewed recovery digest in `scripts/recovery-pins-v1.txt` if the
  rendered recovery script changes. Add new pins and keep earlier pins.
- The regenerated `scripts/install-release.sh`, expiry in the docs, and
  the notes template in `scripts/release/assemble-draft.py`.

Run a full signed rehearsal on both native targets and qualify the
renewed installer on a new release tag. Publish before the cutoff.
Do not extend expiry locally or take replacement trust inputs from assets.
If a compromise is suspected, stop signing and installing, revoke affected
access, and tell recipients which releases to avoid. Do not recover an
install from known-compromised bytes.

## Limits

- Package qualification covers the environments listed in the release
  notes, including X11 in containers. It does not qualify Wayland,
  hardware rendering, broader distribution support or reproducible builds.
  The measured glibc floor describes the clients. The package managers
  also enforce system dependencies. There is no AArch64 RPM or `.deb`.
- If a release lists the x86-64 tarball, its signed manifest and bundle,
  the [local Nix recipe](../packaging/nix/README.md) can use them as inputs.
  Signed-input and signed-release desktop qualification on NixOS need a
  published release. There is no Nix release attachment or default pin.
- The [Arch recipe](../packaging/arch/README.md) needs repinning and local
  qualification. It is not an Arch release attachment or an AUR package.
  The [local Debian wrapper](../packaging/debian/README.md#local-signed-recipe)
  uses separate OpenSSH inputs, not the public Sigstore bundle. There is no
  Flatpak release attachment or package repository in this workflow.

## Candidate privacy checklist

Run this checklist for source and binary releases, including the history
that you plan to publish:

- Carry the [retained artwork and mark use](package-notices.md#retained-artwork-and-mark-use)
  into the history and release review. History and forge attachments can
  include artwork or data that the candidate tree has since dropped.
- Scan the candidate offline from a clean, detached index. Take paths
  from `git ls-files -z` and read the indexed bytes, including hidden
  files, filenames, binary metadata and archive members. Check for keys,
  tokens, credentialed URLs, private names, paths, endpoints, logs and
  captures. Test the scanner in a scratch index with a key-shaped file
  and a synthetic absolute home path. Both must alert without printing
  their contents.
  `scripts/check-source-archive.py` checks archive paths and pinned asset
  hashes. It does not scan for secrets or identities.
- Scan the selected history offline, including later renamed or deleted
  files. Inspect every reachable tree, commit and annotated tag message,
  plus author, committer and tagger identities for the same categories.
  Review CI configuration separately before any export.
- Keep a private list of findings by category, commit or tag ID, field,
  path, line or archive member, and disposition. Do not include matched
  values or upload the list. Review each exemption for required
  attributions, intentional compatibility identifiers and synthetic
  fixtures with a documented purpose.
- The [loopback TLS fixture](../crates/core/tests/fixtures/tls/README.md)
  has one public test leaf key at
  `crates/core/tests/fixtures/tls/loopback-key.pem`. Verify the chain and
  loopback-only identity offline. Exempt only that exact path and reviewed
  digest. Never install the test root or reuse the key.
- If a match could be a real credential, stop. Report its type and location
  privately so the operator can revoke or rotate it. Do not try credentials
  or contact example hosts. Deleting text does not revoke credentials.
  Remove or rewrite affected commits and tags before pushing.
