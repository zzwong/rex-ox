# Arch Linux binary package

Install both clients with pacman on x86-64 Arch Linux. The local
`rex-ox-bin` package includes the desktop launcher, icons, MIT license
and third-party notices. Obtain a Rex server separately. The recipe
does not install a service, start a server or register an update hook.

## Switch from a tarball

Close both clients. Run `type -a rex-gui rex-tui` to find earlier copies.
For a one-line install, follow [tarball removal](../../docs/releasing.md#remove-a-one-line-tarball-install)
with the original install roots. This keeps your settings. For a manual
install, move your own binaries and launcher out of the way first. A
per-user launcher or executable can take precedence over the package.
If pacman reports a conflict, check the path with `pacman -Qo` and resolve
its ownership before proceeding. Avoid `--overwrite`.

## Build and install

From the repository root, review [PKGBUILD](PKGBUILD). Use an up-to-date
Arch system with `base-devel`, a Vulkan driver for your GPU and GitHub CLI
with `release verify-asset` support. Run makepkg as an ordinary user.

```sh
cd packaging/arch
makepkg -s --verifysource
gh release verify-asset v1.13.0 rex-ox-1.13.0-linux-x86_64.tar.gz --repo zzwong/rex-ox
makepkg -s
sudo pacman -U ./rex-ox-bin-1.13.0-1-x86_64.pkg.tar.zst
pacman -Qkk rex-ox-bin
pacman -Qo /usr/bin/rex-gui /usr/bin/rex-tui
rex-gui --version
rex-tui --version
```

The verification command assumes the default source cache in the build
directory. If you set `SRCDEST`, pass the downloaded archive's path.
Stop on any error. GitHub checks the asset against the immutable release
attestation. The recipe checks its SHA-256 before extraction and keeps
the published binaries intact.

Launch **Rex Ox** from your desktop or use `rex-tui` in a terminal.
Install OpenSSH for SSH hosts. Find the license and notices in
`/usr/share/licenses/rex-ox-bin/`.

## Update, roll back or remove

**About Rex Ox** identifies the system package and directs you to the
package manager. This local package has no update repository. Keep the
previous package file. Close both clients and repeat the build and
`pacman -U` steps with an updated recipe to upgrade. To downgrade, use
`sudo pacman -U` with the saved file. Remove with
`sudo pacman -R rex-ox-bin`. Settings in your home directory stay in place.

## Verification and maintenance

The x86-64 check used two Arch containers with pacman 7.1.0. One built
the packages and a fresh one installed them. The container normally
excludes documentation. The check enabled it for the file audit. With
both release archives verified, makepkg built 1.12.0 and 1.13.0. Pacman
refused to overwrite an unmanaged executable, then installed, upgraded,
downgraded and removed the package with the settings fixture intact.
Each audit found 41 files and no changes. The package owned all of its
files, the shared libraries of both clients resolved, and the installed
1.13.0 desktop entry passed validation. The installed binaries matched
their release archives. Both clients reported `1.13.0 (13ea64c)` after a
clean install and after the upgrade. Launcher and live session checks
were not repeated; they were last run with 1.4.0 on X11 and GNOME
Wayland with Rex Server 1.0.1. Other architectures have no
qualification.

For each new stable release, verify the asset first. Update `pkgver`
and `sha256sums`, reset `pkgrel` to 1 and repeat the checks above in a
clean Arch environment. Increment `pkgrel` for recipe-only revisions.
Before an AUR submission, a maintainer needs to take responsibility for
updates, check the package name and conflicts, and generate and review
`.SRCINFO` with `makepkg --printsrcinfo > .SRCINFO`. Publish the recipe
and metadata together. This repository does not publish to the AUR.
