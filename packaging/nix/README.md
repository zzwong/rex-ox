# Local Nix binary recipe

This recipe targets `x86_64-linux` and takes a local, signed, notice-bearing
release tarball. It packages both clients, the desktop entry, all eight icons,
documentation, and licenses. It installs no Rex server. The repository
provides no default archive pin while the signed release transition is
pending.

The binary recipe reuses the qualified Linux release payload. A source
derivation would need to provision the pinned Rust and Zig toolchains, the
locked Cargo graph including the GPUI Git revision, the already patched
vendored trees, and Ghostty plus its locked Zig dependency closure offline.
It would also need the native build libraries and notice-generation inputs.
The binary recipe needs a smaller input set, and the ELF fixups make its
output a separate build to verify.

## Inputs

- An unpacked Nixpkgs source tree for the revision in [pins.nix](pins.nix).
  The NAR hash is from the [Home Manager 26.05 lock file at a fixed revision](https://github.com/nix-community/home-manager/blob/8427ce843886296bcba163ed3c6ed4368a676362/flake.lock).
  Use the source tree without a `.git` directory or local edits. Evaluation
  imports it by content hash.
- The exact `rex-ox-X.Y.Z-linux-x86_64.tar.gz`, v1 manifest, and detached
  signature obtained locally. Supply an OpenSSH allowed-signers file from a
  separately trusted source for the `rex-ox-release` principal. Never pass a
  private key or credentials. The manifest, signature, and public signer list
  become readable Nix store inputs.
- A local JSON release pin file with the keys shown below. Pin the version,
  target, and lowercase hexadecimal SHA-256 of the exact tarball in the
  authenticated manifest. Keep disposable test signer lists and fixture pins
  separate from approved release inputs.

```json
{
  "version": "X.Y.Z",
  "arch": "x86_64",
  "sha256": "<64 lowercase hexadecimal digits>"
}
```

The build checks the archive against the fixed hash and verifies the signed
manifest against the supplied trust list before the shared payload checker
unpacks anything. Use a qualified archive and disposable signing key for an
offline CI rehearsal. The verifier and signing format are described in
[Rehearse signed release verification](../../docs/releasing.md#rehearse-signed-release-verification).

## Build offline

In a disposable x86-64 Nix guest, preload the pinned Nixpkgs source, archive,
metadata, and the build dependency closure. During fixture preparation, run
`nix-build --dry-run` with the arguments below to identify missing paths.
Provision the build inputs from trusted sources before disconnecting the
guest. Keep the Nix store inputs rooted during the check. The offline test
requires a sandbox-enabled Nix daemon that allows these options. The
recipe keeps the temporary signature copy in the sandbox build directory
and does not need access to the host's `/var/tmp`.

Set the six variables below to the absolute input paths.

```sh
nix-build packaging/nix/default.nix \
    --option sandbox true --option sandbox-fallback false \
    --option substitute false --option builders "" --no-out-link \
    --argstr nixpkgsPath "$nixpkgs_tree" --argstr releasePins "$release_pins" \
    --argstr archive "$archive" --argstr manifest "$manifest" \
    --argstr signature "$signature" --argstr allowedSigners "$trusted_signers"
```

## Verify in a guest

An offline CI guest can run the following check with Bash, Python 3,
OpenSSH, GNU coreutils, and binutils available. Start with a store containing
the build inputs and an empty Rex configuration. Disable guest networking
and leave the installed Rex server outside the guest.

```sh
scripts/test-nix-package.sh "$nixpkgs_tree" "$release_pins" \
    "$archive" "$manifest" "$signature" "$trusted_signers"
```

The checker builds with substitution and remote builders disabled, rebuilds
with `--check`, and records the pins, output path, NAR hash, and closure.
It compares the installed launcher, icons, documentation, and licenses
byte for byte against the verified archive. It checks the store loader and
library paths, then runs both wrapped clients with `--version` and a clean
environment. A tampered archive, invalid signature, unsupported architecture,
or missing archive must fail.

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
through the session's Nix profile.

The NixOS guest supplies graphics drivers, fonts registered with Fontconfig,
the hicolor icon theme, and a desktop session with D-Bus, an appropriate
xdg-desktop-portal backend and URI/file handlers. For Vulkan, use the ICDs
exposed by the host's graphics configuration. The recipe has no dependency
on a host FHS library tree. The desktop rehearsal does not check other
architectures or graphics on non-NixOS hosts.
