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
`vX.Y.Z`, or `vX.Y.Z-rc.N` for a release candidate. If `Unreleased` in
`CHANGELOG.md` has an `Added` or `Changed` entry, bump at least the minor
version. Check for additions even when they accompany a fix. A new
keyboard shortcut or installer option still requires a minor release.

When the Arch and Nix recipes only move to a published stable tarball,
record the refresh under [Stable recipe pins](#stable-recipe-pins).
Keep it out of `Unreleased`. Include new recipes and changes to what
they install in `Unreleased` and apply the version rules above.

In the release change, rename `Unreleased` to the version and date and
add a fresh empty `## [Unreleased]` section above it. The release workflow
uses the dated section for **What's new** and stops if that section is
missing or empty. Merge that change before tagging.

## Maintainer setup

Use the [**Linux release candidate**][release-workflow] workflow in
`zzwong/rex-ox`. Pushing a tag runs CI only. Dispatch the workflow
explicitly on the tag to build a candidate. It never publishes a release.
`v1.0.0` is source only and has no binary packages.

[release-workflow]: ../.github/workflows/release-linux.yml

- Protect `main`. Add a tag ruleset for `v*` that restricts creation,
  updates and deletion. Limit who can create tags to people who can
  release reviewed code. Do not give a branch the same name as a release
  tag, or a tag the same name as `main`.
- Under **Settings > Environments**, create these environments. In each,
  set **Required reviewers** to one user (the maintainer). Turn off
  **Allow administrators to bypass configured protection rules**. Leave
  **Prevent self-review** off so the maintainer can dispatch and approve.
  Use **Selected branches and tags** with a single tag rule. Do not add a
  branch rule or use **Protected branches only**.

  | Environment | Tag rule |
  | --- | --- |
  | `release-sign` | `v*` |
  | `release-draft` | `v*` |

- In **Settings > Actions > General**, check that Actions can run the
  pinned actions used by the workflow. The signing job needs GitHub Actions
  OIDC and build provenance attestations. The draft uses its job token.
  The release workflow has no signing key or release secret.
- Before any dispatch, turn on **Enable release immutability**
  under **Settings > General > Releases** in the repository. With
  authenticated GitHub CLI access, require this read-only check to return
  `true`. Use GitHub CLI 2.102.0 or later for the verification commands in
  this guide.

  ```sh
  gh api repos/zzwong/rex-ox/immutable-releases --jq .enabled
  ```

In the repository's **Settings > Secrets and variables > Actions**, set
these under **Variables** only when needed. Use the exact lowercase
value `true`. Set both before the first candidate's dispatch. They stay
set through later candidates and the final release, where the required
reviewers still gate each use. Step 8 of the release procedure deletes
them.

| Variable | What it allows |
| --- | --- |
| `ENABLE_RELEASE_SIGNING` | Signing in `release-sign`. |
| `ENABLE_BINARY_DRAFTS` | One draft in `release-draft`. |

Actions artifact uploads count as distribution. Include the unsigned test
archives and their `lab_grid` helper in the review. These archives can be
available before the tests or tag CI finish. A passing build or a package's
licence metadata does not grant redistribution rights.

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

Do not merge anything to `main` from the first approval until the run
ends. The draft job compares the reviewed commit with the live `main`
branch. A merge can make that check fail.

## Publish a release candidate

Test each release as a GitHub prerelease before publishing it. Merge the
release change from [Choosing the version](#choosing-the-version) first,
because the candidate's numeric version must equal the workspace version
and needs its `CHANGELOG.md` section. The workspace version must also be
newer than the Debian upgrade baseline in
`scripts/release/deb-baseline-v2.json`. Set `tag` to `vX.Y.Z-rc.N` with
the next unused `N` from 1 to 999 and no leading zero, and `sha` to the
reviewed full lowercase commit SHA.

1. Run the [privacy checklist](#candidate-privacy-checklist) on the exact
   commit and record its redistribution review, including its
   [package notices](package-notices.md). The candidate is the first
   public distribution of that commit's packages.
2. Check `CHANGELOG.md` before tagging. Include exactly one
   `## [X.Y.Z]` or `## [X.Y.Z] - YYYY-MM-DD` section for the workspace
   version. Only release headings outside code fences and HTML
   comments start or end a section, such as `## [1.2.0]` or
   `## [Unreleased]` at the start of a line. A fence marker counts
   only with at most three spaces of indentation. Bracketed link
   headings, such as `## [Guide](guide.md)`, stay in the notes.
   Source admission checks this section before the workflow builds or
   signs packages. It refuses a blank section, a section that ends
   inside an unclosed code fence or HTML comment, and raw HTML. It
   refuses raw HTML inside fences and comments too, except a tag
   masked by paired backticks on the same line or by a backslash
   escape. Markdown does not parse those backticks as a code span
   inside either block. Admission does not check subheadings or
   placeholder-only sections, so review them: use only `### Added`,
   `### Changed`, `### Fixed`, `### Removed`, `### Deprecated` or
   `### Security`, each with at least one entry.
3. Create and push the tag, without force. With `origin` pointing to
   `zzwong/rex-ox`, run:

   ```sh
   git tag -a "$tag" -m "$tag" "$sha"
   git push origin "refs/tags/$tag"
   ```

   Wait until GitHub shows CI running for that tag push and SHA. You can
   dispatch while CI runs. GitHub reports times to the second, so let at
   least one second pass after the current CI attempt starts.
4. Confirm release immutability is enabled. Set `ENABLE_RELEASE_SIGNING`
   and `ENABLE_BINARY_DRAFTS` to `true` if an earlier candidate has not.
   Dispatch
   **Linux release candidate** on the tag itself:

   ```sh
   gh workflow run release-linux.yml --repo zzwong/rex-ox --ref "$tag" \
       -f sha="$sha"
   ```
5. Follow steps 2 to 5 of
   [Publish a signed binary release](#publish-a-signed-binary-release).
   The workflow signs under `release-sign` with the candidate's own ref
   and creates the draft with `prerelease: true` and `make_latest`
   `false`.
6. Confirm that release immutability is still enabled. Leave
   **Set as a pre-release** selected and choose **Publish release**. The
   Pages workflow skips prereleases. Check that GitHub did not make the
   candidate latest:

   ```sh
   gh release view "$tag" --repo zzwong/rex-ox \
       --json tagName,isPrerelease,isDraft
   gh api repos/zzwong/rex-ox/releases/latest --jq .tag_name
   ```

   Require `isPrerelease: true`, `isDraft: false` and the previous
   stable tag as latest. Pages, the default installer and the desktop
   update checks reject a candidate tag returned as latest. They do not
   fall back, so stable discovery can fail until you mark the previous
   release as latest, as in
   [If a published release is bad](#if-a-published-release-is-bad).
7. On x86-64 and AArch64, set `REX_OX_BIN` and `XDG_DATA_HOME` to empty
   test roots and install the previous release's tarball. Install the
   candidate over it with the command in its notes. Launch both clients
   against an [isolated lab server](lab.md). Close them, run
   `sh install.sh --rollback` offline with the same roots, and check
   that both clients report the previous version.

A candidate reports the same version as its final release. Testers roll
back or remove a candidate before installing the final release. If a
candidate fails, fix it on `main`, add any notes to the same
`CHANGELOG.md` section, and tag the next candidate number. Never reuse,
move or unprotect a tag.

### Review the build and approve signing

Use this review for candidates and releases:

1. Check that `build-x86_64` and `build-aarch64` built fresh on native
   Ubuntu 24.04 runners in the same attempt. Each builds the clients
   once. Cargo compiles independent crates while Zig builds
   `libghostty-vt`. A separate Cargo target keeps the lab helper's test
   features out of the clients. The builder wraps the tarball as an RPM
   and a `.deb` and checks the notices.

   For each architecture, check that the `tar`, `rpm`, `ubuntu` and
   `debian` jobs all passed. These jobs prepare their images on separate
   native runners during compilation. They wait for the matching builder
   to pass on this attempt. Each downloads the unsigned archive by ID,
   checks its SHA-256 and the package checksums, runs its tests and
   checks the inputs again. Debian dependency pools need the candidate
   `.deb`, so the guests prepare those after download.

   Both tarballs exercise Rex Server 1.0.1 at r31. AArch64 also tests with
   a client cap at r20. On Fedora 44, the RPM check installs the package,
   runs both clients against Rex Server 1.0.1 and removes the package.
   On each architecture, the Debian gate requires a fresh install and an
   upgrade on Ubuntu 24.04 and Debian 13, plus an Ubuntu regression check.
   Each Ubuntu and Debian job fetches its baseline tarball and `.deb` and
   verifies their signed manifests offline with native Cosign and the
   committed Sigstore root.

   `package-x86_64` and `package-aarch64` match all four results against
   their builder's archive ID, digest, file hashes, source and attempt.
   They combine the guest evidence and issue a receipt. The qualified
   archives exclude the lab helper. Check both `qualification.json`
   records against
   `scripts/release/deb-baseline-v2.json`. Require the same pinned tag and
   full commit in both baselines and the pinned `.deb` and tarball names
   and digests for each architecture. Require all four rows and the
   Ubuntu regression to pass in each record. The records bind the
   candidate tarball and `.deb` digests to the install and upgrade rows.
2. Review **Verify packages and prepare unsigned manifests**. Before it
   uploads the manifests, this job requires `checks` and `dependencies`
   to have passed on the tag CI run and attempt pinned at dispatch. It
   stops if CI is still running or a newer attempt has started. Check the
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

The test archives expire after one day. They are not release assets.
If a job fails or an artifact expires, do not combine attempts or rerun
signing alone. Start a new dispatch and review and approve again. If tag
CI was rerun, wait for the new attempt to start before dispatching again.
If the source changes, use a new tag. For a version tag, choose a new
version. If a Debian qualification row fails, read the job log. It names
the failing row or evidence file and, when a guest exits with an error,
prints that guest's log.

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
Set `candidate_sha` to the commit of the last candidate that passed
[Publish a release candidate](#publish-a-release-candidate). Require this
comparison to show no changes before proceeding:

```sh
git diff --exit-code "$candidate_sha" "$sha" -- \
    .github/ scripts/release/ scripts/qualify-linux-deb.sh \
    scripts/smoke-linux-package.sh
```

The candidate qualifies only what it built. The final commit, installer
and packages can differ, so the release gets its own install checks.

1. Complete the privacy and redistribution reviews. Create and push the
   tag, wait for tag CI to start, check that both variables are set and
   dispatch as in steps 3 and 4 of the candidate procedure.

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
   with the reviewed commit. Require `draft: true`, `prerelease: true`
   for a candidate or `false` for a release, and the exact tag, title and
   notes. Compare every asset's name, size and SHA-256. If GitHub omits a
   digest, set `asset_id` to the asset's `id` and hash the bytes. Set
   `file` to a fresh path for each download:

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
   when that release is the latest. To deploy manually, run
   **Publish installer to GitHub Pages** from `main`
   (`gh workflow run pages.yml --ref main`). It publishes the installer
   from the latest release's tag and fails if that tag has none.
   The project page uses the same tag for its install command, workspace
   image and guide links. Manual runs use the page template and session
   examples from the selected commit on `main`. Review the examples in
   `site/` when the release changes shortcuts or launch commands.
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
   roots and check both installed clients with `--version`. Step 5
   verified the native packages offline. Hold the announcement if any
   check fails. GitHub's release attestation covers the tag and assets,
   not the editable release notes or the installer downloaded separately.
8. After these checks pass, delete the release variables:

   ```sh
   gh variable delete ENABLE_RELEASE_SIGNING --repo zzwong/rex-ox
   gh variable delete ENABLE_BINARY_DRAFTS --repo zzwong/rex-ox
   ```

   Refresh the Arch and Nix recipes together once the release is stable.
   Skip drafts and prereleases. Both recipes use the same published x86-64
   tarball. [Verify the signed manifest and tarball](#verify-a-sigstore-release-offline)
   for the immutable tag from step 7. In the download directory, run
   `gh release verify-asset "$tag" "$package" --repo zzwong/rex-ox`.
   Stop if either check fails. Use the verified tarball digest for both
   recipes, even if the workspace version has already advanced.

   - [Arch](../packaging/arch/README.md#verification-and-maintenance):
     update `pkgver`, `pkgrel`, `sha256sums` and the install examples. Check
     a clean install and an upgrade from the previous stable package.
   - [Nix](../packaging/nix/README.md#update-the-release-pin):
     convert the same SHA-256 to SRI, update `release.version` and
     `release.hash` together and build the new output.

   Confirm that both recipes fetch the same archive. Check `rex-gui --version`
   and `rex-tui --version` from each installation against the stable tag.
   In the same change, add the stable tag and archive name to
   [Stable recipe pins](#stable-recipe-pins). Record any checks you
   could not run.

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
   their bundles, the archive bytes and the peeled tag. Run it from an
   empty repository, as below: it fetches the tag with `--depth=1`, which
   would cut off the history of the checkout.

   ```sh
   next_version=$(scripts/package-linux.sh --version)
   (
       set -eu
       checkout=$PWD
       git init --quiet "$scratch/repository"
       cd "$scratch/repository"
       for deb_arch in amd64 arm64; do
           mkdir -m 700 "$scratch/$deb_arch"
           /usr/bin/python3 -I -B \
               "$checkout/scripts/release/deb_baseline.py" fetch \
               --arch "$deb_arch" "$next_version" "$scratch/$deb_arch"
       done
   )
   ```

   After both checks pass, remove the scratch directory with
   `rm -rf -- "$scratch"`. The next release candidate needs a commit with
   the updated pins, a newer workspace version and the required
   `CHANGELOG.md` section for that version.

### Stable recipe pins

- For [`v1.10.0`](https://github.com/zzwong/rex-ox/releases/tag/v1.10.0),
  the Arch and Nix recipes pin `rex-ox-1.10.0-linux-x86_64.tar.gz` using
  the SHA-256 from the signed x86-64 manifest.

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

Do not delete or reuse its tag. Mark the last good release as latest,
then dispatch **Publish installer to GitHub Pages** on `main`. Check that
the latest release does not offer the bad release. Machines that have it
keep it: tarball users with a previous release can run
`sh install.sh --rollback`, and package users downgrade with their package
manager. A tarball install with no previous release, such as a fresh
install or one moved from an exact-tag install, refuses a rerun with an
older `--version`. Remove that install as in
[Remove a one-line tarball install](#remove-a-one-line-tarball-install),
then install the earlier release. Fix forward with a new version.

## Installing a binary release

There are three ways to install a release:

- The one-line installer, which picks the native `.deb` or RPM on
  Ubuntu, Debian and Fedora.
- A per-user tarball from the same installer.
- A [source build](building.md#install-from-source) or the
  [Nix recipe](../packaging/nix/README.md), which you rebuild to update.

### One-line install

The [README installer](../README.md#install) needs `curl` and `jq`. It
installs the latest release, or the exact tag you pass with
`sh -s -- --version vX.Y.Z` in place of `sh`. Pass `--tarball` to choose
a per-user install. Pass `--terminal-only` to install only `rex-tui`
per user; updates keep that install terminal-only. Fedora Atomic, other
distributions and AArch64 releases through `v1.1.0` get a tarball by
default. Tarball installs need the runtime libraries listed below. If
both installed clients match the requested version, the installer skips
the package download. A system package install leaves per-user files in
place and warns if they take precedence on `PATH`.

You trust the one-line script you download and run. It checks SHA-256
for every package it downloads. Without `cosign` on `PATH`, SHA-256 checks
that the package matches the release manifest, but does not authenticate
the publisher. With Cosign on `PATH`, the installer stops if signature
verification fails or Cosign does not support the required options.

#### Update or roll back a one-line install

Fresh stable one-line tarball installs default to downloading updates in
the background. An upgrade, repair or rollback keeps the existing default.
The installer records the default in `.rex-ox-update-v1/fresh.json` beside
the store. It belongs to that store and its original roots. **Install
updates automatically** is off by default, even on fresh installs. See
[Update notices](desktop-app.md#update-notices).

If a clean uninstall leaves only the desktop's restart locks (`entry.lock`
and `presence.lock`) in the private `.rex-ox-update-v1` directory, a fresh
stable reinstall keeps those files and records the download default again.
Otherwise, an existing directory or a failure to save the record leaves the
default at checks only. The installer never overwrites an existing record.

Uninstall tries to remove the matching record but keeps your settings.
If uninstall cannot confirm that the background-download record belongs to
the removed store, it leaves the record in place. A later reinstall at
those roots can default to checks only. You can turn downloads on in
**Settings > General > App Version**.

On a tarball install, **About Rex Ox** can run the update for you. See
[Update from About Rex Ox](desktop-app.md#update-from-about-rex-ox).

Close both clients before updating from a terminal. If you have both a
system package and a tarball, add `--package` after `--update` to update
only the package. Otherwise the installer gives priority to a tarball at
your install roots, including an exact-tag tarball.

```sh
curl -fsSLo install.sh https://zzwong.github.io/rex-ox/install.sh &&
    sh install.sh --update
```

`--update` needs an existing install. It selects the latest release, or
the newer release you choose with `--version vX.Y.Z`.

`sh install.sh --update --package` upgrades only the installed `rex-ox`
package. It uses `apt` on Debian and Ubuntu and `dnf` on non-Atomic Fedora.
It ignores `REX_OX_BIN` and `XDG_DATA_HOME`. It stops if the release has
no package for your system. Use the package manager to roll back.

If `sh install.sh --help` omits `--package`, use an installer that lists
it or follow the package instructions in the release notes. Removing
`--package` from the command can update a separate tarball install.

For tarballs, use the original `REX_OX_BIN` and `XDG_DATA_HOME` if set.
The installer checks both new clients before switching them and the
desktop files together. A terminal-only install checks and switches
`rex-tui` alone. It keeps the previously selected release. If a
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
restore settings or session state.

Running the installer without `--update` over an intact tarball install
works the same as `--update`. It keeps the selected release for rollback
and refuses an older release. Use `--rollback` to go back. A rerun over a
damaged install replaces it without saving a rollback copy.

To test a release candidate, run `scripts/install.sh` from the
candidate's tag with `--tarball --version vX.Y.Z-rc.N`. Use empty test
roots, or run it over an older tarball install: it keeps that install
for `--rollback`. Only an explicit tag selects a candidate, and without
`--version` the installer always selects the latest stable release. A
candidate reports the same version as its final release. Roll back or
remove it before you install another candidate or that final release.

#### Remove a one-line tarball install

Close both clients. Check that `sh install.sh --help` lists `--uninstall`.
If it doesn't, [download the installer](https://zzwong.github.io/rex-ox/install.sh)
and check again, or use `scripts/install.sh` from a checkout that has the
option.

Run the installer offline with the same `REX_OX_BIN` and `XDG_DATA_HOME`
roots, if set. For relative install paths, run from the original working
directory or use the original absolute paths. If you set `XDG_CONFIG_HOME`
or `XDG_STATE_HOME` when starting the clients, pass those values to the
installer too. Uninstall requires an absolute `XDG_STATE_HOME` when set.
If you used a relative value, pass the absolute path to the state directory
the clients used. The installer uses `findmnt` and `jq` to check the
release store and staging directories for mounts.

```sh
sh install.sh --uninstall
```

The installer removes its client, launcher, icon and notice links, then
removes the release store and any saved rollback release. It names any
files or links that replaced its links and leaves them in place. Rex
servers and sessions stay running.

If uninstall finds only a system package and no recorded tarball removal
to finish, it prints the package removal command and leaves the install
roots unchanged. If both installs exist, only the tarball install is
removed. Use `apt` or `dnf` to remove the system package. To switch to a
system package, see [Manual install](../README.md#manual-install).

Rerun `--uninstall` with the same roots if removal is interrupted, even
after a reboot. Uninstall finishes removing a staged store if the remaining
entries still match the installer's record. A tarball install, update or
rollback also removes stages that pass these checks. If `XDG_STATE_HOME`
is relative, these commands name the recorded stages, leave them in
place and continue.

Uninstall clears empty staging wrappers. It names unrecognized stages
with contents and leaves them in place. It keeps the directories that held
the public links.

Move settings or state that resolve into the release store or a staging
directory before uninstalling.

Uninstall does not stop a running client, but the client cannot update or
restart from the removed install. If you still have a `v1.1.0` or `v1.2.0`
exact-tag tarball install, [move it to the one-line layout](#update-or-roll-back-a-one-line-install)
with `--update` first.

Uninstall refuses removal before changing public links if the release
store contains unexpected entries or changed payload files. It names
those entries. It also refuses if ownership records are missing or a
release pointer is invalid. Leave the store in place. If a check fails
after the installer removes the links and moves the store to a staging
directory, it reports that path. Move any named unexpected entries out
of the staging directory before rerunning `--uninstall`.

### Install a fresh tarball

Install `curl`, `jq`, and the clients' system runtime libraries:
Fontconfig, X11 and XCB, xkbcommon, Wayland, EGL and the Vulkan loader.
A machine with no desktop needs fewer: see
[Terminal client only](../README.md#terminal-client-only).
In a private directory, download `install.sh` and run it as your user:

```sh
curl -fsSLo install.sh https://zzwong.github.io/rex-ox/install.sh &&
    sh install.sh --tarball
```

Add `--version vX.Y.Z` to select a tag. `v1.0.0` is source only. Have
Cosign on `PATH` if you want the installer to verify the manifest
signature, or [verify the package offline](#verify-a-sigstore-release-offline).
With a Cosign older than 2.4.2, the installer stops and asks for 3.1.6 or
newer. The installer checks the package digest and glibc floor and runs both
clients with `--version` before selecting the install. It puts the client
links in `~/.local/bin` (or `REX_OX_BIN`) and the desktop files under
`~/.local/share` (or `XDG_DATA_HOME`). For a fresh install, choose roots
with no other Rex Ox install.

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
the exact source ref. Neither replaces the signed manifest check or
authenticates the installer or release notes.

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

### Supervised tarball updates

**Install update** in **About Rex Ox** pins the offered stable version.
The bundled installer checks SHA-256 and applies the saved download
offline. Unlike the public installer, this path does not check signatures.
These internal requests require an intact one-line install, the same bin
and data roots and the exact `release.XXXXXXXX` name from `current`.
They do not adopt or repair an install.

Use a private directory owned by the caller (mode `0700`) outside the
install as descriptor 3. Pass a connected Unix `SOCK_SEQPACKET` socket as
descriptor 4. Keep standard input separate. The supervisor owns the cache
lock, publication and cleanup. Use a fresh, empty incoming directory and
discard it on failure. These requests need Python 3 in addition to the
usual installer dependencies.

1. Pass `--prepare-tarball --version vX.Y.Z --base BASE`. Prepare takes no
   install locks and runs neither client. It checks the native manifest,
   glibc floor, release checksum, archive digest and archive entries. It
   writes only the manifest, checksum file and archive to the incoming
   directory. Wait for `prepared-v1 TAG ARCH BASE RECEIPT` and a successful
   exit before publishing the directory. Keep the receipt separately. It
   binds the three file digests to the tag, architecture, roots, store and
   selected release. SHA-256 checks integrity, not publisher identity.
   With `--background` after `BASE`, prepare sends `request-v1` before
   each request, including redirects. Reply with the single byte `y` only
   while downloads are still allowed. Preparation never switches versions.
2. Pass `--apply-tarball --version vX.Y.Z --base BASE --receipt RECEIPT`
   with the prepared directory. Apply takes the install locks and copies
   the exact files into private scratch. It checks the receipt and repeats
   verification offline. It checks the installed hashes and both versions,
   stages a strictly newer release, checks both staged clients and saves
   `BASE` as `.previous` before asking for permission.
3. On `ready-v1 BASE STAGED`, reply with `commit-v1 BASE STAGED` within
   ten seconds. Each message is one newline-terminated ASCII packet. EOF,
   timeout or any other reply cancels the switch. After approval, apply
   rechecks the selection and replaces `current` in one rename. Both
   clients and the desktop files follow that selector.

Rex Ox publishes complete downloads under `rex-gui/updates-v1` in the
user's cache. Before sending permission it saves the proposal in
`.rex-ox-update-v1/transaction.json` beside the release store. Neither
record authorizes a retry.

Desktop processes share `entry.lock` and `presence.lock` in the same
private directory to coordinate **Restart Rex Ox**. The files can remain
after uninstall without blocking the
[fresh download default](#update-or-roll-back-a-one-line-install).
Only an open descriptor can hold a lock. Do not remove these files while
a client is running. The installer still takes its own locks before
changing the install.

`--inspect-tarball BASE` checks `current`, `.previous`, payload hashes and
both client versions under the installer locks. It reports the selected
and saved releases on descriptor 4. After an interruption, compare this
result with the proposal. A lost exit status does not mean the switch
failed. For an exact offline rollback, `--rollback-pair STAGED BASE` checks
both names under the install locks before restoring the saved release.
The desktop app also passes both release identities after the names. The
installer checks them under the same locks. The ordinary `--rollback`
command still works without a cache or supervisor.

For **Install Update and Relaunch**, check that both GUI builds report
`workspace-restore-v1`. Test a successful handoff and a failure before
readiness with the [offline update lab](lab.md#test-a-desktop-update-offline).
For **Relaunch when Idle** and **Install updates automatically**, both
builds must also report `quiet-restore-v1`.
Check minimized reopening and focus on both desktops for the update and
its fallback. Do not qualify a desktop if a window flashes or takes focus.
The supervisor uses the previous build's installer for one offline return.
It saves the failed pair in `.rex-ox-update-v1/failed-launch.json`. That
record stops another in-app install of the failed release against the same
predecessor. It does not block a terminal install or authorize a switch.

Before an update switches releases, the installer writes two private
records beside `transaction.json`. `source-release.XXXXXXXX.json` holds
the version. `verified-release.XXXXXXXX.json` binds the release name and
the version both staged clients reported to the SHA-256 digest of their
payload inventory. The receipt does not depend on device or inode numbers.
The live identity checks for a supervised switch still use both.

When the desktop inspects the target of a supervised update, it passes
the predecessor name, its live identity and the target version after
`--inspect-tarball BASE`. The installer checks both payloads and their
receipts under the install locks. If a fresh predecessor has no receipt,
the installer can save one while the original identity still matches.

After a reboot changes device numbers, the reopened desktop can refresh
the predecessor identity for a completed update with both receipts.
An interrupted switch still requires the original identity. If the
device number changed before an older install saved a predecessor
receipt, use the terminal installer to update or roll back.

Before switching back, the installer checks the outgoing source record
against the verified receipt and the outgoing payload inventory. It moves
the source record to `rolled-back-VERSION.json` to prevent automatic
reinstallation. Rollback does not run the outgoing clients. If the records
are missing or disagree, or the installer cannot save the marker, terminal
rollback leaves `.rollback-unconfirmed` in the restored release. This
blocks desktop updates only for that release. Installing an intermediate
release from the terminal lifts the hold. Check both clients with
`--version`. Turn off **Install updates automatically** or install a
release newer than the one you rolled back.

The 1.4.0 installer writes neither receipt. For updates made by that
installer, **Use previous version** can restore the previous release
without recording the version you left. This can happen after a vetoed
update or if the desktop exits or cannot reacquire the journal lock after
the switch. The rolled-back version can then install automatically again.

If the 1.4.0 script performs the rollback, it writes no marker or
confirmation. When a desktop proposal identifies the retired release,
the desktop can use a matching source and verified receipt to block a
retry. It cannot infer a rollback that left no evidence.

After switching back, the current installer writes
`rollback-release.XXXXXXXX.json` only if it consumed the restored release's
own `.previous` link and confirmed the outgoing version's rollback marker.
The filename identifies the outgoing release. The record binds its version
to the restored release name and identity and the link it consumed. If the
desktop was interrupted before it confirmed the update, it checks that
record against its exact target and the inspected selection. After a veto,
a terminal update has a different target. The desktop requires a single
confirmation for the restored identity and consumed link, a matching
verified receipt and the version marker. Conflicting evidence leaves the
proposal unresolved. If the selector rename fails and both links still
point to their original releases, the installer restores the inputs for a
later rollback attempt. It does not confirm the return.
Check both rollback routes offline, then offer a newer stable release.

If neither the state nor the settings folder can save **Later**, the
desktop can save `skipped-VERSION.json` in the same install directory.
Uninstall removes recognized private records but keeps the restart locks
and unrelated files.

## Renewal and rotation

Release verification uses the committed
`scripts/release/sigstore-trusted-root.json`. Cosign still checks Sigstore
credential validity. The signing configuration selects Fulcio v1 and
Rekor v1 without a separate timestamp service. Before a signer, workflow
or root change, review the upstream Sigstore trust and signing service
configuration and published TUF targets. Update the expected workflow
identity if its path changes. Keep these inputs in sync:

- `scripts/release/sigstore.py` and `scripts/release/check-proofs.py`:
  update changed root and signing configuration digests.
- `scripts/install.sh`: update the embedded root and signer if they change.

Check both Debian upgrade baselines against the updated root.

Publish and test a release candidate on both native targets. Do not take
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

## Candidate privacy checklist

Run this checklist for every release:

[retained-art]: package-notices.md#retained-artwork-and-mark-use

- Include [retained artwork and mark use][retained-art] in the release
  review. Record the disposition of the launcher, program marks and Kit
  defaults using the [artwork inventory](package-notices.md#launcher-and-fallback-review).
  List missing grants separately from decisions to retain artwork.
  Check forge attachments for artwork or data removed from the tree.
- Scan the candidate offline from a clean, detached index. Take paths
  from `git ls-files -z` and read the indexed bytes, including hidden
  files, filenames, binary metadata and archive members. Check for keys,
  tokens, credentialed URLs, private names, paths, endpoints, logs and
  captures. Test the scanner in a scratch index with a key-shaped file
  and a synthetic absolute home path. Both must alert without printing
  their contents. This scan does not check pinned asset hashes.
- Keep a private list of findings by category, path, line or archive
  member, and disposition. Do not include matched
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
