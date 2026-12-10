# Installing and building

If a release lists packages for your system, see
[Binary releases](#binary-releases). To build from source, start with the
checkout in the [README](../README.md#build-from-source). Building the
clients and checking their versions needs no Rex server, GitHub account,
build cache, or lab. Using either client needs a Rex server, which you
obtain separately.

## Building

Install the system packages for your distribution. These lists are for
Ubuntu 24.04 and Fedora 44; package names may differ elsewhere. Omit `sudo`
if you are already in a root shell, such as in a container.

**Ubuntu 24.04**

```sh
sudo apt-get update
sudo apt-get install build-essential clang cmake pkg-config git curl ca-certificates xz-utils python3 \
    libfontconfig-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libx11-dev libx11-xcb-dev libxcursor-dev libxi-dev libxcb1-dev \
    libssl-dev libzstd-dev libvulkan-dev libegl1 mesa-vulkan-drivers
```

**Fedora 44**

```sh
sudo dnf install gcc gcc-c++ make clang cmake pkgconf-pkg-config git curl ca-certificates tar xz python3 \
    fontconfig-devel wayland-devel libxkbcommon-devel libxkbcommon-x11-devel \
    libX11-devel libXcursor-devel libXi-devel libxcb-devel \
    openssl-devel libzstd-devel vulkan-loader-devel libglvnd-egl mesa-vulkan-drivers
```

The GUI build uses Python 3.11 or newer to package the local install checker.
Install [rustup](https://rustup.rs/) and put its `cargo` on your `PATH`.
In the checkout, `rustup toolchain install --component clippy --component rustfmt`
installs the Rust version pinned in [`rust-toolchain.toml`](../rust-toolchain.toml).

Download the Zig version pinned in [`mise.toml`](../mise.toml) from
[ziglang.org](https://ziglang.org/download/) for your machine. Extract the
`.tar.xz` with `tar -xJf path/to/zig.tar.xz` (requires `tar` and `xz`), and set
`ZIG` to the `zig` executable inside. Without `ZIG`, the build uses `zig` from
your `PATH` if it is the pinned minor version, then asks `mise`. If you use
`mise`, `mise install zig` in the checkout installs the pin and `mise which zig`
prints its path.

From a checkout of `main` or an exact release tag:

```sh
export ZIG=/absolute/path/to/zig
cargo build --locked -p rex-gui -p rex-tui
./target/debug/rex-gui --version
./target/debug/rex-tui --version
```

Both commands print the client name, Cargo package version, and source
commit. Check that both the version and commit match the tag or checkout
you built. The first build needs network access for Cargo's locked registry
and Git dependencies.
On Linux, `ghostty-vt-sys` builds `libghostty-vt` with Zig. For the pinned
release, it downloads the source and Zig dependency tarballs from
`release.files.ghostty.org` and checks both SHA-256s against the crate's
`GHOSTTY.lock`. Zig uses the extracted dependencies without fetching packages.
The vendored GPUI patches are already applied; [`patches/`](../patches/) is a
record, not a build step.

### Build from an archive

From a checkout, use `git archive` to export a commit into an empty
directory. This includes tracked files only: it leaves out `.git`, local
editor or tool files, `target/`, and any other untracked files. Don't copy
your working directory.

To export your current checkout (`HEAD`):

```sh
mkdir rex-ox-source
git archive HEAD | tar -x -C rex-ox-source
cd rex-ox-source
```

To export a release tag such as `v1.0.0` into a fresh directory instead:

```sh
mkdir rex-ox-1.0.0
git archive v1.0.0 | tar -x -C rex-ox-1.0.0
cd rex-ox-1.0.0
```

Run the same build and version checks there. `git archive` embeds the commit
in `build/archive-revision`. The clients print its first seven characters
when there is no `.git`. An archive without the substituted revision reports
`unknown`. This records the source, not later edits to the extracted files,
and does not promise a bit-for-bit reproducible build.

## Install from source

From a checkout, with `ZIG` set as for the build:

```sh
scripts/install-local.sh
```

The script builds both clients, installs them in Cargo's bin directory
(`~/.cargo/bin` by default), and adds the app to your launcher. The launcher
shows **Rex Ox** on `main` and **Rex** when you build `v1.0.0`. The script
needs Python 3.11 or newer. Set `CARGO_INSTALL_ROOT` (or `CARGO_HOME`) to
choose a different Cargo root, and `XDG_DATA_HOME` to choose where the
launcher and icons go. Run `scripts/install-local.sh --status` for a
read-only check of install ownership, `PATH` shadowing, and package-manager
conflicts; see [Check install ownership](#check-install-ownership) for
receipt and backup details.

## Binary releases

If a [release](https://github.com/zzwong/rex-ox/releases) lists a package
for your system, follow
[Installing a binary release](releasing.md#installing-a-binary-release)
for the tagged installer, verification prerequisites, and commands. See
[Check install ownership](#check-install-ownership) before replacing an
existing copy. `v1.0.0` is source only.

## Local checks

Run this from the checkout after setting up the build tools and `ZIG`. You
also need Bash, `cargo-nextest` (CI uses 0.9.152), Python 3.11 or later,
`flock` (from `util-linux`), `jq`, `dbus-daemon`, and the OpenSSH client tools.
Install `dpkg` and `dpkg-deb` to run the optional Debian qualification
script test. Install `uv` to run `scripts/check.sh python-types`, which
type-checks the installer's Python modules with a pinned `ty`; without `uv`
the check is skipped, and CI always runs it. These checks do not need a Rex
server, a desktop session, or CI credentials. The script defaults `TMPDIR`
to `/var/tmp`. If you set it yourself, use a short, writable directory
outside `/tmp` with no symlinks in its path.

```sh
scripts/check.sh
```

The script runs the CI build checks, including formatting, the lab and
release script tests, clippy, the atlas test, and the workspace tests. It
uses Cargo's incremental builds. Clippy runs beside the tests in
`target/clippy/` (about 2 GiB); with `CARGO_TARGET_DIR` set, it uses a
`clippy/` subdirectory there instead. The script tests run beside both.
With eight or more CPUs (as `nproc` reports), the installer tests, the
generation and updater tests, and the enrollment tests each run as their own
job, apart from the other release script tests. Their logs appear as
`release-script-test:install`, `release-generations:generations` and
`release-generations:enrollment`, and the rest appear as
`release-script-test:core`. When `REX_TEST_DATA_MOUNT` is set, the
generation and enrollment tests run one after the other in
`release-generations`, because both fill that mount.
Use `CARGO_BUILD_JOBS` to limit jobs per build on a shared or low-memory
machine. To use the optional caches for one run:

```sh
scripts/build-cache.sh run --ensure --kache -- scripts/check.sh
```

Use `scripts/check.sh --scope tui` for the `rex-core` and `rex-tui` checks,
or `--scope lab` for the lab unit tests without Cargo. Run the default
command to check a mixed change. For isolated GUI and TUI checks against a
disposable Rex server, use the [lab kit](lab.md) (see
[Fonts](lab.md#fonts) for font setup and `REX_LAB_FONT_DIR`).

## Hosted checks

On GitHub-hosted Ubuntu 24.04, two required jobs run the steps of
`scripts/check.sh` on separate runners. The `checks` job runs the Rust
checks: the vendored crate check, the scope input test, formatting, clippy,
the atlas test and the workspace tests. The `dependencies` job runs the lab
unit tests and the release script suites, including the offline release
proof tests with Bubblewrap and the pinned Cosign. It installs its own Rust
toolchain, OpenSSH and C toolchain, and does not restore the Rust build
cache.

A pull request scoped to `crates/tui/` runs the `rex-core` and `rex-tui`
checks. One scoped to `tools/lab/` runs the lab unit tests without Cargo.
Changes under `docs/` and to top-level Markdown files such as
`CHANGELOG.md` can accompany either scope. Pull requests that change only
those documentation paths skip build checks. Changes to a `Cargo.toml` or
`build.rs` anywhere under either scoped directory run the full suite, as do
mixed changes, pushes to `main` and tag pushes. When `main` saves the build
cache, it also builds the `rex-core` and `rex-tui` dependency selection used
by scoped checks.

The scope input test checks Rust includes and Cargo paths against the
workspace's known cross-directory inputs. If a build script or test starts
reading files elsewhere in the checkout, make sure edits to those files
select checks that cover that reader.

The `dependencies` job also runs pinned `cargo deny --locked check
advisories bans licenses sources` for changes to the dependency graph or
policy, on pushes to `main`, and once a week. A change that skips this check
still runs the script suites its scope needs. Both jobs report a result for
fork and same-repository pull requests. If a change does not need a set of
checks, the job summary says why, and the `dependencies` summary lists each
script suite's result and duration. Neither job needs a Rex server or
private credentials.

The [Cargo license policy][cargo-license-policy] explains the allowlist and
exceptions in `deny.toml`. Actions are pinned to commit SHAs. Dependabot
proposes Cargo and action updates weekly, once a release is a week old. The
optional hosted build caches do not supply anything to release builds.
A repository can set `CI_RUNS_ON` to a JSON string for one runner label
or a JSON array for a list. This does not change the release runners.
Tag pushes run CI only. See [Releasing](releasing.md) for the separate
maintainer process.

[cargo-license-policy]: package-notices.md#cargo-license-policy

## Optional build caches

These caches help contributors who switch branches or work across multiple
checkouts. Local reuse is opt-in, and plain `cargo build` does not use it.
Hosted CI restores or builds and links `libghostty-vt` in its own CI cache
namespace (never shared with release builds), and does not use Kache.

### Reusing `libghostty-vt` across worktrees

The Zig build takes about two minutes, and every new checkout or worktree
repeats it because its `target/` is new. `scripts/build-cache.sh` keeps the
built library in `~/.cache/rex-ox/ghostty-vt/` (under `$XDG_CACHE_HOME` when
that is set) and prints the variables that make `ghostty-vt-sys` link it
instead of running Zig. In an interactive shell in a worktree:

```sh
eval "$(scripts/build-cache.sh env)"      # links the stored library, if there is one
cargo build --locked
scripts/build-cache.sh store >/dev/null   # stores the library this build made, if there was none
```

For non-interactive scripts or CI, use `run`, which sets the same variables
for one command and verifies inputs on every invocation:

```sh
scripts/build-cache.sh run -- cargo build --locked
scripts/build-cache.sh run --ensure --kache -- cargo test --locked
```

Without `--ensure`, `run` uses only what is already stored. With `--ensure`,
it builds and stores a missing entry before running the command; a build
failure prevents the command from running. Otherwise the exit status is the
command's. A shell that evaluated `env` keeps its variables, and so keeps
linking the old library after `Cargo.lock` moves to another `ghostty-vt-sys`,
because the checksum it holds still matches the old archive and nothing
notices.

On a miss `env` prints nothing but a note on stderr, the build runs Zig as it
always has, and `store` copies the result into the cache in a fraction of a
second; on a hit `store` does nothing. `ensure` instead builds and stores the
library before the build, which costs about 40 s more on a miss because Zig
then runs alone, but suits builds that happen in another target directory:
`scripts/install-local.sh` uses `run --ensure`, so its two `cargo install`s
link one library. `status` shows the cache key and the stored entries, and
`clear` deletes them. Once the library is stored, a build needs no Zig at all.

An entry's key is a hash of what reaches the Zig build: the `ghostty-vt-sys`
version and checksum in `Cargo.lock`, the Zig version, the target triple
(`CARGO_BUILD_TARGET`, else the host), and `GHOSTTY_VT_CPU`. A change to any
of them is a different entry, and the library is built again. With no Zig on
the machine, the version `mise.toml` pins stands in for it. The variables
include the archive's sha256, so the build stops on a corrupted file. The
variables from `env` hold for the shell that evaluated them, so evaluate them
again after switching branches or changing one of those inputs; a miss then
takes them back. `run` has no such upkeep. `GHOSTTY_SOURCE_DIR`,
`GHOSTTY_VT_FROM_SOURCE`, `GHOSTTY_ZIG_SYSTEM_DIR`, and `ZIG_LIB_DIR` turn
the cache off. Builds in one shell should either all use the variables or
none: switching reruns `ghostty-vt-sys`'s build script and rebuilds the
crates above it.

### Kache, an opt-in compiler cache

`--kache` makes `env` and `ensure` also set `RUSTC_WRAPPER` to
[Kache](https://crates.io/crates/kache) 0.21.0, which keeps rustc's outputs
in a store that every worktree shares:

```sh
eval "$(scripts/build-cache.sh ensure --kache)"   # once per machine: installs Kache
eval "$(scripts/build-cache.sh env --kache)"      # in each worktree, then as above
```

`run --kache -- COMMAND...` does the second for one command. Add `--ensure`
to install Kache and build the library if either is missing.

`ensure --kache` installs Kache with `cargo install` into
`~/.cache/rex-ox/tools/kache/`, which takes about three minutes. Its policy is
`scripts/kache.toml`: the environment cannot override it, there is no remote
store, and the store in `~/.cache/rex-ox/kache/store` is capped at 8 GiB.
Kache's own scheduler is disabled so Cargo schedules compiler jobs and
concurrent builds in separate worktrees do not queue behind unrelated cache
misses for the same crate. When incremental builds are enabled, Kache
keeps incremental state for `rex-core`, `rex-gui`, and `rex-tui` in each
worktree. It still shares compiled dependencies and coalesces misses with the
same cache key across worktrees. For concurrent builds on a shared machine,
set `CARGO_BUILD_JOBS` per build to limit CPU and memory use. All worktrees
share one daemon, in `~/.cache/rex-ox/kache/runtime`, which exits after 15
idle minutes; `"$RUSTC_WRAPPER" daemon stop`, with the variables set, stops
it sooner. Without `--kache`, `env` and `ensure` take the variables back, and
`KACHE_DISABLED=1` passes a single command straight to rustc. A plain
`cargo build` and CI do not use Kache.

Kache also writes its log, `kache.log`, a `probes/` directory, and small
files that remember rustc's version and sysroot and the linker's version to
`~/.cache/kache` (`$XDG_CACHE_HOME/kache`), wherever its store is, even for
`kache --version`. The version files are kept per checkout directory, so a
few more appear with each new worktree. Kache has no setting to move them.

`sh scripts/test-build-cache.sh` tests the script in a few seconds with
stand-ins for cargo, rustc, Zig, and Kache, and CI runs it; `--cargo` adds
a check that the real build script refuses a tampered archive.

## Packaging and update rehearsal

This section covers install ownership receipts, backup rules, and local
signed-update rehearsal used when developing and testing installers.

To try a branch build in Actions, dispatch **Linux package preview** on
that branch. Under **Package check to run on this branch**, choose
`preview` for the x86-64 tarball and Fedora RPM install smoke checks,
`native-arm` for the native AArch64 tarball, `fedora-runtime` for an
installed x86-64 RPM runtime check, `debian-runtime` for the amd64 Debian
install and upgrade matrix, or `nixos-desktop` for the local Nix recipe.
Choose `release-build` to time the native release builds and check the
RPMs and Debian packages without signing or uploading them. On both
architectures, the Debian check requires a workspace version above the
signed baseline. It checks fresh installs and upgrades on Ubuntu 24.04
and Debian 13, plus package regression checks on Ubuntu 24.04.
On a non-`main` branch, `preview` can reuse an exact package from that
branch and retest it. On `main`, `preview` builds fresh packages. The other
checks build without restoring an Actions build or package cache. None
publishes release assets or replaces qualification on a protected tag.

To compare build times, dispatch `release-build` on `main` the same day.
Check the runner hardware in both job summaries before comparing times.

With Freedesktop Platform and SDK 26.08 installed, run
`python3 -I -B scripts/package-flatpak.py TARBALL SHA256 OUTPUT_DIR` to
build a local x86-64 Flatpak bundle from a verified tarball. Use the
SHA-256 from the verified manifest or a trusted local build. The script
uses the [Flatpak manifest](../packaging/flatpak/io.github.zzwong.RexOx.json).
The bundle is not a release attachment.

On x86-64 Linux, pass the build command to `scripts/build-linux-aarch64.sh`
to cross-build in a container. The script uses Docker by default; set
`CONTAINER_ENGINE=podman` to use Podman. Install the pinned Rust standard
library for `aarch64-unknown-linux-gnu` and the pinned Zig toolchain first.

`python3 -I -B scripts/test-release-generations.py` covers split mounts
when `REX_TEST_DATA_MOUNT` names an empty private directory on a second
filesystem. Use a private tmpfs of at most 32 MiB there to also test
rollback on a full filesystem. With that tmpfs,
`scripts/test-release-update.py` also checks that an update stops on a
full disk.

`scripts/package-linux.sh` links the bundled AWS-LC statically. Cargo
refuses the build if an `[env]` entry in a Cargo `config.toml` sets
`AWS_LC_SYS_USE_SYSTEM` or `AWS_LC_SYS_STATIC` (or a target-specific form)
to a plain string instead of a table. Remove those entries before packaging.

### Rehearse Sigstore verification offline

Run `scripts/check.sh release-proof` from a public checkout on x86-64 Linux.
You need Bubblewrap (`bwrap`), working user and network namespaces,
OpenSSL, OpenSSH `ssh-keygen`, a C compiler (`cc`), `dpkg-deb`, system
Python, and the [pinned Cosign](releasing.md#installing-a-binary-release)
on `PATH`.
The suite checks bootstrap, discovery, generation changes, Debian package
verification, and refusal cases with synthetic releases. Bubblewrap blocks
external networking. The suite uses a clean home, disposable certificates,
and local downloads in a temporary directory. It does not use forge
credentials or a Rex server. The default `scripts/check.sh` does not run
this suite. To run one case, pass its unittest name:

```sh
scripts/check.sh release-proof ReleaseProofTests.test_offline_asset_command
```

To test a locally built tarball on AArch64 Linux, use the same
prerequisites except `cc` and `dpkg-deb`, with the pinned AArch64 Cosign
(`cosign-linux-arm64`) on `PATH`. The same command works on x86-64 Linux
for a locally built x86-64 tarball. Pass the tarball and the full source
commit used to build it:

```sh
python3 -I -B scripts/test-release-proof.py --native-recipient TARBALL COMMIT
```

The check writes and signs a test manifest for the tarball with a test key.
It verifies and enrolls the tarball offline, then runs `--version` on both
installed clients. It does not measure the minimum glibc version the
tarball needs. The x86-64 suite checks AArch64 asset selection without
running AArch64 clients.

Run `scripts/check.sh release-proof-historical` on x86-64 Linux to test
migration of an existing v1 tarball install. You need Git and a checkout
that contains the exact reviewed source commit and its scripts. If those
sources are missing, the command reports the required commit and stops.
You do not need this check for a fresh binary install.

These tests do not approve a production signer.

### Check install ownership

```sh
scripts/install-local.sh --status
python3 -I -B scripts/release_ownership.py
```

The first command checks the source installer destinations. The second checks
the tarball destinations and accepts `--bin` and `--data` to inspect a
different pair. Both commands are read-only. They report ownership for the
chosen roots and which clients your shell finds on `PATH`. If the executables
come from a package manager, follow its upgrade instructions. Rebuild a
source install with `scripts/install-local.sh`.

The status check reads local package databases and recognizes Nix store
paths. Source installs and signed tarball installs record ownership. A
missing or mismatched receipt leaves ownership unknown. Checksum-only and
manual installs do not write receipts. The release installer needs read
permission on the bin and data directories so it can lock them.

If an installer reports a collision, choose different roots or back up and
move the existing Rex Ox files before installing. For an unrecognized install
without receipts, the source installer prints commands to move eligible files
aside; review them before running them. It excludes package-owned files and
files whose ownership cannot be determined. Resolve any interrupted update
first. Use the original bin and data paths if you restore the backup.

Back up the entire `.rex-ox-releases-v1` directory in the bin root
whenever it exists, regardless of receipt schema. Preserve its symlinks
and permissions, and restore it with the public files and receipts. It can
hold the version and digest of a cancelled update even when the v1 files
and receipts are still in place.

- **v1 (source or signed tarball without generations):** Back up the regular
  binaries, launcher, icons, and any installed legal files. Keep both
  matching `.rex-ox-install-v1.json` receipts with them. The receipts identify
  the roots, version, and hashes of the installed files. The source installer
  can reinstall an intact source install.
- **v2 (signed tarball with generations):** Back up both
  `.rex-ox-install-v1.json` root markers and the public file links in both
  roots. Preserve the symlinks rather than copying the files they point to.
  The markers identify the roots; the private directory holds the version,
  hashes, selected release, and earlier releases.

### Check the copy you opened

Open **About Rex Ox** and look under **How to update**. The app checks the
copy you opened, even if your shell finds a different copy first. Opening
this window does not start a release check or change the install. If the
app cannot identify the copy, use the installer you last installed or
updated with, or your package manager.
Automatic checks run separately and do not install releases. See
[Update notices](desktop-app.md#update-notices) for details.

From a trusted checkout, set `pid` to the process ID of a native `rex-gui`
process in your namespace. Run this as the same user:

```sh
python3 -I -B scripts/release_install_status.py --exe-fd 3 3<"/proc/$pid/exe"
```

This reports JSON for the open executable, regardless of which copy comes
first on `PATH` or which install roots the shell sets. The `kind`, `reason`,
and `guidance` fields explain the result. For an intact receipt or release
generation, `running_version` and `selected_version` show whether you need to
reopen Rex Ox. The report uses `null` for versions it cannot establish.
A `path_shadowed` warning does not change ownership of the running copy.

The helper reads local files and checks the configured system package
databases. It queries RPM through Bubblewrap with read-only mounts and no
network. If Bubblewrap cannot run or a package database cannot answer a
read-only query, the helper cannot rule out package ownership. It checks
Nix output registration through the local Nix daemon.

Do not use this command to inspect a Flatpak process from the host. The
helper checks its own sandbox identity. The app must run the helper inside
the launching sandbox; it never retries on the host. If the app cannot run
the system Python interpreter, **About Rex Ox** shows general update guidance.

`pending: busy` means an installer holds a bin or data root lock. The
helper does not detect a source rebuild that holds only the HOME lock.
An interrupted migration can report `pending: interrupted` before the
installer has replaced the old entrypoints.

The report's `identity` describes the files the helper checked. An intact
v1 tarball receipt cannot tell you whether the original bytes were signed.
For a completed signed install or enrollment fixture from
[Rehearse Sigstore verification offline](#rehearse-sigstore-verification-offline),
`identity.enrollment` shows its recorded origin. The identity is a snapshot
for comparison. It does not grant permission to change the install. While
an update is interrupted, `identity.plan` names that update's target, so a
request made for one interrupted update can't settle a later one.

`recovery: verified` means the helper checked both roots and the recovery
script against its build inputs. On an exact-tag install, **About Rex Ox**
can then check for a release and install it. See
[Install a verified update from About Rex Ox](#install-a-verified-update-from-about-rex-ox).
For every other install it offers guidance only. If a first install stops
after preparation, use the original installer with `--recover` and the same
roots. There is no previous release to roll back to. After an update,
**About Rex Ox** offers **Keep this version** and **Use previous version**.
After an interrupted update, it offers **Finish update** and **Use previous
version** where the install's files still allow them. It lists the matching
commands only when no button covers the step. If you use the commands, use
the installer you updated with.

In a fixture build, `capabilities.recover` is true only when there is also
an interrupted operation the verified script can finish with `--recover`. If
a cancellation is already recorded, that command completes the cancellation.
If the prepared files are missing or changed, the app offers `--rollback`
instead. If the selected release needs confirmation and the previous release
is missing or changed, the app offers `--confirm` without `--rollback`.
**About Rex Ox** has a button for each of these actions. It lists the
commands only after verifying the script and install paths, and only when no
button covers the step. If it cannot verify the script, use the trusted
installer you last installed or updated with, with the original `REX_OX_BIN`
and `XDG_DATA_HOME`. A first install has no previous release to roll back
to. If a rollback rename is refused, see `--previous-bin` below.

A fixture checker built with matching bootstrap and discovery inputs can
report `capabilities.update: true` for a current, confirmed install with a
valid policy and the local verification tools. This permits a check. It
says nothing about whether a newer release exists. The helper reports the
effective floor in `identity.effective_floor`, including after cancellation
or rollback. The command above has no trusted discovery inputs and keeps
update capability false. Status makes no release requests.

To build a private test GUI, pass `--test-status-helper` with an absolute
output path when rendering the enrolled fixture installer. Use the same
approved bootstrap and discovery inputs for both. Set
`REX_OX_TEST_STATUS_HELPER` to that output path when building `rex-gui` with
the dev profile. Do not distribute this fixture binary. The build rejects
these inputs in release profiles. The running GUI does not read trust
inputs from settings, arguments, or environment variables.

### Install a verified update from About Rex Ox

This path is for exact-tag tarball installs, and for enrolled test
tarballs. [Update from About Rex Ox](releasing.md#update-from-about-rex-ox)
lists what a public build needs. Older builds use **About Rex** and
**Restart Rex** for the window and button, and the `v1.1.0` and `v1.2.0`
apps cannot install updates.

1. Open **About Rex Ox** and choose **Check for updates**. The app shows the
   running and offered versions before it downloads the package.
2. Choose **Install update**. The app checks the offered release again and
   switches both clients and their launcher together. **About Rex Ox** shows
   the download, then the verification, then the switch. **Cancel install**
   can stop the install before the switch starts. If the switch has
   started, wait for the result before doing anything else. While another
   Rex Ox window is open, you can close **About Rex Ox** during the install.
   The install continues, and the window shows its progress when you reopen
   it. If **About Rex Ox** is the only window, closing it quits Rex Ox,
   which cancels an install that has not started its switch.
3. Choose **Later** to keep working. To reopen the app on the same
   desktop and profile, choose **Restart Rex Ox**, then **Restart now**.
   The confirmation starts on **Cancel**. Your Rex sessions and running
   `rex-tui` stay open. Finish any transfers and close your other Rex Ox
   windows before restarting. If you used special launch options, close
   the app and reopen it the same way.
4. Reopen `rex-tui` yourself. Try both clients before choosing **Keep this
   version** in **About Rex Ox**. A notice reminds you after the restart. If
   the new clients fail, choose **Use previous version**. If that change is
   refused, **About Rex Ox** lists the offline rollback command. Run it
   before restarting. If the selected version cannot restart automatically,
   close the app and run `rex-gui` from this install. You can also open
   **Rex Ox** from your launcher if it lists the app. Older versions appear
   as **Rex**. A failed restart does not confirm the release or change the
   selection. When the restarted app doesn't open, the **Rex Ox update**
   window offers **Use previous version**, which switches back offline and
   opens the earlier version, and **Copy rollback command** in case the
   switch is refused.

If an install stops partway, **About Rex Ox** says "An update was
interrupted." Choose **Finish update** to complete it, or **Use previous
version** to keep the earlier release. If the prepared files are missing or
changed, only **Use previous version** is offered. If the earlier release
is missing or changed, only **Finish update** is offered. If the install
was already being canceled when it stopped, **About Rex Ox** says "An update
stopped while it was being canceled." and offers **Finish canceling**, which
completes the cancellation and keeps the earlier release selected. **About
Rex Ox** then says which version is installed. If a first install
stopped, **About Rex Ox** says "The first install didn't finish." and
offers only **Finish update**.

**About Rex Ox** lists the recovery commands when no button covers the step:
when it can't restart Rex Ox itself, when it can't tell what a change did,
or after a version change was refused. On most installs the recovery script
is `recovery-v1.sh` in `.rex-ox-releases-v1` under the bin root. It lives
outside the selected version and finds both original roots, so you can run
it when the app does not open. On installs first made with the `v1.1.0` or
`v1.2.0` installer, that script cannot read an updated store, so **About Rex
Ox** lists `install-release.sh` commands with both roots set. Run them from
a folder that holds `install-release.sh` for the release you updated to.
Either script can show `--status`, finish an interrupted switch with
`--recover`, confirm with `--confirm`, or return to the earlier version with
`--rollback`. No release requests or writable temporary directory are
needed. If rollback cannot rename the selection, use `--previous-bin` to
find both earlier executables and run them directly. If an install ends
without an answer, check `--status` rather than trying it again.

Install locks coordinate update checks and installers. They do not protect
against another program running as your user replacing install directories.

Keep enough space for the compressed download, its unpacked files, and
both clients' existing generations. **Keep this version** and
`--confirm` delete the releases the install no longer needs. They keep the
first release, the selected one and the one `--rollback` switches back to.
Back up both roots and your settings before testing. An update
cannot recover files from a failed disk or restore the identity of a
replaced install directory.

### Rehearse a signed tarball update

To update an install made with the exact-tag installer, see
[Update an exact-tag install](releasing.md#update-an-exact-tag-install).
These commands are only for local testing with signed fixtures. Run
`sh scripts/test-signed-install.sh` for a complete test with disposable
keys and a local download stand-in. To render a separate fixture installer,
use `python3 -I -B scripts/make-release-installer.py TRUSTED_SIGNERS OUTPUT`.
`TRUSTED_SIGNERS` is a trusted OpenSSH allowed-signers file for the
`rex-ox-release` principal, restricted to the `rex-ox-release-v1`
namespace. `OUTPUT` is a new shell script path. Sign the exact fixture
manifest bytes in that namespace and keep the fixture separate from all
release inputs.

Set `TMPDIR` to a private directory outside `/tmp` for the lab check.
`tools/lab/check-release-update.sh` takes a dedicated lab server, the
generated installer, a local `curl` stand-in, two working fixture tags,
a tag whose clients pass `--version` but fail to open, a private evidence
directory, `x11` or `wayland`, and an optional API revision, in that order.
Use absolute paths.

With the fixture installer and a signed fixture installed:

1. Run `sh /path/to/candidate.sh --update vX.Y.Z` in your test environment.
   Use a tag you obtained independently for the first install. A valid
   signature does not tell you if someone withheld a newer release.
2. Open both clients again. The installer does not close or restart them,
   touch your settings, or change the server or its sessions.
3. If both clients work, run `sh /path/to/candidate.sh --confirm`. If one
   does not open, run `sh /path/to/candidate.sh --rollback`, then open the
   clients again. Rollback does not contact the network or let an older
   release replace the newest one already verified.

Use the same `REX_OX_BIN` and `XDG_DATA_HOME` for every command. `--status`
normally reports the selected version. While a transaction needs recovery,
it reports "An update was interrupted" instead. `--recover` can finish a
prepared switch without downloading again. If `--confirm` finishes a switch,
open both clients before running `--confirm` again. `--rollback` can cancel a
prepared switch that has not happened yet. The installer still remembers the
prepared release's version and digest. Use a newer tag to update again.

If the disk refuses rollback even after you free space, `--previous-bin`
prints the folder from which you can open both earlier clients directly,
without changing any install files. A checksum-only or manually copied
install cannot be converted; choose fresh roots or move the files aside
first.
