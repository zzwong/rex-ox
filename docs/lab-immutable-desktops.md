# Portable installs on immutable Linux desktops

Keep the per-user tarball from the one-line installer. The mounted AppImage
candidate worked with FUSE on the Fedora Silverblue image, but it launched
more slowly and added a FUSE dependency. The tarball provides the desktop
entry, both clients, updates and offline rollback without a system package.
The AppImage provided none of those and had no project signature. There is
no published AppImage.

## What ran

The image was the official Fedora Silverblue 44 OCI image,
`quay.io/fedora/fedora-silverblue:44`, on native x86-64. Its amd64 manifest
digest was
`sha256:08617b81241199fcbaf37976f7183e87bc85c5c29c3047dfb3cd160a4f227b27`,
its image ID was `c0f6d42189e3a0f9e731ae9f7d52349f621d493395c26f9c2b091ea0e7d40ab7`,
its version label was `44.20261217.0`, and its ostree commit label was
`7c9f157742bf8b6ec39a46aae72b622893c364e3ef12a591d6d46d2ca0cfba92`.

No VM ran: the image ran directly under rootless Podman, and QEMU 10.2.2
was available but not used. The container used a read-only root
filesystem, a bind-mounted `/run/ostree-booted`, and no package layering.
Writing to `/usr` failed. The host supplied Xvfb with software rendering
for the timed runs and headless GNOME Shell 50.6 on Wayland for the
launcher checks. The container did not boot an ostree
deployment, run `rpm-ostree` layering, or run GNOME inside the image. It
also did not measure physical display latency. The container started with
`--cap-add SYS_ADMIN`, which a real desktop doesn't need; the FUSE runs
needed it so `fusermount3` could mount. Omitting `/dev/fuse` reproduced a
host without FUSE.

The input was the published v1.5.0 x86-64 tarball. `gh release
verify-asset` verified it against the release, and its SHA-256 was
`283d6a5d659fe95211e9923020c482015e984f0593f728913aa7278b5ab003d4`.
The v1.4.0 tarball for the update comparison passed the same checks with
SHA-256
`3c0cc6013ddae366a510a1e330acc085e9dfb38c3c635864719982b8c81338c9`.
Cosign 3.1.6 verified both signed manifests offline against the trusted
root from the tagged source. The installer also ran with Cosign on `PATH`
for the fresh v1.4.0 install and the v1.5.0 update.

The AppImage candidates for v1.4.0 and v1.5.0 were built from those tarballs
by the [portable image study](lab-appimage.md) procedure. The type 2
runtime SHA-256 was
`617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46` and
squashfs-tools was 4.6.1. Extracted `usr` matched the release `usr`
recursively for both versions. The outer images have no project signature:
`--appimage-signature` and `--appimage-updateinfo` both exited 0 with no
output. The local SHA-256 of the v1.5.0 candidate was
`fc51c4278b7a05e0bf72cd57b95371aedbc74c9b8b8d746f25da04b8fc2b2adb`;
the v1.4.0 candidate was
`f7342639dfe9dc569c29691a874b9f80b22552632581720438231d260531deea`.

## FUSE and mounts

Silverblue 44 provides `/usr/sbin/fusermount3` and `fuse3` 3.18.3 without
`libfuse2`. The type 2 runtime mounted through `fusermount3` when `/dev/fuse`
was present and launched both versions. Without `/dev/fuse`, normal startup
exited 127 with `fuse: device not found, try 'modprobe fuse' first` and
`open dir error: No such file or directory`. Passing
`--appimage-extract-and-run` extracted to writable temporary storage and
started the GUI. A mounted image leaves no desktop entry or mount behind.

## First use and startup

A fresh profile on the same image reached the first shell command in both
clients with each format. Five launches per format and client alternated
order. Timing began before `podman exec`. It ended when the typed shell
command appeared in the server capture. It includes window activation,
input injection and capture polling for the GUI, and PTY startup and
capture polling for the TUI. All 20 commands matched. The table gives
medians and ranges in milliseconds.

| Measurement | Tarball | Mounted AppImage |
| --- | ---: | ---: |
| GUI first visible session marker | 197.5 (183.0–210.0) | 316.9 (313.2–339.0) |
| GUI first usable input | 630.2 (609.5–639.6) | 749.8 (743.9–768.3) |
| TUI first visible session marker | 1057.1 (1040.1–1082.2) | 1117.3 (1093.2–1168.2) |
| TUI first usable input | 1086.9 (1063.2–1121.2) | 1169.7 (1119.2–1194.0) |

The image entry point, `AppRun`, runs `rex-gui` only. The AppImage TUI
numbers used a manual `--appimage-mount` and the embedded
`usr/bin/rex-tui`; they include mount startup, whose median was 46.9 ms
(41.8–75.3). They do not describe a command the image installs.

