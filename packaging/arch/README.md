# Build the Arch package

The `rex-ox` package lets `pacman` install, upgrade and remove both Rex
clients on x86-64 Arch Linux. It uses the same binaries, desktop entry,
eight hicolor icons, docs and licences (including any notices shipped in
the archive) as the tested release tarball. It does not build from source,
install a server, or set up an update repository.

The recipe is pinned to v0.1.11 and its `license` field records only the app's
MIT licence. Review the effective terms for the next tarball and the
[open redistribution blockers](../../docs/package-notices.md) before updating
that field or redistributing an Arch package.

## Download and build

From the checkout root, copy the recipe to a writable build directory. Sign
in to `gh` with access to the private repository. Download both files next
to the PKGBUILD; `makepkg` uses local files, not GitHub credentials.

```sh
build_dir=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-arch.XXXXXXXX")
cp packaging/arch/PKGBUILD "$build_dir/"
gh release download v0.1.11 --repo zzwong/rex-ox --dir "$build_dir" \
    --pattern rex-ox-0.1.11-linux-x86_64.tar.gz --pattern SHA256SUMS
```

On an up-to-date x86-64 Arch system with `base-devel`, run these commands as
a regular user. Both the tarball and the manifest must match the recipe's
pinned `sha256sums`, and the manifest must describe the tarball exactly.
They are checksums, not release signatures.

```sh
cd "$build_dir"
makepkg --verifysource
makepkg --syncdeps
```

The default output is `rex-ox-0.1.11-1-x86_64.pkg.tar.zst`. To qualify the
package, use a disposable Arch guest. Build v0.1.10 in a separate directory
using its two assets and the recipe update steps below. Check each install
before moving to the next line. Use the full path to each package if you
built them outside the guest's working directory. In the official Arch
container image, remove `usr/share/doc/*` from `NoExtract` in the guest's
`/etc/pacman.conf` before installing so you can check ownership of the docs.

```sh
sudo pacman -U ./rex-ox-0.1.10-1-x86_64.pkg.tar.zst
rex-gui --version && rex-tui --version
sudo pacman -U ./rex-ox-0.1.11-1-x86_64.pkg.tar.zst
rex-gui --version && rex-tui --version
pacman -Qkk rex-ox
pacman -Ql rex-ox
sudo pacman -R rex-ox
```

The versions should be `0.1.10` and then `0.1.11`. Both binaries should be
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
