# Build the Arch package

The `rex-ox` package lets `pacman` install, upgrade and remove both Rex
clients on x86-64 Arch Linux. It uses the same binaries, desktop entry,
eight hicolor icons, docs and licences (including any notices shipped in
the archive) as the tested release tarball. It does not build from source,
install a server, or set up an update repository.

This is a local packaging recipe, not a public binary package. It pins a
pre-launch 0.1.11 build that was never published. `makepkg --verifysource`
fails until the recipe is repinned to a release with binaries. No public
release has binaries yet. Repin and qualify the recipe as described below.
Review the [package notices](../../docs/package-notices.md) and update the
licence field for that payload before redistribution.

## Build with local inputs

Copy the recipe to a writable directory. Put the exact qualified x86-64
tarball and its matching `SHA256SUMS` next to the PKGBUILD. For a future
public binary release, get both files from that release page; `makepkg`
uses only your local copies and needs no GitHub credentials. If you don't
have both inputs, [build the clients from source](../../docs/building.md#building)
instead.

On an up-to-date x86-64 Arch system with `base-devel`, run these commands as
a regular user. Both the tarball and the manifest must match the recipe's
pinned `sha256sums`, and the manifest must describe the tarball exactly.
They are checksums, not release signatures.

```sh
makepkg --verifysource
makepkg --syncdeps
```

The default output is `rex-ox-X.Y.Z-1-x86_64.pkg.tar.zst`. Here `X.Y.Z` is
the release being packaged and `A.B.C` is the previous release. To qualify
the package, use a disposable Arch guest. Build vA.B.C in a separate directory
using its two assets and the recipe update steps below. Check each install
before moving to the next line. Use the full path to each package if you
built them outside the guest's working directory. In the official Arch
container image, remove `usr/share/doc/*` from `NoExtract` in the guest's
`/etc/pacman.conf` before installing so you can check ownership of the docs.

```sh
sudo pacman -U ./rex-ox-A.B.C-1-x86_64.pkg.tar.zst
rex-gui --version && rex-tui --version
sudo pacman -U ./rex-ox-X.Y.Z-1-x86_64.pkg.tar.zst
rex-gui --version && rex-tui --version
pacman -Qkk rex-ox
pacman -Ql rex-ox
sudo pacman -R rex-ox
```

The versions should be `A.B.C` and then `X.Y.Z`. Both binaries should be
owned by `rex-ox` under `/usr/bin`, with the desktop entry, icons, docs and
licences under `/usr/share`. After removal, the package and its files should
be gone. `pacman -R` leaves dependencies, package caches and any user files
alone. If you also installed the tarball into your home directory, a copy
there can take precedence over the packaged binary or launcher.

For the desktop, install a Vulkan driver for your GPU (or a software
Vulkan driver) if your system does not already have one. The container
check does not test a compositor or a server connection.

## Update the recipe

1. In a fresh build directory, download the two x86-64 assets for the new
   tag. Compare the single-line manifest to the archive before updating
   either pinned checksum:
   `sha256sum -- rex-ox-X.Y.Z-linux-x86_64.tar.gz | cmp - SHA256SUMS`.
2. Set `pkgver` to `X.Y.Z` and reset `pkgrel` to `1`. Replace `sha256sums`
   with the digests of the tarball and `SHA256SUMS`, in that order. For a
   recipe-only change at the same release version, increment `pkgrel`.
3. Check `readelf -d` and `readelf --version-info` on both release binaries.
   Review the Arch providers for linked libraries, as well as libraries
   and tools that the GUI loads at runtime. Repeat the guest checks.