The tarball install created
`$XDG_DATA_HOME/applications/io.github.zzwong.RexOx.desktop` with an
absolute `Exec` path, eight hicolor icons and links for both clients in
`~/.local/bin`. On GNOME Wayland, `Shell.AppSystem` found the **Rex Ox**
entry. `gio launch` on that entry opened a window, attached to the lab
session and appeared under `io.github.zzwong.RexOx.desktop` in
`Shell.WindowTracker`.

The AppImage left the profile with no desktop entry, no icons and no
commands on `PATH`. Its `.desktop` and icon files stayed inside the image.
`Shell.AppSystem` reported no entry before or after launch, and the mounted
window appeared as `window:1` in `Shell.WindowTracker`. The mounted window
accepted input on both X11 and GNOME Wayland. Running `rex-tui` needed a
manual mount or extraction.

## Signature verification

The tarball, DEB and RPM manifests have Sigstore signatures. Cosign 3.1.6
verified the v1.4.0 and v1.5.0 x86-64 manifests offline, and the installer
reported `Verified OK` while installing v1.4.0 and updating to v1.5.0 with
Cosign on `PATH`. The AppImage candidate had no embedded signature or
update information. The release manifest covers the tarball, not the outer
image. A local checksum detects changes to one copy only.

## Update, rollback and removal

For the tarball, `sh install.sh --update --version v1.5.0` replaced both
clients with 1.5.0 and kept the 1.4.0 release as the rollback target. In a
container with no network, `sh install.sh --rollback` printed `Rolled back
to Rex Ox 1.4.0.` and both clients reported 1.4.0. `sh install.sh
--uninstall` ran with no network. It removed the client links, launcher,
icons and store, kept the client settings, and left no `rex-gui` or
`rex-tui` on `PATH`.

Replacing the AppImage file by hand moved it from 1.4.0 to 1.5.0. Restoring
the saved 1.4.0 file worked offline. This was manual file management: the
image has no update command, launcher or previous-release record. Deleting
the AppImage removed the application and left no mount behind.

## How users discover updates

The project does not host package repositories. This study takes that
decision as given. `rex-gui` checks GitHub release metadata automatically,
and **About Rex Ox** shows the install method and the applicable actions.

| Format | Update owner and discovery | Stale copy | Project repository |
| --- | --- | --- | --- |
| Tarball | The installer and `rex-gui` own the update. **About Rex Ox** offers **Check for updates**, **Install update** and **Use previous version**; the update notice offers **Install update…**. A terminal user runs `install.sh --update` or `--rollback`. | The installer keeps the previous release for `--rollback` and prunes it on a later update. | Not needed. |
| DEB | The system package manager owns the package, but the project publishes no apt repository. `rex-gui` reports a Debian package and offers **Copy update command** for `install.sh --update --package`; the user runs that or installs a newer `.deb` with apt. | The old package stays installed until the user updates it. Rollback uses the package manager and needs an older `.deb` if apt no longer has it. | No project apt repository. |
| RPM | On non-Atomic Fedora, `dnf` owns the package, but the project publishes no dnf repository. `rex-gui` reports an RPM package and offers **Copy update command**; the user runs it or installs a newer `.rpm` with dnf. Fedora Atomic uses the per-user tarball instead. | The old package stays installed until the user updates it. Rollback uses `dnf` and an older `.rpm`. | No project dnf repository or rpm-ostree layer. |
| AppImage | The user owns the file. The client source maps this copy to `Install method: Unknown`, and its notice says "Update Rex Ox the same way you installed it." The user finds releases on GitHub and replaces the file. | Old files stay where the user saved them and launch the old version until removed. Rollback is restoring a saved file. | None. |

The tarball already gives immutable desktops both clients, a launcher,
updates and offline rollback without package layering or a project
repository. The AppImage needs FUSE, exposes only the GUI, has no project
signature or update metadata, and leaves updates and rollback to manual
file handling. Nothing in this check needs distribution-managed packaging
that the project does not provide. Keep the tarball and do not publish the
AppImage. Revisit publication only with a signed artifact, verified
replacement and rollback, desktop and TUI integration, and an update path
that does not depend on manual file replacement.

## Limits

DEB and RPM behavior comes from `scripts/install.sh`, the client source
and the install and release guides; this study did not install a `.deb` or
RPM or run apt or dnf. Only x86-64 was measured. The timed runs used
software rendering on Xvfb. No VM ran: QEMU 10.2.2 was available but not
used, and the results come from a read-only container started with
`--cap-add SYS_ADMIN`, which a real desktop doesn't need. The container
did not boot ostree, run GNOME inside the image, or test rpm-ostree
layering. AArch64 and other immutable distributions were not tested.
