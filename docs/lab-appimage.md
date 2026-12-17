# Portable desktop image qualification

Keep the Linux tarball for portable installs. The x86-64 AppImage
candidate reduced the download by 3,132,425 bytes (8.2%) and put both
clients in one file. It still needed the host graphics stack. Without
FUSE it required extraction on every launch and took longer to show
the session in the comparison below. There is no published AppImage. The
follow-up study on [immutable Linux desktops](lab-immutable-desktops.md)
compares the mounted image with the per-user tarball.

## What ran

The input was the [v1.4.0 Linux release](https://github.com/zzwong/rex-ox/releases/tag/v1.4.0).
GitHub CLI verified the x86-64 tarball using `gh release verify-asset`.
Its SHA-256 was
`3c0cc6013ddae366a510a1e330acc085e9dfb38c3c635864719982b8c81338c9`.
Both clients require glibc 2.39 or newer according to the release
manifest. The candidate supplied no additional libraries. It relies
on the same fonts, XCB, xkbcommon, Wayland, EGL and Vulkan support as
the tarball. A single executable does not extend support to older libc
versions. Other architectures remain untested.

To reproduce the local build, start in an empty directory with
the release archive. Stage both clients, the desktop entry, icons,
license and third-party notices.

```sh
set -e
archive=rex-ox-1.4.0-linux-x86_64.tar.gz
gh release verify-asset v1.4.0 "$archive" --repo zzwong/rex-ox
mkdir -p AppDir/usr
tar -xzf "$archive" -C AppDir/usr --strip-components=1
cp AppDir/usr/share/applications/*.desktop AppDir/
cp AppDir/usr/share/icons/hicolor/256x256/apps/*.png AppDir/
ln -s io.github.zzwong.RexOx.png AppDir/.DirIcon
cat > AppDir/AppRun <<'EOF'
#!/bin/sh
exec "$APPDIR/usr/bin/rex-gui" "$@"
EOF
chmod 755 AppDir/AppRun
```

The experiment used the [type 2 runtime](https://github.com/AppImage/type2-runtime/releases/tag/continuous)
for x86-64, SHA-256
`617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46`.
The continuous download can change. Check the digest before using it.
Place `runtime-x86_64` beside `AppDir`. Build with squashfs-tools 4.6.1:

```sh
set -e
mksquashfs AppDir filesystem -noappend -all-root -processors 4 -comp zstd -Xcompression-level 16
printf '%s  %s\n' 617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46 runtime-x86_64 | sha256sum -c -
cat runtime-x86_64 filesystem > 'Rex Ox.AppImage'
chmod 555 'Rex Ox.AppImage'
sha256sum 'Rex Ox.AppImage'
```

Extracting the filesystem at the runtime's byte length and comparing
`usr` recursively matched every release file for both v1.4.0 and
v1.3.1. The outer image has no project signature. A local checksum
can detect changes to that copy only.

## Desktop checks

Fresh profiles in Arch Linux and Fedora 44 containers connected to
isolated Rex Server 1.0.1 sessions at r31. Each used Xvfb and a nested
GNOME Wayland desktop. The containers had no FUSE device. The image
and its parent directory were read-only and both names contained spaces.

- Normal startup without FUSE failed. Running
  `./Rex\ Ox.AppImage --appimage-extract-and-run` worked on both
  desktops. This needs writable temporary storage that permits execution.
  A separate mount attempt on the host returned a permission error.
  Mounted startup and performance remain unqualified.
- Fontconfig resolved a monospace font on each distribution. The GUI
  displayed shell output, sent typed text and clipboard paste, composed
  `é` with Compose and passed a Ctrl+click URL to the lab's opener log
  on all four runs. The lab did not launch a browser.
- On both distributions, **Insert File…** inserted the uploaded path
  from a private portal fixture on X11. On GNOME Wayland the native
  chooser opened, selected the test file and inserted its path after
  **Insert**.
- A separate Arch X11 probe with IBus registered as the X input method
  sent Ctrl+Shift+U and `00e9` to a terminal running `cat`. Both the
  unpacked release and the image sent key data instead of committing
  `é`. The private IBus portal also reported a startup failure. Compose
  passed, but this run cannot qualify an input method service.
- Neither distribution gained a desktop entry in the fresh user profile.
  **About Rex Ox** showed **Unknown** and directed the user to the
  original install method. The tarball self-updater was unavailable.

The image entry point launches the GUI only. For `rex-tui` on your
`PATH`, use the [regular install](../README.md#install). The image
does not register commands or install a Rex server. To replace a local
test image, close the client, keep the old file and launch the new one.
Switching back from the v1.4.0 file to the v1.3.1 file returned the
earlier version with `--version`. This checked executable selection,
not settings compatibility after a downgrade.

## Startup comparison

The baseline launches the unpacked tarball. The candidate extracts
and runs the image each time. Both used the same Arch container,
Xvfb display, software rendering, isolated session and client profile.
Each of three rounds ran tarball, image, image, tarball. Each launch
started a new process and closed the previous window first. Caches
were not flushed.

| Measurement | Tarball | Image |
| --- | ---: | ---: |
| Download, bytes | 38,434,305 | 35,301,880 |
| First visible session marker, ms | 360 (258–773) | 512 (452–762) |
| Through confirmed shell output, ms | 738 (632–1,149) | 899 (832–1,120) |

Times are medians and ranges for six launches per format. Timing began
before `podman exec`. The shell drew a red background on its first line.
The driver polled the X11 root window every 5 ms for the colored pixels,
focused the workspace, typed a numbered echo command and checked for
the corresponding line in the server capture. All 12 commands matched.
The second measurement includes input injection and capture polling.
Neither includes download time, the one-time tarball unpack or physical
display latency. The ranges overlap. These results apply only to the
extraction path.

## What would change the decision

Revisit publication if a mounted image proves useful across distributions
and there is a verified replacement and rollback path. Qualify input
composition with a working input method service. A release would also need
a pinned runtime with license review, signed manifest coverage for the
complete image and repeatable checks for mounted and extracted launches.
The current release process and update channels stay unchanged.
