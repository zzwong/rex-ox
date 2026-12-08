# Releasing

This page is for maintainers. You do not need it to build either client or
run the [contributor checks](building.md#local-checks).

## Source releases

The `1.0.0` release is source only; later source-only releases follow the
same steps. Before tagging a release, bump the workspace version in
`Cargo.toml` and update `Cargo.lock` to the release version (`X.Y.Z`,
chosen as in [Choosing the version](#choosing-the-version)), rename
`Unreleased` in `CHANGELOG.md` to the new version and date, and add a fresh
empty `## [Unreleased]` section above it.

Run the [Candidate privacy checklist](#candidate-privacy-checklist) across
the candidate commit and selected history before creating the source archive
or pushing the tag. `scripts/check-source-archive.py` checks tracked paths
and pinned asset hashes, not candidate secrets, identities, or evidence.

Create the source archive with `git archive` on the tagged commit (`vX.Y.Z`)
so it holds only tracked files and records the build revision; never archive
a working-directory copy. Release signing does not apply to source releases.

Check the release from an empty directory with no GitHub credentials or local
project state, on clean Ubuntu and Fedora machines:

1. Clone the HTTPS URL in the README, check out `vX.Y.Z`, run the locked
   build, and run both clients with `--version`.
2. Repeat from the tag's source archive. Both builds must print the release's
   Cargo package version (`X.Y.Z`) and the tagged commit's short hash.
3. In a browser that is not signed in to GitHub, follow **Project changelog**
   from **About Rex Ox** and from **Settings**, and check that the page opens.

Before distributing any binaries, qualify the exact build and its packages,
and check the [package notices](package-notices.md) for that payload.

## Candidate privacy checklist

Run this checklist for both source and binary releases, including the
selected history:

- Carry the [retained artwork and mark use](package-notices.md#retained-artwork-and-mark-use)
  into the selected history, release artifacts and forge attachments. Those
  copies can include artwork that the candidate tree has since dropped.
- Scan the candidate commit offline from a clean, detached index. Take paths
  from `git ls-files -z` and read the indexed bytes, including hidden files,
  filenames, binary metadata and archive members. Check for key and token
  formats, credentialed URLs, account names, local paths and endpoints, and
  logs or captures. Test the scan in a scratch index with a new key-shaped
  file and a synthetic absolute home path; both must alert without revealing
  their contents.
- Before publishing history, scan the selected history offline in addition to
  the candidate index. Inspect every tree reachable in the selected commits,
  including files and paths that were later renamed or deleted, using the
  same categories as the candidate-tree scan. Inspect commit messages,
  annotated tag messages, and identity metadata (author, committer, and
  tagger names and email addresses) for keys, tokens, credentialed URLs,
  private names, local paths, private endpoints, and private evidence
  locations. Record findings in the private list by commit or tag ID, field
  or path, and category without copying matched values, and remove or rewrite
  affected commits and tags before pushing.
- Keep a private list of category, path, line or binary member, disposition
  and action. Do not include matched values or upload the list. Review each
  exemption: retain required attribution, intentional compatibility
  identifiers and synthetic fixtures with a documented purpose. Review
  private CI configuration separately before any export.
- The [loopback TLS fixture](../crates/core/tests/fixtures/tls/README.md) has
  one permanently public test leaf key at
  `crates/core/tests/fixtures/tls/loopback-key.pem`. Verify the certificate
  chain and loopback-only identity offline. Exempt only that exact path and
  the digest of the reviewed key, not a directory, extension or key pattern.
  Never install the test root or reuse the key.
- If a match might be a real credential, stop. Report only its type and
  location privately so the operator can revoke or rotate it. Do not try
  credentials or contact example hosts. Deleting text does not revoke
  credentials, and a clean candidate-tree scan does not cover older history
  or forge attachments.

## Binary packaging workflow reference

The Cargo workspace version is shared by `rex-gui`, `rex-tui`, and `rex-core`.
Use a numeric `X.Y.Z` version in `Cargo.toml` and the exact tag `vX.Y.Z`.
For example, version `1.0.0` uses the tag `v1.0.0`. Pick the number as
[Choosing the version](#choosing-the-version) says.

**`v1.0.0` is source only.** Pushing a version or rehearsal tag runs CI.
It does not start a package build. **Linux release candidate** builds and
qualifies packages when dispatched manually. If signing is enabled, it
pauses for approval to sign the three manifests. If draft creation is also
enabled, a separate approval can create an unpublished draft. The workflow
never publishes the draft or changes an existing release.

1. Review the exact commit on protected `main`. Require tag rulesets that
   restrict creation, updates, and deletion for rehearsal and release tags.
   For a rehearsal, protect `rehearsal-linux-*`, then push a unique
   `rehearsal-linux-<digits>` tag. For a release candidate, use an existing
   protected `vX.Y.Z` tag that matches the workspace version. Both modes
   need a version newer than `1.0.0` for the Debian upgrade test. Wait for
   both required CI jobs (`checks` and `dependencies`) on the tag push to
   pass on the same current attempt.
2. Before dispatching in `release` mode, turn on **Enable release
   immutability** in the repository's GitHub settings. Confirm that the
   repository API returns `"enabled": true`:

   ```sh
   gh api repos/zzwong/rex-ox/immutable-releases
   ```

   Do not dispatch in `release` mode if the check fails or immutability is
   not enabled. Dispatch **Linux release candidate** on the tag itself.
   Choose `rehearse` or `release` and enter the full lowercase commit SHA.
   Use only reviewed source. A read-only token does not make source safe
   to execute.
3. Check both package jobs. They build natively on fresh Ubuntu 24.04
   runners. The x86-64 job qualifies the tarball, RPM and Debian package.
   The AArch64 job qualifies its tarball. Both jobs must report immutable
   handoffs from the same build attempt. Each artifact includes a receipt
   with the source, CI attempt and exact file digests. Each job reports the
   artifact ID, envelope digest, receipt digest, and measured glibc floor.
   The x86-64 receipt also binds `qualification.json`. **Verify packages
   and prepare unsigned manifests** downloads both artifacts by ID and
   checks the archive digests before extracting them. It verifies both
   receipts and every file they list, then rechecks the tag and original
   CI attempt before upload.
4. Review the **Verify packages and prepare unsigned manifests** summary.
   It lists the tag, full source and workflow SHAs, CI and build attempts,
   qualifying jobs, artifact IDs, and the SHA-256 of each manifest. The job
   uploads the x86-64 and AArch64 manifests and the separate Debian manifest
   as one immutable artifact. These manifests do not publish an installable
   release or prove reproducible builds.

Public artifact uploads count as distribution. Before clearing them, record
redistribution and privacy review for the exact candidate, including the
[privacy checklist](#candidate-privacy-checklist) and the
[notice review](package-notices.md). The repository variable
`LINUX_CANDIDATE_PUBLIC_REF` must match `refs/tags/<tag>@<sha>` with the
full lowercase commit SHA. Leave it unset while clearance is pending. With
no matching clearance, a rehearsal can build and test but fails before
upload. A release candidate stops before building. Passing the package
checks does not grant redistribution rights.

If Debian qualification fails on a cleared ref, look for guest diagnostics
in `linux-x86_64-debian-failure-attempt-<N>`. This artifact is separate from
package handoffs and expires after five days.

### Approve manifest signatures

Leave the repository variables `ENABLE_REHEARSAL_SIGNING` and
`ENABLE_RELEASE_SIGNING` unset to skip signing. Before setting either
variable, configure its environment with one user reviewer and admin
bypass disabled. Restrict `rehearsal-sign` to only the
`rehearsal-linux-*` tag pattern and `release-sign` to only the `v*` tag
pattern, using custom deployment policies rather than protected branches.
The workflow checks these protections and does not configure them. Leave
self-review allowed if the same maintainer dispatches and approves runs.

To qualify signing, clear the candidate ref with
`LINUX_CANDIDATE_PUBLIC_REF`, set `ENABLE_REHEARSAL_SIGNING` to `true`,
and dispatch on a protected `rehearsal-linux-<digits>` tag. Review the
run attempt's summary before approving **Approve and sign the three
manifests**. Approve only the exact run attempt and manifest digests you
reviewed. Signing uses GitHub Actions OIDC and a public transparency log.
Use only public-safe manifests.

Approval permits signatures for those bytes. It does not publish the
binaries or mean that the approver built or audited them. The signing job
rechecks the tag, admitted CI, candidate attempt, environment approval,
and manifest digests. If a check fails, run a new candidate, review it,
and approve it again. Do not rerun the signing job alone.

After verifying the three proofs, the signing job creates GitHub build
provenance attestations for the four package digests from the verified
manifests. It does this in both modes without downloading the packages.
For an extra check on a local package, use GitHub CLI 2.102.0 or later.
Earlier versions can accept the wrong signing workflow or source ref.
Substitute the package filename for `PACKAGE` and the exact release
version for `VERSION`:

```sh
gh attestation verify PACKAGE --repo zzwong/rex-ox \
    --signer-workflow zzwong/rex-ox/.github/workflows/release-linux.yml \
    --source-ref refs/tags/vVERSION
```

Rehearsal builds carry attestations for rehearsal refs, which this command
rejects. GitHub attestations supplement the signed manifests. They do not
change what you trust when downloading the installer.

The rehearsal summary records the bundle media type, log entry count,
kind, and version, and whether a signed entry timestamp (SET), inclusion
proof, checkpoint, and RFC 3161 timestamps are present. The signing step
logs the Rekor log index for each bundle. The signing verifier accepts
only a Sigstore v0.3 blob bundle with a leaf certificate, one Rekor v1
`hashedrekord` 0.0.1 entry, a valid SET, and an inclusion proof with a
signed checkpoint. It rejects Rekor v2 and any RFC 3161 material, even if
the bundle also has a Rekor v1 SET. The job uploads the three verified
proofs in a separate immutable artifact. If signing or verification
fails in a rehearsal, look for `unverified-rehearsal-bundles-<sha>-attempt-<n>`.
The diagnostic artifact expires after five days and cannot prove a release.
If the rehearsal emits an unsupported format, keep production signing
disabled and do not draft a release. Qualify the exact format separately
on both native targets before using it.

Download only the three unsigned manifests and only the three verified
proofs into separate local directories. From reviewed source on clean
x86-64 and AArch64 recipients with external networking disabled, use the
pinned Cosign in `PATH`, the system Python `cryptography` package, and
the independently reviewed exact rehearsal tag, version, and source SHA:

```sh
/usr/bin/python3 -I -B scripts/release/check-proofs.py verify \
    rehearse TAG VERSION SOURCE_SHA MANIFESTS PROOFS
```

This maintainer command does not enroll an installer or trust rehearsal
signatures for a version tag. Leave `ENABLE_RELEASE_SIGNING` unset until
the hosted rehearsal and both offline recipient checks pass. When
approved for production, `ENABLE_RELEASE_SIGNING=true` selects
`release-sign` on a protected version tag. Before publishing, require both
native recipient checks to pass with the exact tagged installer.

The signing verifier pins the public [Sigstore TUF target][sigstore-root]
`trusted_root.json` at SHA-256
`6494e21ea73fa7ee769f85f57d5a3e6a08725eae1e38c755fc3517c9e6bc0b66`.
The file includes the Fulcio CAs, CT logs, Rekor keys, and timestamp
authority chain (though the verifier rejects RFC 3161 timestamps). The
active Fulcio CA chain expires in 2031. The signing trust review expires
at 2027-06-01 00:00 UTC. Review root rotation, validity, and the digest
before renewing it. The offline verifier does not refresh TUF metadata.
Publish a new release with renewed verification pins before the cutoff.

The signer pins `scripts/release/sigstore-signing-config.json` at SHA-256
`12c877c486ae518aa1fd8765bb6908233facfcce72a30a9dbaed25d3d3c813b6`.
It comes from the [Sigstore TUF signing config target][sigstore-config]
at SHA-256
`9711a6d5375706957a4859af31c5866a4474f81f0544f9f4b76c9c4f4c8a539c`,
with `tsaUrls` and `tsaConfig` removed. It selects Fulcio v1 and Rekor v1
at `rekor.sigstore.dev`, with no RFC 3161 timestamp authority.

[sigstore-root]: https://tuf-repo-cdn.sigstore.dev/14.targets.json
[sigstore-config]: https://tuf-repo-cdn.sigstore.dev/targets/9711a6d5375706957a4859af31c5866a4474f81f0544f9f4b76c9c4f4c8a539c.signing_config.v0.2.json

### Check the committed installer

Recipients download `scripts/install-release.sh` over HTTPS from the exact
version tag in `zzwong/rex-ox`. Review that file as part of the source
before tagging. To check that it matches its source inputs, render to a
new path (`output`) in a private directory and compare the files:

```sh
python3 -I -B scripts/make-release-installer.py --production "$output"
cmp "$output" scripts/install-release.sh
```

Commit any change to the generated installer before tagging. The workflow
does not publish a separate installer or trust policy. The tagged script
pins its own verification inputs, including the Sigstore root and the
Cosign version and Linux architecture digests in `scripts/release_verify.py`.

Require **Qualify the native x86-64 recipient** and **Qualify the native
AArch64 recipient** to pass for the same attempt before approving a draft.
The x86-64 recipient checks the tarball, RPM, and `.deb`; AArch64 checks
its tarball. **Report complete release installer rehearsal** requires both
native results. Rehearsal signatures cannot authenticate a version tag.

### Approve a Linux release draft

Leave `ENABLE_BINARY_DRAFTS` unset to skip draft creation. Before setting
it to `true`, qualify the complete hosted rehearsal. Check that **Verify
signed release inventory** lists 14 proposed attachments and the notes,
and that no release or draft exists for the rehearsal. Rehearsal records
an inventory without release write access. It uses only the rehearsal
signing identity. Before approval, review the recipient instructions
against the tagged installer. Do not repair unreviewed instructions in
a draft.

Confirm that the `release-draft` environment requires one maintainer as a
user reviewer, blocks admin bypass, and restricts deployments to the `v*`
tag pattern. The workflow checks the environment before requesting draft
approval and again before writing. It uses the job token and needs no
release secret. GitHub applies approval to the draft job's deployment.
The job refuses an inventory carried over from an earlier attempt.

1. [Enable release immutability](#binary-packaging-workflow-reference)
   before dispatch. Dispatch in `release` mode on the reviewed protected
   version tag and approve signing after checking the exact bytes. Never
   use `v1.0.0`.
2. Review **Verify signed release inventory**. Check the tag, full source
   SHA, CI run and attempt, build attempt, proposed title and notes, and
   each attachment size and SHA-256. Approve **Approve and create a Linux
   release draft** only for that run attempt and inventory. Do not create
   a release for the same tag in parallel.
3. Open the draft link only after the job reports successful read-back.
   The job downloads and hashes all 14 attachments by ID during read-back.
   Review the populated notes and complete the recipient verification and
   redistribution checks before deciding whether to publish.
4. Before using **Publish release**, confirm that release immutability is
   still enabled. Confirm the installer download in the notes serves the
   reviewed file from the exact tag over HTTPS. Check the draft's tag,
   `draft: true` state, title, notes, live tag, and all 14 attachments
   against the inventory. With authenticated GitHub access, substitute
   `RELEASE_ID`, `ASSET_ID`, `FILE`, and `TAG`:

   ```sh
   gh api --paginate 'repos/zzwong/rex-ox/releases/RELEASE_ID/assets'
   gh api repos/zzwong/rex-ox/releases/RELEASE_ID
   git ls-remote https://github.com/zzwong/rex-ox.git \
       refs/tags/TAG 'refs/tags/TAG^{}'
   ```

   Compare each asset's name, size, and service digest to the inventory.
   If a service digest is missing, download that asset by ID and hash it:

   ```sh
   gh api -H 'Accept: application/octet-stream' \
       'repos/zzwong/rex-ox/releases/assets/ASSET_ID' > FILE
   sha256sum FILE
   ```

   Compare the peeled SHA (`^{}`) if present, or the tag SHA otherwise, to
   the reviewed commit. Only the maintainer publishes.
5. After publishing, require `.immutable` to be `true` in the published
   release's API response and require `gh release verify` to succeed for
   the exact tag:

   ```sh
   gh api repos/zzwong/rex-ox/releases/RELEASE_ID --jq '.immutable'
   gh release verify TAG --repo zzwong/rex-ox
   ```

   If either check fails, withhold the announcement and investigate.
   GitHub's release attestation covers the release tag and assets. Release
   notes remain editable. The attestation does not authenticate the notes
   or the installer downloaded separately from tagged source.

The attachment set is two tarballs, one RPM, one `.deb`, their four
single-package checksum files, three manifests and three Sigstore proof
bundles. GitHub's source links are separate. The draft does not include an
installer, trust policy, receipts, or build evidence.

#### Draft failure

Creating a release and uploading assets are separate requests. An
interruption can leave an incomplete draft. Check the returned release ID
with authenticated access. If there is no confirmed ID, list all releases,
including drafts, and check for that tag. Do not retry a request with an
unknown outcome. Do not rerun against the draft, change its attachments,
delete it, or publish it. Hold it for investigation and use a new version
if needed.

The workflow serializes dispatches for the same tag. It cannot prevent a
separate writer from creating or changing a release. The job token has
`contents: write` because GitHub does not offer draft-only permission.
The reviewed workflow and approval limit how the job uses that token.

### Run a separate desktop check

For a separate desktop check on the same source, use the version of Zig
pinned in `mise.toml` and a dedicated Rex fixture:

```sh
ZIG=/path/to/zig scripts/build-cache.sh run --kache -- cargo build -p rex-gui
tools/lab/lab.py release-smoke smoke --bin target/debug/rex-gui \
    --rex /absolute/path/to/1.0.1/rex
```

See [Smoke test](lab.md#smoke-test) for the controls it checks and
[obtaining a fixture](lab.md#obtain-a-server-fixture-optional) for the server
input. Review the printed results; `smoke` takes the lab down when it ends.

### Debian publication gate

Leave production signing disabled until proof qualification passes. Before
publishing a Debian package, require fresh install and upgrade checks on
Ubuntu 24.04 and Debian 13, plus the Ubuntu regression check, to pass in
the same release-tag build attempt. All four install and upgrade rows must
record the SHA-256 of that attempt's x86-64 binary tarball and amd64 `.deb`.
Stop before signing if a pin, baseline, apt pool, runtime check, or cleanup
fails.

The qualification record lists each row's image, Rex fixture, `lab_grid`,
and apt pool index digests. Keep this record with the candidate. Review
runtime evidence separately. Do not include the baseline, pool, fixtures,
or guest state in the handoff.

Before signing, reselect both immutable package artifacts and the
manifest artifact. Verify the tag, source SHA, tag CI, build run and
attempt, and all three manifest digests. Recompute the x86-64 tarball and
amd64 `.deb` digests for Debian qualification and reject missing, stale,
or conflicting rows. The separate
`rex-ox-X.Y.Z-linux-amd64.deb-manifest-v1.json` records the digest of the
x86-64 binary tarball used to build the `.deb`. It also records the exact
`rex-ox_X.Y.Z-1_amd64.deb` name, package digest, and measured glibc floor.
The RPM and `.deb` wrap the tarball's client binaries. The Debian
dependency solver can require more than the measured glibc floor.

Once production signing is enabled, sign the Debian manifest with the
approved tag workflow identity. Verify both the proof and the exact
`.deb` before creating a draft. Keep the `.deb` out of `SHA256SUMS` and
the RPM checksum file. Its `.deb.sha256` file checks integrity and does
not authenticate the publisher. A proof for the tarball does not
authenticate the `.deb` or its control archive. Hold publication until
the exact tag passes, redistribution is cleared, and recipients can
verify the `.deb` before running `apt install`.

### Hosted package previews and dependency cache

Dispatch **Linux package preview** manually on a branch. With **Package
check to run on this branch** set to the default `preview`, it checks the
x86-64 tarball on Ubuntu and RPM installation on Fedora. It runs on
GitHub-hosted Ubuntu 24.04 by default. A branch preview can restore an
exact, previously tested package from that branch and reruns the smoke tests
on those files. A preview on `main` always builds and tests fresh packages.
The workflow does not run automatically or publish anything. Pull requests
still get the required hosted checks.

The preview has a separate native release dependency cache. Only manual
runs on `main` write it, after both smoke tests pass and the job removes
workspace outputs. Other branches can restore it; on a miss they discard
both the job's Cargo home and its compiler outputs before building. The
cache key covers the Cargo manifests, lock file, vendor trees, build
settings, toolchains and installed native packages, not the source commit.
Release candidate jobs do not restore these caches or reuse preview packages.

A repository can set the `CI_RUNS_ON` variable to run the hosted CI jobs on
its own runners, using a JSON string for one label or a JSON array for a
list.

### Installing a binary release

Use these steps when a [release](https://github.com/zzwong/rex-ox/releases)
lists Linux packages for your architecture. `v1.0.0` is source only. Do
not use the `v1.0.0` checksum installer or the checksum files alone to
install a package.

Download the installer over HTTPS from `refs/tags/` in `zzwong/rex-ox`
on GitHub. Start in an empty directory only you can change. Set `tag` to
the exact release tag:

```sh
tag=vX.Y.Z
curl --proto '=https' --tlsv1.2 -fO "https://raw.githubusercontent.com/zzwong/rex-ox/refs/tags/$tag/scripts/install-release.sh"
```

Stop if the download fails. Do not follow redirects or pipe the script
into a shell. You trust GitHub. The script itself is unsigned. Anyone who
controls a maintainer's GitHub account or can edit the release page can
change what you download. Release notes remain editable on immutable
releases; follow the tagged source if the notes differ.

Use system Python 3.11 or newer with `cryptography` and the
[pinned native Cosign](#verify-a-sigstore-release-offline). The installer
checks the Cosign pin itself. Starting on 2027-06-01 (00:00 UTC), this
installer stops new installs and package verification. Use a newer release
or [build from source](building.md#building).

For a fresh tarball install, install `curl`. The script strips proxy
environment variables from its downloads and requires direct HTTPS access.
On systems with RPM, the install ownership check needs working Bubblewrap
(`bwrap`) to read the RPM database offline. Run as your user in bin and
data roots with no existing Rex Ox install:

```sh
sh install-release.sh "$tag"
```

The script verifies the native tarball before installing both clients in
`~/.local/bin` (or `REX_OX_BIN`) and the launcher and icons in
`~/.local/share` (or `XDG_DATA_HOME`). It does not resolve `latest`, update,
or migrate an install. To install a later release, choose different bin
and data roots, or back up and move the existing install first as
described in [Check install ownership](building.md#check-install-ownership).

For offline status and recovery, keep the installer from the tag you
installed and use the same bin and data roots. If the first install stops,
use the installer from the tag you tried to install.
Check `--status` first. Run `--recover` only if it stopped after
preparation. Neither command needs Cosign or a network connection, even
after 2027-06-01:

```sh
sh install-release.sh --status
sh install-release.sh --recover
```

For offline verification, put the exact package, its manifest, and
`<manifest>.sigstore.json` in a trusted directory. The directory and the
three files must be owned by you or root and must not be group- or
world-writable. Use the release notes to identify the files and set
`directory` to that absolute path, without symlinks or `..`.
`--verify-only` selects the native architecture and installs nothing. To
check a tarball before unpacking:

```sh
sh install-release.sh --verify-only "$tag" "$directory" tar
```

For packages, set `version=${tag#v}`. Run only the pair for your package.
The package manager opens the file again; verification does not prevent
replacement between the check and installation. Keep the file unchanged
and install only that file after verification succeeds:

```sh
sh install-release.sh --verify-only "$tag" "$directory" rpm &&
    sudo dnf install "$directory/rex-ox-${version}-1.x86_64.rpm"
```

```sh
sh install-release.sh --verify-only "$tag" "$directory" deb &&
    sudo apt install "$directory/rex-ox_${version}-1_amd64.deb"
```

RPM and Debian packages are x86-64 only. The package manager installs the
clients in `/usr/bin` and desktop files under `/usr/share`. A per-user
launcher or binary can still take precedence.

For extra online checks, use GitHub CLI 2.102.0 or later. Replace `PACKAGE`
with the downloaded package's path:

```sh
gh release verify-asset "$tag" PACKAGE --repo zzwong/rex-ox
gh attestation verify PACKAGE --repo zzwong/rex-ox \
    --signer-workflow zzwong/rex-ox/.github/workflows/release-linux.yml \
    --source-ref "refs/tags/$tag"
```

The first command checks that the file matches GitHub's release attestation
for the exact tag. The second checks build provenance from the release
workflow on that ref and rejects rehearsal refs. Neither replaces the
signed manifest check or authenticates the installer or release notes.

### Rehearse a release manifest offline

The offline manifest producer below rehearses the legacy tag-run cache
format. It is not connected to the hosted candidate handoff or the
source-only release. It does not change what the installer checks, sign
anything, or prove publisher identity.

From the producing checkout, with the verified handoff still under
`target/release-assets/<target>`, run the producer for each successful
package job:

```sh
mkdir -p target/release-manifests
python3 -I -B scripts/release_manifest.py target/release-manifests
```

Use the same environment as `scripts/package-cache.py verify-handoff`:
`VERSION`, `PACKAGE_SHA`, `PACKAGE_TARGET`, the tag event and ref
(`GITHUB_EVENT_NAME` and `GITHUB_REF`), the tag run and attempt
(`GITHUB_RUN_ID` and `GITHUB_RUN_ATTEMPT`), `HANDOFF_KEY`, `CACHE_HIT`,
`MATCHED_KEY`, `CHECKSUM`, and `RPM_CHECKSUM` for x86-64. Also set `REQUIRES`,
`PRODUCER_RUN`, and `PRODUCER_ATTEMPT` from that successful package job's
`requires`, `producer-run`, and `producer-attempt` outputs. Do not derive
these values from the restored files. The producer rechecks the handoff
with the same verifier and checks the format of the job's glibc requirement,
run and attempt. It does not rerun smoke tests or measure the clients' glibc
floor again.

The output is `rex-ox-X.Y.Z-linux-ARCH.manifest-v1.json`: UTF-8 JSON with
sorted keys and a final LF. It records `schema` (integer `1`), `product`
(`rex-ox`), `version` (numeric `X.Y.Z`), `commit` (40 lowercase hexadecimal
digits), `arch` (`x86_64` or `aarch64`), and `assets`. Each asset records
`kind`, exact basename (`name`), lowercase `sha256` and `min_glibc` (a string
such as `2.39`). The tarball (`tar`) comes first. The x86-64 RPM (`rpm`) comes
second and has the same glibc floor as the tarball's clients; that number is
not a statement about its other system dependencies. AArch64 has only the
tarball, and an absent AArch64 target has no manifest.

Keep these files outside `target/release-assets/` so the cache's exact file
set and the legacy checksum sidecars stay unchanged. The producer won't
replace an existing manifest. To rehearse a recovered AArch64 handoff,
generate only that target's file; leave x86-64 alone. Any later signing step
must sign the file's exact bytes, not JSON read and written back out.

### Stage a verified Linux tarball

Release tooling can use the shared payload checker to stage a current
notice-bearing Linux tarball for inspection or repackaging. Check the
archive's SHA-256 against trusted metadata first. For a signed release,
authenticate that metadata against the independently approved signer
before using the digest. A later signing step will need protected signing
keys kept out of build jobs and caches. Use disposable keys generated in
private scratch for signing tests.

```sh
stage=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-payload.XXXXXXXX")
python3 -I -B scripts/release_payload.py X.Y.Z x86_64 ARCHIVE "$stage"
# Inspect or repackage the tree at the printed path, then remove the stage.
```

Use the expected version without a leading `v` and the expected
architecture (`x86_64` or `aarch64`). Keep the verified archive and
staging directory under your exclusive control until staging is complete.
The Python API accepts the same open archive used for digest verification.

The checker inspects the whole tarball before writing the tree. It requires
the exact release directory and file set with their package modes, checks
both client ELF headers, the desktop launcher identity and command, the
eight square PNG headers, and the target heading of the third-party notices.
It accepts regular files and directories with GNU or ustar paths, bounds
the unpacked file data to 256 MiB and the compressed archive to 257 MiB,
and rejects links, special files, and unexpected metadata. It stages the
files as the current user and runs no package code. The check is for the
current payload contract. It does not stage historical archives with an
SVG icon or missing notices.

### Build a local amd64 Debian package

The [Debian wrapper](../packaging/debian/README.md) verifies a signed manifest
and its matching Linux x86-64 tarball, then wraps those exact client binaries
with the producing commit's AppStream metadata. It derives linked-library
dependencies in the builder and checks the measured glibc floor against
the manifest. Two distinct Ubuntu 24.04 builds (glibc floor 2.39) passed
[local qualification](../packaging/debian/README.md#qualify-the-installed-package)
on native amd64 Ubuntu 24.04 and Debian 13 guests. The checks cover apt
install and upgrade, dpkg removal and purge, and interactive prompts in
both installed clients on Xvfb and a PTY. Rerun the checks for each new
package. The local wrapper does not add files to a release handoff.

### Verify a Sigstore release offline

Use the tagged installer from
[Installing a binary release](#installing-a-binary-release) to verify a
published package offline. The separate OpenSSH rehearsal is for test
fixtures and does not provide a fallback for Sigstore.

The signer signs the exact v1 manifest bytes and supplies
`<manifest>.sigstore.json`. The installer requires a Sigstore v0.3 blob
bundle with the signing certificate, a Rekor v1 signed entry timestamp,
and an inclusion proof with its signed checkpoint. Cosign verifies the
bundle against the embedded Sigstore root. This includes the certificate
transparency log and the leaf certificate at the signed entry time. An
expired leaf can still prove a release was signed while it was valid. The
installer rejects Rekor v2 and RFC 3161 timestamps.

Cosign checks the GitHub Actions issuer
`https://token.actions.githubusercontent.com` and the exact certificate
identity for `zzwong/rex-ox`, `.github/workflows/release-linux.yml`, and
`refs/tags/vX.Y.Z` for the tag you pass. After Cosign succeeds, the installer
checks the authenticated leaf certificate for the source repository ID
`1486766547`, source repository owner ID `6979793`, and runner environment
`github-hosted`. It requires the source commit from that leaf to match the
commit in the signed manifest. It does not look up the live tag. The
installer checks the package name and digest against the signed manifest
and checks the glibc floor for tarballs. It never downloads trust files or
a verifier. A test signature cannot prove a production release. A valid
signature cannot tell you whether a newer release exists, and it does not
protect against control of a maintainer's GitHub account or an edited
release page.

Install the pinned [Cosign v3.1.6](https://github.com/sigstore/cosign/releases/tag/v3.1.6)
Linux binary on `PATH` as `cosign`. Use `cosign-linux-amd64` on x86-64 or
`cosign-linux-arm64` on AArch64. The installer runs a private copy only
if its digest matches the native pin and removes the copy afterward.
Verification uses private directories under the system's sticky `/var/tmp`,
regardless of `TMPDIR`. In a sandbox without `/var/tmp`, `--verify-only`
accepts `--snapshot-dir DIR` after the package kind to use an existing
private directory instead. `DIR` must be owned by you or root and must not
be group- or world-writable. Use an absolute path without symlinks or `..`.
Shared writable parent directories must have the sticky bit set. Other
users must not be able to replace any parent directory or write into `DIR`.
The snapshot directory needs space for the Cosign copy and must allow
executables to run. The clients do not need Cosign.

Verification failure stops installation. Starting on 2027-06-01 (00:00
UTC), the installer stops new installs and package verification. Offline
status and recovery of the original prepared install still work with the
installer from that tag.

Before publishing, compare the proof's source repository, workflow, tag
and source commit claims with the reviewed source and signing summary.
Require both native recipient checks with networking disabled and the
pinned Cosign. Keep public-safe results with the release review. Do not
publish if any check fails.

Before expiry or a planned root or workflow rotation, review the new pins
and qualify an updated installer on both native targets for a new release
tag. Release mode refuses to proceed when fewer than 90 days remain before
the installer cutoff. Update these inputs together for a renewal:

- `PRODUCTION_EXPIRES` in `scripts/release_verify.py`.
- `ROOT_REVIEW_EXPIRES` in `scripts/release/check-proofs.py`.
- `expires` in `scripts/release/sigstore-discovery-v1.json` and the digest
  in `PRODUCTION_DISCOVERY_BINDING` in `scripts/release_enrollment.py`.
- A new pin on its own line in `scripts/recovery-pins-v1.txt`. Never
  remove old pins.
- The regenerated `scripts/install-release.sh`.
- The dates in `README.md`, the docs, `CHANGELOG.md`, and the notes
  template in `scripts/release/assemble-draft.py`.

An installer with a new expiry or root does not manage installs made by
an earlier installer. Keep using the installer from your installed tag
for offline status and recovery. Publish the renewal release before the
cutoff. Do not extend expiry locally or add trust from release assets.

If you suspect a compromise, stop signing and installing. Revoke affected
forge access and tell recipients which releases to avoid. Do not recover
an install from known-compromised bytes.

The [local Nix recipe](../packaging/nix/README.md) verifies the x86-64
tarball with Sigstore. Signed-input NixOS qualification is pending a
published release. The local Debian repack script still requires its
separately trusted OpenSSH inputs. A Sigstore proof does not replace those
inputs.

### Authenticate a newly discovered tag

The offline discovery rehearsal checks a later fixture release without
downloading its tarball or changing the install. For the first install in
this rehearsal, use the exact tag and full commit approved for the fixture.
For public packages, use the [tagged installer](#installing-a-binary-release).
There is no production update check yet.

Discovery uses a separate policy with purpose `discovery`, its own approved
policy SHA-256, and a pinned trusted root SHA-256. The build binds those bytes
independently of the feed, environment, settings and local receipts. The
policy pins one repository, the GitHub Actions issuer, one exact workflow
path, the `refs/tags/v*` rule, and the first invalid UTC date (`expires`).
For an exact `vX.Y.Z` candidate, the verifier builds the exact tag ref and
workflow certificate identity. It never uses a path from the release.
The synthetic binding is for tests only. The production approval digest is
unset.

Discovery uses the same pinned Cosign v3.1.6 and Rekor v1 blob proof as
bootstrap. It also uses the trusted system Python `cryptography` X.509 reader
(checked offline with Fedora 44's `python3-cryptography` 50.0.0). Use the
system interpreter in isolated mode, not modules supplied with a release.
The reader checks the exact leaf from the bundle Cosign verified. Fulcio
encodes the source repository URI, digest and ref as DER UTF8Strings at
`1.3.6.1.4.1.57264.1.12`, `.13` and `.14`. The digest must be one full
lowercase Git commit and match the manifest. The optional legacy SHA at `.3`
is raw ASCII and must agree. Build signer and workflow definition digests
are not source digests.

The fixture checker matches the independently approved discovery policy
and the policy used to verify the new release against the enrollment. It
then refuses releases at or below the effective replay floor, including a
release the user cancelled or rolled back. An admission written before a
selection starts does not raise the floor. The checker refuses conflicting
signed details for the same architecture, version and archive digest.
Status and offline recovery check the admission and floor for each view
that the store references. A cancellation must name a cancelled activation,
and an interrupted update must start from a confirmed selection. These
checks use the sealed file index without opening a discarded release's
payload. Policy expiry stops new checks but does not stop offline rollback.
A valid proof does not show whether the feed is current.

Before enabling discovery, verify a public-safe proof from the approved
workflow on clean recipients of each supported architecture. Show that the
right to push tags alone cannot run altered workflow contents at the
accepted path with the accepted identity. Keep production disabled if the
forge controls and certificate claims cannot establish that boundary. The
owner must check the exact digest, tag and commit against the build record
before approving signing. Approval cannot make a compromised signer safe.

For a planned signer or root change, independently review the replacement
binding. Set an end date for using both bindings, verify both approved paths,
and retire the old binding. If signing trust is compromised, stop signing
and checking for updates. In the rehearsal, start again with separately
approved fixture inputs. Do not accept a replacement policy from the feed.

### Rehearse fresh tarball enrollment

Render an exact-tag test installer with `--enroll-test-tarball`, an
independently reviewed test Sigstore policy, and its trusted root. Use
private bin and data roots with no existing Rex Ox files or release store.
Running the installer with the approved tag stages both clients, checks
their version and build, and installs a generation with an offline recovery
script. The OpenSSH, checksum, and ordinary Sigstore rehearsals do not
create enrollment records.

The enrollment ties the exact tag, full signed commit, manifest and archive
hashes to the first installed generation. It records the SHA-256 of the
exact bootstrap policy bytes. To bind a separate discovery policy at render
time, supply `--discovery-policy`, `--discovery-trusted-root`, and
`--approved-discovery-sha256`. Obtain the approved discovery digest
independently of the release and the bootstrap policy. The installer
records `sigstore-discovery-v1`, the profile, and the exact discovery
policy digest. It does not read discovery settings at install time.

Without these inputs, the discovery field is `null` and grants no
permission to check. You cannot change the discovery binding on an
already enrolled install. The receipt, admission, and floor records do
not supply verifier keys or commands.

Check `--status` with the original installer or `recovery-v1.sh` under the
bin root's `.rex-ox-releases-v1` directory. If the first install stops, use
`--recover` with the same script. The original installer can publish a
missing recovery script only if a valid preparation exists and neither a
transaction journal nor a selector exists. Run it with `--recover` and
the original `REX_OX_BIN` and `XDG_DATA_HOME`. Neither recovery path
requires a download.

If the recovery script is damaged, or it is missing after the installer
writes a journal or selects the release, the original installer reports a
mismatch. It does not replace conflicting evidence. Leave the files in
place and restore a matching backup of both roots, or choose empty roots.
If the stop predates a durable preparation, choose empty roots. The
installer refuses to adopt the files. There is no previous release on a
first install.

Back up the whole `.rex-ox-releases-v1` directory, both root markers, and
the public symlinks together. Keep the original trusted installer as a
second recovery route. A moved or independently restored root pair needs
revalidation. The local evidence cannot detect a restored older snapshot
or protect against another process with your permissions.

Use `scripts/check.sh release-proof` to test bootstrap, discovery,
generation changes, and refusal cases with synthetic releases and pinned
Cosign. It runs offline on x86-64 Linux from a public checkout. See
[Rehearse Sigstore verification offline](building.md#rehearse-sigstore-verification-offline)
for prerequisites and the local-tarball check. Full-scope hosted CI runs
this suite as part of `checks`. Run it again on a clean x86-64 checkout
during release qualification. The default local `scripts/check.sh` does
not run this suite.

`scripts/check.sh release-generations` covers enrollment and recovery with
local test signatures. To test migration of a v1 tarball install, run
`scripts/check.sh release-proof-historical` on x86-64 Linux. The check
fails if the checkout lacks the exact reviewed source commit and its
scripts. A fresh binary install does not migrate an existing install.

The recovery script comes from `scripts/recovery_release.py`. Newer
installers and status helpers recognize reviewed ABI 1 digests from
`scripts/recovery-pins-v1.txt`. When recovery sources change, render and
review the new script, then add its digest to that file. Keep supported
earlier digests. An update never replaces the recovery script already in
the store.

### Enroll an existing v1 test tarball

Use the independently obtained test enrollment installer and the exact
tag of the installed release. The installer must include the two reviewed
artifacts for the installed build. From that build's source checkout,
render the helper with `python3 -I -B scripts/release_status_bundle.py`
and the recovery script with `python3 -I -B scripts/recovery_release.py
OUTPUT`. Pass those files to `scripts/make-release-installer.py` as
`--migration-helper` and `--migration-rescue`, with the same bootstrap
and discovery inputs used to build the installed GUI. The renderer
accepts only the build and artifact pins listed in its source.

Set `REX_OX_BIN` and
`XDG_DATA_HOME` to the original install roots, then run:

```sh
sh ./trusted-installer.sh --enroll-installed v1.2.3
```

The installer verifies the signed manifest against its approved tag and
commit map, verifies the original tarball, and compares the expected
installed files against both v1 receipts and the files on disk. This
includes the rewritten launcher. Before running either archive client,
it checks that the signed build and the helper embedded in `rex-gui`
match the reviewed build and the installer's exact trust inputs. When the
evidence matches, the installer converts the install without changing
release. It puts the reviewed recovery script that the old GUI already
trusts in the store. Reopen both clients from the same paths and use
**Check for updates** in **About Rex Ox** (labeled **About Rex** on older
builds). A verified update can bring a newer helper. It leaves the installed
recovery script in place and can roll back to the migrated release without
lowering the replay floor.

You cannot enroll a v1 install from the About window. This command cannot
adopt a hand copy, an ordinary generation store, a partial install, or
changed files, even if the receipts match those changes. If the original
release or its helper cannot be proved, leave the files in place and
install into empty bin and data roots.

If conversion stops, run `--recover` with the original trusted installer
and roots. The historical recovery script handles later updates, but it
cannot finish a v1 conversion. If no valid preparation exists, the
installer does not adopt the files. This is a test-only rehearsal.

### Rehearse signed release verification

`sh scripts/test-signed-install.sh` renders and exercises a standalone
candidate installer in private scratch. It uses Python 3.11+, OpenSSH
`ssh-keygen` with SSH signature support, disposable Ed25519 keys, and a
local stand-in for `curl`. The rehearsal does not approve a release or
replace the [tagged release installer](#installing-a-binary-release).

The candidate embeds the helpers and signer list from its trusted build
inputs. For the rehearsal, give `scripts/make-release-installer.py` a
trusted OpenSSH allowed-signers file and the path for a new shell script.
Run the generated script as a file, rather than piping it into a shell.
Use entries for the `rex-ox-release` principal restricted to the
`rex-ox-release-v1` namespace. Sign the exact manifest bytes with
`ssh-keygen -Y sign -n rex-ox-release-v1` and provide the signature as
`rex-ox-X.Y.Z-linux-ARCH.manifest-v1.json.sig`. The test covers an allowlist
with both fixture keys during rotation and another with the retired key
removed. Each installer carries the signer list embedded when it was built.
Run the generated installer with `--status` to check its selected bin and
data roots without contacting GitHub. A fresh install checks ownership of
both roots before downloading and records its version and archive digest
after all files are in place. See [Check install ownership](building.md#check-install-ownership)
for how to inspect existing files and choose a fresh destination.

The candidate resolves the latest release to one exact numeric tag when
you omit the tag. It checks the signature and manifest for the requested
tag and local architecture before downloading the tarball. It checks the
signed glibc floor against the local version, then verifies the download's
digest and stages it with the shared payload checker. Missing signed
metadata, including on old unsigned tags and releases without a package for
the local architecture, stops the install. Signature verification
authenticates the requested release and cannot establish whether a newer
release exists.

The test installer also supports `--update [vX.Y.Z]`. The tagged release
installer does not offer updates. The test installer checks both
clients' `--version` output against the signed manifest before switching.
It asks you to open both before confirming and never restarts them. See
[the rehearsal commands](building.md#rehearse-a-signed-tarball-update).

The installer stages releases under the bin root in its private
`.rex-ox-releases-v1` directory. The bin and data roots may be on different
filesystems. Stable launcher and file links share one selection on the bin
filesystem. A switch publishes the selected release, its version and digest,
and the offline rollback selection together. Cancelling a prepared switch
also remembers its version and digest, without selecting it. Older and
same-version substitute releases are refused; an identical replay does not
switch the install, even after cancellation or rollback. Use a newer tag to
update again.

An interrupted conversion from matching v1 receipts keeps the old clients
runnable. The installer copies and checks only the files those receipts own;
it does not adopt hand-copied files or missing documentation from v1. This
rehearsal retains staged releases and does not prune the private directory.
The local filesystems must allow following symlinks and support atomic rename
and directory `fsync`. Keep the roots in place. A read-only or full filesystem
can refuse a rename; use `--previous-bin` to run the earlier clients without
writing to it. Offline commands do not need writable temporary storage.
The receipts detect changes to managed files; they are not a security boundary
against another program already running as the same user.

`python3 -I -B scripts/test-release-generations.py` exercises the candidate
with disposable keys and a stub for `curl`. Set `REX_TEST_DATA_MOUNT` to
an empty private directory on another filesystem to cover split mounts.
Use a disposable tmpfs of at most 32 MiB to also check rollback with no
free blocks.
For the session check, `tools/lab/check-release-update.sh` takes a dedicated
lab server, the generated installer, an offline `curl` fixture, two working
tags, a tag with clients that pass `--version` but fail to open, an evidence
folder, and `x11` or `wayland`. It verifies that the server, named session,
and shell remain the same after updating and rolling back. Use a private
`TMPDIR` and a lab fixture, never the installed Rex server.

To verify an already downloaded RPM offline, supply a signer list you
obtained independently of the release assets. The verifier checks the
signature, selected package record, and exact local filename and digest.

```sh
python3 -I -B scripts/release_verify.py X.Y.Z x86_64 rpm MANIFEST SIGNATURE RPM \
    --allowed-signers TRUSTED_SIGNERS
```

Use `tar` in place of `rpm` to check a tarball's digest before staging it.

### Recover a missing package handoff

If either package job fails or its artifact expires, there is no complete
candidate. Rerun all jobs or dispatch again on the same protected tag and
SHA. Do not combine files from different attempts. If tag CI has a new run
or attempt, wait for both jobs to pass and dispatch a new candidate; a
rerun cannot pick up the new CI attempt. If the fix changes the commit,
use a new tag. For a release candidate, bump the version too.

### Build and runtime

To rehearse runtime checks from a branch, dispatch **Linux package
preview** and set **Package check to run on this branch** to `native-arm`,
`fedora-runtime`, `debian-runtime`, or `nixos-desktop`. These choices build
from the selected checkout without restoring an Actions build or package
cache. Read the job summary and logs for the build identity, digests,
measured glibc floor, and results of the runtime and cleanup checks.

- `native-arm` uses a GitHub-hosted Ubuntu 24.04 ARM runner. It requires a
  glibc floor at or below 2.39 and runs both clients natively in a pinned
  Ubuntu 24.04 ARM container without network access. Two separate containers
  check Rex Server 1.0.1: one with no client cap at r30 and one capped at
  r20. The r20 check does not test a historical snapshot.
- `fedora-runtime` uses a GitHub-hosted Ubuntu 24.04 x86-64 runner. It
  wraps that build's tarball in an RPM and runs the installed-client and
  removal checks in a clean, pinned Fedora 44 guest. See
  [the Fedora RPM rehearsal](lab.md#rehearse-the-fedora-rpm). The default
  `preview` choice checks RPM installation and metadata only.
- `debian-runtime` uses a GitHub-hosted Ubuntu 24.04 amd64 runner. It
  wraps the tarball built in that run and attempt, then uses it for fresh
  install and upgrade checks on Ubuntu 24.04 and Debian 13. The older
  package currently comes from source tag `v1.0.0`. After a pass, the job
  retains the qualification record and text evidence in
  `debian-rehearsal-evidence-attempt-<N>`. After a failure, look for
  `debian-rehearsal-failure-attempt-<N>` and read the job log. The artifacts
  expire after five days. See
  [the Debian candidate rehearsal](../packaging/debian/README.md#rehearse-a-debian-package-candidate).
- `nixos-desktop` uses KVM on a GitHub-hosted Ubuntu 24.04 x86-64 runner.
  It tests the local Nix recipe in a NixOS guest with Xfce on X11. See
  [Rehearse on a NixOS desktop](../packaging/nix/README.md#rehearse-on-a-nixos-desktop).

Treat a failed or incomplete check as blocked. These checks use X11 with
software Vulkan. They do not qualify Wayland, hardware rendering, a
later tagged build, or redistribution. Rerun the required checks on the
exact tag with its final app metadata before offering binaries.

### Hosted release candidate builds

Release candidate jobs test each tarball against Rex Server 1.0.1 at r30
in a clean native Ubuntu 24.04 container. AArch64 also runs at client-capped
r20. The packager checks both ELF machines and interpreters, rejects build
library paths and measures the glibc floor. The tarballs contain no shared
libraries.

The x86-64 job wraps its exact tarball without rebuilding either client.
It installs, tests, and removes the RPM in a clean Fedora 44 container. It
also requires a fresh install and an upgrade of the Debian package in clean
Ubuntu 24.04 and Debian 13 containers. The job builds the upgrade baseline
from the source-only `v1.0.0` tag. The baseline stays out of the handoff,
which includes the qualified `.deb` and its checksum. There is no AArch64
RPM or Debian package.

If public binary packages are released, the tarballs are the per-user
option. The tarball and RPM ship eight hicolor PNGs (16 through 512 px)
as the launcher icon. The tagged installer accepts the current
layout, which does not use the historical SVG icon.

The tarball and RPM include `share/doc/rex-ox/THIRD-PARTY-NOTICES.txt`
(under `/usr` for the RPM). An RPM install that excludes docs still keeps
both legal files. The tagged release installer exposes the notices under
`$XDG_DATA_HOME/doc/rex-ox/`. The build generates the file from the
locked target dependency graph and the reviewed inputs in
`packaging/linux/notices/`. Install the pinned toolchain's `rust-docs`
component to build a package locally.

On the producing checkout with the pinned Rust toolchain, run
`python3 -I -B scripts/check-linux-package-notices.py X86_TARBALL ARM_TARBALL --rpm X86_RPM`.
The check generates each target's notices twice and compares both legal files
with the package bytes. It also checks the RPM's licence metadata. Run
`python3 -I -B scripts/test-linux-notices.py` for the missing and changed
input checks. Run the installer test and the RPM smoke test to check that
installation preserves both files, including with RPM `--excludedocs`.

**Redistribution hold.** Do not use package checks or the RPM `License:` tag
as redistribution clearance. The package notices audit records the
[retained artwork and mark use](package-notices.md#retained-artwork-and-mark-use)
for the launcher, program marks and Kit fallback drawings, including gaps in
the available grants, plus the Rex display-name decision. Check the exact
candidate against the current notice review. Keep binary publication on hold
until the candidate is cleared for redistribution and requalified. The
`License:` tag records the documented payload terms.

[Installing a binary release](#installing-a-binary-release)
describes verifying and installing a future public RPM. To build one
locally on x86-64 Fedora, install
`rpm-build redhat-rpm-config appstream desktop-file-utils tar gzip` alongside
the usual release build dependencies. `scripts/package-linux.sh` also writes
an RPM under `target/package/rpmbuild/RPMS/x86_64/` when those tools are installed;
pass `--tar-only` to skip it. To package an existing release tarball without
compiling, run `scripts/package-rpm.sh ARCHIVE OUTPUT_DIRECTORY` with the same
Fedora packaging tools. Run the wrapper from the checkout that produced the
archive (the matching release tag for a published archive). The RPM spec lists
the icon files by path, so the SVG and PNG layouts need different specs.

### Arch Linux

The [binary PKGBUILD](../packaging/arch/README.md) repackages the exact
smoke-tested x86-64 release tarball and its `SHA256SUMS`. For a signed
release, [verify the tarball](#installing-a-binary-release) before
repackaging; the checksum checks only the bytes. The Arch package does
not rebuild or strip either client. It is built locally on Arch, not
produced by the release workflow. There is no AArch64 Arch package, Rex
server package, AUR package, or pacman repository. Container qualification
does not qualify Omarchy or Hyprland desktop behavior.

### Nix

The [local x86-64 Nix recipe](../packaging/nix/README.md) verifies the
release tarball with a fixed digest, its manifest and Sigstore bundle, and
the pinned Cosign binary. It also keeps an explicit OpenSSH mode for older
local inputs. It preserves the desktop assets and legal files and patches
the client ELFs for the Nix store. The recipe documents offline checks in a
sandboxed NixOS guest with preloaded inputs. Signed-input qualification on
NixOS and default release pins are pending a published signed release.

### Flatpak

You can build and install a local x86-64 Flatpak from a tested release tarball.
The [manifest](../packaging/flatpak/io.github.zzwong.RexOx.json) uses
Freedesktop Platform and SDK 26.08. It installs the archive's clients, desktop
entry, icons and notices under `/app` and adds the existing AppStream file.
The wrapper uses the installed Platform and SDK; it does not download anything,
recompile or strip the clients, or publish a bundle.

With those x86-64 runtimes already installed, take the expected SHA-256 from
`SHA256SUMS` in the successful package job or from your verified local build
record. Substitute the version and that digest:

```sh
python3 -I -B scripts/package-flatpak.py \
    rex-ox-X.Y.Z-linux-x86_64.tar.gz EXPECTED_SHA256 target/package/flatpak
flatpak install --user --no-deps --bundle \
    target/package/flatpak/io.github.zzwong.RexOx-x86_64.flatpak
flatpak run --user io.github.zzwong.RexOx//local
```

| Permission | What it enables and what stays private |
| --- | --- |
| `xdg-run/rex:ro` | Connects to an existing local Rex server, including after it replaces its socket. Read-only protects the socket directory, not your sessions: the client can still run commands through Rex. Start Rex outside Flatpak. A custom socket needs its own narrow mount and explicit address. |
| `network`, `ssh-auth`, `.ssh` persistence | Connects to remote hosts and makes loopback forwards available to your browser. The default SSH agent can sign for the app; its private keys are not mounted. Keep aliases and trusted host keys in the app's private `.ssh`. Host aliases, host-only `ProxyCommand` helpers and custom agent sockets are not imported. |
| `xdg-download` | Gives the app read/write access to your configured Downloads directory, including relocated directories. On approval, a remote file is saved with mode `0600` without replacing an existing file, then passed to your desktop viewer. |
| Wayland, fallback X11 and DRI | Opens a window on Wayland or X11. The package does not share IPC or need an unfiltered session bus. Links, files and notifications go through the desktop portal. Native app settings and unrelated files stay private. |

The Flatpak qualification used the exact x86-64 tarball built locally by `scripts/package-linux.sh --tar-only`,
`0.1.11 (f4e4ca1)`, on Flatpak 1.18.4. On X11 and headless GNOME Wayland,
client attachment recovered after socket replacement. At r25, declining a
remote file left Downloads and the viewer untouched; approval sent a file
descriptor through the portal. The viewer on each display read the same 52
bytes as the source. The host handler also reached a lab service through both
manual and automatic loopback forwards. An older client without support for
server open requests cannot pass these checks.

Desktop notifications were checked separately, with a development build of
the candidate packaged with the manifest's permissions rather than the release
tarball. In a disposable Flatpak installation on headless GNOME 50.6 Wayland,
with Flatpak 1.18.4, Freedesktop Platform 26.08 and xdg-desktop-portal 1.22.1,
the notification daemon was not reachable from the sandbox. A background
terminal alert appeared as a desktop banner through the notification portal,
and clicking the banner selected the reporting pane in the running Rex window.
GNOME left the window in the background; switch back to Rex to see the
selected pane if your desktop does the same. The test used version 1 of the
notification portal. On that version, the desktop controls any sound it plays
for the banner.

There is no bundled Rex server, host shell, home grant, Flatpak release asset
or Flathub package. AArch64 was not qualified. Inside Flatpak, Rex always uses
the notification portal. Repeat the sandbox, host-handler, notification banner
and notification click checks on the exact candidate before proposing a
Flatpak release asset.

### Rehearse the AArch64 tarball on native ARM

On native Ubuntu 24.04 ARM, install the checkout's pinned Rust, `rust-docs`
and Zig. Make Docker available, and use a clean checkout with
`CARGO_BUILD_TARGET` unset. The short Git revision below must match both
clients' `--version` output. Run these commands in a fresh shell:

```bash
set -euo pipefail
scratch=$(mktemp -d /var/tmp/rex-pkg.XXXXXX)
trap 'rm -rf -- "$scratch"' EXIT
scripts/native-release-cache.sh packages
scripts/build-cache.sh run --ensure -- scripts/package-linux.sh --tar-only --timings
version=$(scripts/package-linux.sh --version)
commit=$(git rev-parse --short=7 HEAD)
target=aarch64-unknown-linux-gnu
archive="$PWD/target/package/rex-ox-$version-linux-aarch64.tar.gz"
scripts/fetch-linux-smoke-fixture.sh arm64 "$scratch/rex"
scripts/test-linux-package-runtime.sh --native --prepare "$target"
env -u REX_OX_API_REVISION SMOKE_API_REVISION=30 scripts/test-linux-package-runtime.sh \
    --native --rex "$scratch/rex" "$archive" "$version" "$commit" "$target"
SMOKE_API_REVISION=20 REX_OX_API_REVISION=20 scripts/test-linux-package-runtime.sh \
    --native --rex "$scratch/rex" "$archive" "$version" "$commit" "$target"
```

Check that the build reports a glibc floor at or below 2.39. Keep the full
checkout SHA and the archive SHA-256 with the logs from both smoke runs.
A missing glibc floor or a failed check blocks the rehearsal.

### Reproduce the AArch64 cross-build check

On x86-64 Linux with Docker (or rootless Podman using
`CONTAINER_ENGINE=podman`), install the pinned Zig distribution and add
`aarch64-unknown-linux-gnu` to the Rust toolchain specified by the checkout.
The GNU cross toolchain is installed in the container, not on the host.
From a clean checkout:

```sh
ZIG=/path/to/zig scripts/build-linux-aarch64.sh scripts/build-cache.sh run --ensure -- \
    scripts/package-linux.sh --tar-only --timings
version=$(scripts/package-linux.sh --version)
commit=$(git rev-parse --short=7 HEAD)
archive="target/package/rex-ox-$version-linux-aarch64.tar.gz"
target=aarch64-unknown-linux-gnu
scripts/test-linux-package-runtime.sh "$archive" "$version" "$commit" "$target"
```

Repeat with the approved stable 1.0.1 fixture at the default r30 and pinned
r28 and r29, snapshot.2742 at r27, and snapshot.2683 at r25 and r20. Do not
use an installed Rex server.

```sh
fixture=/absolute/path/to/1.0.1/rex
SMOKE_API_REVISION=30 scripts/test-linux-package-runtime.sh \
    --rex "$fixture" "$archive" "$version" "$commit" "$target"
for pin in 28 29; do
    SMOKE_API_REVISION=$pin REX_OX_API_REVISION=$pin scripts/test-linux-package-runtime.sh \
        --rex "$fixture" "$archive" "$version" "$commit" "$target"
done
fixture=/absolute/path/to/snapshot.2742/rex
SMOKE_API_REVISION=27 scripts/test-linux-package-runtime.sh \
    --rex "$fixture" "$archive" "$version" "$commit" "$target"
fixture=/absolute/path/to/snapshot.2683/rex
SMOKE_API_REVISION=25 scripts/test-linux-package-runtime.sh \
    --rex "$fixture" "$archive" "$version" "$commit" "$target"
SMOKE_API_REVISION=20 scripts/test-linux-package-runtime.sh \
    --rex "$fixture" "$archive" "$version" "$commit" "$target"
```

### Choosing the version

Versions follow [Semantic Versioning](https://semver.org) starting at `1.0.0`:

- Bump the major version (`2.0.0`) when a release makes an incompatible
  change to saved settings, state files, CLI behavior, or the install
  layout, or drops support for an existing Rex API revision range (for
  example, raising the minimum revision so previously supported servers
  have no shared revision).
- Bump the minor version (`1.1.0`) when a release adds a feature, changes
  how something works in a backward-compatible way, adds a setting, adds
  support for newer Rex API revisions without dropping supported servers,
  or extends what packages install.
- Bump the patch version (`1.0.1`) when a release only fixes bugs, with
  nothing new to learn.

`CHANGELOG.md` keeps an `Unreleased` section at the top. A pull request
with a user-visible change adds its line there; the version bump renames
that section to the new version and date and adds a fresh empty
`## [Unreleased]` section above it. If `Unreleased` lists anything under
Added or Changed, the release is at least a minor one.
