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
`## [Unreleased]` section above it. The release workflow uses the dated
section for **What's new** and stops if that section is missing or empty.
Merge that change before tagging.

## Source releases

`v1.0.0` is source only and must stay that way. For a source-only release,
review the commit and selected history using the
[candidate privacy checklist](#candidate-privacy-checklist). Make the
archive with `git archive` from the exact tag, as in
[Build from an archive](building.md#build-from-an-archive). Do not archive a
working directory. Source releases do not use the
**Linux release candidate** workflow.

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

Use the [**Linux release candidate**][release-workflow] workflow in
`zzwong/rex-ox`. Pushing a tag runs CI only. Dispatch the workflow
explicitly on the tag to build a candidate. It never publishes a release.

[release-workflow]: ../.github/workflows/release-linux.yml

- Protect `main`. Add tag rulesets for `rehearsal-linux-*` and `v*` that
  restrict creation, updates and deletion. Limit who can create tags to
  people who can release reviewed code. Do not give a branch the same
  name as a release or rehearsal tag, or a tag the same name as `main`.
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
  The release workflow has no signing key or release secret. The package
  repositories have one, set up in
  [Package repositories](#package-repositories).
- Before any `release` dispatch, turn on **Enable release immutability**
  under **Settings > General > Releases** in the repository. With
  authenticated GitHub CLI access, require this read-only check to return
  `true`. Use GitHub CLI 2.102.0 or later for the verification commands in
  this guide.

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
| `ENABLE_RELEASE_SIGNING` | For the release after a full signed rehearsal passes with the same `.github/`, `scripts/release/`, and `scripts/install-release.sh` as the release commit. |
| `ENABLE_BINARY_DRAFTS` | For the release after the full signed rehearsal passes and `release-draft` is configured. Set it before dispatch. |

Actions artifact uploads count as distribution. Record the review of the
exact candidate and its [package notices](package-notices.md) before
setting `LINUX_CANDIDATE_PUBLIC_REF`. A passing build or a package's
licence metadata does not grant redistribution rights. Without a matching
`LINUX_CANDIDATE_PUBLIC_REF`, a rehearsal can build and test but stops
before the package uploads. Release mode stops before building. Clear all
four variables when finished.

### What approval protects

GitHub pauses the signing and draft jobs at separate environment gates.
You approve manifest bytes first and the proposed notes and attachment
inventory later. Jobs check the configured reviewer and tag policy; GitHub
enforces the deployment approval. The workflow checks run and attempt
bindings. Approval history alone does not bind an approval to an attempt,
so review the summary for the exact pending attempt. To approve from that
run, open **Review deployments**, select the job's environment and choose
**Approve and deploy**.

This is a review pause for one account, not a separate person's approval.
It does not protect against a compromised maintainer account, changed
repository controls, or unreviewed workflow code allowed to run at a tag.
The recipient checks which workflow signed the manifests and which source
commit it claimed. Verification does not inspect workflow contents or
check deployment approvals. The draft job has `contents: write`
because GitHub does not offer a draft-only token. The reviewed workflow
limits its use of that token to creating and auditing one draft. Do not
run with another release writer active for the same tag.

## Rehearse the release

Keep production signing and drafts disabled until this rehearsal passes.
Use a reviewed commit on protected `main` with a workspace version newer
than the shared Debian upgrade baseline in
`scripts/release/deb-baseline-v2.json`. Source admission refuses versions
at or below this pin. Use a new protected `rehearsal-linux-<digits>` tag
with a suffix of 1 to 64 digits. Set `tag` to that tag and `sha` to the
reviewed full lowercase commit SHA.

1. Check `CHANGELOG.md` before tagging. Include a nonempty `## [X.Y.Z]`
   section for the workspace version. Source admission checks this
   section before the workflow builds or signs packages. Use only
   `### Added`, `### Changed`, `### Fixed`, `### Removed`,
   `### Deprecated` or `### Security` as subheadings. Use Markdown
   instead of raw HTML. HTML comments are allowed.

   Review the installer and its inputs. From the reviewed checkout, set
   `output` to a new path in a private directory and run:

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
3. Set `LINUX_CANDIDATE_PUBLIC_REF` to `refs/tags/$tag@$sha` and set
   `ENABLE_REHEARSAL_SIGNING` to `true`. Dispatch
   **Linux release candidate** on the tag itself:

   ```sh
   gh workflow run release-linux.yml --repo zzwong/rex-ox --ref "$tag" \
       -f mode=rehearse -f sha="$sha"
   ```
4. Complete the [signing review](#review-the-build-and-approve-signing).
   Check the emitted bundle format and require verification of all four
   proofs. If signing fails, check the log and, if present, the five-day
   `unverified-rehearsal-bundles-<sha>-attempt-<N>` diagnostic artifact.
   It is not a release proof. If the bundle format changes, stop and
   qualify support on both native targets before enabling release signing.
5. Require **Verify signed release inventory** to show the proposed notes
   and all 20 attachments. Require **Qualify the native x86-64 recipient**,
   **Qualify the native AArch64 recipient**, and
   **Report complete release installer rehearsal** to pass for the same
   inventory and attempt. Both native jobs check the committed installer
   against a fresh render. They verify local packages and install the
   native tarball with no external network, using a local download stand-in.
   The rehearsal uses a test adapter for its signatures and checks that
   the unmodified production verification rejects them. It cannot
   authenticate a version tag and does not create a release or a draft.
6. Before enabling production signing, check the proofs offline on clean
   x86-64 and AArch64 systems with networking disabled. Use the reviewed
   source, system Python, and the
   [pinned Cosign](#installing-a-binary-release). Download the unsigned
   manifest artifact and verified proof artifact. Set `manifests` to a
   directory containing only the four manifests and `proofs` to another
   containing only their four bundles. Set `version` from the reviewed
   workspace and use the `tag` and `sha` you dispatched:

   ```sh
   /usr/bin/python3 -I -B scripts/release/check-proofs.py verify \
       rehearse "$tag" "$version" "$sha" "$manifests" "$proofs"
   ```

   This checks the proofs against the reviewed ref and commit. A rehearsal
   proof does not authorize a public package.
7. Delete `ENABLE_REHEARSAL_SIGNING` and `LINUX_CANDIDATE_PUBLIC_REF` when
   the rehearsal ends, before you set up the release:

   ```sh
   gh variable delete ENABLE_REHEARSAL_SIGNING --repo zzwong/rex-ox
   gh variable delete LINUX_CANDIDATE_PUBLIC_REF --repo zzwong/rex-ox
   ```

### Review the build and approve signing

Use this review in both modes:

1. Check that `package-x86_64` and `package-aarch64` built fresh on native
   Ubuntu 24.04 runners and finished in the same attempt. Each job tests
   the native tarball and wraps those same clients in the RPM and `.deb`.
   Both tarballs exercise Rex Server 1.0.1 at r31. AArch64 also tests with
   a client cap at r20. On Fedora 44, the RPM check installs the package,
   runs both clients against Rex Server 1.0.1 and removes the package.
   On each architecture, the Debian gate requires a fresh install and an
   upgrade on Ubuntu 24.04 and Debian 13, plus an Ubuntu regression check.
   Each package job fetches its baseline tarball and `.deb` and verifies
   their signed manifests and bundles offline with pinned native Cosign
   and Sigstore trust.

   Check both `qualification.json` records against
   `scripts/release/deb-baseline-v2.json`. Require the same pinned tag and
   full commit in both baselines and the pinned `.deb` and tarball names
   and digests for each architecture. Require all four rows and the
   Ubuntu regression to pass in each record. The records bind the
   candidate tarball and `.deb` digests to the install and upgrade rows.
2. Review **Verify packages and prepare unsigned manifests**. Check the
   tag, full source and workflow SHAs, tag CI and build attempts, qualifying
   jobs, artifact IDs and the four manifest SHA-256 digests. Each package
   handoff binds the source, attempts and file digests in a receipt,
   including the digest of its `qualification.json`.
3. Approve **Approve and sign the four manifests** only for that run
   attempt and those digests. The job rechecks the inputs, signs the
   exact manifest bytes with GitHub Actions OIDC and Sigstore's public
   transparency log, then verifies the proofs with pinned trust. It
   attests build provenance for the six package digests from the verified
   manifests. It does not download or rebuild the packages.

If a job fails or an artifact expires, do not combine attempts or rerun
signing alone. Start a new dispatch and review and approve again. If tag
CI was rerun, wait for both jobs to pass on its new current attempt before
that dispatch. If the source changes, use a new tag; for a version tag,
choose a new version. When `LINUX_CANDIDATE_PUBLIC_REF` matches the
candidate, a failed build can leave Debian failure logs in
`linux-<arch>-debian-failure-attempt-<N>` for five days.

If the baseline download or verification fails, the build stops. The
workflow does not fall back to a baseline built from source.

The receipts and manifests keep their v1 formats. Both candidate receipts
now require a tarball, RPM, `.deb` and Debian qualification record. The
arm64 `.deb` uses its own Debian manifest. The AArch64 RPM uses the
AArch64 tarball manifest, which now lists both packages. The workflow
checks that each Debian manifest names the SHA-256 of the matching tarball.
The exact-tag installer can still read older, signed AArch64 manifests
that list only the tarball.

## Publish a signed binary release

Use a new exact version tag on the reviewed commit on protected `main`.
Never run this procedure on `v1.0.0`. Before tagging, repeat the
installer check in [Rehearse the release](#rehearse-the-release). Merge the
release change from [Choosing the version](#choosing-the-version) first.
Set `tag` to the exact `vX.Y.Z` and `sha` to the reviewed full lowercase
commit SHA. Before pushing the tag, check that the commit is on `main`
and that its workspace version matches the tag:

```sh
git fetch origin main &&
    git merge-base --is-ancestor "$sha" origin/main &&
    git show "$sha:Cargo.toml" | grep -m1 '^version = '
```

Stop if a command fails or the reported version differs from `${tag#v}`.
Set `rehearsal_sha` to the commit that passed the full signed rehearsal.
Require this comparison to show no changes before proceeding:

```sh
git diff --exit-code "$rehearsal_sha" "$sha" -- \
    .github/ scripts/release/ scripts/install-release.sh
```

1. Complete the privacy and redistribution reviews. Create and push the
   tag with the two Git commands in the rehearsal procedure. Wait for
   `checks` and `dependencies` on the current tag CI attempt. Confirm
   release immutability is enabled. Set `LINUX_CANDIDATE_PUBLIC_REF` to
   `refs/tags/$tag@$sha`, `ENABLE_RELEASE_SIGNING` to `true`, and
   `ENABLE_BINARY_DRAFTS` to `true`. Dispatch **Linux release candidate**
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
   Each recipient verifies its native tarball, RPM and `.deb`, then
   installs the tarball from the local handoff with networking disabled.
   The package jobs cover RPM and `.deb` installs. Approve **Approve and
   create a Linux release draft** only after both recipient jobs pass.
4. Wait for successful read-back before opening the draft. The job
   downloads and hashes all 20 attachments by ID. The attachment set is
   two tarballs, two RPMs, two `.deb` packages, six single-package checksum
   files, four manifests and four Sigstore bundles. GitHub's source
   links are separate. The draft has no installer, receipts or build
   evidence.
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

   Require `true`. Only the maintainer chooses **Publish release**. The
   Pages workflow deploys the one-line installer from the published tag
   and the package repositories when that release is the latest. To
   deploy manually, run **Publish installer to GitHub Pages** from `main`.
   It uses the latest release's tag, or `main` if that tag has no
   installer. Each run waits for you to
   [approve the deployment](#approve-a-pages-deployment).
7. Check the published release by tag:

   ```sh
   gh api "repos/zzwong/rex-ox/releases/tags/$tag" --jq .immutable
   gh release verify "$tag" --repo zzwong/rex-ox
   ```

   Require `true` and a successful verification. Open the release page
   without signing in and check the asset list, tagged installer URL and
   download instructions. On clean x86-64 and AArch64 systems without
   GitHub credentials, download the installer from the tag and run
   `sh install-release.sh "$tag"` into empty roots. Then run
   `sh install-release.sh --status` with the same roots. On each
   architecture, also download the native RPM and `.deb` with their
   manifests and bundles and run
   the [offline verification checks](#verify-a-sigstore-release-offline)
   without installing the packages. Hold the announcement if any check
   fails. GitHub's release attestation covers the tag and assets, not the
   editable release notes or the installer downloaded separately.
8. After these checks pass, delete the release variables:

   ```sh
   gh variable delete ENABLE_RELEASE_SIGNING --repo zzwong/rex-ox
   gh variable delete ENABLE_BINARY_DRAFTS --repo zzwong/rex-ox
   gh variable delete LINUX_CANDIDATE_PUBLIC_REF --repo zzwong/rex-ox
   ```
9. Move the amd64 and arm64 Debian upgrade baselines to the same
   published release in a separate pull request. Work on a branch whose
   workspace version is already newer than the release. Set `tag` to the
   published `vX.Y.Z` tag as above. Peel the tag to its full commit SHA.
   Stop if any command fails.

   ```sh
   git fetch origin tag "$tag" &&
       git --no-replace-objects rev-parse --verify "refs/tags/$tag^{commit}"
   ```

   Download the manifests from that tag and print the names and digests:

   ```sh
   scratch=$(mktemp -d /var/tmp/rex-deb-pin.XXXXXX)
   (
       set -eu
       prefix="rex-ox-${tag#v}-linux"
       for deb_arch in amd64 arm64; do
           case "$deb_arch" in
               amd64) arch=x86_64 ;;
               arm64) arch=aarch64 ;;
           esac
           deb_manifest="$prefix-$deb_arch.deb-manifest-v1.json"
           tar_manifest="$prefix-$arch.manifest-v1.json"
           gh release download "$tag" --repo zzwong/rex-ox \
               --dir "$scratch" --pattern "$deb_manifest" \
               --pattern "$tar_manifest"
           printf '%s (Debian package, then tarball):\n' "$deb_arch"
           jq -er '.asset | [.name, .sha256] | @tsv' \
               "$scratch/$deb_manifest"
           jq -er '.assets[] | select(.kind == "tar")
               | [.name, .sha256] | @tsv' "$scratch/$tar_manifest"
       done
   )
   ```

   Update `scripts/release/deb-baseline-v2.json`. Set the top-level `tag`
   and `commit` from the tag and the peeled SHA. In each of `amd64` and
   `arm64`, set `deb` and `deb_sha256` from the Debian manifest's
   `asset.name` and `asset.sha256`. Set `tar` and `tar_sha256` from `name`
   and `sha256` on the matching tarball manifest's `kind: tar` entry in
   `assets`. Do not use the checksum files as pin sources.

   From the updated checkout, verify both sets of pins with the new
   workspace version. Use an x86-64 or AArch64 host with system Python.
   The fetch command uses pinned Cosign for the host architecture to
   verify either package architecture. It checks the signed manifests,
   their bundles, the archive bytes and the peeled tag.

   ```sh
   next_version=$(scripts/package-linux.sh --version)
   (
       set -eu
       for deb_arch in amd64 arm64; do
           mkdir -m 700 "$scratch/$deb_arch"
           /usr/bin/python3 -I -B scripts/release/deb_baseline.py fetch \
               --arch "$deb_arch" "$next_version" "$scratch/$deb_arch"
       done
   )
   ```

   After both checks pass, remove the scratch directory with
   `rm -rf -- "$scratch"`. Run a new release rehearsal from a commit
   with the updated pins, a newer workspace version and the required
   `CHANGELOG.md` section for that version.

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

## Package repositories

**Publish installer to GitHub Pages** deploys the one-line installer and
the signed APT and DNF repositories together to
`https://zzwong.github.io/rex-ox`. It runs when you publish a release that
is the latest release, or when you dispatch it on `main`. Every run waits
for your approval before anything is deployed, including a run that only
redeploys the installer.

The workflow has four jobs:

1. `stage` has no secrets. It checks that the archive certificate matches
   `scripts/repo/config.json` and that `repo-sign` is an approval gate.
   It selects the newest three releases at or above `floor` in
   `config.json`, skipping withdrawn releases and any release newer than
   the one GitHub marks as latest. It downloads their packages, manifests
   and bundles, verifies each with pinned Cosign and builds the unsigned
   `apt/` and `rpm/` trees. Its job summary lists everything you approve.
2. **Approve and sign the repository indexes** (`sign-repo`) runs in the
   `repo-sign` environment. It downloads only `Release` and the two
   `repomd.xml` files, by artifact ID and digest. It rechecks their SHA-256
   against the summary, signs them with the `REPO_SIGNING_SUBKEY` secret
   and verifies the signatures against the committed certificate.
3. **Add the signatures to the site** (`assemble`) has no secrets. It adds
   `InRelease`, `Release.gpg` and both `repomd.xml.asc` files, verifies
   them again and uploads the Pages artifact.
4. `deploy` checks that the staged release is still the latest and
   deploys.

`stage` takes `scripts/repo/`, `config.json` and the certificate from the
workflow's own commit, and the installer from the latest release's tag. A
`main` dispatch can therefore publish a repository change before a tag
carries it. Packages are the release assets byte for byte. RPMs are not
signed; `repomd.xml.asc` covers their SHA-256 digests, so the `.repo`
file sets `repo_gpgcheck=1` and `gpgcheck=0`.

The repository never serves a release newer than GitHub's latest release.
Marking a release as latest later does not start the workflow. Dispatch
it on `main` to add that release.

Until `packaging/repo/rex-ox-archive-key.asc` and its fingerprint in
`config.json` are committed, every run stops in `stage` and the live site
stays as it is.

Once the repositories are live, tag every release on a commit that
carries this workflow. A release runs `pages.yml` as it is at the tag's
commit. Older versions of the workflow deploy only the installer, with no
approval, and that deployment removes `apt/` and `rpm/` from the site.

### Rehearse the repositories

**Rehearse the package repositories** builds and signs the repository the
way **Publish installer to GitHub Pages** does, with a key it creates for
the run and then discards. It never deploys. It runs only when you
dispatch it. Any branch works, so you can rehearse a change to
`scripts/repo/` before merging it:

```sh
gh workflow run repo-rehearse.yml --repo zzwong/rex-ox --ref main
```

A new dispatch on the same branch cancels a rehearsal that is still
running. Rehearsals never wait for, or hold up, a Pages publication.

The `rehearse` job selects and downloads the same releases as `stage`,
verifies them with pinned Cosign and builds the `apt/` and `rpm/` trees.
`scripts/test-workflows.py` requires those steps to match `pages.yml`
line for line, except that the site gets the throwaway certificate. The
job then signs `Release` and both `repomd.xml` files with
`sign-repo.py --test-key`, deletes the secret subkey and verifies the
signatures on the site.

`sign-repo.py verify` can refuse a valid `InRelease` that a differently
patched GnuPG build signed, because builds disagree on whether the
extracted text keeps its trailing newline. Signing and verifying on one
machine, as both workflows do, avoids this.

The workflow cannot reach `repo-sign` or `REPO_SIGNING_SUBKEY`. It has
no `environment:`, names no secret, and both jobs have only
`contents: read`. The same test checks this and that, across all
workflows, only the signing job in `pages.yml` names the environment or
the secret.

The job uploads the signed site as the `repo-rehearsal-<attempt>`
artifact, kept for five days. It holds `apt/`, `rpm/`, `install.sh`,
`index.html`, the setup files and the throwaway public certificate as
`rex-ox-archive-key.asc`. The job summary shows the file table that
`stage` shows, and the throwaway fingerprint.

The `upgrades` job then runs the container matrix on native x86-64 and
AArch64 runners, once with synthetic packages and once with the rehearsed
site. Its summary holds both result tables.

The rehearsal serves only published releases. It cannot add an unpublished
candidate from **Linux release candidate**, because the rehearsal proofs of
a candidate are not production proofs and `build-repo.py` refuses them. The
upgrade cases therefore use synthetic packages.

### Test enrolment and upgrades in containers

`scripts/test-repo-upgrades.py` serves a signed repository on loopback and
runs `apt` and `dnf` against it in rootless Podman containers of
Debian 13, Ubuntu 24.04 and Fedora 44, for your machine's architecture.
The images are pinned by digest, to the same digests the package checks
use. You need rootless Podman, GnuPG and network access to pull the
images. Run it from the root of a clone:

```sh
python3 -I -B scripts/test-repo-upgrades.py
```

By default it builds two generations of the repository from synthetic
packages with no dependencies, versions 9.1.0 and 9.2.0. It uses
`build-repo.py` with only the Cosign calls stubbed, as the offline tests
do, and signs with `sign-repo.py --test-key`. The DNF metadata points at
the local server instead of GitHub Releases. Building needs `dpkg-deb`,
`rpmbuild` and `createrepo_c`. Without them, the script builds in the
pinned Fedora image, which installs them from the Fedora mirrors. The test
containers use no distribution mirror.

Each case starts a new container, copies in the committed
`rex-ox.sources` or `rex-ox.repo` with the URL changed to the local
server, and puts the key in `/etc/apt/keyrings` or `/etc/pki/rpm-gpg`.
The cases check that:

- A fresh enrolment installs 9.1.0, and `apt-get upgrade` or
  `dnf upgrade` then installs 9.2.0.
- `apt-get update` and `dnf makecache` succeed with signature checks on.
- The client refuses the repository when it pins another key, when
  `InRelease` or `repomd.xml` was edited after signing, when `Packages`
  or `primary.xml` was edited, and when the signatures are missing.
- The install fails when a package answers 404 or its bytes were edited.
- When every package URL answers with a 302 redirect to another path,
  both clients follow it and install, and they refuse an edited package
  at the redirect target.
- `apt` refuses a `Release` dated a year ahead.
- After the client has seen 9.2.0, the server returns the older,
  correctly signed generation. The case passes when `apt-get update` or
  `dnf makecache` succeeds and `apt-get upgrade` or `dnf upgrade` keeps
  9.2.0 installed. The repository has no `Valid-Until`, so neither client
  refuses the older index. What each client does with it appears as a note
  under the table: `apt` keeps its newer index, while `dnf` accepts the
  older metadata, and `dnf distro-sync` would downgrade to 9.1.0. A
  client that starts refusing the older index still passes.

Fedora sets `skip_if_unavailable=True`, which lets `dnf makecache` skip
a repository it cannot verify and exit 0. Every `dnf` command in the
cases passes `--setopt=rex-ox.skip_if_unavailable=False`, so a bad or
missing signature fails `dnf makecache`, and the cases check its exit
status and the reason it prints.

The redirect cases use an HTTP 302 on the same loopback server. They do
not cover a redirect to another host over HTTPS, as GitHub Releases sends.
Only `dnf` in the `--tree` mode below follows that kind of redirect, when
it downloads the RPMs from GitHub Releases.

The script prints a table of cases by distribution and exits non-zero if
any case fails. `--distro` limits the run to one distribution,
`--results FILE` also writes the table to a file, and `--keep` keeps the
case logs.

To test a rehearsed site with the real packages, download the artifact of
a rehearsal run into a new directory and pass it with `--tree`:

```sh
gh run download "$run" --repo zzwong/rex-ox \
    --name repo-rehearsal-1 --dir "$site"
python3 -I -B scripts/test-repo-upgrades.py --tree "$site"
```

This runs the enrolment, install, signature and package cases against the
releases in the site. The containers install dependencies from their
distribution mirrors. `dnf` downloads the RPMs from GitHub Releases, as
the published repository directs, so the 404, edited-package and redirect
cases run for `apt` only. Upgrades from a real release need two
published releases at or above `floor`.

`scripts/check.sh` runs the offline tests: `scripts/test-package-repo.py`
covers the server, the edits and the case list of the container script, and
`scripts/test-workflows.py` covers the rehearsal workflow. CI does not
run the container matrix. It runs only in a dispatched rehearsal or on
your machine.

The cases were checked with apt 3.0.4 on Debian 13, apt 2.8.4 on Ubuntu
24.04 and dnf5 5.4.6 on Fedora 44, all on x86-64.

### Set up the repo-sign environment

Create the environment before the key ceremony, because the subkey secret
is stored in it. With authenticated GitHub CLI access as the maintainer,
run:

```sh
reviewer=$(gh api user --jq .id)
gh api --method PUT repos/zzwong/rex-ox/environments/repo-sign \
    --input - <<EOF
{"wait_timer": 0, "prevent_self_review": false,
 "reviewers": [{"type": "User", "id": $reviewer}],
 "can_admins_bypass": false,
 "deployment_branch_policy":
   {"protected_branches": false, "custom_branch_policies": true}}
EOF
gh api --method POST \
    repos/zzwong/rex-ox/environments/repo-sign/deployment-branch-policies \
    -f name=main -f type=branch
gh api --method POST \
    repos/zzwong/rex-ox/environments/repo-sign/deployment-branch-policies \
    -f name='v*' -f type=tag
```

This gives `repo-sign` one required reviewer, no administrator bypass and
two deployment refs: the branch `main` and tags matching `v*`. Check the
result with the same test the workflow runs:

```sh
GH_TOKEN=$(gh auth token) bash scripts/repo/check-environment.sh
```

It must report that `repo-sign` requires approval from one reviewer. If
it refuses, fix the rule it names under **Settings > Environments**.
GitHub's published schema for the `PUT` request does not list
`can_admins_bypass`. If the check asks for no administrator bypass, open
`repo-sign` there, turn off **Allow administrators to bypass configured
protection rules** and run the check again.

Leave **Prevent self-review** off so you can dispatch and approve. Do not
add `REPO_SIGNING_SUBKEY` anywhere else. Repository and organization
secrets would reach jobs that skip the approval.

### Create the archive key

The archive key is an OpenPGP v4 key with an Ed25519 primary key that only
certifies and one Ed25519 signing subkey. Neither expires: no package
script refreshes the key on enrolled machines, so an expiry date would
break `apt update` and `dnf` on all of them at once. The primary key stays
offline. Only the subkey, without a passphrase, goes to GitHub.

You need a trusted Linux machine with GnuPG 2.4 and Python 3, a clone of
`zzwong/rex-ox` at `main`, two encrypted USB drives and a new password
manager entry for the key's passphrase. Run every command from the root of
the clone, in one shell. Disconnect the machine from the network before
step 1 and keep it offline until step 6.

1. Make a private working directory in RAM with its own GnuPG home:

   ```sh
   umask 077
   ceremony=$(mktemp -d /dev/shm/rex-ox-archive-key.XXXXXX)
   export GNUPGHOME="$ceremony/gnupg"
   mkdir -- "$GNUPGHOME"
   ```

2. Create the primary key and the signing subkey. They have no passphrase
   until step 4 and exist only in RAM until then.

   ```sh
   gpg --batch --pinentry-mode loopback --passphrase '' \
       --quick-gen-key 'Rex Ox Archive Signing Key' ed25519 cert never
   fpr=$(gpg --with-colons --list-keys |
       awk -F: '$1 == "fpr" { print $10; exit }')
   gpg --batch --pinentry-mode loopback --passphrase '' \
       --quick-add-key "$fpr" ed25519 sign never
   gpg --list-keys --with-subkey-fingerprints "$fpr"
   ```

   The listing must show one `pub ed25519` line ending in `[C]` and one
   `sub ed25519` line ending in `[S]`, and neither may show `expires`.
   Write down the 40-character fingerprint under `pub`. It is `$fpr`.

3. Export the public certificate and the signing subkey that is not
   revoked, then check both:

   ```sh
   sub=$(gpg --with-colons --list-keys "$fpr" |
       awk -F: '$1 == "sub" { valid = $2 != "r" && $12 ~ /s/ }
           $1 == "fpr" && valid { print $10; valid = 0 }')
   gpg --armor --export "$fpr" > "$ceremony/rex-ox-archive-key.asc"
   gpg --armor --export-secret-subkeys "$sub!" \
       > "$ceremony/subkey-secret.asc"
   gpg --list-packets "$ceremony/rex-ox-archive-key.asc" |
       grep -c 'version 4, algo 22,'
   gpg --list-packets "$ceremony/subkey-secret.asc" |
       grep -c '^:secret sub key packet:'
   check="$ceremony/check"
   for index in apt/dists/stable/Release \
       rpm/x86_64/repodata/repomd.xml rpm/aarch64/repodata/repomd.xml; do
       mkdir -p -- "$check/$(dirname -- "$index")"
       printf 'Rex Ox archive key check\n' > "$check/$index"
   done
   python3 -I -B scripts/repo/sign-repo.py digests "$check" \
       > "$ceremony/check.sha256"
   TMPDIR=$ceremony python3 -I -B scripts/repo/sign-repo.py sign \
       --test-key --certificate "$ceremony/rex-ox-archive-key.asc" \
       --fingerprint "$fpr" --secret-key "$ceremony/subkey-secret.asc" \
       --expect "$ceremony/check.sha256" "$check"
   ```

   The first `grep` count is the number of keys in the certificate: `2`
   for a new key and one more for each subkey rotation. Every key must be
   a version 4 Ed25519 key. The second count must be `1`: the export
   holds only the current signing subkey. The last command must print
   `Signed and verified` with the three index paths. It runs the checks
   the signing job runs: the export holds no primary secret key, needs no
   passphrase and signs as the certificate's key.

4. Protect the key with a passphrase and export the full secret key for
   the backups:

   ```sh
   gpg --pinentry-mode loopback --passwd "$fpr"
   gpg --pinentry-mode loopback --armor --export-secret-keys "$fpr" \
       > "$ceremony/archive-key-secret.asc"
   ```

   `--passwd` asks for the new passphrase once for each key. Type the same
   passphrase each time and save it in the password manager entry. The
   export asks for it again. If the export refuses the passphrase, `gpg`
   prints `error receiving key from agent: Bad passphrase - skipped` and
   `nothing exported`. Remove `$ceremony` and start again at step 1.

   For each of the two drives, mount it and set `backup` to a path on it
   that does not exist yet, then run:

   ```sh
   mkdir -- "$backup"
   cp -- "$ceremony/archive-key-secret.asc" \
       "$GNUPGHOME/openpgp-revocs.d/$fpr.rev" \
       "$ceremony/rex-ox-archive-key.asc" "$backup/"
   printf '%s\n' "$fpr" > "$backup/fingerprint.txt"
   ```

   Unmount the drive before you mount the next one. `$fpr.rev` is the
   revocation certificate GnuPG made in step 2. Keep a third copy of it
   apart from the drives, for example on paper, so you can revoke the key
   even if both drives are lost.

5. Remove the primary key from the machine:

   ```sh
   gpgconf --kill gpg-agent
   rm -rf -- "$GNUPGHOME" "$check" "$ceremony/archive-key-secret.asc" \
       "$ceremony/check.sha256"
   ```

   Only `rex-ox-archive-key.asc` and `subkey-secret.asc` remain.

6. Reconnect the machine. Store the subkey as the environment secret, copy
   the certificate into the clone and remove the working directory:

   ```sh
   gh secret set REPO_SIGNING_SUBKEY --env repo-sign --repo zzwong/rex-ox \
       < "$ceremony/subkey-secret.asc"
   mkdir -p packaging/repo
   cp -- "$ceremony/rex-ox-archive-key.asc" packaging/repo/
   rm -rf -- "$ceremony"
   unset GNUPGHOME
   ```

None of these commands print secret key material. The passphrase prompts
come from `gpg` itself.

### Commit the archive certificate

In the same clone and shell, pin the fingerprint and run the checks on a
new branch. If you start a new shell, set `fpr` to the fingerprint you
wrote down.

```sh
git switch -c pin-archive-key
pin="\"archive_key_fingerprint\": \"$fpr\""
sed -i "s/\"archive_key_fingerprint\": null/$pin/" scripts/repo/config.json
python3 -I -B scripts/repo/sign-repo.py fingerprint
python3 -I -B scripts/test-package-repo.py
git add packaging/repo/rex-ox-archive-key.asc scripts/repo/config.json
git commit -m 'Pin the package repository archive key'
```

`sign-repo.py fingerprint` must print the fingerprint you wrote down, and
the tests must pass. Open a pull request with the commit. After it merges,
dispatch the workflow on `main` and approve it as described below:

```sh
gh workflow run pages.yml --repo zzwong/rex-ox --ref main
```

### Approve a Pages deployment

Every run pauses at **Approve and sign the repository indexes**. Open the
run's summary for the pending attempt and check the
**Pages deployment for review** section of the `stage` job:

- The run is a **Publish installer to GitHub Pages** run that you started,
  by publishing the release you expect or by dispatching on `main`. The
  run's ref is that release's tag or `main`. Reject any other run.
- **Installer** names where `scripts/install.sh` came from. A release run
  shows the commit the release tag points to. A dispatch shows
  `refs/tags/` and the latest release's tag, or the `main` commit if that
  tag has no `scripts/install.sh`. Set `ref` to the value shown. The
  SHA-256 must match `git show "$ref:scripts/install.sh" | sha256sum`.
- **Latest release** is the release you expect. **Repository tree for**
  lists the releases you expect to serve, and no withdrawn release.
- **Archive key fingerprint** matches `fingerprint.txt` on the backup
  drives.
- **Release Date and DNF revision** is not earlier than the `Date` line
  the live site serves. apt keeps its old index without an error when
  `Date` moves back. The first publication has no live value. Check it
  with:

  ```sh
  curl -fsSL https://zzwong.github.io/rex-ox/apt/dists/stable/Release |
      grep '^Date:'
  ```

- The file table holds only `apt/` and `rpm/` paths. Each `.deb` in
  `apt/pool/` has the SHA-256 that its release lists for it. With `tag`
  set to that release, print the release's digests:

  ```sh
  gh api "repos/zzwong/rex-ox/releases/tags/$tag" \
      --jq '.assets[] | [.name, .digest] | @tsv'
  ```

The site also gets `install.sh`, `index.html`, the archive certificate and
the `rex-ox.sources` and `rex-ox.repo` setup files from
`packaging/repo/` in the workflow's commit.

To approve, open **Review deployments**, select `repo-sign` and choose
**Approve and deploy**. If anything differs, reject the deployment.
Nothing is deployed and the live site stays as it is. Approve within seven
days: the staged artifacts expire after that, and the run must be started
again. Reject a run you will not approve instead of leaving it waiting.
A waiting run holds the `github-pages` concurrency group for up to 30
days, and later runs queue behind it.

### Archive key custody and revocation

- The primary secret key exists only on the two backup drives, protected
  by the passphrase in the password manager. Never copy it to a machine
  with network access.
- The signing subkey exists only as `REPO_SIGNING_SUBKEY` in `repo-sign`.
  GitHub never shows it again. Anyone who holds it and can also change
  what Pages serves can serve any package to repository users.
- The revocation certificate is on both drives and in the third copy.

Enrolled machines keep the certificate they were given and never refresh
it, so revoking a key does not reach them. Revocation stops new trust in
the key. Replacing the key on enrolled machines needs the user to rerun
the installer or the manual setup commands.

If the subkey leaks, or you lose the secret:

1. Delete the secret so no further run can sign:

   ```sh
   gh secret delete REPO_SIGNING_SUBKEY --env repo-sign \
       --repo zzwong/rex-ox
   ```

2. On the offline machine, repeat step 1 of
   [Create the archive key](#create-the-archive-key). Set `backup` to the
   backup directory on one drive. Import the backup and its revocation
   certificate, remove the passphrase and list the keys:

   ```sh
   gpg --pinentry-mode loopback --import "$backup/archive-key-secret.asc"
   fpr=$(cat -- "$backup/fingerprint.txt")
   mkdir -- "$GNUPGHOME/openpgp-revocs.d"
   cp -- "$backup/$fpr.rev" "$GNUPGHOME/openpgp-revocs.d/"
   gpg --pinentry-mode loopback --passwd "$fpr"
   gpg --list-keys --with-subkey-fingerprints "$fpr"
   ```

   The import asks for the passphrase. `--passwd` asks for it again, then
   for a new passphrase once for each key: press Enter at each of those
   prompts to leave the keys without one. Set `old` to the fingerprint
   under the `sub` line, then revoke that subkey and add a new one:

   ```sh
   gpg --edit-key "$fpr" "key $old" revkey save
   gpg --batch --pinentry-mode loopback --passphrase '' \
       --quick-add-key "$fpr" ed25519 sign never
   ```

   Answer `y` to revoke, choose reason `1` (key has been compromised) or
   `3` (key is no longer used), press Enter at the description prompt and
   answer `y` again. Then continue from step 3 of
   [Create the archive key](#create-the-archive-key) to the end, with new
   `backup` paths. The new backups replace the old ones.
3. The primary fingerprint stays the same. In the pull request that
   commits the new certificate, `config.json` does not change. Dispatch
   the workflow on `main` and approve it.
4. Publish the advisory below. Machines enrolled before the change fail
   to verify the repository until the user follows it.

If the primary key leaks, or both drives and the passphrase are lost, the
fingerprint changes. Delete the secret, run the full key ceremony and
commit the new certificate and fingerprint. Update every copy of the
certificate that the installer embeds. To attach the revoked old
certificate to the advisory, set `backup` to the old backup directory and
run:

```sh
export GNUPGHOME="$(mktemp -d)"
fpr=$(cat -- "$backup/fingerprint.txt")
gpg --import "$backup/rex-ox-archive-key.asc"
sed 's/^:-----BEGIN/-----BEGIN/' "$backup/$fpr.rev" | gpg --import
gpg --armor --export "$fpr" > revoked-archive-key.asc
gpgconf --kill gpg-agent
rm -rf -- "$GNUPGHOME"
unset GNUPGHOME
```

Advisory text, with the date, the reason and the key's current fingerprint
filled in. Its update steps assume that `install.sh --update` and the
README's manual setup install the archive key. Check that both do before
you publish it, and change the steps if they do not.

> **Rex Ox package repository key replaced.** On DATE we replaced the key
> that signs the Rex Ox APT and DNF repositories because REASON. Until you
> update the key, `apt update` and `dnf` report a signature error for the
> Rex Ox repository and stop installing Rex Ox updates from it.
> `apt update` can still exit with status 0, and `dnf` skips the
> repository. Rex Ox already installed keeps working.
>
> To update the key, rerun the installer:
>
> ```sh
> curl -fsSLo install.sh https://zzwong.github.io/rex-ox/install.sh &&
>     sh install.sh --update
> ```
>
> If you set up the repository by hand, repeat the manual setup commands
> from the README. The key's fingerprint is FINGERPRINT. Check it with
> `gpg --show-keys --with-fingerprint` on the downloaded key.

## Installing a binary release

### One-line install

The [README installer](../README.md#install) needs `curl` and `jq`. It
installs the latest release, or the exact tag you pass with
`sh -s -- --version vX.Y.Z` in place of `sh`. On Ubuntu, Debian and
Fedora, the installer selects the native package. For AArch64 releases
through `v1.1.0` without that package, a plain install falls back to a
per-user tarball. Pass `--tarball` to choose a per-user install. Fedora
Atomic uses a tarball by default. Tarball installs need the runtime
libraries listed below. If both installed clients match the requested
version, the installer skips the package download. It stops a tarball
install if it finds an exact-tag install at those roots. Use the
exact-tag installer for updates, `--status` and recovery.
A system package install leaves per-user files in place and warns if they
take precedence on `PATH`.

The one-line installer has the same trust as a manual download from
GitHub. It checks SHA-256 for every package it downloads and checks the
manifest signature only when `cosign` is on `PATH`. With Cosign present,
a failed signature check stops the install. For pinned tools and stricter
offline verification, use the exact-tag installer below.

#### Update or roll back a one-line install

Close both clients. Download the installer and run it with `--update`:

```sh
curl -fsSLo install.sh https://zzwong.github.io/rex-ox/install.sh &&
    sh install.sh --update
```

`--update` needs an existing install. It selects the latest release by
default. Add `--version vX.Y.Z` to choose a specific newer release. For an
`apt` or `dnf` install, it downloads and verifies the newer package, then
asks the package manager to upgrade the installed package. If the release
has no native package for your system, `--update` stops. Use the package
manager to roll back a system package.

For tarballs, use the original `REX_OX_BIN` and `XDG_DATA_HOME` if set.
The installer checks both new clients before switching them and the
desktop files together. It keeps the previously selected release. If a
download, verification or staging step fails, the old release stays
selected.

Keep the downloaded script. To switch back without a network connection,
close both clients and run this command with the same roots:

```sh
sh install.sh --rollback
```

Rollback checks the saved release before switching back. It deletes the
newer release, so updating again needs a network connection. It does not
restore settings or session state. A plain rerun still installs or
replaces the requested release. It does not save a rollback copy when it
replaces the selected release.

#### Remove a one-line tarball install

Close both clients. Use the data root you installed into: `XDG_DATA_HOME`
or `~/.local/share`. In that root, `.rex-ox-installer-v1/bin-root` records
where the installer put the client links. Check targets with `readlink`.
Remove these links only if their targets are inside
`.rex-ox-installer-v1/current/` in that data root:

- `rex-gui` and `rex-tui` in the recorded bin root.
- `applications/io.github.zzwong.RexOx.desktop` in the data root.
- `icons/hicolor/*/apps/io.github.zzwong.RexOx.png` in the data root.
- `doc/rex-ox/THIRD-PARTY-NOTICES.txt` and `licenses/rex-ox/LICENSE` in
  the data root.

Then delete `.rex-ox-installer-v1` from the data root. Leave any other
files in the bin and data roots. To switch to a system package, run the
one-line installer again without `--tarball` after removing these links
and the release store.

### Exact-tag installer

If a [release](https://github.com/zzwong/rex-ox/releases) lists a package
for your system, verify it before installing. `v1.0.0` is source only.
Do not use the `v1.0.0` checksum installer. `SHA256SUMS`,
`SHA256SUMS-aarch64` and the `.sha256` files check download integrity only.
They do not authenticate a package. The packages contain both clients and
no Rex server.

In an empty directory only you can change, download the installer from
the exact tag over HTTPS. Replace `vX.Y.Z` with the tag of your release:

```sh
tag=vX.Y.Z
source=https://raw.githubusercontent.com/zzwong/rex-ox/refs/tags
curl -q --proto '=https' --tlsv1.2 -fO "$source/$tag/scripts/install-release.sh"
```

Stop if the download fails. Do not follow redirects or pipe this exact-tag
installer into a shell. You trust GitHub and the project account that
controls the tagged source. The installer script is unsigned. Signatures
identify the workflow that signed the manifests. They cannot tell you
whether the project account is compromised. Release notes remain editable
even on immutable releases and can direct you to different downloads.
Follow the tagged source above if the notes differ. Starting on
2027-06-01 (00:00 UTC), this installer stops new installs and package
verification. Use a newer release or
[build from source](building.md#building).

Use system Python 3.11 or later. The installers from `v1.1.0` and `v1.2.0`
also need the system Python `cryptography` package, because their verifier
imports it. The verifier needs writable scratch space under `/var/tmp` that
allows executables to run. Install [Cosign v3.1.6][cosign] on `PATH` as
`cosign`: use `cosign-linux-amd64` on x86-64 and `cosign-linux-arm64` on
AArch64. The installer checks the SHA-256 of the native Cosign binary and
runs only a private copy of the pinned bytes. The clients do not need
Cosign.

[cosign]: https://github.com/sigstore/cosign/releases/tag/v3.1.6

For a fresh tarball install, continue to
[Install a fresh tarball](#install-a-fresh-tarball). To move an existing
exact-tag install to a newer release, see
[Update an exact-tag install](#update-an-exact-tag-install). To verify a
tarball offline or install an RPM or `.deb`, skip to
[Verify a Sigstore release offline](#verify-a-sigstore-release-offline).

### Install a fresh tarball

For either architecture, install `curl` and the clients' system runtime
libraries: Fontconfig, X11 and XCB, xkbcommon, Wayland, EGL and the Vulkan
loader. The installer runs both clients with `--version` before selecting
an install. It needs direct HTTPS access and does not use proxy variables.
On systems with an RPM database, the ownership check needs working
Bubblewrap (`bwrap`). The installer stops if a system package owns
`rex-gui` or `rex-tui`. Check that package in your package manager. For
a fresh tarball, use bin and data roots with no existing Rex Ox install,
and run as your user:

```sh
sh install-release.sh "$tag"
```

The installer checks the manifest signature, package digest and glibc
floor before installing both clients in `~/.local/bin` (or `REX_OX_BIN`).
It puts the launcher, icons and legal files under `~/.local/share` (or
`XDG_DATA_HOME`). It does not take over an install made by another
installer. Choose different roots, or back up and move that install
first. See [Check install ownership](building.md#check-install-ownership).

Keep the installer you installed with, even if the install stopped
partway, and use the original bin and data roots. After an update, use
the installer you updated with instead. See
[Update an exact-tag install](#update-an-exact-tag-install). Check status
first. Run recovery only if the first install stopped after preparation:

```sh
sh install-release.sh --status
sh install-release.sh --recover
```

Neither command needs Cosign or a network connection, even after expiry.
A first install has no previous release to roll back to.

### Update an exact-tag install

You can update an exact-tag install to a newer release in the same roots.
This includes installs made with the `v1.1.0` and `v1.2.0` installers.
Download `install-release.sh` as described above from a release whose
`sh install-release.sh --help` lists `--update`. It needs the same
prerequisites as a fresh install, including Python, `curl`, and Cosign
v3.1.6 on `PATH`. It does not need the Python `cryptography` package,
which the `v1.1.0` and `v1.2.0` installers still need. Use the same
`REX_OX_BIN` and `XDG_DATA_HOME` as the first install:

```sh
sh install-release.sh --update
```

Without a tag, `--update` reads the latest release from the GitHub API. To
choose a release, pass its tag: `--update vX.Y.Z`. The installer checks for
Cosign before it downloads anything. It verifies the new manifest the same
way as a fresh install and checks its glibc floor. Then it downloads the
package, checks its digest and runs both clients with `--version`. It
installs the new release beside the selected one and switches to it.

Before it downloads the package, the installer checks for about twice the
size of the selected release free on the disk that holds the bin root.
The package and its unpacked files are both kept there until the switch.
If there is less, `--update` stops, says how much space it needs and
changes nothing.

The installer refuses a release that is not newer than the newest release
selected at these roots, including one you rolled back from. An
interrupted update that you stop with `--rollback` also counts. A run
that stops before it starts switching does not: it has only downloaded
and checked the release, and `--update` can use that copy. If the release
is already selected, nothing changes.

Close and reopen both clients to try the new release. Then keep it or
switch back to the previous release:

```sh
sh install-release.sh --confirm
sh install-release.sh --rollback
```

Until you run one of them, `--update` refuses to start another update.
Neither command needs Cosign or a network connection. `--rollback` also
works after `--confirm`, until the next update. It does not restore
settings or session state. If the disk is too full to switch back,
`sh install-release.sh --previous-bin` prints the directory that holds the
previous clients.

`--confirm` deletes the releases the install no longer needs. It keeps
the first release you installed, the selected release and the release
`--rollback` switches back to. After a rollback it also keeps the release
you rolled back from. It keeps a newer release that an interrupted update
already downloaded, so `--update` can use that copy, and it deletes files
left by interrupted downloads. The records of every release you installed
stay, so `--update` still refuses those versions. A `rex-gui` still
running from a deleted release keeps working, but its **About Rex Ox**
cannot check the install until you reopen `rex-gui`. If `--confirm` stops
partway or cannot delete some files, the install still works and the next
`--confirm` finishes the cleanup.

If an update stops partway, `--status` reports that an update was
interrupted. Run `--recover` to finish it, or `--rollback` to keep the
earlier release. `--update` does not start another update until you do.

Each install keeps the recovery script its first installer wrote in
`.rex-ox-releases-v1`. The `v1.1.0` and `v1.2.0` installers, and the
recovery scripts they wrote, cannot read an install after an update, even
after `--rollback` to their own release. They stop without changing it.
Use the installer you updated with for `--status`, `--confirm`,
`--rollback` and `--recover`. After a rollback to 1.1.0 or 1.2.0,
**About Rex Ox** in that version reports that it could not verify the
install records.

#### Update from About Rex Ox

**About Rex Ox** can update an exact-tag install that the app recognizes
as enrolled. It needs system Python and Cosign v3.1.6 on the `PATH` you
started `rex-gui` from. If Cosign is missing, **About Rex Ox** says so.
One-line installs, packages, Flatpak, Nix and source builds keep their
own update method. The `v1.1.0` and `v1.2.0` apps cannot install updates,
so update those with `install-release.sh --update` first.

Click **Check for updates**. Rex Ox reads the latest release from the
GitHub API, downloads only its manifest and proof, and verifies them with
the same signing identity and Sigstore root as the installer. If the
release is newer than any release selected at these roots,
**Install update** appears. Rex Ox then verifies the release again,
downloads the package, checks its digest and installs it beside the
running version, with the same records the installer writes.

Rex Ox verifies the release with a private copy of Cosign in
`.rex-ox-releases-v1` and deletes the copy before the download starts.
Before it verifies, it checks that the disk that holds the install has
room for the Cosign copy, and separately for about twice the size of the
selected release. If either check fails, or if the disk fills up while
Rex Ox verifies or downloads the release, the install stops with "Not
enough disk space for the update." Nothing is switched.

After **Restart Rex Ox**, try both clients, then click
**Keep this version** or **Use previous version**. Both work offline.
**Keep this version** deletes the releases the install no longer needs,
the same way as `--confirm`.
**About Rex Ox** also lists the matching recovery commands with your
install roots. If an update stops partway, they finish the update or keep
the earlier release. For installs made with the `v1.1.0` and `v1.2.0`
installers, the commands name `install-release.sh`, because the recovery
script those installers left in `.rex-ox-releases-v1` cannot read an
updated store. After an update from **About Rex Ox** you have no copy of
that installer. Download `install-release.sh` for the release you updated
to, as described in [Exact-tag installer](#exact-tag-installer), and run
the commands from its directory. **About Rex Ox** itself does not run the
recovery script in the store, so these installs can also keep or switch
back from **About Rex Ox**.

### Verify a Sigstore release offline

Download the package, its manifest and `<manifest>.sigstore.json` from
that release into one directory. Replace `/absolute/path/to/downloads`
with its full path. The table uses `X.Y.Z` for the version in `tag`:

```sh
version=${tag#v}
directory=/absolute/path/to/downloads
```

| Format | Package | Manifest |
| --- | --- | --- |
| x86-64 tarball | `rex-ox-X.Y.Z-linux-x86_64.tar.gz` | `rex-ox-X.Y.Z-linux-x86_64.manifest-v1.json` |
| AArch64 tarball | `rex-ox-X.Y.Z-linux-aarch64.tar.gz` | `rex-ox-X.Y.Z-linux-aarch64.manifest-v1.json` |
| Fedora 44 x86-64 RPM | `rex-ox-X.Y.Z-1.x86_64.rpm` | `rex-ox-X.Y.Z-linux-x86_64.manifest-v1.json` |
| Fedora 44 AArch64 RPM | `rex-ox-X.Y.Z-1.aarch64.rpm` | `rex-ox-X.Y.Z-linux-aarch64.manifest-v1.json` |
| Ubuntu 24.04 or Debian 13 amd64 package | `rex-ox_X.Y.Z-1_amd64.deb` | `rex-ox-X.Y.Z-linux-amd64.deb-manifest-v1.json` |
| Ubuntu 24.04 or Debian 13 arm64 package | `rex-ox_X.Y.Z-1_arm64.deb` | `rex-ox-X.Y.Z-linux-arm64.deb-manifest-v1.json` |

Use the installer and prerequisites above. Use three regular files and
an absolute directory path without symlinks or `..`. You or root must own
the directory, its parent directories, and the three files. Neither the
directory nor the files may be writable by group or others, and any
shared writable parent must have the sticky bit set. The installer
selects the native architecture and `--verify-only` installs nothing.
Verify a tarball before unpacking it:

```sh
sh install-release.sh --verify-only "$tag" "$directory" tar
```

For an RPM or `.deb`, run only the matching block. The package manager
opens the file again. Keep the verified file unchanged until the package
manager installs it:

```sh
sh install-release.sh --verify-only "$tag" "$directory" rpm &&
    sudo dnf install "$directory/rex-ox-${version}-1.$(uname -m).rpm"
```

```sh
deb_arch=$(dpkg --print-architecture)
sh install-release.sh --verify-only "$tag" "$directory" deb &&
    sudo apt install "$directory/rex-ox_${version}-1_$deb_arch.deb"
```

The package manager can need network access to install dependencies. It
puts both clients under `/usr/bin` and desktop files under `/usr/share`.
A per-user install can still take precedence. Use the package manager for
upgrades and removal.

In a sandbox without `/var/tmp`, append `--snapshot-dir DIR` after the
package kind. Use an existing private absolute directory with space for
Cosign that allows executables to run. The same path and ownership
restrictions apply, and other users must not be able to replace any path
component.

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
The second checks build provenance from **Linux release candidate** on
the exact source ref and rejects rehearsal refs. Neither replaces the
signed manifest check or authenticates the installer or release notes.

## Expiry, renewal and rotation

The signing trust review and the tagged installer's verification policy
both expire on 2027-06-01 at 00:00 UTC. Release mode refuses to run when
fewer than 90 days remain before that cutoff. A renewed installer does
not manage installs made by an earlier tag's installer; users must keep
the original installer for offline status and first-install recovery.

Before expiry or a planned signer, workflow or root change, review the
upstream Sigstore trust and signing service configuration. The tagged
verifier does not refresh TUF metadata. `scripts/release/check-proofs.py`
pins `sigstore-trusted-root.json` and `sigstore-signing-config.json` from
`scripts/release/`. The config selects Fulcio v1 and Rekor v1 without a
separate timestamp service. Check the published TUF targets, validity
and pinned Cosign bytes before changing any pin. Update the pinned
workflow identity if its path changes. For renewal, keep these inputs in
sync:

- `scripts/release_verify.py`: update `PRODUCTION_EXPIRES` and any changed
  root and verifier pins.
- `scripts/release/check-proofs.py`: update `ROOT_REVIEW_EXPIRES` and any
  changed digests.
- `scripts/release/sigstore-discovery-v1.json`: update `expires` and any
  changed identity or root digest.
- `scripts/release_enrollment.py`: update the discovery file digest in
  `PRODUCTION_DISCOVERY_BINDING`. This does not enable public update checks.
- `scripts/recovery-pins-v1.txt`: if the rendered recovery script changes,
  add its reviewed digest and keep earlier pins.
- `scripts/install-release.sh`: regenerate the installer.
- `scripts/install.sh`: update the embedded root and signer if they change.
- `docs/releasing.md`: update the expiry date in this guide.
- `scripts/release/assemble-draft.py`: update the expiry date in the notes
  template.

Check that the renewed verifier still verifies the pinned Debian upgrade
baseline for both architectures. If it cannot, move both sets of pins to
a published release that the renewed verifier can verify.
Baseline verification stops at `PRODUCTION_EXPIRES`.

The Pages workflow verifies every release the package repositories serve
with the same pins, and `scripts/repo/build-repo.py` stops at
`PRODUCTION_EXPIRES`. Check that the renewed verifier still verifies the
three releases the repositories serve, then dispatch the Pages workflow on
`main` and approve it. If renewal is missed, every Pages run stops in
`stage`. The live repositories stay as they are and enrolled machines
keep working, but no new release or installer reaches the site. The
archive key does not expire.

Run a full signed rehearsal on both native targets and qualify the
renewed installer on a new release tag. Publish before the cutoff.
Do not extend expiry locally or take replacement trust inputs from assets.
If you suspect a compromise, stop signing and installing, revoke affected
access, and tell recipients which releases to avoid. Do not recover an
install from known-compromised bytes.

## Limits

- Package qualification covers the environments listed in the release
  notes, including X11 in containers. It does not qualify Wayland,
  hardware rendering, broader distribution support or reproducible builds.
  The measured glibc floor describes the clients. The package managers
  also enforce system dependencies.
- If a release lists the x86-64 tarball, its signed manifest, and its
  Sigstore bundle, the [local Nix recipe](../packaging/nix/README.md) can
  use them as inputs. Signed-input and signed-release desktop
  qualification on NixOS need a published release. There is no Nix release
  attachment or default pin.
- The [Arch recipe](../packaging/arch/README.md) needs repinning and local
  qualification. There is no Arch release attachment or AUR package. The
  [local Debian wrapper](../packaging/debian/README.md#local-signed-recipe)
  uses separate OpenSSH inputs, not the public Sigstore bundle. There is
  no Flatpak release attachment or package repository.

## Candidate privacy checklist

Run this checklist for source and binary releases, including the history
that you plan to publish:

[retained-art]: package-notices.md#retained-artwork-and-mark-use

- Include [retained artwork and mark use][retained-art] in the history and
  release review. History and forge attachments can include artwork or
  data that the candidate tree has since dropped.
- Scan the candidate offline from a clean, detached index. Take paths
  from `git ls-files -z` and read the indexed bytes, including hidden
  files, filenames, binary metadata and archive members. Check for keys,
  tokens, credentialed URLs, private names, paths, endpoints, logs and
  captures. Test the scanner in a scratch index with a key-shaped file
  and a synthetic absolute home path. Both must alert without printing
  their contents. `scripts/check-source-archive.py` checks archive paths
  and pinned asset hashes. It does not scan for secrets or identities.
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
