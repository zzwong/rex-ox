<p align="center">
  <img src="packaging/linux/icons/hicolor/256x256/apps/io.github.zzwong.RexOx.png" width="144" alt="rex-ox logo">
</p>

<h1 align="center">rex-ox</h1>

<p align="center">
  Unofficial Linux clients for <a href="https://www.superlogical.com/rex">Rex</a>, written in Rust.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/forged%20in-Rust-b7410e?style=flat-square&labelColor=262220&logo=rust&logoColor=f0a04b" alt="Forged in Rust">
  <img src="https://img.shields.io/badge/Linux-Wayland%20%C2%B7%20X11-8c3614?style=flat-square&labelColor=262220&logo=linux&logoColor=f0a04b" alt="Linux: Wayland and X11">
  <a href="#compatibility"><img src="https://img.shields.io/badge/Rex%20API-r20%E2%80%93r27-5c3828?style=flat-square&labelColor=262220" alt="Rex API r20–r27"></a>
</p>

[Rex](https://www.superlogical.com/rex) is a terminal multiplexer and workspace whose official client is a Mac app. rex-ox includes two Linux clients in a single Rust workspace:

- `rex-gui` — a desktop app built with GPUI.
- `rex-tui` — a terminal client in the style of `tmux attach`.

Both use `libghostty-vt`. You need a separately obtained Rex server to use either client, but not to build them or check their versions. The clients connect to a server on this machine or over the network.

## Build from source

rex-ox is available as source only. There are no binary packages yet.

Clone the repository:

```sh
git clone https://github.com/zzwong/rex-ox.git
cd rex-ox
```

Install the [Linux development packages and the pinned Rust and Zig toolchains](docs/building.md#building). Then point `ZIG` at the Zig executable, build both clients, and check their versions:

```sh
export ZIG=/absolute/path/to/zig
cargo build --locked -p rex-gui -p rex-tui
./target/debug/rex-gui --version
./target/debug/rex-tui --version
```

This builds both clients without installing them. The [build guide](docs/building.md#install-from-source) also covers installing them on your PATH and adding the desktop launcher.

The clients stay focused on terminal interaction, navigation, and desktop integration. The server owns workspace state, and Rex actions and Lua scripts handle specialized workflows. See [Design and scope](docs/design.md).

## Features on main

This list and the commands below describe `main`. If you build from a tag, read the README and changelog from that tag.

### Workspace and terminal

- View tabs in the toolbar or under their session in the sidebar, with the active tab's panes arranged as cards.
- Split, zoom, or float panes, and drag a pane header onto another pane to split or swap with a drop preview.
- Resize split gaps smoothly with local reflow before the server applies the new size.
- Search scrollback with **Find**, navigate and select with vi keys in copy mode, and display inline images in panes.
- Reopen the last closed pane, tab, or session with **Undo Close**.

### Palette and actions

- Run any command from the command palette, or jump to a session, tab, pane, or program with **Go to Anything**.
- Press the leader key to see the keys that can follow it.
- Use custom actions and key modes from your Rex config in the palette, with their key bindings shown.
- Allow **Remote Control** for a host to run actions from a shell and answer script prompts in the palette.

### Sessions and remote hosts

- Reopen the last host and session on launch, or recover from a failed connection with **Retry**, **Change Host**, and **Edit Host**.
- Browse remote hosts and their sessions in the sidebar, and discover tailnet machines in **Add Remote Host**.
- Review an SSH host's key fingerprint before connecting, and choose which socket **SSH agent** uses.
- Reach a port on a remote server from your machine with **Forward Port**.

### Settings and themes

- Follow your desktop's light and dark appearance, and preview built-in themes live with **Change Theme**.
- Import your theme, colors, and font with **Migrate theme from Ghostty config**.
- Override individual palette colors in the theme editor, and toggle **Use extended theme palette** per appearance.
- Adjust font, weight, opacity, cursor trail, padding, borders, shadows, and icon style in **Settings**, or replace built-in glyphs with custom SVGs.
- Run settings exposed as actions from the command palette. To bind a specific setting value, use [`rex.bind` in `init.lua`](docs/desktop-app.md#settings-from-the-palette-and-keys).

### Notifications and programs

- See program state directly on tabs: a blue dot when it needs you, a red dot on failure, and a green pie for progress.
- Track active programs across the host in the **Activity** panel, and manage tab alerts with **Mark as Unread** and **Mute Tab**.
- Get an in-window toast when a background tab finishes, a desktop notification when the window is unfocused, and a dock count with **Badge Dock icon**.
- View detected harnesses in **Integrations** and inspect saved pane records with **Show Program Resume**.

### Files

- Reuse recent paths per host with **Insert Path** and **Go to Directory**.
- Ctrl+click links in terminal output to open them, and control non-web schemes with **Links that open apps**.
- Open URLs and remote files locally when a server triggers `rex open`.
- Paste screenshots into a pane, and upload or download files in the pane's folder without typing commands.

See [The desktop app](docs/desktop-app.md) for the full feature reference, settings, and server requirements.

## Quick start

Once your Rex server is ready, run the clients from the checkout as shown below. If you installed the clients on your PATH, omit `./target/debug/`.

```sh
./target/debug/rex-gui                       # the host and session last on screen
./target/debug/rex-gui work                  # a session by label, ID, or ID suffix
./target/debug/rex-gui -S rex.example.test   # replace with your server's address
./target/debug/rex-tui                       # the first session, or a new one named main
./target/debug/rex-tui work                   # a session by label, ID, or ID suffix
./target/debug/rex-tui ls                     # list sessions
./target/debug/rex-tui -S rex.example.test    # replace with your server's address
```

With no session named, `rex-gui` opens the host and session that were last on screen. `rex-tui` attaches to a session in the terminal you run it from.

`rex-tui attach work` requires an existing session, `rex-tui create work` creates one, and `rex-tui ls --json` lists session IDs and labels for scripts.

## Essential keys

| Keys | Action |
| --- | --- |
| `ctrl+shift+t` | New tab |
| `ctrl+shift+d`, `ctrl+shift+e` | Split right, split down |
| `ctrl+shift+w` | Close the focused pane |
| `ctrl+alt+shift+t`, `shift+super+t` | Undo Close |
| `ctrl+shift+enter` | Zoom the focused pane, or restore the layout |
| `ctrl+shift+arrows` | Focus the pane in that direction |
| `ctrl+pageup`, `ctrl+pagedown` | Previous or next tab |
| `ctrl+shift+1` to `9` | Go to that tab |
| `ctrl+shift+b` | Show or hide the sidebar |
| `ctrl+shift+f` | Find in the focused pane and its scrollback |
| `ctrl+shift+c`, `ctrl+shift+v` | Copy the selection, paste |
| `ctrl+shift+p` | Command palette |
| `ctrl+shift+k` | Change session; type a name that doesn't exist to create it |
| `ctrl+shift+o` | Go to any session, tab, pane, or program |
| `ctrl+shift+s` | Switch between tabs in the toolbar and tabs in the sidebar |
| `ctrl+shift+space` | Show the keys that can follow, then take one, such as `t` or `2` |
| `ctrl+=`, `ctrl+-`, `ctrl+0` | Bigger, smaller, or default text, as in other terminals |

Most workspace shortcuts use `ctrl+shift`, so plain `ctrl` keys pass through to the terminal except for tab navigation and the text-size keys. Keys reach Rex as physical keys on any keyboard layout. `rex-tui` instead defaults to the `ctrl+]` prefix; see [Prefix keys](docs/terminal-client.md#prefix-keys).

## Compatibility

Both clients are tested with **Rex Server 1.0.1** from the stable channel. By default, rex-ox offers Rex API revisions **r20** to **r27** and uses **r27** with that server. Other builds negotiate the highest revision they share with rex-ox. Some features need more than the floor: Move Tab to New Window needs r22, file upload and download need r23, Program Resume needs r24, and `rex open` needs r25. On r27, a Program Resume lookup can identify a detected program. [Rex API compatibility](docs/rex-api-compatibility.md) records what each revision changes and which server builds were tested.

The desktop client runs on Wayland and X11. The terminal client does not need a desktop. See the [build guide](docs/building.md) for Linux build prerequisites, local checks, and optional testing.

## Documentation

- [Design and scope](docs/design.md)
- [The desktop app](docs/desktop-app.md)
- [The terminal client](docs/terminal-client.md)
- [Installing and building](docs/building.md)
- [Protocol](docs/protocol.md)
- [Rex API compatibility](docs/rex-api-compatibility.md)
- [Releasing](docs/releasing.md)
- [The lab kit](docs/lab.md)
- [Client scripts](docs/client-scripts.md)
- [Terminal rendering](docs/terminal-rendering.md)
- [Property tests](docs/property-tests.md)
- [Changelog](CHANGELOG.md)
- [Contributing](CONTRIBUTING.md)
- [Security policy](SECURITY.md)

## License

rex-ox is MIT-licensed; see [LICENSE](LICENSE). The vendored GPUI crates include their Apache-2.0 licence files. The vendored AccessKit bridge has no root licence file; the Linux package notices include the Apache-2.0 text and its source attributions. See [Linux package notices](docs/package-notices.md) for third-party terms and remaining redistribution blockers.

rex-ox is an unofficial client, not affiliated with or endorsed by Superlogical, the makers of Rex.
