<p align="center">
  <img src="packaging/linux/icons/hicolor/256x256/apps/io.github.zzwong.RexOx.png" width="144" alt="rex-ox logo">
</p>

<h1 align="center">rex-ox</h1>

<p align="center">
  An unofficial Linux desktop app for <a href="https://www.superlogical.com/rex">Rex</a>.
</p>

<!-- package: omit -->

<p align="center">
  <img src="https://img.shields.io/badge/forged%20in-Rust-b7410e?style=flat-square&labelColor=262220&logo=rust&logoColor=f0a04b" alt="Forged in Rust">
  <img src="https://img.shields.io/badge/Linux-Wayland%20%C2%B7%20X11-8c3614?style=flat-square&labelColor=262220&logo=linux&logoColor=f0a04b" alt="Linux: Wayland and X11">
  <a href="#compatibility"><img src="https://img.shields.io/badge/Rex%20API-r20%E2%80%93r75-5c3828?style=flat-square&labelColor=262220" alt="Rex API r20–r75"></a>
</p>

<p align="center">
  <a href="#install"><strong>Install</strong></a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#features">Features</a> ·
  <a href="#gallery">Gallery</a> ·
  <a href="#essential-keys">Essential keys</a> ·
  <a href="#build-from-source">Build from source</a> ·
  <a href="#compatibility">Compatibility</a> ·
  <a href="#documentation">Documentation</a>
</p>

