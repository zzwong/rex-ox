# Local Nix binary recipe

If a release lists the x86-64 tarball, its signed manifest, and its
Sigstore bundle, use them to build a local Nix package offline. The recipe
includes both clients, the desktop entry, all eight icons, documentation,
licenses, and third-party notices. It installs no Rex server. There is no
Nix release attachment or default archive pin.

The binary recipe reuses the Linux package payload. A source derivation
would need to provision the pinned Rust and Zig toolchains, the
locked Cargo graph including the GPUI Git revision, the already patched
vendored trees, and Ghostty plus its locked Zig dependency closure offline.
It would also need the native build libraries and notice-generation inputs.
The binary recipe needs a smaller input set, and the ELF fixups make its
output a separate build to verify.

## Inputs

- A trusted checkout of `zzwong/rex-ox` at the exact release tag. Follow
  [Installing a binary release](../../docs/releasing.md#installing-a-binary-release)
  for the tag trust model. The recipe uses `scripts/install-release.sh` from
  that checkout. The installer is unsigned; do not take it from the download
  directory. There is no separate installer digest to supply.
- An unpacked Nixpkgs tree from [pins.nix](pins.nix), without a `.git`
  directory or local edits. Nix checks the tree against the NAR hash from
  the [Home Manager 26.05 lock file at a fixed revision](https://github.com/nix-community/home-manager/blob/8427ce843886296bcba163ed3c6ed4368a676362/flake.lock).
- The local tarball `rex-ox-X.Y.Z-linux-x86_64.tar.gz`, its v1 manifest
  `rex-ox-X.Y.Z-linux-x86_64.manifest-v1.json`, and its Sigstore bundle
  `rex-ox-X.Y.Z-linux-x86_64.manifest-v1.json.sigstore.json`.
- The pinned x86-64 Cosign 3.1.6 binary. Use the reviewed upstream bytes as
  described in [Installing a binary release](../../docs/releasing.md#installing-a-binary-release).
  To fetch it on x86-64 Linux before going offline (requires `curl`), run
  `python3 -I -B scripts/release/fetch-cosign.py PRIVATE_DIR/cosign` with an
  existing private directory and a new `cosign` filename.
- A local JSON release pins file with the fields below. Use `X.Y.Z` without
  a leading `v` and copy the exact tarball SHA-256 from the authenticated
  manifest. The version must match the checkout's `Cargo.toml`.

```json
{
  "version": "X.Y.Z",
  "arch": "x86_64",
  "sha256": "<64 lowercase hexadecimal digits>"
}
```

All file inputs must be regular files, not symlinks. Sigstore mode trusts
the tagged `zzwong/rex-ox` checkout (including its unsigned installer and
recipe files), the pinned Nixpkgs tree, the pinned Cosign binary, and the
embedded Sigstore root and GitHub Actions release workflow identity. Never
pass credentials or private keys as Nix inputs; files copied into the Nix
store are readable by other users.

## Build offline

Set `tag` to the exact release tag (`vX.Y.Z`). Put the tarball, manifest,
and bundle in one private directory with their exact filenames. The
directory and three regular files must be owned by you or root, not group-
or world-writable, and on an absolute path without symlinks or `..`. Set
`downloads` to that directory's absolute path and `cosign` to the absolute
path of the pinned executable named `cosign`. Run this check from the tagged
checkout before selecting an output, even if Nix has already built it. Use
Python 3.11 or newer with `cryptography` on the machine running the check.

```sh
PATH="$(dirname "$cosign"):$PATH" sh scripts/install-release.sh \
    --verify-only "$tag" "$downloads" tar
```

Stop if verification fails. It checks the exact tag and workflow identity,
then matches the certificate's full source commit to the signed manifest.
The tagged installer's expiry policy applies even when you verify offline.
Selecting a cached Nix output does not repeat these checks.

Set `nixpkgs_tree`, `release_pins`, `archive`, `manifest`, and `bundle` to
absolute paths. All five file inputs (including `cosign`) must be regular
files, and `archive` must keep its `rex-ox-X.Y.Z-linux-x86_64.tar.gz`
filename. Use a sandbox-enabled Nix daemon. Before going offline, provision
the pinned build dependencies; `nix-build --dry-run` with the `--argstr`
inputs below lists missing store paths. Keep the inputs rooted before
disconnecting.

```sh
nix-build packaging/nix/default.nix \
    --option sandbox true --option sandbox-fallback false \
    --option substitute false --option builders '' --no-out-link \
    --argstr nixpkgsPath "$nixpkgs_tree" --argstr releasePins "$release_pins" \
    --argstr archive "$archive" --argstr manifest "$manifest" \
    --argstr bundle "$bundle" --argstr cosignBinary "$cosign"
```

Nix checks the Nixpkgs NAR hash, the archive name and SHA-256, and the
Cosign SHA-256. Inside the sandbox, the recipe copies the package, manifest,
bundle, and Cosign binary into private directories under the build root. The
tagged installer verifies that copy before anything unpacks it. The
installer checks that the private scratch path cannot be replaced by another
user. The sandbox build directory must allow executables to run. The recipe
does not use the host's `/var/tmp`, patch Cosign, or fall back to OpenSSH.

## Verify in a guest

If a release lists the signed x86-64 inputs, start a disposable native
x86-64 NixOS guest with those inputs and no prior Rex Ox outputs.
Disconnect networking. Use Bash, Python 3.11 or newer with `cryptography`,
GNU coreutils, diffutils, and binutils. Run from the exact release tag with
the published inputs described above:

```sh
scripts/test-nix-package.sh --sigstore "$nixpkgs_tree" "$release_pins" \
    "$archive" "$manifest" "$bundle" "$cosign"
```

The checker verifies the downloaded bytes, builds without substitution or
remote builders, and rebuilds with `--check`. It reports the output path,
NAR hash, and runtime closure, and rejects a closure with Rex Server or an
output with `$out/bin/rex`. It compares `share/` with the verified tarball,
checks the client ELF interpreter and library search paths, and runs both
wrapped clients with `--version`, an empty `PATH`, and clean home and XDG
directories. It also checks that tampered, mismatched, missing, and mixed
inputs fail before packaging. The client ELFs change for the Nix store. This
check does not test desktop behavior. The recipe does not patch Cosign or
supply an FHS loader, so the pinned x86-64 Cosign binary must run unchanged
in the guest and sandbox.

On x86-64 Linux, put the pinned `cosign` on `PATH` and run
`python3 -I -B scripts/test-nix-inputs.py` with Bash, Python 3.11 or newer
with `cryptography`, OpenSSL, and OpenSSH. The positive tests use a
synthetic Sigstore authority. Use `scripts/check.sh nix-inputs` (requires
Bubblewrap) to run the same tests in the release-proof network sandbox.
Neither run qualifies a published release, a Nix build, or desktop behavior.

## OpenSSH inputs

For an older local input set, pass `signature` (the detached OpenSSH
signature `rex-ox-X.Y.Z-linux-x86_64.manifest-v1.json.sig`) and
`allowedSigners` (a separately trusted, public allowed-signers file for the
`rex-ox-release` principal) in place of `bundle` and `cosignBinary`. Both
must be absolute paths to regular files. Keep its pins and signer trust
separate from production releases.

OpenSSH mode trusts the supplied `allowedSigners` file, the local checkout,
and the pinned Nixpkgs tree. It does not run Cosign, check Sigstore proofs
or workflow identities, or enforce the installer expiry. The recipe rejects
mixed inputs and never tries OpenSSH after a Sigstore failure.

```sh
nix-build packaging/nix/default.nix \
    --option sandbox true --option sandbox-fallback false \
    --option substitute false --option builders '' --no-out-link \
    --argstr nixpkgsPath "$nixpkgs_tree" --argstr releasePins "$release_pins" \
    --argstr archive "$archive" --argstr manifest "$manifest" \
    --argstr signature "$signature" --argstr allowedSigners "$trusted_signers"
```

To check this mode in a guest, install OpenSSH (Cosign and Python
`cryptography` are not required) and use the six-argument invocation:

```sh
scripts/test-nix-package.sh "$nixpkgs_tree" "$release_pins" \
    "$archive" "$manifest" "$signature" "$trusted_signers"
```

## Qualify on a NixOS desktop

In GitHub Actions, dispatch **Linux package preview** on a branch and set
**Package check to run on this branch** to `nixos-desktop`. In
**Published release tag for nixos-desktop (empty builds this branch)**,
enter a tag such as `v1.1.0`, or leave it empty to build an unsigned x86-64
tarball from the branch. Leave this field empty for any other package
check. The job does not restore a build cache or publish an asset.

```sh
gh workflow run release.yml --ref "$branch" \
    -f qualification=nixos-desktop -f release_tag=v1.1.0
```

The signed mode fetches the exact tag's source and published tarball,
manifest and bundle over HTTPS from `zzwong/rex-ox`. It follows the
[exact-tag installer's trust model](../../docs/releasing.md#exact-tag-installer):
you trust the project account and GitHub to supply the tagged source.
The tagged installer verifies the downloads with pinned Cosign before the
script starts Nix. The script checks the signed commit against the source
checkout and uses the tagged recipe, verifier and Nixpkgs pin in the guest.

To run either mode locally, use a disposable Ubuntu 24.04 x86-64 machine
with no `/nix`, passwordless `sudo`, working KVM, 18 GiB free in
`/var/tmp` and 6 GiB of available memory. For signed mode, install
`python3-cryptography`. Create the dedicated builder and check the release:

```sh
sudo groupadd --system rex-nix-build
sudo useradd --system --gid rex-nix-build --shell /usr/sbin/nologin rex-nix-builder
sudo gpasswd -a rex-nix-builder rex-nix-build
scripts/qualify-nixos.sh --disposable-host --release-tag v1.1.0
```

For unsigned mode, run `scripts/package-linux.sh --tar-only` from the
same clean checkout. Pass `--archive` with the tarball's absolute path
instead of `--release-tag`. The script rejects a payload that needs
glibc newer than 2.39 and signs the preview manifest with a disposable
key that cannot authorize a release.

Both modes test KVM access as the builder through a private device node.
They provision pinned Nix in an isolated store and fetch the pinned
Nixpkgs tree and Rex Server 1.0.1 fixture before booting the guest.

The test builds and rebuilds the recipe offline in a fresh NixOS guest.
It checks the launcher, icons, and each client's version and commit, then
launches **Rex Ox** from its desktop entry and `rex-tui` in a terminal.
Both clients must show a command result and a new prompt in `nix-demo` at
API revision 31, first over a Unix socket and then over SSH with strict
host-key checking. The test also checks cancellation and import through
the GTK file chooser portal.

### Published release qualification

The [signed `v1.1.0` preview run](https://github.com/zzwong/rex-ox/actions/runs/48199314770)
passed in a fresh `x86_64` KVM guest running NixOS `26.05test (Yarara)`
and Nix `2.34.9`. The host used Nix `2.35.6`. The guest used the pinned
[Nixpkgs tree](pins.nix) and Cosign `3.1.6`. Its only network interface
was loopback, and Nix had no substituters or remote builders.

- `scripts/test-nix-package.sh --sigstore` built and rebuilt the recipe
  with the published tarball, manifest and bundle. Both builds produced
  NAR hash `sha256:10xvy2ks6zcjs6qwbzd0v2s0rpmh8s2xfikqsi4a3gymgmww5y3q`.
  The check verified the runtime closure, store ELF paths, client
  versions and unchanged `share/` files. It rejected invalid inputs.
- **Rex Ox** launched from its desktop entry and `rex-tui` launched in
  Xfce Terminal. Both `1.1.0` clients ran a command and reached a new
  prompt in `nix-demo` over a Unix socket and again over SSH. The isolated
  Rex Server `1.0.1` negotiated API revision 31 on all four connections.
- The GTK FileChooser portal used the real Xfce session bus and the GTK
  backend `1.15.3`. Cancelling left settings unchanged, and selecting a
  synthetic theme file imported and selected the theme.

The run covered Xfce X11 with Mesa lavapipe `26.1.8` software rendering.
It did not cover Wayland, hardware rendering, other portal interfaces,
ARM Nix packages or graphics on non-NixOS systems.

## Runtime requirements

The recipe gives the clients a store interpreter and library search path
through `autoPatchelfHook`. The closure includes Fontconfig, XCB, xkbcommon,
X11, Xcursor, XInput, Wayland, EGL/GL via libglvnd, the Vulkan loader, and
the libraries linked directly by the clients. The wrappers put OpenSSH on
both clients' `PATH` and also provide the GUI with Fontconfig tools, GLib/GIO,
and xdg-utils. The launcher resolves `rex-gui` through the desktop session's
`PATH`, as it does in the release tarball. For desktop use, expose the output
through the session's Nix profile. To update, build and select a new Nix
output. **About Rex Ox** does not update a Nix store install.

The NixOS guest supplies graphics drivers, fonts registered with Fontconfig,
the hicolor icon theme, and a desktop session with D-Bus, an appropriate
xdg-desktop-portal backend and URI/file handlers. For Vulkan, use the ICDs
exposed by the host's graphics configuration. The recipe has no dependency
on a host FHS library tree. The desktop rehearsal does not check other
architectures or graphics on non-NixOS hosts.
