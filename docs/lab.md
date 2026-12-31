# The lab kit

`tools/lab/` runs `rex-gui` and `rex-tui` against a Rex server of their own,
headless, so a change can be checked end to end without touching anything
you use yourself. One command, `tools/lab/lab.py NAME COMMAND …`, drives it;
NAME picks a lab, and several can run side by side.

| Piece | For |
| --- | --- |
| `server`, `rex`, `session` | a Rex server on the lab's socket, and the CLI pointed at it |
| `x11` | Xvfb, for `rex-gui` on X11 with software rendering |
| `gnome` | headless GNOME Shell, for `rex-gui` on Wayland |
| `gui` | `rex-gui` on whichever display the lab has |
| `input`, `shot`, `record` | keys, pointer moves and buttons; screenshots and X11 recordings |
| `tui` | `rex-tui` under a pseudo-terminal, with a transcript |
| `smoke` | a click-through of `rex-gui`, one PASS or FAIL per step |
| `desktop_updates.py` | update both tarball clients from a local feed, interrupt a download and roll back offline |
| `gui_transfer.py` | file transfer limits, a lost upload receipt, and a restart during extraction in `rex-gui` |
| `file_drop.py` | native file drops into an unfocused pane, on This Computer and a second lab server |
| `terminal_drop_probe.py` | raw terminal drops, tar copies and interrupted transfers on a private server |
| `text_paste_probe.py` | terminal text drop limits, mode changes, input order and interruption |
| `relay`, `lost-reply` | transport faults and a check for recovery after a lost create reply |
| `pairing_gui.py` | a real pairing through **Pair Device** and **Paired Devices**; needs relay access |
| `multi-host` | one window, two lab servers, host switching, stalled connections, background recovery, pending actions, and a recovery soak |
| `alert_count.py` | desktop notifications, sounds and badge updates for one event across windows, processes and hosts |
| `network_plugin_probe.py` | headless comparison of what a server with network plugins sends at each pinned revision |
| `pane_host_probe.py` | headless check of pane host IDs, host-list reads and change events on two servers |
| `device_policy_probe.py` | headless comparison of what a server sends at each pinned revision before and after a device policy change |
| `ownership_probe.py` | headless check of shared PTY size, focus and Undo Close with two control clients |
| [`focus_report_probe.py`](lab-terminal-focus.md) | headless check of terminal focus reports from pane switches and addressed input |
| [`osc52_probe.py`](lab-osc52.md) | headless check of who receives an OSC 52 clipboard query on a shared pane, plus a TUI check |
| `ownership_close.py` | headless reproduction of the last-tab close interleavings with two control clients |
| `tab_transfer_probe.py` | headless check of tab placement, invalid anchors and moving the only tab between sessions |
| `float_tab_probe.py` | headless check of what a second client sees while a tab's panes move into a float |
| `float_tab_gui.py` | Float Tab from the menu, palette and a shortcut, with an independent reader and reply faults |
| `focus_direction_probe.py` | headless record of where `session.focus_direction` lands across floating panes, wraps and zoom |
| `addressed_key_probe.py` | headless check of keys sent to panes that don't have session focus |
| `ownership_gui.py` | two GUI profiles sharing one session, with paint, PTY, late-reply and Close Tab checks |
| `ownership_tui.py` | `rex-gui` and `rex-tui` sharing one session, with live PTY grid and input checks |
| `shared_host_edit.py` | Settings rejects a stale shared-host save after a delayed list reply |
| `tab_drag_out.py` | tab drag event tracing and drag-to-window qualification on X11 and native GNOME Wayland |
| `float_drag_out.py` | window-local float-header drag events, server bounds and PTY input on X11 and Wayland |
| `presenter_window.py` | live presenter output, window lifetime and resource comparison on X11 and native Wayland |
| `down`, `check` | stop everything; list anything still running |

`lab.py` uses Python's standard library, run with `python3 -I`. The lab is
optional: the [build and local checks](building.md) do not need a fixture,
a compositor, or hardware. Use the lab when you need to check behavior with
an isolated server.

## Rules

- **Never the installed server.** A lab's server listens only on its own
  socket, `rex-run/server.sock`, and reads its own `init.lua`. Every client
  the kit starts gets `-S` with that socket, or the relay's with `--relay`
  (the CLI also gets `--autostart=false`). The selected socket path must
  exist. `gui start --bare` still checks the server socket but omits `-S`.
- **`-S` alone doesn't keep `rex-gui` in the lab.** `rex-gui` also works out
  This Computer's server for itself, for home sync and the Settings window.
  An explicit `-S` selects the attachment, not This Computer, even when
  it names a Unix socket. For This Computer, `rex-gui` tries `REX_SOCKET`
  if it names an unlisted Unix socket (the kit removes it), then
  `$REX_RUNTIME_DIR/server.sock` if `REX_RUNTIME_DIR` is absolute, or
  `/run/user/$UID/rex/server.sock`. `REX_RUNTIME_DIR`, which the kit sets
  to the lab's `rex-run`, keeps that fallback on the lab's own socket.
- **Never your own settings, desktop or agents.** Every process gets a HOME
  and XDG directories inside the lab. The kit drops inherited Rex
  connection overrides, X11 and Wayland connection details, desktop
  session and activation variables, session bus addresses, and SSH,
  GPG, keyring and portal overrides. `REX_RUNTIME_DIR` is the lab's
  `rex-run`, so its server is This Computer. `rex-gui`'s settings are
  `config/rex-gui/settings.json` inside the lab, and the session it reopens
  on launch is in `state/rex-gui/last-session.json`.
  On Xvfb, `rex-gui` gets `XDG_SESSION_TYPE=x11` with no desktop name. On
  headless GNOME, it gets `XDG_SESSION_TYPE=wayland` and
  `XDG_CURRENT_DESKTOP=GNOME`. If a test needs an SSH agent, start a
  separate one on a socket inside the lab and select that socket under
  **Settings > Remote Hosts**. The kit does not inherit `SSH_AUTH_SOCK` or
  `SSH_AGENT_PID`. This is environment isolation, not a sandbox for the
  programs you run. For example, OpenSSH can read the account's SSH config
  and use an `IdentityAgent` specified there. Use an explicit lab config
  when testing SSH connections.
- **Never `/tmp`.** A lab lives at `$TMPDIR/rex-lab/NAME` (`/var/tmp` when
  `TMPDIR` is unset or empty), and the kit refuses a `TMPDIR` under `/tmp`.
  Xvfb still uses `/tmp` for its lock and `/tmp/.X11-unix` for its socket.
- The lab's shells use the caller's PATH. Run only test commands in them.
- **Start and stop only your own lab.** Stop it with `lab.py NAME down`.
  Do not stop another person's lab or any installed server or client.

## Obtain a server fixture (optional)

The lab does not ship or download Rex. For a smoke check with a **current
fixture**, obtain a separate Linux server archive from the Rex distributor.
The channel lists at `https://blob.superlogical.com/api/releases/rex/preview`
(also `snapshot` and `stable`) give the current archives' `downloadUrl` and
`sha256`. Follow redirects when downloading an archive and compare its SHA-256
to the listed value before extracting. Keep the extracted `rex` executable
in scratch and pass its absolute path with `--rex`; never use an installed
binary. If you cannot get a fixture, skip the server-backed checks and report
what you could not run.

For the native package rehearsals, use
`scripts/fetch-linux-smoke-fixture.sh {amd64|arm64} OUTPUT`. It downloads
only the stable 1.0.1 GNU archive for commit
`fd6318a2a8b1aeb29f554dc25d55aaaa8febbdb0`. It checks the archive's SHA-256
before extracting the single regular `rex` member, then checks the
executable's SHA-256 and ELF machine. Give it a new output path inside
private scratch. It does not start Rex or consult the channel lists. Do not
upload the fixture or substitute another build if verification fails.

| Architecture | Archive SHA-256 | Executable SHA-256 |
| --- | --- | --- |
| `amd64` | `5edbd023e837b88cc376b547ac0c8408091930ba61cb941e5b429da1e22a19ac` | `302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f` |
| `arm64` | `8668f9a895c444e18c6df83094e290cdb920c5ae7cbc92eb4d3e12fc10d05cea` | `cfaf772e5aeb287a3ed871efe7cdea42ef73829888110de8047df97567486535` |