![Rex Ox shows Blood code in Neovim above a timetable job at 64%, with the Rex Program Status Protocol docs open in the right pane](docs/images/hero.png)
*The [Blood](https://blood-lang.org) example reports progress to the sidebar using [Rex’s Program Status Protocol](https://www.superlogical.com/rex/docs/build/program-status). The docs are open in [terminal-browser](https://github.com/zenbu-labs/terminal-browser).*

<!-- /package: omit -->

Rex Ox lets you arrange terminal panes, switch projects from the sidebar and track jobs across local and remote machines. It runs on Wayland and X11 and is built in Rust with GPUI and Ghostty’s terminal emulation library (`libghostty-vt`).

Install [Rex Server](https://www.superlogical.com/rex/docs/linux/installation) separately on each machine where you run your programs. It keeps your sessions running when you disconnect.

## Features

### Desktop app (`rex-gui`)

<!-- package: omit -->

![Rex Ox searches for publish, switches from the metro session to the matching tab in atlas and shows the timetable release reach 100%](docs/images/clip-a.webp)
*Press Ctrl+Shift+O for **Go to Anything…** and type `publish` to jump straight to a tab in another session.*

<!-- /package: omit -->

- Split, zoom, and float panes, or drag a pane to split or swap it.
- Float a tab with **Float Tab**, or pop it out with **Show Tab in Its Own Window**.
- Show or hide a separate terminal with **Toggle Quick Terminal**. Choose its size and toolbar behavior in **Settings > Interface > Quick Terminal Window**.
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
- Pair a mobile device with **Pair Device with QR Code…**, through Tailscale or a pairing link.

<!-- package: omit -->

![Rex Ox and Neovim switch from Tokyo Night to Catppuccin Latte to Gruvbox while the Rex docs follow light and dark mode](docs/images/clip-b.webp)
*Rex Ox follows [Omarchy palettes through Ghostty](docs/desktop-app.md#follow-the-local-ghostty-palette) without reopening the session.*

<!-- /package: omit -->

### Terminal client (`rex-tui`)

The included [terminal client](docs/terminal-client.md) lets you connect to the same sessions without a desktop, including over SSH.

<!-- package: omit -->

### Gallery

| **Command Palette** | Sidebar status popover |
| --- | --- |
| ![The Command Palette lists session, host and tab actions over the editor](docs/images/palette.png) | ![Hovering over publish shows the release at 64% and the program in the other pane](docs/images/popover.png) |
| **Settings > Themes** | **`rex-tui`** |
| ![Ghostty config selected for light and dark modes in Themes](docs/images/settings.png) | ![The terminal client shows the publish tab in atlas with Blood tests in Neovim beside the timetable release and weekday trip counts](docs/images/tui.png) |

<!-- /package: omit -->

See [The desktop app](docs/desktop-app.md) and [The terminal client](docs/terminal-client.md) for the full feature references, settings, and server requirements. See [Accessibility](docs/desktop-app.md#accessibility) for screen reader support, keyboard controls, and reduced motion.

## Install

```sh
curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh
```

This command installs both clients and requires `curl` and `jq`. The installer uses a system package on Ubuntu, Debian, and Fedora on x86-64 and AArch64. It uses a per-user tarball on Fedora Atomic, on other glibc systems, and for older AArch64 releases without a native package. Replace `sh` in the command with `sh -s -- --tarball` to choose a per-user install. The installer checks SHA-256 and verifies the release manifest signature if Cosign 3.1.6 or newer is on `PATH`. It prints the versions of `rex-gui` and `rex-tui` after installation.

A per-user install puts both clients in `~/.local/bin`. If your shell cannot find them, add that directory to `PATH`.

- **Next:** [Start Rex Server and open your first session](#quick-start).
- **Other installs:** [Terminal client only](#terminal-client-only) · [Arch Linux](#arch-linux) · [Manual install](#manual-install) · [Build from source](#build-from-source)
- **Already installed?** [Update or roll back](#update-or-roll-back) · [Remove](#remove)

### Terminal client only

To install only `rex-tui`, pass `--terminal-only`:

```sh
curl -fsSL https://zzwong.github.io/rex-ox/install.sh | sh -s -- --terminal-only
```

The option installs only `rex-tui` per user, on every distribution, with no desktop app, launcher or icons. It needs only glibc 2.39 or newer and libgcc. `--update` keeps the install terminal-only. To add the desktop app, run `--uninstall`, then run the plain install command. Settings are kept.

### Update or roll back

On a tarball install made with the one-line installer, Rex Ox 1.3.0 and later can update itself: open **About Rex Ox** and choose **Check for updates**, then **Install update**. Older versions have no **Install update**; use the terminal command below. See [Update from About Rex Ox](docs/desktop-app.md#update-from-about-rex-ox).

Close both clients before updating from a terminal. If you have both a system package and a tarball, use `--update --package` to update only the package. Plain `--update` gives priority to the tarball at your install roots.

```sh
curl -fsSLo install.sh https://zzwong.github.io/rex-ox/install.sh &&
    sh install.sh --update
```

`--update` installs the latest release, or the one you choose with `--version vX.Y.Z`. It upgrades a system package with `apt` or `dnf`. Use the same package manager to roll back. If the installer does not recognize `--package`, see [Update or roll back a one-line install](docs/releasing.md#update-or-roll-back-a-one-line-install).

For tarball installs, keep `install.sh` and run `sh install.sh --rollback` with the same install roots to switch back offline. Updating a `v1.1.0` or `v1.2.0` exact-tag tarball install moves it to the one-line installer without a previous release to roll back to.

### Remove

Close both clients first. Removal keeps your settings and state, in `~/.config` and `~/.local/state` by default, and leaves a Rex server and its sessions running.

To remove a one-line tarball install, run the installer with `--uninstall` and the same install roots as before. Removal needs no network, but you must download the installer first if you no longer have it:

```sh
curl -fsSLo install.sh https://zzwong.github.io/rex-ox/install.sh &&
    sh install.sh --uninstall
```

See [Remove a one-line tarball install](docs/releasing.md#remove-a-one-line-tarball-install) if you set custom settings or state paths, or if the installer does not list `--uninstall` in `--help`. To remove a system package, run `sudo apt remove rex-ox` on Ubuntu and Debian or `sudo dnf remove rex-ox` on Fedora.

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

## Quick start

### Start a server

Install Rex Server on the machine that runs your sessions, as [Rex's Linux guide](https://www.superlogical.com/rex/docs/linux/installation) shows, then start it and check it answers:

```sh
rex server start
rex version
```

`rex version` prints the server's version, commit and API revision. `rex-gui` and `rex-tui` never start a server. With none running, both report that they could not connect and tell you to run `rex server start`.

### Open a first session

```sh
rex-gui
```

On first launch, **Get started with Rex Ox** opens in an **Onboarding** session. Choose **Continue** to set up, or **Skip for now**.

Press Ctrl+Shift+K for **Change Session…**. Type `metro` and press Enter to open the session or create it if it doesn't exist. Run `echo ready` in a pane.

<details>
<summary>Connect to the same session from a terminal</summary>

In another terminal on the same machine, run `rex-tui attach metro`. You'll see the same pane and its output. Press Ctrl+] then `d` to detach. The desktop session stays open.

</details>

### Connect to another machine

```sh
rex-gui -S rex.example.test    # replace with your server's address
rex-tui -S rex.example.test
```

A bare host name tries HTTPS on port 443, then HTTPS on port 7297, then plain HTTP on port 7297 if both ends are on loopback or Tailscale addresses. `ssh://user@host` reaches the server through SSH, and `http://HOST:PORT` selects plain HTTP on a network you trust. See [Rex's remote access guide](https://www.superlogical.com/rex/docs/linux/remote-access) for the server side and [Launching and connecting](docs/terminal-client.md#launching-and-connecting) for every address form. On a fresh profile, `rex-gui -S HOST` opens its walkthrough in an **Onboarding** session on that server.

### Check the versions

```sh
rex-gui --version    # client version, build commit, libghostty-vt
rex-tui --version
rex version          # server version, commit and API revision
```

Run `rex version` on the server. From another machine that has the `rex` command, add the address: `rex -S rex.example.test version`.

In `rex-gui`, **About Rex Ox** shows the Rex Server version of the host on screen. **Settings > Server** shows the server version, and **Details** adds the negotiated API revision. **Copy Version Info** copies the client and server API ranges and the negotiated revision, such as `Negotiated API r41 (server supports r0–r47)`. In `rex-tui`, press Ctrl+] then `?` to open **Local commands**; its footer shows the server version and negotiated API revision, such as `Rex Server 1.0.1 · API r31`. If the server reports no version, it says `Rex Server version not reported`. Compare the `api:` line of `rex version` with the range under [Compatibility](#compatibility): both clients use the highest revision they share with the server.

### More ways to launch

Run the clients from a source checkout as `./target/debug/rex-gui` and `./target/debug/rex-tui`. Omit the prefix if you installed them on your `PATH`.

```sh
rex-gui                  # raise an eligible workspace, or try the last session
rex-gui work             # a session by label, ID, or ID suffix
rex-gui -S rex.example.test
rex-tui work             # a session by label, ID, or ID suffix
rex-tui ls               # list sessions
rex-tui -S rex.example.test
```

With no arguments or server override, `rex-gui` raises an eligible open workspace on this desktop and profile, or tries the last eligible host and session by default (pass `--new-process` to start a separate process). See [Launching and session restore](docs/desktop-app.md#launching-and-session-restore) for fallback rules and how to turn reopening off. `rex-tui` attaches to a session in the terminal you run it from.

`rex-tui attach work` requires an existing session, `rex-tui create work` creates one, and `rex-tui ls --json` lists session IDs and labels for scripts.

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

Rex Ox runs on Wayland and X11. With stable **Rex Server 1.0.1**, it uses **r31**. Both `rex-gui` and `rex-tui` offer **r20–r75** by default and use the highest revision they share with the server. In testing, 1.1.0-preview.4 selected r69 and 1.1.0-snapshot.3927 selected r75.

[Check the negotiated revision](#check-the-versions) in **Settings > Server > Details**. Some desktop features also depend on the pane type or server policy.

| Minimum API | Desktop feature |
| --- | --- |
| r20 | **Undo Close** and terminal uploads with **Insert File…** or a drop of up to 16 files |
| r22 | **Move Tab to New Window** and **Move Tab to Session…** |
| r23 | **Upload to Pane Folder…** and **Download from Pane…** |
| r24 | **Show Program Resume** |
| r25 | Open links with `rex open` |
| r27 | Identify detected programs in a Program Resume lookup |
| r30 | **Pair Device with QR Code…** on a local server |
| r33 | **Longer undo** requests up to ten minutes to reopen closed tabs and panes |
| r48 | See which host runs a remote pane in its header |
| r51 | [Drop up to 256 files and folders on a remote pane](docs/desktop-app.md#drops-on-a-remote-pane) |
| r55 | Drag from the file browser [into a shell in the same tab](docs/desktop-app.md#dragging-a-path-from-the-file-browser) or [copy a verified local file or a temporary download into another app](docs/file-drag-export.md) |
| r67 | **[Direct terminal connections](docs/rex-api-compatibility.md#guest-terminal-streams)** for remote output, off by default. Input still goes through the workspace server. |
| r69 | [Shortcuts specific to a pane type](docs/rex-api-compatibility.md#block-keys-from-r69) and [file browser copies between hosts](docs/desktop-app.md#copying-to-another-host) |
| r74 | See which tab and pane asked a question when the server identifies both |

See [Rex API compatibility](docs/rex-api-compatibility.md) for tested server builds and revision details. For Linux prerequisites, see [Installing and building](docs/building.md).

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
