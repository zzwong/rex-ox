# Nix binary recipe

Build both Rex Ox clients on x86-64 Linux. The recipe includes the desktop
entry, icons, documentation, licenses, and third-party notices. It installs
no Rex server. There is no separate Nix release attachment.

## Build

Unpack [Nixpkgs](https://github.com/NixOS/nixpkgs) at the revision in
[`pins.nix`](pins.nix), without a `.git` directory or local edits. Set
`NIXPKGS` to the absolute path to that tree. This is the only recipe
argument. Nix checks the tree against the pinned NAR hash and downloads
the release tarball at the version in `pins.nix`. It checks the SHA-256
of the compressed tarball before unpacking it. You do not need Cosign,
signature files, or `install-release.sh` to build the package.

```sh
out=$(nix-build packaging/nix/default.nix --argstr nixpkgsPath "$NIXPKGS" --no-out-link)
"$out/bin/rex-gui" --version
"$out/bin/rex-tui" --version
```

For desktop use, expose the output through the session's Nix profile. The
launcher finds `rex-gui` on the session's `PATH`. The recipe patches the
client binaries to use libraries from the Nix store. Both clients' wrappers
provide OpenSSH, and the GUI wrapper also provides Fontconfig, GLib/GIO,
and xdg-utils. The host supplies graphics drivers, fonts, and desktop
services such as D-Bus and the desktop portal.

## Update the release pin

After a new release is published, verify that the release workflow for the
exact tag signed its x86-64 manifest. Check that the downloaded compressed
tarball matches the SHA-256 in the manifest's `kind: tar` record. Set `digest`
to that hexadecimal SHA-256 and convert it to Nix's SRI format:

```sh
nix --extra-experimental-features nix-command hash convert --hash-algo sha256 --to sri "$digest"
```

Set `release.version` (without the leading `v`) and `release.hash` in
`pins.nix` together. The pin follows the published release, not the
checkout's version. The build checks the pinned bytes, not the publisher's
signature, so verify the manifest before changing the pin. Build and
select the new Nix output to upgrade. **About Rex Ox** does not update a
Nix store install.
