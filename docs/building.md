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
commit, then the libghostty-vt version. Check that both the version and
commit match the tag or checkout you built. The first build needs network
access for Cargo's locked registry and Git dependencies.
On Linux, `ghostty-vt-sys` builds `libghostty-vt` 1.1.0 with Zig, from the
copy in `vendor/ghostty-vt-sys`. For the pinned release, it downloads the
source and Zig dependency tarballs from `release.files.ghostty.org` and
checks both SHA-256s against the crate's `GHOSTTY.lock`. Zig uses the
extracted dependencies without fetching packages.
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
launcher and icons go. See
[Source install ownership](#source-install-ownership) for when the script
refuses to replace existing files.

### Source install ownership

A source install records its roots, version, and file hashes in
matching `.rex-ox-install-v1.json` receipts. The source installer can
reinstall an intact source install. If you back it up, keep both receipts
with the binaries, launcher, icons, and installed legal files. Use the
original bin and data paths if you restore it.

The source installer refuses roots occupied by either tarball install
store, even if the install is incomplete. Leave those files and links in
place. Use different roots for a source install or follow the
[tarball update instructions](releasing.md#update-or-roll-back-a-one-line-install).
For any other file at a destination the receipts do not list, the source
installer names the file and stops. Move it aside, or choose empty roots
if a package manager installed it.

## Binary releases

If a [release](https://github.com/zzwong/rex-ox/releases) lists a package
for your system, follow
[Installing a binary release](releasing.md#installing-a-binary-release)
for the installer, verification prerequisites, and commands. `v1.0.0` is
source only.

## Local checks

Run this from the checkout after setting up the build tools and `ZIG`. You
also need Bash, `cargo-nextest` (CI uses 0.9.152), Python 3.11 or later,
`flock` (from `util-linux`), `jq`, `dpkg`, `dbus-daemon`, and the OpenSSH
client tools. The release script tests fail without `dpkg`, also on
distributions that don't use Debian packages. Install `uv` to run
`scripts/check.sh python-types`, which type-checks the shared release
modules with a pinned `ty`; without `uv` the check is skipped, and CI always
runs it. These checks do not need a Rex server, a desktop session, or CI
credentials. The script defaults `TMPDIR` to `/var/tmp`. If you set it
yourself, use a short, writable directory outside `/tmp` with no symlinks in
its path.

```sh
scripts/check.sh
```

The script runs the CI build checks, including formatting, the lab and
release script tests, clippy, the atlas test and the workspace tests.
It also checks the standalone `rex-tui` binary so GUI dependencies cannot
hide missing features. Run `scripts/check.sh tui-check` for that check alone.

The script uses Cargo's incremental builds. Clippy runs beside the tests in
`target/clippy/` (about 2 GiB); with `CARGO_TARGET_DIR` set, it uses a
`clippy/` subdirectory there instead. The script tests run beside both.
With eight or more CPUs (as `nproc` reports), the installer tests run as
`release-script-test:install` beside the other release script tests in
`release-script-test:core`. With fewer CPUs, both run in `release-script-test`.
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

GitHub requires `checks` and `dependencies`. On Ubuntu 24.04, `plan`
selects the Rust checks and decides whether to replay the vendor patches.
`checks` requires a successful plan and a pass from every selected Rust job.
Open the failing job to see its log. You can rerun only the failed jobs,
except on a tag, where every Rust job must pass in the same attempt.

A full run uses ten jobs, including `plan`, `checks`, `dependencies` and
seven Rust jobs:

- `lint` runs the vendor replay when needed. It checks vendored crates,
  scope inputs, formatting, the standalone `rex-tui` binary and clippy.
- `atlas` tests the terminal benchmark hooks and atlas lifetime.
- `gui-1` through `gui-4` split the `rex-gui` binary tests by Nextest hash.
- `workspace` runs the other Nextest tests, the startup harness, doctests
  and the Linux clipboard tests.

The `dependencies` job runs the lab unit tests and release script suites,
including the offline release proof tests with Bubblewrap and Cosign. It
splits the installer tests across three processes. It installs its own Rust
and C toolchains and OpenSSH without restoring the Rust build cache.

A pull request scoped to `crates/tui/` runs `lint` and `workspace` for
`rex-core` and `rex-tui`. One scoped to `tools/lab/` runs the lab unit
tests without Cargo. Changes under `docs/` and to top-level Markdown
files can accompany either scope. Changes to release headings in
`CHANGELOG.md` run the full suite. Other documentation-only pull requests
skip build checks. All three scopes check the release page and the
packaged README, including its security policy.

Changes to a `Cargo.toml` or `build.rs` under either scoped directory run
the full suite, as do mixed changes, pushes to `main`, tag pushes and
manual runs.

Only `workspace` on a push to `main` saves caches. The Rust jobs share one
`target/` entry per toolchain and set of dependency inputs. It includes
builds for the TUI scope. Changing only the workspace version reuses the
entry. The hosted runners also reuse Ubuntu packages for the same runner
image and package setup script. On hosted machines with 16 GB of RAM,
CI extracts `target/` in memory while Ubuntu installs packages on disk.

When dependencies change, CI can reuse the latest `target/` for the same
Rust toolchain and rebuild the affected crates. A change to
`rust-toolchain.toml` needs a matching cache or a fresh build. The native
`libghostty-vt` cache depends on the library source, Zig version, target
and CPU settings.

CI budgets two entries each for `target/`, Ubuntu packages and
`libghostty-vt`, or 4.9 GB in total. It counts older entries on `main`
against each limit. If the inventory is unavailable or a budget is full,
CI skips the affected saves. A later push can save a new entry once an
old one expires.

The scope input test checks Rust includes and Cargo paths against the
workspace's known cross-directory inputs. If a build script or test starts
reading files elsewhere in the checkout, make sure edits to those files
select checks that cover that reader.

The `dependencies` job also runs pinned `cargo deny --locked check
advisories bans licenses sources` for changes to the dependency graph or
policy, on pushes to `main`, and once a week. A change that skips this check
still runs the script suites its scope needs. Both jobs report a result for
fork and same-repository pull requests. If a change does not need a set of
checks, `plan` and `dependencies` explain why. `dependencies` lists each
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
(`CARGO_BUILD_TARGET`, else the host), and `GHOSTTY_VT_CPU`. For the
vendored `ghostty-vt-sys`, which has no checksum in `Cargo.lock`, a digest
of the paths and bytes of `vendor/ghostty-vt-sys` replaces the checksum. A
change to any of them is a different entry, and the library is built again.
With no Zig on the machine, the version `mise.toml` pins stands in for it.
The variables include the archive's sha256, so the build stops on a
corrupted file. The variables from `env` hold for the shell that evaluated
them, so evaluate them again after switching branches or changing one of
those inputs; a miss then takes them back. `run` has no such upkeep.
`GHOSTTY_SOURCE_DIR`, `GHOSTTY_VT_FROM_SOURCE`, `GHOSTTY_ZIG_SYSTEM_DIR`,
and `ZIG_LIB_DIR` turn the cache off. Builds in one shell should either all
use the variables or none: switching reruns `ghostty-vt-sys`'s build script
and rebuilds the crates above it.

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

## Packaging checks

This section covers package checks, release proofs, and source install
ownership receipts.

To check a branch build in Actions, dispatch **Linux package preview**
on that branch. It builds on both architectures and checks the RPMs and
Debian packages without signing or uploading them.
The Debian check requires a workspace version above the signed baseline.
It checks fresh installs and upgrades on Ubuntu 24.04 and Debian 13, plus
package regression checks on Ubuntu 24.04. These checks do not restore an
Actions build or package cache. They do not publish release assets or
replace qualification on a protected tag.

To compare build times, dispatch it on `main` the same day.
Check the runner hardware in both job summaries before comparing times.

`scripts/package-linux.sh` links the bundled AWS-LC statically. Cargo
refuses the build if an `[env]` entry in a Cargo `config.toml` sets
`AWS_LC_SYS_USE_SYSTEM` or `AWS_LC_SYS_STATIC` (or a target-specific form)
to a plain string instead of a table. Remove those entries before packaging.

### Rehearse Sigstore verification offline

Run `scripts/check.sh release-proof` on x86-64 Linux with system Python,
OpenSSL, Cosign on `PATH`, and Bubblewrap (`bwrap`) with user and network
namespaces enabled. The suite checks published release proofs against the
expected tag and manifest bytes, and tests the signing handoff with
synthetic proofs. It runs without network access, forge credentials or a
Rex server. The default `scripts/check.sh` does not run this suite.

### Check the copy you opened

Open **About Rex Ox** and look at its update card. The app checks the
copy you opened, even if your shell finds a different copy first. Opening
this window does not start a release check or change the install. On a
tarball install made with the one-line installer, About can install the
update; see [Update from About Rex Ox](desktop-app.md#update-from-about-rex-ox).
If the app cannot identify the copy, use the installer you last installed
or updated with, or your package manager. Automatic installation is off by
default. See [Update notices](desktop-app.md#update-notices) for details.
