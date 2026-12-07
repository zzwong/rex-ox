<p align="center">
  <img src="packaging/linux/icons/hicolor/256x256/apps/io.github.zzwong.RexOx.png" width="144" alt="rex-ox logo">
</p>

<h1 align="center">rex-ox</h1>

![Rex Ox with a session sidebar and three terminal panes](docs/images/hero.png)

<p align="center">
  Unofficial Linux clients for <a href="https://www.superlogical.com/rex">Rex</a>, written in Rust.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/forged%20in-Rust-b7410e?style=flat-square&labelColor=262220&logo=rust&logoColor=f0a04b" alt="Forged in Rust">
  <img src="https://img.shields.io/badge/Linux-Wayland%20%C2%B7%20X11-8c3614?style=flat-square&labelColor=262220&logo=linux&logoColor=f0a04b" alt="Linux: Wayland and X11">
  <a href="#compatibility"><img src="https://img.shields.io/badge/Rex%20API-r20%E2%80%93r30-5c3828?style=flat-square&labelColor=262220" alt="Rex API r20–r30"></a>
</p>

[Rex](https://www.superlogical.com/rex) is a terminal multiplexer and workspace whose official client is a Mac app. rex-ox includes two Linux clients in a single Rust workspace:

- **Rex Ox** (`rex-gui`): a desktop app built with GPUI for Wayland and X11.
- `rex-tui`: a terminal client in the style of `tmux attach`.

Both use Ghostty's terminal emulation library (`libghostty-vt`). You need a separately obtained Rex server to use either client, but not to build them or check their versions. The clients connect to a server on this machine or over the network.

## Features

These features describe the `main` branch.

![A pane splits, then the command palette switches sessions](docs/images/clip-a.webp)

### Gallery

![The Rex Ox command palette over a workspace](docs/images/palette.png)

![The Themes page in Rex Ox Settings](docs/images/settings.png)

![rex-tui showing three terminal panes and its status line](docs/images/tui.png)

### Desktop app (`rex-gui`)

**Workspace and terminal**

- View tabs in the toolbar or under their session in the sidebar, with the active tab's panes arranged as cards, and filter sidebar tabs with **Focus Tab Filter**.
- Split, zoom, float, or rebalance panes (**Balance Splits**), drag a pane header onto another pane to split or swap with a drop preview, move panes across tabs (**Move Pane to Tab…**, **Move Pane to New Tab**), or minimize floating panes (**Minimize Floating Window**).
- Float a whole tab with **Float Tab**, or pop a tab out into its own window with **Show Tab in Its Own Window** or **Move Tab to New Window**.
- Resize split gaps smoothly with local reflow before the server applies the new size, and zoom panes or toggle the sidebar with trackpad gestures.
- Search scrollback with **Find**, navigate and select with vi keys in copy mode, step through history with **Navigate Back**, **Navigate Forward**, **Jump to Previous Prompt**, and **Jump to Next Prompt**, and display inline images in panes.
- Reopen the last closed pane, tab, or session with **Undo Close**.

**Palette and actions**

- Run any command from the **Command Palette**, or jump to a session, tab, pane, or program with **Go to Anything…**.
- Press **Leader Key** to see the keys that can follow it.
- Use custom actions and key modes from your Rex config in the palette, with their key bindings shown, and reload `init.lua` with **Reload Config**.
- Turn on **Remote Control** and enable **Allow remote control** for the connected host to run actions from a shell; enable **Allow script questions** per host to answer script prompts in the palette.

**Sessions and remote hosts**

- Raise an eligible open workspace on relaunch, or try the last eligible host and session by default ([Launching and session restore](docs/desktop-app.md#launching-and-session-restore)), and recover from a failed connection with **Retry**, **Change Host**, **Edit Host**, or **Review Host Key**.
- Browse, connect, disconnect, and switch remote hosts in the sidebar, discover machines on your Tailscale network in **Add Remote Host**, and restart a local server with **Restart Server…**.
- Review an SSH host's key fingerprint before connecting, choose which socket **SSH agent** uses, and reach a remote port locally with **Forward Port…**.
- Pair mobile devices with **Pair Device with QR Code…**, inspect connection receipts in **Rex Ox Diagnostics**, or walk through setup with **Open Onboarding Session**.

**Settings and themes**

- Follow your desktop's light and dark appearance or switch modes with **Switch Appearance Mode**, and preview built-in themes live with **Change Theme**.
- Import your theme, colors, and font with **Migrate theme from Ghostty config**, or import a Ghostty or iTerm (`.itermcolors`) file with **Import Theme File…**.
- Override individual palette colors in the theme editor, and toggle **Use extended theme palette** per appearance.
- Adjust font, **Weight**, opacity, cursor trail, padding, borders, shadows, and icon style in **Settings**, or replace built-in glyphs with custom SVGs.
- Run settings exposed as actions from the command palette, rebind keys or fixed setting values in **Settings > Shortcuts** (**Change Shortcut**), or use [`rex.bind` in `init.lua`](docs/desktop-app.md#settings-from-the-palette-and-keys) for custom values and step adjustments.

**Notifications and programs**

- See program state on tabs: pulsing dots while working, a blue dot when a program needs you or finishes unread, a red dot on failure, and a green pie for progress.
- Track active programs across the host in **Activity**, and manage tab alerts with **Mark as Unread** and **Mute Tab**.
- Get an in-window toast when a background tab finishes, a desktop notification when the window is unfocused, and a dock count with **Badge Dock icon**.
- View detected coding agents and toggle **Integrate with available agents** in **Settings > Integrations** (or run **Install Rex for Agents** from the command palette), and inspect saved pane records with **Show Program Resume**.

**Files**

- Reuse recent paths per host with **Insert Path…** and **Go to Directory…**.
- Upload local files through the terminal channel and type their remote paths with **Insert File…**, or drop up to 16 files onto a pane.
- Paste screenshots into a pane, and upload or download files in the pane's folder without typing commands (filesystem transfer).
- Ctrl+click links in terminal output to open them (automatically forwarding HTTP(S) loopback links on remote non-Unix connections that support forwarding), and control non-web schemes with **Links that open apps**.
- Open URLs and remote files locally when a Rex terminal requests `rex open`, with approval where required.

### Terminal client (`rex-tui`)

- Attach to local or remote Rex sessions in a Linux terminal without a desktop environment, using a configurable prefix key (default Ctrl+]).
- Split, resize, swap, and rebalance tiled panes, open, move, and resize floating shells from the keyboard, revisit panes across tabs and sessions, and restore closed panes, windows, or sessions with **Undo close**.
- Search sessions, windows, and panes, jump to active programs in the **Activity** picker, switch saved hosts, and search or copy scrollback in keyboard copy mode.
- Forward remote ports, upload and download files or folders with confirmation and progress, review `rex open` links and files, answer script questions, and inspect **Program Resume** records.

See [The desktop app](docs/desktop-app.md) and [The terminal client](docs/terminal-client.md) for the full feature references, settings, and server requirements.

## Build from source

The first public release (`1.0.0`) is source only. There are no binary packages yet.

To build `main`:

```sh
git clone https://github.com/zzwong/rex-ox.git
cd rex-ox
```

To build `1.0.0`, check out the `v1.0.0` tag (or export its source archive as in [Build from an archive](docs/building.md#build-from-an-archive)):

```sh
git checkout v1.0.0
```

Install the [Linux development packages and the pinned Rust and Zig toolchains](docs/building.md#building). Then point `ZIG` at the Zig executable, build both clients, and check that `--version` prints the workspace version from `Cargo.toml` and the short commit hash for the commit or tag you checked out:

```sh
export ZIG=/absolute/path/to/zig
cargo build --locked -p rex-gui -p rex-tui
./target/debug/rex-gui --version
./target/debug/rex-tui --version
```

This builds both clients without installing them. The [build guide](docs/building.md#install-from-source) also covers installing them on your `PATH` and adding the desktop launcher.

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

Both clients are tested with **Rex Server 1.0.1** from the stable channel. By default, rex-ox offers Rex API revisions **r20** to **r30** and uses **r30** with that server, which supports r0 through r31. Other builds negotiate the highest revision they share with rex-ox. Some features need more than the floor: **Move Tab to New Window** needs r22, filesystem upload and download need r23 (terminal-channel uploads such as **Insert File…** and drag-and-drop require r11 and work on all supported revisions), Program Resume needs r24, and `rex open` needs r25. From r27, a Program Resume lookup can identify a detected program. [Rex API compatibility](docs/rex-api-compatibility.md) records what each revision changes and which server builds were tested.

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
