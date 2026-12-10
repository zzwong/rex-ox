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
| `ENABLE_RELEASE_SIGNING` | For the release after a full signed rehearsal passes with the same `.github/` and `scripts/release/` as the release commit. |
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
   Require verification of all four proofs. If signing fails, check the
   workflow log. If the bundle format changes, stop and qualify support on
   both native targets before enabling release signing.
5. A signed rehearsal passes only when **Verify signed release inventory**
   succeeds on the current run attempt. Check that its summary lists the
   proposed notes and all 20 attachments and confirms no release or draft
   was created. The signed proofs authenticate only the rehearsal tag.
6. Before enabling production signing, check the proofs offline on clean
   x86-64 and AArch64 systems with networking disabled. Use the reviewed
   source, system Python, and Cosign on `PATH`. Use a version that
   supports the trusted root, bundle and GitHub workflow claim options in
   `verify-blob`. Download the unsigned manifest artifact and verified
   proof artifact. Set `manifests` to a private directory containing only
   the four manifests and `proofs` to another containing only their four
   bundles. Set `version` from the reviewed workspace and use the `tag`
   and `sha` you dispatched:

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
   their signed manifests offline with native Cosign and the committed
   Sigstore root.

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

## Publish a signed binary release

Use a new exact version tag on the reviewed commit on protected `main`.
Never run this procedure on `v1.0.0`. Merge the release change from
[Choosing the version](#choosing-the-version) before tagging.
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
    .github/ scripts/release/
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
   against `docs/releasing.md` and `scripts/install.sh` at the tag. If the
   instructions need a source change, stop rather than editing an unreviewed
   draft.
3. Approve **Approve and create a Linux release draft** only after
   **Verify signed release inventory** passes for the current attempt
   and you have reviewed its summary.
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
   it to `scripts/install.sh` in the reviewed checkout. Download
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
   GitHub credentials, download `install.sh` from the tag. With Cosign
   on `PATH`, run `sh install.sh --tarball --version "$tag"` into empty
   roots and check both installed clients with `--version`. On each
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
   workspace version. Use an x86-64 or AArch64 host with system Python
   and Cosign on `PATH`. The fetch command checks the signed manifests,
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

### If a published release is bad

Do not delete or reuse its tag. Mark the last good release as latest. If
the package repositories serve the bad release, add an entry with its
`tag` and the current UTC time as `withdrawn_at` to `withdrawn` in
`scripts/repo/config.json`. Never remove an entry. After that change
merges, dispatch **Publish installer to GitHub Pages** on `main` and
approve it. Check that neither the latest release nor the package indexes
offer the bad release. Machines that have it keep it: tarball users with a
previous release can run `sh install.sh --rollback`, and package users
downgrade with their package manager. Fix forward with a new version.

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
   and bundles. It uses Cosign and the committed Sigstore root to verify
   each manifest for its exact tag. It checks the packages' SHA-256 before
   building the unsigned `apt/` tree. Its job summary lists everything you
   approve, including the SHA-256 of `Release` and of each original RPM.
2. **Approve and sign the repositories** (`sign-repo`) runs in the
   `repo-sign` environment. It downloads `Release` and the original RPMs by
   artifact ID and digest, and refuses any file or SHA-256 that differs
   from the summary. With the `REPO_SIGNING_SUBKEY` secret it signs copies
   of the RPMs with `rpmsign`, then runs `createrepo_c` on the signed
   copies, then signs `Release` and both `repomd.xml` files. It verifies
   every signature against the committed certificate.
3. **Add the signed files to the site** (`assemble`) has no secrets. It
   adds `InRelease`, `Release.gpg` and the `rpm/` trees. Before it uploads
   the Pages artifact it verifies the signatures again, checks each RPM's
   signature with `rpmkeys` and checks that the DNF metadata lists exactly
   the RPMs served, by SHA-256.
4. `deploy` checks that the staged release is still the latest and
   deploys.

`stage` takes `scripts/repo/`, `config.json` and the certificate from the
workflow's own commit, and the installer from the latest release's tag. A
`main` dispatch can therefore publish a repository change before a tag
carries it. The `.deb` packages are the release assets byte for byte. The
repository's RPMs carry the archive key's signature, so they have the same
payload as the release assets but a different SHA-256. Each one is served
at `rpm/ARCH/Packages/SHA256/NAME.rpm`. The `.repo` file sets both
`repo_gpgcheck=1` and `gpgcheck=1`.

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
   mkdir -p -- "$check/apt/dists/stable"
   printf 'Date: Thu, 01 Jan 2026 00:00:00 UTC\n' \
       > "$check/apt/dists/stable/Release"
   python3 -I -B scripts/repo/sign-repo.py digests "$check" \
       > "$ceremony/check.sha256"
   TMPDIR=$ceremony python3 -I -B scripts/repo/sign-repo.py sign \
       --test-key --certificate "$ceremony/rex-ox-archive-key.asc" \
       --fingerprint "$fpr" --secret-key "$ceremony/subkey-secret.asc" \
       --expect "$ceremony/check.sha256" "$check" "$ceremony/signed"
   ```

   The first `grep` count is the number of keys in the certificate: `2`
   for a new key and one more for each subkey rotation. Every key must be
   a version 4 Ed25519 key. The second count must be `1`: the export
   holds only the current signing subkey. The last command must print
   `Signed and verified`. It runs the checks the signing job runs on a
   test `Release` file: the export holds no primary secret key, has
   exactly one signing subkey, needs no passphrase and signs as the
   certificate's key.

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
       "$ceremony/check.sha256" "$ceremony/signed"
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

Every run pauses at **Approve and sign the repositories**. Open the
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
  `apt/pool/` and each RPM in **Files to sign** has the SHA-256 that its
  release lists for it. With `tag` set to that release, print the
  release's digests:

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

There are four ways to install a release:

- The one-line installer, which picks the native `.deb` or RPM on
  Ubuntu, Debian and Fedora.
- A per-user tarball from the same installer.
- The signed APT and DNF repositories, once the
  [package repositories](#package-repositories) are published.
- A [source build](building.md#install-from-source) or the
  [Nix recipe](../packaging/nix/README.md), which you rebuild to update.

### One-line install

The [README installer](../README.md#install) needs `curl` and `jq`. It
installs the latest release, or the exact tag you pass with
`sh -s -- --version vX.Y.Z` in place of `sh`. Pass `--tarball` to choose
a per-user install. Fedora Atomic, other distributions and AArch64
releases through `v1.1.0` get a tarball by default. Tarball installs need
the runtime libraries listed below. If both installed clients match the
requested version, the installer skips the package download. A system
package install leaves per-user files in place and warns if they take
precedence on `PATH`.

You trust the one-line script you download and run. It checks SHA-256
for every package it downloads. Without `cosign` on `PATH`, SHA-256 checks
that the package matches the release manifest, but does not authenticate
the publisher. With Cosign on `PATH`, the installer stops if signature
verification fails or Cosign does not support the required options.

#### Update or roll back a one-line install

On a tarball install, **About Rex Ox** can run the update for you; see
[Update from About Rex Ox](desktop-app.md#update-from-about-rex-ox).
From a terminal, close both clients. Download the installer and run it
with `--update`:

```sh
curl -fsSLo install.sh https://zzwong.github.io/rex-ox/install.sh &&
    sh install.sh --update
```

`--update` needs an existing install. It selects the latest release, or
the newer release you choose with `--version vX.Y.Z`. For an `apt` or
`dnf` install, it verifies the newer package and asks the package manager
to upgrade, and stops if the release has no native package for your
system. Use the package manager to roll back a system package.

For tarballs, use the original `REX_OX_BIN` and `XDG_DATA_HOME` if set.
The installer checks both new clients before switching them and the
desktop files together. It keeps the previously selected release. If a
download, verification or staging step fails, the old release stays
selected.

`--update` also moves an intact `v1.1.0` or `v1.2.0` exact-tag tarball
install to this layout. That first update saves no previous release. If
the installer reports that the original first install did not finish, run
the `install-release.sh` saved from that install's original tag as the
message says, then update again. If the installer refuses an
unrecognized store, leave it in place and choose empty roots.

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

### Install a fresh tarball

Install `curl`, `jq`, and the clients' system runtime libraries:
Fontconfig, X11 and XCB, xkbcommon, Wayland, EGL and the Vulkan loader.
In a private directory, download `install.sh` and run it as your user:

```sh
curl -fsSLo install.sh https://zzwong.github.io/rex-ox/install.sh &&
    sh install.sh --tarball
```

Add `--version vX.Y.Z` to select a tag. `v1.0.0` is source only. Have
Cosign on `PATH` if you want the installer to verify the manifest
signature, or [verify the package offline](#verify-a-sigstore-release-offline).
The installer checks the package digest and glibc floor and runs both
clients with `--version` before selecting the install. It puts the client
links in `~/.local/bin` (or `REX_OX_BIN`) and the desktop files under
`~/.local/share` (or `XDG_DATA_HOME`). For a fresh install, choose roots
with no other Rex Ox install. See
[Check install ownership](building.md#check-install-ownership).

### Verify a Sigstore release offline

Download the package, its manifest and `<manifest>.sigstore.json` from
that release into a private directory. Get `sigstore-trusted-root.json`
from `scripts/release/` in the reviewed tagged source, not from the
release assets. Use Cosign 3.1.6 and `jq`. The table uses `X.Y.Z`
for the version in `tag`.

| Format | Package | Manifest |
| --- | --- | --- |
| x86-64 tarball | `rex-ox-X.Y.Z-linux-x86_64.tar.gz` | `rex-ox-X.Y.Z-linux-x86_64.manifest-v1.json` |
| AArch64 tarball | `rex-ox-X.Y.Z-linux-aarch64.tar.gz` | `rex-ox-X.Y.Z-linux-aarch64.manifest-v1.json` |
| Fedora 44 x86-64 RPM | `rex-ox-X.Y.Z-1.x86_64.rpm` | `rex-ox-X.Y.Z-linux-x86_64.manifest-v1.json` |
| Fedora 44 AArch64 RPM | `rex-ox-X.Y.Z-1.aarch64.rpm` | `rex-ox-X.Y.Z-linux-aarch64.manifest-v1.json` |
| Ubuntu 24.04 or Debian 13 amd64 package | `rex-ox_X.Y.Z-1_amd64.deb` | `rex-ox-X.Y.Z-linux-amd64.deb-manifest-v1.json` |
| Ubuntu 24.04 or Debian 13 arm64 package | `rex-ox_X.Y.Z-1_arm64.deb` | `rex-ox-X.Y.Z-linux-arm64.deb-manifest-v1.json` |

In the download directory, set `tag` to the expected release tag, and
set `package` and `manifest` to the filenames from the matching row. Set
`root` to the path to the trusted root from the tagged source. Run:

```sh
cosign verify-blob --trusted-root "$root" --bundle "$manifest.sigstore.json" \
    --certificate-identity "https://github.com/zzwong/rex-ox/.github/workflows/release-linux.yml@refs/tags/$tag" \
    --certificate-oidc-issuer https://token.actions.githubusercontent.com "$manifest" &&
    expected=$(jq -er --arg name "$package" '
        [(.assets // [.asset])[] | select(.name == $name)]
        | select(length == 1) | .[0].sha256 | select(test("^[0-9a-f]{64}$"))' "$manifest") &&
    actual=$(sha256sum -- "$package") && test "${actual%% *}" = "$expected" &&
    printf '%s\n' 'Package SHA-256 matches the signed manifest.'
```

Stop if the final match message does not appear. SHA-256 alone checks
integrity, not the publisher. A tarball proof does not authenticate a
`.deb`; verify the Debian manifest and bundle separately.

Keep the package unchanged between verification and use. For an RPM,
run `sudo dnf install "./$package"`; for a `.deb`, run
`sudo apt install "./$package"`. The package manager can need network
access for dependencies. It puts the clients under `/usr/bin` and
desktop files under `/usr/share`. A per-user install can still take
precedence on `PATH`.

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

## Update format compatibility

Keep the schema-1 manifests, architecture-specific asset names and
checksums, tarball layout, and Sigstore proofs compatible with
`scripts/install.sh`. The installer selects the named asset from the
matching manifest and checks its digest against the release checksum.
**About Rex Ox** runs the copy of `install.sh` built into each client, so
the installer in every published client must be able to read later
releases.
Before changing a format, check that supported installers can read the
new release or keep publishing the compatible format.

## Renewal and rotation

Release and repository verification use the committed
`scripts/release/sigstore-trusted-root.json`. Cosign still checks Sigstore
credential validity. The signing configuration selects Fulcio v1 and
Rekor v1 without a separate timestamp service. Before a signer, workflow
or root change, review the upstream Sigstore trust and signing service
configuration and published TUF targets. Update the expected workflow
identity if its path changes. Keep these inputs in sync:

- `scripts/release/sigstore.py` and `scripts/release/check-proofs.py`:
  update changed root and signing configuration digests.
- `scripts/install.sh`: update the embedded root and signer if they change.

Check both Debian upgrade baselines and every release the package
repositories serve against the updated root. Dispatch Pages on `main`
and approve it after the checks pass. The archive key does not expire.

Run a full signed rehearsal on both native targets. Do not take
replacement trust inputs from release assets.
If you suspect a compromise, stop signing and installing, revoke affected
access, and tell recipients which releases to avoid. Do not recover an
install from known-compromised bytes.

## Limits

- Package qualification covers the environments listed in the release
  notes, including X11 in containers. It does not qualify Wayland,
  hardware rendering, broader distribution support or reproducible builds.
  The measured glibc floor describes the clients. The package managers
  also enforce system dependencies.
- The [local Nix recipe](../packaging/nix/README.md) uses a hash-pinned
  x86-64 release tarball. Releases do not include a Nix package.
- The [local Debian wrapper](../packaging/debian/README.md#local-signed-recipe)
  uses separate OpenSSH inputs, not the public Sigstore bundle.
- Every Pages publication signs the repository RPMs again, and each new
  signature moves them to new URLs. A DNF client whose cached metadata
  predates the publication gets a 404 for the package until its metadata
  expires (48 hours by default) or you run `dnf --refresh`.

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
  their contents. This scan does not check pinned asset hashes.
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
