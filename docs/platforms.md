# Windows build investigation

rex-ox ships Linux clients. The smallest candidate for Windows is a
`rex-core` library that attaches over TCP/TLS to an existing Rex server.
The server owns the PTYs and runs the programs. The client receives terminal
data, mirrors it with `libghostty-vt` and sends input and resize requests. That
path requires no local PTY or Rex installation on the client. See
[Design and scope](design.md) and the [wire protocol](protocol.md).

## Build evidence

This inventory reviewed source revision `e496b53f5418` and its lockfile on
`x86_64-unknown-linux-gnu` with `rustc` and Cargo 1.99.1 (`Cargo.lock` has
since changed on this branch). The installed sysroot lacked the libraries
for both `x86_64-pc-windows-gnu` and `x86_64-pc-windows-msvc`. There was no
MinGW compiler or archiver on `PATH`.

The following commands probe the Windows GNU dependency graph. Both exited
101 in the local cache before Cargo could print the tree.

| Command | First diagnostic |
| --- | --- |
| `cargo tree --locked --offline --target x86_64-pc-windows-gnu -p rex-core --depth 2` | `` error: failed to download `schannel v0.1.30` `` |
| `cargo tree --locked --offline --target x86_64-pc-windows-gnu -p rex-gui --depth 2` | `` error: failed to download `accesskit_windows v0.34.0` `` |

The lockfile includes Schannel through `rustls-native-certs` for Windows
certificate roots and AccessKit Windows through `gpui-pre-windows`.

The missing target libraries ruled out running a compiler check in this
review. Without target sysroot libraries, compilation stops in the
dependencies with E0463: the compiler could not find `core` or `std` for the
target. Neither check reached project code. The inventory below comes from
source review. Windows compilation, linking, native tests and a Rex session
attach still need verification.

On Linux, `cargo test --locked --workspace` passed, including the
[loopback TLS fixture](../crates/core/tests/tls_websocket.rs). That fixture
checks both control and data WebSocket upgrades with a private CA and
verifies rejection of an unknown issuer and the wrong hostname.

## What a Windows build needs

- Provision the pinned Rust target libraries, a target C compiler and
  archiver for `aws-lc-sys`, and the complete locked Cargo cache. The
  `aws-lc-rs` provider enables `prebuilt-nasm` for prebuilt assembly objects
  on Windows x86-64 when NASM is not available. Keep GNU and MSVC results
  separate.
- For GNU, `ghostty-vt-sys 0.9.0+ghostty-vt.1.0.1` selects
  `ghostty-vt-1.0.1-x86_64-windows-gnu.zip`. Put the archive in
  `GHOSTTY_RELEASE_DIR` so the build script can verify it against its bundled
  `GHOSTTY.lock`. MSVC defaults to a source build. Its optional reuse of the
  GNU archive requires lld. Clear host `libghostty` overrides, including
  `GHOSTTY_VT_LIB_DIR` and its companion checksum and include variables.
  Cargo's `--offline` covers Cargo itself. Disable networking for the runner
  too, because build scripts can fetch assets.
- On a disposable runner with a fresh target directory, check the packages
  separately. Record the target, toolchain, exit status, first diagnostic
  and its crate or file, and whether each check reached project code.

```sh
cargo check --locked --offline --target x86_64-pc-windows-gnu -p rex-core
cargo check --locked --offline --target x86_64-pc-windows-gnu -p rex-gui
```

## `rex-core`

| Boundary | Source findings |
| --- | --- |
| [Connection and peer identity](../crates/core/src/server.rs) | The same connection function handles TCP/TLS, Tokio's Unix stream and the Unix socket behind an SSH forward. Local discovery uses `REX_RUNTIME_DIR` or `/proc/self` and `/run/user/$UID`. Direct-local identity depends on Unix peer credentials, the inode under `/proc/self/fd` and Linux `SO_COOKIE`. [Control](../crates/core/src/control.rs) binds identity to the connection generation. An SSH forward supplies no direct-local Rex peer identity. |
| [SSH and agent](../crates/core/src/ssh.rs) | OpenSSH forwards between Unix socket paths. The code manages children with `pre_exec`, Linux `PR_SET_PDEATHSIG` and `/proc`, talks to the Unix agent via `SSH_AUTH_SOCK`, and uses Unix socket and file permissions for forwarding and trust. Default remote socket discovery also runs POSIX commands on the server. Using `ssh.exe` alone leaves agent access, child lifetime, forwarding and storage permissions unresolved. |
| [Local file transfer](../crates/core/src/fs_transfer/local.rs) | Extraction and publication use Unix path bytes, metadata, no-follow opens and private staging. Linux `renameat2(RENAME_NOREPLACE)` handles no-clobber publication. The fallback hard-links files and has a check-then-rename race for directories. Windows needs its own no-replace publication and path validation for reparse points, ACLs, case collisions, drive and UNC paths, reserved names and alternate data streams. |
| Other runtime dependencies | [Saved home discovery](../crates/core/src/hosts.rs) assumes XDG state or `$HOME/.local/state`. [Creation and transfer IDs](../crates/core/src/upload.rs) open `/dev/urandom`, which can survive a type check and still fail at runtime. [TCP tunnels](../crates/core/src/tunnel.rs) classify errors with Unix errno values. Unix listeners in unit and integration fixtures also affect all-target and test builds. |

