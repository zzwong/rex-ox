# Build the Arch package

The `rex-ox` package lets `pacman` install, upgrade and remove both Rex
clients on x86-64 Arch Linux. It uses the same binaries, desktop entry,
eight hicolor icons, docs and licences (including any notices shipped in
the archive) as the tested release tarball. It does not build from source,
install a server, or set up an update repository.

The **Linux release candidate** workflow does not build an Arch package.
The recipe still pins an unpublished `0.1.11` build. Before using it with
release assets, [update its pins](#update-the-recipe), check the
[package notices](../../docs/package-notices.md) and review the licence
field for the selected payload.

## Build with local inputs

Copy the recipe to a writable directory. If the release lists the x86-64
tarball, signed manifest and bundle, follow
[Verify a Sigstore release offline](../../docs/releasing.md#verify-a-sigstore-release-offline)
before using the tarball. Put the verified tarball and its matching
`SHA256SUMS` next to the `PKGBUILD`. `makepkg` uses the local copies and
needs no GitHub credentials. If the inputs are missing,
[build the clients from source](../../docs/building.md#building) instead.

On an up-to-date x86-64 Arch system with `base-devel`, run these commands as
a regular user. The tarball and `SHA256SUMS` must match the recipe's
pinned `sha256sums`. This checks the local copies and does not verify
release signatures.

```sh
makepkg --verifysource
makepkg --syncdeps
```

The default output is `rex-ox-X.Y.Z-1-x86_64.pkg.tar.zst`. Here `X.Y.Z` is
the release being packaged and `A.B.C` is the previous release. To qualify
the package, use a disposable Arch guest. Build `vA.B.C` in a separate
directory using verified inputs and the recipe update steps below. If no
older binary release is available, skip the first install and its version
check. Check fresh install and removal, and leave upgrade qualification
pending. Check each install before moving to the next line. Use the full
path to each package if you built them outside the guest's working
directory. In the official Arch container image, remove `usr/share/doc/*`
from `NoExtract` in the guest's `/etc/pacman.conf` before installing so
you can check ownership of the docs.

```sh
sudo pacman -U ./rex-ox-A.B.C-1-x86_64.pkg.tar.zst
rex-gui --version && rex-tui --version
sudo pacman -U ./rex-ox-X.Y.Z-1-x86_64.pkg.tar.zst
rex-gui --version && rex-tui --version
pacman -Qkk rex-ox
pacman -Ql rex-ox
sudo pacman -R rex-ox
```

Check that the version matches the installed package at each step. The
`rex-ox` package should own both binaries under `/usr/bin` and the desktop
entry, icons, docs and licences under `/usr/share`. After removal, the
package and its files should be gone. `pacman -R` leaves dependencies,
package caches and any user files alone. If you also installed the
tarball into your home directory, a copy there can take precedence over
the packaged binary or launcher.

For the desktop, install a Vulkan driver for your GPU (or a software
Vulkan driver) if your system does not already have one. The container
check does not test a compositor or a server connection.

## Update the recipe

1. Download and verify the new x86-64 tarball as above. If the release
   lists its `SHA256SUMS`, check the single-line checksum file before
   updating the pins:
   `sha256sum -- rex-ox-X.Y.Z-linux-x86_64.tar.gz | cmp - SHA256SUMS`.
2. Set `pkgver` to `X.Y.Z` and reset `pkgrel` to `1`. Replace `sha256sums`
   with the digests of the tarball and `SHA256SUMS`, in that order. For a
   recipe-only change at the same release version, increment `pkgrel`.
3. Check `readelf -d` and `readelf --version-info` on both release binaries.
   Review the Arch providers for linked libraries, as well as libraries
   and tools that the GUI loads at runtime. Repeat the guest checks.
