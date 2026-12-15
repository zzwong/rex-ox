<p align="center">
  <img src="packaging/linux/icons/hicolor/256x256/apps/io.github.zzwong.RexOx.png" width="144" alt="rex-ox logo">
</p>

<h1 align="center">rex-ox</h1>

<p align="center">
  Unofficial Linux clients for <a href="https://www.superlogical.com/rex">Rex</a>, written in Rust.
</p>

<!-- package: omit -->

<p align="center">
  <img src="https://img.shields.io/badge/forged%20in-Rust-b7410e?style=flat-square&labelColor=262220&logo=rust&logoColor=f0a04b" alt="Forged in Rust">
  <img src="https://img.shields.io/badge/Linux-Wayland%20%C2%B7%20X11-8c3614?style=flat-square&labelColor=262220&logo=linux&logoColor=f0a04b" alt="Linux: Wayland and X11">
  <a href="#compatibility"><img src="https://img.shields.io/badge/Rex%20API-r20%E2%80%93r41-5c3828?style=flat-square&labelColor=262220" alt="Rex API r20–r41"></a>
</p>

<!-- /package: omit -->

<!-- package: omit -->

![Rex Ox with project sessions and a remote build host in the sidebar, Neovim showing Rex Ox tile painting code, a coding agent, and Rex docs in a terminal browser](docs/images/hero.png)

<!-- /package: omit -->

[Rex](https://www.superlogical.com/rex) is a terminal multiplexer and workspace whose official client is a Mac app. rex-ox includes two Linux clients in a single Rust workspace:

- **Rex Ox** (`rex-gui`): a desktop app built with GPUI for Wayland and X11.
- `rex-tui`: a terminal client in the style of `tmux attach`.

Both use Ghostty's terminal emulation library (`libghostty-vt`). You need a separately obtained Rex server to use either client, but not to build them or check their versions. The clients connect to a server on this machine or over the network.

## Features

These features describe this version.

### Desktop app (`rex-gui`)

<!-- package: omit -->

![Rex Ox shows a Rust service with Neovim, a test run and a coding agent, then jumps to a release build on a remote host](docs/images/clip-a.webp)
*Jumping from a local project to a release build on a remote host with **Go to Anything…**.*

<!-- /package: omit -->

- Split, zoom, and float panes, or drag a pane to split or swap it.
- Float a tab with **Float Tab**, or pop it out with **Show Tab in Its Own Window**.
- Search scrollback with **Find**, select with vi keys in copy mode, and view inline images.
- Reopen a closed pane, tab, or session with **Undo Close**.
- Run actions from the **Command Palette**, or jump to a session, tab, pane, or program with **Go to Anything…**.
- Press **Leader Key** to see the keys that can follow it.
- Run custom actions and key modes from `init.lua`, and reload them with **Reload Config**.
- Run actions from a shell with **Remote Control** and per-host permissions.
- Connect to remote hosts with Tailscale discovery and SSH host-key review.
- Reach a remote port locally with **Forward Port…**.
- Follow desktop light and dark appearance and Ghostty or Omarchy palettes.
- Import Ghostty or iTerm themes, and customize fonts and shortcuts in **Settings**.
- Tell programs apart by their colour tiles in tabs, the sidebar, and pane headers.
- See program state on tabs, hover a sidebar tab for its programs' status, track active programs in **Activity**, and get notifications.
- Upload or drop files, paste screenshots, and open links from terminal output.
- Pair a mobile device with **Pair Device with QR Code…**.

<!-- package: omit -->

![Rex Ox, Neovim, and the Omarchy desktop recolor together as the theme changes from Tokyo Night to Catppuccin Latte to Gruvbox](docs/images/clip-b.webp)
*Following an Omarchy desktop theme from Tokyo Night to Catppuccin Latte to Gruvbox.*

<!-- /package: omit -->

### Terminal client (`rex-tui`)

- Attach to local or remote sessions without a desktop, using a configurable prefix key (Ctrl+] by default).
- Arrange tiled and floating panes from the keyboard, and restore closed panes, windows, or sessions with **Undo close**.
- Search sessions, windows, and panes, or find active programs with **Activity**.
- Search and copy scrollback in keyboard copy mode.
- Forward ports, transfer files, review `rex open` requests, and answer script questions.

<!-- package: omit -->

### Gallery