For **exact-pin qualification**, use stable 1.0.1 (r28 through r31),
1.0.2-snapshot.3099 (r32 through r39), 1.0.2-snapshot.3126 (r40),
1.0.2-preview.3 and 1.0.2-snapshot.3133 (r41), 1.0.2-snapshot.3317 (r42
through r47), 1.0.2-snapshot.3468 (r48 through r55), 1.1.0-preview.1 and
1.1.0-snapshot.3518 and 1.1.0-snapshot.3555 (r56 and r57),
1.1.0-preview.3 (r65), 1.1.0-snapshot.3750 (r57 through r67),
1.1.0-snapshot.3779 (r67 through r69), 1.1.0-preview.4 (r69),
1.1.0-snapshot.3811 (r69 through r73), 1.1.0-snapshot.3842 (r73 and r74),
1.1.0-snapshot.3905 (r74 and r75),
preview.25 (r24), snapshot.2683 (r25 and the r20 floor), and snapshot.2742
(r26 and r27). Run
stable without a cap to check the default r31 selection, snapshot.3126
without a cap to check its r40 selection, preview.3 and snapshot.3133
without a cap to check their r41 selection, snapshot.3317 without a cap to
check its r47 selection, 1.0.2-snapshot.3416 without a cap to check its r50
selection, and snapshot.2742 without a cap to check its r27 selection.
1.0.2-snapshot.3468 advertises r0–r55; run it without a cap to check that
the clients select r55. 1.1.0-preview.1, 1.1.0-snapshot.3518 and
1.1.0-snapshot.3555 advertise r0–r57; run them without a cap to check that
the clients select r57. Run 1.1.0-preview.3 and 1.1.0-snapshot.3750
without a cap to check their r65 and r67 selections,
1.1.0-snapshot.3779 and 1.1.0-preview.4 to check r69,
1.1.0-snapshot.3811 to check r73, 1.1.0-snapshot.3842 to check r74 and
1.1.0-snapshot.3905 to check r75.
Use explicit caps for lower pins, including r30 on stable.
See [Rex API compatibility](rex-api-compatibility.md) for what those checks
cover.
The channel lists are not a historical index. The stable 1.0.1 Linux x86-64
GNU executable SHA-256 is
`302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f`.
The table below records the Linux x86-64 GNU executables for the r40, r41,
r47, r50, r55, r57, r65 and r67 through r75 pins, and the
[startup qualification fixture table](#qualify-persistent-local-server-startup)
records the other pins. If you cannot obtain and verify an exact build, skip
and report the pinned checks that need it. Do not substitute a current channel
build and report it as qualification.

| Build | Commit | API | Executable SHA-256 |
| --- | --- | ---: | --- |
| `1.0.2-snapshot.3126` | `f6d2c5e3` | 40 | `1d5269661f2ecb7a9734a77afadc85280f4c180ccb5cb4d635a71a51d0fd9030` |
| `1.0.2-preview.3` | `b74a3a36` | 41 | `ef49413cb0a470889ddb3f86c84c966591193909f966046f9fafa1a0e92593bf` |
| `1.0.2-snapshot.3133` | `b745aef6` | 41 | `6ce06cc3d56dc4d03d42f036b3ebe806063ae685c5d192124c0abf9111398f8f` |
| `1.0.2-snapshot.3317` | `78afbd3a` | 47 | `87a20e0d9edfa0f34ebdc731866670a3211b2f5c3c66fb71aa91e53a3281fccb` |
| `1.0.2-snapshot.3416` | `f0eaa2ae` | 50 | `264dc38f3b3438f4d260062eb3126aa22cb356eae22e159d80ef265ca864c694` |
| `1.0.2-snapshot.3468` | `55819dab` | 55 | `9786dd867fad749de2e70900508a49ff1fdc1235a7f58e95362a4231bf3d8d91` |
| `1.1.0-preview.1` | `02a71f8d` | 57 | `c3aed652fedbb66a292985b7e36a5cacc9cb2525688687046015ccda0439c70f` |
| `1.1.0-snapshot.3518` | `73131c72` | 57 | `807815ed5f26f3657737110d781d8c6bf7b6cf9deb7e94e3fe2e5cb1889ce34e` |
| `1.1.0-snapshot.3555` | `93207f86` | 57 | `8b23c932b5e19cbf2909addc65e04686f62f4f4c82c3649f9b724ca409ae5f4c` |
| `1.1.0-preview.3` | `1e625b63` | 65 | `cf817f697b4a8de1238462bb8ca03dbe109e8b8ba1cacca4b5fd1d75f8471bdc` |
| `1.1.0-snapshot.3750` | `031732d5` | 67 | `4541ad6a79e865f6351466e2f016b552616a659b4d77361394bef2fdc8c4fae0` |
| `1.1.0-snapshot.3779` | `7d21151e` | 69 | `5cc2177116232113e7ba316f8ccccc72391ffb94c155b916d76aff3e4a0929a1` |
| `1.1.0-preview.4` | `7d21151e` | 69 | `8c3fb008752d76eaac2a841d5f1154bab4f2d7f4b33bfd299ff605c5c21759a9` |
| `1.1.0-snapshot.3811` | `60f353c2` | 73 | `c7accc3b4a13ba368c887e48937ad37052b9fae63ef89b9b505119df431d33fa` |
| `1.1.0-snapshot.3842` | `9a58183e` | 74 | `3ab5f73853bee5d1d8c5005abfe9a950a56aacdb01a6d4d2ba6c20dee40ee9e2` |
| `1.1.0-snapshot.3905` | `12055c53` | 75 | `92a452f3e059402f12632b7c0b1862db677739b53d94057477045632588140dd` |
| `1.1.0-snapshot.3927` | `0be549e9` | 75 | `e67bc432109e78af54937375d8805ece2192bc0fa42fb33fda34fc3732eb637d` |

The drop probe also uses `1.1.0-snapshot.3555` (`93207f86`) at r57.
Its Linux x86-64 GNU executable SHA-256 is
`8b23c932b5e19cbf2909addc65e04686f62f4f4c82c3649f9b724ca409ae5f4c`.

For matrix commands below, set `REX_FIXTURES` to a directory you choose and
put the verified executables in these version-named subdirectories:

```sh
export REX_FIXTURES=/absolute/path/to/fixtures
```

```text
$REX_FIXTURES/
  1.0.1/rex
  0.1.0-preview.25/rex
  0.1.0-snapshot.2683/rex
  0.1.0-snapshot.2742/rex
  0.1.0-snapshot.2819/rex    # optional, see below
  1.0.2-preview.2/rex
  1.0.2-preview.3/rex
  1.0.2-snapshot.3099/rex
  1.0.2-snapshot.3126/rex
  1.0.2-snapshot.3133/rex
  1.0.2-snapshot.3317/rex
  1.0.2-snapshot.3416/rex
  1.0.2-snapshot.3468/rex
  1.1.0-preview.1/rex
  1.1.0-snapshot.3518/rex
  1.1.0-snapshot.3555/rex
  1.1.0-preview.3/rex
  1.1.0-snapshot.3750/rex
  1.1.0-snapshot.3779/rex
  1.1.0-preview.4/rex
  1.1.0-snapshot.3811/rex
  1.1.0-snapshot.3842/rex
  1.1.0-snapshot.3905/rex
```

Some checks below also use snapshot.2819 (r30) with the client pinned to r20,
r25 or r27. For individual checks you can pass the executable's absolute path
instead.

## Requirements

Python 3.11 or newer; `fc-match` for font preflight warnings; `Xvfb`;
`libX11` and `libXtst` for X11 input; ImageMagick's `import` for X11
screenshots; FFmpeg with `x11grab` and `libx264` for X11 recordings;
Mesa's Vulkan software driver (lavapipe) for `rex-gui` without a GPU. The
standard GUI lab looks for `lvp_icd.<architecture>.json` (Fedora) or
`lvp_icd.json` (Ubuntu 24.04) in `/usr/share/vulkan/icd.d`. If neither is
installed, it leaves driver selection to the system. A window opening does
not prove it used lavapipe. For Wayland runs: `gnome-shell`, `dbus-daemon`,
`gdbus` and `gsettings`.
Installing an extension at startup adds `glib-compile-schemas`.

Bubblewrap (`bwrap`) with unprivileged user and network namespaces is
needed only for `server start` with `--extra-listen`, `--net-plugin` or
`--device-policy`, `network_plugin_probe.py`, `device_policy_probe.py` and
the `alert_count.py tailscale` scenario. `--device-policy` also needs a
bwrap of 0.10 or newer that is not setuid, and a kernel that allows
overlayfs in unprivileged user namespaces, because the server gets its own
copy of `/etc` as an overlay. The kit tries that sandbox first and stops
with bwrap's error if it fails.

## From a clean checkout to a screenshot

Build both clients using the [build guide](building.md#building), then
obtain a [server fixture](#obtain-a-server-fixture-optional). No build cache
is needed. Use a short scratch path so Unix socket names fit. Start with X11;
use [headless GNOME](#wayland) or a physical desktop only if
your check needs it.

```sh
lab_scratch=$(mktemp -d /var/tmp/rex-lab.XXXXXXXX)
export TMPDIR="$lab_scratch"
REX_FIXTURE=/absolute/path/to/fixture/rex
lab() { tools/lab/lab.py demo "$@"; }
lab server start --rex "$REX_FIXTURE"
lab session s1 -- /usr/bin/env 'PS1=lab$ ' /bin/sh -i
lab x11 start                            # picks a free display from :90
lab gui start --bin target/debug/rex-gui --session s1
lab input 'text:echo hello' enter
lab shot first                           # prints $TMPDIR/rex-lab/demo/shots/first.png
```

`gui start` defaults `onboarded` to `true` in the lab's settings if absent, so
the first window doesn't open the onboarding session, which greets the
account by name. `--settings '{"key": value}'` adds settings before the
window opens; to change one later, `gui stop` and start it again.

Pass `--api-revision 20` to `gui start` or `tui` to exercise the floor on a
newer server. The kit sets `REX_OX_API_REVISION` only for that client launch;
the kit rejects values outside r20–r75, and the client ignores caps outside
that range.
A single-client lab can drive a private build that supports a different
maximum. Confirm the selected revision before counting a pinned run.

`gui start --bare` passes no server and no session, as a launch from the
app menu does, so `rex-gui` decides where to open; it reopens the last
session if reopening is on and the saved host is still This Computer or a
configured host. With no `-S`, the lab's own socket comes from
`REX_RUNTIME_DIR`, and the kit refuses a binary that doesn't read
that variable, which would look for the installed server's socket instead.
`gui start` waits for the **Rex Ox** workspace title. When checking an older
build, add `--legacy-title` to also accept **Rex**.

Set `REX_GUI_PROGRAM_GALLERY=1` on `gui start` to open **Rex Ox — Program
Gallery** instead of a workspace. The gallery reads the lab's theme and
icon settings without saving them; filter the samples by name or key.
To launch without a server fixture, use `Lab.spawn` with `display_env(lab)`
and `REX_GUI_PROGRAM_GALLERY=1` in the lab environment, since `gui start`
requires a server socket.

And a `rex-tui` transcript, against the same server:

```sh
lab tui --bin target/debug/rex-tui --session s1 --out t1 \
    'wait:lab$' 'text:echo from the pty\r' 'wait:from the pty' detach
# $TMPDIR/rex-lab/demo/t1.txt (escapes removed) and t1.raw
```

Read a pane's text from the server, whatever drew it:

```sh
lab rex capture -s s1 --trim
lab rex block list
```

Then tear down, and check:

```sh
# Copy any screenshots and transcripts you want to keep before removing scratch.
if lab down && lab check; then
    rm -rf -- "$lab_scratch"
    unset TMPDIR
fi
```

## Test a desktop update offline

`tools/lab/desktop_updates.py` installs two local client builds in a private
profile. It turns off background downloads to exercise the manual path.
It clicks **Install update…** in the notice and chooses
**Install update** in **About Rex Ox**. It pauses the archive transfer to
check that both clients still report the original version. After the switch
it opens the new workspace, interrupts the next installer download and
restores the original release without the feed or `curl`.

Use x86-64 Linux with Bubblewrap, unprivileged user and network namespaces,
the X11 lab requirements, a dedicated stable 1.0.1 server fixture and the
[build prerequisites](building.md#building). The installer needs GNU
utilities, `flock`, `findmnt` and `jq` in `/usr/bin`. Use a short private
scratch path on an executable filesystem. Build **only in a disposable
source export**. The versions below are synthetic. Strip debug symbols to
stay within the installer's expanded payload limit.

```sh
scratch=$(mktemp -d /var/tmp/update.XXXXXXXX)
export TMPDIR="$scratch"
mkdir "$scratch/src"
git archive HEAD | tar -x -C "$scratch/src"
(
    set -eu
    cd "$scratch/src"
    unset CARGO_TARGET_DIR CARGO_BUILD_TARGET
    export REX_OX_TEST_RELEASE_URL=http://127.0.0.1:18237/releases/latest
    for version in 9.0.1 9.0.2; do
        sed -i "/^\\[workspace.package\\]$/,+1s/^version = .*/version = \"$version\"/" Cargo.toml
        sed -i "/^name = \"rex-.*\"$/,+1s/^version = .*/version = \"$version\"/" Cargo.lock
        cargo build --locked -p rex-gui -p rex-tui --features rex-gui/terminal-bench
        mkdir "$scratch/$version"
        for client in rex-gui rex-tui; do
            strip -o "$scratch/$version/$client" "target/debug/$client"
        done
    done
)
python3 -I -B tools/lab/desktop_updates.py --builds "$scratch" --rex "$REX_FIXTURE"
```

Only a debug build with `terminal-bench` reads that URL at compile time.
The driver starts the feed and all lab processes in a fresh network
namespace with only loopback. A private `PATH` contains a `curl` fixture
instead of a network client. It accepts only the installer's request form.
The feed checks the caller, exact path and order against `Feed.expect()`.
An extra request fails the run even during an expected interruption.

The driver prints both version lines, `current` and `.previous`, the launch
result and the request log. It checks teardown and removes its install and
profile. Remove the source export and builds with `rm -rf -- "$scratch"`
and `unset TMPDIR` when done.

For archive selection tests, call `publish()` without a binary directory.
The stand-ins report the requested version for `--version` and exit 42 on
launch. This lets a test simulate launch failure or check the x86-64 and
AArch64 archive names without running foreign binaries.

This checks SHA-256 integrity, not signatures. The default X11 run checks
a fresh launch. To test **Install Update and Relaunch**, repeat the last
command with `--backend x11` or `--backend gnome` and one of:

- `--relaunch about`: reopen the workspace and choose **Use previous
  version** in **About Rex Ox**.
- `--relaunch installer`: quit the replacement and run the saved installer
  with `--rollback`.
- `--relaunch failed`: select a GUI that passes the version check but exits
  before readiness. Check that the previous workspace returns, both clients
  switch back and the failed release is not offered again.
- `--relaunch deadline`: close the readiness channel just before the
  25-second deadline and exit just after it. Dismiss **Rex Ox update**
  with Escape and check that both clients stay on the new version.
- `--relaunch close`: open a second workspace and close one replacement
  window as the two open. Check that **Rex Ox update** reports uncertain
  startup. Launch the public link again and check that it reaches the
  remaining workspace. Quit normally. Neither client should switch back
  and no window should reopen.
- `--relaunch concurrent`: launch the public link just after the selector
  switches. Check that the launcher waits for the restore child, hands off
  and exits. Both workspaces should belong to the restore child.

Each run uses a fresh install, starts the GUI without arguments and
removes the download helper before the archive transfer finishes. The
Wayland run also needs the headless GNOME requirements.

To check **Relaunch when Idle**, use the same builds with Python's GTK 4
bindings and Openbox on X11, or headless GNOME on Wayland. Repeat with
`--backend x11` and `--backend gnome`:

- `--relaunch idle`: compare the app's visibility reports under partial
  and full cover, on another workspace and after minimization. Keep a
  second workspace visible to block the switch. Minimize it and leave
  another app focused. Require both windows to reopen minimized with no
  focus change or visible flash.
- `--relaunch idle-failed`: repeat with a failed launch. Require one
  attempt and the previous selection and workspace back.
- `--relaunch idle-quit`: cancel and schedule the same download again.
  Leave the workspace partly visible with another app focused. Quit Rex Ox
  yourself and check that it neither switches versions nor reopens.
- `--relaunch idle-races`: hide **Quick Terminal** and open a second process.
  Check that staging waits for it to exit. Reveal a workspace during
  extraction and again after authorization. Check for a veto, then a
  deferred quit and only one selector change.

These cases remove the download helper after preparation. The marker
`workspace-visible WINDOW true|false` records the backend report. An
initial `false` on X11 does not mean the window has mapped.

To check **Install updates automatically**, include `9.0.3` in the build
loop above. Repeat these cases on both backends. Each starts a terminal
client on the lab session, enables automatic installation and checks the
original selection during the download. Except for `auto-failed`, the lab
disconnects the feed before the switch. It checks visibility and focus as
above.

- `--relaunch auto-about`: reopen two workspaces and choose **Use previous
  version** offline. Reopen the previous desktop with the same listing.
  Check that it skips that release, then offer `9.0.3` and check that it
  installs automatically.
- `--relaunch auto-installer`: repeat with the saved installer's offline
  `--rollback` after quitting the desktop.
- `--relaunch auto-failed`: require one failed launch and one quiet return.
  Keep the feed and download helper available. Make another check due,
  offer the same release and require a listing request without another
  download, switch or launch.
- `--relaunch auto-races`: keep a second process open to block staging.
  Turn automatic installation off during extraction. Turn it back on,
  then off again after authorization. Require a veto on the first attempt
  and one selector change without a quit on the second.

To check the restart handoff separately, use the same isolated feed and
install on managed X11 and native Wayland. Use `gui start --bare` for the
first desktop. `--bare` is a lab option for `gui start`, not a `rex-gui`
argument. Attach `rex-tui` to its session. Open `rex-gui --settings` from
the same install in the lab environment. After the update, check that
**About Rex Ox** explains why **Restart Rex Ox** is unavailable. Close the
standalone **Settings** window and wait for the button to become available
without reopening About. Choose **Restart now** and launch the public
`rex-gui` link again without arguments during the handoff. Check for one
replacement workspace on the selected release and the same terminal client
attachment.

Repeat with a slow replacement. Pause only the lab replacement by PID after
it receives the reservation and before it reports readiness. Wait past the
15-second deadline for **Rex Ox update** to report that it could not
confirm startup. Resume the replacement and wait for its workspace.
Dismiss the recovery window. Launch the public link without arguments and
check that it raises the replacement without a 30-second wait or a second
workspace. Confirm that `rex-tui` still has the same attachment.

### Check an offline tarball switch

To exercise the installer without a display, server or client builds, set
`TMPDIR` to private executable scratch outside `/tmp` and run:

```sh
python3 -I -B tools/lab/desktop_updates.py --installer-only
```

This uses the same network isolation and synthetic version-only clients.
It prepares one update, advances the feed, then stops the feed and removes
`curl`. It interrupts extraction and checks cleanup of the recorded stage.
It stops the installer on each side of the `current` rename and checks
both version lines and the rollback record. It interrupts pruning, rolls
back, applies the pinned update again and runs a terminal update from a
local feed. With the feed offline, it rolls back to the pinned version,
checks both clients and uninstalls.

## Check the installed clients

Run `check-installed-prompts.sh` in a disposable guest after installing the
clients. Give it the absolute paths to the two installed executables, the
expected version and commit, and a dedicated Rex fixture. The check accepts
paths from a tarball prefix, package-owned files, or a Nix-style profile.
The check runs the supplied paths and blocks lookups of `rex-gui` and
`rex-tui` on `PATH`. It does not install anything or check package
ownership, dependencies, or launcher integration.

Build `lab_grid` with `cargo build --locked -p rex-tui --example lab_grid`.
It reads the terminal grid that `rex-tui` sends to the PTY; it does not
replace either installed client.

```sh
export TMPDIR=/path/to/private/guest-scratch
mkdir -p "$TMPDIR"
tools/lab/check-installed-prompts.sh installed-x11 \
    --gui /path/to/install/bin/rex-gui --tui /path/to/install/bin/rex-tui \
    --grid-bin "$PWD/target/debug/examples/lab_grid" \
    --version "$version" --commit "$commit" --rex "$fixture" --backend x11
```

Use a fresh name and a short scratch path on a filesystem that permits
execution. Neither the scratch path nor the Rex fixture's directory can
contain `:`. Repeat with `--backend gnome` for private Wayland. To check
installed clients against older Rex Server builds, use preview.25,
snapshot.2683 (also with `--api-revision 20`) and snapshot.2742. The check
needs the lab's display tools and ImageMagick's `convert`. If the guest
keeps its Vulkan driver outside the lab's default lavapipe path, pass
`--vulkan-driver /absolute/path/to/driver.json`. Add `--record` on X11 to
save a short clip (FFmpeg with `libx264` is required).

The clients run in a clean lab home and take turns at the same shell. The
check looks for the colored result and prompt rows together in the GUI
screenshot, with visible glyph pixels in each marked cell. In the TUI it
looks for a different result and prompt together in the visible terminal
grid before detaching. The server capture must show each computed result
immediately followed by its new prompt. Echoing the typed command cannot
satisfy either check.

The Debian smoke script runs the same check on X11 with `/usr/bin/rex-gui`
and `/usr/bin/rex-tui` under an unprivileged account. The
[Debian package rehearsal](../packaging/debian/README.md#rehearse-a-debian-package-candidate)
uses stable Rex Server 1.0.1 without a client API revision cap in pinned,
offline Ubuntu 24.04 and Debian 13 guests.

The check refuses missing executables, an installed Rex server, an existing
lab name, or a client that reports the wrong version or commit. When it
creates a lab, it takes it down and looks for remaining processes even if a
check fails. It prints the path of the lab files: client versions and hashes
in `clients.txt`, `shots/gui-before.png` and `shots/gui-after.png`, pane
captures, `tui.last-grid.json`, and the PTY transcript. Save the evidence
you need, then remove the stopped lab directory.

### Check the desktop launcher

Use a disposable managed X11 desktop and a separate native Wayland desktop.
Start the desktop shell with the lab's scrubbed environment. Set its
`HOME`, XDG roots and `REX_RUNTIME_DIR` to the lab's paths and leave
`REX_SERVER` and `REX_SOCKET` unset. A pinned launcher then uses the
isolated server and profile. `gui start` only sets that environment for the
client it starts.

Install the baseline, pin its entry by desktop ID
(`io.github.zzwong.RexOx.desktop`), and close the baseline client. Upgrade
with the same installer and roots, then look for one **Rex Ox** entry and
launch it from the existing favorite. Check the version in **About Rex Ox**,
then launch the favorite again and check that it raises the same workspace.
Check the label again after refreshing the shell. A fresh install in a
clean profile also needs one entry.

Open a second workspace, **Settings**, **About Rex Ox** and
**Rex Ox Diagnostics**. Check that the taskbar or dock groups them under the
same entry. On X11, use `xprop` to check both fields of `WM_CLASS` match
`StartupWMClass`. On headless GNOME, use `Gnome.result` to confirm the
windows are native Wayland and that `Shell.WindowTracker` maps them to the
desktop ID. Xvfb without a desktop shell and the GTK relaunch fixture do
not prove launcher grouping.

### Rehearse the Fedora RPM

On native Ubuntu 24.04 x86-64, install the native build dependencies and
the checkout's pinned Rust, `rust-docs` and Zig, and make Docker available.
The commands below build the release tarball and a release `lab_grid` from
the same checkout, then use the pinned Fedora 44 image for both the RPM
builder and the clean runtime guest. Run them in a fresh shell so the trap
removes scratch on exit:

```bash
set -euo pipefail
unset CARGO_BUILD_TARGET CARGO_TARGET_DIR
scratch=$(mktemp -d /var/tmp/rex-pkg.XXXXXX)
trap 'rm -rf -- "$scratch"' EXIT
scripts/build-cache.sh run --ensure -- scripts/package-linux.sh --tar-only --timings
version=$(scripts/package-linux.sh --version)
commit=$(git rev-parse --short=7 HEAD)
asset=rex-ox-$version-linux-x86_64.tar.gz
rpm=rex-ox-$version-1.x86_64.rpm
fedora=docker.io/library/fedora@sha256:b189269dfee735c54ebcd3b4e43ff2dc0d4a4b07855468970217c9df57968eb0
cp -- "target/package/$asset" "$scratch/$asset"
scripts/fetch-linux-smoke-fixture.sh amd64 "$scratch/rex"
scripts/build-cache.sh run --ensure -- cargo build --release --locked -p rex-tui --example lab_grid
install -m755 target/release/examples/lab_grid "$scratch/lab_grid"
chmod 755 "$scratch"
mkdir "$scratch/rpms"
builder=$(docker build --quiet --platform linux/amd64 --build-arg "BASE_IMAGE=$fedora" \
    -f packaging/linux/Dockerfile.rpm packaging/linux)
docker run --rm --platform linux/amd64 -v "$PWD:/src:ro" \
    -v "$scratch/$asset:/in/$asset:ro" -v "$scratch/rpms:/rpms" "$builder" \
    /src/scripts/package-rpm.sh "/in/$asset" /rpms
docker run --rm --platform linux/amd64 -v "$PWD:/src:ro" -v "$scratch:/in:ro" "$fedora" \
    /src/scripts/smoke-linux-rpm.sh --installed-smoke /in/rex /in/lab_grid \
    "/in/$asset" "$version" "$commit" "/in/rpms/$rpm"
```

The builder reads the tarball without mounting the Rex fixture or `lab_grid`.
You own the output directory, so the trap can remove the RPM even if the
builder writes it as root.

The guest needs network access for DNF. The lab uses a private Unix socket,
Xvfb and lavapipe. It does not use host settings, agents or displays. Both
RPM-installed clients must show their computed output and a new prompt in
one synthetic session. The script checks that the lab stopped and removes
`rex-ox`. It requires the RPM entry and the package's non-directory payload
paths to be gone. Shared dependencies and base directories may remain.

## Qualify persistent local server startup

`tools/lab/server_start_contract.py` checks the Rex CLI's persistent Start
operation. The ordinary `lab.py NAME server start` runs a foreground server
instead; it does not qualify the persistent operation. A run never changes
what Settings offers. **Start Server** in Settings is enabled only for builds
compiled into `crates/gui/src/server_start.rs`, each of which passed the
guarded matrix below.

The runner needs a Linux x86-64 host with a `/usr/lib64` layout, Python 3.11
or later, QEMU with access to `/dev/kvm`, GNU `cpio`, and systemd. Supply a
trusted local kernel image with built-in initramfs, serial console, devtmpfs,
Unix sockets, devpts and cgroup v2 support. The runner builds a disposable
RAM-only guest. It copies a fixed set of tools and libraries, not the host's
filesystem or configuration. The guest has no NIC, disk, shared directory,
display, host runtime socket or host bus. The guest's own systemd user
manager handles the service cases. Do not run the command with `sudo` or
substitute a host user manager for the guest's.

Set `TMPDIR` to a private directory outside `/tmp` and use a fresh lab name.
Pass the absolute path to a dedicated offline fixture, its build, API
revision and exact SHA-256 from the table. The runner refuses unknown pins,
installed binaries and their aliases. It uses the supplied fixture without
downloading Rex. The qualification matrix uses preview.25 at r24,
snapshot.2683 at r25 and with an r20 client, and snapshot.2742 at r27.
Snapshot.2819 is an additional checked build. The example exercises the r20 floor.

```sh
python3 -I -B tools/lab/server_start_contract.py start-r20 \
    --rex /absolute/path/to/0.1.0-snapshot.2683/rex \
    --build 0.1.0-snapshot.2683 --revision 25 \
    --sha256 76979b6aaf54f495a849fd5c9a8fe6095092720e4e9e7d98c1cbaf25e2fc13f3 \
    --kernel /absolute/path/to/vmlinuz --api-revision 20 >start-r20.json
```

| Build | API | Fixture SHA-256 |
| --- | ---: | --- |
| `0.1.0-preview.25` | 24 | `4b44b015adaafd5086cbc189d7232a6a4e1b404df1121c3f40409ac286886f4f` |
| `0.1.0-snapshot.2683` | 25 | `76979b6aaf54f495a849fd5c9a8fe6095092720e4e9e7d98c1cbaf25e2fc13f3` |
| `0.1.0-snapshot.2742` | 27 | `9dfe0f3dbe055c0c2f3c5eb36e9a7c69041cd78cbc8d8b2ffd3209d5275510aa` |
| `0.1.0-snapshot.2819` | 30 | `72906ba2f74596c37aa1afec3cdd35ec44438ff9822bc77ba99bc3d98cc1e85c` |
| `1.0.1` | 31 | `302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f` |
| `1.0.2-preview.2` | 37 | `a2b11de52d737f492dbda41db14b72021381b449f909ea7da027183aa6c10e59` |
| `1.0.2-snapshot.3099` | 39 | `7a9dcc66720ffabdc3a49b29678d7efdb58c659b988f030835fe8275a52e2b6f` |

Before running Rex, the guest checks its kernel, process list, descriptors,
network, filesystem and bus paths against inert canaries. Each case gets a
fresh HOME, XDG directories and `REX_RUNTIME_DIR`. Start runs the pinned CLI
with `-S unix://<lab socket> --autostart=false server start`. The command
keeps Rex's normal restore behavior, with only private test data to restore.
Status checks disable CLI autostart. A status check can still activate an
idle systemd socket, so the runner confirms that Start activated the service
before it checks status. `--api-revision` sets the revision negotiated by the
read-only client. The CLI uses its own build's revision for Start.

The JSON report counts Rex processes in the guest and listeners at the
requested Unix socket. For example, preview.25 reports a separate
login-server listener. For a server already running, it checks the socket,
server instance and process, sentinel session and process, listeners,
config generation and file contents. It also compares the private service manager's state and unit
files. For occupied paths, it checks for deletion or replacement and whether
the original socket owner can still accept a new connection at that path.
The `unlinked-listener` case removes the guest socket pathname while the
original Rex server is still listening. The runner holds a reference to
the original socket so it can verify that Rex answers before and after
Start. To pass, Start must refuse, leave the pathname continuously absent,
and preserve the original process and listener without creating another.
The VM and its processes are discarded on completion, error or timeout.
The runner checks `down` and `check` before removing its lab. Keep the JSON
locally; it contains no host paths, configuration text or raw Rex output.

### The placeholder guard

`--guard placeholder` wraps every Start the way **Start Server** does. Before
the CLI runs, a separate process binds a Unix socket at the path without
unlinking anything and without listening. The bind fails for any existing
pathname, so Start refuses before launching if anything is there. If the
bind succeeds, the guard reads `/proc/net/unix` and refuses when a socket
still listens under that name after its pathname was deleted. Otherwise it
runs the CLI once while holding the placeholder, as the app does: from
`HOME`, without `LISTEN_*` or `NOTIFY_SOCKET`. Afterwards it renames the
placeholder to a sibling name of its own and deletes it there only if the
inode is still the placeholder's. Anything else is renamed back. The JSON
report records each guard's outcome.

The guarded matrix adds `stop-start`: a guarded Start, `rex server stop`,
then a second guarded Start. It records whether Stop removes the socket
path. If Stop left the file behind, the guard would refuse every later
Start. The pass criteria change where the guard intends them to:

- Fresh Start must replace only the placeholder and end with one server
  and one listener. Of two concurrent Starts, the one that loses the bind
  refuses.
- A running server, an idle systemd socket, both bound-socket cases, a
  foreign listener, a regular file and a symlink must refuse before
  launching. The owner's inode and listener stay intact, and no Rex process
  starts.
- In the unlinked-listener case the original server must still answer, the
  path must end absent, and the placeholder must be the only socket ever at
  the path: one creation, then the guard's rename away from the path.
- In the race with a foreground server, either the guard refuses or the
  winner replaces the placeholder, and one server answers.

```sh
python3 -I -B tools/lab/server_start_contract.py guard-101 --guard placeholder \
    --rex /absolute/path/to/1.0.1/rex --build 1.0.1 --revision 31 \
    --sha256 302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f \
    --kernel /absolute/path/to/vmlinuz >guard-101.json
```

### With the placeholder guard

These runs used `--guard placeholder`, a Fedora 7.2 kernel and systemd 259
in the guest, and each build's own API revision for the read-only client.

| Case | 1.0.1 r31 | 1.0.2-preview.2 r37 | 1.0.2-snapshot.3099 r39 |
| --- | --- | --- | --- |
| Fresh Start replaces only the placeholder | Pass | Pass | Pass |
| Two guarded Starts: one launches, one refuses | Pass | Pass | Pass |
| Independent foreground server, seeded session | Pass | Pass | Pass |
| Private user service, seeded session | Pass | Pass | Pass |
| Socket-activated user service, seeded session | Pass | Pass | Pass |
| Idle systemd socket refuses without activating the service | Pass | Pass | Pass |
| Owner binds after the missing-socket check, before Start | Pass | Pass | Pass |
| Owner binds before Start and starts listening later | Pass | Pass | Pass |
| Live Rex listener whose pathname was unlinked | Pass | Pass | Pass |
| Foreign listener, regular file, symlink | Pass | Pass | Pass |
| Race with an independent foreground start | Pass | Pass | Pass |
| Stop removes the socket path; a second Start launches | Pass | Pass | Pass |
| **Overall** | **Passed** | **Passed** | **Passed** |

Every refusal happened at the bind, before the CLI ran, except the
unlinked listener, which the `/proc/net/unix` check refused. Without that
check, 1.0.1 replaced the placeholder with a socket of its own, which it
then deleted, and exited with code 1. In every race the foreground server
won and the guard refused.

The runner exits 0 only for a complete passing matrix, 1 for an unsafe or
partial run, and 2 when it cannot verify the run. Use `--case CASE` to
investigate particular cases; a partial run cannot qualify a pin. The real
fixture runs are opt-in. CI runs the offline guard tests with the rest of
`tools/lab/test_*.py`.

## Check pane hosts on two servers

Use two private Rex servers to check which wire replies identify a pane's
host and which subscriptions receive host-list changes. The probe checks
the executable against the fixture SHA-256 above and confirms each reader
pin in WELCOME. It starts `NAME-a` and `NAME-b` from the same fixture. Use a
fresh name stem and a short, private `TMPDIR` outside `/tmp`.

Run the matrix from the repository root with Bash and `REX_FIXTURES` set:

```bash
export TMPDIR=$(mktemp -d /var/tmp/rex-pane.XXXXXXXX)
for row in '1.0.1 30 31' '1.0.2-snapshot.3468 47 55' \
           '1.1.0-preview.1 55 57' '1.1.0-snapshot.3518 55 57' \
           '1.1.0-preview.4 69 69' '1.1.0-snapshot.3811 69 73' \
           '1.1.0-snapshot.3842 73 74' '1.1.0-snapshot.3905 74 75'; do
    read -r build first last <<< "$row"
    for ((pin=first; pin<=last; pin++)); do
        tools/lab/pane_host_probe.py "x-pane-$build-r$pin" \
            --rex "$REX_FIXTURES/$build/rex" --revision "$pin" \
            > "$TMPDIR/$build-r$pin.jsonl" || printf 'Probe failed: %s r%s\n' "$build" "$pin"
    done
done
python3 -I -B -m unittest discover -s tools/lab -p test_pane_host_probe.py
```

Stable starts only a local pane. The later fixtures use the server's
maximum revision to add a shell on Lab Beta beside the local shell. Each
shell marks the private home where it started. The probe reads the same
pane IDs at the selected pin, first tiled and then with the remote pane
in a minimized float. It checks these first-request paths separately:

- Desktop: `session.bootstrap` with `event_scope: "all"`, then attach.
- Direct terminal launch: `session.list`, then attach.
- Terminal host picker: `session.bootstrap` with `event_scope: "session"`,
  then attach and an exact `session.view` read on the same connection.
- Selected bootstrap: `session.bootstrap` with `preferred_session_id`.

The probe compares the attach or embedded view with a separate exact
view. It also reads `session.list_blocks` and `session.describe_block`
and watches `block_created` on a separate subscribed peer. For rename
and removal, it requires one `hosts_changed` per reader. The next list
must cover that notice's sequence number and match its hash. Removal
must succeed. The probe checks that neither edit changes the view revision
or sends `session_view_changed` during the one-second wait and subsequent
reads. It checks that the same pane keeps its `host` at pins that report
it, even after the record is gone. A mismatch exits nonzero. The probe
does not poll for changes or retry a mutation with an unknown outcome.

The JSON lines keep only scrubbed observations. See the
[measured results](rex-api-compatibility.md#two-server-pane-host-probe).
GUI and PTY drivers can launch clients inside the fixture's context:

```python
from pane_host_probe import Interrupt, pane_fixture

with pane_fixture(name, rex_path, revision, Interrupt()) as (fixture, build):
    ...
```

Pass `fixture.alpha` and `fixture.session` to the in-process lab launch
helpers. Both lab names stay reserved until teardown. Pass
`observe_creation=True` if you need a subscribed observer.

The probe stops both labs and checks for remaining processes before
removing their directories, even if a check fails. If it reports a
teardown failure, keep any remaining directories and use the same
`TMPDIR`. Replace `NAME` with your run's name stem:

```sh
for lab in NAME-a NAME-b; do
    [ -d "$(python3 -I tools/lab/lab.py "$lab" path)" ] || continue
    python3 -I tools/lab/lab.py "$lab" check || true
    python3 -I tools/lab/lab.py "$lab" down
    python3 -I tools/lab/lab.py "$lab" check
done
```

Save any scrubbed reports you need before deleting scratch.

## Check remote terminal routes

Use a `rex-gui` build with `--features terminal-bench` and the X11 lab
prerequisites. `--guest` allows the two isolated servers to start pairing
and contact Rex's network relays. Leave it out to check normal workspace
routing without requesting guest access. Use a private `TMPDIR` outside
`/tmp` and a fresh name for each run.

```bash
python3 -B tools/lab/guest_terminal.py route-alpha \
  --bin "$GUI" --rex "$REX_FIXTURES/1.1.0-snapshot.3927/rex" \
  --revision 75 --guest
```

The probe sends two commands through the GUI, checks the order in the
remote shell's private home, waits for the output marker to paint and
checks the route in **Copy Receipt**. Add `--remove-host` to remove the
workspace's host record after the split, before opening the GUI. At r66
the probe expects workspace routing even with `--guest`. The stable r31
fixture has only a local pane and should report no remote route.

In a disposable guest with `allow_pairing` set to `false`, pass `--guest`
and `--pairing-blocked` together. The probe checks the policy in
`server.status` and expects output through the workspace server.

## Check keys addressed to unfocused panes

Use a dedicated server binary and a fresh lab name for each run. The probe
starts a private server, a writer through the recording relay, and an
independent reader on the server socket. It needs no display or frontend.
Both welcomes must select the exact revision passed to `--revision`.

```sh
tools/lab/addressed_key_probe.py keys-r20 --rex "$REX_FIXTURES/0.1.0-snapshot.2683/rex" --revision 20
tools/lab/addressed_key_probe.py keys-r24 --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --revision 24
tools/lab/addressed_key_probe.py keys-r30 --rex "$REX_FIXTURES/1.0.1/rex" --revision 30
tools/lab/addressed_key_probe.py keys-r31 --rex "$REX_FIXTURES/1.0.1/rex" --revision 31
tools/lab/addressed_key_probe.py keys-r39 --rex "$REX_FIXTURES/1.0.2-snapshot.3099/rex" --revision 39
tools/lab/addressed_key_probe.py keys-r40 --rex "$REX_FIXTURES/1.0.2-snapshot.3126/rex" --revision 40
tools/lab/addressed_key_probe.py keys-r41 --rex "$REX_FIXTURES/1.0.2-preview.3/rex" --revision 41
tools/lab/addressed_key_probe.py keys-r47 --rex "$REX_FIXTURES/1.0.2-snapshot.3317/rex" --revision 47
tools/lab/addressed_key_probe.py keys-r52 --rex "$REX_FIXTURES/1.0.2-snapshot.3468/rex" --revision 52
tools/lab/addressed_key_probe.py keys-r55 --rex "$REX_FIXTURES/1.0.2-snapshot.3468/rex" --revision 55
tools/lab/addressed_key_probe.py keys-r57 --rex "$REX_FIXTURES/1.1.0-preview.1/rex" --revision 57
tools/lab/addressed_key_probe.py keys-r68 --rex "$REX_FIXTURES/1.1.0-snapshot.3779/rex" --revision 68
tools/lab/addressed_key_probe.py keys-r69 --rex "$REX_FIXTURES/1.1.0-snapshot.3779/rex" --revision 69
tools/lab/addressed_key_probe.py keys-r73 --rex "$REX_FIXTURES/1.1.0-snapshot.3811/rex" --revision 73
tools/lab/addressed_key_probe.py keys-r74 --rex "$REX_FIXTURES/1.1.0-snapshot.3842/rex" --revision 74
tools/lab/addressed_key_probe.py keys-r75 --rex "$REX_FIXTURES/1.1.0-snapshot.3905/rex" --revision 75
```

With tab D active and tiled pane A focused, the writer sends `client.key`
with `block_id` to the unfocused tile in tab T, the float in D, and the other
tile in D. Five raw PTY fixtures verify the exact input bytes, including zero
bytes in every non-target pane. The reader checks the active tab and both
tabs' focused panes after each key. The probe confirms kitty keyboard mode
in all five PTYs before checking an addressed press and release with a
reader-driven tab change in between. An unaddressed key checks normal
routing to session focus. A separate `session.focus_block` request shows
what changes when the reader explicitly focuses a pane in another tab.

The probe then closes the float with `block.close` and the Undo Close
argument for the selected revision (`undoable: true` below r33,
`undoable_for_secs: 60` from r33),
invokes `client.undo_close`, and records the pane and layer IDs and the
session focus before and after Undo Close. It compares two float detach
sequences: a reader that requested a size but never took ownership, and
the same reader after it has owned the float. The reader's only size
request is in the first sequence. Each detach records the observed owner
and the size measured inside the PTY without sending another resize.

Standard output is JSON lines with the binary checksum, negotiated
revisions, aliased reader views, byte counts, sampled grids, case results
and teardown status. Only the five key-routing cases (the three addressed
targets, the press/release pair, and the unaddressed control) decide the
exit status of a completed run. A routing mismatch records `FAIL` and
exits nonzero with a summary after teardown. Explicit pane focus, Undo
Close and the two detach sequences record `OBSERVED` and do not gate the
exit status. A setup or measurement error exits nonzero with an `error`
instead of a summary. A routing failure in any of the three addressed-target
cases blocks window actions that depend on addressed keys at that revision.
See [the observed results](rex-api-compatibility.md#addressed-keys-and-floating-panes).
The probe removes the lab directory only after verifying nothing is running.

## Check tab transfer placement

Use a verified server binary, a short private `TMPDIR` outside `/tmp` and
an unused name starting with `ttp-`. The probe needs no display or client
build. It starts a fresh server for each of five cases, named for the
sessions the caller is attached to: both (`NAME-a`), source only
(`NAME-s`), destination only (`NAME-d`), neither (`NAME-u`), and the
source temporarily, for one move (`NAME-t`). An independent reader stays
attached to both sessions.

```sh
tools/lab/tab_transfer_probe.py ttp-r31 --rex "$REX_FIXTURES/1.0.1/rex" \
    --revision 31 > "$TMPDIR/ttp-r31.jsonl"
```

Repeat with preview.25 at r22 and r24, 1.0.1 at r22, 1.0.2-snapshot.3468
at r55 and 1.1.0-snapshot.3555 at r57. Both welcomes must select the
requested revision. Compare the `sha256` in the first JSON line with the
executable hashes above.

The source starts with `s1, s2` and the destination with `d1, d2, d3`.
The probe sends `session.transfer_window` with `focus: false` and an
anchor, the tab named in `before_window_id`. It first tries `s2` as the
anchor for `s1`, then moves `s1` before `d2`. It closes `d3` and tries that
stale ID as the anchor for `s2`. With the source attached, both invalid
anchors must return `not_found`. Without the source attached, all four
transfers must return `conflict`. Each refusal must leave both views and
block inventories unchanged. After an expected first-move refusal, the
reader closes `s1` to test the sole-tab move without retrying the first
move.

For each accepted move the probe requires the exact order, unchanged block
IDs, and `d1` still active. The moved PTY process must write a fresh marker
and acknowledge the next sample in its sequence. The final move puts `s2`
before `d1`. The source must then stay listed and be empty, and its view
revision must match the transfer reply. A missing `windows`, `null` or an
empty list counts as empty, and the probe records which one Rex sent.

In the temporary-attachment case, the caller starts attached to neither
session. It attaches to the source, moves `s1` before `d2`, and detaches
from the source. The reader then checks that the caller is again attached
to neither session, and that the moved tab and its PTY are still in place.

JSON lines record the order, each Rex error code and message, PTY samples
and teardown. A contract mismatch exits nonzero, even if Rex accepted the
transfer. The probe never retries an unanswered mutation. It removes each
lab after a clean teardown. See the
[observed results](rex-api-compatibility.md#tab-transfer-placement).

## Check shared terminal ownership

The ownership probe starts one fresh lab server and connects two clients to
it. It needs no display and does not launch `rex-gui` or rex-tui. Give each run
an unused lab name, a dedicated server binary and the exact revision both
clients should select:

```sh
tools/lab/ownership_probe.py ownership-r20 --rex "$REX_FIXTURES/0.1.0-snapshot.2683/rex" --revision 20
```

Repeat with preview.25 at r24, snapshot.2683 at r25, and snapshot.2742 at
r27. The probe checks both connections and the direct attachment list, then
reads both views and the full block inventory. Children in three panes report
fresh numbered samples of their actual PTY size and synthetic input counts.
The probe resamples the PTYs for a short window after each ownership or
sizing check and after the addressed writes to catch delayed changes.
The probe does not capture terminal text. Its JSON lines contain the selected
revisions, run-local aliases, view and PTY observations, and pass or fail by
phase. See the [observed behavior](rex-api-compatibility.md#shared-terminal-ownership).

The probe closes both connections, stops the server and removes the lab
folder after checking that no processes remain, including on cancellation.
If it reports a teardown failure, keep the folder and inspect it with
`lab.py NAME check` using the same `TMPDIR`.

### Reproduce the last-tab close interleavings

Use a dedicated binary and a fresh lab name for each run. Each case starts a
private server with two synthetic sessions and deliberately sends an undoable
destroy to the target session if the Close Tab preflight passes. Both cases
run headlessly.

```sh
tools/lab/ownership_close.py close-tab-r24 --rex "$REX_FIXTURES/0.1.0-preview.25/rex" \
    --revision 24 --case late-tab
tools/lab/ownership_close.py close-block-r24 --rex "$REX_FIXTURES/0.1.0-preview.25/rex" \
    --revision 24 --case detached-block
```

Repeat on the same four server pins as the ownership probe. Both peers
attach to the target. A reads the attach view, session list, full block
inventory and final view in Close Tab order. In `late-tab`, B creates a tab
after A's final view and confirms the new tab and pane IDs at a newer
revision. In `detached-block`, B creates a detached pane after A's inventory
read and confirms its ID in a separate inventory before A reads the final
view. B's verification reads stay on its own connection. A sends the same
`session.destroy` payload as Close Tab, then B checks the live session list
and inventories. The original, new and standby panes each supply a fresh
PTY sample before destroy. The standby pane supplies another sample after it.

The JSON lines preserve the order, selected revisions and run-local aliases.
`REPRODUCED` means Rex accepted the destroy and the target and its blocks
disappeared from live listings. `CHANGED` records a different completed
outcome for requalification, such as a refusal or a changed preflight
revision. Both results exit zero after clean teardown. A failed check or
unknown mutation outcome exits nonzero. See the [observed results](rex-api-compatibility.md#last-tab-close-interleavings).

#### Run the same interleavings through rex-gui

Build the marker-enabled GUI and run each case in a fresh lab:

```sh
cargo build --locked -p rex-gui --features terminal-bench
tools/lab/ownership_gui.py close-gui-tab-r24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --revision 24 --backend x11 --case close-late-tab
tools/lab/ownership_gui.py close-gui-block-r24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --revision 24 --backend x11 --case close-detached-block
```

Use both display backends (`x11` and `gnome`) and the same four API pins
as the headless probe. Also run against stable Rex Server 1.0.1 with
`--revision 31`. The driver passes `--revision` to both GUIs as their API
cap. It checks the revision in each workspace's WELCOME and
fails a close whose Undo Close argument does not match that revision.

Two independent GUI processes directly attach to the sole-tab session.
The driver matches their PIDs and WELCOME revisions to the server's
attachment list, then runs **Close Tab** from A's command palette.
The default lab uses **Close session**. The one-shot relay gate follows
A's successful attach, session list, block inventory and final view on
its workspace socket. It correlates replies by request ID, so a sidebar
refresh or a bare `session.view` cannot arm the hold. The expected
revision comes from A's own attach reply, because window A can apply its
resize after the observer records the starting view. The log records
tagged IDs and structural metadata.

- In `close-late-tab`, the relay buffers A's final view reply. B invokes
  **New Tab**. The driver confirms the newer tree and fresh paint from
  the new tab in both windows before releasing A's old reply.
- In `close-detached-block`, the relay buffers A's inventory reply. The
  observer creates a detached block over the lab control socket because
  the GUI's **New Tab** action creates a visible tab. The driver checks
  the block's inventory entry and fresh PTY sample. It releases A's old
  inventory and checks the subsequent view reply's unchanged revision
  and tree.

Both cases check that A sends no close before release, then record its
actual close request, Rex's reply, and the live inventory. If Rex removes
the session, the probe also requires a fresh paint of the original
standby pane and a direct attachment from both windows. For reproduction,
require `REPRODUCED`. `CHANGED` also exits zero and is not a reproduction.

To verify **Keep session**, use a GUI built with the setting and add
`--target-only`. It sets `last_tab_closing` in both private GUI profiles.
The gate holds A's **Close Tab** attach reply for the sole target tab in
each case. The driver creates the same peer work before releasing that
snapshot. In the detached case, it first attaches the observer directly
to the target session and checks that creating the pane did not advance
the held view's revision.

Require `PRESERVED` and a clean `teardown`. The driver requires one
successful undoable close of the original tab and no destroy request. It
checks that both sessions, both GUI attachments and the peer pane survive
and that the original tab and pane are gone. It sends `j` through B for
the visible tab, or as an addressed write from the attached observer for
the detached pane. A fresh PTY sample must count one new `j`. The visible
case checks fresh paint in both GUIs. The detached case checks a zero-tab
server view and a fresh empty stage with **New Tab** and **Close Session**
in each GUI.

Pass `--shots DIR` to save screenshots of the private display to an
existing directory outside the lab. Both modes save `before` and `after`
screenshots named after the lab. The default mode also saves `peer-created`
during the hold. In the detached **Keep session** case, review the `after`
screenshot for the empty stage with **New Tab** and **Close Session**.
Review the full screenshot before sharing it. The lab and disposable
sessions are removed on exit.

### Run the two-GUI handoff

Build the GUI with its existing terminal paint markers enabled. This case uses
ImageMagick to sample each window's sidebar and terminal background. The run
includes the 61-second wait for the hidden **Undo Close** attachment to expire.
Each GUI must emit a terminal paint frame at startup; a timeout there can
indicate a binary built without `--features terminal-bench`.

```sh
cargo build --locked -p rex-gui --features terminal-bench
tools/lab/ownership_gui.py handoff-x24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --revision 24 --backend x11 --case handoff
```

Use a fresh lab name for each run. Repeat on GNOME Wayland with
`--backend gnome`. For r20, r25 and r27, pass the snapshot.2819 binary
to `--rex` and set `--revision` to the desired pin.
A starts in the shared session S. B starts in a smaller window on U.
Each process has its own HOME, XDG profile and recording relay for the
local server. The driver matches the window PID to the relay socket's Unix
peer credentials, and the WELCOME identity to Rex's direct attachment list.
A separate control connection creates the fixtures and reads the server state.

Each JSON checkpoint identifies the session, direct clients, pane owners,
focus and view revision. `requests` gives the most recent size sent by each
shown workspace. `ptys` gives fresh kernel measurements inside the panes.
Each PTY draws half a numbered marker at a fixed cell and the other half
relative to the bottom right. Only the measured grid puts the halves
together. `painted` identifies the processes whose terminal scene included
every new marker. A clean run ends with `teardown` after checking the
original client IDs and connection states and empty direct attachments on both sessions.

### Run the mixed GUI and TUI handoff

Build `rex-gui` with `terminal-bench` and build the TUI and its `lab_grid`
example. Source the private display environment for your lab first. The
X11 case uses GJS and GTK 4 to own a synthetic clipboard selection on Xvfb.

```sh
cargo build --locked -p rex-gui -p rex-tui --features rex-gui/terminal-bench
cargo build --locked -p rex-tui --example lab_grid
tools/lab/ownership_tui.py mixed-x31 --gui target/debug/rex-gui --tui target/debug/rex-tui \
    --rex "$REX_FIXTURES/1.0.1/rex" --revision 31 --backend x11
```

Use a fresh lab name for each run. Repeat with `--backend gnome` for Wayland.
For the timed close argument, use the 1.0.2-snapshot.3133 lab binary with
`--revision 41`. Use `--grid-bin` to select a copy of `lab_grid` outside the
TUI binary's `examples` directory.

Pass `--case hidden-tab` to check each frontend against a peer that owns
panes in two tabs. The peer can still resize the hidden PTY after attach.
When the peer selects that tab, the frontend takes the pane and sizes it.

Pass `--case resume` to let `rex-gui` take a pane from `rex-tui`, then drop
and resume the TUI connection. The TUI sends one size but does not take the
pane. Both clients show fresh output, and the PTY keeps the GUI's size.

The driver changes the outer TUI PTY's size and reads the inner pane sizes
from the fixture programs. Each checkpoint matches direct attachments,
owners, active tab and focus, GUI paint markers and fresh markers in the
current TUI grid. The paste check holds the TUI's focus notification while
the GUI and TUI paste into different panes. The fixtures count deliveries
and reject extra input.

Each client closes and restores the focused pane while both are attached.
The TUI sends Ctrl+] then `x` to close and Ctrl+] then `U` to restore.
The original program must paint a new marker in both clients and receive
one paste from each. The other client then exits first. The client that
restored the pane must still accept input.
Each successful TUI detach restores the outer terminal modes and termios.
The driver checks that both sessions lose their direct attachments and the
server's client list returns to its original baseline. Allow up to a minute
for disconnected identities to expire. The driver stores no PTY transcript
and removes the lab after teardown.

If the restored pane still shows its pre-close frame, the driver reports
`stale-restored-pane` with the number of new TUI data connections. It checks
both exit orders before returning a failure.

Both clients negotiated r31 on Rex Server 1.0.1 and r41 on
1.0.2-snapshot.3133. The following checks passed on X11 and Wayland
at both revisions.

| Check | Observed on the mixed pair |
| --- | --- |
| The TUI joins and the GUI resizes. | The TUI owns both panes. The 64 × 20 outer grid gives each pane 64 × 9. The GUI's larger requests leave both PTY grids unchanged. |
| The TUI resizes to 76 × 26, then switches away and back. | The two inner PTYs reach 76 × 12. The GUI gets its requested size while the TUI is away. Returning restores both panes to the TUI's size. |
| Both clients paste while the TUI's focus notification is held. | The GUI paste reaches the newly focused pane. The TUI paste reaches the pane under its current cursor. Each fixture counts exactly one delivery to its intended pane. |
| The GUI closes a pane and uses **Undo Close**. | The original pane and focus return at the GUI's requested size. Both clients paint fresh output. |
| The TUI closes a pane and uses **Undo close**. | The original pane and focus return. The TUI owns both 64 × 9 panes. Both clients paint fresh output. |
| Either client exits first. | The remaining client paints fresh output and a new paste reaches its intended pane. |

### Check rex-tui resizing across a reconnect

Build `rex-tui` and `lab_grid` as above. This check needs a PTY but no display.

```sh
tools/lab/tui_resize_resume.py resize-r30 --tui target/debug/rex-tui \
    --grid-bin target/debug/examples/lab_grid \
    --rex "$REX_FIXTURES/1.0.1/rex" --revision 30
```

Repeat with preview.25 at r24, snapshot.2683 at r20 and snapshot.2742 at r27.
The driver caps the offer for r20 and r30 and verifies the selected revision
and that each recovery resumed the same client. The shell measures its size
with `stty size` and counts `WINCH` signals. The driver checks a resize made
while offline, an unchanged resume (no signal), and a connected resize
(one request and a signal). It detaches `rex-tui` and takes the lab down.

## Count desktop alerts

`alert_count.py` counts what one event in a shared session sends to the
desktop: notifications, sounds and launcher badge updates. It starts a
private session bus, a recorder on it, and rex-gui with its `PATH` limited to
stand-ins for `canberra-gtk-play` and `pw-play` that only log a line. On
Xvfb the recorder also answers `org.freedesktop.Notifications`. Headless
GNOME has its own daemon, so there the recorder only watches the bus.
Nothing reaches a real daemon or speaker. It uses the system Python for
GLib's D-Bus bindings, and its `NAME` is a new lab name.

```sh
REX=$REX_FIXTURES/1.0.1/rex
tools/lab/alert_count.py alerts-x11 --rex "$REX" --gui target/debug/rex-gui \
    --out "$TMPDIR/alerts-x11" matrix
tools/lab/alert_count.py alerts-gnome --rex "$REX" --gui target/debug/rex-gui \
    --backend gnome --out "$TMPDIR/alerts-gnome" matrix reconnect close
```

Each case prints one `RESULT` line with the counts. `matrix` runs four
topologies, each with the keyboard inside and outside rex-gui, two events
with the same text, an OSC 9 alert and a muted tab:

| Topology | What it starts |
| --- | --- |
| `single` | one window |
| `windows` | two windows of one process on the same session |
| `processes` | two rex-gui processes on the same session |
| `hosts` | two processes, each on its own lab server with a session of the same name |

`reconnect` restarts the server and checks that no old alert is sent again.
`close` closes one window, or one process, and checks the other still alerts
once. `activate` has the stand-in click the notification for a pane in a tab
that is not shown, and checks that the tab and pane are selected. On
headless GNOME it is skipped, since there is no stand-in to click. `focused`
gives one of two processes the keyboard and raises an event in its shown tab
and in its other tab. A case fails when it counts more notifications or
sounds than events, fewer than an unfocused, unmuted client should send, or
a click selects another pane. `--out` keeps every record in `results.jsonl`.
Add `--api-revision` to pin the client's revision.

`tailscale` needs `--network-plugin PATH`, which runs the server in the
[network plugin fixture](#network-plugin-fixture). It starts one window
without the keyboard and dials `beta://gamma`, which changes only the
plugins and must send nothing. It then enables built-in Tailscale twice.
With no network, Tailscale reaches `needs_login` each time, and each entry
must send exactly one notification.

```sh
tools/lab/alert_count.py alerts-ts --rex "$REX_FIXTURES/1.0.2-snapshot.3468/rex" \
    --gui target/debug/rex-gui \
    --network-plugin "$REX_FIXTURES/1.0.2-snapshot.3416/rex-net-tailscale" tailscale
```

The count is of what rex-gui sends. Headless GNOME's shell forwards each
notification to a second daemon, and the script counts only calls from the
rex-gui processes.

## Network plugin fixture

A Rex server listens and dials through network plugins, helpers named
`rex-net-NAME` that it starts for endpoints such as `NAME://address`.
`server start` takes `--extra-listen ENDPOINT` for each extra listener and
`--net-plugin NAME=PATH` for each helper to install, both repeatable. The
kit copies each helper to the lab's `config/rex/net/rex-net-NAME`, where the
server looks for it.

Rex refuses a plugin whose path passes through a directory another account
owns, so with either option the kit runs the server under `bwrap` with a
root of its own. That root has no network apart from loopback and shows
only `/usr`, `/etc`, `/proc`, `/dev`, an empty `/tmp`, the lab directory
and the server's own directory. It shares the host's process list. Panes
in that lab see the same. Install `bwrap` (bubblewrap) to use these
options.

The `rex-net-tailscale` executable of 1.0.2-snapshot.3416, SHA-256
`3f4a631766a3e7e580fb8551f3e20f345cca5fe8679a5431efbcb7cda252dbdf`, is the
fixture's helper. It is not built with 1.0.2-snapshot.3468, and a helper
built with that server may report other states. Installed under another
name, it works as a network plugin for 1.0.2-snapshot.3468. Without a
network it reports `needs_login` and never reaches a tailnet. Keep it
beside that fixture's `rex` as
`$REX_FIXTURES/1.0.2-snapshot.3416/rex-net-tailscale` and check its
SHA-256 before use.

A newer server can refuse an older plugin. For 1.1.0-snapshot.3811, use
the `rex-net-tailscale` from the same archive, SHA-256
`485dd4248a29012617d04832b9605357c5dadc387709a48d384c355697b93cc6`. The
probe below doesn't fail when a plugin does, so check that its last INFO
line says `needs_login`.

`network_plugin_probe.py` starts a lab server listening at `lab://alpha`
through `rex-net-lab`, with `rex-net-beta` installed for dials only. It
reads the same replies at each pinned revision, dials each plugin with
`GET /api/net/dial`, and checks that `network_plugins` and
`network_plugins_changed` appear from r53 and that nothing else differs.
Each check prints one JSON line with PASS or FAIL. `--out` keeps the
replies and events, with error text and sign-in links replaced by
`<text>`.

r72 lists block actions in a new form. To compare them with older pins,
the probe rewrites the older `block_creator.list` replies to that form and
leaves out `no_palette`, which only r72 and later send. Below r72
`help.all` leaves out some actions, so the probe checks its action lists
against `block_creator.list` at the same pin and compares the rest of it
as sent. Pins on the same side of r72 must also match each other as sent.

```sh
tools/lab/network_plugin_probe.py plugins --rex "$REX_FIXTURES/1.0.2-snapshot.3468/rex" \
    --plugin "$REX_FIXTURES/1.0.2-snapshot.3416/rex-net-tailscale" \
    --revisions 52,53,54,55 --out "$TMPDIR/plugins.json"
```

## Device policy fixture

A device policy limits the remote features a Rex server may serve. On
Linux the server reads it from `/etc/rex/device-policy.jsonc` and trusts
it only if root owns it. `server start --device-policy FILE` runs the
server under `bwrap` in the loopback-only root described above, as root
inside its own user namespace, with a private copy of `/etc`. The kit
copies FILE into the lab's `device-policy` directory, which the sandbox
shows as `/etc/rex`, so writing `device-policy/device-policy.jsonc` in
the lab directory changes the policy the running server reads. The host's
`/etc/rex` is never read or written. `--allow-anonymous` lets callers on
the extra listeners connect without a pairing. The kit accepts it only
when every `--extra-listen` endpoint is TCP, such as `http://127.0.0.1:0`,
so the anonymous listener stays inside the sandbox.

`device_policy_probe.py` starts a lab server with a TCP listener on
`127.0.0.1` that allows anonymous callers, under a synthetic policy
managed by Lab Alpha. At each pinned revision it reads the server, issues a
data ticket for itself and one with `forwarded_for`, and records the
events it receives. It then writes a policy that turns off anonymous
callers and network plugins, waits up to 150 seconds for the server to
close the TCP listener, and reads everything again. It checks that the
`network_plugins` rule appears only from r57, that the listener leaves
`listeners`, and that nothing else differs from the lowest pin. It
compares block actions across r72 as the network plugin probe does. Each
check prints one JSON line with PASS or FAIL, and `--out` keeps the
replies.

```sh
tools/lab/device_policy_probe.py policy --rex "$REX_FIXTURES/1.1.0-preview.1/rex" \
    --revisions 55,56,57 --out "$TMPDIR/policy.json"
```

## Check live desktop theme following

Use isolated lab profiles for Ghostty and rex-gui. Repeat
on X11 and GNOME Wayland at r20, r24, r25 and r27, using the qualified server
builds in [API compatibility](rex-api-compatibility.md). Start two lab
servers with an audited relay (`relay start --audit-resume`) in front of
each. In the same GUI lab profile, open one workspace per server through
its relay, and open Settings.
Give the shown session on the first server two terminal blocks and the
shown session on the second server one. Leave a separate session on the
second server unattached. See [Two hosts](#two-hosts) for configuring a
saved Unix host and [The relay](#the-relay) for audit limitations.

1. In the GUI lab's `config/ghostty/config.ghostty`, put
   `config-file = palette.conf`. Create `palette.conf` with distinct valid
   `background` and `foreground` colors. Leave both Rex theme slots unselected.
   Once both workspaces have attached, save the initial settings file and
   audit counts, and capture the starting screen. Match the audit's block
   tags to the fixture's block IDs using `block_tag` in
   `tools/lab/resume_audit.py`.
2. Atomically replace the include with another valid palette (write a sibling
   then rename it). Time the replacement to a screenshot showing the new
   terminal and Settings colors. Each eligible attached block should receive
   one new `block.method/set_theme` line for its tag, and no other tag should
   appear in the new theme requests.
3. Write the same colors again. Then write an invalid color, restore the same
   valid palette, and compare screenshots and audit counts after each step.
   None should cause another delivery or a fallback flash. Compare the
   settings file with the baseline before making deliberate settings changes.
   Pin the active slot in Settings and change the source again. The pinned
   slot stays fixed. Toggle Tint with Theme, test both slots in Auto, Light
   and Dark, and move between tabs, sessions and hosts. The desktop palette
   stays local.
4. Use an unpinned active slot and stop the relay for the one-block session.
   Change the palette and wait for the workspace on the other relay to show
   the new colors. Query the server-side default background in the offline
   workspace's terminal block with OSC 11. The
   [two-GUI fixture](#run-the-two-gui-handoff) uses a file-triggered query in
   `tools/lab/ownership_fixture.py` that runs independently of GUI input.
   Expect the old color while the relay is stopped. Restart the relay with
   `--audit-resume` and reattach to the same session. Check for a new
   `set_theme` on that block and expect the new color from a fresh query.
5. To check an unanswered mutation, use a settled workspace with one
   terminal block. Run `relay hold block.method 17000` and wait for the
   relay log to show that setting before switching the palette. The hold
   line must immediately follow the audited `block.method/set_theme` line
   for the target block on the same connection. Keep the connection open
   and wait for the relay's release line after the 15-second request
   deadline. With the palette still unchanged, check that the target has
   exactly one new theme request through release and after an identical
   rewrite.
6. Compare settings across the source-only changes and verify the expected
   attachments after recovery. Capture screenshots on both backends and a
   short recording with `record` on X11. Run `down` and `check` before
   removing each lab directory.

See the [window transparency study](lab-window-transparency.md) for the
background-only transparency prototype, its numbers and its limits.

Do not treat a headless lab as a physical desktop check.

## Run the guided laptop hardware checks

The kit opens a disposable Rex Ox fixture window on the laptop's desktop.
For the full run, use a two-finger touchpad, a wheel mouse if available,
a second monitor at a different scale and an already-running input method.
Connect the monitor and configure the IME before starting. Keep the launcher
visible next to the fixture for the timed prompts; focus the fixture while
performing an instruction and leave it in front for its screenshot. Use only
the displayed synthetic text and keep unrelated windows out of
the screenshots.

These checks are optional. Build the release clients first, then stage the kit:

```sh
export ZIG=/path/to/pinned/zig  # See mise.toml.
cargo build --release --locked -p rex-gui -p rex-tui
tools/lab/hardware/stage.sh
```

Staging uses the release clients you already built. By default it verifies
and leaves a private `rex-ox-kit-*` directory under `${TMPDIR:-/var/tmp}/rex-hw/`
without contacting another computer. `--local-only` does the same. The
optional X11 input probe builds locally from source if its development
files are available. If you built into another Cargo target directory, set
`CARGO_TARGET_DIR` to it. The kit contains the clients and test tools, not a
Rex server. Obtain a dedicated fixture on the computer running the checks;
do not use the installed Rex binary.

To request a copy, set `SSH_TARGET` to your SSH alias or `user@host` and
`REMOTE_LAB_REX` to the absolute path of your dedicated fixture on that
machine. Set up the known host key and an existing, non-symlinked
`~/.local/share/` that no other user can write to before copying:

```sh
tools/lab/hardware/stage.sh --copy-to "$SSH_TARGET" --remote-rex "$REMOTE_LAB_REX"
```

Only that target is checked. One SSH command checks the fixture path without
running it and checks that `~/.local/share/` and the directories above it are
owned by you or root and are not writable by other users. A directory with the
sticky bit set (such as a 1777 `/tmp`-style directory) is accepted, as the lab
runner does. If the destination's `find` cannot run the check, staging refuses.
It then creates a new private directory under `~/.local/share/`, and unpacks
and verifies the kit there. The kit is sent only after those checks pass, so a
refused copy transfers nothing. The destination needs `tar`, `sha256sum` and a
`find` with `-maxdepth` and `-user`.
Staging does not fall back to another transport, open a Rex session, or
install into `.local/bin` or `.config`. If the copy cannot
be confirmed, inspect the named directory on the destination for a partial
copy before staging again. The verified local kit remains available.

From a terminal on the desktop being tested, run the kit at the path
printed by staging:

```sh
/path/to/rex-ox-kit-…/run.sh --rex /absolute/path/to/lab/rex
```

The directory suffix changes each time you stage. Use a short `TMPDIR` for
staging. If the runner reports a long scratch path, move the kit to a shorter
path or pass a shorter `--scratch` directory inside the kit. Remove the kit
directory when you no longer need it or its results.

Use Python 3.11+ and the normal `rex-gui` runtime libraries. The fixture
has its own HOME, XDG profile, runtime and Rex socket. Only the GUI and
display tools connect to the selected display. The lab does not join the
desktop D-Bus session or use the installed Rex server or client settings.

| Desktop | Checks and tools |
| --- | --- |
| GNOME Wayland | `swipe-wayland`, `palette`, `mixed-dpi`, `keyboard` and `ime`. Use `pgrep` for IME detection. The kit records the version if `gnome-shell` is on PATH. |
| Hyprland | The same five checks with `hyprctl` and `grim`. The additional `theme` check requires Omarchy and `bwrap`. |
| Native Xorg | `swipe-x11` uses `xdotool`, ImageMagick `import` and the bundled XI2 probe. Stage builds the probe with a C compiler and the libXi and libX11 development files. `xinput` adds a device list. Xwayland skips this check. |

On GNOME, the kit reads output names, surface entry and exit, scale and
input events from the fixture's own Wayland log. It skips screenshots and
the natural-scroll preference. It never asks GNOME Shell to run commands
on your desktop. For a move, put the entire window on one monitor and
enter the configured scale percentages from **Settings > Displays**.
Use a different scale on the second display. The kit compares the new
surface scale with the value you entered on each move. Leave the window
fully inside the destination. A window that still spans both displays
cannot confirm the move, even if its scale changed. A missing event
on a move between differently scaled displays fails the check.

| Check | What to expect |
| --- | --- |
| `swipe-wayland` or `swipe-x11` | Try **Swipe**, **Alt-swipe** and **Off** on both sides. Swipe toward the sidebar edge to hide it. Test the reporting pane with **Use trackpad gestures** on and off. The kit records sidebar changes, modifier and axis events and pane bytes. |
| `theme` | Approve an Omarchy theme switch, change it back yourself and judge whether workspace colors followed. |
| `palette` | The kit replaces an included Ghostty palette directory inside the fixture, writes an invalid color and restores valid colors. It also changes colors while the relay is offline. It compares terminal foreground and background replies and counts theme requests. |
| `mixed-dpi` | Move to another monitor and back. Resize, check the ruler, cursor, menu and pane drag, then copy and paste the displayed digits. The kit records the grid and pasted bytes. |
| `ime` | Judge preedit placement and the candidate UI. Commit the displayed example. The kit compares Wayland composition events with the exact pane bytes. |
| `keyboard` | Name the layout and switch to it. Type an AltGr character and a dead-key combination. The kit compares the exact pane bytes with your examples. This check works without an IME. |

On native GNOME 50.6 at 125%, the `palette` check passed with direct
hex colors in a `config-file` include on Rex Server 1.0.1 at r31 and
1.0.2-snapshot.3133 at r41.
The invalid write left the terminal colors unchanged and sent no theme
request during the two-second observation. With the relay offline, the pane
kept the restored colors. After reconnecting at the same revision, it
reported the new foreground and background through OSC 10 and 11. The
relay recorded one theme request by the time each sample matched. The
check does not time when the client read the file. A workspace test
applies the change while delivery is suspended and checks for one queued
request per eligible pane after simulated attachment confirmation.

In a separate check on a physical Fedora 44 desktop with GNOME 50.6
Wayland at 125%, the `theme-demo` workspace and standalone **Settings**
followed three palettes without restarting. Ghostty 1.4.0-1.fc44 and
`rex-gui` shared a disposable `ghostty/config.ghostty` that included
`live/colors.conf` with hex foreground and background colors. The test
replaced the included directory and reloaded Ghostty after valid writes.
Rex Server 1.0.1 ran at r31.

The check compared frames from both Rex windows with OSC 10 and 11
replies from Ghostty and the Rex pane at 12 checkpoints.

- An invalid color left both windows and the pane on the last valid
  palette. The relay recorded no new theme request. Restoring valid
  colors updated all three.
- With **Color scheme** set to **Auto**, a private GNOME settings portal
  supplied light and dark preferences. **Paper** stayed pinned in light
  mode. Dark mode showed the latest palette under **Following Ghostty**.
- A **Paper** preview survived a palette change. **Settings** and the
  pane defaults followed the file. Dismissing the preview revealed the
  new workspace colors.
- Both windows updated while the relay was offline. The pane kept its
  old colors until reconnecting. The relay recorded one new theme
  request for the same block.

The check captured the application's frames before desktop composition.
It left the desktop's appearance preference and Ghostty profile alone.
The [headless GNOME checks](#headless-gnome-compatibility-checks) cover
the same appearance changes and moves between virtual monitors.

On Xvfb with Rex Server 1.0.1 at r31, `display-demo` received the
[Ghostty layout sequence](terminal-client.md#ghostty-with-nested-tmux-on-x11)
through `rex-gui`. The grid went from 125×34 to 95×21. The pane received
exactly `atlas界🙂é€@é` across the paste, resize and layout switches.
XTEST supplied the keys. This leaves physical keyboard input unverified.

If there is only one independent monitor or the scales are equal, the
mixed-DPI check skips. IME skips if no supported framework is running; use
fcitx5, fcitx or IBus. Notification activation is not checked because it
would require the real desktop bus. Keep the scroll direction setting as
it is. The kit records Hyprland's natural-scroll setting and the event
axes, but cannot identify a Mac reference direction. After pressing Enter,
focus the fixture, put the pointer over the terminal and lift your fingers.
Wait for **Go now** before swiping or pressing Alt. A step is **unobserved**
if the fixture never gets focus and pointer entry, or if matching input does
not arrive after arming. The Alt bypass, disabled settings and mouse-report
checks require a full horizontal swipe, not a small movement or no input.
The short and diagonal checks still require those specific motions. The
results keep the focus, pointer entry and axis trace for each step, including
rejected axes. Both Xorg and the Xvfb control need the XI2 probe to confirm
focus and pointer entry. Xorg input from unidentified devices is unobserved.

**Only you change or return the theme.** Before asking for consent, the kit
records the starting name and Ghostty file and link chain. It skips if it
cannot read the direct colors from the known theme directories, or if the
baseline PTY colors disagree. Bubblewrap (`bwrap`) gives the fixture GUI
read-only access to those directories, not the rest of your profile. If
Bubblewrap is missing, the theme step skips. An unavailable sandbox cannot
fall back to an unrestricted GUI. The kit never runs a desktop theme
command or rewrites the real include chain.

After you approve, use Omarchy's own menu to select a different theme
with different terminal colors. Dismiss the menu and focus the fixture.
When prompted, use the menu again to return to the starting theme. The kit
compares the name, path and link chain, file contents and PTY colors with
the baseline. It reports any mismatch and never attempts to fix it. The
timings measure when the source and colors were observed, not the time of
your menu click. If you stop after switching, use the menu to switch back
yourself. The recorded starting theme is in `results.json`.

Type `s` at a prompt to skip a check. Ctrl-C, SIGTERM and terminal close
(SIGHUP) stop at the next safe checkpoint. The kit then reaps its lab
processes before exiting. Rerun the same command to resume; use `--retry CHECK`
to rerun a completed, unobserved or skipped check, and `--only CHECK` for a
subset. Results are written atomically to `results/results.json` under the
kit, with numbered PNGs where capture is available. Use a new results
directory if the kit refuses an older results schema. `--out` and `--scratch`
must be separate private subdirectories of the kit, outside any installed
profile. The lab
uses a private renderer cache. Review screenshots, paths and the input trace
before sharing.

For synthetic verification, use a staged or copied kit in a short private
path outside `/tmp`. The dry run uses headless GNOME and Xvfb with synthetic
input and theme files. It does not count as physical qualification. It
requires GJS for virtual mixed-DPI outputs. The kit checks the
inotify descriptor count before starting a shell. It must be below both
five eighths of the per-user instance limit and that limit minus 48
(80 for a limit of 128). If the limit is unreadable, the cutoff is 80.
Run only one headless GNOME Shell at a time.
Xvfb uses the standard X socket and lock under `/tmp`. To keep those off the
host `/tmp`, run the dry kit with a private `/tmp` mount.

```sh
/path/to/private/kit/run.sh --dry-run --gui "$PWD/target/release/rex-gui" \
  --rex "$REX_FIXTURES/0.1.0-preview.25/rex" \
  --revision 24 --out /path/to/private/kit/results-r24
```

## Headless GNOME compatibility checks

These checks used Fedora 44, GNOME Shell 50.6 on Wayland and Rex Server
1.0.1 at r31. They used a private desktop, bus and client profile.

### Moving a window between scales

The `display-demo` window kept a 120×28 terminal grid at a frame size of
1000×660 logical pixels. The first virtual output ran at 1440×960 and
100%. The second ran at 2560×1600 and either 125% or 200%. The Wayland
trace showed the surface entering and leaving the outputs and receiving
the corresponding scale changes.

| Scale | Maximized grid | Grid after restoring |
| --- | --- | --- |
| 100% | 175×42 | 120×28 |
| 125% | 251×59 | 120×28 |
| 200% | 155×35 | 120×28 |

The ruler and cursor stayed aligned. The pane context menu opened near
the click at all three scales. At 200%, the first screenshot did not
show the menu. Two repeat moves with a check of the pointer position
showed the menu both times.

Dragging the split divider at 100% grew the pane from 58 to 68 columns.
Dragging it back at 200% restored 58 columns.

At each scale, a virtual keyboard sent dead acute then E and AltGr+5
on `us(intl)`, then AltGr+Q and dead acute then E on `de`. After a paste
from the private clipboard, the pane contained exactly `é€@é0123456789`.
With IBus 1.5.34 and libpinyin 1.16.5, typing `nihao` showed preedit at
the cursor. The pane received nothing until Space committed `你好` once.
Screenshots showed candidates below the preedit at all three scales.
At 200% the first capture missed the popup. A repeat with the fixture
pane focused in a split showed it.

The run did not check physical monitor moves, native Xorg, hand typing,
copying a selection or dragging a pane by its header.

### Following Ghostty with automatic appearance

The open `theme-demo` workspace and **Settings > Themes** followed a
replacement palette directory without restarting. The file
`ghostty/config.ghostty` included `current/palette.conf` with direct hex
colors. Ghostty 1.4.0-1.fc44 confirmed the valid colors with
`ghostty +show-config`. Screenshots, OSC 10 and 11 replies and the relay
log showed how the changes reached the windows and terminal.

- With **Color scheme** set to **Auto**, the client followed the light
  and dark preferences from the GNOME settings portal. Changing the
  palette left **Paper** active in light mode. Returning to dark mode
  revealed the latest colors from **Following Ghostty**.
- An invalid background kept the previous colors and sent no new theme
  request. Restoring valid colors updated both windows and the pane.
- A **Paper** preview in **Change Theme** stayed visible across a palette
  change. **Settings** and the terminal defaults followed the file.
  Escape revealed the new colors in the workspace.
- While the relay was offline, both windows changed but the terminal
  kept its previous defaults. After reconnecting, the relay recorded
  one new theme request for the same block and the pane reported the
  latest colors.

## Hold and release one GUI's reply

Use the marker-enabled build from the handoff case and a fresh lab name.
On X11, also install GJS and the GTK 4 introspection bindings. The driver
owns the clipboard in Xvfb or sets it through the private GNOME compositor.

```sh
tools/lab/ownership_gui.py late-x24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --revision 24 --backend x11 --case late
```

Repeat with `--backend gnome` and the same revision pins as the handoff.
Run both backends on stable Rex Server 1.0.1 at revision 30 as well.
The reader connects directly to the private server. The gate is scoped to
A's identified workspace socket and a single reply. Its report distinguishes
`armed`, `captured` (Rex replied and the relay buffered the frame), `release`,
and `released`. The cut case reports `captured` and `cut`. A cancelled or
expired gate fails the run. Use `relay hold METHOD MS` for a fixed delay.

The cases cover a superseded switch, a still-wanted switch after B closes a
pane, a divider reply released after B removes the split, addressed pastes
with A's first reply in flight, and a cut during attach followed by resume
and clean relaunch. When B uses Undo Close in the shared tab, the restored
pane takes B's size, and the surviving pane keeps A's size. Checkpoints
compare direct attachments, server focus and layout, actual PTY grids, and
fresh per-process paint. The PTY fixtures report counts and compare each
sender's order independently. The JSON checkpoints use run-local aliases
and omit request IDs, reconnect tokens and clipboard contents.

Use a separate copy of the marker-enabled binary if running a normal Cargo
build or workspace tests concurrently. Cargo can replace `target/debug/rex-gui`
with a binary built without the paint markers.

## Check a tab's panes moving into a float

Rex has no single call that turns a tab into a floating pane in another tab.
The float probe records what an independent client sees during the sequence
of calls that does it. It needs no display and does not launch rex-gui.

```sh
tools/lab/float_tab_probe.py float-r24 --rex "$REX_FIXTURES/0.1.0-preview.25/rex" \
    --revision 24 --source split3
tools/lab/float_tab_probe.py float-r24-hold --rex "$REX_FIXTURES/0.1.0-preview.25/rex" \
    --revision 24 --source split3 --fault hold --step 3
```

Use a fresh lab name for each run. Run stable 1.0.1 at `--revision 30`, and
snapshot.2683 at `--revision 20` for the floor. Both clients must select the
exact revision. A stable CLI connection that selects r31 is not r30 evidence.

The writer connects through a recording relay. The reader connects directly
and attaches on its own. The session has three tabs: a shown destination D
with two tiled panes and an older floating pane, a background source tab T,
and a third tab U. `--source` sets T's layout: `single`, `split2` (two panes
one above the other) or `split3` (two side-by-side panes above a third).

The writer moves T's first pane beside a destination pane with
`session.move_block`, floats it with `session.float_block`, then moves each
remaining pane beside a pane already in the float. Each of those moves uses
the original split's direction and before-ratio, so the float rebuilds T's
split with the same running panes. That is one request per pane plus the
float. After each reply, the probe waits for the reader's own view event and
checks the reader's view against the documented result of that one step.
The view covers tab order, active tab, layers, bounds, split trees and the
destination's focus. Every running pane must be placed exactly once. Each
source pane's PTY paints a new numbered marker, and the reader must find it
in that pane's screen at every checkpoint.

`--fault` applies to the write named by `--step`:

- `refuse` sends an invalid version of that write: a move anchored on its own
  pane, or float bounds outside the tab. Rex must reply `bad_request`, and
  the writer's and reader's views must be unchanged at the same revision.
- `hold` lets Rex apply the write, then the relay holds its reply past the
  writer's deadline. The reader must see the change. The probe then releases
  the reply and checks that it reports success at the revision the reader saw.
- `cut` lets Rex apply the write, then the relay closes the writer's
  connection instead of delivering the reply. The reader must see the change.

After any fault the writer sends no further placement or close; it only reads
the view. The probe checks the relay's record of every writer connection:
exactly the planned moves and floats up to the faulted step, no repeat, no
`session.new_window` or `session.set_layer_state`, and no
`session.close_window`, `session.close_layer`, `session.close`,
`session.destroy` or `block.close`. The relay doesn't record other layout
requests, such as `session.swap_blocks`, so this check doesn't cover them. The
run passes only if the lab tears down with nothing left running.

On r20, r24 and r30, each source and fault produced the same layouts:

- The first move tiles the pane to the right of the anchor in D. The pane
  had focus in its tab, so it takes focus in D. A one-pane source tab
  closes. Another client sees this tiled split until the float arrives.
- The float restores D's original tiled split and puts the pane in a new
  floating layer in front of the older one. Focus stays on the pane.
- With a split source, the reader sees the split divided between the float
  and the shrinking source tab after each step. The source tab closes with
  its last pane. The finished float matches the source's directions, ratios
  and pane order. It is a new layer in D, not the source tab. Focus ends on
  the last pane moved that had focus in the source tab, not on the source
  tab's originally focused pane. Rex doesn't document which pane gets focus
  in a tab whose focused pane leaves. The lab servers chose the first pane of
  the remaining sibling, and the probe accepts any pane there.
- A refusal at any step leaves every earlier step in place: a tile in D after
  a refused float, or a partial float beside a smaller source tab after a
  refused move.
- After a held reply or a cut, the reader sees the applied step. After a cut,
  its view is one revision newer than the step, with the same layout.

The probe has one writer and does not test a peer that changes the layout
between the calls. The reader is a wire client, not rex-gui.

### Check Float Tab in rex-gui

Build `rex-gui` with `--features terminal-bench`. Use a short, private `TMPDIR`
under `/var/tmp`, a dedicated server fixture, and a fresh name for each
case. `--revision` checks both handshakes. The GUI negotiates by default;
add `--pin` when testing a lower revision on a newer server.

```sh
tools/lab/float_tab_gui.py float-menu-x24 --case menu --backend x11 \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --revision 24 --bin target/debug/rex-gui
```

Run `menu`, `palette`, `key`, `refuse`, `lost`, and `only` on X11 and native
GNOME Wayland (`--backend gnome`), at r24 and at stable 1.0.1's default r31.
Use `--pin --revision 30` to reproduce the stable r30 check.
Pass `--shots DIR` to keep images in an existing directory outside the lab.
The X11 `palette` case also accepts `--clip`; the `menu`, `palette` and
`only` cases accept `--before` with a build that lacks Float Tab.

The menu check opens a background tab's menu and holds the move reply until
the reader and window show the intermediate tile. It runs with Autobalance
Splits on and checks minimize, restore, move, resize, and dock. The palette
and shortcut checks visit a non-adjacent destination before the source to
check the visit history. The palette check closes a pane beforehand and
confirms Undo Close brings it back afterward. The disabled checks click
both rows without changing the layout, for a tab with a floating layer
and for a sole tab.

The refusal check changes one float request to use invalid bounds and
forwards Rex's refusal. The lost-reply check holds Rex's reply past the
client deadline while view events pass through, then releases it. Both
check that there was only one move and one float. The reader checks tab
order, focus, pane inventory, clients, attachments, and ownership. The
window's painted float is measured against the bounds Rex reported, and
the pane supplies a fresh marker and the grid measured inside its PTY.
The relay counts all terminal stream opens, including a replacement of an
old stream. The lab tears down and checks that no processes remain.

Repeat `menu` and `palette` with `--source split2` and `--source split3`.
The reader compares the full tree before and after, checks the layout and
focus, and reads fresh markers from the running PTYs. Run `--case hold-third
--source split3` to hold the third placement reply past the GUI's deadline.
The reader checks that two panes are already floating and the remaining
pane is still in the source tab. The lab saves the GUI notice with
`--shots DIR` and checks that releasing the reply neither changes the
layout nor sends another move.

## Record where directional focus lands

The focus probe records which pane Rex focuses for
`session.focus_direction`. It needs no display and does not launch a
client. For each case it creates a session with synthetic panes, focuses
them in a set order, sends one move from the last one, and prints a JSON
line with the layout fractions, the focus order and the pane Rex chose.

```sh
tools/lab/focus_direction_probe.py focus-r31 \
    --rex "$REX_FIXTURES/1.0.1/rex" --revision 31
tools/lab/focus_direction_probe.py focus-r55 \
    --rex "$REX_FIXTURES/1.0.2-snapshot.3468/rex" --revision 55
tools/lab/focus_direction_probe.py focus-r57 \
    --rex "$REX_FIXTURES/1.1.0-preview.1/rex" --revision 57
```

Use a fresh lab name for each run. Add `--case NAME` to run one case;
repeat it for more. The cases cover ties broken by recent focus, wrapped
moves with and without a pane in line with the origin, moves between tiled
and floating panes, a minimized float, a float that covers a tile, and
moves with tiled or fullscreen zoom. The zoom cases report the zoom kind
before the move and the zoomed pane, if any, afterward. To compare tie
rules across API revisions, run the same cases at r30 and r31 on each
build. The probe tears down its lab on exit.

`every_probed_case_matches_the_server` in
`crates/core/src/focus_direction.rs` lists every case with the answer
recorded on 1.0.2-snapshot.3468 at r55 and 1.1.0-preview.1 at r57. When a
server build answers differently, record it in
[Rex API compatibility](rex-api-compatibility.md#directional-pane-focus).

## Fonts

A lab sees the system fonts plus `~/.local/share/fonts`, `~/.fonts` and
`$XDG_DATA_HOME/fonts` as resolved before entering the lab. The kit writes
`fonts.conf` inside the lab, includes `/etc/fonts/fonts.conf`, and adds those
font directories as plain `<dir>` entries. Every process, including headless
GNOME and `rex-gui` on either display backend, gets `FONTCONFIG_FILE` pointing
to that file. Font files are only read; the preferred font cache stays under
`cache/fontconfig` inside the lab. HOME, XDG directories, settings and the
Rex socket remain isolated. External fontconfig overrides and per-account
fontconfig settings are not imported.

`check` and `gui start` print a one-line warning if `rex-gui`'s default
terminal family resolves to a different family or `fc-match` fails. The
expected family is read from `rex-gui`'s source. This warning does not block
a launch. The font-configuration and default-font warning unit tests
(`tools/lab/test_fonts.py`) run in CI as part of `scripts/check.sh`.

For screenshots that must match on another machine, put the same font files
(including bold and italic faces) in one directory and export it before
starting the lab:

```sh
export REX_LAB_FONT_DIR=/path/to/screenshot-fonts
lab gui start --bin target/debug/rex-gui --session s1 \
    --settings '{"font_family":"JetBrains Mono"}'
```

With `REX_LAB_FONT_DIR`, the kit uses only the system configuration plus that
one directory, not the real home font directories. Keep it set for every lab
command, including `gnome start`, and restart running processes after changing
it. The directory must exist. Pin its font files, the selected family, system
fonts, theme and scale as well for reproducible rendering: system fallback
fonts still differ across machines.

## Input

`input` takes tokens, the same on X11 and Wayland, with screen coordinates,
which are the coordinates of a screenshot:

| Token | Does |
| --- | --- |
| `ctrl+shift+p`, `enter`, `esc` | a key or chord, by keysym name |
| `text:any text` | types it, adding Shift on X11 where the keymap needs it; GNOME injects keyvals |
| `move:X,Y` | moves the pointer |
| `click`, `click:N`, `rclick` | presses and releases button 1, N, or 3 |
| `press:N`, `release:N` | one half of a click |
| `keydown:Shift_L`, `keyup:Shift_L` | holds or lets go of a key between other tokens |
| `scroll:N` | N wheel notches down, or up when negative |
| `swipe:DY[xN][@MS]` | headless GNOME only: N continuous finger-scroll deltas of DY logical pixels, MS apart (defaults 1 and 8), then a vertical finish. Positive DY scrolls down |
| `swipe-x:DX[xN][@MS]` | headless GNOME only: horizontal finger-scroll deltas with the same defaults, then a horizontal finish |
| `sleep:S` | waits |

So a Shift+right-click is `keydown:Shift_L rclick keyup:Shift_L`.

The [touchpad momentum study](lab-scroll-momentum.md) compares direct
scrolling with a lab prototype. To test the client, compare the same `swipe`
with `scroll_momentum` off and on, keeping `smooth_scrolling` on and using
natural motion for both runs.

### Window focus

`gui start` waits for the new workspace window to take focus on both displays.
On bare Xvfb this gives the window X input focus without resizing it, so
`rex-gui` draws it active and treats the visible tab as seen. Xvfb has no
window manager to focus a second window, or to return focus after it
closes. Use these commands before sending keys to a different window:

```sh
lab windows                      # window IDs and titles
lab activate ID                  # raise the window and give it keyboard focus
```

`activate` returns only once the window has the keyboard: on X11 when the
X input focus is the window, on GNOME when the shell reports it focused
with the overview hidden and no modal dialog. Keys sent next reach it, so
there is no need to wait first.

In Settings, Ctrl+F and typing work once the window has focus. Esc
clears a search or dismisses a menu or dialog; neither Esc nor Ctrl+W
closes Settings itself in rex-gui. A normal X11 window-manager close
request (`WM_DELETE_WINDOW`) does close it. Bare Xvfb supplies no Close
button: use a GNOME lab to test the window controls, or restart `rex-gui`
with `gui stop` and `gui start` to dismiss Settings on bare Xvfb.

## Provision a private managed-X11 fixture

The managed-X11 rows below use **private-xfwm-bwrap-v1**: unmodified Arch
Linux x86-64 Xfwm 4.20.0-2 and Xvfb 21.1.25-2, with private Xfconf and
libraries. Extracting Xfwm and setting `XDG_DATA_DIRS` alone is insufficient:
its compiled-in defaults path is `/usr/share/xfwm4/defaults`. The wrapper
below supplies that path with a temporary Bubblewrap mount overlay, not an
ELF relocation or files installed on the host. Keep this setup and its
verification logs alongside the separately hash-verified Rex fixtures.

This is a recipe for an Arch-compatible runtime, not a portable rootfs. It
needs GTK 3, GLib/GIO, Cairo/Pango/GdkPixbuf and the normal X11 runtime
libraries; check both executables with `ldd` below. The display drivers also
need Python's GTK 4 introspection bindings for the non-Rex test window,
`xauth`, `dbus-daemon`, and `xrandr`. The private WM smoke used GTK 3.24.52,
GLib 2.90.1, D-Bus 1.16.2, and Bubblewrap 0.13.1. Bubblewrap must support
`--overlay-src`/`--tmp-overlay`, with user namespaces and unprivileged overlay
mounts enabled. A host that disallows them must skip this fixture, not patch
the signed executable or fall back to the desktop WM.

Use an up-to-date, trusted distribution Arch public keyring; do not fetch
unknown signing keys in response to a verification failure. This Bash setup
downloads pinned packages and detached signatures into scratch, verifies each
before extraction, and does not install packages system-wide:

```sh
set -euo pipefail
umask 077
: "${REX_FIXTURES:?set an absolute private fixture directory outside /tmp}"
mkdir -p "$REX_FIXTURES"/{downloads,gnupg,xfwm-root,xvfb-root}
export GNUPGHOME="$REX_FIXTURES/gnupg"
gpg --batch --import /usr/share/pacman/keyrings/archlinux.gpg \
    >"$REX_FIXTURES/keyring-import.log" 2>&1
while read -r name package; do
    archive="$package-x86_64.pkg.tar.zst"
    url="https://archive.archlinux.org/packages/${name:0:1}/$name/$archive"
    for suffix in '' .sig; do
        curl -fSL "$url$suffix" -o "$REX_FIXTURES/downloads/$archive$suffix"
    done
    gpg --batch --status-fd 1 --verify \
        "$REX_FIXTURES/downloads/$archive.sig" "$REX_FIXTURES/downloads/$archive" \
        >"$REX_FIXTURES/$package-signature.log" 2>&1
    dest=xfwm-root
    if [ "$name" = xorg-server-xvfb ]; then dest=xvfb-root; fi
    tar -xf "$REX_FIXTURES/downloads/$archive" -C "$REX_FIXTURES/$dest"
done <<'PACKAGES'
xfwm4 xfwm4-4.20.0-2
xfconf xfconf-4.20.0-2
libxfce4util libxfce4util-4.20.1-1
libxfce4ui libxfce4ui-4.20.2-1
libwnck3 libwnck3-43.3-1
startup-notification startup-notification-0.12-9
libxres libxres-1.2.3-1
xorg-server-xvfb xorg-server-xvfb-21.1.25-2
PACKAGES
(cd "$REX_FIXTURES" && sha256sum downloads/*.pkg.tar.zst > arch-SHA256SUMS)
for executable in usr/bin/xfwm4 usr/lib/xfce4/xfconf/xfconfd; do
    LD_LIBRARY_PATH="$REX_FIXTURES/xfwm-root/usr/lib" \
        ldd "$REX_FIXTURES/xfwm-root/$executable"
done | tee "$REX_FIXTURES/xfwm-ldd.log"
ldd "$REX_FIXTURES/xvfb-root/usr/bin/Xvfb" | tee "$REX_FIXTURES/xvfb-ldd.log"
# Stop here if either log contains "not found" or a version/loader error.
```

Save this wrapper as `$REX_FIXTURES/xfwm4` and make it executable. It is for
**driver-owned** DISPLAY/XAUTHORITY, HOME/XDG directories and session bus
only. The environment checks prevent accidental omissions; they do not prove
that a supplied display or bus is private. The lab supplies these values and
starts its own `dbus-daemon`; do not run the wrapper from a desktop terminal
with the desktop environment. Explicitly starting the private `xfconfd`
avoids D-Bus activating a service with a compiled-in host executable path.

```bash
#!/usr/bin/env bash
# private-xfwm-bwrap-v1
set -euo pipefail
F=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
: "${DISPLAY:?}" "${XAUTHORITY:?}" "${DBUS_SESSION_BUS_ADDRESS:?}" "${HOME:?}"
: "${XDG_CONFIG_HOME:?}" "${XDG_CACHE_HOME:?}" "${XDG_RUNTIME_DIR:?}"
export LD_LIBRARY_PATH="$F/xfwm-root/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export XDG_DATA_DIRS="$F/xfwm-root/usr/share:/usr/local/share:/usr/share"
export XDG_CONFIG_DIRS="$F/xfwm-root/etc/xdg"
export GDK_BACKEND=x11
wm= conf=
cleanup() {
    trap - EXIT HUP INT TERM
    for pid in "$wm" "$conf"; do
        if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || true; fi
    done
    for pid in "$wm" "$conf"; do
        if [[ -n $pid ]]; then wait "$pid" 2>/dev/null || true; fi
    done
}
trap cleanup EXIT
trap 'exit 143' HUP INT TERM
"$F/xfwm-root/usr/lib/xfce4/xfconf/xfconfd" &
conf=$!
bwrap --die-with-parent --bind / / \
    --overlay-src /usr/share --tmp-overlay /usr/share \
    --ro-bind "$F/xfwm-root/usr/share/xfwm4" /usr/share/xfwm4 \
    -- "$F/xfwm-root/usr/bin/xfwm4" "$@" &
wm=$!
wait "$wm"
```

The writable root bind preserves the driver's private profile and bus socket;
this overlay solves the data-path dependency, not general filesystem
sandboxing. Host `/usr/share` is only overlaid inside this mount namespace,
and the signed Xfwm bytes are unchanged. The wrapper stops and reaps only
its own two children on exit. Do not remove the fixture directory while a
lab uses it.

Expose the extracted Xvfb executable directly on PATH. A shell wrapper that
changes `argv[0]` fails the lab's recorded-process identity check even if
Xvfb starts successfully.

```sh
chmod +x "$REX_FIXTURES/xfwm4"
export PRIVATE_XFWM="$REX_FIXTURES/xfwm4"
export PATH="$REX_FIXTURES/xvfb-root/usr/bin:$PATH"
export TMPDIR=/absolute/short/private/scratch
mkdir -p "$TMPDIR"
```

A ready fixture publishes `_NET_SUPPORTING_WM_CHECK` and advertises
`_GTK_FRAME_EXTENTS` in `_NET_SUPPORTED` on its authenticated private display.
The driver checks these before adding the synthetic panel and requires the
published work area to exclude its 48-device-pixel top strut. The second-output
row additionally requires RandR 1.5 or later and an Xvfb connector named
`screen` (`xrandr --query` on the **lab display**, not the desktop). It creates
two logical monitors on that one connector, not two physical outputs. The
pinned Xvfb smoke reported RandR 1.6 and `screen connected`. Keep package
signatures, checksums, runtime versions and setup failures with the run logs;
a display-only WM smoke is not a server-backed product qualification.

## Trace tab drags past the window edge

Build the marker-enabled GUI. Run each backend with a fresh lab name and
preview.25 at r24 or stable 1.0.1 at its default r31. To reproduce r30, add
`--api-revision 30` and set `--revision 30`:

```sh
cargo build --locked -p rex-gui --features terminal-bench
tools/lab/tab_drag_out.py drag-x24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --backend x11 --revision 24
tools/lab/tab_drag_out.py drag-w31 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/1.0.1/rex" --backend gnome --revision 31
```

The driver needs Python with GTK 4 introspection for a non-Rex window. It
also opens a second Rex workspace. It uses native Wayland on headless GNOME
or Xvfb at 1.25×, with animations on. Repeat the GNOME checks with
`--window-state maximized` and `--window-state tiled` to drag past an edge
without a shadow inset. Pass `--shots` to save screenshots in an existing
directory outside the lab. Use a short private `TMPDIR` outside `/tmp`.
The driver stops the display, server, and clients before returning.

For managed X11, use the [private-Xfwm setup](#provision-a-private-managed-x11-fixture)
above. It is shared with the float-header driver described below: it uses only
the lab's authenticated Xvfb, private session bus and HOME/XDG directories,
and reserves a 48-device-pixel top panel with EWMH struts. The driver does not
install Xfwm. The following **trace-mode** commands are documented invocations,
not qualified managed-X11 trace runs; the recorded trace matrix below covers
bare X11 and GNOME only.

```sh
tools/lab/tab_drag_out.py drag-managed-x24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --backend x11 --revision 24 --api-revision 24 \
    --xfwm "$PRIVATE_XFWM" --window-state maximized
tools/lab/tab_drag_out.py drag-managed-x30 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/1.0.1/rex" --backend x11 --revision 30 --api-revision 30 \
    --xfwm "$PRIVATE_XFWM" --window-state maximized
```

The stable command has no API cap. The driver verifies both native
maximized state and visible-frame geometry against the published panel work
area. Outside managed drops target two pixels above the top frame edge, inside
the private display. Bare X11 still rejects maximization without `--xfwm`; tiled
windows remain GNOME-only.

For each layout the driver repeats the same drags with tracing off and on.
It compares ordered request names from both GUI profiles, without arguments,
and checks session membership, tab order, selection and live GUI attachments.
An inside reorder sends one move. In both tracing modes the relay holds
its reply for 500 ms and the driver requires a notification-driven view
read on the same connection before the reply. It then compares the full
request sequences. An inside sidebar drag onto a session label sends one
transfer; only that comparison ignores asynchronous view refreshes and
terminal setup requests.
Returning over another tab after leaving the visible frame, releasing
outside, and pressing Escape while held outside all leave the order
unchanged. Outside releases can open a tab window; the driver closes it
between measured gestures. A drag-out has the same PTY size and ownership
effects as **Show Tab in Its Own Window**. The trace fixture uses an
already-shown tab and ignores ordinary size reports and view reads for
these releases. The lost-grab case activates the other
window and hides the source while the button is held.

The marker build writes at most 4,096 events per process plus a truncation
notice to stderr, and only when the lab opts in. It writes no terminal text,
titles, absolute pointer positions, or GUI-managed log files. Each JSON gesture
reports the receiving surface, local position, logical size, scale, button,
event order, and whether the sample is outside the visible frame. The
Wayland result uses the last motion on the source surface, not the button
event's cached position or a desktop pointer query.
A missing or unusable release is marked `blocked` on that sequence. The
forced loss is a cancellation control, not grounds to reject every drag on
that backend. The driver exits nonzero for a request mismatch, a changed
server outcome, or an unexpected event sequence or unusable release in the
unforced cases.

### Check drag-to-window

Use `--product` with the same marker build. Run the preview.25 and stable
fixtures on both displays. For example:

```sh
tools/lab/tab_drag_out.py drag-product-x24 --product --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --backend x11 --revision 24 --api-revision 24
tools/lab/tab_drag_out.py drag-product-w30 --product --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/1.0.1/rex" --backend gnome --revision 30 --api-revision 30
```

The driver uses native pointer events on all four tab-strip locations. It
opens inactive, selected and only tabs, drops across another window, and
checks out-and-back, Escape, and lost-grab cancellation. It checks that
another drop of the same tab requests activation of the existing window
(the desktop can deny it), and that a different tab produces a fresh
"Restore the other tab to this window first." notice. An ordinary reorder
and a sidebar label transfer must still work. In the Left and Right layouts
the driver also drops a tab at the top, in the middle and at the end of the
peer session's rows, and checks its place and that its program still
answers. Repeat the GNOME runs with
`--window-state maximized` and `--window-state tiled`. The qualified managed
floating command explicitly uses `--product --layout above`; it must not be
confused with the unqualified trace command above:

```sh
tools/lab/tab_drag_out.py drag-managed-product-x24 --product --layout above \
    --bin target/debug/rex-gui --rex "$REX_FIXTURES/0.1.0-preview.25/rex" \
    --backend x11 --revision 24 --api-revision 24 --xfwm "$PRIVATE_XFWM"
tools/lab/tab_drag_out.py drag-managed-product-x30 --product --layout above \
    --bin target/debug/rex-gui --rex "$REX_FIXTURES/1.0.1/rex" \
    --backend x11 --revision 30 --api-revision 30 --xfwm "$PRIVATE_XFWM"
```

For the managed-maximized product rows, use fresh names and add
`--window-state maximized` to each command. **Maximized** managed-X11 product
runs are restricted to Above and check outside release, out-and-back and
Escape. The floating CLI is not restricted to Above, but only its Above row
was qualified with this WM. For each maximized gesture the JSON report keeps
Main's visible frame and both EWMH maximize flags before press, after open,
before and after window-close Restore, or after cancellation as applicable.
The frame must still match the panel-adjusted work area and both flags must
remain set at each checkpoint.

Managed openings require a reachable tab-window title strip and usable hit
rectangles for Restore, Minimize, Maximize and Close wholly within both the
visible frame and the work area. This is a geometry check, not a native click
test of every control. Floating product rows click the source tab's Restore
chip. `--clip` is limited to floating X11 product runs.

Two additional private-Xfwm drivers exercise floating Above-layout sources:

```sh
tools/lab/tab_drag_edges.py drag-edges-x24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --revision 24 --api-revision 24 --xfwm "$PRIVATE_XFWM"
tools/lab/x11_second_output.py drag-second-x24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --revision 24 --api-revision 24 --xfwm "$PRIVATE_XFWM"
```

Repeat with stable 1.0.1 at r31 without the cap. The edge driver tests all
four edges and corners. It requires one positioned marker and one valid
numeric request with the same timestamp in each opening's time window, and
rejects stray markers. Each passing opening row reports the logical request
(`requested_logical_bounds`), `scale`, mapped device-pixel buffer
(`initial_bounds`), visible frame (`visible_frame`) and control hit rectangles,
without requiring the WM to honor the requested origin. Repeat drops must
emit neither placement marker and must reuse the same native window; the
report checks actual activation and stacking, not just the activation request.

The second-output driver requires `xrandr`, RandR 1.5 or later, and the single
Xvfb connector `screen` from the [pinned setup](#provision-a-private-managed-x11-fixture).
It tests logical monitors, not physical dual-output or mixed-DPI setups.
Both drivers retain the independent view and PTY checks. `--shots` writes
only screenshots to its specified directory; the edge report does not need
it to retain the numeric comparison. To export raw paint, GUI and WM logs
from the edge driver, explicitly pass `--raw-logs` with an existing owner-only
directory outside the lab (for example, mode 0700).

Bare X11 runs at 1.25×; the driver checks the mapped window and its controls
against the release point and screen bounds. Managed X11 can override the
placement request, which uses the monitor-specific work area when published
and otherwise falls back to the desktop-wide work area clipped to the
monitor, or to monitor bounds. On native GNOME Wayland the driver checks
an in-app marker for the size-only path, not a protocol position assertion.

With `REX_TERM_BENCH_LOG` set in the lab's private GUI environment, each
new drag-opened tab window writes `NS tab-drop-placement true|false` to that
paint-marker log. A positioned X11 request also writes
`NS tab-drop-requested-bounds X Y WIDTH HEIGHT` with the same monotonic
nanosecond timestamp. These are the proposed outer window bounds in logical
pixels (including the client shadow), before the window manager maps or
adjusts the window; multiply by the display scale when comparing with native
device-pixel geometry. Negative and fractional coordinates are retained.
Size-only paths write `false` and no requested rectangle, and reactivating an
existing tab window writes neither marker. The rectangle is lab-only evidence
of the request, not a claim that a managed window mapped there. Unlike the
window-local stderr gesture trace, this opt-in paint-marker log includes the
proposed desktop coordinates; review it before sharing.

An independent client compares the session inventory and full view, with
its revision, before and after the drag and Restore. With existing size
ownership, the view and revision must stay unchanged. The unprimed case
(`--layout unprimed` to run it alone) leaves the inactive tab unvisited and
unowned. It requires exactly one ownership claim and one resize for the
dragged pane, matching the actual PTY grid. It closes the tab window to
Restore without resizing it to uncover the chip. Only that pane's owner and
the view revision may change, exactly as for **Show Tab in Its Own Window**.
View reads are allowed, but not selection, reorder, transfer, pane focus,
or close requests. The driver also checks live clients, attachments,
terminal streams, and fresh PTY markers in the window presenting each pane.
Pass `--shots` to save images of the tab
window and its dimmed chip or sidebar row. On X11, `--clip` writes a silent
clip of an out-and-back drag and an outside release to the same directory.

## Trace float-header drags past the window edge

Use the same `terminal-bench` build and private lab setup as for tab drags:

```sh
tools/lab/float_drag_out.py float-x24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --backend x11 --revision 24 --api-revision 24
```

Repeat on native Wayland with `--backend gnome`, and on both backends with
stable 1.0.1 at `--revision 31` without the cap. `--window-state maximized`
uses GNOME by default. For a reproducible managed-X11 row, pass an explicit
private Xfwm executable as well:

```sh
tools/lab/float_drag_out.py float-managed-x24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --backend x11 --revision 24 --api-revision 24 \
    --xfwm "$PRIVATE_XFWM" --window-state maximized --split
```

`--xfwm` starts that executable only on the lab's authenticated Xvfb display,
with a private session bus and private HOME/XDG directories. Use the
[versioned private-Xfwm setup](#provision-a-private-managed-x11-fixture) above
for the runtime libraries, private configuration service and compiled-in
defaults path. The driver does not install or download Xfwm. The fixture creates an unnamed
48-device-pixel top panel with EWMH struts, requires the published work area
to exclude it, and verifies that the source really is maximized to that area.
The outside-drop check requires a reachable destination title strip below the
panel, not an exact placement that a window manager may override. Managed
rows support `edge`, `return`, `escape`, and `escape-over-tile`; bare X11
still has no window manager and rejects `--window-state maximized` alone.
Repeat this row with stable 1.0.1 at r31 without the cap. These checks use only
private display/server fixtures, never the running desktop or installed server.

`--clip` is X11-only and records passing drag-out,
out-and-back or Escape cases in `--shots`. Repeat `--case` to select
individual gestures. `--trace-only` checks a baseline that only moves the
card. Add `--split` to test a three-pane card with horizontal and vertical
splits. The driver checks that the destination fits every original grid and
that each pane takes only its addressed input even after a peer changes focus.
Use `--undersized --case right` to check a card whose held preview grows
beyond its settled size.

Add `--divider-after-drop --split` to compose native drag-out with a divider
drag in the held pane window, rather than opening the split via its menu:

```sh
tools/lab/float_drag_out.py float-divider-x24 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --backend x11 --revision 24 --api-revision 24 \
    --split --case right --divider-after-drop
```

Repeat on GNOME Wayland and at stable r31. For the maximized Xfwm row use
`--xfwm "$PRIVATE_XFWM" --window-state maximized --case edge` instead of
`--case right`. The follow-up requires a passing outside release, cannot be
combined with `--trace-only` or `--clip`, and runs after the ordinary drag and
split-input checks. Its relay delays the divider reply for three seconds.
Drop, held preview, and the interval before confirmation must send no input,
ownership, or PTY resize requests, even after the independent reader sees
the new ratio. After confirmation, each changed leaf must receive exactly
one resize at its final destination grid, with no duplicates, intermediate
sizes, or requests for the tiled pane. The three-pane fixture requires all
three grids to change. The presenter and its Restore capsule must remain
open, attachments and PTY input counters must remain unchanged, and the
follow-up then clicks Restore. `--shots` also captures the settled divider.
A timed-out mutation fails the fixture; it is never retried.

This driver checks the release event's own window-local position, not the
last motion. An inside release commits one bounds update. An outside
release lends the card to its own window without a bounds, focus, ownership
or PTY resize request. The hold applies only in the drag-opened window. A
client resize edge, a maximize gesture, or a changed and confirmed divider
drag resumes ordinary sizing there. Restore, including automatic return
after a settled misfit in any pane, puts the whole card back inline under
Main's ordinary sizing and ownership rules, including claiming a vacant pane.
A fresh-client reconnect retires the window. The outside fixture keeps the
owner and Main geometry unchanged
and starts with the tiled pane focused; a second client checks the view,
including its revision, and the driver checks each PTY’s grid and input through
open and Restore. Escape restores the original card position before the button
is released. The
later motion and release must not move the card, write bounds, or send any
bytes to the PTYs. In `escape-over-tile`, the pointer returns over a tiled
pane with all-motion mouse reporting enabled before the button is released.
The driver checks that every PTY receives zero bytes through the release,
then moves the pointer again and checks that only the tiled pane receives a
report.

## Check Compose after closing a tab menu

Run the check with a fresh lab name and a dedicated Rex fixture:

```sh
tools/lab/tab_menu_compose.py compose-x27 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/0.1.0-snapshot.2742/rex" --revision 27
```

On Xvfb, the driver holds AltGr+apostrophe in US International and
Shift+Insert with Compose on Insert. It dismisses the tab menu, releases
the modifier, and lets the key repeat. The next letter typed in the pane
must stay unaccented. The driver also checks with repeat off, with the key
held across a window focus change, and with the release outside the window.
A fresh press of the same key can still start a sequence that produces `é`.

Run with `--backend gnome` for the Wayland control: Compose started in the
menu must not carry into the pane, but a fresh sequence in the pane works.
`--revision` checks the revision the GUI actually negotiated. Use
`--api-revision 20 --revision 20` for the client floor. `--shots` saves
screenshots to an existing directory outside the lab. The driver stops
the private server and display on exit.

## Check Show Tab in Its Own Window

Build rex-gui with `--features terminal-bench` for the paint markers. Use
`--case public` to click the normal tab menu, palette and Restore controls.
This case does not enable the lab shortcuts for showing and restoring the presenter. Run a toolbar layout (`--chrome
above` or `--chrome below` on X11; `--chrome below` on headless GNOME)
and `--chrome left` on both backends. Use preview.25 at r24 and stable 1.0.1
at default r31, and pass `--revision` to check the handshake.

```sh
cargo build --locked -p rex-gui --features terminal-bench
tools/lab/presenter_window.py show-x31 --case public --bin target/debug/rex-gui \
  --rex "$REX_FIXTURES/1.0.1/rex" --revision 31 --backend x11 --chrome above --clip --out "$PWD/show-x31"
```

The report compares tab order, focus, layout, clients, direct attachments
and live streams before and after opening the window. It checks exact bytes
and actual PTY grids in the three panes, and checks the windows after peer
closes, Undo Close, reconnects, session and host switches, relaunch and tab
transfer. The second host is another private server on a Unix socket. Use a
fresh name and output directory. Use `--case public-before` with a baseline
build that lacks the public action to capture the baseline menu and palette.
Review the stills and the silent X11 clip before sharing them.

Use `--case public-close-session-main` for just the session-retirement row,
without launching the second host. It opens a presenter through the command
palette, activates Main, verifies native focus there, and sends the private profile's
**Ctrl+Shift+F6** binding for **Close Session**. It requires one destroy
request, the native presenter window and server session to disappear, Main
to show the standby session, and **Undo Close** to reopen the restored tab
inline without reviving the presenter. Run the marker build with stable 1.0.1
and `--revision 31` (no API cap), with the default Above layout on X11 and
native GNOME Wayland. On X11, pass `--wm "$PRIVATE_XFWM"` with the
[private fixture](#provision-a-private-managed-x11-fixture).

### Check the presenter window shell

The marker build also accepts **Ctrl+Shift+F8** to open a presenter for the selected tab and **Ctrl+Shift+F9** to restore it. The driver enables these lab-only chords with `REX_LAB_PRESENTER=1` in its private profile.

```sh
cargo build --locked -p rex-gui --features terminal-bench
tools/lab/presenter_window.py sh-x24 --bin target/debug/rex-gui \
  --rex "$REX_FIXTURES/0.1.0-preview.25/rex" --revision 24 --api-revision 24 --backend x11 --out "$PWD/shell-x24"
tools/lab/presenter_window.py sh-w31 --bin target/debug/rex-gui \
  --rex "$REX_FIXTURES/1.0.1/rex" --revision 31 --backend gnome --out "$PWD/shell-w31"
```

Repeat both pins on both backends. X11 needs a compositing window manager that advertises `_GTK_FRAME_EXTENTS` in its private Xvfb (the default `--wm` is `xfwm4`). The GNOME trial uses native Wayland and a private GTK launcher to supply a real activation token. Use a fresh evidence directory outside the lab for each run.

The driver first runs with only the workspace, then repeats with the presenter enabled. It checks restore, title-bar close, minimum frame and controls, session switch, connection loss and resume through the relay, a fresh client after a private server restart, workspace close, and warm and cold relaunch. X11 must raise both independent windows on warm relaunch. A Wayland launch token activates one surface, so the GNOME report records `compositor-limited` if the workspace raises without its presenter; in either case, relaunch must not create another client.

The report matches the control handshake and direct server attachments to the workspace, counts live terminal sockets at the relay, and samples the grid inside the fixture PTY. It lists the compositor window ID alongside the process-local paint ID. Compare grids from presenter runs at matched native geometry, not to the one-window baseline while a presenter is open. Review the synthetic screenshot before sharing it. Both labs are torn down by the driver.

Use `--case reconnect-tab` and `--case reconnect-float` with the same pins
and backends for the live Back checks. Each trial keeps the server and PTYs
running. After relay loss it checks that suspension accepts no input.
Continuous Back must preserve the client and window and deliver fresh paint
and input in the presenter. The second outage changes the suspended window's
size and waits for Rex to expire the client. Fresh Back must retire the
presenter, size only the current Main stage and deliver fresh paint and input
there, without replaying the suspended input or size. The report includes the
native geometry, WELCOME, paint ID, PTY samples and exact resize requests.

### Check live output in two windows

Use `--case live` with the same marker build. Run preview.25 at r24 and
stable 1.0.1 at its default r31 on both X11 and native GNOME Wayland. Omit
`--api-revision` to test the default negotiation; `--revision` checks the
handshake. For example:

```sh
tools/lab/presenter_window.py live-w31 --case live --bin target/debug/rex-gui \
  --rex "$REX_FIXTURES/1.0.1/rex" --revision 31 --backend gnome --out "$PWD/live-w31"
```

The lab opens tab T in a presenter and selects tab U in the workspace with
native key events. Distinct PTY markers must paint in their own windows
while inactive and in the presenter while the workspace is minimized. The
workspace stage is blank while its selected tab is presented elsewhere.
Ten quiet seconds must produce no frames with cursor blinking turned off.

The driver compares clients, direct attachments, owners, relay streams and
tickets with the one-window baseline. It records PTY grids and resize requests
without requiring them to match the baseline. It opens and closes the presenter
twenty more times. After each close it waits for the workspace to admit the
Restore view before selecting another tab. It saves screenshots of the blank
workspace stage, both tabs live and the presenter alone. Add
`--clip` on X11 for a recording or run `--case live-before` with a baseline
build to capture the baseline stage. The driver stops the lab and
removes its scratch files on exit.

**Known limit:** A Lua binding can still act on the server's current focus,
even when the client names the pane that received the binding. A peer can
change that focus before the binding runs. Preventing this requires the
server to check the expected focus atomically with running the binding.

### Check terminal sizes in two windows

Use `--case sizing` on both display backends with preview.25 at r24 and
stable 1.0.1 at default r31. The two windows resize independently; the
report compares the relay requests with the presenting layout and the
kernel PTY grids. It also checks native key delivery, sizes remembered by
Rex across a peer's take and detach, and Undo Close from that peer.

The floating card opens without changing the PTY size. The case enlarges
its presenter with another tab selected in Main, checks ten seconds without
requests, then returns the card while a presenter resize is waiting. The
report checks the exact return size and counts extra requests as failures.
Use `--clip` on X11 to record the return.

### Restore a floating pane from the shelf

Use `--case shelf` with the same marker build and server pins. The driver opens
its focused floating pane with **Ctrl+Shift+F10**, deliberately resizes its
window, then clicks its shelf capsule for **Restore to This Window**. The
three phases audit no resize or ownership request on open, one resize for the
new presenting grid, and the ordered view read followed by one return resize.
The card must return at its previous bounds. The driver checks window-local
paint, server view, clients, attachments, terminal streams and PTY grids, and
types into the returned pane to check its program is still running. It saves the card, the capsule and the
hover tooltip. On X11, add `--clip` to save the interaction. Use
`--case shelf-before` with a baseline build to capture the baseline without
the capsule.
Add `--shelf-overflow` to check that the overflow list can also bring the
pane back when the shelf is crowded.

### Show a pane in its own window

Use the marker build and `--case pane-window` with preview.25 at r24 and
stable 1.0.1 at its default r31, on X11 and native GNOME Wayland:

```sh
tools/lab/presenter_window.py pane-w31 --case pane-window --bin target/debug/rex-gui \
  --rex "$REX_FIXTURES/1.0.1/rex" --revision 31 --backend gnome --out "$PWD/pane-w31"
```

Run both `pane-window` and `pane-window-lifetime` for each backend and server
pin: eight runs in total. Keep a separate evidence directory per run and use
the same frozen marker-enabled binary throughout. The JSON report includes its
SHA-256 and verifies the negotiated revision; omit `--api-revision` for stable's
default r31 check. Use `--api-revision 30 --revision 30` to reproduce a
stable r30 run. Qualify each rebuilt client separately.

The pane cases need a CSD-capable window manager on private Xvfb (`xfwm4` by
default, or an executable wrapper passed to `--wm`). They click the actual
close button rather than substituting a close request. On GNOME, the private
Settings portal supplies the minimize, maximize and close button layout and
needs Python with GObject introspection. The clipboard-race fixture also
needs a C compiler, `pkg-config` and GTK 4 development files; it is built
inside the disposable lab, not installed.

The public case checks:

- Opening from the text menu and palette, plus a header-menu check, with the
  disabled tile row and the shelf capsule captured in screenshots.
- All eight combinations of menu/palette open and capsule/title-strip/palette/
  close-button return. Each starts without a resize, then requires exactly one
  settled resize request and exactly one return to the card's original PTY
  grid. Requests to other panes or duplicate requests fail the run. An
  independent reader compares the active tab, focus, layout and float bounds
  at each step, and fresh output must paint inline after every return.
- The complete exact byte set twice: text, bracketed paste, kitty press/release
  and mouse press/release, first with a tiled main pane beside the loan and
  then with the main window on another tab. Every PTY is sampled in both
  arrangements, including panes that must receive no bytes.
- Selection and pointer-invoked Copy, Paste and Find, plus the Terminal
  submenu's Select All, Rename, Clear and Reset controls.
- Public Paste while native clipboard bytes are held by a separate GTK owner.
  The driver waits for the GUI to reserve the pending paste before clicking
  Restore, then releases the owner. Only one complete paste to the original
  pane, or no paste, is accepted. On Wayland the fixture briefly shows a
  synthetic helper window to get the serial needed to own the clipboard. A
  compositor prefetch cannot satisfy the GUI reservation check.
- Restore and all three window buttons on an 80 px float, without changing
  the opening PTY grid. Run with right-side buttons and with `--buttons-left`
  to check both placements. On X11, the `--wm` fixture must arrange the
  buttons on the expected side.

Add `--clip` on X11 for a silent show/restore recording. Review every retained
screenshot and the whole recording before sharing them.

The lifetime case checks that a peer’s split stays in the same pane window,
and checks retirement after peer dock, minimize, move, close, tab close and
session removal. It checks fresh numbered PTY output after both
peer and GUI Undo Close; reconnect on the same client; session switching; a
round trip to a second isolated server; and workspace close/relaunch. It clicks
the pane-window maximize, unmaximize and minimize controls. It also opens a
small floating pane without growing its grid and manually shortens another
pane window: in each, End must reveal the final menu row. The driver scrolls
by pointer to Minimize in the small float and reveals Dock with the keyboard
before clicking it in the shortened window. The last-row reveal is captured for both
short-window arrangements. The second server uses the same dedicated fixture
build, is configured only in the lab profile, and is torn down with the first.

Use `--case split-pane-window` on the same backends and pins. With two pane
windows and a tab window open alongside Main, the driver measures exact PTY
bytes while a peer changes focus and the relay holds replies. It checks the
focus request targets, settled sizes after a divider drag, the anchor and
axis of each header split, Close Pane, Float Tab, and each window’s lifetime.
It saves each capsule and the two capsules together. Use `--split-regression`
with this case to isolate a peer swap, a queued click or close after a move,
a retired divider, a same-client resume, or a delayed mutation notice.
`--split-regression last-pane-close` uses Ctrl+Shift+W in a pane window with
only one pane left in its session. It checks for one `session.destroy`, no
`block.close`, and a return to the standby session with only Main open.
Add `--no-presenter` to run the same check from Main.
`--split-regression two-resize-notices` holds one divider reply per pane
window past its deadline. Each window keeps its own warning, Main shows no
toast, and neither resize is retried.

Use `--case split-pane-window-before` with a build that only opens unsplit
floats, and run `--case split-pane-window-ordinary` on both builds to compare
input and sizing without a presenter.

### Keep the main tab selected while presenting

Add `--case main-tab` to open the presenter for a split tab, then choose a
separate tab in the main window. A peer changes server focus while the tab
choice's reply is held. The driver checks that the main window keeps its tab,
keys reach only the expected PTYs, and closing the main tab falls back to the
server's active tab. Use `--sidebar` to choose the tab from the sidebar instead
of the toolbar and `--clip` to record the interaction on X11.

After the last presenter closes, the main window waits for an ordered read
before accepting terminal input. If the first read fails, Rex tries the read
once more. If Rex still cannot confirm the active tab, use **Refresh** in the
main window to request another read. Keys pressed while input was paused are
not replayed.

Use `--case main-close-others` or `--case main-close-panes` to change server
focus while each confirmation is open. The bulk close keeps the tab or pane
that was selected when the main window asked. Use `--case main-new-tab` to
check that the first letter typed after New Tab appears only in the new PTY.
Run these cases with the same two server pins on both backends.

### Use the pointer in a presenter window

With the same marker build, use `presenter_window.py --case pointer` on
X11 and native GNOME Wayland. The driver checks a split presenter and a
separate main tab. It delays a pane choice while a peer selects another pane
in the same tab or switches tabs, then checks the exact PTY bytes in every
pane. The driver also checks unsupported header buttons, scrollback, link
activation through the lab open log, selection through a paste, a divider
drag and a zoom button, and exact mouse reports.

Use `--case pointer-before` with the parent build for comparison screenshots.
Add `--clip` on X11 for a short recording of selection and the divider drag.
Use `--case pointer-ordinary` on both builds to compare the key and mouse
bytes with no presenter ever opened. `pointer-animation` checks that Main's
palette and sustained Working status paint zero frames in the idle
presenter. `pointer-release` and `pointer-repeat` check the key release
after Restore and a held local Send Key binding, respectively.

The presenter discards keys typed before it can confirm a clicked pane. If
the choice fails or is superseded, click a pane again before typing. Links
that need an approval dialog do not open from
the presenter. Restore the tab to use those links or pane commands from the
palette or menu.

### Check commands in the presenter

Use `--case commands` on both backends and both server pins. In this scenario
`REX_LAB_PRESENTER_INACTIVE=1` also enables **Ctrl+Shift+F7** to present the
only other tab. If the lab cannot open that tab, the chord goes to the normal
key handler. Add `--no-presenter` to run the same input and focus checks in a
single window.

Use `--command-regression moved-split` to move the anchor from a second
client while the directory reply is held. The first split sends nothing and
reports the failure; a new split on the remaining pane stays in the presenter.
Use `--command-regression bulk-single-close` to check that Close Other Tabs
and Close Tab send one close, and `--command-regression single-tab-f7` to
check that a configured F7 chord still reaches Zoom with one tab.

## Check desktop relaunch

Run `tools/lab/desktop_activation.py` with a fresh lab name and a dedicated
Rex binary. For example, on private Xvfb with Openbox:

```sh
tools/lab/desktop_activation.py activate-x24 --backend x11 --api-revision 24 \
    --bin target/debug/rex-gui --rex "$REX_FIXTURES/0.1.0-preview.25/rex" \
    --out /path/to/evidence/activate-x24
```

Repeat on `--backend gnome` (GJS and GTK 4 required) and with snapshot.2742
at r27. Full runs require `--api-revision` so the observer knows which
revision to expect. Run `--smoke` with snapshot.2683 at r25 and r20. The
driver records workspace and focus IDs, app clients, sessions, screenshots
and fresh pane input. A focused GTK launcher on GNOME receives F8 and executes the bare
binary with a compositor token. The driver records token presence, not
its value. The full run pauses one workspace while another gains focus and
checks that delayed events don't change which workspace relaunch raises. It
then sends input to a paused workspace and returns to the launcher before
resuming it. Once the input reaches that workspace, relaunch must raise it
and send the next keystroke there. On X11, the full run also relaunches
while Openbox's newly mapped workspace has focus, and after focus passes
through a paused workspace during a synthetic keyboard grab. Use a non-root
account for the read-only storage checks.
A headless lab does not qualify a physical desktop's launcher or window manager.

To check a warm launch manually, spawn a **bare** process with the lab
profile, runtime and display; `gui start` waits for a new window and is
only a cold-launch check. For scope checks change only `XDG_CONFIG_HOME`
on the same display, or change only the display with the same profile and
Rex socket. Check that both windows attach to the same session and that a
relaunch in each environment raises only its own window. Use separate lab
names and run `down` and `check` before deleting their directories.

## Smoke test

`lab.py NAME smoke --bin PATH --rex PATH [--backend {x11,gnome}] [--keep DIR] [--api-revision N]`
starts a lab of its own, clicks and types through `rex-gui`, prints one line per
step, takes the lab down, and exits non-zero if any step failed. Both backends
run the same checks. The default uses Xvfb at 1280×800. `--backend gnome`
uses headless Wayland at 1400×900 and needs `gnome-shell`, `dbus-daemon`,
`gdbus` and `gsettings`. Use `--api-revision 20` to run the same checks at
the client floor.

```sh
tools/lab/lab.py smoke-main smoke --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/1.0.1/rex"
tools/lab/lab.py smoke-wayland smoke --backend gnome --bin target/debug/rex-gui \
    --rex /absolute/path/to/snapshot.2742/rex --api-revision 27
```

Choose a fresh lab name for each smoke run. Smoke refuses an existing lab
before starting anything and leaves it untouched. While smoke reserves the
name, other commands for that name (including `down`) are refused, except
`path`. Smoke tears down its own lab before releasing the name. Both backends
use the lab's own server socket and `rex-gui` settings.

The smoke GUI's PATH contains only the lab's fixture directory. Its
`tailscale` accepts only `status --json` and returns a running tailnet with
no peers, so Add Remote Host never invokes an installed Tailscale CLI. If
the fixture cannot execute, smoke fails at startup. Use a TMPDIR that
allows execution. Standalone `gui start` keeps the caller's PATH and can
use a different discovery fixture.

Every step is judged from state, never from a screenshot: the server's
session view (`rex session list`, `rex session inspect`), the clients
(`rex client list`), the display's window list, and the controls the app
reports. Smoke tries to save the screen after a failing step. With `--keep DIR`,
screenshots go in DIR; otherwise they go in the lab's own directory, which stays
for inspection. If a screenshot fails, smoke reports that separately and keeps
running. A passing run removes the lab's directory.

The steps cover the toolbar (+, the command key, Activity, a tab chip, a
tab's close button), the sidebar (the toggle, the top row's +, a tab row and
its close button, a session's + and its label, the filter button, New
Session, Add Remote Host), a pane's header (split right, split down, zoom,
close), the palette (open a row, Esc), the keys for new tab, split, Go to
Tab, close pane and Undo Close, and the **Settings** and **About Rex Ox**
windows. Smoke checks the workspace title and opens **About Rex Ox** from
both the palette and **Settings > General > App Version > Updates**. Both
entry points must use the same About window.

Controls are found by name, not by fixed coordinates. The window reports
where they are when `REX_GUI_BOUNDS` names a file, which `gui start --bounds`
sets to the lab's `bounds.jsonl`; `crates/gui/src/bounds.rs` describes the
format. Each line is one control and its window rectangle, or `"gone": true`
once it stops being drawn:

```json
{"id":"sidebar-new-session","x":174,"y":770,"w":24,"h":24}
{"id":"pane-split-right:block:01a2…","x":1150,"y":5,"w":22,"h":22}
```

A control that only appears under the pointer, such as a tab's close button
or a session's +, is there once the pointer is on the row. The test moves
there, waits for the line, then clicks the middle of the rectangle.

The smoke test runs two layouts, because they offer different controls: the
default Above layout draws the tab chips, and the Left layout draws the
session and tab rows. Between the two it stops `rex-gui` and starts it again
with `toolbar_layout` set to `left`, on the same server and session. In the
GNOME smoke only, the lab sets `sidebar_width` to 320 px so the New Tab
button fits beside the client-side window controls. The app's default
sidebar width is unchanged.

GPUI's accessibility tree is no substitute. Its nodes carry bounds only while
an assistive-technology client is attached, GPUI creates them only for
elements that have an accessibility role, which not all controls have.
The test uses the app's element IDs and bounds instead.

The window's rectangles are in its own pixels, so the test adds the window's
screen origin: the X window's origin or the Wayland buffer's origin, not
the GNOME frame's. After each GNOME launch, smoke focuses the app and parks
the pointer inside the terminal stage before using the reported bounds. It
gives each pointer move time to draw a frame and waits at least 160 ms
between pressing and releasing. Before the click, the pointer rests on the
button for 0.4 s, since the app takes a press on a close button that
started to come out less than 150 ms earlier as a press on the tab.

The test needs a server because the steps are judged by what the server sees.
A runner without a Rex server binary can run everything else the kit has but
not this.

## Check startup without a graphics driver

`renderer_startup.py` points `rex-gui` at private Vulkan and EGL manifests
that name a driver that does not exist. It checks for a nonzero exit within
five seconds, the no-adapter error and recovery advice on stderr, no window,
and no remaining connection, client identity, or attachment on the lab server.
The probe discards stdout so it cannot satisfy the stderr check. It stops
and reaps the GUI process group before deleting the lab.

```sh
python3 -I -B tools/lab/renderer_startup.py no-driver-x11 \
    --bin target/debug/rex-gui --rex /path/to/lab/rex --api-revision 27
```

Repeat with a fresh lab name and `--backend gnome` for Wayland. Run one
headless GNOME lab at a time and only while the inotify count is under 80.
Use `--launch settings` to check a standalone Settings launch or
`--launch bare` to check the no-argument command used by the desktop launcher.

## Check title-bar button preferences

Run the focused check with the system Python and PyGObject, a dedicated Rex
fixture, and a fresh lab name. For example, on Xvfb:

```sh
/usr/bin/python3 -I -B tools/lab/titlebar_buttons.py buttons-r27 \
    --backend x11 --revision 27 --gui target/debug/rex-gui \
    --rex /path/to/rex
```

Use `--backend gnome` for headless Wayland or `--backend ssd` for the bare
Xvfb control without client decorations. The check owns a settings portal on
its private session bus and does not change the desktop's preferences. It
checks which buttons appear on each side with the sidebar open and collapsed,
and that a folded toolbar leaves no button hit targets. On X11 it changes
the window's allowed actions and clicks the
question chip and Close separately. Pass `--shots DIR` (requires Pillow) to
check that a populated first terminal line stays below the buttons with
hidden or hover-only pane headers, and save the screenshots.

Use `tools/lab/titlebar_geometry.py` with the same binaries and revision, a
fresh lab name, and `--display :N` for the Xvfb geometry checks. It requires
Pillow. It checks the PTY rows with and without buttons over the stage, clicks
Close Pane and Close Window separately, checks Split Right beside Toggle
Sidebar, and follows the selected tab when the buttons change width or
the window narrows. It also checks that both changes preserve manual
scrolling. Pass `--shots DIR` to keep the screenshots.

Use `tools/lab/titlebar_followups.py` on X11 and GNOME Wayland with
`--case folded` and `--case restart` in separate labs. The folded case checks
that the terminal grid stays fixed through layout changes, reveal, and refold
with a 180 px Right sidebar and hidden pane headers. The restart case checks
that an open window keeps its buttons and PTY grid while the portal is
absent, then follows the replacement's layout or uses the default if the
replacement has no preference. It also releases a held reply from a former
owner and checks that the buttons do not move. Pass `--revision` for the
expected revision and `--cap` only to lower the offer. Pass `--shots DIR` to
keep screenshots, and `--record FILE` for a short X11
clip of reveal and refold.

## Accessibility tree

GPUI exports an AT-SPI node only for an element with a role, so a control
can be on screen and still be missing from the tree. To read the lab GUI's
tree, keep the D-Bus session and the AT-SPI registry inside the lab.
Headless GNOME already has a private session bus; Xvfb needs
one passed explicitly to the GUI, since `lab.py` scrubs inherited bus
addresses. Enable `org.a11y.Status.IsEnabled` on that session bus. Use
`org.a11y.Bus.GetAddress` to find the separate AT-SPI bus and check that the
registry lists the lab GUI's PID before reading its tree. Compare the tree
with screenshots or the bounds file: an absent node is not evidence that
the control is absent from the window.

The probe needs PyGObject, the AT-SPI 2.0 typelib and the AT-SPI 2 bus tools.

```sh
/usr/bin/python3 -I -B tools/lab/atspi_workspace.py a11y-r24 \
    --bin target/debug/rex-gui --rex /absolute/path/to/preview.25/rex \
    --expect-revision 24 --out /path/to/evidence
```

Use a fresh lab name, `--backend gnome` for Wayland, and both revision options
for r20. `--out` saves screenshots and samples idle, query-edit and sidebar
navigation CPU.

Use `--orca` on this probe or `atspi_toolbar.py` to check Orca's speech
log on the private bus. Run one reader at a time. The probes need Orca,
Speech Dispatcher, `spd-say` and the eSpeak NG module. ALSA sends sound
to the null device. The workspace probe counts one announcement and
one speech request per **Copy Version Info** action. It checks terminal
input after dismissal and expiry. The toolbar probe checks that Right
names the focused tab before Enter selects it.

The probe also checks the sidebar's named **Filter Tabs** entry and tab
rows. Each tab row must export a **Close Tab** button named after the tab.
With no row drawing its close button, an AT-SPI Click on an unseen row's
button closes that tab. While the entry holds keyboard focus, the
highlighted result reports Selected and selection events follow Up and
Down. After focus leaves the entry, the open tab reports Selected if it
appears in the list. Enter opens the highlighted result. The saved
`sidebar-filter-tree.txt` includes the entry and synthetic tab rows at
each checkpoint.

Use `--pane-menu` to check the focused pane's menu in isolation. Open it
with a right-click and with the Menu key. The probe checks which item
takes focus, including when **Copy** is unavailable. It also checks
activation and focus after Escape.

```sh
/usr/bin/python3 -I -B tools/lab/atspi_workspace.py menu-r31 --pane-menu \
    --bin target/debug/rex-gui --rex /absolute/path/to/1.0.1/rex \
    --expect-revision 31 --out /path/to/evidence
```

### Terminal privacy qualification

Build `rex-gui` with `--features terminal-a11y-lab`. Use a Python with the
GObject `Atspi` introspection bindings (for example, `/usr/bin/python3`
with `python3-gobject` and `at-spi2-core` on Fedora). The rest of the lab
and its unit tests do not need those bindings.

```sh
ZIG=/path/to/zig scripts/build-cache.sh run --kache -- \
    cargo build --locked -p rex-gui --features terminal-a11y-lab
TMPDIR=/var/tmp /usr/bin/python3 -I -B tools/lab/atspi_terminal.py privacy-24-x11 \
    --backend x11 --revision 24 --bin target/debug/rex-gui \
    --rex /absolute/path/to/preview.25/rex
```

Use a fresh name for each run. Repeat on `--backend gnome` and with
snapshot.2683 at `--revision 20` and `25` and snapshot.2742 at `27`.
Use `--revision 31` for stable Rex Server 1.0.1 and `--revision 41` for
snapshot.3133.
`--revision` sets the client's cap and checks the live negotiated revision.
The driver starts both private buses, enables accessibility before launch,
checks the exact GUI PID on the registry, and checks the app with direct
AT-SPI reads and event subscriptions. It refuses non-lab bus addresses.
An app-owned input can be accessible; the test looks for terminal Text
nodes, selections, text events and the synthetic marker, not for the
absence of all text in rex-gui.

Add `--input-boundaries` to turn echo off midway through a line, paste
while echo is off, type after reconnect and save a line in a full-screen
editor. Install Vim as `vi` and, on X11, install `xsel`. The driver uses
only the lab display's clipboard. The editor runs without user settings
or saved history. See [Typing over a delayed connection](lab-remote-typing.md).

The lab child reports PTY flags and whether it received synthetic input
through a side channel. The feature build samples the render snapshot even
with no printable output and no painted cursor. It writes numeric samples
only, to `terminal-a11y.samples` in the lab's runtime directory. It records
only when the driver prepares that file and opts in. Do not use
it with real panes. The driver prints checkpoint counts and booleans and
removes the lab on successful cleanup. `--out DIR` saves those results and
a screenshot taken before the fixture draws any text. A separate
non-instrumented binary with `--baseline --out DIR` checks the same startup
UI and tree. A successful run can report an unsupported revision; that is
a qualification result, not a failure of the lab checks. See
[Terminal text and accessibility](terminal-rendering.md#terminal-text-and-accessibility).

### Synthetic terminal viewport

The viewport probe needs the same private-bus tools and Python bindings as
the privacy probe. It starts a lab PTY that paints fixed non-secret screens
and marks that pane in the lab runtime directory.

```sh
ZIG=/path/to/zig scripts/build-cache.sh run --kache -- \
    cargo build --locked -p rex-gui --features terminal-a11y-viewport-lab
TMPDIR=/var/tmp /usr/bin/python3 -I -B tools/lab/atspi_viewport.py viewport-r24 \
    --backend x11 --revision 24 --bin target/debug/rex-gui \
    --rex /absolute/path/to/preview.25/rex --out /path/to/evidence
```

Use a fresh lab name for each run, including on `--backend gnome`. The probe
checks read-only AT-SPI Text, line and character geometry, a text-change
event on an existing node, the caret and a mouse selection across wide
and combining characters. It checks that the node disappears when the
window loses focus, the palette opens, the user scrolls into history or
switches tabs, the relay disconnects or an unlisted screen appears.
It changes the screen while disconnected and in the inactive tab.

Add `--orca` to check the private speech log after Escape returns focus
to the pane and when the alternate screen appears. The probe also checks
for unlisted text and offscreen history in the log. It saves no speech
transcript. The artifacts contain only synthetic screens.

Use `--no-opt-in` to check that the fixture remains
absent in the feature build unless the driver enables it, or `--expect-absent`
with a default build to verify the opt-in has no effect. On X11, add
`--record` to capture opening and dismissing the palette.

### Toolbar focus and activation

The toolbar probe uses two named fixture tabs. It checks roles and names,
disabled navigation buttons, AT-SPI GrabFocus and Click, keyboard traversal
and close activation, and Tab delivery to the pane after focus returns.
`--out` saves the toolbar tree at each checkpoint and the focused states
as screenshots. Use `--layout below` to check the toolbar under the panes
and `--overflow` to verify that a clipped tab scrolls into view when focused.

```sh
/usr/bin/python3 -I -B tools/lab/atspi_toolbar.py toolbar-r24 --backend x11 \
    --bin target/debug/rex-gui --rex /absolute/path/to/preview.25/rex \
    --revision 24 --out /path/to/evidence
```

Use `--activity` to check **Show Activity**. Run with each of `above`,
`below`, `left` and `right` for `--layout`. In the popover, check that
the filter keeps focus while the selected program changes. Use `--orca`
to check the speech log.

```sh
/usr/bin/python3 -I -B tools/lab/atspi_toolbar.py activity-r31 --activity \
    --layout above --backend x11 --orca --expect-revision 31 \
    --bin target/debug/rex-gui --rex /absolute/path/to/1.0.1/rex \
    --out /path/to/evidence
```

## Pair a device from rex-gui

`tools/lab/pairing_gui.py` drives a real pairing through **Pair Device**
and **Settings > Server**. It opens **Pair Device with QR Code…**, switches
to a pairing link, copies the link to the lab clipboard, starts a device lab
with `rex pair` under a synthetic host name, compares the sheet's code with
the device's, approves it from the keyboard, checks the paired row, and
removes the device. It needs a server build whose CLI has `rex pair` for
`--device-rex` (1.0.2-snapshot.3133 or later). The pairing link goes through
Rex's public relay service, so the machine needs network access to that
relay. Because the link carries the server machine's host name to that
relay, the probe starts the server under `hostname lab-alpha` and the device
command under `hostname lab-beta` in user and UTS namespaces, and checks the
link's name before starting the device. The probe prints neither the link
nor the code, confirms the negotiated revision, and tears both labs down on
success or failure.

```sh
/usr/bin/python3 -I -B tools/lab/pairing_gui.py pair-r31 \
    --bin target/debug/rex-gui \
    --rex /absolute/path/to/1.0.1/rex \
    --device-rex /absolute/path/to/1.0.2-snapshot.3133/rex \
    --backend x11 --revision 31 --out /path/to/evidence
```

Use a fresh lab name prefix: the client lab is that name and the device lab
adds `-dev`. Pass `--backend gnome` for headless GNOME. Use
`--expect-revision` instead of `--revision` to check the default negotiated
revision. `--out` must be a fresh directory and saves two window-cropped
screenshots: the sheet while the synthetic device waits with its code, and
**Paired Devices** with the device listed.

## Check a concurrent shared-host edit

Run two private servers. The GUI on A follows B's relay as its home. The
driver starts a rename in Settings, holds the reply to its first
`hosts.list`, and adds an endpoint through B's direct socket before
releasing the reply. It checks that Settings shows a conflict and sends no
`hosts.put`, then reopens Edit and verifies that a fresh rename preserves
both endpoints.

```sh
tools/lab/shared_host_edit.py shared-edit --bin target/debug/rex-gui \
  --rex /path/to/dedicated/rex --api-revision 24 --x11-display :183
```

Use `--backend gnome` for Wayland and `--evidence FILE` to keep a screenshot
of the blocked save. The driver takes both labs down and deletes their
scratch directories after checking for leftover processes.

## Motion and recording

`gui start` defaults to `--motion off` so screenshots don't catch motion
mid-flight. Run once with `--motion natural` or `--motion snappy` for any
change that affects what moves, and for every GPUI upgrade. The kit passes
the choice as `REX_GUI_MOTION`; `rex-gui` still respects the desktop's
reduce-motion setting.

On X11, `record OUT --seconds N` captures the lab's Xvfb display into
`recordings/OUT.mp4` inside the lab and prints the path once the H.264 video
is complete. Use a plain filename with or without `.mp4`; existing clips
are not overwritten. `--fps F` sets the capture rate (default 60);
`--crop WxH+X+Y` limits capture to a rectangle in display pixels. The width
and height must be even for yuv420p. The recording omits the mouse cursor.

For a repeatable run, put `--input TOKEN …` last. The tokens are the same
ones `input` takes, and run after the recorder has a baseline frame. Set the
duration long enough to cover the input and leave time afterward with no
more input. If the clip ends early, pending input is canceled. Keys and
buttons held by the script are released when capture ends or is canceled.
For example, in a default 1280×800 lab with one pane:

```sh
lab gui start --bin target/debug/rex-gui --session s1 --motion natural
lab input 'move:1163,54'    # hover the pane's Split Right button before capture
clip=$(lab record split --seconds 2 --input sleep:0.3 click)
python3 -I -B tools/lab/frame_changes.py "$clip" --crop 160x280+560+120
```

The helper reports each frame whose decoded pixels in the crop differ from
the previous frame: zero-based frame number and seconds from the first
frame. An unchanged region produces no lines. The crop is relative to the
**video**, not the display, if the recording itself was cropped. Use a
region that excludes unrelated changes like the terminal cursor. The time
from the first change to the last is the visible transition time at the
capture rate; an unchanged tail is evidence that the region stayed settled
for the rest of the clip. Repeat with motion off to distinguish an
animation from a content update.

## Wayland

```sh
lab gnome start                  # its own D-Bus and a 1400x900 virtual monitor
lab gui start --bin target/debug/rex-gui --session s1
lab windows                      # window IDs and titles
lab activate ID                  # focus one, such as a second rex-gui window
```

The lab suppresses GNOME's first-run Welcome dialog in its own settings so
it can't grab the keyboard. `gui start` finds the window belonging to the
recorded GUI PID, hides the overview, and activates the window itself when
the shell left another one in front. It returns once the shell reports the
window focused, as `activate` does. Pointer input is refused while no
window has focus, since the shell's own panel would take the click. GNOME
may decline to raise an existing window that a program asks to activate
("… is ready" instead); `activate` raises it.
If startup fails with `EMFILE` or `Too many open files` in the shell or bus
log, take that lab down and wait for its processes to exit before retrying.

To check Ctrl-hover on a terminal link, leave the pointer still and compare
crops of the link before, during and after Ctrl: the underline is only one
pixel high, and the lab screenshots omit the pointer.

### A dock for the launcher badge

Stock GNOME Shell has no listener for `com.canonical.Unity.LauncherEntry`,
so a badge needs a launcher that draws it. Dash to Dock is one, and Fedora's
package unpacks as an ordinary user, so a lab can run it without installing
anything system-wide:

```sh
d=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-dtd.XXXXXXXX") || exit 1
(cd "$d" && dnf download --destdir . gnome-shell-extension-dash-to-dock &&
    rpm2cpio ./*.rpm | cpio -id --quiet)
```

The launcher finds the app by its desktop entry and icon, which go in the
lab's own data directory before the shell starts:

```sh
labdir=$(tools/lab/lab.py NAME path)
install -Dm644 packaging/linux/io.github.zzwong.RexOx.desktop \
    "$labdir/data/applications/io.github.zzwong.RexOx.desktop"
for size in 16 24 32 48 64 128 256 512; do
    icon="icons/hicolor/${size}x${size}/apps/io.github.zzwong.RexOx.png"
    install -Dm644 "packaging/linux/$icon" "$labdir/data/$icon"
done
tools/lab/lab.py NAME gnome start --extension "$d/usr/share/gnome-shell/extensions/dash-to-dock@micxgx.gmail.com"
```

`--extension` takes an unpacked extension's directory, named after its UUID,
and repeats for several; `gnome start` copies each into the lab's
`data/gnome-shell/extensions/`, with any of the package's schemas that name
it, and enables them. A package keeps those schemas beside the extension, in
`usr/share/glib-2.0/schemas`. The kit compiles the schemas if needed so the
shell can read them in the lab's extension directory. Enabling and disabling
in the running shell is how a launcher restart is tested:

```sh
tools/lab/lab.py NAME gnome extension disable dash-to-dock@micxgx.gmail.com
tools/lab/lab.py NAME gnome extension enable dash-to-dock@micxgx.gmail.com
```

Two of the dock's settings decide what its icon shows:

```sh
schemas="$labdir/data/gnome-shell/extensions/dash-to-dock@micxgx.gmail.com/schemas"
settings() {
    env HOME=$labdir/home XDG_CONFIG_HOME=$labdir/config XDG_DATA_HOME=$labdir/data \
        GSETTINGS_BACKEND=keyfile gsettings --schemadir "$schemas" "$@"
}
settings set org.gnome.shell.extensions.dash-to-dock dock-fixed true
settings set org.gnome.shell.extensions.dash-to-dock show-icons-notifications-counter false
```

`dock-fixed true` keeps the dock over the window, so a still of the bottom
of the display shows the icon and its badge. `show-icons-notifications-counter
false` keeps Rex's count as the only one on the icon: otherwise the shell's
notifications of Rex's activity put their own count there, which reads as a
badge when Rex's count is zero. A running dock takes both up from the lab's
settings. Leave the app in the dock's favorites to keep its icon there after
it quits, which is how a cleared badge is checked:

```sh
env HOME=$labdir/home XDG_CONFIG_HOME=$labdir/config GSETTINGS_BACKEND=keyfile \
    gsettings set org.gnome.shell favorite-apps "['io.github.zzwong.RexOx.desktop']"
```

The kit can take stills on headless GNOME through Shell's screenshot API,
but `record` is X11-only. `x11grab` cannot see the Wayland virtual monitor.
GNOME Shell 50 exposes a Screencast API on the lab bus, but starting a
capture without a PipeWire server in the lab fails with `Couldn't connect
pipewire context`. The API also ties the recording to the calling D-Bus
connection, so separate `gdbus call` commands cannot start and stop the
same recording. Supporting this would need an isolated PipeWire runtime,
GStreamer capture plugins, and a persistent D-Bus client. Use X11 for
motion clips, and headless GNOME for Wayland checks and stills.

## rex-tui under a pty

`tui` runs `rex-tui` on a private controlling terminal. Tokens run in order.
A failed check stops the script and exits nonzero, as does a write or exit
that times out. An unexpected nonzero exit from the child is passed back
to the caller when checking its exit. The program must exit with status 0
unless you use `wait-exit`. On failure the driver closes the PTY and reaps
the program it started; it never signals the Rex server. `--timeout S` sets the deadline per token
and for the final exit check (default 15 seconds). `--size COLSxROWS` sets
the initial host size (default `120x40`). `--script FILE` takes one token
per line, skipping blank lines and lines starting with `#`.

Build the optional outer-terminal mirror before using grid checks:

```sh
cargo build --locked -p rex-tui --example lab_grid
lab tui --bin target/debug/rex-tui --grid-bin target/debug/examples/lab_grid \
    --host legacy --session s1 --size 76x16 --out grid-check \
    'wait-grid:lab$' 'text:printf "GRID-%s\\n" OK\r' 'wait-grid:GRID-OK' \
    grid:attached detach restored
```

The mirror runs Ghostty's terminal engine on the bytes the TUI sends to its
host, not on a pane capture or the text transcript. Positions are **zero
based**, `(column,row)`. A wide character takes two cells; cell checks start
at its leading cell. Check the grid, then the cursor, while the TUI is
still on the alternate screen. After detach the mirror shows the restored
main screen. Wait for a fresh marker before checking an unchanged cursor
or a previous screen position. The mirror does not check font rendering,
images, clipboard or behavior in a real terminal app.

| Token | Effect or check |
| --- | --- |
| `text:…`, `key:enter`, `key:ctrl+c`, `key:up`, `key:ctrl+]` | Type text or a legacy key. Text recognizes `\r`, `\n`, `\t`, `\e`, `\\` and `\xHH` before UTF-8 encoding. |
| `bytes:00 80 ff`, `paste:FILE` | Send exact hex bytes (spaces optional), or send a regular file as one bracketed paste (up to 16 MiB). |
| `wait:TEXT`, `wait-bytes:HEX` | Search the retained output tail for text or exact bytes. Neither asserts what is currently visible. |
| `wait-grid:TEXT`, `wait-cell:X,Y:TEXT` | Find text on a visible row, or require it to start at the indicated cell. |
| `wait-grid-lines:LINE\nLINE` | Match consecutive visible rows together, ignoring outer whitespace. Cells with the same foreground and background count as spaces. Separate the expected rows with literal `\n` escapes. |
| `wait-grid-absent:TEXT` | Wait until no visible row contains the text. Check for the old text first when testing dismissal or removal. |
| `wait-cursor:X,Y`, `wait-cursor:hidden` | Check the visible cursor position or require no visible cursor. |
| `grid:NAME` | Save the current cells, cursor and tracked modes to `OUT.grid-NAME.json`, up to 16 snapshots per run. |
| `resize:80x24` | Change the live PTY and mirror size. Wait for a fresh redraw after resizing. |
| `sleep:S`, `pause:S`, `rate:BPS` | Pump output for S seconds, pause reads for S seconds, or limit subsequent PTY reads to BPS bytes/s. `rate:0` lifts the limit. Slow reads also delay what the mirror can see. |
| `signal:STOP`, `signal:CONT`, `signal:TERM` | Signal only the PTY child by PID. Also accepts HUP, INT, QUIT, TSTP, WINCH, USR1 and USR2. |
| `focus:in`, `focus:out` | Send a synthetic terminal focus report. |
| `detach`, `wait-exit:0`, `restored` | Send `ctrl+]` then `d`; assert the expected exit status (negative for a signal); or verify exit and compare PTY settings and tracked host modes before launch and after exit. `restored` needs the mirror. |
| `suspended` | Wait for the child to stop and check that its PTY settings and host modes match their initial values. Use after `signal:TSTP` and before `signal:CONT`. Needs the mirror. |

With the mirror, `--host legacy` answers the device attributes query;
`color` adds synthetic color replies, and `kitty` adds the Kitty keyboard
reply. `sync` answers the mode 2026 query and tracks the hold in the host
grid. `silent` (the default) sends no replies. Send host-protocol keys
with `bytes:` when testing negotiation. Scripts that use only the old
tokens without a mirror keep their startup and inter-key pacing. New
scripts have no implicit sleeps; wait for the first frame before typing.

Server checks use the private server directly, even with `--relay`. Take the
full session, window and block IDs from `lab rex window list -s s1 --json`.
Use a fresh marker that cannot appear in the shell's echoed command (such as
the result of `printf 'GRID-%s\n' OK`), since a pane capture includes older
output. The capture check searches at most 64 KiB of text from that block.

| Token | Check |
| --- | --- |
| `wait-session:SESSION` | The exact session still exists. You can check it after detach. |
| `wait-target:SESSION,WINDOW,BLOCK` | The session's active window and that window's focused block match both IDs. |
| `wait-split:NAME=SESSION,WINDOW,OLD_BLOCK` | The active window now has two blocks, including the old one, and the other is focused. Use `$NAME` in the block field of later tokens to refer to its exact ID. Quote or escape `$` in a shell. |
| `wait-capture:SESSION,WINDOW,BLOCK=MARKER` | The exact block belongs to that window, and its server capture contains the marker. |
| `relay-drop:METHOD`, `wait-relay:cut`, `wait-relay:open` | With `--relay`, arm the existing reply-drop gate and wait for it to be armed, then check for the cut and a new control connection in order. Use a relay with only the test client connected. Send the triggering action once, then check the grid and send a fresh marker after reconnect. |

`OUT.result.json` reports the seed (`--seed N`), check status and step
number (1-based), exit status, restored modes, and input/output counts
separate from the retained output size. Use synthetic fixtures whenever
capturing output. A successful run saves `OUT.raw` and `OUT.txt` by
default. The transcript keeps only the last 256 KiB of output. On failure
raw bytes are never saved and the transcript is
hidden unless you pass `--synthetic`. That flag saves the plain text tail
and the last passing grid separately for synthetic fixtures. It does not
recognize secrets in printable text. Use `--no-capture` for privacy tests:
only the result file is written, on both success and failure.

Run the pinned, headless lifecycle fixture after building `rex-tui` and
`lab_grid`. It checks the same attach, switch, split, copy-mode, reconnect,
resize and detach path on r20, r24, r25 and r27, then shorter attach/detach
checks on the floor and the newest pin. It stops its private labs even on
failure. `REX_LAB_TUI_BIN` and `REX_LAB_GRID_BIN` can override binary paths.

```sh
export TMPDIR="$(mktemp -d /var/tmp/rex-ox-tui.XXXXXX)"
export REX_LAB_TUI_MATRIX="$REX_FIXTURES"
python3 -I -B -m unittest discover -s tools/lab -p test_tui.py -v
rmdir "$TMPDIR"
```

The headless review matrix exercises three more interactions through the
same PTY driver:

- Tab activity shows a background pane working, blocked and done, alongside
  its bell. Closing the pane removes its tab. The active tab stays visible at
  16 columns, and the relay sees only the foreground terminal stream.
- The listener picker shows IPv4 and IPv6 loopback listeners sharing one
  ephemeral port, with the fixture process on each row. Escape dismisses it.
  At r27 a private relay also drops a listener reply to check reopening after
  reconnect.
- The Activity picker reads two sessions, filters their rows, and selects an
  unfocused pane in an inactive split window. Only panes in the two displayed
  windows open terminal streams. The selected pane receives a synthetic keystroke.

All three check PTY restoration and confirm the negotiated revision in the
relay log. With `rex-tui` and `lab_grid` built, run only the review matrix:

```sh
export TMPDIR=/var/tmp
export REX_LAB_TUI_MATRIX="$REX_FIXTURES"
python3 -I -B -m unittest discover -s tools/lab -p test_tui_review.py -v
```

The review tests use preview.25 at r24, snapshot.2683 at r20 and r25, and
snapshot.2742 at r27 by default. For a local repeat with a substitute
snapshot, set `REX_LAB_TUI_REVIEW_SNAPSHOT` to its Rex executable. The review
tests still pin and verify each API revision. The fixture needs IPv6
loopback support and uses only local servers and sockets.

Run the transfer review scenario with the same environment and binary overrides:

```sh
python3 -I -B -m unittest discover -s tools/lab -p test_tui_transfer.py -v
```

It checks the r20 gate and, on supported revisions, file and directory
uploads and downloads, relative paths, conflict refusal, literal glob characters,
numbered downloads, skipped links, empty directories and staging cleanup. At
r27 it also changes pane focus during confirmation, sends terminal input during
a throttled upload, cancels transfers in both directions, and drops the
connection before the final upload write. The relay verifies the selected API
revision and the PTY driver checks terminal restoration.

Run `test_tui_key_events.py` with the same matrix and binary overrides to
check Kitty negotiation and the exact press, repeat, and release bytes read
by two pane programs across focus changes and a dropped reply. A legacy
host and pane check plain typing and terminal restoration.

With the same environment, run `test_tui_forwarding.py` to check port
forwarding. The lab runs Rex in a private network namespace with only
loopback enabled. The TUI reaches it through the lab's Unix socket relay.
The test occupies the requested port on the TUI side, then sends HTTP
requests through the displayed fallback endpoint to distinct IPv4 and IPv6
listeners on Rex's side. It checks local listener closure after Stop,
after detach, and after a relay disconnect at r27. This fixture needs
unprivileged user and network namespaces, `unshare`, and `ip`.

Run the opt-in Ghostty style fixture with a `rex-tui` build that supports rich
host styles and a private lab server. It uses the same `lab_grid` build and
binary overrides as the lifecycle fixture.

```sh
TMPDIR=/var/tmp \
REX_LAB_TUI_STYLE_REX="$REX_FIXTURES/0.1.0-preview.25/rex" \
REX_LAB_TUI_STYLE_REVISION=24 \
python3 -I -B -m unittest discover -s tools/lab -p test_tui.py -k TuiGhosttyStyles -v
```

The fixture checks curly and double underline bytes, RGB and palette
underline colors, and overline on `TERM=xterm-ghostty`. It repeats the same
input with `TMUX` and `STY` set separately and checks for single underlines
without the richer sequences. The PTY mirror checks visible text and host
mode restoration. The byte check also requires an SGR reset between the
Kitty keyboard pop and alternate-screen exit during detach. Each run uses
temporary synthetic sessions and cleans up its lab. The same fixture
checks OSC 8 opening, replacement and teardown on the direct Ghostty
configuration. File, loopback and encoded control targets stay as text.
The tmux, screen and legacy configurations emit no OSC 8 sequences.
Ghostty and the multiplexers themselves are unnecessary for these checks.

### Measure rex-tui redraw traffic

Build `rex-tui` and `lab_grid` with the same Cargo profile. Save the
baseline binary before building the candidate. The benchmark starts a
private server, seeds synthetic panes, and alternates the order of the
two binaries on successive repeats. Omit `--compare` to record a baseline
by itself.

```sh
export TMPDIR=/var/tmp
tools/lab/tui_redraw.py --rex /path/to/lab/rex --api-revision 24 \
    --bin /path/to/baseline/rex-tui --compare target/debug/rex-tui \
    --grid-bin target/debug/examples/lab_grid --repeat 2

tools/lab/tui_redraw.py --rex /path/to/lab/rex --api-revision 27 \
    --bin /path/to/baseline/rex-tui --compare target/debug/rex-tui \
    --grid-bin target/debug/examples/lab_grid --host sync --panes 8 \
    --only cell,wide,style,redraw --rtt 100 --rate 32768 --repeat 2
```

The cases cover an isolated one-cell echo, scroll by one line, replacement
of a wide glyph and a combining character, changes to cell styles, resize
between 120×40 and 100×32, and a train of 24 redraws per pane at a target
of 30 Hz. Resize uses one pane. `--rate` paces the outer PTY reader in bytes
per second. `--rtt` adds delay through the private Rex relay and samples the
actual control ping round trip separately.

The JSON lines give a two-second idle CPU and byte sample, raw byte counts,
and the completion time of each cursor-visible update observed by the
reader. A fenced update completes when the reader receives its closing
sequence. Action-to-completion runs from key injection or resize request to
the complete frame containing the fresh marker in every pane. For the cell
case this is key-to-visible echo in the PTY mirror. The redraw case also
reports observed updates per second. These times include paced reads and
any Rex round trip. Physical screen presentation is outside the measurement.
The paired runs check the final pane text and visible cursor for every
sample. The Rust renderer tests also compare cell styles.

Pass `--out NEW-DIR` to save the JSON lines and a raw synthetic PTY stream
for each trial. The sample byte offsets point into that stream. Use the same
build profile, host profile, reader rate, link delay, and pane count when
comparing runs.

## Check Insert File by desktop drop

Use a fresh lab name, GJS with the GTK 4 introspection bindings, and a
separate fixture executable. Install ImageMagick for the outline check. On
X11, also install a C compiler and the Xlib headers for the source that
delays the file list. The driver opens two private servers. `rex-gui`
reaches one on its own socket, as This Computer. The other is a saved remote
host behind a relay on a Unix socket, so `rex-gui` can't confirm that it is on
this machine and copies files to it. The remote server does not need SSH or
another machine.

```sh
python3 -I -B tools/lab/file_drop.py drop-x30 --bin target/debug/rex-gui \
    --rex "$REX_FIXTURES/1.0.1/rex" --revision 30 --api-revision 30 --backend x11 \
    --evidence /path/to/existing/evidence-directory --record
```

Repeat with `--backend gnome` (without `--record`) and with preview.25 at
`--revision 24`. `--revision` checks the workspace connection; it doesn't
change the client's offer. To check the floor, use snapshot.2683 with
`--revision 20 --api-revision 20`.

The GTK source offers the file list through the display backend. Native
pointer movement crosses the focused pane and releases over the other pane.
Raw PTY readers check that only the release pane gets the escaped paths,
with one trailing space and no Enter.

On This Computer, the driver drops one file, four files, a folder, a file
with a folder, and 17 files. It repeats them with bracketed paste on, and
drops 20 items at a Bash prompt and compares the arguments Bash read. Each
drop must be one paste of the original paths, with nothing new in the
server's upload folder. It also counts the outline's pixels while a drag is
over the pane, after it leaves, after Escape on GNOME, and after a release
outside the window.

The driver also holds the file list until after release. If the host stays
the same, the path is typed once in the release pane. Across a host switch,
a toast shows and neither server gets an upload or input.

On the remote server, the driver reads the copied files back and checks
their bytes, and counts the requests that `rex-gui` sent. From r51 it drops
files, a folder, a mix and 17 files, and each drop must be one
`terminal.drop` with no upload, question, card or notice left behind. It then
slows the relay to 512 KiB a second. The card must show while an 8 MiB folder
copies and go once the path is typed, and nothing may be typed after
**Cancel**. A file dropped while that folder copies must be uploaded and
typed first. At a Bash prompt it drops the same mix twice and expects the
second copy under new names. Last, it makes the shell's folder read-only. A
file must then go through the upload, and a folder must leave a card with
Rex's reason and no upload.

Run it with snapshot.3468 at `--revision 55`, and again at
`--revision 51 --api-revision 51`. With newer fixtures, give `--revision` the
server's own revision, up to the client's newest.

Below r51, 17 files must give a notice. For a folder-only or mixed drop, the
driver checks both upload methods and the PTYs on both servers before
confirmation and after **Cancel**. On r20 the remote folder drop still
requires a newer server. To compare an older binary, `--baseline`
expects file drops to open the copying confirmation remotely and to do
nothing apart from a toast on This Computer. Both servers and the display
stop at teardown; review captured images and clips before sharing.

## Check large terminal pastes

Use a short private `TMPDIR` outside `/tmp` and verified fixtures. The
probe creates its own lab for each pin and removes it after teardown.
It needs no display. Run from the repository root with Bash:

```bash
for row in '1.0.1 31 31' '1.1.0-preview.4 69 69' \
           '1.1.0-snapshot.3811 69 73' '1.1.0-snapshot.3842 73 74' \
           '1.1.0-snapshot.3905 74 75'; do
    read -r build first last <<< "$row"
    for ((pin=first; pin<=last; pin++)); do
        tools/lab/text_paste_probe.py "text-${build##*.}-$pin" \
            --rex "$REX_FIXTURES/$build/rex" --revision "$pin" || exit 1
    done
done
```

The probe compares `help.all` with the terminal's `drop` list and checks
the refusal one byte over the limit. On supported pins it sends a 2 MiB
text item between two keys to an unfocused raw PTY. It checks exact bytes
with bracketed paste off and on, switches mode before the end message and
interrupts another transfer before that message. The focused PTY must
stay empty. See [large terminal pastes](rex-api-compatibility.md#large-terminal-pastes).

## Check the terminal drop method

Use the verified Linux x86-64 fixtures above. The probe confirms the exact
control revision and drives the terminal method and its byte streams
without a display. It starts a fresh lab for each run and a separate
`NAME-up` lab for the legacy interruption comparison at r31 and from r55.
Use a fresh name and keep `TMPDIR` short and private:

```bash
export TMPDIR=$(mktemp -d /var/tmp/rex-drop.XXXXXXXX)
for row in '1.0.1 31' '1.0.2-snapshot.3416 49 50' \
           '1.0.2-snapshot.3468 48 49 50 51 52 55' \
           '1.1.0-snapshot.3518 57' '1.1.0-snapshot.3555 57' \
           '1.1.0-preview.4 69' '1.1.0-snapshot.3811 69 70 71 72 73' \
           '1.1.0-snapshot.3842 73 74' '1.1.0-snapshot.3905 74 75'; do
    read -r build pins <<< "$row"
    for pin in $pins; do
        tools/lab/terminal_drop_probe.py "x-drop-${build##*.}-$pin" \
            --rex "$REX_FIXTURES/$build/rex" --revision "$pin" \
            > "$TMPDIR/$build-r$pin.jsonl" || printf 'Probe failed: %s r%s\n' "$build" "$pin"
    done
done
```

The probe checks the catalog, the terminal row and a pathless file at
each pin. From r49 it also checks a same-machine path and an onboarding
row without `drop`. From r51 it sends three files, a nested folder and
17 files. Every tar member uses fixed numeric IDs and blank owner names.
For cancellation, each method runs first in its own lab. The probe
records the server lock entries before the transfer, interrupts the
second stream and checks both PTYs and the directory tree at one and
65 seconds. From r55, it also drops a file at a Bash prompt and checks
whether a drop with mixed path hints creates a directory before any
stream opens.

The JSON lines record copy locations, byte and PTY checks, close codes
and directory counts. The probe checks for remaining processes and
removes each lab directory after teardown. To check what `rex-gui` does with
the method, run [`file_drop.py`](#check-insert-file-by-desktop-drop) with
the same fixture and the desktop's default revision on both backends.
See [the measured results](rex-api-compatibility.md#terminal-drops-from-r49).

## Qualify transfer limits and interruptions

The transfer review also runs the limits and interruption cases at each
supported pin in the matrix above. Run the matching GUI scenario against
the same isolated server builds, on X11 and headless GNOME Wayland:

```sh
python3 -I -B tools/lab/gui_transfer.py transfer-x24 --backend x11 --display :174 \
    --bin target/debug/rex-gui --rex /path/to/preview.25/rex --api-revision 24
python3 -I -B tools/lab/gui_transfer.py transfer-g27 --backend gnome \
    --bin target/debug/rex-gui --rex /path/to/snapshot.2742/rex --api-revision 27
```

Use fresh names and an available explicit X11 display. Both scenarios use
only synthetic data. The GUI scenario uses a scripted file chooser on the
lab's private D-Bus (PyGObject with Gio) and reads its transfer cards from
screenshots (ImageMagick and Tesseract with English data). Use `--evidence DIR`
to copy those screenshots out. The GUI driver needs r23 or later. The TUI
review separately checks refusal at the r20 floor.

| Case | Both clients unless noted |
| --- | --- |
| 100 MiB file and 4,096-entry tree | Upload and download each fixture. Check exact paths, SHA-256 hashes, entry counts including the root, and an empty directory. |
| Sparse 1 GiB file and 4,097-entry tree | Refuse each fixture in both directions. Check that neither a destination nor staging residue is left behind. |
| Uploaded file whose receipt is lost | Withhold the normal close on the transfer stream. Cut and restart the relay only after server publication is visible and the close is held. Check the unknown outcome, exact committed bytes, and one `upload_begin` across reconnect. |
| Server restart during GUI upload | Stop the server after a file appears in the server's extraction directory and before the tree is published. Restart and check that no destination or staging remains and the upload was sent once. |
| Server restart during TUI download | Throttle data until the client has a partially written staging file. Stop and restart the server. Check local cleanup, an intact remote source, and no replay on reconnect. |

## The relay

```sh
lab relay start                 # unix://$TMPDIR/rex-lab/NAME/relay.sock
lab gui start --bin … --relay   # or: lab tui --relay …, lab rex --relay …
lab relay delay 300             # every chunk waits 300 ms, in order
lab relay rate 512 --only data  # data connections carry 512 KiB a second each way
lab relay stall --only data     # freeze the data connections open now
lab relay hold session.attach 3000   # the next attach's reply waits 3 s
lab relay drop-reply session.new_window   # the next New Tab reaches Rex, but its reply does not
lab relay clear                 # clears delay, rate and pending gates, not stalls
lab relay stop
```

A stall freezes the connections open at that moment, both ways, without
closing them, as a laptop's sleep or a network change leaves a socket.
Connections opened afterwards are forwarded, as after a reconnect. `--only`
sets one shared filter for stall, delay and rate: `control`, `data` or `all`.

A delay adds latency without slowing anything down: every chunk arrives as
late as the others. A rate slows the stream itself. The relay reads no
faster than the rate, so the sender waits as it would on a slow link, and a
file transfer lasts long enough to watch its progress or cancel it
part-way. `relay rate 0` lifts the limit.

A hold reorders instead: the reply to the Nth request for a method
(`--nth`, counted across control connections from when the hold is set)
waits while every later message passes it. The server answers methods it
doesn't order (see "Order of Requests" in the API reference) in whatever
order they finish, so this makes a late reply happen on demand. Control
connections are cut into whole WebSocket frames for it.

`drop-reply` arms a one-shot gate across control connections. Wait for a new
`drop-reply armed` line in `logs/relay.log` before sending the request. The
relay forwards the first request for that method, drops the response with
the same ID on that connection, and closes both ends of that connection.
Other connections and later requests pass normally. The cut is tied to the
reply, not a timer, and takes precedence over holding the same reply.
Run the command again to rearm it. Clearing or rearming does not change
what happens to a reply to a request already forwarded by the gate.
Like `hold`, it matches whole, unfragmented control text frames.

The relay logs each connection, stall and held reply to `logs/relay.log`.
The lost-reply gate logs only its phase and the relay's connection number,
not the configured method, wire IDs, request data or reply data.
`relay start --audit-resume` also logs the negotiated revision, allowlisted
request names, pseudonymous block tags and Program Resume event counts. For
each Program Resume records reply it logs how many records there are and how
many are chosen, trusted, or carry commands or `env`. It never dumps request or reply bodies, resume commands or credentials. Use
normal `lab rex` (without `--relay`) for test setup so the audit covers only
GUI traffic.

The control API's own lifecycle probes, which stall connections from inside
a test, are in `crates/core/tests/api_compatibility.rs`; see
`docs/rex-api-compatibility.md`.

### Lost create reply

```sh
tools/lab/lab.py lost-tab lost-reply --bin target/debug/rex-gui \
    --rex /absolute/path/to/preview.25/rex
```

Use a fresh lab name. The check opens two sessions, sends New Tab once,
queues keys behind it, and cuts the control connection at the create reply.
It waits for the client to reconnect, compares the tab and pane IDs to
Rex's session tree, and switches to the other session and back. It checks
that neither session received the stale input and that neither the create
nor the input was replayed. Fresh input and a second intentional New Tab
must then work. A control delay gives the test time to stage the keys; it
does not trigger the cut.

The command prints a PASS line for each checkpoint and stops its lab even
on failure. A passing run removes the lab; a failing run leaves its files
for diagnosis. Use `--backend gnome` for Wayland, or `--api-revision 20`
with snapshot.2683 to check the client floor. This exercises a lost reply on
disconnect, not an RPC deadline while the connection stays open.

## Two hosts

See [Two hosts side by side](lab-host-views.md) for the comparison of
tiled windows and a single window with two workspaces.

`multi-host --case baseline` checks one `rex-gui` window against two
dedicated Rex builds. The lab opens the local server as **This Computer**
and the second server as a saved Unix host behind a relay. Both servers have
a session and tabs with the same names. The check selects exact tabs,
including through **Go to Anything…**, and requires fresh terminal paint as
well as the server's pane contents. While the second host's relay is down,
it opens one new tab and checks terminal input on This Computer. It then
restarts only the relay and intentionally returns to the original remote
terminal.

```sh
cargo build --release --locked -p rex-gui --features terminal-bench
python3 -I -B tools/lab/lab.py pair multi-host --case baseline \
    --bin target/release/rex-gui --local-rex "$REX_FIXTURES/0.1.0-preview.25/rex" \
    --remote-rex "$REX_FIXTURES/0.1.0-snapshot.2742/rex" --expect-revisions 24,27 \
    --backend x11 --out "$OUT"
```

Set `TMPDIR` to private executable scratch outside `/tmp`, short enough for
Unix socket paths. The command reserves `NAME-a` and `NAME-b` and refuses
existing labs. Set `OUT` to a new or empty private directory outside both labs.
Use `xsel` for X11, or use `--backend gnome` and install `wl-copy` and
`wl-paste`. The command reads **Copy Version Info** from the lab display only.
`--expect-revisions` lists the expected negotiated revisions in local, remote
order. `--api-revision 20` caps the whole window, not only one host.

Without `--case`, the command runs `baseline`, `outage`, `handoff`, and `soak`
in order in the same window. Use `--case outage` to start from a healthy
fixture and run the outage checks:

- Freeze terminal output, control traffic, and then both on the attached second
  host. The relay confirms each freeze on an existing connection. The window
  stays on the host while its terminal and control connection recover. Between
  freezes, the lab restarts the relay and times the first fresh terminal frame
  without switching hosts.
- Stop the relay so new connections fail too. Switch to This Computer, create
  a tab, type, and acknowledge new activity in another tab. Compare those
  timings with the same actions when both hosts are reachable. The five-second
  checks are lab deadlines, not a performance guarantee.
- Wait for the background host to say **Offline**, then restore only its relay.
  The lab holds the first tab-view reply for 2.5 seconds. The old tab title must
  remain while the reply is held. The new title and activity mark must appear
  with This Computer still selected, before any search or click and without a
  new terminal connection. The host's Offline or Reconnecting note must also
  clear before the lab opens search. It can clear before the tabs update.
- Check the new title in **Go to Anything** without attaching to that host.
  Open the result and check Activity, fresh paint, and input in the original
  terminal. The report records time from relay restoration to the observer
  connection, held reply release, and first fresh metadata frame. Selection
  to fresh terminal paint is a separate measurement.

Pass `--expect-path-wake` to require fresh metadata within five seconds of
the Unix relay returning, including the held reply. It requires `--case outage`
or `--case all` (the default). The same command
without that option can measure a build that relies on its retry timer.

For a routed check, use `--case outage --routed-path hint` with `ip` and
rootless user and network namespaces. The lab starts in a new namespace
with only loopback enabled and uses a TCP relay to the second lab server.
After the relay returns, the lab adds a route inside that namespace. It
requires a passive connection within two seconds of the signal and fresh
metadata within five seconds. It then removes the test route and checks
that the healthy observer stays connected. Use `--routed-path timer` to
restore the TCP relay without a route event and check the scheduled retry
against the 20-second budget.

Use `--case handoff` with the same command to check work pending on the old
host as the window switches:

- Type a key and paste through the private display's clipboard. The inert
  terminal checks the exact byte order and the other terminals' counts.
- In the private Settings window, allow script questions from the saved
  socket. Leave a question waiting on that host, switch to This Computer
  and press Enter, then answer a different local question. Check the
  intended caller's result and the saved host's app reply count.
- Queue a key and paste behind **New Tab** on the saved host. The relay
  forwards the create, drops its reply and closes that connection. Switch
  to This Computer with the relay down. After restoring the relay and
  switching back, check that the original create made exactly one tab,
  no pane received the queued bytes, and fresh input and a deliberate second
  create work. The saved host's default interactive shell must read its
  private startup file so the lab can use an inert child in each new tab.
- Cut a pending session attach on the saved host and hold fresh input while
  its connection is down. Switch hosts before restoring the relay and
  check that the held input does not reach either host during the round
  trip.
- Check **Show Program Resume** at each host's negotiated revision and audit
  the deliberate records read on the saved host. Audit the presence of a
  create key on that host at r26 and later.

A failed check names the phase and exits nonzero. The output file is
`baseline.jsonl`, `outage.jsonl`, `handoff.jsonl`, `soak.jsonl`, or `all.jsonl`,
depending on case selection.
It contains only phase results, build versions, run-local labels, counts, and
timings. The command takes both labs down and removes their private data; it
doesn't export screenshots or raw logs. Terminal paint measures when the
GUI drew the marker into a frame. Both Rex servers listen on private Unix
sockets. These cases cover Unix and routed TCP relays.

### Two-host resource retention soak

Use the release build with `terminal-bench` from the two-host example above.

```sh
python3 -I -B tools/lab/lab.py pair-soak multi-host --case soak \
    --bin target/release/rex-gui --local-rex "$REX_FIXTURES/0.1.0-preview.25/rex" \
    --remote-rex "$REX_FIXTURES/0.1.0-snapshot.2742/rex" --expect-revisions 24,27 \
    --backend x11 --out "$OUT"
```

Use `--cycles 2` for a short run with one recovery cycle and one healthy
cycle. By default the soak runs for 30 minutes, finishes its current cycle,
and samples again after 30 seconds idle. Use `--seconds` to choose a shorter
timed run or `--no-fault` for a separate healthy control run. The whole-run
watchdog allows 34 minutes for the standalone soak or 42 minutes for all
cases, plus teardown. Use a fresh name and output directory each time.
`--x11-display :N` can choose an unused display when another lab on the
machine uses automatic display selection.

Each recovery cycle visits the saved host, cuts only its relay, switches to
This Computer, creates one temporary tab, types into the original local PTY,
and closes that exact temporary tab. The saved host's tab title changes while
it is unreachable. After the relay returns, that title must appear in the
sidebar while This Computer is still selected. The driver checks that the
passive observer opens no terminal stream, then selects the saved host and
checks its first fresh paint in the original remote pane before returning to
This Computer. Healthy cycles exercise the same work with the relay up. The
same servers, original PTYs, and GUI process must survive each cycle.

`soak-checkpoints.jsonl` records the baseline, settled cycles, and idle tail
with the local pane visible. It includes GUI FD, socket and thread counts, RSS,
PSS and anonymous memory, staging-file counts, and both servers' connected and
reserved clients by role and attachment to the anchor session. For the relay,
`closed` means logged closes and `retired` counts remaining connections that
ended when their relay process exited. Relay counts cover only the saved host.
The local stream count is inferred from the attached workspace and visible
pane, with the GUI's aggregate socket count recorded alongside it. Hidden
local streams are outside that estimate. SSH is marked `n/a` for this Unix
fixture.

`soak-summary.json` reports the count, p50, p95 and maximum of each latency
measurement by cycle type. A key-to-paint starts at key injection and ends at
the first frame with the PTY's response. B observer latency starts at relay
listen or the healthy title change and ends at the first fresh sidebar frame.
B select-to-paint measures from the selection attempt to the first fresh
terminal frame. In recovery cycles the summary also includes relay outage
length and the full interval from listen to terminal paint. Compare settled
resource ranges and the idle tail on the same build, backend and workload.
Growth calls for a repeat before attributing a leak. These samples do not
measure heap allocations, GPU memory, or physical presentation latency.

## Resource retention soak

Use a release build and a fresh lab name and output directory:

```sh
tools/lab/retention_soak.py retention --bin target/release/rex-gui \
    --rex /absolute/path/to/snapshot.2683/rex \
    --out /path/to/retention-results
```

One GUI process runs for 30 minutes, finishing the cycle in progress at
that point. Each cycle creates a tab, draws styled text and Kitty images,
deletes the image, downloads and checks a fixture file, closes and undoes
a split, switches tabs and sessions, then closes the extra tab and
session. Before each session switch, the driver checks that the tab still
belongs to the target session and selects its current or cached sidebar
row. After each switch, it checks for a connected GUI client on that
session and the expected pane on screen.

The driver stops and restarts only its own server, with session restore
on. It waits for the original pane and fresh relay connections before
sampling. It takes the lab down even if a step fails.

`checkpoints.jsonl` has the baseline, one sample after each cycle settles,
and a final idle sample. Each records FDs and thread names from `/proc`,
RSS and PSS from `smaps_rollup`, live relay control and data connections,
server-reported GUI attachments and blocks, and named transfer staging
files. Relay counts exclude direct connections such as This Computer;
inspect the raw GUI socket FDs and the server's client list as well.
Compare settled ranges and trends, not only startup versus the last row.
The measurements do not count live heap allocations or GPU memory.

Use `--cycles 2` for a short probe, `--backend gnome` for Wayland,
`--api-revision 20 --skip-transfer` for the API floor (downloads require
r23), and `--no-reconnect` to isolate the cycle from server restarts.

## Session and Program Resume testing

`server start --rex PATH --restore` enables the server's session restore for
that run. The default remains off. `server stop` preserves the lab's
`server-state`; start the same named lab with `--restore` again to test an
actual restart. Run [the Program Resume exercise](lab-program-resume.md) for
eligible and declined records, reconnect, and host-switch cases.

## Images

`tools/lab/kitty_image.py` draws a test image with the kitty graphics
protocol: four quadrants, red, green, blue and yellow, over a given block of
cells, so a screenshot shows where it landed and which way up. It also
replaces an image many times over, as a program redrawing its picture does,
and deletes it. Run it in a lab pane:

```sh
lab rex send -s s1 "python3 -I $PWD/tools/lab/kitty_image.py draw --at 2,1 --cells 16,8$(printf '\r')"
lab rex send -s s1 "python3 -I $PWD/tools/lab/kitty_image.py replace --times 300 --px 600$(printf '\r')"
lab rex send -s s1 "python3 -I $PWD/tools/lab/kitty_image.py draw --unicode-placeholder --at 3,6 --cells 20,8 --format png --id 33620483$(printf '\r')"
```

The last example sends a virtual placement (`U=1`) and prints U+10EEEE
cells to display it. The image ID is `0x02010203`: the foreground supplies
`0x010203`, and the first cell in each row supplies the high byte with its
third combining mark. The other cells inherit the row and advance the
column. The underline color selects placement 17. The image keeps its aspect
ratio within the requested cells and is drawn below text and selection. Use
`--z` only with direct placements.

`--help` lists the formats (RGBA, RGB, PNG), chunking, z layers, source
rectangles and offsets. If a second window had focus, use `activate` to
return it to the workspace window before comparing colours.

## Launch and residency

The [portable desktop image study](lab-appimage.md) compares the
unpacked release with AppImage extraction through the first visible
terminal output and the first confirmed command.

Run `lab.py NAME perf` to compare release clients on a new Rex server.
Build the GUI with `terminal-bench` for the scene markers, not
`terminal-bench-atlas`. Use a release `lab_grid` to act as the TUI's
outer terminal. Pass dedicated build paths, not installed executables or
launchers. Perf copies the executables into the private lab before it hashes
or starts them. Both GUI builds must support `REX_RUNTIME_DIR`.

```sh
scripts/build-cache.sh run --kache -- cargo build --release --locked \
    -p rex-gui -p rex-tui --features rex-gui/terminal-bench
scripts/build-cache.sh run --kache -- cargo build --release --locked -p rex-tui --example lab_grid

tools/lab/lab.py launch-27 perf --rex /path/to/snapshot.2742/rex --api-revision 27 \
    --gui /path/to/baseline/rex-gui --compare-gui /path/to/candidate/rex-gui \
    --tui /path/to/baseline/rex-tui --compare-tui /path/to/candidate/rex-tui \
    --grid-bin target/release/examples/lab_grid --panes 1 5 20 --cache both \
    --repeat 20 --out /path/to/new-report
```

Choose either client or both. Pass the same binary twice for an A/A
control. Odd pairs use baseline then candidate; even pairs reverse that
order. Each launch gets a fresh session with 1, 5 or 20 balanced panes
and fresh settings. `--cache warm` still runs an unreported cold launch
first. Only the warm launch of the same role and pair reuses the cold
launch's private XDG, shader and font cache. This does not empty the Linux
page cache or restart the display or server. Use `--host` and `--grid-size`
to choose the outer terminal's replies and dimensions.

For a local GUI comparison, `--windows 3 --panes 1` opens two more native
workspaces with **New Window** in the original process. Each workspace gets
its own session and seeded pane. The lab checks native window ownership,
focus, unique painted content, and a fresh input response on a distinct live
attachment at the requested revision. It samples process memory once, with
all three windows still open. The report also times opening the second and
third windows to content and verified input. This workload does not combine
with session switches, reconnects, remote links, profiling, or the TUI.

The report measures four intervals from right before spawn or fork:

| Interval | GUI (Xvfb, lavapipe, motion off) | TUI (owned PTY) |
| --- | --- | --- |
| Stage | First completed terminal scene | Alternate-screen entry observed on the PTY |
| Presentation | First nonblack pixels on an initially blank center strip of Xvfb | First nonempty committed alternate-screen grid |
| Content | One completed terminal scene with every expected pane marker | One committed alternate-screen grid with every expected pane marker |
| Verified input | A different response painted after one injected key and confirmed by the destination pane | A different response in the visible grid after one injected key and confirmed by the destination pane |

First pixels can be window chrome and may precede the first terminal
scene. Neither display observation measures physical scanout. The TUI
grid is from `lab_grid`, not from a desktop terminal emulator. A grid
inside a synchronized update does not count until the closing sequence.
The test foreground does not echo the key. It prints its response only after it
receives that key, and the response never appears in the sent input.

After verification, the test waits 750 ms and measures only the selected
client: RSS, PSS and anonymous memory from `smaps_rollup`, peak RSS,
thread count and minor/major faults since launch. No resource sampling
runs during launch timing. `--profile` runs separately, sampling steady
CPU with `perf` after verification; it does not report timing or memory
samples and cannot run with a comparison or an action.

`--link local` uses an audited Unix relay with no added delay. Its
forwarding and audit cost are part of the sample; do not compare it to
older direct-socket results. `--link delay --delay-ms 20` adds 20 ms
each way through that relay and records the applied setting. `--link
loopback` and `--link tls` need `unshare` and `ip`; they only listen on
loopback in a private network namespace. TLS also needs `openssl`. The
client checks a certificate for the loopback address, signed by a CA
created for this lab. System trust does not change. Run `--link tls
--tui PATH --grid-bin PATH --untrusted` separately to require an
unknown-CA alert at the private listener. This Computer cannot reach the
fixture except in the three-window workload, where it uses the same audited
relay so New Window can run the seed command. The relay matches the launched
client's socket to its direct workspace attachment and negotiated revision.
Its live data stream must carry the reply from the seeded pane before perf
records the sample.

`--switch` times selecting another session through the GUI sidebar or
TUI picker until its distinct content appears. `--fault reconnect` cuts
the relay without restarting the server or panes. It reports the outage
and the time from restart to content printed during the cut. Each
check also verifies fresh input in the destination after recovery.

The output directory must be new, outside the lab, and outside `/tmp`.
`results.jsonl` contains hashes, the checked server revision, counts,
cache sizes, host load at trial edges, raw samples, and medians and
quartiles by client, role, pane count and cache policy. It does not
include terminal text or tokens. Treat the run as incomplete unless
teardown is clean and the expected sample count matches. The command
takes down its own lab on exit or interruption; if teardown fails,
inspect the lab with `check` before starting another run. Use the same
release toolchain, display, font set and link on both roles. Use a separate
report for each Rex pin.

Choose the primary endpoint and minimum median reduction before running.
Then pass the complete reports for all required pins to the offline gate:

```sh
tools/lab/lab.py launch-gate perf-verdict \
    --primary tui/20/cold/idle_anonymous_kib --keep-threshold 8 \
    /path/to/r24/results.jsonl /path/to/r27/results.jsonl
```

Use `CLIENT/PANES/CACHE/METRIC` to select a timing metric or an `idle_`
metric. The gate recomputes statistics from the launch rows for each pin.
It reports `keep` only if, on every supplied pin, the median reduction
meets or exceeds the threshold and the candidate's inclusive Q3 is
strictly below the baseline's inclusive Q1. Identical binaries always
produce `discard`. Missing pairs, unverified launches, or incomparable
reports also produce `discard` and exit nonzero. The gate needs at least
two pairs per pin; use 20 pairs per pin for qualification. It cannot infer
an omitted pin. The verdict's `workload` records the compared settings,
including `windows`; older reports without a window count use one. Do not
compare a multi-window report with a single-window report.

## Terminal benchmark

`tools/lab/terminal_bench.py` compares `rex-gui` builds with the same Rex
server and display. Build both clients with `--features terminal-bench`
(use release builds for measurements), and keep them at distinct paths.
`--rex` selects the executable for the **new** lab server; it does not
connect to an installed server. For example:

```sh
# Check the driver and instrumentation quickly before a long run.
tools/lab/terminal_bench.py --rex /path/to/rex --bin /path/to/rex-gui \
    --quick --only seq,idle,key-idle,key-busy

# Compare two builds on the same headless GNOME display.
tools/lab/terminal_bench.py --rex /path/to/rex --bin /path/to/baseline \
    --compare /path/to/candidate --backend gnome --gpu --panes both --repeat 3 \
    --out /path/to/benchmark-results/gnome

# Large, eight-pane redraw on Xvfb with lavapipe.
tools/lab/terminal_bench.py --rex /path/to/rex --bin /path/to/baseline \
    --compare /path/to/candidate --size large --panes 8 --only redraw,key-busy

# Compare keypress-to-paint with the RTT through the private relay.
tools/lab/terminal_bench.py --rex /path/to/rex --bin /path/to/baseline \
    --compare /path/to/candidate --only key-idle,key-busy --link-rtt 0,40,100,200
```

The default is Xvfb, lavapipe, one pane, `1400x900`, and the original
six X11 cases (plus the three scroll cases on GNOME). Select the additional
cases below with `--only`. Use `--api-revision 20` with snapshot.2683 to
exercise the API floor.
`--size large` means `2560x1440`; pass `--size WxH` for another size.
`--panes both` runs one pane and a 4×2 tiled layout. The benchmark uses
all panes for output workloads. The typing cases target the first pane.
`--quick` reduces the file sizes, timings, and key count; use it to check
setup, not for the comparison. `--timeout` is the overall wait for a
finite workload's completion paint (default 120 seconds). `--smooth off`
writes Smooth Scrolling off into each trial's fresh settings, so a scroll
case can be compared with its whole-row baseline; the default is on.

Each invocation takes a fresh private root under `$TMPDIR/rex-lab` (or
`/var/tmp/rex-lab`). Use a short `TMPDIR` outside `/tmp` for Unix socket
paths. The driver checks the lengths before starting the server and
rejects scratch paths under directories not owned by you or root, or
under shared-writable directories without the sticky bit. The
`rex-lab` directory itself must be yours and not writable by others.
The Xvfb display uses its own authorization cookie, and headless GNOME uses
its own bus and Wayland socket. The driver focuses the workspace window and
fills the display before checking the visible panes. Settings and
reopen state are fresh for each launch. With `--compare`, the two
binaries launch back-to-back for each case and repetition; the order
reverses on even repetitions. Each launch gets a new session and pane
processes, but the server and display stay up. Software trials and the GNOME
`--gpu` setup require the same installed lavapipe manifest as the standard GUI
lab. With `--gpu` on GNOME, the kit starts one unmeasured lavapipe GUI in the
fresh lab. The driver checks the manifest in `/proc/PID/environ` for that GUI,
stops and reaps it, then uses the captured environment for every trial,
dropping `VK_ICD_FILENAMES` and applying the private trial overrides. On Xvfb,
`--gpu` uses the private Xvfb environment without forcing an ICD.

Both `--gpu` paths require proof from each trial's **`rex-gui`** process,
not the compositor: an AMD Vulkan ICD mapped in `/proc/PID/maps` and an
increase in AMDGPU graphics-engine time on a DRM render node in
`/proc/PID/fdinfo` across the initial pane paint. The trial fails if it
can't prove that; merely loading a hardware driver while enumerating
adapters doesn't count. Successful hardware trials include `gpu_proof`
with the driver, render node, mapped ICD, and graphics-engine delta in
nanoseconds. This delta is a setup check, not a workload measurement.

On exit, the driver signals only groups it still owns in memory, keeping
each group leader unreaped until the group has stopped. It runs the lab's
`check` for leftovers and removes the scratch directory only if cleanup
succeeds. Cleanup does not depend on `lab.json`; its benchmark PIDs are
for diagnostics only. If cleanup is incomplete, the driver reports and
retains the path for inspection. Use `check` to inspect that path, not
`down` or `stop` to signal PIDs from the benchmark journal.

| Case | What it runs |
| --- | --- |
| `seq` | `seq 1 2000000` in each pane |
| `ansi` | `cat` of a fixed 120,000-line file with mixed SGR, indexed and true colors, and UTF-8 text |
| `redraw` | Eight seconds of 60 Hz redraws across each visible grid, leaving the rightmost column clear to avoid wrapping |
| `idle` | Eight seconds of a still terminal with the focused cursor blinking |
| `key-idle` | 20 isolated `x` presses with no background output |
| `key-busy` | 20 `x` presses while all panes redraw at 60 Hz; the top row is reserved for probe markers |
| `scroll-held` | 20,000 numbered lines, four wheel notches up, then one 3 px swipe that stops mid-row; samples the still terminal for the idle duration |
| `swipe` | 20,000 numbered lines, then 240 up and 240 down 3 px finger deltas 8 ms apart |
| `swipe-long` | `swipe` after 200,000 numbered lines |

The scroll cases need `--backend gnome`, because Xvfb has no precise scroll
device. `scroll-held` reports the same metrics as `idle`. `swipe` and
`swipe-long` report paint rate and frame gaps over the gesture, and
`last_event_to_last_paint_ms` from the final motion to the last paint
(`null` when the last paint occurred before the final motion).

The [cursor visibility study](lab-cursor-visibility.md) uses `idle` and
`key-idle` to compare blink settings and motion.

### Compare completed trials offline

Keep the raw files private. Run the summary on the JSON Lines files from
`--compare`. It reads each file separately and prints selected measurements.
It omits paths, host details, raw output and GPU device identifiers.

```sh
tools/lab/terminal_summary.py /path/to/benchmark-results/gnome/results.jsonl
```

Check the header for the display, renderer, workload and API cap. Only
`large-session` records the negotiated revision. The summary labels quick
checks separately. Check that both builds used the same server, driver,
fonts and build options. Use unprofiled runs for timings.

The summary matches baseline (B) and candidate (C) by repeat within each
case, pane count, tab count and link delay. BC means the baseline ran first.
Each pair contributes one difference between run medians. For example,
suppose three idle typing pairs gave these later-key results in ms.

```text
Repeat and order: 1=BC 2=CB 3=BC
Run medians B/C (C-B): 5.00/4.00 (-1.00) 5.00/32.00 (+27.00) 5.00/5.00 (+0.00)
Pairs=3 lower=1 equal=1 higher=1 median difference=+0.00
```

The median difference is zero. The candidate took 27 ms longer in the
one pair where it ran first. Repeat both orders before drawing a conclusion.
The sample count `n`, median and nearest-rank p95 pool observations within
each build. The range covers run medians. Repeated keys in one trial share
a window. Read the first and later keys separately, including counts above
20 ms. The timing ends at application paint and excludes physical
presentation. Stage medians need not sum to the full operation's median.

Missing or duplicate roles, incompatible grids or settings, missing GPU
proof and malformed records produce diagnostics and a nonzero exit status.
Complete pairs remain visible. Startup and switch trials can lack grid
records. Treat `grids=unrecorded` as an unchecked condition. Older reports
also omit planned repeat counts. A file that ends after a complete pair
can then hide an unstarted repeat.

### Compare the first key with later keys

Use the ordinary one-pane `key-idle` and `key-busy` trials first. The offline
summary separates the first key in each new window from later keys. Use
`--key-controls` to test when that first-key behavior returns.

```sh
tools/lab/terminal_bench.py --rex /path/to/rex --bin /path/to/baseline \
    --compare /path/to/candidate --backend gnome --gpu --only key-idle \
    --key-controls shell --repeat 4 --out /path/to/results/shell
```

Repeat with `--key-controls mutter` and a separate output directory.
Both runs use headless Wayland. The default lab input path (`shell`) submits
the symbol through GNOME Shell's virtual keyboard. The second path needs
PyGObject. It sends the Linux keycode through Mutter's RemoteDesktop
interface on the private lab bus. Its injection time includes the D-Bus
request. Neither path measures a physical keyboard.

The driver opens two panes and injects seven keys. It checks the matching
reply in the left pane for a fresh window, a second press, a press after
three idle seconds, a press after pointer motion and another press. It
uses **Focus Pane Right** (Ctrl+Shift+Right) and checks two more replies
in the right pane. Each pane has its own markers. Except for the idle
pause, the driver waits 250 ms before each probe. The ordinary benchmark
keeps its shorter intervals between later keys.

`pre_handler_frames` counts stage paints in the reply window between
injection and handler entry. They precede the key's PTY reply.
`read_to_write_ms` measures the worker's time from reading the key through
writing its marker. It is part of `pty_to_paint_ms`. Compare controls by
condition, separately from the ordinary one-pane runs.

To check pointer hiding on Wayland, keep the pointer over the focused
window. Compare the first reply after motion with the next reply. Check
the PTY receipt and the matching marker in the same pane. A stage paint
before the handler can still occur on both builds.

In a separate private run, trace the GUI with `WAYLAND_DEBUG=client`.
After a typing key, look for one `wl_pointer.set_cursor` request with a
null surface. Typing again while the pointer is hidden should leave it
hidden. Move the pointer to restore its shape. Then send a key and motion
together. If the client receives motion before the 16 ms timer fires,
there should be no delayed hide. With the pointer still, send a key and
switch keyboard focus away before the timer fires. Check that no hide
follows. Keep protocol logs private and exclude traced runs from the timing
comparison.

### Finger lift and scrollback

**Touchpad momentum** is on by default. Turn it off to check that the
view stops at finger lift. In the prototype below, a fast flick moved another
47.5 logical pixels. It also kept moving after the return stroke of a
reversal. A finger event alone cannot rule out momentum supplied by the
compositor.

The comparison used one private GNOME Wayland display, the same virtual
pointer and a primary screen with 20,000 numbered lines on Rex Server
1.0.1. Both paths ran in one instrumented debug build with motion enabled.
The prototype took the final vertical delta at lift, ignored magnitudes
below 5 logical pixels, capped it at 24 and multiplied by 0.78 every 16 ms
for up to nine steps or 190 ms. Only precise scrollback could coast.

The table gives medians and ranges for three runs per path. A slow drag
that delivered only 12 of 18 deltas was repeated. Distance is net travel
in logical pixels from the viewport offset and fractional row. Gap is the
largest interval between terminal paints during the trial. Stop is time
from the final lift to the last paint, zero if it preceded lift. Paint
times measure client work and exclude display presentation.

| Gesture | Path | Distance (px) | Gap (ms) | Stop (ms) |
| --- | --- | ---: | ---: | ---: |
| Slow drag | Direct | 36.1 | 18.1 (17.6–18.7) | 0 |
| Slow drag | Coast | 36.1 | 17.8 (17.5–19) | 0 |
| Flick | Direct | 270 | 17.2 (17–18.2) | 0 |
| Flick | Coast | 317.5 | 32.5 (17.2–33.6) | 164 (160–164.3) |
| Reversal | Direct | 126 | 84.1 (83.5–100.2) | 0 (0–5.5) |
| Reversal | Coast | 121.5 (121.5–125.8) | 32.6 (18.3–33.5) | 160.9 (158.9–164.6) |
| Flick then key | Direct | 270 | 75.4 (53.2–80.8) | 82.5 (65.2–85.9) |
| Flick then key | Coast | 297.9 | 18.8 (17.7–34.6) | 61 (60.2–63.2) |

The slow drag used `swipe:-2x18@16`. The flick used `swipe:-15x18@8`.
The reversal added `swipe:12x12@8` and the key trial added `x`. The
driver delivered the key 58–83 ms after lift and the first reverse delta
65–91 ms after lift. The paint gaps include these pauses.
No coast step followed the new key or crossed into the reverse stroke.
No paint or coast step occurred 300–600 ms after the last lift. The
program received only the six typed characters.

These virtual events cannot establish how a physical touchpad feels.
Check a physical device, compositor momentum, reduced motion, focus
changes, pane and tab switches and scrollback limits when tuning
momentum.

### Large sessions

Use `large-session` to measure how hidden tabs affect the first visible
terminal. It runs alone with one terminal per tab. The default counts are
1, 10, 50 and 64. Rex Server 1.0.1 limits a session to 64 windows. You can
request up to 100 with `--tabs` on a server that supports that many.

```sh
tools/lab/terminal_bench.py --rex /path/to/rex --bin /path/to/baseline \
    --compare /path/to/candidate --only large-session --tabs 1,10,50,64 \
    --repeat 4 --out /path/to/results/x11
```

Run again with `--backend gnome` and a separate output directory for
Wayland. Use the same machine, release profile, display size and server
for both builds. Even repetitions reverse the launch order. Check the
negotiated `api_revision` and the grids in `receipts` before comparing
the runs. Motion is off.

The default `--tab-cache fresh` gives each launch its own empty XDG and
Mesa shader cache. With `--tab-cache shared` the two builds and all tab
counts share the lab cache. The first launch can warm the cache for later
launches. The trial records the choice in `tab_cache`.

The driver seeds each terminal with its own marker before launch.
`launch_to_content_ms` ends when the stage first paints the marker for
tab 1. After the window has focus and fills the display, the driver types
`x`. `launch_to_reply_ms` includes that setup and ends at the first paint
of the reply. `first_key_ms` starts at virtual key injection. These are
application paint times. They exclude GPU submission and scanout.

After eight idle seconds the driver times 20 keys, then another 20 with
each hidden terminal writing 18 bytes about ten times a second. The
single-tab case skips the second set. Use `--busy-tabs last` to limit
background output to the last hidden tab. Compare `background_bytes_per_s`
(aggregate PTY output) with the relay bytes in `intervals.background`,
which include foreground keys, replies, control traffic and framing.

With at least eight tabs, the driver jumps to tab 8 and back. It then
visits each tab in order and revisits the first two. The driver pauses
120 ms before each shortcut, outside the switch timing. Use
`--rapid-switches` to omit that pause (`pre_switch_pause_ms`). The X11
input helper still waits 60 ms after sending each shortcut before it can
accept another input. Wayland has no such delay. The report records this
as `post_chord_pause_ms`. The delay affects the sweep duration. The GUI
can record the destination paint while the helper waits.

Each entry in `switches` records the distance, first visit or revisit,
and time from shortcut injection to the destination's final marker.
The driver checks hidden pane ownership before the sweep.
A stale destination marker, missing reply or wrong key count fails the
trial. A separate key probe after each first visit checks where input
went.

`checkpoints` records the live data streams, cumulative bytes in both
directions through the private relay, GUI CPU seconds and resident KiB.
Compare `startup` (first reply), `settled` (half a second later), `sweep`
(after all visits) and `final` (another half second later). The sweep
interval includes the input checks. CPU percentages use one core as 100%.
The workers check for control files about every 100 ms even when idle.
GUI CPU excludes these wakeups, but the load on the machine grows with
the tab count.

The `switch_ms` summaries separate first visits from revisits and
adjacent switches from jumps. Pool raw samples in each group to compare
percentiles across trials. See the [large-session baseline](lab-large-sessions.md)
for a worked comparison on X11 and Wayland.

### Additional measurements

| Case | Interval or sample | Decision it supports |
| --- | --- | --- |
| `startup` | Process launch to first stage paint and to a paint of known content in every pane, with a fresh profile/cache and then a relaunch using that profile/cache | If only cold startup gets slower, look at first-run initialization and shader compilation; if both do, check shared launch and attach work. |
| `tab-switch` | Release on a toolbar tab chip to known content in the destination tab, after visiting both tabs | Decide whether tab navigation needs faster grid or scene reuse. |
| `session-switch` | Release on a tab in another session in the sidebar (Left toolbar layout) to known content in that session, after visiting both sessions | Decide whether to investigate session reattachment rather than local tab rendering. |
| `resize` | Window resize request to a fresh marker from each PTY after it observes a new grid size, reported separately for shrinking and growing | Decide whether to investigate layout-to-PTY propagation and terminal reflow. |
| `reconnect` | Relaunch the relay to first paint of markers printed in every pane while it was down; the private Rex server and PTYs stay alive | Decide whether to investigate reattach, catch-up, or stale terminal content after transport loss. |
| `idle` | GUI CPU and resident memory at one-second intervals, in addition to paint and wakeup metrics | Decide whether a still terminal burns CPU or retains more resident memory at the same pane count. |
| `unicode-burst` | Same-size grid redraws with wide CJK and combining characters | Decide whether to investigate expensive Unicode cell/glyph handling. |
| `styled-burst` | Grid redraws with RGB, bold/italic/underline, and reverse-video spans | Decide whether to investigate styled rendering separately from plain output. |
| `kitty-burst` | Raw RGBA Kitty graphics uploads replacing the same placement | Decide whether to investigate image decode, upload or replacement throughput. |
| `sync-burst` | A train of redraws bracketed by DEC mode 2026, with the marker inside the closing fence | Decide whether synchronized output delays the final paint or paints more often than expected. |
| `key-idle`, `key-busy` with `--link-rtt` | Existing `x` → visible PTY probe, with a separate control WebSocket ping/pong before each key | Decide whether latency mostly follows the link or grows with rendering load. |

Resize uses 80% of `--size` on X11 and the restored window size on GNOME;
it then returns to full size. Compare the observed `pane_grids`, not only
`--size`. Reconnect reports the separate `cut_to_restart_ms` outage; it
measures a socket loss, not an unresponsive socket or a server restart.
Startup uses a new XDG profile and Mesa cache for every cold/warm pair,
with the same already seeded PTYs for both. `cache_before` and `cache_after`
show disk state, not whether the driver hit its cache. The OS page cache,
Rex, and the display are not reset. `--perf` is not available for startup.

For each launch, `frames_through_content` counts stage paints through the
last pane's first marker. When the client provides phase timings,
`through_content_ms` sums the terminal feed, refresh and paint intervals
through that frame. The summary computes `frame_to_content_ms` within each
launch. That interval also includes waits for the workspace and display.
The phase totals exclude renderer setup, font discovery and other work
outside the terminal hooks.

Burst time starts at release of the prepared workload and ends when the
last pane paints its marker. The driver reports bytes and stage paints per
burst. The marker shows progress, not that every intermediate update was
painted or that every image or glyph reached the screen.

`--link-rtt` accepts distinct, even RTTs in milliseconds (0–1000); each
workload runs with half the requested RTT as `relay delay` in each direction,
on both control and data connections. Even `0` goes through the relay.
Without `--only`, this option selects both key cases. With `--only`, it
expands the selected key cases across RTTs and leaves other cases alone.
Each delayed trial reports `target_rtt_ms`, `relay_one_way_ms`, raw and
summarized `relay_rtt_ms`, and the same `key_latency_ms` as the direct case.
The probe samples the control link without CLI launch, PTY work, or paint;
it is not a breakdown of the key's own path. Compare the distributions
side by side, without subtracting percentiles. The standard benchmark
does not simulate local echo. The [remote typing study](lab-remote-typing.md)
compares both displays and explains the limits of local feedback.

Use `--only seq,ansi` (or any comma-separated case list) for a subset.
Idle, key-idle and scroll-held use natural motion, since motion off
suppresses the cursor blink. The output and swipe cases disable motion.
Compare like for like: same Rex build, display size, pane grids, font,
driver, and workload. The run line records workload sizes and durations,
including the quick-mode values and whether Smooth Scrolling was on.

Progress goes to stderr; stdout is JSON Lines with one run record and one
record per completed trial. `--out` also writes `results.jsonl` and saves
raw logs in a new directory. Each trial reports:

- **Paint rate:** stage paints per second, with frame count and gaps (p50,
  p95 and max). This is not GPU presentation FPS. For `seq`, `ansi`, and
  `redraw`, the clock starts immediately before the Python driver releases
  the panes to run. It includes worker wakeup and, where applicable,
  starting `seq` or `cat`. Each pane finishes when its final marker is first
  painted; the last pane defines the end of the trial. Idle samples use a
  fixed time window. Redraw cases report updates the workers actually
  wrote and `producer_seconds_per_pane`; a slow PTY can miss the 60 Hz
  schedule. This producer interval includes the key-busy warmup and ends
  when the worker sees the stop signal, not with the last key paint.
  `key-busy` refreshes the redraw when a PTY grid changes and keeps autowrap
  off so a pending resize cannot scroll the probe row out of view. It
  reports the final grids and change counts as `redraw_grids_per_pane`
  and `redraw_grid_changes_per_pane`.
- **Process use:** `rex-gui` user plus system CPU from `/proc` (100% is one
  CPU core), and voluntary context-switch counts and rates as a wakeup
  proxy, not a wakeup count. The switch deltas include threads present at
  both samples. The process sampling interval is reported separately; the
  driver takes the end sample right after detecting the paint or time limit.
  These counters exclude Rex, pane processes, and the display server. For
  `idle` and `scroll-held`, Linux cpuidle `state*/usage` also gives physical
  idle-state exits per second across all logical CPUs (excluding POLL).
  The driver takes an adjacent sample of the same duration without the
  GUI. These host totals include other workers; their difference is not
  a per-process wakeup count.
  Unavailable or decreasing counters, or a change in the states, give `null`.
  `idle` adds `idle_samples`, `idle_cpu_pct`, and `gui_rss_kib` from Linux
  `/proc`. RSS includes shared resident pages, excludes GPU memory and other
  processes, and is not peak memory or a leak measurement.
- **Key latency** includes raw samples, p50, p95 and maximum times.
  `inject_to_handler_ms` starts at XTEST submission or the GNOME virtual
  keyboard and ends at the GUI key handler. `handler_to_pty_ms` ends when
  the synthetic program reads the key. `pty_to_paint_ms` runs from that
  read to the first stage paint of its unique reply marker. The worker
  publishes the read time after writing the marker. All three processes
  use the same monotonic clock. The driver rejects ambiguous handlers
  and out-of-order receipt times.
- `inject_to_paint_ms` covers the full action and `handler_to_paint_ms`
  excludes injection. `inject_to_frame_ms` ends at the first stage paint
  in the reply window after the handler. `frame_to_paint_ms` measures
  how much earlier that frame appeared in the trace than the reply. A
  frame can contain unchanged terminal content. These timings exclude
  display presentation. Neither workload predicts text.

The new timed cases include raw `samples` and p50, p95, and max in the
trial record. By default there are three cold/warm pairs, ten switch,
resize, reconnect, or burst samples, and 60 updates per burst. `--quick`
uses one pair, four samples, and eight updates. `--repeat` repeats each
baseline/candidate pair for each selected case, pane count, and target RTT.
Compare a build with itself first on the same setup; a shared runner's
variation is not a regression threshold.

For a CPU profile, keep the release symbols and profile a separate run:

```sh
CARGO_PROFILE_RELEASE_STRIP=none scripts/build-cache.sh run --kache -- \
    cargo build --release --locked -p rex-gui --features terminal-bench
tools/lab/terminal_bench.py --rex /path/to/rex --bin target/release/rex-gui \
    --backend gnome --gpu --only seq,ansi,redraw --perf --out "$TMPDIR/term-profile"
perf report --stdio --no-children -i "$TMPDIR/term-profile/b3.perf"
```

`--perf` attaches Linux perf to the **trial GUI PID**, not the server or
compositor. It enables 997 Hz user CPU-clock sampling after the ready paint
and stops it after the measured workload. Percentages are self time across
GUI threads, not inclusive call stacks. Keep the matching binary to resolve
symbols offline. Compare unprofiled runs for timings.

The feature writes `monotonic_ns event [args]` records to
`REX_TERM_BENCH_LOG`. `frame FEED REFRESH PAINT` means the end of a whole
stage paint. The fields are elapsed nanoseconds spent since the previous
stage paint in `Pane::feed`, `Term::refresh` and `paint_term`, summed over
panes. They exclude the rest of window layout, GPU submission and scanout.
The JSON report summarizes these intervals as `phase_ms_per_frame`;
`marker RXBENCH########` means that paint contained the exact 15-byte
ASCII token; `key x` means the actual key handler saw `x`. Marker records
are not extra frames. The driver names each token with a unique number,
so the full `RXBENCH` token only appears when the worker prints it, not
in the shell's echoed startup command. A missing hook, marker, or key
fails the trial instead of quietly leaving it out of the results.

### Atlas diagnostics

Use `--features terminal-bench-atlas` for a separate counter run on X11 or
Wayland. It includes `terminal-bench` and adds this record to the raw `.events`
log (use `--out` to keep it):

```text
NS atlas WINDOW PRESENTED TERM_HIT TERM_MISS UI_HIT UI_MISS OTHER_HIT OTHER_MISS UPLOADS BYTES GLYPH_INSERTIONS
```

Each record is one window's platform draw attempt. `WINDOW` is the GPUI
window ID; `PRESENTED` is 1 if the renderer queued a presentation, not proof
of scanout. The counters cover activity since the preceding attempt in that
window. A retained scene may be presented with no new atlas lookups; a failed
attempt can defer uploads to a later record. The event timestamp is after the
attempt, so it can be later than the stage paint's marker for that frame.

`TERM` counts glyph lookups (including emoji) inside the terminal grid paint;
`UI` counts glyph lookups outside it. `OTHER` counts SVG and image lookups.
A vacant entry is a miss even if its builder fails or returns no tile. Uploads
count all atlas `Queue::write_texture` calls and their payload bytes, not
queued tiles that were discarded, or unrelated texture writes. A cumulative
`GLYPH_INSERTIONS` for the window bounds how many different glyph keys could
have hit: `max(0, TERM_HIT - GLYPH_INSERTIONS)` is a conservative lower bound
on repeated terminal hits in that interval, without a second hot-path map.

For timing comparisons, use ordinary `--features terminal-bench` builds on
both sides. They compile out all atlas statistics and logging; the diagnostic
build does extra work on every lookup that an optimized build might avoid.
A hit in the window cache bypasses both the raster-bounds lookup and
the persistent atlas. The counters only record lookups that reach the
atlas. To check the counters and invalidation with a GPU or software
adapter, run `cargo test --locked -p rex-gui --features terminal-bench-atlas --test atlas_stats`.
See [Terminal rendering: redraw and bulk output](terminal-rendering.md) for the
cache lifetime rules and how to measure scrollback page clears.

## Qualify a connection receipt

Use the GUI's **Copy Receipt** button against a private server and a second
private host. The driver checks the exact clipboard text against the receipt
grammar, field limits, and synthetic canaries. It reports the allowed phases
alongside the API revision observed on the workspace's own relay connection.
It uses the existing terminal benchmark marker to verify a fresh pane paint
after each link recovers.

```sh
scripts/build-cache.sh run --kache -- cargo build --release --locked -p rex-gui --features terminal-bench
python3 -I -B tools/lab/diagnostic_receipt.py receipt-r25-x11 \
  --rex /path/to/dedicated/rex --bin target/release/rex-gui --backend x11 --api-revision 25
```

Run on X11 and headless GNOME with the r20, r24, r25 and r27 builds in
[Rex API compatibility](rex-api-compatibility.md). Use a fresh name for each
run. The driver also reserves `NAME-observer`, and checks both labs for
leftovers before removing them. It preflights `xsel` or `wl-paste` on the
private display. If the native reader is unavailable, PyGObject and GTK 4
provide a private text field for Paste. Use `--only` for development runs.

The scenarios cover a quiet pane, a data-only freeze, a control-only freeze,
a quick relay restart, a dropped create reply, a held key reply past its
deadline, a passive observer outage, and failed and overlapping host
preflights. A fresh app launch and a round trip between the private hosts
check that an old capture is gone. The driver samples quiet GUI resources
with **Rex Ox Diagnostics** closed. Only the scrubbed phase and resource
summaries are intended for sharing. With `--evidence DIR`, the driver saves
a synthetic UI still after checking the clipboard. Review it before sharing.
Use `--expiry` to include an equal-length sample after natural expiry.

Use the same release build for a short retention run at each pin and for a
30-minute X11 run at r25. Add `--skip-transfer` at r20. The optional receipt
checkpoints arm and clear across repeat cycles, and a run of at least 11
minutes also checks natural expiry while **Rex Ox Diagnostics** is closed.

```sh
python3 -I -B tools/lab/retention_soak.py receipt-soak-r25 \
  --rex /path/to/dedicated/rex --bin target/release/rex-gui --backend x11 --api-revision 25 \
  --cycles 2 --receipt-checkpoints --out "$TMPDIR/rex-ox-receipt/soak-r25"
```

Use `--seconds 1800` in place of `--cycles 2` for the long run. Keep its raw
checkpoints and logs local and report only aggregate FD, thread, memory,
and relay counts. The Rust fake-clock tests check the recorder's storage
limit and revocation directly.

## Displays and leftovers

`x11 start` takes the first display from `:90` to `:199` with no socket in
`/tmp/.X11-unix` and no lock file; `--display :N` asks for one. The kit
waits for its own Xvfb process to report that it is ready and uses a
lab-local Xauthority cookie for its clients. Each lab has one display.

For labs launched through `lab.py`, each process runs in a group of its
own, recorded in `lab.json`, and `down` ends the groups: the recorder,
`rex-gui`, the relay, GNOME and its bus, Xvfb, then the server, whose pane
shells go with it.
`check` also finds anything else whose command line or working directory is
inside the lab. Run it before leaving a lab, and remove the directory once
nothing is left.

## Tests and CI

The lab unit tests use the standard library and run without a display in
CI. The benchmark workload tests use a local PTY and `seq`:

```sh
python3 -I -B -m unittest discover -s tools/lab -p 'test_*.py'
```

The smoke test's step runner and its reader for the window's bounds file are
among those unit tests; the click-through itself needs a display and a
server.

The hosted `ci` workflow does not run `lab.py … smoke`. It has no Rex server
binary, and the kit neither downloads one nor takes a secret for it. Run the
command locally with a dedicated server binary, lavapipe and the chosen
display's dependencies. The GUI steps judge state, not screenshots.
[Releasing](releasing.md) describes the separate maintainer package tests.
`rex-tui` under a PTY needs only the server binary.
