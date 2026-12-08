# Local Nix binary recipe

Build both Rex Ox clients offline from a local x86-64 release tarball. The
recipe installs the desktop entry, all eight icons, documentation, licenses,
and third-party notices. It installs no Rex server. It does not look up a
release or provide a default archive pin.

## Inputs

- A trusted checkout of `zzwong/rex-ox` at the exact release tag. Follow
  [Installing a binary release](../../docs/releasing.md#installing-a-binary-release)
  for the tag trust model. The recipe uses `scripts/install-release.sh` from
  that checkout. The installer is unsigned; do not take it from the download
  directory. There is no separate installer digest to supply.
- An unpacked Nixpkgs tree from [pins.nix](pins.nix), without a `.git`
  directory or local edits. Nix checks the tree against the NAR hash from
  the [Home Manager 26.05 lock file at a fixed revision](https://github.com/nix-community/home-manager/blob/8427ce843886296bcba163ed3c6ed4368a676362/flake.lock).
- The local `rex-ox-X.Y.Z-linux-x86_64.tar.gz`, its `.manifest-v1.json`, and
  the corresponding `.manifest-v1.json.sigstore.json` bundle.
- The pinned x86-64 Cosign 3.1.6 binary. Use the reviewed upstream bytes as
  described in [Verify a Sigstore release offline](../../docs/releasing.md#verify-a-sigstore-release-offline).
  If you need to fetch it before going offline, run
  `python3 -I -B scripts/release/fetch-cosign.py PRIVATE_DIR/cosign` with an
  existing private directory. Never pass credentials or private keys as Nix
  inputs; files copied into the Nix store are readable by other users.
- A local JSON release pins file with the fields below. Use the exact tarball
  SHA-256 from the authenticated manifest.

```json
{
  "version": "X.Y.Z",
  "arch": "x86_64",
  "sha256": "<64 lowercase hexadecimal digits>"
}
```

## Build offline

Set `tag` to the exact release tag. Put the tarball, manifest, and bundle in
one trusted directory with their original filenames. Set `downloads` to
its absolute path and `cosign` to the absolute path of the pinned executable
named `cosign`. Run this check from the tagged checkout before selecting an
output, even if Nix has already built it. Use Python 3.11 or newer with
`cryptography` on the machine running the check.

```sh
PATH="$(dirname "$cosign"):$PATH" sh scripts/install-release.sh \
    --verify-only "$tag" "$downloads" tar
```

Stop if verification fails. It checks the exact tag and workflow identity,
then matches the certificate's full source commit to the signed manifest.
The tagged installer's expiry policy applies even when you verify offline.
Selecting a cached Nix output does not repeat these checks.

Set `nixpkgs_tree`, `release_pins`, `archive`, `manifest`, and `bundle` to
absolute paths. Use a sandbox-enabled Nix daemon. Provision the pinned
build dependencies first; `nix-build --dry-run` with these inputs lists
missing store paths. Keep the inputs rooted before going offline.

```sh
nix-build packaging/nix/default.nix \
    --option sandbox true --option sandbox-fallback false \
    --option substitute false --option builders '' --no-out-link \
    --argstr nixpkgsPath "$nixpkgs_tree" --argstr releasePins "$release_pins" \
    --argstr archive "$archive" --argstr manifest "$manifest" \
    --argstr bundle "$bundle" --argstr cosignBinary "$cosign"
```

Nix checks the archive hash and the Cosign hash. Inside the sandbox the
recipe copies the package, manifest, and bundle under their fixed names
into a private directory. The tagged installer verifies that copy before
anything unpacks it. The installer checks that the private scratch path
cannot be replaced by another user. Executables must be allowed there.
The recipe does not need the host's `/var/tmp`, patch Cosign, or fall back
on another verifier.

## Verify in a guest

Real signed-input qualification is pending until a signed release is
public. After publication, start a disposable native x86-64 NixOS guest
with the pinned inputs and no prior Rex Ox outputs. Disconnect networking.
Use Bash, Python 3 with `cryptography`, GNU coreutils, and binutils. Run
from the exact release tag with the published inputs described above:

```sh
scripts/test-nix-package.sh --sigstore "$nixpkgs_tree" "$release_pins" \
    "$archive" "$manifest" "$bundle" "$cosign"
```

The checker verifies the downloaded bytes, builds without substitution or
remote builders, and rebuilds with `--check`. It reports the output path,
NAR hash, and runtime closure. It compares `share/` with the verified tarball,
checks the client ELF interpreter and library search paths, and runs both
wrapped clients with `--version`, an empty `PATH`, and an empty profile.
The client ELFs change for the Nix store. This check does not test desktop
behavior. The x86-64 Cosign executable must run unchanged in the guest and
sandbox. The recipe does not supply an FHS loader for it.

On x86-64 Linux, put the pinned `cosign` on `PATH` and run
`python3 -I -B scripts/test-nix-inputs.py` with Python `cryptography`,
OpenSSL, and OpenSSH. The positive tests use a synthetic
Sigstore authority. Use `scripts/check.sh nix-inputs` to run the same tests
in the release-proof network sandbox. Neither run qualifies a published
release or a Nix build.

## OpenSSH inputs

For an older local input set, provide `signature` and `allowedSigners` in
place of `bundle` and `cosignBinary`. Use a separately trusted, public
allowed-signers file for the `rex-ox-release` principal. Keep its pins and
signer trust separate from production releases. The recipe rejects mixed
inputs and never tries OpenSSH after a Sigstore failure. To check this mode
in a guest, also install OpenSSH and use the six-argument invocation:

```sh
scripts/test-nix-package.sh "$nixpkgs_tree" "$release_pins" \
    "$archive" "$manifest" "$signature" "$trusted_signers"
```

## Rehearse on a NixOS desktop

In GitHub Actions, dispatch **Linux package preview** on a branch and set
**Package check to run on this branch** to `nixos-desktop`. The Ubuntu 24.04
x86-64 job builds a fresh unsigned tarball. It does not restore a build
cache or publish an asset.

To run the same test locally, use a disposable Ubuntu 24.04 x86-64 machine
with no `/nix`, passwordless `sudo`, working KVM, 18 GiB free in
`/var/tmp` and 6 GiB of available memory. Build the x86-64 tarball with
`scripts/package-linux.sh --tar-only` from the same clean checkout. Set
`archive` to the tarball's absolute path, create the dedicated builder,
and run the rehearsal:

```sh
sudo groupadd --system rex-nix-build
sudo useradd --system --gid rex-nix-build --shell /usr/sbin/nologin rex-nix-builder
sudo gpasswd -a rex-nix-builder rex-nix-build
scripts/qualify-nixos.sh --disposable-host --archive "$archive"
```

The script rejects a payload that needs glibc newer than 2.39. It tests
KVM access as the builder through a private device node. It provisions
pinned Nix in an isolated store, fetches the pinned Nixpkgs tree and Rex
Server 1.0.1 fixture, and signs the preview manifest with a disposable
key. That key cannot authorize a release.

The test builds and rebuilds the recipe offline in a fresh NixOS guest.
It checks the launcher, icons, and each client's version and commit, then
launches **Rex Ox** from its desktop entry and `rex-tui` in a terminal.
Both clients must show a command result and a new prompt in `nix-demo` at
API revision 30, first over a Unix socket and then over SSH with strict
host-key checking. The test also checks cancellation and import through
the GTK file chooser portal.

This rehearsal targets one Xfce X11 desktop with software rendering. It
does not qualify a signed release, Wayland, hardware rendering or other
portal interfaces. Read the command output or job log for the result and
guest versions.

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