| Command Palette | Sidebar status popover |
| --- | --- |
| ![The Rex Ox Command Palette over Neovim, a test run and a coding agent](docs/images/palette.png) | ![A sidebar tab's status popover in Rex Ox listing a build's nested tasks at 64 percent](docs/images/popover.png) |
| **Settings > Themes** | **`rex-tui`** |
| ![The Themes page in Rex Ox Settings with TokyoNight Night selected](docs/images/settings.png) | ![rex-tui attached to a web project with Neovim on a TSX component beside a dev server's request log](docs/images/tui.png) |

<!-- /package: omit -->

See [The desktop app](docs/desktop-app.md) and [The terminal client](docs/terminal-client.md) for the full feature references, settings, and server requirements. See [Accessibility](docs/desktop-app.md#accessibility) for screen reader support, keyboard controls, and reduced motion.

## Install

```sh
curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh
```

The installer needs `curl` and `jq`. It uses a system package on Ubuntu, Debian, and Fedora on x86-64 and AArch64. It uses a per-user tarball on Fedora Atomic, on other glibc systems, and for older AArch64 releases without a native package. Replace `sh` in the command with `sh -s -- --tarball` to choose a per-user install. The installer checks SHA-256 and verifies the release manifest signature if Cosign 3.1.6 or newer is on `PATH`. It prints the versions of `rex-gui` and `rex-tui` after installation. You also need a Rex server.

### Update or roll back

On a tarball install made with the one-line installer, Rex Ox 1.3.0 and later can update itself: open **About Rex Ox** and choose **Check for updates**, then **Install update**. Older versions have no **Install update**; use the terminal command below. See [Update from About Rex Ox](docs/desktop-app.md#update-from-about-rex-ox).

Close both clients before updating from a terminal. If you have both a system package and a tarball, use `--update --package` to update only the package. Plain `--update` gives priority to the tarball at your install roots.

```sh
curl -fsSLo install.sh https://zzwong.github.io/rex-ox/install.sh &&
    sh install.sh --update
```

`--update` installs the latest release, or the one you choose with `--version vX.Y.Z`. It upgrades a system package with `apt` or `dnf`. Use the same package manager to roll back. If the installer does not recognize `--package`, see [Update or roll back a one-line install](docs/releasing.md#update-or-roll-back-a-one-line-install).

For tarball installs, keep `install.sh` and run `sh install.sh --rollback` with the same install roots to switch back offline. Updating a `v1.1.0` or `v1.2.0` exact-tag tarball install moves it to the one-line installer without a previous release to roll back to.

To remove a one-line tarball install offline, close both clients and run `sh install.sh --uninstall` with the same install roots. See [Remove a one-line tarball install](docs/releasing.md#remove-a-one-line-tarball-install) if you set custom settings or state paths, or if the installer does not list that option in `--help`.

### Arch Linux

On x86-64, [build a local Arch package](packaging/arch/README.md) to manage both clients with pacman. The recipe pins a verified release. There is no project AUR package.

For a per-user tarball, install the runtime libraries and run the one-line installer, which puts both clients in `~/.local/bin`:

```sh
sudo pacman -S --needed curl jq fontconfig libx11 libxcb libxkbcommon libxkbcommon-x11 wayland libglvnd vulkan-icd-loader
curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh
```

Make sure `~/.local/bin` is on your `PATH`. Follow [Update or roll back](#update-or-roll-back) to upgrade.

### Manual install

Download the package for your system from the [latest release](https://github.com/zzwong/rex-ox/releases/latest) and install it with your package manager.

On Ubuntu 24.04 or Debian 13 (x86-64):

```sh
sudo apt install ./rex-ox_X.Y.Z-1_amd64.deb
```

On AArch64, use `rex-ox_X.Y.Z-1_arm64.deb` instead when the release provides it.

On Fedora 44 (x86-64):

```sh
sudo dnf install ./rex-ox-X.Y.Z-1.x86_64.rpm
```

On AArch64, use `rex-ox-X.Y.Z-1.aarch64.rpm` instead when the release provides it.

Replace `X.Y.Z` with the release version. To upgrade, install the newer package the same way. Check [Releases](https://github.com/zzwong/rex-ox/releases) for new versions.

If your system or release has no native package, use a per-user tarball: see [Install a fresh tarball](docs/releasing.md#install-a-fresh-tarball). To check a package's signature before installing it, see [Verify a Sigstore release offline](docs/releasing.md#verify-a-sigstore-release-offline). `v1.0.0` is source only.

## Build from source

To build `main`:

```sh
git clone https://github.com/zzwong/rex-ox.git
cd rex-ox
```

To build a release, check out its exact tag with `git checkout vX.Y.Z` (replace `vX.Y.Z` with the tag), or use [Build from an archive](docs/building.md#build-from-an-archive).

Install the [Linux development packages and the pinned Rust and Zig toolchains](docs/building.md#building). Then point `ZIG` at the Zig executable, build both clients, and check that `--version` prints the workspace version from `Cargo.toml` and the short commit hash for the commit or tag you checked out, followed by the libghostty-vt version:

```sh
export ZIG=/absolute/path/to/zig
cargo build --locked -p rex-gui -p rex-tui
./target/debug/rex-gui --version
./target/debug/rex-tui --version
```

This builds both clients without installing them. The [build guide](docs/building.md#install-from-source) also covers installing them on your `PATH` and adding the desktop launcher.

On x86-64, the [Nix recipe](packaging/nix/README.md) packages a pinned release tarball instead. Update a source or Nix install by rebuilding from a newer checkout.

## Quick start

Once your Rex server is ready, run the clients from the checkout as shown below. If you installed the clients on your `PATH`, omit `./target/debug/`.

```sh
./target/debug/rex-gui                       # raise an eligible workspace, or try the last session
./target/debug/rex-gui work                  # a session by label, ID, or ID suffix
./target/debug/rex-gui -S rex.example.test   # replace with your server's address
./target/debug/rex-tui                       # the first session, or a new one named main
./target/debug/rex-tui work                   # a session by label, ID, or ID suffix
./target/debug/rex-tui ls                     # list sessions
./target/debug/rex-tui -S rex.example.test    # replace with your server's address
```

With no arguments or server override, `rex-gui` raises an eligible open workspace on this desktop and profile, or tries the last eligible host and session by default (pass `--new-process` to start a separate process). See [Launching and session restore](docs/desktop-app.md#launching-and-session-restore) for fallback rules and how to turn reopening off. `rex-tui` attaches to a session in the terminal you run it from.

`rex-tui attach work` requires an existing session, `rex-tui create work` creates one, and `rex-tui ls --json` lists session IDs and labels for scripts.

## Essential keys

| Keys | Action |
| --- | --- |
| Ctrl+Shift+T | **New Tab** |
| Ctrl+Shift+D, Ctrl+Shift+E | **Split Pane Right**, **Split Pane Down** |
| Ctrl+Shift+W | **Close Pane** |
| Ctrl+Alt+Shift+T, Super+Shift+T | **Undo Close** |
| Ctrl+Shift+Enter | **Zoom Pane**, or restore the layout |
| Ctrl+Shift+Arrows | Focus the pane in that direction |
| Ctrl+PageUp, Ctrl+PageDown | **Show Previous Tab** or **Show Next Tab** |
| Ctrl+Shift+1 to 9 | Go to that tab |
| Ctrl+Shift+B | **Toggle Sidebar** |
| Ctrl+Shift+F | **Find** in the focused pane and its scrollback |
| Ctrl+Shift+C, Ctrl+Shift+V | Copy the selection, paste |
| Ctrl+Shift+P | **Command Palette** |
| Ctrl+Shift+K | **Change Session…**; type a name that doesn't exist to create it |
| Ctrl+Shift+O | **Go to Anything…** (session, tab, pane, or program) |
| Ctrl+Shift+S | Switch between tabs in the toolbar and tabs in the sidebar |
| Ctrl+Shift+Space | **Leader Key**; show the keys that can follow, then take one, such as `t` or `2` |
| Ctrl+=, Ctrl+-, Ctrl+0 | Bigger, smaller, or default text, as in other terminals |

Most workspace shortcuts use Ctrl+Shift, so plain Ctrl keys pass through to the terminal except for tab navigation and the text-size keys. Keys reach Rex as physical keys on any keyboard layout. `rex-tui` defaults to the Ctrl+] prefix; see [Prefix keys](docs/terminal-client.md#prefix-keys).

## Compatibility

Both clients are tested with **Rex Server 1.0.1** from the stable channel. By default, rex-ox offers Rex API revisions **r20** to **r41** and uses **r31** with that server, which supports r0 through r31. Rex 1.0.2-preview.3 and 1.0.2-snapshot.3133 support r0 through r41, and rex-ox uses r41 with them. Other builds negotiate the highest revision they share with rex-ox. Some features need more than the floor: **Move Tab to New Window** needs r22, filesystem upload and download need r23 (terminal-channel uploads such as **Insert File…** and drag-and-drop require r11 and work on all supported revisions), Program Resume needs r24, and `rex open` needs r25. From r27, a Program Resume lookup can identify a detected program. [Rex API compatibility](docs/rex-api-compatibility.md) records what each revision changes and which server builds were tested.

The desktop client runs on Wayland and X11. The terminal client does not need a desktop. See [Installing and building](docs/building.md) for Linux build prerequisites and local checks.

## Documentation

### Using and building

- [The desktop app (`rex-gui`)](docs/desktop-app.md)
- [The terminal client (`rex-tui`)](docs/terminal-client.md)
- [Installing and building](docs/building.md)
- [Rex API compatibility](docs/rex-api-compatibility.md)
- [Changelog](CHANGELOG.md)

### Design and contributing

- [Design and scope](docs/design.md)
- [Client architecture](docs/architecture.md)
- [Protocol](docs/protocol.md)
- [Contributing](CONTRIBUTING.md)
- [Security policy](SECURITY.md)

## License

Original rex-ox code is MIT-licensed; see [LICENSE](LICENSE). [Source licence and credits](docs/source-licences.md) identify third-party material and the terms included in this checkout. See [Linux package notices](docs/package-notices.md) for binary distribution.

rex-ox is an unofficial client, not affiliated with or endorsed by Superlogical, the makers of Rex.