A workable first boundary is the explicit network endpoint. Keep address
parsing and canonical identity shared, including the syntax used for saved
addresses and grants. Dispatch the network endpoint through the existing
WebSocket handshake, TLS validation, message limits and revision
negotiation. Report an unsupported transport for Unix or SSH before any
discovery, connection or child process. The control, data and terminal
mirror path can then be verified independently of local peer trust, SSH,
file transfer and tunnels. A separate entropy change can use the existing
`aws-lc-rs` secure random provider on Windows. Preserve the UUID format
and report entropy failure before sending a mutation.

## `rex-gui` and GPUI

The lockfile pins `gpui-kit 0.13.0` and `gpui-pre-platform 0.3.16`. The
latter selects the published `gpui-pre-windows 0.3.16` backend through
`WindowsPlatform::new(headless)` on Windows. The backend's lockfile entry
includes Win32 bindings and `accesskit_windows`. This review verified the
selection in the cached platform crate; the unvendored Windows backend
itself was absent from the local cache. Earlier notes identify D3D11,
DirectWrite, and `fxc.exe` shader compilation in release builds for that
backend, which still need checking when provisioning the GUI check. The
platform crate enables `windows-manifest`, which makes the vendored
[GPUI build script](../vendor/gpui-pre/build.rs) compile a Windows
resource. Verify those tools as part of provisioning the GUI check. The
platform crate's headless renderer constructor returns `Ok(None)` on
Windows.

The workspace pins the `gpui-base` fork at `eb5a3837a37a` for caret timers
and vendors GPUI core, Linux, WGPU and AT-SPI changes. These patches supply
hooks used by `rex-gui` on Linux, including input dispatch and glyph atlas
behavior. The vendored `gpui-pre-linux` library is gated to Linux and
FreeBSD. The Windows backend selection does not provide those exports.
See the [patch inventory](../patches/README.md).

| Boundary | Source findings |
| --- | --- |
| [Dependencies](../crates/gui/Cargo.toml) and [startup](../crates/gui/src/main.rs) | `rex-gui` directly requires `gpui-pre-linux`, `ashpd`, `zbus` and `rustix` for every target. Startup captures a Wayland activation token and constructs the platform with `gpui_linux::current_platform_with_pane_clipboard`. The locked `ashpd 0.13.13` imports Unix `OsStrExt` in its unconditional `file_path` module. In `rustix 1.1.6`, the `fs` and `process` modules are gated out on Windows. |
| Input, rendering and clipboard | [Key translation](../crates/gui/src/keys.rs) and [terminal dispatch](../crates/gui/src/workspace/terminal_keys.rs) rely on GPUI Linux metadata for XKB keycodes, Shift/AltGr, release and repeat. [Terminal paint](../crates/gui/src/stage/paint.rs) uses the patched glyph atlas scope. [Pane paste](../crates/gui/src/workspace/image_paste/reader.rs) uses the Linux selection reader for bounded asynchronous reads that reject replaced clipboard owners. Windows input, IME, clipboard and accessibility behavior need native interaction tests. |
| Desktop services | [Global shortcuts](../crates/gui/src/global_shortcut/portal.rs), [theme observation](../crates/gui/src/settings_window/theme_portal.rs) and [folder reveal](../crates/gui/src/workspace/file_transfer/folder_reveal.rs) use XDG portals or desktop-specific APIs. `zbus` has Windows transport support. The Linux integration uses [freedesktop notifications](../crates/gui/src/notify.rs) (through the [notification portal](../crates/gui/src/notify/portal.rs) in Flatpak or when no notification daemon is reachable), [Unity launcher badges](../crates/gui/src/badge/publisher.rs), and activation tied to Wayland tokens or X11 timestamps. Missing desktop capabilities need an explicit unavailable state. |
| Private state and local authority | [Settings](../crates/gui/src/settings/persistence.rs) use Unix file permissions and a private replacement under a stable lock. [Server restart](../crates/gui/src/server_restart/target.rs) verifies local identity using `/proc`, Unix socket diagnostics and systemd when applicable. [Local open requests](../crates/gui/src/workspace/open_target.rs) check the Unix peer UID. A Windows GUI would need its own local identity and permissions model before enabling those actions. |

## Follow-up

Record the provisioned baseline before changing code. Baseline verification
takes roughly half a day to one day with the runner ready, with provisioning
time unknown.
If demand and repeatable Windows testing justify a port, the entropy
change is a separate task estimated at under half a day. The remote-only
library is estimated at two to four days once target dependencies build.
Verify it with native loopback control and data tests, including TLS
certificate rejection and unavailable transport cases, before an isolated
Rex attach, input, resize and reconnect exercise. The GUI is a separate
effort likely to take weeks and requires interactive native testing.
