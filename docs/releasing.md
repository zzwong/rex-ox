# Releasing

This page is for maintainers. You do not need it to build either client or
run the [contributor checks](building.md#local-checks).

## Source releases

Publish a source release from a tagged commit, not from a copy of a working
directory. Make the source archive with `git archive` on that commit, so it
holds only tracked files and records the build revision. Release signing does
not apply to source releases.

Check the release from an empty directory with no GitHub credentials or local
project state, on clean Ubuntu and Fedora machines:

1. Clone the HTTPS URL in the README, check out the tag, run the locked build,
   and run both clients with `--version`.
2. Repeat from the tag's source archive. Both checks must print the tagged
   commit's short hash.
3. In a browser that is not signed in to GitHub, follow **Project changelog**
   from About Rex and from Settings, and check that the page opens.

Before distributing any binaries, qualify the exact build and its packages,
and check the [package notices](package-notices.md) for that payload.

## Binary packaging workflow reference

The Cargo workspace version is shared by `rex-gui`, `rex-tui` and `rex-core`.
Use a numeric `X.Y.Z` version in `Cargo.toml` and the exact tag `vX.Y.Z`.
For example, version `0.1.0` uses the tag `v0.1.0`. Pick the number as
[Choosing the version](#choosing-the-version) says.

1. Update the workspace version and `Cargo.lock` on `main` if needed, and
   rename `CHANGELOG.md`'s `Unreleased` section to the version and date. Run
   **Linux release** manually on the exact commit to tag. Select `main` for
   the rehearsal. It runs standard CI and two independent package jobs for
   Linux x86-64 and AArch64. Both build fresh packages and smoke-test their
   tarball on Ubuntu 24.04; x86-64 also tests an RPM install on Fedora 44.
   Each job saves only its tested files and records checksums, measured
   glibc floor, full checkout SHA, runner and timings. A job saves
   libghostty-vt only if neither cache had an exact hit: package or
   libghostty-vt.
   No release is created. Confirm CI and x86-64 succeed, check the
   AArch64 result, and record the run and its commit before tagging.
2. On that commit, run the smoke test against a Rex server of the release
   preview, and read every line it prints. Point `ZIG` at the version pinned
   in `mise.toml`:

   ```sh
   ZIG=/path/to/zig scripts/build-cache.sh run --kache -- \
       cargo build -p rex-gui
   tools/lab/lab.py release-smoke smoke --bin target/debug/rex-gui \
       --rex /absolute/path/to/preview.25/rex
   ```

   It starts its own server, Xvfb and rex-gui, clicks and types through the
   toolbar, the sidebar, a pane's header, the palette, the main keys and the
   Settings and About windows, and judges each step by session, client and
   window state and app-reported controls. A failed step saves a screenshot
   and prints its path. See `docs/lab.md#smoke-test`. The test does not
   download a server; see [obtaining a fixture](lab.md#obtain-a-server-fixture-optional).

3. Tag that verified commit on `main` as `vX.Y.Z` and push the tag. The workflow
   rejects a mismatched version or any commit not in `origin/main`'s history.
   While CI runs, each package job looks for the rehearsal of the **full
   commit SHA**, package version and its own target. They verify the SHA-256
   digests in the rehearsal keys and reuse the exact files without rebuilding or
   repacking. A missing or evicted candidate or a temporary lookup failure
   takes the normal build path for that target only; a partial restore or
   an inconsistent candidate fails the job. Both paths rerun the runtime
   tests on the files that will ship.
4. Only a tag push with successful CI (`tests-passed` and `dependencies-passed`)
   and a verified x86-64 handoff can create a draft. The x86-64 tarball, RPM
   and both checksum files are required. AArch64 is optional: the draft
   includes its tarball and checksum
   only if its package job and handoff verification pass. Otherwise the notes
   say why AArch64 is missing. An AArch64 job failure can leave the overall
   run red even though the x86-64 draft was created.

   On a tag push, each package job hands off its exact file set through a
   cache entry for its run, attempt, SHA and target. The draft verifies the
   restored files against the successful job's outputs before uploading. On
   a partial rerun it can use an earlier attempt's handoff, but only the
   exact key reported by that job in the same run. This keeps release write
   access out of the build jobs and avoids the Actions artifact store. The draft links the run that
   **built** each included target, even when the tag reused it. Review those
   runs, the glibc requirements, the assets and their checksums, and the notes
   before publishing.
5. Check the published release the way a machine installs it. The installer
   selects the archive and checksum manifest for the host architecture:

   ```sh
   d=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-release-check.XXXXXXXX") &&
       REX_OX_BIN="$d/bin" XDG_DATA_HOME="$d/data" scripts/install-release.sh vX.Y.Z
   ```

### Candidate privacy checklist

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
  credentials, and a clean scan does not cover history or forge attachments.

### Rehearsal cache scope

Only a manual run on `refs/heads/main` writes a release candidate. A tag can
read caches from its own ref and the default branch (`main`), not from other
branches, other tags or a PR's merge ref. The workflow looks up the key on
`main` explicitly and restores the newest exact candidate, with no fallback
key for each target. The v2 key supplies the expected SHA-256 of the tarball
(and the x86-64 RPM), measured glibc requirement and producing run/attempt
independently of the cached files. Tar-only v1 candidates are not reused. A
manual branch preview or same-repository PR preview uses a separate
namespace and its own ref. Dispatch twice on the same non-`main` commit, or
rerun the PR's **Linux release** workflow on the same merge SHA, to exercise
saves and exact restores without tagging. Draft and fork PRs skip the
preview, and eligible PRs run the AArch64 job only when `cross-scope` finds
a matching changed path. The cache ref is the trust boundary; checksum
files alone would not establish who supplied the bytes.

The native x86-64 job also has a separate release dependency cache. A push
to `main` that changes build inputs checks for an exact entry and builds only
on a miss. A weekly check catches evictions and changed guest packages.
Automatic seeds and the native job in a `main` rehearsal wait for one
another before checking the cache, without cancelling the rehearsal. An
automatic check does not download an existing entry. Only `main` writes the
entry, after removing workspace outputs. Branch and PR previews only
restore it; on a miss they discard both the private Cargo home and the
compiler outputs before building. They always
build and smoke-test their own binaries unless the separate exact-package
lookup found an already tested package for that checkout. Compiler entries
are keyed by the Cargo manifests, lock file, vendor trees, build settings,
toolchains and installed native packages, not by the source commit.

### Rehearse a release manifest offline

Use the offline manifest producer after restoring a tag run's verified
handoff. A branch rehearsal alone does not produce that handoff. The
producer does not change what the release workflow uploads or what the
installer checks. It does not sign anything or prove publisher identity.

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
current payload contract. Historical archives with an SVG icon or missing
notices still use the existing checksum installer.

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
package. This does not add a `.deb` to the release or change the release
handoff.

### Rehearse signed release verification

`sh scripts/test-signed-install.sh` renders and exercises a standalone
candidate installer in private scratch. It uses Python 3.11+, OpenSSH
`ssh-keygen` with SSH signature support, disposable Ed25519 keys, and a
local stand-in for `curl`. The shipped `scripts/install-release.sh` remains
the checksum installer. Activating signed releases requires an approved
signer policy and a signed release transition.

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

The candidate also supports the explicit `--update [vX.Y.Z]` command. The
shipped checksum installer does not expose it. Do not enable it for users
before the signed release transition. `--update` checks both staged clients'
`--version` output against the signed manifest before switching, and asks you
to open both before confirming an update. It never stops or restarts either
client. See [the rehearsal commands](building.md#rehearse-a-signed-tarball-update).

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

### Recover a missing AArch64 package

Check the tag run and draft notes first. If a package job failed, fix the
runner or build issue and rerun the failed jobs on the same tag run. If a
successful job's handoff is missing or invalid, rerun **all** jobs so the
packages are smoke-tested again and fresh handoffs are saved. This also
recovers a missing required x86-64 handoff. A rerun never changes an existing
release; it reports verified AArch64 provenance and checksum in the run summary
if available. If the fix changes the checkout, qualify the fix for a new
release instead of moving the tag or borrowing files from a different commit.

Prefer the exact smoke-tested `rex-ox-X.Y.Z-linux-aarch64.tar.gz` and
`SHA256SUMS-aarch64` from a successful tag package job or a trusted `main`
rehearsal for the same full SHA and version. If you have the files, compare
`sha256sum -- rex-ox-X.Y.Z-linux-aarch64.tar.gz` to the checksum recorded
independently in that successful job. With both files in the same directory,
require the manifest to match that single line exactly:
`sha256sum -- rex-ox-X.Y.Z-linux-aarch64.tar.gz | cmp - SHA256SUMS-aarch64`.
Attach both files to the **unpublished** draft and update its AArch64 note
with the measured glibc requirement and producer link. Leave the x86-64
files and `SHA256SUMS` untouched.

If the exact files aren't available outside the Actions cache, don't substitute
an unverified local or PR build. You can manually discard the unpublished draft
without deleting the tag, then rerun **all** jobs for the existing tag to let the
workflow verify and upload the packages to a new draft. Review the new draft
before publishing. If AArch64 still cannot be qualified, leave the omission noted
and publish x86-64 only, or hold the release.

### Build and runtime

The release builds use Ubuntu 24.04. The x86-64 job builds natively and
wraps its exact tarball in an
RPM with Fedora 44 `rpmbuild`. The RPM adds AppStream metadata but does not
rebuild or strip the clients. A fresh Fedora 44 container installs it with
weak dependencies disabled and verifies the executables against the tarball,
their versions, runtime dependencies, desktop entry and AppStream metadata.
There is no AArch64 RPM.

The AArch64 job cross-compiles to `aarch64-unknown-linux-gnu` inside a
digest-pinned Ubuntu 24.04 amd64 image. It uses Noble's GNU GCC/G++ 13 and
binutils, Ubuntu ARM development libraries, and the Rust and Zig versions
pinned in the checkout. Noble packages follow the archive updates; the
build logs their resolved versions and ARM `.pc` paths. The cross Rust
cache hashes the resolved SDK inventory and builder definition. Its
fallback can reuse dependencies across Cargo graph changes, but not
across different SDKs or toolchains. The build checks each libghostty-vt
archive member and both ELF machines and interpreters. It lists dynamic
dependencies and checks library paths before packing, then measures the
glibc symbol floor after packing.
The release tarballs contain no shared libraries.

The runtime test uses a digest-pinned Ubuntu 24.04 amd64 image. It checks
both clients' version and commit, runs `rex-tui probe`, and confirms that
`rex-gui` attaches to a disposable server, maps an X11 window and renders a
terminal marker sent after attachment. AArch64 clients run under explicit
`qemu-aarch64` invocation against Ubuntu ARM runtime libraries. Xvfb and the
pinned, checksum-verified amd64 server run natively in the same container;
the smoke script checks each client's negotiated API revision in its own
relay log. CI checks r24 on both targets and repeats AArch64 at r20.
The summary records the assigned runner and the QEMU version for ARM
smoke. It lists job labels only if the GitHub job lookup succeeds. No binfmt
registration or privileged emulation is needed. The gated draft job runs on
hosted Ubuntu and verifies and uploads only eligible handoff files.

If public binary packages are released, the tarballs are the per-user option. `SHA256SUMS` names only the x86-64
archive. The AArch64 archive uses `SHA256SUMS-aarch64`. The tarball and
RPM ship eight hicolor PNGs (16 through 512 px) as the launcher icon; older
releases shipped an SVG. Use the current `scripts/install-release.sh`: an
older installer can replace the binaries and then fail on the missing SVG. The current installer accepts both layouts. When switching layouts,
it removes obsolete regular, non-symlink icons only if their checksums match
what releases shipped.

The tarball and RPM include `share/doc/rex-ox/THIRD-PARTY-NOTICES.txt` (under
`/usr` for the RPM). An RPM install that excludes docs still keeps both legal
files. `install-release.sh` copies the notices to `$XDG_DATA_HOME/doc/rex-ox/`
when present. The build generates the file from the locked target dependency
graph and the reviewed inputs in `packaging/linux/notices/`. Install the pinned
toolchain's `rust-docs` component to build a package locally.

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

The [build guide](building.md#install-from-a-future-public-binary-release)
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
smoke-tested x86-64 release tarball and its `SHA256SUMS`. The release notes
link the build run for each tarball; the Arch package does not rebuild or
strip either client. It is built locally on Arch, not produced by the release
workflow. There is no AArch64 Arch package, Rex server package, or AUR or
pacman repository. Container qualification does not qualify Omarchy or
Hyprland desktop behavior.

### Nix

The [local x86-64 Nix recipe](../packaging/nix/README.md) uses the release
tarball with a fixed digest, signed manifest, and separately trusted signer
list. It preserves the desktop assets and legal files and patches the client
ELFs for the Nix store. The recipe documents offline sandbox checks for
a guest with preloaded inputs. Desktop qualification and default release
pins are pending.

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
| Wayland, fallback X11 and DRI | Opens a window on Wayland or X11. The package does not share IPC or need an unfiltered session bus. Links and files go through the desktop portal. Native app settings and unrelated files stay private. |

The Flatpak qualification used the exact x86-64 tarball built locally by `scripts/package-linux.sh --tar-only`,
`0.1.11 (f4e4ca1)`, on Flatpak 1.18.4. On X11 and headless GNOME Wayland,
client attachment recovered after socket replacement. At r25, declining a
remote file left Downloads and the viewer untouched; approval sent a file
descriptor through the portal. The viewer on each display read the same 52
bytes as the source. The host handler also reached a lab service through both
manual and automatic loopback forwards. An older client without support for
server open requests cannot pass these checks.

There is no bundled Rex server, host shell, home grant, Flatpak release asset
or Flathub package. AArch64 and direct desktop notifications were not qualified.
Repeat the sandbox and host-handler checks on the exact candidate before
adding a bundle to a draft release.

### Reproduce the AArch64 qualification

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

Versions follow [Semantic Versioning](https://semver.org) as it applies
before 1.0:

- Bump the minor version (`0.2.0`) when a release adds a feature, changes
  how something works, adds or changes a setting or a saved file, changes
  the Rex API revisions the clients offer, or changes what the packages
  install.
- Bump the patch version (`0.2.1`) when a release only fixes bugs, with
  nothing new to learn.
- 1.0 marks the first release whose settings, saved files and install
  layout later releases promise to keep reading.

`CHANGELOG.md` keeps an `Unreleased` section at the top. A pull request
with a user-visible change adds its line there; the version bump renames
the section to the new version and date. If `Unreleased` lists anything
under Added or Changed, the release is a minor one.
