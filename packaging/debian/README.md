# Debian packages

If a release lists an amd64 or arm64 `.deb`, follow
[Verify a Sigstore release offline](../../docs/releasing.md#verify-a-sigstore-release-offline)
to verify and install it. You do not need to rebuild it. The recipe below
is for local packaging with OpenSSH signing inputs. It does not accept the
public release's Sigstore bundle.

## Local signed recipe

Build an amd64 `rex-ox_X.Y.Z-1_amd64.deb` from an authenticated,
notice-bearing release tarball. The wrapper preserves the tested client bytes
and installs both executables under `/usr/bin`. It includes the desktop
entry, hicolor icons, AppStream metadata and license texts. It runs without
root and needs no Rust, Zig or network access.

### Build

Use a disposable native amd64 Ubuntu 24.04 or Debian 13 builder. Prepare
`python3`, `git`, `openssh-client`, `binutils`, `dpkg`, `dpkg-dev`,
`desktop-file-utils` and `appstream`, plus the target suite's packages for
both binaries' linked libraries. `dpkg-shlibdeps` reads the builder's
installed symbol and shlibs metadata. Changing the builder can change the
minimum dependencies. Qualify the exact `.deb` you plan to use.

Check out the full commit recorded in the signed manifest. Use the tarball
from the successful package job, its signed v1 manifest, the detached
signature and an independently trusted OpenSSH signer list. The principal is
`rex-ox-release` and the signature namespace is `rex-ox-release-v1`. Keep the
archive under your exclusive control while the wrapper verifies and stages it.
For a private rehearsal, sign only the manifest from a verified, locally
qualified handoff with a disposable key. See
[Rehearse a signed tarball update](../../docs/building.md#rehearse-a-signed-tarball-update)
for the test signer format.

```sh
mkdir -p target/debian
scripts/package-deb.sh X.Y.Z rex-ox-X.Y.Z-linux-x86_64.tar.gz \
    MANIFEST SIGNATURE target/debian --allowed-signers TRUSTED_SIGNERS
dpkg-deb -I target/debian/rex-ox_X.Y.Z-1_amd64.deb
dpkg-deb -c target/debian/rex-ox_X.Y.Z-1_amd64.deb
```

The wrapper checks the signature and the archive digest before staging,
then compares the glibc floor across both ELF files with the signed floor.
The generated `libc6` constraint is at least that floor and can be higher
when the builder's symbol metadata requires it. The control file also
declares runtime-loaded graphics and window libraries, Mesa providers,
fonts and desktop and SSH helpers. The installed `copyright` file contains
both the project license and the archive's third-party notices so their
text survives a doc-path filter that keeps only `copyright`.

### Check the wrapper

Run `sh scripts/test-package-deb.sh --require-dpkg` in the disposable
builder. The fixture test also needs `gcc`, `libc6-dev` and `zlib1g-dev`.
It checks authenticated staging, dependency generation from both binaries,
root ownership, the full payload, metadata and the control archive. Keep
the source tarball hash, build commit, builder suite, measured glibc floor
and resulting `.deb` hash with the test results.

## Rehearse a Debian package candidate

Run the `debian-runtime` choice in **Linux package preview** on a branch
with a numeric workspace version above the baseline tag and a matching
`Cargo.lock`. The read-only job builds on native Ubuntu 24.04 amd64. It
restores no Actions cache and does not sign or publish a package. It builds
only the candidate and verifies the pinned published baseline offline.

After a pass, the job keeps `qualification.json` and named text files in
`debian-rehearsal-evidence-attempt-<N>`, including the GUI library audit
from each fresh row. The record hashes the source files. Files named
`*-excerpt.txt` contain only the final lines of those sources. After a
failure, check the job log and `debian-rehearsal-failure-attempt-<N>` for
build and guest evidence. A failure before the build step may leave no
artifact. Both artifacts expire after five days.

The job checks the baseline `.deb` and x86-64 tarball against the SHA-256
pins in `scripts/release/deb-baseline-v1.json`. It verifies the signed
manifests with pinned Cosign and checks that the baseline tag peels to the
pinned commit. Each upgrade row requires the installed executables to
change and the candidate Debian version to sort after the baseline.

Use a disposable native Ubuntu 24.04 amd64 builder and the build tools
listed under **Build** above if you run the candidate path outside Actions.
For the candidate tarball, check the producing checkout and its full
commit, compute the archive SHA-256, and take `FLOOR` from the package
build's `requires: glibc` line. Set `OUTPUT_DIR` to a private directory
outside `target/release-assets`:

```sh
python3 -I -B scripts/wrap-linux-deb-candidate.py --source CHECKOUT \
    --commit SHA --sha256 TAR_SHA256 --min-glibc FLOOR VERSION TAR OUTPUT_DIR
```

This is an internal build step. It takes no manifest or signature and
does not authenticate a downloaded tarball. The build that produced the
tarball is the source of the expected values. The wrapper checks the archive
and both ELF files, uses the producing commit's Debian control and AppStream
metadata, and runs `dpkg-shlibdeps` against the native builder's Ubuntu
24.04 metadata. It does not build, run or strip the clients.

Install Podman and `python3-cryptography`. Run the following from the
candidate checkout to fetch and verify the baseline into `OUTPUT_DIR`.
The command also fetches the baseline tag for the AppStream check. Put the
candidate tarball and package in the same directory.

```sh
/usr/bin/python3 -I -B scripts/release/deb_baseline.py fetch VERSION OUTPUT_DIR
/usr/bin/python3 -I -B scripts/release/deb_baseline.py pins
```

Use the printed tag and commit as `BASELINE_TAG` and `OLD_SHA`. Fetch Rex
Server 1.0.1 with `scripts/fetch-linux-smoke-fixture.sh amd64
FIXTURE_DIR/rex`. On Ubuntu 24.04, build `lab_grid` from the candidate
with `cargo build --release --locked -p rex-tui --example lab_grid` and
copy it to `FIXTURE_DIR/lab_grid`. Create an empty writable
`EVIDENCE_ROOT`. If you set `TMPDIR`, use a directory outside `/tmp`.

```sh
scripts/qualify-linux-deb.sh OUTPUT_DIR BASELINE_TAG OLD_SHA VERSION \
    SHA FIXTURE_DIR EVIDENCE_ROOT
```

The driver downloads dependencies from authenticated distro repositories
into a separate apt pool for each suite. Each pinned suite runs one fresh
install and one upgrade offline with its pool mounted read-only. Both
package-owned clients run against Rex Server 1.0.1 without an API cap.
The expected revision is r31; this check does not verify the negotiated
revision. A fifth fresh Ubuntu guest runs the negative checks. No row mounts
a host home, display, agent, socket or server.

On native Ubuntu 24.04 arm64, wrap the AArch64 tarball the same way. Fetch
the arm64 Rex fixture and build `lab_grid` natively. There is no published
arm64 upgrade baseline. Use `--fresh-only` instead of passing a baseline:

```sh
scripts/qualify-linux-deb.sh --fresh-only OUTPUT_DIR VERSION SHA \
    FIXTURE_DIR EVIDENCE_ROOT
```

The arm64 check runs the two fresh install guests and the Ubuntu regression
guest. It records each upgrade row as skipped because there is no baseline.
On amd64, `--fresh-only` is refused.

The driver writes `qualification.json` only after the required guests pass
and the input digests match. Retain reviewed prompt captures, package
inventories and cleanup evidence separately from the bounded qualification
record. Do not publish the old package, pool, Rex fixture, `lab_grid`, or
guest state.

## Qualify the installed package

Use this manual matrix to check packages built with the local signed
recipe against the Rex preview and snapshot fixtures. It is separate
from the candidate rehearsal.

Build and smoke-test two different versions of the x86-64 release tarball in
Ubuntu 24.04 using `scripts/build-cache.sh run -- scripts/package-linux.sh
--tar-only --timings`, as in the Linux package job. A private build with a
relabeled Cargo workspace version and updated lockfile works for the older
input. A Debian revision bump alone cannot prove that the upgrade replaced
the binaries. Wrap both archives from their producing commits. Do not use
binaries from a host build with a newer glibc.

Pull these amd64 base images before testing. The smoke check requires the
`dpkg` configuration from these images. When changing either pin, review
its filter rules and update `scripts/deb-smoke-policy.sh` before qualifying.

| Guest | Image |
| --- | --- |
| Ubuntu 24.04 | `docker.io/library/ubuntu@sha256:b7521181b30c566b297c6b60a0a59124213353c05552c67c76285ffef2866486` |
| Debian 13 | `docker.io/library/debian@sha256:1c2fd3096624441883bc13fd646c376664b3ee8a990fde0f6246e567349512e9` |

For each suite, use a separate preparation container based on the same
image to fetch the apt pool from authenticated distro
repositories. In that container, run `apt-get update`. Use
`apt-get -o Dir::Cache::archives=/pool --download-only --no-install-recommends install`
with each local `.deb` in turn, leaving the packages uninstalled. Fetch
`python3 python3-apt xvfb imagemagick libxtst6` the same way, plus `ffmpeg`
if recording.
Use `dpkg-scanpackages --multiversion . > Packages` from `dpkg-dev` in the
pool directory to index the downloads. Keep the pool read-only during
qualification. Do not reuse the preparation container as the test guest.

Run the script from a fresh guest for each row. Set `image` to the pinned,
pre-pulled image; `pool`, `packages`, `fixtures`, and `evidence` to absolute
paths. Keep the two `.deb` files and their tarballs in `packages`. Put
`lab_grid` (built on Ubuntu 24.04; see [lab instructions](../../docs/lab.md#check-the-installed-clients))
and the dedicated server binaries in `fixtures`. Set `old` and `new` to the
numeric versions, `old_commit` and `new_commit` to their full build commits,
and `rex` to the fixture filename. Start with an empty `evidence` directory.

```bash
podman image inspect --format '{{.Digest}} {{.Os}}/{{.Architecture}}' "$image"
uname -m
run_row() {
    podman run --rm --pull=never --network=none --http-proxy=false --platform linux/amd64 \
        --cpus=2 --memory=2g --pids-limit=512 --timeout=180 \
        -v "$PWD:/src:ro" -v "$packages:/packages:ro" -v "$pool:/pool:ro" \
        -v "$fixtures:/fixtures:ro" -v "$evidence:/evidence" "$image" \
        /src/scripts/smoke-linux-deb.sh "$@" \
        "/packages/rex-ox_${new}-1_amd64.deb" "/packages/rex-ox-$new-linux-x86_64.tar.gz" "$new_commit" \
        "/fixtures/$rex" /fixtures/lab_grid /evidence
}

# Upgrade row. Change --record to --api-revision 20 for the floor row.
run_row --record "/packages/rex-ox_${old}-1_amd64.deb" "/packages/rex-ox-$old-linux-x86_64.tar.gz" "$old_commit"

# Fresh-install row, using a different empty evidence directory.
evidence="$fresh_evidence"
run_row --fresh
```

On SELinux hosts, use `--security-opt label=disable` if needed to read the
bind mounts without relabeling the checkout. Do not mount your home, host
sockets, agents or package databases. Record the image digest, whether the
guest is native or emulated, and the script's output. Use preview.25,
snapshot.2683 (also with `--api-revision 20`), and snapshot.2742 for the
upgrade rows. Run one fresh-install row per suite with preview.25. `--record`
saves the GUI input as a short clip. Podman kills a row that exceeds 180
seconds and removes its container; each row has at most two CPUs and 2 GiB
of memory.

The script installs with recommends disabled and checks file ownership,
versions and tarball bytes. A fresh row installs only the new package and
drives `/usr/bin/rex-tui` in a PTY before installing any smoke tools. It
saves the app-only apt state and checks every shared object observed in the
running GUI's `/proc` maps from launch through the final prompt against that
state. A library from a smoke tool, an unrelated base package, or a changed
file fails the check. This samples the live process; it is not a trace of
libraries that load and unload between samples.

Both row types use `/usr/bin/rex-gui` on Xvfb and `/usr/bin/rex-tui` in a
PTY. Each client submits a distinct command to the same private shell.
The server capture, GUI screenshot and TUI grid must show the expected
result and a new prompt. After remove and purge, the script checks every
file declared by the packages and any package-specific directories that
did not exist before installation. It also checks that private user
files stayed unchanged. Evidence includes package inventories, `dpkg -V`
output, prompt screenshots, server captures and the TUI grid. Only the
pinned Ubuntu image's three filtered docs may be missing. In both guests,
the installed `copyright` must match the archive's complete license and
notices.

Run the negative checks in a separate fresh Ubuntu guest with the same
limits and mounts. In place of the row command, run
`bash /src/scripts/test-smoke-linux-deb.sh /fixtures/rex-preview.25`
using the local preview.25 filename. It installs and removes an inert
fixture package and checks that the audits reject missing files, leftovers,
altered filters, and libraries outside the app's dependencies.

The manual matrix checks amd64 and headless X11. It does not cover
Debian 12, native Wayland, an apt repository, or packaging Rex Server.
