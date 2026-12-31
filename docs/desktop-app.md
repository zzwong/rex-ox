# Rex Ox (`rex-gui`)

**Rex Ox** is the Linux desktop client for Rex. Find it in your app launcher
or run `rex-gui` from a terminal. Run **Open Onboarding Session** from the
**Command Palette** to walk through setup. See the [README](../README.md)
for the other Linux client.

The first time you open Rex Ox, a short opening plays over the whole window
and ends in the walkthrough's first page. It takes 1.2 seconds, or up to 2
seconds longer if the page isn't ready. Any click or key ends it. A key
also reaches the page, except Enter on its own. A message, an error or a
question, such as SSH asking for a passphrase, ends it at once.

The opening plays only the first time you open Rex Ox. That launch is
recorded as `rex-gui/opening-played` in the state directory, even if the
opening didn't play or you haven't finished the walkthrough. The opening
doesn't play if the state directory shows that you have used Rex Ox before,
or while a screen reader is connected. **Open Onboarding Session** doesn't
play it.

With **Animation style** set to **Off** or `REX_GUI_MOTION=off`, nothing
covers the window, even for a moment. Otherwise the window can stay dark for
about 300 ms while the desktop says whether it allows animations. If it
doesn't, or hasn't answered by then, the page shows without the opening.

The walkthrough has five steps: a first page, appearance, coding agents,
your terminal configuration, and a last page with three shortcuts. The
round **Back** button beside **Continue** returns to the step before. The
appearance step changes the app as you pick. Its **Theme** row holds every
theme for the light or dark appearance in use, your own first, and scrolls
the theme you pick to its middle. If one of your themes has the same name as
another, yours also says **Custom**. When you change step, the picture, the
heading and the main button move to their new places while the rest fades.
You can click or type on the new step straight away. With **Animation
style** set to **Off**, or animations turned off on the desktop, steps and
the theme row change at once.

Every step also works from the keyboard. Tab and Shift+Tab go through its
controls, and Enter or Space presses the one with the ring. A group of
choices is one stop: the arrow keys pick the choice beside the current one.
If the picked theme is scrolled out of view when the ring comes to it, the
row scrolls to it. A click anywhere in the walkthrough selects its pane, so
the keys you type next don't go to a terminal beside it.

**Open Onboarding Session** starts at the first page. A walkthrough you left
unfinished keeps its step when Rex Ox comes back to it by itself.

## Launching and session restore

```sh
rex-gui                   # raise the last focused workspace, or open one
rex-gui --new-process     # open a separate process using session restore
rex-gui work              # a session by label, ID, or ID suffix
rex-gui -S rex.example.test  # replace with your Rex server's address
rex-gui --settings themes # open standalone Settings at Themes
rex-gui -e htop           # a new window whose first terminal runs htop
rex-gui --dir=/srv/lab    # a new window with a shell in /srv/lab
rex-gui --version         # versions and build commit
```

`--settings [SECTION]` opens standalone Settings instead of a workspace; it
defaults to General. `--settings=SECTION` also works. This is different from
the lab launcher's JSON `--settings` option.

`--version` (`-V`) opens no window and reads no settings. It prints the
version, build commit, the libghostty-vt release built into the client and
the workspace restore capabilities, such as
`rex-gui 0.1.0 (a488720) libghostty-vt 1.1.0 workspace-restore-v1 quiet-restore-v1`.
The commit is followed by `modified` when the tree had uncommitted
changes. A substituted Git archive supplies the abbreviated commit. An export
without Git metadata or a valid archive revision reports `unknown`.
**Copy Version Info** adds
client and server API ranges, the negotiated revision and connected server
details. `rex-tui` takes the same flag.

`rex-gui` never starts a server. With none running on This Computer, the
window shows **Could not connect to This Computer** with **Retry** and
**Change Host**. Start the server with `rex server start`,
then choose **Retry**.

When you name a session, `rex-gui` checks for a full session ID first, then
an exact, case-sensitive label, then a literal ID suffix. The first match
type must identify a single session. If several sessions match, get a full
session ID from `rex session list --json` on the same Rex host and launch
again with that ID. An empty argument does not select a session. A failed
lookup does not open a different session or host or create a new session.
On a fresh profile, a named launch goes straight to that session instead
of opening the walkthrough.

A bare `rex-gui` launch with no `REX_SERVER` or `REX_SOCKET` asks the last
focused workspace on the same graphical session, display, and profile to
come forward, even if minimized. On X11, the `DISPLAY` spelling must match
exactly: `:0` and `:0.0` are treated as separate displays. Relaunch does not
attach again or change the workspace's session. The window manager or compositor decides whether to
give it focus. If no workspace can receive the request, the app normally
opens one.
If it cannot tell whether a workspace received the request, it reports an
error instead of opening another window.
`--new-process` skips this check and keeps the new process out of future
relaunch activation. A named session or explicit server still opens a new
window. In-app **New Window** still creates a new session.

Turn off **Settings > General > Show window on launch** to start Rex Ox
in the background. Launch it again on the same desktop and profile to open
the first workspace. You can also use an approved **Toggle Visibility**
shortcut on GNOME Wayland. The global **Toggle Quick Terminal** shortcut
opens its own window without opening the workspace. Once you open a
workspace, closing the last window quits as usual.

Only a bare launch can wait in the background. Without a private desktop
activation directory, Rex Ox opens a window. If the background process
loses its activation socket, it quits when no window is open. Rex Ox also
shows a window for the **Remote Control** permissions notice. To open
a separate window immediately, run `rex-gui --new-process`. Commands,
folders, explicit sessions or servers, **Settings** and update restarts
keep their usual behavior.

`client.setting.interface.launch.show_window` takes a boolean `value`.
Omit it to toggle the setting. This changes the next launch, not the
windows already open or which session a workspace selects.

When opening a new window with no session named, it opens on the host and
session that were last on screen, provided that host is This Computer or a
configured remote host. If that session has closed since, it opens the host's
first session, or a new one named `main`. If reopening a remote host fails,
`rex-gui` tries This Computer and shows a notice if it opens there. The next
launch still tries the saved host. A server given with `-S`, `REX_SERVER` or
`REX_SOCKET` doesn't fall back. It gets the remembered session only when
reopening is on, no session was named, and it matches the eligible saved
host. The record is in `rex-gui/last-session.json` under an absolute
`$XDG_STATE_HOME` or `~/.local/state`. **Settings > General > Reopen the last
session on launch** turns reopening off.

On launch, `rex-gui` restores the last active workspace's window size where
it fits on the current display. Wayland also restores maximized or full
screen mode. On X11, a maximized or full screen window reopens at its last
known normal size. Your desktop still places the window and can adjust its
size to fit. **Settings** and **About Rex Ox** do not change the saved size.

### Running a command or opening a folder

`rex-gui -e COMMAND [ARGUMENT...]` opens a new window on a new session on
This Computer. Its first terminal runs the command with those arguments,
in the folder you ran `rex-gui` from. Everything after
`-e` belongs to the command, including options such as `--version`. The
command replaces **Startup command** for that terminal.

`--dir=FOLDER` starts the first terminal in `FOLDER`. A relative folder is
resolved against the folder you ran `rex-gui` from. Without `-e`, the
terminal runs your usual shell, or **Startup command** when it is set.
`--title=TITLE` names the new session. Both also accept the value as the
next argument, as in `--dir FOLDER`. With `--title` alone, the terminal
starts in **Default folder** when it is set.

Use `--app-id=lab.Editor` or `--app-id lab.Editor` before `-e` to match the
new window in a desktop rule. This sets its Wayland app ID or both parts
of its X11 `WM_CLASS`. Without `-e`, it opens a new terminal. Use up to 255
ASCII characters. Each dot-separated part starts with a letter or digit
and can also contain hyphens and underscores.

The settings profile, notification identity and later windows keep the
usual Rex Ox identity. A desktop may group the window separately or show a
generic icon if the ID has no matching desktop entry.

Each of these launches is a separate `rex-gui` process, as with
`--new-process`, and never raises another window instead. If the folder
does not exist or is a file, `rex-gui` prints the folder and stops before
it opens a window or creates anything. These options open sessions on This
Computer only: `rex-gui` refuses them with a session name, with
`--settings`, or when `-S`, `REX_SERVER` or `REX_SOCKET` names another
server.

To keep the output after the program ends, use `rex-gui --hold -e COMMAND`
or `xdg-terminal-exec --hold COMMAND`. The pane shows **Exited** on
success or the exit code on failure, such as **Exited 7**. You can select
and copy the text. Rex keeps the pane even if you disconnect. Close it
with Ctrl+Shift+W. Reattaching does not run the command again.

`--hold` requires a command. Put it before `-e`. After `-e`, `--hold` goes
to the program. Only the first pane gets this setting.

Without `--hold`, the usual **Closing last tab** behavior in
**Settings > Interface > Closing tabs** applies. If the first view the window
receives includes the launched pane, its exit can count as closing the last
tab even when you did not type into it. A window opened with any of these
options ends with its session: when the session closes, the window closes
too, instead of showing another session. Moving the only tab to another
session can close the session it leaves. Once the app asks Rex for that
close, the window no longer ends with that session, even if Rex refuses or
doesn't answer. If the app keeps the session instead, the window still ends
with it. In its new session, the moved program counts as any other: its
exit doesn't close the window.

With **Closing last tab** set to **Close session**, if the app confirms
that the exit left the host's only session empty with no detached programs,
the window closes and leaves that session on the server. If the host has
another session and another client is attached to this one, the empty
session and the window stay open. If the session stays open with no tabs,
the window shows **New Tab** and **Close Session**. If other tabs remain,
the window continues to show them. These windows do not change the session
that a later `rex-gui` launch reopens.

The desktop entry declares `X-TerminalArgExec=-e`, `X-TerminalArgDir=--dir=`,
`X-TerminalArgTitle=--title=`, `X-TerminalArgAppId=--app-id=` and
`X-TerminalArgHold=--hold`. Desktops and launchers that follow the proposed
`xdg-terminal-exec` specification can use Rex Ox as the default terminal. Try
`xdg-terminal-exec --dir=FOLDER htop`. To choose Rex Ox, put
`io.github.zzwong.RexOx.desktop` first in
`~/.config/xdg-terminals.list`.

A missing folder is reported on standard error only, which a desktop
launch does not show. Your shell must expand `~` in a folder name. Rex can
run the command through the server's configured shell. Its `PATH` can
differ from the launcher's.

Without `--hold`, the command can end before the window attaches. If its
pane is missing from the first view, the exit alone does not close the
session or the window. `rex-tui` does not take these options.

## Update notices

Rex Ox shows a notice when a newer release is available. The notice uses
your **Notification position**. Choose **What's new** to open the release
notes or **Later** to hide the notice until a newer release.

On a one-line tarball install, choose **Install update…** to open
**About Rex Ox**. If the notice says the release is ready to install,
About uses the saved download if it is still available. Otherwise About
runs a normal update check, which may offer a newer release. If the version
has changed, About says **The update changed** and shows both version
numbers. Choose **Show update** to see the new offer. Opening the notice
does not give permission to install it.

The notice leaves when About opens. It can return at the next check. It
stays hidden while an install runs and until you restart into the selected
release.

On these installs, **Settings > General > App Version** has a **Download
new updates when available** switch. It defaults to on for fresh stable
installs only. Existing installs keep their previous behavior. With the
switch on, Rex Ox checks for a newer stable release about every four hours
and tries to download the update before showing the notice. This uses
network data and local cache space. GitHub sees the requested version
and architecture.
If the download fails, you can still [update from About Rex Ox](#update-from-about-rex-ox).

Turn off downloads to keep daily checks without downloading files.
Turning off **Check for updates automatically** also turns off downloads.
Turning checks back on does not turn downloads back on.

For one-line tarball installs, turn on **Install updates automatically**
under **Settings > General > App Version** to accept future stable updates.
It is off by default and requires **Download new updates when available**.
Rex Ox checks the archive against the release's SHA-256 checksum. This
checks integrity, not publisher identity. Rex Ox waits for ten seconds
with all windows hidden, then installs both clients and reopens your
workspaces without asking for focus. The same [restart conditions and
desktop limits](#update-from-about-rex-ox) apply as for **Relaunch when
Idle**. Running terminal clients and sessions keep going.

Choose **Later** in the notice or **Cancel** in **About Rex Ox** to skip
automatic installation of that version. You can still install it manually.
If Rex Ox can't save your choice in the usual folder, it warns you and
tries to save a backup. If no location is writable, turn off automatic
installation before you reopen Rex Ox.

Rex Ox waits for a current release check. After **Use previous version**
or the saved installer's offline `--rollback`, Rex Ox skips automatic
installation of the version you left if it can confirm the rollback.
A newer release can still install once Rex Ox confirms the selected
version.

If the current `--rollback` script cannot verify or save the version you
left, it pauses desktop updates for the restored release. This can happen
when the 1.4.0 script installed the update. Check both clients with
`--version`. Turn off **Install updates automatically** or use the terminal
installer for a release newer than the one you rolled back. Older desktops
do not recognize this pause. If you use the 1.4.0 script to roll back, it
may leave no record that would prevent automatic reinstallation.

Rolling back a release candidate such as `vX.Y.Z-rc.N` also skips the
stable `X.Y.Z` update because both report the same version number. You
can still install the stable release manually.

Turning off checks, downloads or automatic installation cancels the wait.
Turning checks or downloads back on leaves automatic installation off.
If the installer already has permission to switch, turning off the setting
cancels a pending restart but does not undo the switch. A separate
**Relaunch when Idle** request keeps its own permission. Rex Ox does not
start updates after you quit.

If you open an older version that supports downloads but not automatic
installation, it can show downloads as off while the two choices are
linked. Turning downloads back on there only enables downloads. To resume
automatic installation, turn it on again in a version that supports it.

The notice offers **Copy update command** for these packages.

- `rex-ox` Debian packages on Ubuntu or Debian.
- Native `rex-ox` RPM packages on non-Atomic Fedora.

Close Rex Ox before you run the command in a terminal. The notice and
**About Rex Ox** use `--update --package` to update only the system
package. A separate tarball install keeps its selected and previous
versions. If the installer does not recognize `--package`, follow the
[package update instructions](releasing.md#update-or-roll-back-a-one-line-install).

On all other copies that check automatically, the notice says "Update Rex Ox
the same way you installed it." That includes legacy exact-tag tarball
installs, other package installs such as Arch packages, and copies whose
install type is unknown.

Source installs and Nix do not check automatically. Rex Ox tells copies
apart by the path of the running `rex-gui` and the installer's own records
next to it.

Rex Ox checks about 30 seconds after you open it if a check is due. Copies
using the same profile can share a check. If another copy is checking,
Rex Ox looks for its answer again after five seconds. Each copy compares
the release with its own version. Rex Ox waits four hours plus up to
15 minutes with downloads on, or 24 hours otherwise. The wait starts when
the request finishes, even if you checked manually or the request failed
while you were offline. Reusing an answer does not reset the interval.
A GitHub rate limit can extend the wait.

Rex Ox checks [the latest release](https://zzwong.github.io/rex-ox/latest.json)
on GitHub Pages first. If that file is unavailable or invalid, it tries
GitHub’s public API. Other apps on the same public IP address share the
API’s anonymous rate limit. Neither request uses your GitHub credentials
or sends user, account or machine data beyond what HTTPS normally exposes.

Automatic checks are on by default. To turn them off, go to **Settings >
General > App Version** and turn off **Check for updates automatically**.
Rex Ox saves this setting. It does not affect the separate manual flow in
**About Rex Ox**. See
[how to update the copy you opened](building.md#check-the-copy-you-opened).

## Update from About Rex Ox

**About Rex Ox** shows the version you opened, its libghostty-vt version
and the Rex Server version.
**Copy Version Info** adds the commit and the API revisions. Below them, a
card shows how to update the copy you opened, with the next step as a
button at its right. Its last line names the install method. On a tarball
install made with the one-line installer, About runs the installer for
you. Rex Ox reads the install's bin and data directories from the
installer's records, not from its own environment.

To install and restart in one step, choose **Install Update and Relaunch**
in the **Command Palette**. **About Rex Ox** uses a saved download or
checks for a newer stable release. Check the version, then choose
**Install and relaunch**. **Cancel** starts focused and leaves both
clients unchanged. If another version is already installed, you only need
to confirm the restart. Only a local action can request this update.

To wait until your windows are hidden, choose **Relaunch when Idle** in
**About Rex Ox** or the **Command Palette**. This local choice applies to
one version and leaves your update settings alone. Rex Ox downloads and
checks that release if needed. It waits for ten continuous seconds with
all workspaces hidden and no restart blockers. Pending terminal input
and pastes must finish first. Close **About Rex Ox**,
**Settings** and other extra windows. Hide **Quick Terminal** and minimize
each workspace. Switching focus alone does not start the wait.

Reopen **About Rex Ox** to see what Rex Ox is waiting for or choose
**Cancel**. **Later** cancels the wait and hides the notice. You can still
choose the same version again. Showing any window resets the ten seconds.
If the installer already has permission to switch, it
can finish, but Rex Ox waits again before quitting. It does not install
twice. Quitting yourself ends the wait. If the release check expires or
fails, check again before scheduling another update.

Quiet relaunch requires support in both versions. Rex Ox requests minimized
windows on Openbox under X11 and GNOME under Wayland, including when it
reopens the previous version. If SSH asks a question, reopen the workspace
to answer it. If authentication times out, choose **Retry** to connect again.
The desktop decides whether to honor the minimize request.
A covered window can still count as visible. Some desktops never
report hidden windows. On other desktops, or to skip the wait, choose
**Install Update and Relaunch**.

To install without restarting right away:

1. If About shows a downloaded version, skip to step 2. Otherwise choose
   **Check for updates**. If a newer release is out, About shows the
   running and offered versions and **Install update**. When Rex Ox can
   lock and read the profile, About honors saved retry deadlines and can
   reuse a successful answer less than five minutes old unless a later
   saved request failed. Reusing an answer does not restart the five-minute
   offer. About subtracts the answer's age from those five minutes. If it
   sees a new answer while waiting, it subtracts the longer of the answer's
   recorded age and the time spent waiting. If GitHub gives a supported
   retry time, About says when to check again. If Rex Ox cannot save the
   deadline, other copies and later launches cannot rely on it.
2. Choose **Install update**. Rex Ox uses the saved files or downloads
   the version you chose. Rex Ox never switches to a different offer. If a
   newer check stops the update, Rex Ox tries to discard the download for
   the version you chose. If it succeeds, About asks you to
   check again. About shows progress as Rex Ox
   downloads, checks and installs the update. The bundled installer needs
   Python 3.
   It checks the archive against the release's SHA-256 checksum and
   manifest. This checks integrity, not who published the release. It
   repeats the checks offline before switching both clients.
3. Choose **Later** to keep working, or **Restart Rex Ox** to open the
   confirmation. Then choose **Restart now** or **Cancel**. Your sessions
   and a running `rex-tui` stay open.

When both versions support workspace restore, **Restart Rex Ox** tries to
reopen each workspace on its original host and session, even with
**Reopen the last session on launch** off. A hidden Quick Terminal stays
hidden. Opening Rex Ox later still uses your launch preference.

If a session is gone or its server is offline, that window shows
[recovery options](#startup-recovery). **Retry** checks the saved host
before asking for the same session. If Rex Ox cannot confirm the original
host identity or the host is paused, the window offers only **Change Host**. Rex Ox does not start a replacement
session or run your startup command again.

**Relaunch when Idle** and **Install updates automatically** wait for the
**Undo Close** period to end. This usually takes a minute, or up to ten
minutes with **Longer undo**. The ten-second wait starts on its own once
all restart conditions are met. If a close times out, Rex Ox waits for the
server's reply before it starts counting the undo period. **About Rex Ox**
shows that the automatic update is waiting for the server to confirm the
close. If the connection stays open but the server never answers, there
is no automatic restart.

If the connection drops and the close reply is lost, Rex Ox can't tell
when **Undo Close** ends. There's no time limit on this wait. Rex Ox keeps
any direct attachment to that session and won't restart automatically
unless the server gives it a new client. Reconnecting as the same client
doesn't clear the wait.

To restart yourself, even if a close reply is missing, choose **Install
Update and Relaunch** in the **Command Palette**. Then choose **Install
and relaunch** if the update is downloaded, or **Restart now** if it's
already installed. Restarting clears **Undo Close** history in
all workspaces. Choose **Cancel** to keep it. A new close can stop the
restart even after you confirm. A check can expire after five minutes.
If it does, check again and confirm the version you want.

If **Restart Rex Ox** is unavailable, the line under it says why. Wait for
transfers and pane or tab moves to finish. This includes **Float Tab**
and a transfer's first cleanup attempt. Let host or session changes finish. Stop local port
forwards, finish edits, hide Quick Terminal and close dialogs, detached
views and other windows such as **Settings**. Keep at least one workspace
open on **This Computer** or a saved host. If you launched with arguments
or a server override, close and reopen the app yourself.

If **About Rex Ox** asks you to close another Rex Ox process, check for
standalone **Settings** or a separate desktop app using the same install,
even on another display or with another profile. Close that process
yourself. The restart button becomes available once the other process exits
and the other checks pass. You can leave other installs and `rex-tui` open.

A launch during restart waits up to 30 seconds. If the wait expires or the
installed version changes, try opening Rex Ox again from your launcher.
Older versions do not register, so close them before restarting even if the
button is available.

Rex Ox can reopen up to 32 workspaces. An older version without this
feature requires a single workspace and uses its normal launch behavior.
The desktop controls placement and focus. Local selections and scroll
positions do not carry over.

When the installer has recorded the release it replaced, About also offers
**Use previous version**. The bundled installer switches back offline.
You can also [use a saved installer](releasing.md#update-or-roll-back-a-one-line-install)
without opening Rex Ox. If Rex Ox is running the newer version, restart it
to use the earlier one. Rollback does not restore settings.

The install belongs to the app, not to the window. While another Rex Ox
window is open, you can close **About Rex Ox** during an install and reopen
it to see the progress. If **About Rex Ox** is the only window, closing it
quits Rex Ox. This can interrupt the update. An installer that already has
permission to switch can finish after Rex Ox quits.

If a download finished before an interruption, reopen **About Rex Ox**.
When it offers the saved version, you can choose **Install update**
without a network connection. Rex Ox can reuse one saved download per
install for up to seven days. It checks the age when it looks up the
download. Clearing the cache does not remove the previous installed
version.

If the install ends while About is closed, a notification in the workspace
says that the version is installed, that the update didn't start or
didn't finish, or that Rex Ox couldn't tell whether
it finished. Open **About Rex Ox** to see which version is installed.

If the installer refuses the update, About shows the reason when available.
You can check again. About also shows the update command and
offers **Copy update command**. The command runs the installer from the
project site in a terminal, which also covers a later release that the
built-in installer refuses. That command checks for the latest version.
If About cannot confirm the installed version and an installer is
running, wait for it to finish, then reopen **About Rex Ox**. If the
warning remains, run `rex-gui --version` and `rex-tui --version` from the
install's own paths before making another change. Rex Ox checks the selected clients and the
rollback record before offering another change. It never repeats a switch
because it missed the result.

With **Install and relaunch**, Rex Ox checks that it can reopen your
workspaces before switching versions. If a new blocker appears after the
switch, open **About Rex Ox** to restart later.

If the new app cannot start or exits before confirming readiness, Rex Ox
checks the in-app install record and both releases. If they match, Rex Ox
restores the two previous clients offline. It then tries once to reopen
your workspace windows. The earlier clients can be installed even if their
desktop app cannot open. If the app opens, it reports the failure and skips
that update.

If you close a window during startup or Rex Ox loses track of startup, it
stops automatic recovery. A slow start or a later crash does not switch
versions. Check for open windows before starting another copy. If neither
version opens, check **Rex Ox update** and use your saved installer if a
rollback is still available. A separate terminal update may need manual
recovery.

If you choose **Restart Rex Ox** separately and the updated client exits
before it confirms startup, **Rex Ox update** can offer **Use previous
version** and **Copy rollback command** when a previous release is
available. Only the copied command needs a network
connection. If Rex Ox cannot confirm startup, check for a running copy
before opening another one.

## Startup recovery

When startup cannot connect or open the session you named, a recovery
panel explains why. If a remote restore and its local fallback both fail,
it shows the remote error and notes that This Computer could not connect
either. It shows the server's API
range when Rex reports one below the client floor, distinguishes unknown,
changed and revoked SSH keys, and does not offer to bypass certificate
checks. **Retry** uses the same endpoint and target, including the ID of a
session Rex already confirmed creating. If `rex-gui` cannot tell which session
was created, use **Change Host** to choose where to open a session instead
of repeating the create request. If you correct a remote address with **Edit
Host**, choose the corrected host with **Switch Host**.

## Device policy disconnects

If `rex-gui` receives a close from the server's device policy, it stops
reconnecting and shows "Closed by server device policy". The sidebar also
stops checking a host if its observer receives that close. Once the listener
is available again, use **Switch Host** to choose the current host, click
its host row in the sidebar, or choose **Reconnect** in the session picker.

If the close never reaches the app, for example while your computer sleeps
or changes networks, it can keep retrying a listener that refuses connections.
When the toolbar can't show **Reconnecting**, the chip appears at the top
center below the pane header after a brief delay without resizing the terminal.

## Remote terminal output

By default, terminal output goes through the workspace server, even when a
pane runs on another machine. To try the pane host automatically for new
streams, turn on **Settings > Remote Hosts > Direct terminal connections**.
This can start pairing on the pane host and use Rex's network relays.
It does not pair a device. Your choice overrides `REX_OX_DIRECT_PANES=1`.
Existing streams keep their current route until they close. Only
terminal output takes this route. Input, pane ownership and layout still go
through the workspace server. `rex-tui` keeps its usual connection.

You need a local Rex server with the guest helper and a workspace server
using API r67–r75. For a workspace over SSH or HTTPS, the helper uses the
local Rex socket. A Unix workspace uses its own socket. Plain HTTP skips
this feature. Rex Ox asks once per new remote terminal stream. If the
helper is unavailable or the guest connection drops, Rex Ox asks for a
fresh stream through the workspace server.

To check which connection opened, start a **Local connection receipt** and
choose **Copy Receipt**. A remote terminal shows `route: pane host (guest)` or
`route: workspace server`. The first means the pane host accepted the
data stream. It does not mean the network path bypassed Rex's relays.

## Local connection receipt

Open **Rex Ox Diagnostics** from the workspace you want to check and expand
**Local connection receipt** on the **Rex Server** page. Choose **Start**
before reproducing a connection problem. Closing Diagnostics leaves the
recording on. Reopen it from the same workspace and choose **Copy Receipt**.
You can copy while the app is disconnected.

With **Active connection** selected, the receipt copies only:

- The receipt format version (`receipt v1`) and local aliases for this
  window (`W1`), server (`H1`), successive control connections (`C1`, `C2`, …)
  individual terminal streams (`S1`, `S2`, …), and local attachment
  attempts (`A1`, `A2`, …).
- Time since Start in tenths of a second, the starting connection state,
  if it still fits, and changes the app saw: connection lost, back with a
  resumed or fresh handshake, ended, or disconnected. Disconnect and Pause
  in Remote Hosts are local disconnects, not connection losses. A successful
  startup Retry can show a fresh connection.
- For each terminal stream, a transport silence deadline or a dropped link,
  resume attempts and outcomes, an elapsed resume window, a snapshot stream
  opening or being refused, a requested restart, waiting for control, the
  scheduled retry delay, or the stream ending. A stream keeps its alias if
  control reconnects and the stream survives. A reopened pane gets a new alias.
- For startup, session switches, recovery and outgoing host switches, the
  start and any accepted result. The direct attach RPC can reply, explicitly
  refuse, or go unanswered at a deadline or when the connection is lost.
  An unanswered attach has an unknown outcome. Other rows identify a target
  missing before attach, a local failure, a superseded attempt, or whether
  the workspace installed a view. Recovery also shows whether the direct
  attachment is confirmed. A resumed connection can keep its lease without
  sending a new attach. A view can be installed while the lease is still
  unconfirmed. An outgoing switch is a preflight attempt on the source
  workspace. Only the local attempt alias appears in its receipt.
- For terminal input, the connection alias and whether the client could
  not submit it, Rex explicitly refused it, its outcome is unknown because
  the deadline passed or the reply was lost, or the failure is unclassified.
  A separate row marks waiting input that the client discarded. Each kind
  of failure appears once in an episode. An acknowledged input or a new
  connection starts a new episode. A missing reply leaves delivery unknown.
- How many earlier rows were left out, if the recording exceeded 128 rows.

To investigate a different host's sidebar row, open the receipt's subject
menu and choose that host, then select **Start**. The menu lists the rows
this workspace already observes. Choosing a different subject clears any
recording. Hiding or filtering out the row, removing the host, or replacing
the subscription also clears the recording. Select the row again to start
a capture on a new subscription.

An observer receipt uses the same header, relative times and row limit.
`H1` stands for the selected observer. Its rows report whether the observer
was connected, not connected, retrying, or offline with backoff. A scheduled
delay is shown in seconds at the watcher's base interval, before any timing
spread. Rows describe the status delivered to this workspace. Updates can
be combined before delivery.

The rows are in client observation order, not server causal order. They
describe what the client observed on each link. A quiet terminal can still
answer transport pings. A snapshot stream opening means Rex accepted the
handshake. The receipt cannot confirm that a snapshot was painted.
The receipt doesn't include addresses, names, error text, API calls,
terminal output, or the contents of input. It isn't the contents of the Server page.

**Stop & Clear** erases the recording. It also clears 10 minutes after
Start, if you select a different workspace in Diagnostics, if the workspace
switches servers, or if the workspace or app closes. Nothing is saved or
sent automatically. Paste what you copied into a local text editor and
review the fields above before sharing it. You can include a short
description of what you saw. Clearing the receipt can't remove a copy
already kept by your clipboard manager. To exercise the controls in a private
fixture, see [Qualify a connection receipt](lab.md#qualify-a-connection-receipt).

## Keys

Tabs appear in the toolbar or under their session in the sidebar, and the
active tab's panes appear as cards. The app supports Wayland and X11.

| Keys | Action |
| --- | --- |
| Ctrl+Shift+T | **New Tab** |
| Ctrl+Shift+D, Ctrl+Shift+E | **Split Pane Right**, **Split Pane Down** |
| Ctrl+Shift+W | **Close Pane** |
| Ctrl+Shift+Enter | **Zoom Pane**, or restore the layout |
| Ctrl+Shift+Arrows | Focus the pane in that direction |
| Ctrl+PageUp, Ctrl+PageDown | **Show Previous Tab** or **Show Next Tab** |
| Ctrl+Shift+1 to 9 | Go to that tab |
| Ctrl+Shift+N | **New Session** |
| Ctrl+Alt+Shift+N | **New Session on Host…** |
| Ctrl+Alt+Shift+U | **Mark as Unread** on the tab in front |
| Ctrl+Shift+B | **Toggle Sidebar** |
| Ctrl+Shift+S | Switch between tabs in the toolbar and tabs in a sidebar |
| Ctrl+Shift+C, Ctrl+Shift+V | Copy the selection, paste |
| Ctrl+Shift+P | **Command Palette** |
| Ctrl+Shift+K | **Change Session…**; type a name that doesn't exist to create it |
| Ctrl+Shift+O | **Go to Anything…** (session, tab, pane or program) |
| Ctrl+Shift+Space | **Leader Key**; show the keys that can follow, then take one, such as `t` or `2` |
| Ctrl+Shift+F | **Find** in the focused pane and its scrollback; Enter for the next (newer) match, Shift+Enter for the previous (older) match |
| Ctrl+=, Ctrl+-, Ctrl+0 | Bigger, smaller, or default text, as in other terminals |

Turn on **Settings > Interface > Customize tabs > Show tab numbers** to see
the current session’s tab positions in the toolbar or sidebar. They start at
1 and follow **Go to Tab** after you reorder tabs. Filtering the sidebar
keeps the same numbers. Other sessions have no numbers until you switch to
them. Positions beyond 9 have no default shortcut.

Hold Ctrl+Shift alone in the active workspace to show the keys that currently
select its tabs.

While connected to **This Computer**, the sidebar and **Change Session…**
can show a session's folder and Git branch. They use the focused pane of
the active tab. For another session, they use the last active tab Rex
reports and its focused pane. If the current directory is unavailable,
the row shows only the session name. Outside a Git repository, it shows
the folder alone. A narrow sidebar shows the branch alone when available.
The app refreshes local Git metadata periodically while
the row is shown, so a branch change can take a moment to appear. It does
not look up paths on remote hosts.

Unless the experimental quick switcher is on, **Change Session…** lists the
sessions on each host. Typing in its **Filter or create…** field keeps the
sessions whose names contain the text, ignoring case and whitespace at
either end, in the same host and session order. Host names don't match. The first
session you can open is highlighted, so Enter opens it; a session cached
from an offline host can't be opened. Matched letters are highlighted in
each row, and Ctrl+1 to Ctrl+9 choose the listed sessions from the top.
If an unqualified query matches no session and the current host is
connected, the list shows only **New Session “name”**, which creates a
session with the typed name.

To create a named session on another configured host, type `name on Host`
or `Host: name`. Sessions whose names contain the whole text stay listed.
Enter opens the first one you can open. If the host is loading, offline,
paused or not connected, the list shows its status. If the host name
matches several hosts, the list names them. In either case, the picker
shows no create row and Enter does nothing if you can't open a match.

Once a single host matches and its sessions have loaded, **Create “name”
on Host** appears below any matches. If that host already has a session
with the name, the list shows a notice instead. If nothing matches and the
name is taken, Enter does nothing.

Escape clears the field, and Escape on an empty field closes the picker.
Chosen in the **Command Palette**, **Change Session…** shows the same list
inside the palette, without Ctrl+1 to Ctrl+9. There, Escape on an empty
field returns to the command list.

When you switch sessions on the same host, the current session stays on
screen until the new one opens. If the switch takes more than a moment,
Rex Ox shows the session name and **Cancel**. While you wait, the terminal
doesn't receive new keystrokes or pastes. Enter them again after the
switch.

Press Escape or choose **Cancel** to stay in the current session. You can
cancel while the current session is still available and the new session
hasn't opened. Cancelling stops the local switch. It can't undo a focus
change the server has already applied. Once the new session opens, you
can switch back even if a pane is still loading.

When you choose another tab in the same window, Rex Ox pauses terminal
input until Rex confirms the switch. After a quarter of a second the
notice shows the tab label or number, or the direction for **Show Next Tab**
and **Show Previous Tab**. If the switch is still last in the local queue and
the original tab is active, choose **Cancel** or press Escape. Once the
client sends the request, choose another tab to change direction.
Rex Ox discards input you tried to send during the pause.

Keys pressed together appear in separate keycaps. A wider gap separates
steps in a sequence. A dot separates alternative shortcuts, and a dash
marks a range of keys. In **Settings > Shortcuts**, type Ctrl+K in
**Filter Shortcuts…** to see what that shortcut runs in your workspace.
To check a key without modifiers, type `key:Escape` or `key:X`. Plain
words and single letters still search action names.
When a search result can't show every shortcut, it shows how many more
there are.

Most workspace shortcuts use Ctrl and Shift, so plain Ctrl keys reach the
terminal except for Ctrl+PageUp/Down and the text size keys. Keys reach Rex as
the physical keys they are, on any keyboard layout, so a program sees the
same key positions it would in the Mac app. When a program enables the kitty
keyboard protocol or `modifyOtherKeys`, shifted symbols retain their Shift
modifier in the key events sent to Rex.

On a US layout, unbound chords such as Ctrl+Shift+J, Ctrl+Alt+Shift+J, and
Ctrl+. reach the pane as CSI u, as in Ghostty, even when the program hasn't
enabled extended keys. A shell without a binding for the sequence can print
its tail at the prompt, such as `06;6u` for Ctrl+Shift+J. To keep a chord
out of the pane, bind it to a function that returns `true` in `init.lua`,
then run `rex config reload`:

```lua
rex.bind("ctrl+shift+j", function() return true end)
```

### Show or hide Quick Terminal

Press Ctrl+Shift+P and choose **Toggle Quick Terminal**. It opens the listed
`quick-terminal` session on **This Computer** by default. Use **Split Right**
in a pane header to run another program beside the first. The window stays
on one tab. **New Tab** and **Change Session…** are unavailable.

In **Settings > Interface > Quick Terminal**, choose **Host** to use a
configured remote host. Each host has its own session. Changing **Host**
applies the next time you open the window. If the selected host is offline,
paused, or disconnected when you open Quick Terminal, the window opens on
**This Computer** without a notice.

Before the window opens, Quick Terminal checks that the host answers. The
check waits up to 300 ms, or up to 2 seconds for an `ssh://` host. A host
that doesn't answer in that time also opens on **This Computer**. An SSH
connection that is still being set up keeps going after the check, so the
next open can use it. If SSH asks for a password or passphrase during the
check, the window opens on that host and asks for it there. If the host key
isn't trusted yet, the window opens on that host and offers **Review Host
Key**. If the host key changed or the host refuses the login, the window
also opens on that host and shows the problem.

Choose **Toggle Quick Terminal** again during the check to cancel it. Wait
for the window to appear before typing. The terminal you opened it from
ignores keys during the check.

If the saved host was removed, matches more than one entry, now belongs to
a different home server, or uses a relative Unix socket path, Quick Terminal
opens on **This Computer** and shows one toast asking you to choose **Host**
again. Neither fallback changes your saved choice.

Quick Terminal stays on the same host while the window is open. If that
host is paused or disconnected while you're using it, you can resume or
reconnect from the banner.

Choose **Toggle Quick Terminal** again or focus another window to hide it.
An open dialog delays hiding on focus loss. A running file transfer may
ask for confirmation. Turn off **Close when focus is lost** to leave the
window open behind other windows. **Toggle Quick Terminal** asks for focus
if the window is inactive. Once it has focus, the next toggle hides it.

Hiding closes the window, not the session. Each open takes time to reconnect
to the host. You return to the original tab and its split panes if that tab
still exists. If the session or tab changed, Rex Ox discards keys you typed
while the window opened and shows a notice. Selection, scroll position and
**Find** don't carry over. Closing the last window quits Rex Ox.

Under **Settings > Interface > Quick Terminal Window**, you can change
Quick Terminal without changing your ordinary workspaces:

- **Width** and **Height** each request 20% to 100% of the available
  display size in 5% steps. Both default to 50%. Changes apply the next
  time you open the window. You can still resize it by hand.
- **Toolbar** defaults to **Hidden**. Choose **Always show** for a drag
  area, **Command Palette** and **Hide Quick Terminal** above the panes.
  With **Show on hover**, move the pointer to the top edge. The toolbar
  slides over the panes without resizing them.
- In either visible mode, choose **Focus Toolbar Tabs** from the palette
  to reveal the toolbar and focus the first button. Tab and Shift+Tab move
  between buttons. Escape returns focus to the pane.
- **Style** selects **Auto**, **Light** or **Dark**. **Pane style** selects
  **Comfortable** or **Compact** spacing. **Transparency** sets window
  opacity from 30% to 100%. Choose **Inherit** to follow the corresponding
  workspace setting again.
- On X11, **Open on** requests the display under the pointer or the primary
  display. **Pin to** requests a starting edge on that display. **Off**
  requests the center. These choices apply the next time the window opens.
  They do not keep the window on top or prevent you from moving it.

Hide Quick Terminal before sharing your screen. Other apps can capture
this window. Rex Ox cannot reliably detect when another app starts sharing,
so **Hide during screen sharing** is unavailable. **Close when focus is
lost** does not protect a window that still has focus. On Hyprland, you
can set a [window rule](#quick-terminal-window-rules-on-wayland) to mask
Quick Terminal in captures.

Set an in-app key under **Settings > Shortcuts > App**. There's no default
key. On GNOME Wayland with global shortcut support, you can also choose
**Settings > Interface > Quick Terminal > Shortcut > Set Shortcut…**.
Approve the key in GNOME to use it from another app while Rex Ox is
running. It opens Quick Terminal, raises it if it's behind another window,
or hides it if it already has focus.

**Toggle Visibility** still targets ordinary workspaces only. The two
global shortcuts share a desktop session. When you add one, GNOME may
ask you to approve both. The other shortcut pauses during that request.
**Turn Off** disables just the shortcut you chose. Neither shortcut starts
Rex Ox after you quit.

On X11, the window defaults to the center of the display under the
pointer. On Wayland, the compositor chooses the display and position.
The desktop can resize, tile, move, cover or animate the window, or deny
focus. Rex Ox doesn't animate the window opening.

### Quick Terminal window rules on Wayland

Quick Terminal uses the Wayland app ID `io.github.zzwong.RexOx.QuickTerminal`.
Ordinary workspaces still default to `io.github.zzwong.RexOx`. If you have
rules that match only the old ID, add the new ID where you want those
rules to apply to Quick Terminal too. Your desktop may group the window
separately. X11 still uses the same `WM_CLASS` for both windows.

For example, to mask Quick Terminal in Hyprland screen shares, add this
rule to your Hyprland Lua configuration:

```lua
hl.window_rule({
    name = "mask-rex-quick-terminal",
    match = { class = "^io[.]github[.]zzwong[.]RexOx[.]QuickTerminal$" },
    no_screen_share = true,
})
```

Reload the configuration, then hide and reopen Quick Terminal. Test with
harmless text and check what the viewer sees. The window stays visible on
your desktop. The rule matches the window, not the session. It won't mask
the same session opened in an ordinary workspace or another client.

In a nested Hyprland 0.57.2 session with `xdg-desktop-portal-hyprland`
1.5.0, the rule masked Quick Terminal in a monitor share started before
it opened, a monitor share started while it was visible and a share of
the window itself. Other capture paths may still show it. Rex Ox does not
install the rule or verify that it is active.

### Show or hide a workspace from another app

On GNOME Wayland, open **Settings > Shortcuts > Global > Toggle Visibility**
from a workspace and choose **Set Shortcut…**. GNOME offers a key and asks
you to approve it. The row shows the key GNOME granted. Press it in another
app or in Settings to raise the last workspace you used. Press it with that
workspace in front to minimize it. Other workspaces and Settings stay open.
If Rex Ox started in the background, the shortcut opens the first workspace
with the usual session selection. It doesn't start the app after you quit.

Change or clear the key in GNOME Settings, or choose **Turn Off** in Rex Ox
to stop listening. The app remembers whether you enabled it, not the key.
Quitting releases the desktop shortcut session. Only one `rex-gui` process
can listen at a time. Neither recording an in-app shortcut nor **Remote
Control** can grant a desktop binding.

This path was checked with GNOME Shell and Mutter 50.6, xdg-desktop-portal
1.22.1 and xdg-desktop-portal-gnome 50.0 (GlobalShortcuts v1). It needs the
Rex Ox desktop entry and an activation token from the portal. The desktop
shortcut is unavailable on X11 and on other Wayland desktops; those paths
haven't been verified. Ordinary shortcuts still work in the focused window.

## Layout and navigation

**Settings > Interface > Toolbar layout** puts the session and its tabs in a
toolbar above or below the panes, or in a sidebar on the left or right of
the window. Below the panes, the toolbar moves the window and holds its
buttons, and what it opens opens upward. On the right, the title row's
sidebar toggle sits over the sidebar, beside the window's buttons.
Changing **Toolbar layout** puts the toolbar or sidebar and the pane area
in their new places on the first frame. Visible tabs and the walkthrough
page move with them. Terminal text follows **Smooth terminal resizing**, as
when you resize the window. With it off, a smaller pane can clip the old
grid until Rex resizes it. **Toggle Sidebar** still animates.

**Settings > Interface > Window** lets you set **Sidebar text size** to
System, 14 pt or 15 pt. Use the reset arrow to return to System. Titles,
rename fields and **Activity** rows follow the size without changing the
sidebar's width. System uses GNOME's text scaling preference when available,
with 13 logical units at 100% or when the desktop does not report a
preference. It does not use monitor DPI. Saved Small, Medium and Large
choices stay fixed at 12, 13 and 15 pt. You can also change the size from
the command palette or a binding.

With **Left** or **Right** tabs, **Preserve width when resizing sidebar**
keeps the window the same width by default. Showing or hiding the sidebar
resizes the panes. Turn it off to grow or shrink the window instead. The
panes take up any difference when the window reaches its minimum size or
the desktop limits the resize. Maximized, full-screen and tiled windows
keep their size.

**Keep sidebar width when resizing window** is separate. Leave it on to
keep the width you set by dragging the sidebar edge. Turn it off to scale
the sidebar when you resize the window. Neither switch changes the saved
sidebar width.

**Show Back and Forward buttons** adds arrows for **Navigate Back** and
**Navigate Forward** before the session in the toolbar, or beside **Activity**
in the title row. The first-run appearance step offers all four toolbar
layouts too. **Find** reserves top toolbar space only in layouts with a title
row above the panes.

**Navigate Back** follows the pane visits Rex recorded for your identity on
this server, including visits in other tabs and sessions. At the oldest
cached stop, Back asks Rex for an earlier visit. **Navigate Forward**
retraces the confirmed stops in this window, up to 32 places including the
current pane. Forward starts empty and is dimmed when there is no later
stop. Both skip closed destinations. Choosing a pane, tab or session
yourself, or reconnecting, starts a new walk. **Go to Anything…** ranks
recent places separately.

The **Settings** button, a gear, opens **Settings**, or focuses it if it is
already open. It ends the toolbar's buttons after **New Tab**, and hides and
reveals with the toolbar. With **Toolbar layout** set to **Left** or
**Right** and the sidebar shown, it ends the sidebar's bottom row instead,
after **New Session** and **Add Remote Host**. With the sidebar hidden in
those layouts, open **Settings** with Ctrl+Shift+, or from the **Command
Palette**. The Quick Terminal has no **Settings** button.

Click a session label to collapse or expand its tabs. Click a tab to show it
in this window, or use the + on a hovered label to open a new tab in that
session. A tab's title runs to the end of its row. While the pointer is over
the row, the tab's close button covers the end of the title, and the title
shows in full again when the pointer leaves. A tab shown in its own window
keeps its **Restore to This Window** button at the end of its row instead.
The bottom-left filter button and **Focus Tab Filter** open the tab filter;
Esc or clearing the field dismisses it. Drag the sidebar's inner edge to set
its width. Both side layouts use the same saved width.

In **Filter Tabs**, Up and Down select a tab, which shows its close button.
Shift+Delete closes the selected tab according to **Confirm before
closing**. Delete still edits the filter text. A tab shown in its own
window has no close button, so Shift+Delete leaves it open.

**Next Session** and **Previous Session** stay on the current host by
default. To follow the session labels in the open sidebar, turn on **Cycle
sessions across visible hosts** in **Settings > Interface > Keyboard and
trackpad**. Both commands wrap around. They skip hidden rows, paused hosts
and hosts without a live session list. Press Escape while connecting to
keep the current session. Rex Ox discards typing during the switch.

With the sidebar hidden or filled by **Activity**, both commands stay on the
current host. Numbered tab shortcuts, tab moves and commands requested by
the server always stay on the current host.

Hover over a sidebar tab to see its panes in a status popover. The popover
lists reported tasks under each program and updates as their status changes.
Each program row shows the most urgent state in its pane. Panes without
status reports still show the running program and working directory when Rex
knows them.

The toolbar's tab hover card and the sidebar's status popover show a host
label when Rex reports that a pane runs on another host. For example,
`Shell · Lab Beta` uses Lab Beta from the session server's host list. The
label follows the program name in a plain list. When the status popover
shows task reports, the label goes in the pane heading for a split tab or
next to the program name for a single pane.

If the host label is unavailable, the pane shows **Another host**. If you
preview a tab from a different Rex server in the sidebar, remote panes show
**Another host** until you switch to that server.

Swipe sideways with two fingers over a terminal pane to show or hide the
sidebar. Swipe toward its edge to hide it and away from the edge to show it.
In **Settings > Interface > Window**, **Use a gesture to toggle the sidebar**
applies to Left and Right layouts and offers Swipe (hold Alt to scroll
content), Alt-swipe (hold Alt to toggle the sidebar), and Off. Under
**Settings > Interface > Keyboard and trackpad**, **Use trackpad gestures**
is on by default; turn it off to disable both gestures. Spread over a pane
to zoom it and pinch to restore it. Programs that take over terminal
scrolling keep receiving their scroll input. On X11, the gesture requires a
touchpad that advertises its touch or gesture capability through XInput 2.

To bring back the name Rex generated for a session, open **Rename Session**
from the **Command Palette** and click **Restore Generated Name**, or select
it with the arrow keys and press Enter. This works even if you named the
session at creation. Clearing the name field or clicking away from an empty
inline field does not change the name.

Sidebar rows and toolbar chips stack one icon per pane, with the focused
pane in front. A pane with no recognized program uses its shell icon.
**Settings > Interface > Customize tabs** sets the maximum icon count and the
icon colors. Sidebar tabs show at most three icons. `rex-gui` shows the
Antigravity mark when Rex reports a process or script named `agy`,
`antigravity` or `antigravity-cli`. A wrapper can identify the program with
an OSC 7501 `app` value such as `agy` or `Google Antigravity`.

**Settings > Integrations** lists the coding agents reported by
`rex skill status`. It uses the product name and mark for known programs.
Toggle **Integrate with available agents** on that page, or run **Install
Rex for Agents** from the **Command Palette**. Recognizing Antigravity in a
pane doesn't add it to **Integrations**: it appears there only if Rex
reports an Antigravity integration.

## Go to Anything

**Go to Anything…** (Ctrl+Shift+O) lists every session on the server with
the tabs and panes in each, the session on screen first, each row saying
which tab and session it is in. A row leads with the mark of the program in
it and ends with its tab's badge. Choosing a pane in another session opens
that session on the pane's tab with the pane focused. Typing matches a row's
title, and also a program by name (`claude`, `pi`, `cargo`), a state
(`blocked`, `working`, `done`, `failed`) and the tab or session a row is in,
so `web logs` finds the logs tab of session web; a state finds the panes
whose badge shows it, then the sessions. Places visited lately and the
session on screen come first among equal matches. With nothing typed the
list opens on the last few places visited, then the programs that are
blocked, failed, working or done, then everything in the sidebar's order. A
session whose tabs haven't been read yet is one row until they arrive.

To keep a tab near the top, select its row and press Ctrl+Enter for
**Pin Tab**. With the search field empty, **Pinned** appears first. Typing
uses the usual search order. Press Ctrl+Enter again for **Unpin Tab**.

A pin follows the same tab when you rename it or move it to another session
on the same host. The client stores the host fingerprint and session and tab
IDs locally. It reads titles from the picker. If it can't identify a single
tab, you see a short reference and **Unavailable**. You can still unpin it
without connecting.

**Go to Anything…** also lists sessions and tabs the sidebar has already
seen on other hosts. Results from other hosts show the host name, so
`studio logs` finds the Logs tab on Studio. Results can show **Offline** or
**Last seen** when their host isn't currently reachable or being watched.
Searching never connects to another host. Paused or removed hosts aren't
listed. Choose a result to open that exact session or tab. If it no longer
exists, Rex stays where you are. When the experimental quick switcher is on,
**Change Session…** and **View Activity** use the same list. The command
palette's main search is unchanged.

## Tabs, panes and rendering

### Renaming, closing and undo close

Double-click a tab in the current session to rename it; an empty tab name
brings back the automatic one. A tab's × closes the tab and the programs in
it. **Undo Close** brings it back. **Confirm before closing** controls when
the × asks first. The × comes out when the pointer reaches the tab. A click
on it in the first 150 ms after it starts to appear selects the tab instead,
and a second click within the double-click interval does the same, so a
double-click aimed at the end of a title starts the rename. Enter on a
focused × and a screen reader's click act at once.
A right-click on a session's row in the sidebar, or in the session picker,
opens its menu: **New Tab in Session**, **Rename Session** and **Close
Session**, for any session of the host, shown or not. **Undo Close** reopens
the last pane, tab or session closed from this window, with its terminal
contents. Use Ctrl+Alt+Shift+T, or Super+Shift+T (the Mac chord) if your
desktop passes it through. Repeat to reopen an earlier close.

**Close Other Tabs** and **Close Other Panes** ask first unless you set
**Confirm before closing** to **Never**. One **Undo Close** reopens the
whole group in its original order and shows "Reopened 4 tabs" or, when
some holds expired, "Reopened 2 of 4 tabs". If every hold expired, **Undo
Close** says "Nothing to reopen". If the server stops answering partway, the
notice says how many returned and that the server did not answer about the
rest, and the app sends no more undo requests for that group. Focus then
returns to the tab or pane you were in when you chose **Undo Close**: the
one you kept, unless you moved to another since. Any other close or **Undo
Close** forgets the group, so the next **Undo Close** reopens one close as
usual.

In the main window with no separate tab or pane windows, keys typed during
a group **Undo Close** wait. They go to the pane you were in when you chose
**Undo Close**, once Rex confirms the return. If every hold expired and
that pane stayed focused, the keys go there too. If the pane is no longer
available or Rex cannot confirm a safe return, the keys are discarded.
When Rex reports the return view’s revision, new keys still go to the
original pane until the window shows that view or a newer one. If you
navigate while the group is still reopening, the app discards new keys
unless it can queue them behind an explicit pane choice.

**Undo Close** cannot help in four cases. The hold expires after about a
minute, or up to ten minutes with **Longer undo** on API r33 and newer. The
undo history belongs to this client's connection and is lost if the client
disconnects or restarts, or the server ends. A program that exits by itself
adds no undo entry. An empty session's held panes are not restored.

**Close Session** always asks before it closes a session with no tabs,
even with **Never**. Such a session can still have panes
that run outside any tab, and the window can't show them. The question is
the one **Always** shows, with **Keep Running** and **Close**, and it
opens at once. Enter, Space and clicks do nothing for the first 0.3 seconds,
so a second quick press can't answer a question you haven't read. Escape
always cancels. If the session changes after the window last showed it with
no tabs, nothing closes and a message says the session changed.

In **Settings > Interface > Closing tabs**, set **Confirm before closing**
separately from **Time limit**. The **Change Confirm Before Closing** action
also changes confirmation. **Remote Control** cannot change it.

- **Never** (the Linux default) skips optional prompts. **Close Session**
  on a session with no tabs and **Restart Server** still ask.
- **Automatic** skips the prompt only for a pane or tab with one tiled
  shell. Rex must report a recognized login shell as the foreground
  process and no program status records. The app checks again before
  closing. If the result changes, the close stops. Session closes,
  floating panes, **Close Other Tabs**, **Close Other Panes** and uncertain
  results still ask.
- **Always** shows the target and asks before closing its programs.
  Choose **Keep Running** to cancel. If the session changes while the
  question is open, choose **Close** again and review the new state.

Process information can change between the last check and the close. Rex
reports the foreground process, but it does not provide a complete list of
background jobs. **Automatic** can miss those jobs and shell built-ins.
Use **Always** if you want to review those closes too.

**Standard undo** keeps closed work for about a minute. **Longer undo**
requests up to ten minutes on API r33 and newer, even when you confirmed
an ordinary close. A session with no tabs keeps the standard limit.
The longer hold keeps server resources alive until it expires. **Rex API**
in **Rex Ox Diagnostics** refuses undoable closes. Use **Close Pane**,
**Close Tab** or **Close Session** in the workspace instead.

In **Settings > Interface > Closing tabs**, use **Closing last tab** to
choose what happens when you close the last tab, close its only pane, or its
program exits:

- **Close session** (default) normally closes the session too. The app keeps
  the session if it is the host's only one or the checks find other work,
  such as a detached pane or audio block. Another client can still add
  work after the last check. When you type `exit` in the last shell,
  cleanup can wait for an earlier **Undo Close** hold to expire. After a
  program exits, the app also keeps the empty session if another client is
  attached to it, because that client may still be able to undo a close
  there. A second window showing the session counts as another client, even
  when it is idle. The session stays open after that client leaves; use
  **Close Session** to close it.
- **Keep session** closes only the selected tab or pane. Work outside that
  target stays live. If no tabs remain, the session shows **New Tab** and
  **Close Session**. The same empty stage appears when the last program
  exits. Switching to **Keep session** also cancels pending automatic
  session closes that the app has not submitted.

**Undo Close** restores what you closed, including its running programs.
A program exiting on its own does not add an undo entry.

The `client.setting.interface.tab_closing.last_tab` action takes
`close_session` or `keep_session` as its `value`. Omit `value` to switch to
the other choice.

### Move Tab to New Window

On API r22 and newer, **Move Tab to New Window** moves the selected tab,
including its running programs, into its own session and focuses a new
window on it. The session takes the tab's title, with a numbered suffix if
needed. Use the palette for the tab in front, or right-click another tab of
the shown session. The action is disabled for a session's only tab. Moving
doesn't add to **Undo Close**: the new window starts with no close history
and the original keeps its history. If a move isn't confirmed, check the
session list. Rex has no conditional destroy, so the client leaves the
destination alone rather than risk closing a program another client has put
there.

### Move Tab to Previous Session and Move Tab to Next Session

On API r22 and newer, **Move Tab to Previous Session** and **Move Tab to
Next Session** move the tab in front, including its running programs, to
the session above or below the shown one in the sidebar. The last session
wraps to the first on the same host.
Sessions that are closing are skipped. Once Rex confirms the move, the
window shows the tab in its new session, so holding a bound key keeps
moving it. A key that repeats while a move is in flight is ignored. A held
key moves only the tab it started with. It stops if the move is refused or
not confirmed, or if the window can't follow the tab. It also stops if
another tab is in front when the window arrives or when the key next
repeats. Press the key again to move a tab after that. A
**Remote Control** request is refused instead when the window is changing
sessions, is waiting for an updated session view, or can't send the move,
so the caller can try again.

Both actions move the tab the same way as dropping it on that session's
label in the sidebar, then show it there. They are disabled when there is
no other session. Moving a session's only tab leaves the session empty, and
**Closing last tab** decides what happens to it:

- **Close session** closes the empty session once Rex confirms the move.
  The app keeps the session if it finds a tab or a detached pane there, or
  if another client is attached to it, as after a program exits. The app
  also keeps the session if a check fails or the connection changes during
  the checks. Another client can still add work after the last check, and
  that work closes with the session. Closing can wait for this window's own
  earlier **Undo Close** hold to expire. If the connection drops during that
  wait and soon resumes, the session can still close after the hold, once
  the checks pass again. **Undo Close** can't bring back a session closed
  this way, but the moved tab's programs keep running.
- **Keep session** leaves the empty session open.

You can also drag a session's only tab to another session in the sidebar.
The window shows the moved tab once Rex confirms the move.

The actions have no default keys: assign them in
**Settings > Shortcuts**, or bind `client.tab.move_to_previous_session` and
`client.tab.move_to_next_session` in Rex. If a move isn't confirmed, check
both sessions; the client doesn't retry.

### Move Tab to Session…

On API r22 and newer, **Move Tab to Session…** moves a tab, including its
running programs, to the end of another session on the same host. Use it
from a tab's menu to move that tab, or from the **Command Palette** or a
shortcut to move the tab in front.

The picker lists the other sessions in sidebar order and skips those that
are closing. Type to filter the list, then choose a session. If the tab is
in front when you choose, the window follows it. Otherwise, the window
stays where it is. A session's only tab can move too, and **Closing last
tab** applies to the session it leaves, as for **Move Tab to Next Session**.
Escape goes back to your search if you opened the picker from the **Command
Palette**. Otherwise, it closes the picker and returns you to the terminal.

While Rex confirms a move of the front tab, typing shows the notice
“Input wasn’t sent while switching sessions.” Wait for the tab to open
before typing again.

If the move is unavailable, the menu and palette show why. If a move isn't
confirmed, check both sessions; the client doesn't retry.

There is no default key. Assign one in **Settings > Shortcuts**, or bind
`client.tab.move_to_session` in Rex.

### Show Tab in Its Own Window

Choose **Show Tab in Its Own Window** in a tab's menu or in the palette.
You can also drag a tab chip or a sidebar row from the session the window
is showing and release it outside the window. The tab stays in the same
session and order, and Rex's tab selection and pane focus stay unchanged.
The new window presents the tab's panes and reports their PTY sizes as
usual. Showing a previously unvisited pane can take size ownership, so
other clients may see an ownership or grid change. Unlike **Move Tab to New
Window**, this action doesn't create a session or move any panes.

The tab stays dimmed in the toolbar or sidebar. Select it to see a blank
stage with **Close Tab**, or select another tab to work in both windows.
Use **Restore to This Window** on the tab, in its menu, in the palette or
in the title strip. Closing the tab window from its title bar also returns
the tab without closing its programs. **Close Tab** closes the tab itself;
**Undo Close** returns it to the main window.

Returning inside before releasing or pressing Escape cancels the drag.
A drag that stays inside can still reorder tabs or drop one onto a session
label. While the pointer is outside, the tab rests in its slot; there is no
desktop drag preview. On X11 the app requests placement near the drop,
fitted to the monitor's work area when available, with the desktop-wide
work area (or monitor bounds) as a fallback. The window manager may place
it elsewhere. On Wayland the compositor places the window. The gesture is
qualified on X11 and native GNOME Wayland.

You can show one tab in its own window per workspace, including the only
tab in a session. Showing it again requests activation of the existing
window; the desktop may deny the request. Restore it before showing
another tab or using **Float Tab**. The
window pauses while Rex reconnects and closes if you switch sessions or
hosts, Rex starts a new client connection, the tab leaves the session, or
the main window closes. It doesn't reopen when you relaunch the app.

### Empty sessions and appearance

An empty session shows "Nothing open in" and its name, with **New Tab** and
**Close Session** below. **New Tab** shows its shortcut if it has one. The
Rex Ox robot above the name takes the window's color and hides when the
window is too short for it. With **High Contrast** on, the robot is a flat
shape with no shadows.

The palette also switches between light and dark, or back to following the
desktop.

### Pointer, selection and Find

Dragging in a pane sets the primary selection. It also writes to the
clipboard when **Copy on selection** is on. Right-click
opens a pane's menu, even over a program that uses the mouse, such as Claude
Code, and Shift+right-click sends the click to that program instead. Turn
off **Right-click opens the menu in programs that use the mouse** in
**Settings > Terminal** to give plain right-click back to such programs. Drag
the gap between panes to resize them.

Press Ctrl+Shift+F to open **Find…** in the focused pane. The bar adapts
to narrow splits so you can see the query and the match count. If you
resize the terminal, the same match stays selected when it survives the
resize. Press Enter for the next match or Shift+Enter for the previous
one. Escape closes the bar. **Find…** remembers your last query.

**Jump to Previous Prompt** and **Jump to Next Prompt** step between
shell prompts. They need a shell that marks prompts with OSC 133. Without
marks, the app shows "No prompt marks; the shell needs OSC 133".

When bracketed paste is off, a line break can run a command. Before pasting
line breaks or control characters other than tabs, Rex Ox asks you to choose
**Paste** or **Cancel**. This applies to Ctrl+Shift+V, **Paste** in the pane
menu, **Paste into Pane** in the palette and middle-click to paste the
primary selection. If the program tracks the mouse, use Shift+middle-click.

**Paste** sends the text to the original pane using its current bracketed
paste mode. If the client can't verify that mode, it cancels the paste.
**Cancel** sends nothing. Bracketed pastes and plain single lines go through
without a prompt. To skip the prompt, turn off
**Confirm multi-line paste** under **Settings > Terminal > Selection**.

If bracketed paste turns off during a clipboard read, Rex Ox checks the
text before sending it. A key queued behind a paste stays with that pane.
If you cancel the warning, Rex Ox also discards the queued key.

When text would need several writes, Rex Ox can send up to 2 MiB in one
[terminal text drop](rex-api-compatibility.md#large-terminal-pastes).
This needs a terminal that offers text drops on Rex API r69–r75. Larger
pastes, bracketed multiline text and text with controls other than tabs
or line breaks still use ordered writes. If Rex doesn't confirm the paste,
check the pane before pasting again.

### Moving and resizing panes

Use **Move Pane to Tab…** or **Move Pane to New Tab** to move a pane
between tabs.

In the main workspace, hover over the icon or title of a tiled pane that
can be moved. The icon changes to four arrows, and one pill appears around
the icon and title. Drag the pill. Drop near an edge of another tile to make
an equal split there without rebalancing the others, or drop in the center
of a tile in the same tab to swap the two panes without changing split
ratios or focus. The blue preview shows a half tile for a split and the
whole tile for a swap.

Clicking the pill without dragging focuses the pane, and double-clicking it
renames the pane. In a narrow pane the title shortens to leave room for the
header buttons, and the pill holds only the icon when no title fits. With
**Toolbar layout** set to **Left** or **Right**, dragging the empty part of a
header moves the window.

Rest the pointer on a pane's icon or title to read the full title. This
works for tiled, zoomed and floating panes, even if the pane can't be moved
or its tab is in its own window. The card wraps long titles. It shows the
folder, and the host label for a pane on another host, unless the title
already ends with them. Text that doesn't fit in the card ends with an
ellipsis, and a very short window leaves out the folder, then the host
label. Scrolling, clicking or pressing a key closes the card until you move
the pointer again. It also closes when something covers the title or the
window loses focus.

Within the same session, you can also drag a pane to another tab:

- Hold over another tab in the tab strip, or its row in the sidebar, for
  600 ms to switch to it, then split beside a tile there. Hover switching
  isn't available while a tab or pane is shown in its own window.
- Drop directly onto another tab in the tab strip, or onto its row in the
  sidebar, to place the pane beside that tab's layout. A tab's close
  button and empty space in the sidebar are not drop targets.
- Release over the session label or the empty space after the tabs in the
  tab strip to move the pane into a new tab.

`rex-gui` gates each route on the methods the server advertises in
`help.all`, and checks `block_creator.list` for the shell creator flavor
only for placeholder routes. Same-tab drop previews check only the move or
swap method, though releasing any drop still sends a `session.view`
preflight read. Cross-tab drops onto a single-tile tab or a tile in a
switched tab check view, move, and block focus (plus window focus for hover
switching). Wrapping a multi-pane tab or opening a new tab also checks the
shell creator flavor in `block_creator.list`, close, and new-split or
new-window. You can't drag from a zoomed tab, drop onto a tile in a zoomed
tab, or hover-switch into a zoomed tab; a direct drop onto a tab in the tab
strip doesn't check whether the destination tab is zoomed. Press Esc to
cancel; switching sessions or losing window focus also cancels the drag. An
invalid release leaves the layout unchanged. If Rex refuses or doesn't
confirm a drop, `rex-gui` reports it and refreshes the view without
retrying; check the refreshed layout before trying a cross-tab drop again,
because a multi-step route can leave a partial change.

When you drop a pane into a new tab, `rex-gui` pauses input in the main window
once Rex has made the tab, until the window shows the pane there. It discards
keys typed during the pause, as it does when you switch tabs. If Rex refuses
the drop, typing resumes in the tab you started from. If Rex doesn't answer,
this pause ends after a new read of the session, or after 30 seconds at the
latest. Typing can still wait after that, for example while the window
refreshes the session. If Rex stops answering partway through a drop, check
which pane has focus before you type: a key can reach a pane the window
doesn't show. The pause doesn't apply to tab and pane windows. While one is
open, typing in the main window is paused for the whole of a drop into
another tab, and the 30-second limit doesn't apply.

A pane that changes size can reflow before the server applies the new size:
while a gap or the sidebar edge is dragged, a pane is split or zoomed, the
window is resized or the text size changes. The reflow is the one the
server's resize will make, done on a local copy of the pane, so the text
doesn't jump when the server's answer arrives. The pane draws its own text,
clipped, as before in the alternate screen, in a program that reports the
mouse, with history scrolled back, with **Find** or copy mode open, with a
selection, while an image is placed in the pane, and once half a second
passes without the host applying the size. Active input method composition
also blocks the focused pane's preview. Up to three previews rebuild per
frame, with the focused pane first. A click, a program's mouse report or the
wheel over a reflowed pane ends the reflow first. Turn it off under
**Settings > Terminal > Resizing** (**Smooth terminal resizing**).

### Scrolling terminal history

When you scroll back, click **Scroll to Bottom** (the down arrow in the
pane’s lower right corner) to return to the newest output. The button
works in separate tab and pane windows too. It leaves keyboard focus where
it is and sends no input to the program. It stays hidden in copy mode and
on the alternate screen.

Each pane keeps its place when you switch tabs. After a reconnect, the app
checks that the old history still matches the start of the new snapshot.
If the width changed, the history no longer matches or there's too much
history to check, the pane shows live output instead.

Flick with two fingers to keep scrolling after you lift them. A faster
flick travels farther. Flick again in the same direction to build speed,
or scroll back, click or press a key to stop. This works in terminal
history, the sidebar, the tab strip, Settings and pickers.

Both switches in **Settings > Terminal > Scrolling** are on by default.
Turn off **Touchpad momentum** if your desktop already adds it. Turn off
**Smooth scrolling** to move terminal history by whole lines in the main
window. This also stops momentum in terminal history, without changing
lists. Separate tab and pane windows coast by whole rows.

Wayland reports finger lift directly. On X11 the app waits for a short
pause on a recognized touchpad. If the desktop does not identify finger
scrolls, the app does not add momentum.

**Reduced Motion** or **Animation style** set to **Off** prevents the
coast. Mouse wheels, alternate screens and programs that handle scrolling
themselves never start one. The coast moves only the local view and sends
no input to the program.

### Dragging a path from the file browser

In Rex's file browser, drag a file or folder onto a shell in the same tab.
On the same host, the shell receives the original path, quoted if needed,
with a space after it. Nothing is copied. If the shell is running another
program, such as an editor, that program receives the text. The file
browser keeps the focus. Rex never sends Enter. From the keyboard, use
**Insert Path…**.

A label beside the pointer names what you are dragging. A thin blue outline
marks a pane that can take the drop. Release over the body of the pane,
not its header.
Press Escape or right-click to cancel.

If you let go before Rex says what is on the row, **Checking…** stays at the
release point for up to half a second. Typing, clicking, scrolling or
switching tabs in that time cancels the drop. If Rex doesn't answer in
time, nothing is typed and a notice says so.

The path is typed only if the row and the folder on screen match Rex's
answer. If either changes during the drag, the drag ends. If the list or
the folder changes at the very moment Rex answers, another item's path can
be typed. Check the path before you press Enter.

This needs Rex API r55 or later on the workspace server, or r69 or later
for panes on another host. A symbolic link types its own path, not its
target's. A link that leads nowhere can't be typed, and neither can a name
that contains a control character, such as a line break. A click,
double-click, scroll or Shift+drag in the file browser works as before.

#### Copying to another host

On Rex API r69 or later, drop a file or folder onto a shell or file
browser on another host in the same tab. Rex Ox copies it through this
computer. It leaves the original alone and numbers a copy if the name is
already taken.

- A shell receives all the new paths together after the copy finishes. At
  a prompt, Rex copies into the shell's working folder. While a program is
  running, Rex can use terminal storage instead.
- A file browser takes one item at a time. The copy goes into the open
  folder, even if you release over a subfolder. Nothing is typed.

For a longer copy, the transfer card shows progress. Choose **Cancel**
before Rex starts finishing the copy. If Rex doesn't confirm the result,
check the destination before you try again. Rex Ox won't repeat the drop.

Rex Ox needs the full name and folder on screen. Links and ambiguous or
shortened names can't be copied. It checks the contents in a private
temporary folder before sending them. One copy can include up to 16 items,
100 MiB of file contents, 4,096 files and folders including subfolders,
and 128 MiB of archive data. A folder that contains a symbolic link can't
be copied. The copy doesn't preserve permissions or timestamps. A file
can change between the press and the read. If another client navigates
the receiving browser as Rex takes the drop, check where the copy landed.

#### Dragging into another app

On Wayland or local X11, you can also [drag into another
app](file-drag-export.md). Wait for the name, then drag past the window
edge. On **This Computer**, Rex Ox offers one verified local file without
copying it first. For a remote file or folder, choose **Download** to
prepare a private temporary copy. Drag the same row out again within two
minutes. To keep a permanent download, use **Download from Pane…** in a
terminal pane on that host.

### Blocks without a view

Blocks without a view in this client show their title or kind, a neutral
icon, and a muted placeholder instead of a terminal error. Their panes still
focus, move, resize, zoom and close; terminal input and actions do nothing
there. With Rex API r47 or newer, a block is a terminal when the server
lists `terminal` among the interfaces it offers; see
[Block interfaces from r47](rex-api-compatibility.md#block-interfaces-from-r47).

### Images in a pane

Images that a program draws with the kitty graphics protocol show in its
pane: image viewers, plotting tools, and
[terminal-browser](https://github.com/zenbu-labs/terminal-browser)'s pages.
They take raw RGB and RGBA, PNG, and zlib-compressed data, sent whole or in
chunks, and keep the cells the program put them on at any text size, through
scrollback, resizing, the alternate screen and deletion. Both direct
placements and Unicode placeholders (as used by
`kitten icat --unicode-placeholder`) are drawn. Placeholder cells can move
with the text or show only part of an image. Each screen keeps up to 320 MB
of images, as in Ghostty and kitty. Images sent as a file path or shared
memory are not drawn: those names refer to the server's machine.

A pane opened after its images were drawn shows them when the server's
snapshot carries them. From a snapshot it keeps at most 10 MB of images, the
newest. The C decoder has a storage-limit option, but `ghostty-vt` 0.9's Rust
decoder does not expose it. By the time it returns a terminal, it has
already chosen which images to keep.

### Customize panes

**Settings > Interface > Customize panes** can highlight the focused pane's
edge, off by default. When enabled, the highlight defaults to the accent
color, 100% opacity and Fade. The section also adds a glow around the
focused pane or shadows under the panes. Its **Padding** section sets the
space between a pane's edges and its text, 10 pixels beside it and 6 above
and below by default, from 0 to 48.

Under **Inactive Panes**, set **Content opacity** and **Surface opacity**
separately, from 0% to 100% in steps of 5. Both default to 70%. Turn on
**Fade panes for inactive windows** to apply those opacities to all panes
when their window is inactive. Settings saved by 1.3.0 keep their
appearance. For example, a 30% fade in **Content** mode becomes 70% content
opacity and 100% surface opacity.

When the window is translucent, the fade shared by the content and surface
can also change how much of the desktop shows through inactive panes.

### Splits and focus

Its **Splits & Focus** section has two switches. **Focus follows mouse**
focuses the pane the pointer comes to rest in, without a click. It leaves
focus alone while a button is held, while the palette, a menu or a text field
is up, and while the window is in the background, and a pane that opens under
a pointer at rest waits for the pointer to move. Focus belongs to the
session, so another client showing it sees the focus move. **Focus follows
mouse** is off by default. **Autobalance splits** is on by default and evens
out a tab's panes when one opens or closes, as **Balance Splits** does, and
keeps any divider that was dragged until **Balance Splits** or a drag puts it
back at its even share.

### Directional focus

**Focus Pane Left**, **Focus Pane Right**, **Focus Pane Up** and
**Focus Pane Down** (Ctrl+Shift and an arrow key) move to the nearest pane
in that direction. Tiled and floating panes count as one set, so a move can
go from a tiled pane into a floating card and back. Of two panes at the same
distance, the one you focused most recently wins. With nothing ahead, the
move wraps to the far side. In a single row, **Focus Pane Down** moves to a
pane beside the current one. Moving from a zoomed tile or fullscreen
floating card to a hidden tile ends the zoom.

In the ordinary main window Rex picks the target. In a window opened with
**Show Tab in Its Own Window** or **Show Pane in Its Own Window**, in the
Quick Terminal, and in the main window while such a window is open, Rex Ox
picks it with the same rule. It compares layout fractions, so gaps and
minimum drawn sizes do not affect the target. It skips minimized cards and
panes in other windows. If a move in a tab or pane window is cancelled
because its destination is no longer available there, select a pane when
you see “Select a pane to resume typing.”

**Focus Next Pane** and **Focus Previous Pane** step through the tiled
panes in layout order, then the floating cards from back to front, and wrap
at the ends. They include panes hidden by zoom. They work in the main window
and the Quick Terminal, but not in a separate tab or pane window.

Known limits:

- Rex remembers focus for the whole session. Rex Ox breaks local ties with
  the confirmed visits it sees in that window. It can miss visits between
  updates from Rex.
- Stable Rex Server 1.0.1 breaks ties by pane order and wraps a column to
  the nearest pane behind. Where Rex Ox picks the target, it follows newer
  servers.

### Motion

The active pane highlight fades between panes or switches at once, as set in
**Customize panes**. New panes grow out of the split and closed ones fold
away. The toolbar-to-sidebar transition and the sidebar's selection highlight
slide in Natural and snap in Snappy or Off. The selection in a menu or a
list is on its row at once. The toolbar tab's hover fill fades only in
Natural; an ordinary hover does not select the tab. `REX_GUI_MOTION` sets
the motion to `natural`, `snappy` (the default), or `off`.

The desktop's **Reduced Motion** preference takes priority over both
`REX_GUI_MOTION` and **Animation style**. Rex Ox uses the desktop portal
when it supplies the preference, or GNOME's **Reduced Motion** switch
otherwise. GNOME's `org.gnome.desktop.interface enable-animations` key
also turns motion off when it is false. Changes apply without a restart.
With motion off, notices and copy confirmations appear and disappear in
place. Copying text skips the sweep across the selection.
See [Accessibility](#reduce-motion-and-change-contrast) for
**High Contrast**.

### Copy, clipboard and OSC 52

**Copy on selection** sends selected text to the clipboard when you release
the pointer. **Play animation on copy** shows a confirmation on release
and adds a sweep across the selection when motion is on. Explicit copies
always show a confirmation. Turning off **Rounded corners** squares terminal
selections off, and turning off **Show recently used paths** keeps recent
places out of **Insert Path…** and **Go to Directory…**. **Blink speed**'s
Custom choice adds a **Blink interval** in milliseconds.

A program's OSC 52 copy reaches the clipboard only from the focused pane in
the front tab of the active window, with no palette or dialog open. Programs
cannot read your clipboard through OSC 52. Use **Paste into Pane** to send
clipboard text to a pane. See the [OSC 52 lab study](lab-osc52.md).

## Program status, Activity and notifications

### Program status marks

Programs that report their status with OSC 7501 show one mark on their
tab. A blue pause symbol means the program is waiting for input. The title
alternates with the program's message. With motion off and **Animate blocked
tabs** on, the message stays in place. Turn **Animate blocked tabs** off to
keep the title and pause symbol without the message.

A red exclamation mark means a program failed. A blue dot marks a finished
or unread tab. Work with a percentage shows a green pie in place of the
icon. Other work shows three pulsing dots at the right. Done and failed
marks stay until you look at the tab, even across restarts. The server
keeps these records, including failures while `rex-gui` was closed. The
tab the window opens on counts as seen.

A session that isn't in front keeps its tabs' marks in the sidebar. Its
session row has no mark. The session button and the row in the picker show
a pause symbol if a program is blocked, otherwise a dot for finished or
unread tabs, or an exclamation mark if only failures remain. The
**Activity** button summarizes all sessions. Work or progress alone leaves it
plain. Rex has no record of what has been seen, so `rex-gui` keeps its own,
per server and session, in `~/.local/state/rex-gui/attention.json`. The first
time `rex-gui` attaches to a server, whatever the server already holds counts
as seen; only what is reported after that is marked.

### Unread and muted tabs

**Mark as Unread** and **Mute Tab** are in the palette and in a tab's
right-click menu. In the sidebar, another session's tab menu also offers
**Go to Tab** and **Close Tab**; mute, unread and close act without switching
sessions. **Mark as Unread** uses the same blue dot as a finish. Marking the
tab in front keeps it unread until you leave it and come back. Mute adds a
crossed-out speaker without hiding the tab's mark. Its programs raise no
notifications or sounds, take no part in its session's status, and have no
rows in **Activity**. A terminal bell does not mark a tab. **Go to
Anything…** still finds muted tabs. Rex keeps neither flag, so both are this
client's, kept with what has been seen and lasting across restarts.

### Activity

The eye button opens **Activity** for the current host. Each row shows
the tab, the program and how long ago it reported its status. A blocked
program shows what it needs. A working program can show its message.
Use **Show Activity by Session** or **Show Activity by Priority** in the
**Command Palette** to group the rows.

With the toolbar above or below the panes, **Activity** opens in a popover
with a filter. In a left or right sidebar, **Activity** opens below the
sessions and tabs. You can scroll the two lists separately. Use **Expand
Activity** to give it the whole sidebar, **Show Sessions** to see both
lists again, or **Hide Activity** to see only sessions and tabs.

Use **Show Activity** to open the list. Press Up or Down to select a
program and Enter to focus its pane. In the popover, Tab, Shift+Tab and
the shortcuts for **Show Next Tab** and **Show Previous Tab** move the
highlight without switching tabs. You can keep typing in the filter.
Screen readers can follow the selection in both the popover and the sidebar.

Clicking a program also focuses its pane. The sidebar list stays open.
While it has focus, Ctrl+Enter toggles its height and Escape hides it
and returns focus to the terminal. Use **Focus Tab Filter** to search
the tree above the list.

### Notifications

The sidebar tab's status popover can show the exact percentage.
**Customize panes** can also draw a bar along the top of its pane. When a program in another tab
finishes or needs you, a note rises at the bottom of the window, and
clicking it goes there; with the window in the background it becomes a
desktop notification.

Under **Settings > Notifications**, turn on **Show system notifications** and
choose which Tailscale alerts you want: sign-in, device approval, or failures.
An error while Tailscale is still starting is a notice, not a failure. The app
sends these alerts for This Computer, even if it is focused or you are working
on a remote host. An alert tells you to open **Settings > Server**. It has no
sign-in link or error details. The app does not alert for a state that was
already in effect when it connected.

### Badge Dock icon

**Badge Dock icon** in **Settings > Notifications** counts tabs with unseen
program activity, once per tab across workspace windows in the same process.
By default it counts Blocked, Error and Done; you can opt into Working or
turn off individual statuses. Muted tabs don't count, and marking a tab
unread doesn't add to the badge. The badge is independent of tab indicators,
notifications and sound. Only hosts currently attached or already being
watched count. Separately launched `rex-gui` processes don't combine counts.
They share a launcher icon, so one instance can overwrite the other's count.
Quitting one can clear the icon until another instance with unseen activity
publishes again, within about 30 seconds if the session bus is available.

The badge needs an installed launcher entry and a dock that supports Unity
LauncherEntry on the session bus, such as a supporting Plasma setup or GNOME
with a supporting Dash to Dock extension. Stock GNOME doesn't show it. A
supporting dock that starts after `rex-gui` shows an existing count at once;
other listeners can take up to 30 seconds. Do Not Disturb hides the badge on
Plasma and Dash to Dock, and when the Rex count is zero, Dash to Dock shows
Rex's unread desktop notifications on the icon instead. Seen times survive
restarts, but if the server has only the latest report time after `rex-gui`
was closed, a progress update to a previously seen Blocked or Working
program can look like a new unseen episode.

## Copy mode, actions and script questions

### Copy mode

Copy mode moves a cursor of its own through a pane's scrollback: the leader
key then `[`, or **Enter Copy Mode** in the palette. It takes vi's keys, each
after a count such as `5k` where a count makes sense:

| Keys | Action |
| --- | --- |
| `h j k l`, Arrows | Move a character or a row |
| `w b e`, `W B E` | Next word, previous word, end of word; capitals for words of anything but spaces |
| `0 ^ $`, Home, End | Start of the line, its first nonblank character, its end |
| `{ }` | Previous and next paragraph |
| `%` | Jump to the matching bracket in `()`, `[]` or `{}` |
| `H M L` | Top, middle and bottom of the view |
| Ctrl+U, Ctrl+D | Half a page up or down |
| Ctrl+B, Ctrl+F, PageUp, PageDown | A full page up or down |
| Ctrl+Y, Ctrl+E | Scroll the view a row |
| `g G` | Top and bottom of the scrollback |
| `/ ?`, Enter, `n N` | Open **Find** from the copy cursor, down or up, wrapping at the ends; accept the match; repeat, or repeat the other way |
| `f F t T`, then `; ,` | To a character in the line, or right before it; repeat, or repeat the other way |
| `v`, `V`, Ctrl+V | Select characters, lines, or a block |
| `o` | Go to the other end of the selection |
| `y` or Enter, `D` | Copy the selection, or the rest of the line, and leave |
| Escape, `q`, Ctrl+C | Leave and restore the entry view; Escape in **Find** only closes the bar |

`%` uses the bracket under the cursor or the next one to the right on the
same line, including wrapped rows. It follows nested pairs across lines and
extends an active selection to the match. If it doesn't find a pair within
65,536 terminal cells, the cursor stays put. To bind this motion in
`init.lua`, use `pane.copy_mode.move` with `to = "matching_bracket"`.

Keys copy mode doesn't use do what they do outside it. Typing into the pane
returns to the live screen. While **Paste** is reading the clipboard, the
pane is still in copy mode, so a key copy mode uses (such as `h` or Enter)
moves the cursor or copies the selection and never reaches the terminal.
After **Paste**, wait for the COPY or VISUAL badge in the pane's corner to
disappear before typing. If **Paste** can't read any text, copy mode stays
on. Press Escape to leave it.

A line that wrapped is one line to `0`, `$`, `D` and `f`. Each of these is
also an action under the Mac app's name, such as `pane.copy_mode.search`,
for `init.lua` to bind.

### Actions and key modes

Every palette row the Mac app also has binds under the Mac's name, and
`rex do` runs it when [Remote Control](#remote-control) is allowed for that
host. These take an argument:

| Action | Argument | Without it |
| --- | --- | --- |
| `client.tab.goto` | `index`, the tab's place from 1 or `-1` for the last tab | needs it; Ctrl+Shift+1 to 9 pass 1 to 9 |
| `client.tab.move` | `direction`, `backward` or `forward` | needs it |
| `client.host.switch` | `host`, a host's name or address | lists the hosts to choose from |
| `session.new.on_host` | `host` | lists the hosts |
| `client.host.connect`, `client.host.disconnect` | `host` | lists the remote hosts that are paused, or not |
| `client.host.remove` | `host` | lists the remote hosts |
| `pane.split`, `pane.focus`, `pane.move` | `direction` | needs it |
| `session.select` | `session_id`, optional `window_id` | needs `session_id` |
| `client.mode.enter` | `name` | needs it |
| `client.scroll.lines` | `count`, a whole number of rows; negative scrolls back | needs it |
| `client.scroll.pages` | `count`, pages such as `0.5` for half a page, up to 1000 either way; negative scrolls back | needs it |

**Scroll by Lines** and **Scroll by Pages** act on the focused pane, repeat
while the key is held and have no palette row. A page is one row less than
the pane's height, as for **Scroll Page Up**, and a fraction of a page
rounds to the nearest row and moves at least one:

```lua
rex.bind("ctrl+shift+k", "client.scroll.lines", { count = -1 })
rex.bind("ctrl+shift+u", "client.scroll.pages", { count = -0.5 })
```

**Show Key Hints** (`client.key_hints.show`) shows the keys you can press
next, and what each one runs, in the card the leader key uses. Bound to a
single key, it lists the available first keys in the current modes. In a
sequence, choose a key from the card to run its action or continue the
sequence. A key that starts a longer sequence reads **More keys…**. The
card shows even with **Show key sequence hints** off in **Settings**. A
fresh non-modifier key press, including Tab, closes the card. A click
outside an open popover or a keymap reload also closes it. Holding the key
that opened it leaves it open.

In a separate tab or pane window, **Show Key Hints** keeps that window's
sequence open. The card omits commands that only work in the main window,
such as **New Tab**.

**Highlight Next List Row** and **Highlight Previous List Row**
(`client.list.next`, `client.list.previous`) move the highlight in the
**Command Palette**, **Go to Anything…**, **Change Session…** and the
palette's pickers. They also work in the **Activity** popover's filter,
not in the sidebar's **Activity** list. They repeat while the key is held
and have no palette row. With **Vim motions in list search fields** on,
under **Settings > Interface > Keyboard and trackpad**, Ctrl+J and Ctrl+K
move the highlight in the same lists. It is off by default, and Ctrl+J and
Ctrl+K then do nothing in those fields.

```lua
rex.bind("ctrl+b>shift+/", "client.key_hints.show")
rex.bind("ctrl+alt+j", "client.list.next")
rex.bind("ctrl+alt+k", "client.list.previous")
```

`client.close` closes the focused pane, else the tab, else the window, for
an `init.lua` written for the Mac; here **Close Pane** holds the key. **Find
Next** and **Find Previous** step through **Find**'s matches as Enter and
Shift+Enter do, and open **Find** on its last search when it's closed.
**Reload Config** has the server read `init.lua` again, which it allows only
on its own machine. The palette lists the actions and key modes `init.lua`
defines, each with the key that runs it, as a built-in row shows its own; a
changed key shows once the server has read `init.lua` again. When bindings
share a key, hints skip client actions this app cannot perform, as key
handling does. Open **Settings > Shortcuts** with **Change Shortcut** in the
**Command Palette**.

**Host bindings and overrides** shows which host supplied the keymap, the
keys in each sequence and the mode a binding needs. Filter by the first key
or the mode name. **Cleared in Settings** means you removed the keys for an
action. When a key has no binding outside modes, the lookup says so. A host
can remove a binding without reporting where it was removed.

Recorded shortcuts take priority over the host's `init.lua`, then defaults.
The newest active mode has first choice. An exclusive mode can take a key
without running an action. Bindings by key position and by name may compete
on your keyboard layout.

The page follows the workspace that opened it. Filter by a key to see how
the active modes handle it. A mode can also ignore a key or send it to the
terminal. Before the first host keymap arrives, the page shows local
shortcuts. During a refresh, the last host keymap still gets first choice.
Switching hosts drops unfinished sequences and the old host's modes.

You can run a pane action from a key sequence in the main window or a
separate tab or pane window. For example, with this binding in `init.lua`,
press Ctrl+B then R to open **Rename** in the file browser. This example
needs Rex API r70 or later and a file browser on the connected host:

```lua
rex.bind("ctrl+b>r", "com.superlogical.fs.rename")
```

You can start the next sequence before the previous command finishes,
even while switching sessions on the same connection. A change of focus
alone doesn't cancel it, even if another client moves focus. The last key
chooses the pane where you'd type. A held key repeats its action only in
that pane. If there's no typing destination, the pane isn't on screen yet
or the session isn't attached, the window shows a notice instead of
running the pane action or typing the key. App commands such as **Restore
to This Window** can still work without a pane or a connection.

Clicking outside the key hint card, leaving the window, composing text,
reconnecting or loading a new keymap cancels an unfinished sequence. The
next key works on its own. This also applies to the leader key. Scrolling
doesn't cancel a sequence. A key held in another window can't start a
shortcut here. If a separate tab or pane window loses focus or reconnects
while you compose text, it discards any late result of that composition.

A single key that Rex assigns to a type of pane still goes to that pane
as input. A matching sequence takes priority over the last key on its own.
In the main window you can press a sequence or mode key in any pane.
If the pane's list doesn't include the action or is still loading, Rex Ox
asks Rex to run the action by name in that pane. Rex can refuse it.
In **Quick Terminal**, if another client selects a different tab in that
session, the window shows a notice instead of running the pane action.

A separate tab or pane window shows a notice instead. It needs a current
list with the action. Use the main window for general script actions.
They can act on a different pane from the one in a separate window.

Rex Ox uses each host's own keymap.
Importing bindings from **This Computer** could replace a shortcut or start
a sequence that has another meaning on the active host.

### Shortcuts in panes on another host

When the pane header names another host, use the file browser's own keys
for **Rename** (`r` by default) and **Filter This Folder** (`/` by default).
A key sequence that doesn't supply the name or filter text can't open those
fields. Rex Ox points you to the browser keys instead.

For a Lua pane action that calls `self:input`, give the method a `title`
and bind a sequence such as `rex.bind("ctrl+b>i", "com.example.lab.ask")`.
Wait for the pane's actions to load so Rex Ox can call the method directly.
With a single key, Rex can hold your answer and even Esc until the field
closes. Those keys can then run commands in the pane. If the field stops
responding, stop typing and press Esc in the same pane from another client.

### Script questions

A `rex.ui.input` or `rex.ui.pick` question opens in the palette with a
**From** label naming the connected host. After recent pane input, while the
sidebar **Activity** list has focus, or while another overlay is open, the
question waits in a **Question from** toolbar chip, followed by the host's
name. Click it, use your **Command Palette** shortcut, or press the leader
then `p` to open the oldest question. Enter and Ctrl+Enter can't answer
during the first 300 ms or on a held repeat. Switching hosts drops the old
questions without replying. Switching sessions on the same host keeps the
open question in the main window.

From Rex API r74, a pane question shows the current tab number and, if
the tab has several panes, the pane's position. **From** also shows the
host. Titles appear in quotes, so a tab named “Tab 1” can still show
**Tab 2**. Both the chip and the open question follow moves and renames.
A narrow chip can shorten **Tab 1 · Right** to **? 1.2**. An outline marks
the asking pane in a visible split. If Rex Ox can't locate the pane, it
shows the end of its ID. Your answer goes to the original question.

A pane's question can open in the main window, a tab or pane window, or
the Quick Terminal. If the pane doesn't have keyboard focus, even in a
visible split or float, the question waits in **Question from**. It also
waits while the app expects a newer layout. Opening the question doesn't
switch tabs. If another window already has a question open, the chip and
its shortcut ask the desktop to bring that window forward first. Answer or
cancel there, then open the next question.

An open question stays in its window. Restoring a tab or pane closes its
window and cancels an open question there.

Wait for the question to open before typing an answer. Keys you press
before the question arrives or while it waits can still run commands in
the pane. For example, `q` can close a file browser.

If another client answers, the pane closes or Rex withdraws the question,
focus can return to a pane while you're still typing. `rex-gui` discards
keys that would go to that pane and shows a notice. Click or pause for
half a second to resume typing. Changing focus, tabs, sessions or windows
also ends the pause. A new question or field accepts typing right away.
You don't need to pause after you submit or cancel an answer.

When you run a server action with a shortcut, only pane input after the
shortcut counts as recent.

`rex-gui` shows one question and queues up to 16 more. Stable 1.0.1 and
preview.4 send only one at a time. On those servers and from r73, extra
questions get `busy` unless another app takes them. With the client capped
at r72 on snapshot.3811 or snapshot.3842, they get `unsupported` instead.

Use **Allow script questions** in **Settings > Remote Hosts** to decide which
hosts can ask. This Computer and eligible hosts saved before this setting
was introduced start with permission; new remote hosts do not. A Unix socket
must use an absolute path to ask questions: a relative path can point to a
different socket when you launch from another directory. The saved address
stays as written. For an unsaved server named at launch, click the **Allow
questions from** notice to grant permission for future questions. For an
unsaved endpoint that isn't This Computer, the grant lasts only for that
connection. The question that raised the notice has already been declined.

Remote permission stays on this desktop, even when you share your host list.
It applies to the approved address, not to a replacement address. If a
shared host disappears and returns with the same ID and address between
syncs, the desktop cannot tell that the row was replaced and keeps the
permission.

In pick questions, known icon names draw their icons. Choices without a
recognized icon keep their titles aligned with the other rows. When a server
forwards a question item naming an icon Rex doesn't know, `rex-gui` says so
under the list, naming the item and the name, once when it opens rather than
on every redraw, and writes the same warning to its log. No qualified Rex
server sends unknown item icon names, so the notice appears only with a
server that does. The footer names the key that submits
by the question's `confirm` label: Enter for a single answer, and Ctrl+Enter
for a question that takes several, where Enter ticks a row. Without
`confirm` it reads Choose for a choice and Use for a text question, and a
pick's row of typed text keeps Use. The terminal
client has its own [script question controls and permissions](terminal-client.md#script-questions).

### Float Pane, Float Tab and sidebar tab order

**Float Pane**, in the palette or after the leader as `f`, lifts the focused
pane into a card over the layout. Drag the header or hold Alt and drag
inside the card to move it. Drag any edge or corner to resize it without
moving the opposite side. **Minimize Floating Window** minimizes a floating
pane.

When Rex reports that a pane runs on another host, its header shows a title
such as `Shell · Lab Beta`. The label comes from the session server's host
record. It does not verify the machine name. If the label is loading or Rex
doesn't provide a usable record, the header shows **Another host**. The
header keeps the host label ahead of the title when space is tight. A
shared floating header labels the pane it names. Hidden headers stay
hidden, and panes without a reported host look the same.

Choose **Show Pane in Its Own Window** from a floating pane’s right-click menu
or from the palette. It opens the whole card, including any splits made by
**Float Tab**. The window takes its title and any host label from the first
pane in the card's layout, even if you focus another pane. Its title strip
keeps the host label ahead of the pane title when space is tight. A host
record rename updates the header and any open pane window. Click a pane to
type in it. Drag a divider to resize the panes, or use **Split Right**,
**Split Down**, and **Close Pane** in a pane’s header.
If Rex can’t confirm your pane choice, click the pane again before typing.
If the pane you were typing in leaves the card, click a pane to resume
typing. The window doesn’t send keys to the replacement pane or resume
typing automatically if the old pane returns.

You can open several floating cards in separate windows and keep them open
while you switch tabs. The same command raises an already open pane window.
Click **Restore to This Window** in its title strip or on the card’s capsule,
or choose **Restore Pane to This Window** in the palette. A shortcut bound to
**Restore to This Window** acts on the active pane window. Closing the desktop
window also returns the card without stopping its programs. To stop a program,
use **Close Pane**. **Undo Close** brings it back in its tab.

This works on supported Rex API revisions. To open a card from a tab that is
already in its own window, restore the tab first. Other clients still see the
same floating card in its tab. When this client owns a pane, its program’s size
follows the desktop window. The pane window follows splits and pane swaps. It
closes when the card goes away, is minimized, or one of its panes is zoomed.
Switching sessions or hosts, closing the main window, or quitting the app
closes all its pane windows.

You can also drag a card’s header past the visible edge of the main window
and release, including a card with splits. The outside drop leaves the card’s
position unchanged. Drag back inside before releasing to move the card, or
press Escape to cancel. The dragged-out window keeps all existing terminal
grids without claiming ownership or sending a terminal resize. A card that
is still settling stays in the main window. If any grid still doesn’t fit
after the new window settles, the app returns the card to the main window.
Use a resize edge, the maximize control, or a divider drag that changes the
split to resume normal sizing in the pane window. A divider drag resumes
sizing only after Rex confirms the final split. A resize made entirely by the
window manager doesn’t resume sizing: the client cannot tell it apart from a
display or layout change. The sizing hold applies only to the dragged-out
window. Restore, including automatic return when a grid doesn’t fit, puts the
whole card back inline under the main window’s ordinary sizing and ownership
rules, as if it had never left. A reconnect that resumes the same Rex client
keeps the sizing hold; a fresh Rex client closes the pane window and resumes
ordinary sizing in the main window.

On X11, a dragged-out window requests a position near the drop with its title
strip reachable. The window manager can override the request. On Wayland,
the compositor places the window.

Right-click a tab and choose **Float Tab** to move its panes into one
floating card over the shown tab. The palette's **Float Tab** acts on
the shown tab. It shows the last tab you visited in that session first, or
uses a neighboring tab if there is no visit history. You can assign a key to
**Float Tab** in Shortcuts, or bind `client.tab.float` in Rex.

The action needs another tab and a source tab that contains only tiled
terminals. Dock any floating panes in the source tab first, including
minimized ones. Unzoom the destination tab if necessary.

The card keeps the panes, split directions and proportions, but not the
original split identifiers, tab title or zoom. Focus ends on the last pane
that had focus in the source at the time it moved. Programs keep running,
the empty tab leaves the tab strip, and nothing is added to **Undo Close**.

Another client can briefly see the first pane tiled in the destination.
Then the float grows one pane at a time as the source tab shrinks. If the
move stops partway, check both tabs. The notice says how many panes moved
or what the app last saw. A pane may already have moved even if Rex didn't
reply. The window shows what Rex reports without retrying or undoing a move.

Tabs in the sidebar can be dragged into a new order; a line shows where one
will land, and the space that opens under the last tab takes it to the end.

## Integrated Path Browser

Typing after the last slash fuzzy-matches a complete directory listing.
If Rex shows **Partial listing**, type the start of a name to search the
server, ignoring case. Type more of the name if the results are still
partial. Backspace to widen the search, or clear the name to return to the
initial listing. Start with a dot to show hidden names.

The transfer pickers search the same way. Download keeps checked entries
by exact name in the same directory, even when a search hides them. If Rex
can't read the directory, the picker shows an error instead of **No Results**.

**Insert Path…** and **Go to Directory…** share the last five distinct paths
submitted on each host. **Insert Path…** shows recent files and folders;
**Go to Directory…** shows only recent folders. All windows and sessions on
the host share this list until `rex-gui` quits.

Recent paths appear below the current directory when the filter is empty.
Turn off **Show recently used paths** in **Settings > Terminal** to hide
them. In **Insert Path…**, Enter inserts a recent file's shell-quoted path
without running it. Enter opens a folder; Ctrl+Enter inserts its path
instead.

**Insert File…** opens the desktop file chooser. Select up to 16 local
files. Rex uploads them as one batch and types their paths into the
intended pane in the order returned by the chooser, without pressing Enter.
If you switch panes, tabs, sessions or hosts, or Rex disconnects before
the upload starts, the selection is no longer sent. If Rex doesn't confirm
a started upload, check the pane before inserting again.

On X11 and Wayland, you can also drag files and folders from another app onto
a terminal pane in the main window or the Quick Terminal. A thin blue outline
marks the pane that will take them. The paths are typed there, escaped for a
shell, with a space after each. Enter is not sent, and the focused pane keeps
the focus.

On This Computer, a drop types the original paths of any files and folders.
Nothing is copied. A symbolic link types its own path, not its target's. A
notice says so when the paths are too long for one paste.

Some paths can't be typed safely: those that aren't valid UTF-8, or that
contain a line break, another control character or a mark that reverses text
on screen. If a drop of up to 16 files has such a path, Rex copies the files
as it does for a remote pane. A larger drop, or one with a folder, types
nothing, and a notice shows the name that can't be typed. It can be the name
of a file or of a folder it is in.

Before typing an original path, `rex-gui` checks that the pane's server runs
on this machine and sees the same files. The check takes up to a second, and
keys you type in the meantime follow the paths. If the check fails, such as
for a server in a container or behind a relay, Rex copies the files and
folders as it does for a remote pane. On a server below Rex API r51, a folder
or a drop of more than 16 files shows a notice instead. To copy those files,
open **Upload to Pane Folder…** from the palette or pane menu.

### Drops on a remote pane

On a remote pane, Rex copies what you drop to the pane's machine, then types
the paths of the copies. From Rex API r51 you can drop up to 256 files and
folders at a time. One drop can copy up to 1 GiB, and up to 25,000 files and
folders counting those inside folders. Where the copies go depends on the
pane:

- At a shell prompt, they go into the shell's current folder and are typed as
  `./name`. Nothing there is replaced: if a name is taken, the copy gets a
  number.
- In a running program, they go into Rex's own storage on that machine and are
  typed as full paths. Each file can be up to 100 MiB. Rex keeps up to 2 GiB
  for a terminal and deletes the oldest copies first, so a path from an
  earlier drop can stop working.

When a copy takes longer than a moment, a card names the item and the host
and shows how much has been copied, with a **Cancel** button. The paths are
typed together once everything has arrived. If you cancel, or a copy fails
before then, nothing is typed and Rex deletes what it received. Once
everything has been sent, the drop can't be cancelled. If the result is lost
at that point, the card asks you to check the pane. `rex-gui` sends a drop
only once.

You can type in the pane during a copy, and the paths then follow what you
typed. You can also switch tabs or sessions. Leaving the host, closing the
window or quitting asks first. A link that you drop is followed and keeps its
own name. Links, FIFOs, sockets and devices inside a folder are left out, and
the card says how many.

Drops of up to 16 files also work in these cases, through the upload that
**Insert File…** uses:

- The server negotiates an API revision below r51.
- A copy, upload or download with a card is already running in the window. A
  window runs one of those at a time.
- A file's name contains a line break or an invisible character, isn't valid
  UTF-8 or is longer than 250 bytes.
- Rex refuses the drop, such as in a folder where the shell can't write.

These copies go into Rex's own storage, also at a prompt, and no card shows.
A larger drop, or one with a folder, shows a notice instead. Below r51, a drop
with a folder asks to copy the whole selection with **Upload to Pane
Folder…**.

Nothing is typed or sent if `rex-gui` can't confirm that the last pane you
dragged over is still the target. If the file list arrives too late to
identify that pane, try again and pause briefly over the pane before
releasing.

## Program Resume

On servers that negotiate API r24 or later, open **Show Program Resume**
from the pane menu or command palette to inspect the focused terminal's
records. **Chosen** and **Trusted** describe which record the server picked
and whether its rules trust it. Arguments are hidden unless you choose
**Show Arguments**.

The card does not launch a program, report whether one restarted, or promise
that it will. Reopening `rex-gui` leaves a running program on the server
alone. If the server itself restarts, the server's restore setting and rules
decide what comes back. On API r20–r23, the card shows that Program Resume
is unavailable.

## Remote hosts and SSH

With remote hosts configured, the sidebar groups sessions and tabs by host:
This Computer first, then the remote hosts in **Settings** order. Paused
hosts are omitted. With no unpaused remote, the window shows its own sessions
without a host header. Choose another host's header to switch to it, or
choose a tab underneath to show that session and tab in the same window; the
groups, collapsed sessions, filter and scroll position stay in place. The
filter and its arrow keys work across groups. **Collapse Other Sessions**
keeps the shown session expanded and folds other sessions across the sidebar,
without folding the host groups. Numbered tab shortcuts, drag reordering,
menus and fold commands with a named session still act on the current host.

Click **Filter Tabs** at the bottom of the sidebar to choose which hosts to
show. Click anywhere on a host row, or use Up and Down and press Space or
Enter. The menu stays open so you can choose several hosts. The current
host stays checked. Escape closes the menu without clearing your search.
**All Hosts** and **Online Hosts** apply immediately and close the menu.
Drag a tab within the toolbar or sidebar to reorder it. If the pointer
leaves the visible window frame, the tab stays in its original slot, even
if you return over a different tab or a session label before releasing.
The window shadow counts as outside. Press Escape to cancel a drag.
With **Toolbar layout** set to **Left** or **Right**, drag a tab from any
expanded session on the current host. Drop it on another session's name to
add it at the end, or between that session's tabs to choose its place.
Once Rex confirms the move, the window shows the moved tab unless you
navigated elsewhere or the connection changed. You can drag a session's
only tab. **Closing last tab** decides what happens to the empty session.
If you drag a tab from a session the window isn't showing, you can keep
typing until Rex confirms the move. Dropping that tab outside the window
does nothing.
If another client was sizing the moved pane, Rex can release that control
or give it to this window.
Over another session's tabs, a line shows where the tab will land:
above a row while the pointer is in its upper half, below it in the lower
half. The lower half of the last row, and the **No tabs** row of an empty
session, mean the end. A row at the edge of the list takes a drop only where
its line is in view. You can drop onto a collapsed session's label, but
dragging over it doesn't open it. Dragging doesn't scroll the list either.
After a move, a drop between tabs waits for the destination list to update.
A drag from a session the window isn't showing also needs both sessions to
be up to date, even for a drop on a name. A refused drop shows a notice and
reads a stale sidebar list again if its last read failed.

Moving a tab this way requires Rex API r22 or later. The tab rests in its
slot while the pointer is above or below the tab's list and within the
width of the sidebar's rows. A label is highlighted, or a line appears, only
if the tab can move there. The + and chevron buttons beside a label, a row's
close button, the sidebar resize strip, and the **Loading tabs…** and
**Tabs unavailable** rows don't take a drop. If `rex-gui` can tell that a
drop on another session's label or tabs isn't allowed, a notice says why
and the move isn't requested. For example, tabs can't move to another host
or into a closing session. Rex can still refuse a requested move, such as
when the tab below the line has closed or moved.
A notice says the move failed, the tab stays where it was, and `rex-gui`
doesn't try again.

On another host you can expand a session, see a tab's activity, mute and
unread marks, and choose it. **New Tab** on another host opens that host
with the new tab selected. Confirming **Close Tab** switches to its host and
closes the chosen tab there.

Visible sidebars share a read-only connection per observed host. It reads
changes to the session list, tabs and terminal metadata without joining a
session, opening a data stream or resizing a pane. A periodic full read
catches missed changes. A host keeps its last known rows when a read fails.
After losing a working non-SSH connection, the sidebar retries about every
15 seconds for the first 90 seconds, then backs off up to four minutes
between attempts. It shows **Reconnecting…** until the first failed attempt
at or after 45 seconds, then **Offline** while retries continue. A host that
has never connected backs off from the start. Choosing the host tries again
immediately.

When a configured Unix socket reappears or Linux reports a route or IP
address change for a network host, a waiting sidebar observer can try
early. Changes are grouped and early attempts are rate-limited. A failed
early attempt keeps the scheduled retry, and healthy connections stay open.
When path notifications are unavailable, the sidebar still uses its retry
timer.

An SSH host shows **Not connected** until a window connects to it. The
sidebar observer never starts SSH. Choosing a host header or a tab uses the
same login as **Switch Host**. Once you have visited a configured SSH host,
the app keeps its forward after you leave, so visible sidebars can keep
showing its sessions. The forward ends when you pause, disconnect or remove
the host, or quit the app. Resuming a host restores its last known rows under
**Not connected**; choose it to log in again. Hiding the last sidebar
releases its read-only connection, not the SSH forward.

The palette's **Switch Host** and **New Session on Host…** list This
Computer and unpaused remote hosts; **Switch Host** also includes the current
host if paused. **Connect Host…** lists paused remotes, **Disconnect Host…**
lists unpaused remotes, and **Remove Host…** lists remotes. They do what
**Resume**, **Pause** and **Remove** do in **Settings > Remote Hosts**.
**Pause** asks first when a window shows the host, and **Remove** always
asks. The separate **Disconnect** action in **Settings** is temporary and
leaves the host in the sidebar.

Choose **Add Remote Host…** in the palette or **Add Remote Host** in
**Settings > Remote Hosts**. Each opens a **Tailnet Machines** list from the
local `tailscale status --json`, with **Offline** and **Already added**
markers where applicable. Choosing a machine in the palette opens the
**Settings** sheet; choosing one in **Settings** fills the open sheet. Both
use the address shown on the row. You can edit it or type an address by hand,
with or without Tailscale. Opening the list or choosing a machine doesn't
probe or save a host. Pressing Enter on a typed address in the palette saves
it directly; use the **Settings** sheet to test a manually entered address
before saving.

**Test** checks only the address in the sheet. For a selected tailnet
machine, it can show **Running Rex** and any listeners Rex reports,
including the bound port of a `:0` listener. It doesn't try those listeners
or guess a different address. A failed test says **Couldn't verify** and
leaves the address editable. **Save** doesn't require a test.

**Settings > Server** and its sidebar entry show the last status check for
the selected endpoint. **Running** means Rex answered with its status.
**No listener** means the Unix socket was missing or refused the connection
when checked. A process can still own that path. **No server** means SSH
logged in to an `ssh://` host but no Rex server answered at the socket
there. Access denial, a timeout, an incompatible server, and an unverified
reply each have their own status. **Refresh** checks again.

**Start Server** starts a stopped server for This Computer. It is enabled
only when the endpoint is This Computer's default socket
(`$REX_RUNTIME_DIR/server.sock` when that variable is an absolute path,
otherwise `/run/user/$UID/rex/server.sock`) and the last check reported
**No listener**. The socket's folder must be a real folder you own that
others can't write to. The app must not be sandboxed. The launcher is the
`rex` executable of the server this app last saw **Running** there, if that
file is unchanged, otherwise `rex` on `PATH`. It must be a regular file
owned by you or root that others can't write to, and must report a build
qualified for Start: Rex 1.0.1, 1.0.2-preview.2 or 1.0.2-snapshot.3099. If
any of these fails, the button stays disabled and the reason appears under
the status.

Select **Start Server**, check the socket path and the launcher's build and
path, then select **Start**. The app first binds a socket of its own at the
path without listening on it. If anything is already there, or a server
whose socket file was deleted is still listening under that name, Start
refuses and nothing runs. Otherwise the app runs
`rex -S unix://PATH --autostart=false server start` once and waits up to
15 seconds. **Running** appears only when the server answers within 5 more
seconds and its process started after the click from the same executable.
Otherwise **Settings** shows why and offers only **Refresh**. In every
**Settings** window, **Start Server** returns only when a **Refresh**
reports **No listener** again. A server that crashed can leave its socket
file behind; remove the file yourself before starting again. Start never
retries, installs a service, asks for privileges, or starts a server on its
own.

Start Server has known limits. Other Rex launchers, such as another client's
autostart, `rex server start` in a terminal or a server run in the
foreground, replace any socket at the path that refuses connections. If one
of them has bound the path but isn't listening yet when you select
**Start**, the launcher that Start runs can replace it. The check for a
server still listening after its socket file was deleted reads
`/proc/net/unix`, which lists only sockets in the app's own network
namespace. If the app quits while the launcher runs, its placeholder socket
stays at the path, and Start refuses until you remove that file.

To remove its placeholder, the app renames it to a hidden name beside the
socket and deletes it there only if it is still the placeholder. Two
outcomes need you, and **Settings** reports each as the start's failure.
If the app can't rename the placeholder, the message says it may still be
at the socket path. If **Refresh** then shows **No listener** and **Start
Server** says something owns the socket, delete that file and select
**Refresh**. If another process's socket replaced the placeholder during
cleanup and can't be put back, the message names the hidden path it now
has. Rename that file to the socket path if nothing is there, then select
**Refresh**.

**Details** also shows the current server's reported configured
listeners and bound addresses. A wildcard bind is not an invitation address.
These are read-only and are not used to connect or pair devices. Use
**Restart Server…** to restart a local server running as a systemd user
service, or **Pair Device with QR Code…** to pair a mobile device. If the
app cannot verify the service, it reports that instead of restarting.

**Paired Devices** on **Settings > Server** lists the devices the local
server has paired. Each row shows the device's name, its short ID, when it
paired and whether it is connected. A device waiting to pair appears above
the list. **Remove…** asks before unpairing, and removing a device closes
its open connections. The list comes from the same server status read as
the rest of the page, so select **Refresh** to see changes made elsewhere.
A remote or SSH host, an endpoint that is not connected, and a server that
cannot pair show a footnote instead of controls. When a device policy turns
off pairing, its reason replaces the footnote and **Pair** is disabled;
**Remove…** still works. A server pairing error also appears below the
list. If a removal's result is unknown, the row stays marked until
**Refresh**, and the app reads the status once without sending the removal
again.

**Pair Device with QR Code…** opens the **Pair Device** sheet. When
Tailscale is ready, the sheet shows the tailnet-address QR code and
**Use a Pairing Link Instead**. Otherwise it shows the Tailscale guidance
and the same button. **Use a Pairing Link Instead** asks the local server
for a one-time `rex://pair` link and shows it as a QR code. The link works
through a tunnel operated by Superlogical, works for one device, and expires
after five minutes. **Copy Link** copies it, and the app clears that
clipboard text when the sheet ends if it is still unchanged. The link is
never written to settings, logs, toasts or the accessibility tree. The
server's own log records a device's chosen name and short ID when it asks to
pair and when it pairs, not the link or comparison code.

While a pairing link or a request is shown, it reads the server status once
a second on one connection and stops on dismissal, a failed read, a server
restart or expiry. When another device asks to pair, the sheet shows its
chosen name and a six-digit code. **Approve** and **Reject** are explicit
buttons, and only the focused button responds to Enter. Approving pairs the
device. Rejecting leaves the window open for another device. When the sheet
opened the pairing window, **Done** and Escape close it, which turns away a
waiting device. **Use Tailscale Instead** returns to the tailnet-address QR
code when Tailscale is ready. If another tool opened the pairing window,
**Review…** on **Settings > Server** opens the sheet without a QR code or
**Copy Link** and does not close that window.

The address can be a Unix socket, an HTTP(S) or WS(S) address, a bare host,
or `ssh://[user@]host[:port][/socket]`. Rex refuses web addresses with a
user name or password, and web and SSH addresses with a query, a fragment,
or a percent-encoded host. Refused saved hosts show **Invalid address** in
**Settings > Remote Hosts**, where you can edit or remove them. Loading a
refused host does not change its saved address.

For a host with no scheme or port, `rex-gui` tries HTTPS on port 443, then
HTTPS on port 7297, then plain HTTP on port 7297. It uses plain HTTP only
if both ends of the socket are loopback or both are in Tailscale address
ranges, excluding 4via6. This range check does not verify the network
route; for example, carrier-grade NAT may use the same IPv4 range. Rex does
not encrypt plain HTTP. Specify a scheme or port to skip the search.

**Remote Hosts** keeps the address as saved and shows a caption if the
remembered choice uses port 7297. The caption describes new connections,
not an already open workspace. **Save** or **Test** in the host form clears
the remembered choice for new connections.
An open workspace keeps its scheme and port for reconnects and pane streams.
For HTTPS, it looks up the name again; for plain HTTP, it keeps the original
socket address. No scheme or port choice is stored across launches.
A bare host and the same host entered as `http://HOST:7297` remain separate
saved hosts.

**Settings > Remote Hosts** marks explicit `http://` and `ws://` addresses
as **Not encrypted**, including addresses synced from a home server.
Loopback addresses, `localhost`, `*.localhost`, `*.ts.net` and Tailscale
address ranges (except 4via6) are exempt. These exemptions do not prove
that the route is encrypted. The check reads only the address. For example,
it skips other networks that use `100.64.0.0/10` and marks short tailnet
names such as `http://lab-alpha:7297`.

On first attachment to a marked address or a bare host’s plain HTTP
fallback, `rex-gui` schedules a notice. You can keep working without
confirming it. If you close the window or switch hosts before delivery,
another window waiting for the same address in the same app process can
show the notice. If none remains, the app tries to remove its record so it
can retry later. If removal fails, only the running process knows to retry.

After delivery, the app remembers the canonical address across launches if
it saved the record. For example, `ws://lab-alpha` and `http://lab-alpha:80`
share a notice. If the app cannot check or save the record, you may see the
notice again.

An `ssh://` host needs no network listener for Rex: the system `ssh`
forwards a private local socket to the server's socket on the host. It uses
the default socket of the user `ssh` logs in as unless the address names one.
`~/.ssh/config`, known hosts and the agent apply as they do in a terminal.

`ssh` connects only to a host whose key it already knows. For an unknown key,
**Review Host Key** in the host sheet or startup recovery panel shows the
fingerprint to compare with the host's own
(`ssh-keygen -lf /etc/ssh/ssh_host_*_key.pub` there). With OpenSSH defaults,
review checks `~/.ssh/known_hosts` and `~/.ssh/known_hosts2`; **Trust** adds
the key to `~/.ssh/known_hosts` and **Cancel** writes nothing. A changed or
revoked key is refused. Use a terminal if SSH uses a proxy, ambiguous
known-hosts paths, or different settings for the socket lookup and the
forward.

**Trust** checks the key again before writing, but the check and append are
not atomic with other writers. Avoid editing the known-hosts file in another
process while trusting a key.

When `ssh` asks for a password or passphrase, the window asks you with the
text hidden; nothing you type is kept.

**Settings > Remote Hosts > SSH agent** picks where `ssh` finds keys: the
system agent in `SSH_AUTH_SOCK`, or a custom socket such as 1Password's
`~/.1password/agent.sock`. The row says whether the agent answers and how
many keys it holds. The Mac app also offers agents it finds on the Mac, such
as Secretive; here a custom socket covers those.

**Forward Port…**, in the palette, reaches a port on the server's machine
from this one, as `ssh -L` does, over any kind of host the server supports
tunnels on. It lists the ports the focused pane's programs listen on and
also accepts a typed port or `host:port`. This machine listens on
`127.0.0.1`, on the same port when it's free and on a free one otherwise.

**Close Port Forward…** (`client.host.close_port_forward`) lists only the
forwards running in this window. Filter by the local address or the server
destination, then choose **Stop Forwarding**. Typing a port only filters
the list. **Forward Port…** also includes the same **Stop Forwarding** rows.

In **Settings > Remote Hosts > Edit Host**, the **Forwards** section lists
the host's forwards across windows and lets you remove them or add a forward
to a port on the server's loopback address. Forwards end when the window
that started them closes or changes host, and aren't remembered.

### Start Server on an SSH host

For an `ssh://` host whose address names no socket, **Start Server**
starts a stopped server on that host. It uses its own SSH logins with the
same options and known hosts as the window's connection. When the window
can't reach the server, its message says so and points to **Settings >
Server**. The button appears after a check reports **No server**. One
`ssh` command then checks the host:

- The host runs Linux. Nothing exists at the default socket,
  `rex/server.sock` in the login user's `XDG_RUNTIME_DIR`, or in
  `/run/user/UID` when that variable is unset, and no process listens on
  that path after its file was deleted (read from the host's
  `/proc/net/unix`).
- The runtime folder is a real folder owned by the login user that others
  can't write to. The `rex` folder inside it must be one too, or missing,
  as it is after a reboot.
- The host's logind doesn't end a login's processes when the login closes,
  as it does with `KillUserProcesses=yes`. A server started from that SSH
  login would stop at once, with or without lingering.
- The launcher is `rex` on the `PATH` of a non-interactive SSH command,
  otherwise `~/.local/bin/rex`, with symlinks resolved. It is a regular
  file owned by the login user or root that others can't write to,
  without set-user or set-group bits.
- The launcher reports a Linux build from the same list as the local start
  within 2 seconds, where the host has `timeout`.

If any of these fails, the button stays disabled and the reason appears
under the status. The confirmation shows the host, the socket path, and the
launcher's path and build.

Select **Start** to run a second `ssh` command. It makes the `rex`
folder if it is missing and, where the host has `flock`, holds a lock on
that folder until the launcher exits. A second **Start Server** on the
host from an SSH **Start Server** then reports that one is still running.
It checks again that the socket path is free and the launcher file is
unchanged, then runs `rex -S unix://PATH --autostart=false server start`
once from the login directory and waits up to 15 seconds. **Running** appears only when a
server answers through the window's connection within 5 seconds after the
launcher finishes, reports the checked build, and started after the launch
by the host's clock. If a server was already at the path, **Settings** says
**Start Server** didn't start one. If one answers but fails the build or
time check, **Settings** says it couldn't confirm that server is the one it
started. A window that couldn't attach to the host then tries again, as its
**Retry** does. Like the local start, it never retries the start, installs a
service, asks for privileges, or starts a server on its own.

Start Server on an SSH host has known limits:

- Each check and each start is a separate SSH login. On a host that needs a
  password or passphrase, each one asks, and the check runs whenever the
  status shows **No server**.
- The server gets the environment and `PATH` of a non-interactive SSH
  command, as `rex server start` typed over `ssh HOST` would. It keeps
  the locale of the SSH login, including `LANG` and `LC_*` variables
  that this computer's ssh config sends.
- There's no placeholder socket. Other Rex launchers on the host, such as
  `rex server start` in a terminal or another client's autostart, don't
  take the folder lock and can start in the same moment. One server can
  then replace the other's socket and keep running without it.
- A launcher still running after 15 seconds keeps running on the host, and
  **Settings** says so. The lock keeps a second **Start Server** out until
  it exits.
- A host without `flock` gets no folder lock, so two starts aren't kept
  apart there.
- The listener check matches the socket path as a substring of the host's
  `/proc/net/unix` lines, so a longer path that contains it also refuses.
- `KillUserProcesses` is read from logind's manager setting, so a user
  that `KillExcludeUsers` exempts is still refused.
- A `rex.service` installed on the host and stopped is not used; the server
  starts beside it.
- macOS and Windows hosts are not offered **Start Server**, and `rex-tui`
  doesn't offer it.

## Links in terminal output

Ctrl+click a link a program prints, or an OSC 8 hyperlink, to open it.
**Settings > Terminal > Links > Link handling** makes a plain click open
links instead, or turns link clicks off; with Off, no link opens from a
click. Hold Ctrl over a web link to see its site before opening it. The hint
shows only the scheme, host and any non-default port. It works in Ctrl+Click
and Click modes, and stays hidden if the full URL is unknown or the hint
doesn't fit in the pane. A plain-text link that continues beyond the visible
rows cannot be opened until its boundaries are visible. An OSC 8 link can
still open when its label is partly offscreen because it carries its own
target.

Click a source location such as `src/worker.rs:42:7` with the same gesture.
In `错误：src/工作.rs:9:2。`, only `src/工作.rs:9:2` is a link.
Choose **Copy Location** to copy the path, line and column or **Reveal File**
to filter **Download from Pane…** on the pane's host. A download still needs
your confirmation. Escape cancels. This never runs the file.

Use a slash in the path or quote a name with spaces, as in
`"two words.c":5`. A line number is required. The column is optional.
Relative paths need a working directory from the pane. If the server can't
report one, you can still copy the location.

Web, mail and file links open with the desktop's handler. Clicking an HTTP
or HTTPS loopback link, such as `http://localhost:5173`, in a terminal on a
remote host first forwards the port from that host. This works over network
connections (including SSH) when the Rex server supports port forwarding.
The click is enough; it does not need a **Remote Control** grant. With a Unix
socket connection the link opens unchanged. If a forward can't start, Rex
shows an error instead of opening a port on this computer.

Automatic forwards open the link through a `rex-….localhost` name and a
local port. This keeps the path, query and fragment, but changes the host
name the browser sends. HTTPS certificates and services that require the
original host name may not work. A localhost link from `rex open` works the
same way. A sign-in link from `rex open` keeps its port and opens unchanged;
see [Open URLs and files from a Rex terminal](#open-urls-and-files-from-a-rex-terminal).

A link to any other scheme, such as `ssh://host`, launches whichever app
is registered for it. Any program in a terminal can print one, so **Links
that open apps** decides what a click does with it:

- **Ask First**, the default, shows the whole link and offers **Cancel**,
  **Open Once** and **Always Open**. **Always Open** trusts that exact
  link: a link that differs after its scheme in any way asks again.
- **Always Open** opens every such link without asking.
- **Never Open** leaves them as plain text, trusted ones included.

**Settings** lists trusted links under the policy, each with **Remove**. They
are kept in `trusted-links.json` beside `settings.json`, on this computer
only. Links to `javascript:`, `data:`, `rex:` and other schemes that run
script or read local data never open, and neither does a link that isn't a
well-formed URI of plain URI characters. Only the window's own controls
change the policy: `rex do` and server scripts can't, and a key binding that
asks for **Always Open** opens the palette's choice instead. Opening hands
the link to the desktop; the chip that answers says the link was handed off,
not that an app took it.

## Open URLs and files from a Rex terminal

On an API r25 or newer connection, run `rex open URL` in a Rex terminal to
open the link on the computer running `rex-gui`. For a localhost URL from a
remote host, `rex-gui` opens a local forward to the port on that host. Before
opening a remote link or starting a forward for it, `rex-gui` asks unless
**Remote Control** is on and the connected host is allowed in **Remote
Hosts**. Unsaved hosts can still open a link if you choose **Open Link**.
`rex open` takes only `http`, `https` and `file` targets; links to apps and
`mailto:` are refused, whatever **Links that open apps** says or the trusted
links hold.

A program on a remote host can sign in through your browser with `rex open`,
for example with `BROWSER=rex-open`. Its sign-in page redirects the browser
back to `http://localhost:PORT/…`, where the program listens on the remote
host. With Rex 1.0.2-snapshot.3126 or newer, `rex open` tells `rex-gui`
which port that is and whether a program in the same terminal listens on it.
When one does and the link redirects to that port, `rex-gui` always asks,
even for an allowed host. The prompt says that the port on this computer
forwards to the program on the host. After **Open Link**, `rex-gui` listens
on the same port on this computer's loopback address, forwards it to the
program's loopback address on the host and opens the sign-in link unchanged.
The forward is listed in **Forward Port…**, where you can stop it. Five
seconds after the first connection that sent data has ended, it stops
listening, and it closes once its connections finish. Without a callback, it
closes after 10 minutes. A second approved request reuses the forward only
if it is still listening, its grace period has not started, and the bind
address and dial target match. Reuse restarts the 10-minute limit.
Otherwise, `rex-gui` replaces the forward if it can bind the requested port.
If the port is already in use on this computer, including on `::1` for a
`localhost` redirect, even when the request would reuse a forward, `rex-gui`
shows an error and does not open the link. Ports below 1024 and programs
that listen on a non-loopback address are refused. Without a listener
reported by `rex open`, or without a matching loopback redirect in the
link's query, `rex-gui` handles the link as before. It does not start a
sign-in forward. The same holds on a server reached through a Unix socket.

While the forward is open, the page the link opens can send requests to that
port, and they reach the program on the host. `rex-tui` does not start
sign-in forwards.

`rex open FILE` downloads a regular file to your Downloads directory and
opens it with the desktop's default app. `rex-gui` asks before downloading
from a remote host. Files over 100 MiB and executable launchers are refused;
a new download never replaces an existing file. See
[Review links and files from Rex][tui-open] for `rex-tui`.

[tui-open]: terminal-client.md#review-links-and-files-from-rex

## Copy files to and from a pane

Paste a screenshot into a terminal with Ctrl+Shift+V (or your Paste
shortcut), **Paste into Pane** in the palette, or **Paste** in the pane's
menu. `rex-gui` sends the image to the pane's server, even on This Computer.
Rex types the escaped file path and a space, without pressing Enter. The
file stays on the server until the terminal is closed.

You can paste PNG, JPEG, WebP and GIF images up to 16 MiB. When a browser
copies both a supported image and its URL, **Paste into Pane** takes the
image. On Wayland it checks for PNG, JPEG, WebP and GIF in that order before
plain text. If the image can't be read, it doesn't paste the URL instead.
This preference doesn't affect text fields. To send a file, use **Insert
File…** or drop it onto a terminal pane; pasting doesn't upload copied files.

**Upload to Pane Folder…** and **Download from Pane…**, in the palette and in
a terminal pane's menu, copy files and folders between this computer and the
pane's working directory on its server, without typing anything into the
pane. They need an API r23 or newer connection to a server that offers Rex's
file block; otherwise the rows are greyed and say why.

An upload asks whether to choose files or folders, since the desktop's
chooser offers one kind at a time, then for the items.

A download lists the pane's directory: Enter ticks a file or folder, the
right arrow opens a folder. Ctrl+Enter asks to download ticked items (or the
highlighted entry if nothing is ticked). Opening another directory clears
the ticks. If the pane hasn't reported a directory, an upload first asks for
one on that server. If a desktop chooser stops responding, choose either
transfer action again to abandon the request and try again.

Every job is confirmed in the window first. The confirmation names the host,
the items and the destination, and for an upload says that files with the
same names there are replaced and folders merged. A download is saved in
your Downloads directory, or the folder you choose from the confirmation,
and never replaces anything: one item keeps its name, several go into a new
folder, and a name that is taken gets a number. Nothing downloaded is opened
or made executable. Once the download finishes, **Copy Path** copies the
saved path, including any number added to the name. **Show in Folder**
appears if Rex finds a desktop portal or folder opener. If the folder can't
be opened, the card still offers **Copy Path**.

While a job runs, a card shows how much has been copied, with a **Cancel**
button; choosing either action again offers to cancel as well. A window runs
one job at a time, on the connection, session and pane it started from.
Switching or reopening the host asks whether to keep the job going or stop
it and proceed. Closing the window or quitting asks the same question. A
dropped connection stops a job that hasn't reached its final write. Once a
download starts publishing its files locally, that step finishes even if
you switch. A job moves at most 100 MiB of file content and 4,096 files,
folders and links. Links inside
folders are left out in both directions, and so are FIFOs, sockets and
devices. The upload confirmation or the finished download card says how many
links were left out. A link chosen directly for upload is refused. If the
upload has reached its final write, the card waits for Rex's result even if
the control connection drops. A reported failure during that step may have
left changes. If the result is lost, the outcome is unknown. In both cases
the card asks you to check the destination before trying again. The client
sends the upload only once. **Remote Control** cannot start, answer or cancel
either action.

## Remote Control

**Settings > General > Client Info > Remote Control** lets Rex and other
clients perform the app's actions, such as `rex do pane.split direction=right`
run from a shell. Turn on the global switch and enable **Allow remote
control** for the connected server in **Settings > Remote Hosts**. Both are
off by default. If the switch was already on when you upgrade, it stays on
and only This Computer is allowed. Re-enable the saved hosts you trust.
Renaming a host keeps its grant; replacing its address or removing and adding
it again does not.

Allowing a host trusts that server and every requester it admits, including
Unix peers and tailnet clients. Requests from unsaved hosts and sidebar
observers are refused. An action that takes a host must name the same server
that sent it. Session and pane actions still have to target what the window
shows. `session.select` takes a `session_id` and optional `window_id` on the
same server. If that tab does not exist, the window stays where it was. An
accepted action shows a notice naming the host, requester, and action,
without its arguments.

### What each source can do

| Source | Ordinary Remote Control | Script questions | `rex open` (r25+) |
| --- | --- | --- | --- |
| You, in the window | Set host permissions, **Startup command** and **Links that open apps**; send input, copy and paste, confirm transfers, switch hosts and start forwards. | Open, answer or dismiss a question. Allow future questions with a host setting or the notice for an unsaved attachment. | Approve or cancel requests that ask. |
| An allowed host, with **Remote Control** on | Change exposed settings such as appearance, link gestures and **SSH agent** selection, but not the grants, **Startup command** or **Links that open apps**. **Send Key** and text **Paste into Pane** target the focused pane; **Copy from Pane** and copy-mode yank actions (**Yank Copy Mode Selection**, **Yank to End of Line in Copy Mode**) can write the clipboard. Upload and download are refused; **Insert File…** opens a local chooser. Host actions stay on the sending server. **Forward Port…** and **Close Port Forward…** open pickers. Only you can choose a forward to start or stop there. | Needs its own **Allow script questions** permission. It can ask, not grant itself permission or answer the question. | A Rex CLI on the server's Unix socket can open an HTTP(S) link without asking, including a same-session forward for a loopback link. A sign-in forward, which listens on a port the request names, always asks. Remote files always ask. |
| An unallowed host, or **Remote Control** off | No ordinary actions, including input, transfers, clipboard actions or navigation. | Can still ask if independently allowed; otherwise the question is declined. | Remote links ask before opening or forwarding a port. Remote files always ask. On This Computer, the CLI must belong to the window's user. |
| Terminal output | Cannot invoke actions. OSC 52 can write, not read, the clipboard from the focused pane in the active window with no blocking overlay. A link needs a local gesture and follows the terminal link policy. | Only a control request can ask a question. | Printed links and escape sequences cannot create an open request or a forward. |
| A stale connection | Deferred dispatch rechecks the window, host grant and destination; replies stay on the original socket. | Expired or stale calls are dropped. Answers recheck permission and stay on the original socket. Switching sessions on the same connection keeps the question. | Checks the connection and session again before acting on approval and before opening. If a link skipped the question, the host must still be allowed. The server must accept the reply before the desktop opens the target. |

The action registry assigns each row a scope. App actions ignore the
request's session and pane; Session actions check the shown session; Pane
actions can target a shown pane; Focused actions require the focused pane.
The registry also marks local-only actions, key-only forwarding, and
specific refusals for ordinary requests. The separate `rex open` handler
does not use those scopes. A script's own `rex do` uses **Remote Control**; a
script question and its answer do not.

Each window is a client of its own. `rex client list` shows a row with an ID
for each window. A `rex-gui-sidebar` client is an observer, not a window
that can perform actions or show prompts. `rex -C <id> do <action>` picks a
window; an ID suffix such as the list's six characters is enough. If you
know the session, `rex client list -s <session>` narrows the list to clients
attached to it. Two windows on the same session still have separate client
IDs. The **Label** setting under **Settings > General > Client Info** is
shared by every window, so with two windows open, `rex -C <label>` refuses
with "client target is ambiguous" and lists their IDs rather than guessing.

## Themes and settings

**Settings** remembers its window size separately from your workspace, even
after you quit Rex Ox. On X11 it also requests its previous position if
that position is still on screen. Your window manager can override it.
On Wayland, the compositor chooses the position.

In **Settings**, search for a setting and choose a result to reveal and focus
its available control without activating it. Tab and Shift+Tab bring the next
or previous focused detail control into view. With normal motion the
surroundings briefly dim; with reduced or off motion the row briefly tints.
Focused text fields in the active window have a 3 px accent ring.

**Change Theme** in the palette lists Kiln, Paper and 28 bundled themes
alongside themes in `/usr/share/ghostty/themes`,
`/usr/local/share/ghostty/themes`, and `ghostty/themes` and `rex-gui/themes`
under the config directory described below. The window previews each as you
move through the list. Enter keeps it for the current appearance; Escape
cancels the preview.

The bundled themes are Catppuccin Latte, Frappe, Macchiato and Mocha; GitHub
Light Default, Dark Default, Light High Contrast and Dark High Contrast;
Gruvbox Light and Dark; Nord Light and Nord; Rose Pine Dawn, Rose Pine Moon
and Rose Pine; TokyoNight Day, Storm and Night; One Half Light and Dark;
Everforest Light Med and Dark Hard; Kanagawa Wave and Dragon; Tomorrow and
Tomorrow Night; and Selenized Light and Dark. They carry Ghostty's names and
are the same files Ghostty 1.4.0 installs. **Settings > Themes** shows them
under **Built-in**. A theme file of the same name in any of the folders above
replaces a bundled theme, so an installed Ghostty's own copy, whose colors
may differ in older releases, keeps its colors. Each name is listed once.
If you change or remove the chosen theme's file outside the app, every
window follows no later than the next time you open **Settings > Themes**.

### Follow the local Ghostty palette

When a light or dark theme slot has no explicit Rex choice, `rex-gui` follows
the local Ghostty configuration, including a compatible palette generated by
a desktop theme manager. It updates open workspaces and **Settings** when the
source changes, without importing or saving it. Each desktop running `rex-gui`
reads its own files; switching tabs, sessions or Rex hosts does not adopt a
remote desktop's palette. The client sends active terminal defaults only to
its eligible attached blocks; programs can still use explicit colors.

1. Under the config directory (`$XDG_CONFIG_HOME` when absolute, otherwise
   `~/.config`), follow reads the first readable root: `ghostty/config.ghostty`,
   then `ghostty/config`. Even an empty readable first root masks the second.
2. It reads `config-file` includes relative to the file naming them. A leading
   `~/` stands for your home directory, as in Ghostty. Each file is applied
   before its includes, in queue order; later values override earlier ones. A
   missing include prefixed with `?` is optional. Symlinks and atomic
   replacements are watched, as are missing paths that may appear later and
   directories replaced along an include's path. Omarchy's
   `config-file = ?"~/.local/state/omarchy/current/theme/ghostty.conf"` is
   followed when `omarchy-theme-set` removes that `theme` directory and renames
   the next theme into its place.
3. The last `theme` value selects a single theme for both slots, or a pair
   such as `theme = light:Paper,dark:Kiln`. Both halves of a pair are needed.
   Kiln or Paper wins over files of the same name. Following does not use
   the bundled themes: a bare name only searches
   `/usr/share/ghostty/themes`, `/usr/local/share/ghostty/themes`,
   `ghostty/themes`, then `rex-gui/themes`, with the last match winning. A
   value containing `/` is a path: a leading `~/` is your home directory,
   otherwise it is relative to the app's working directory unless absolute.
   Direct color settings in the config and includes override the selected
   theme; a config with direct colors can also stand on its own.

An explicitly selected light or dark theme wins for that slot. To follow
Ghostty again, open **Settings > Themes** and select **Following Ghostty**
at the start of the **Light Mode** or **Dark Mode** strip. The other slot
keeps its choice. The tile appears when the Ghostty configuration supplies
colors for that slot, including while **Settings** is open, and goes when
you remove them. Options that set no color by themselves, such as
`palette-generate` or an empty `background =`, do not count as colors.

Without Ghostty's colors, a slot with no explicit choice uses the theme under
**Default**, and that tile is selected. Select the tile to save that theme as
your choice. The slot then keeps it when Ghostty supplies colors. If a chosen
theme's file is missing, the slot also uses the theme under **Default** until
the file is back. A choice the strip does not list has its own tile under
**Current**, for example a dark theme you chose in Light Mode or a theme saved
as a path. The tile goes when you choose another theme for that mode.

Auto color scheme uses the window's system appearance to choose a slot; fixed
Light or Dark uses that slot and still follows its palette. Picker and editor
previews stay on top of source updates until accepted or cancelled. **Tint
with theme** mixes window chrome from the active palette; turning it off
gives neutral chrome without changing terminal colors. The extended palette
switch below also applies to followed themes.

If you remove the Ghostty configuration, or its theme and colors, the slots
that follow it change to Paper and Kiln after about two seconds. The wait
lets a theme switcher delete its colors before it writes the next ones. If
the source is invalid, `rex-gui` keeps the last complete valid pair and
watches for recovery. On a fresh start without a valid source it uses Paper
and Kiln. A missing named theme, missing selected path, broken
include, malformed recognized color or incomplete pair invalidates the
source, even when the config also sets direct colors. Reads are
bounded, and follow does not execute config commands, import fonts or write
the source. Very large theme catalogs, procfs magic links and file bind
mounts over special files are not supported.

#### Follow Noctalia

If Noctalia already themes Ghostty, select **Following Ghostty** in
**Settings > Themes** for each mode you want to follow. Otherwise, use
Noctalia's built-in **Ghostty** template. This also changes Ghostty itself.

1. Back up both Ghostty config files if they exist. Noctalia can replace
   the `theme` line in **both** files. If neither exists, create an empty
   `ghostty/config.ghostty` under your config directory.
2. In Noctalia's **Settings > Templates**, enable the built-in **Ghostty**
   template. For a file-based setup, merge these entries into
   `noctalia/config.toml`. Keep any other IDs in `builtin_ids`.

   ```toml
   [theme.templates]
   enable_builtin_templates = true
   builtin_ids = ["ghostty"]
   ```

3. Change Noctalia's `[theme].mode` between dark and light. The template
   writes `ghostty/themes/noctalia` and selects `theme = noctalia`.
   Both **Following Ghostty** tiles show `noctalia` with the same current
   colors. **Active** marks the Rex Ox mode, which can differ from
   Noctalia's. Check for direct color overrides or a second theme named
   `noctalia` under `rex-gui/themes` if the colors differ.

The terminal follows the palette. **Tint with theme** also colors the
interface. Fonts, borders and corner shapes stay local. Desktop **High
Contrast** and **Reduced Motion** still apply as described under
[Accessibility](#reduce-motion-and-change-contrast). Connecting to a host
does not select a theme. A host you grant **Remote Control** can still
request appearance changes.

To stop following in Rex Ox alone, choose an explicit theme for each mode.
To undo the shared setup, disable the template and restore your previous
`theme` lines. Noctalia removes its selection and generated file without
restoring the previous theme. If no palette remains, unpinned modes change
to Paper and Kiln after about two seconds.

These steps target the [Noctalia 5.8.0 template](https://github.com/noctalia-dev/noctalia/tree/v5.8.0/assets/templates/ghostty).
Other versions are unverified. Rex Ox has no native Noctalia dependency.

### Import and migration

**Import Theme File…** in the palette, or **Import** under **Import Theme**
in **Settings > Themes**, imports a Ghostty theme file or converts an iTerm
(`.itermcolors`) file and selects it. **Migrate theme from Ghostty config**
is a separate, one-time import: it reads both `config` and `config.ghostty`
and their `config-file` includes using its own search order. It takes the
configured theme or pair, direct colors, `font-family` and `font-size`, and
writes a copy named `Ghostty: …` or `Ghostty config` under `rex-gui/themes`.
It replaces only copies it wrote before and leaves the Ghostty configuration
alone. A config with only font settings sets the terminal font. The picker
normally shows imported themes by their original names. **Switch Appearance
Mode** turns a light window dark and a dark one light.

**Settings > Themes** has a **Use extended theme palette** switch for each
appearance. Turning it off restores xterm defaults for indexed colors 16–255
without changing the theme file, ANSI 0–15, or truecolor. In the theme
editor, you can override individual cube and grayscale colors. Turning off
**Automatically regenerate palette** freezes the current base; **Reset
Overrides** reveals that base again without changing the ANSI colors.

Choices are kept in `~/.config/rex-gui/settings.json`, or in
`$XDG_CONFIG_HOME/rex-gui/settings.json` when `XDG_CONFIG_HOME` is absolute:
`theme_dark`, `theme_light`, `font_family`, `font_size`, `cursor_trail`,
`cursor_shader` and `opacity`. Below 1 the window lets the desktop through.
A compositor that blurs behind windows, such as Hyprland's, turns it into
frosted glass; GNOME shows it unblurred. **Copy on selection** is off by
default; selections still set the primary selection for middle-click paste.
**Include idle processes in activity** is on by default. Paper and Kiln
remain the default light and dark themes. Settings are stored sparsely, so
profiles without a saved value use the current default, while saved values
take precedence.

`rex-gui` accepts settings files up to and including 1 MiB (1,048,576 bytes).
If the file is larger, `rex-gui` starts with defaults and leaves the file
untouched. Back up the file, then reduce it to valid JSON within the limit
and restart `rex-gui`. A save or migration that would exceed the limit is
refused, and the current file stays in place.

### Cursor effects

In **Settings > Terminal > Cursor**, turn on **Cursor shaders** to show an
animation when the cursor moves between cells. The switch is off by
default. Choose **Shader** there or **Change Cursor Shader** in the command
palette. You can change the effect while the switch is off. Turning it off
keeps your choice. Effects stop when **Animation style** is **Off** or the
desktop disables animations.

| **Shader** | Action value | What you see |
| --- | --- | --- |
| **Warp** (default) | `warp` | A pointed smear in the cursor color catches up with the cursor. |
| **Sweep** | `sweep` | A band with a bright leading edge crosses the gap. |
| **Comet** | `comet` | A glowing dot pulls smaller dots behind it. |
| **Blaze** | `blaze` | A strip of fire sheds sparks. |
| **Blaze (Tapered)** | `blaze_tapered` | The flame and sparks narrow to a point. |
| **Blaze (No Trail)** | `blaze_no_trail` | Sparks burst around the new cell only. |
| **Rainbow** | `rainbow` | Six bands of color follow the cursor. |
| **Gradient** | `gradient` | A two-color ribbon narrows and fades. |
| **Frozen** | `frozen` | Blue ice crystals shrink in place. |

`client.setting.terminal.cursor.shader` takes a `value` from the table.
Omit `value` to cycle in table order. The separate action
`client.setting.terminal.cursor.shaders` takes `true` or `false` as its
`value`. Omit it to toggle the switch.

### Terminal text

Under **Settings > Terminal**, you can adjust how the terminal draws text. For
variable-weight fonts, **Weight** (`font_weight`, Thin to Black, Regular by
default) adjusts the `wght` axis within its supported range. For static font
families, the **Weight** stepper is disabled and **Font style** selects from
the family's installed faces; when no named face is selected, the saved
`font_weight` matches the nearest installed face.

In **Advanced font settings**, **Bold weight** defaults to **Automatic**.
This uses the CSS `bolder` step. Choose a weight to change bold and bold
italic text without changing the base face, cell width or ANSI colors.
The menu lists installed weights for a static font and steps within a
variable font's weight range. If a saved weight (`bold_weight`, 100 to 900)
is unavailable, the renderer uses the closest weight for that style.
Choose **Automatic** to clear the override.

Under **Advanced font settings**,
**Ligatures** (`ligatures`, on by default) joins characters like `->` and
`!=` into the font's single symbols. Every glyph still starts on its own
cell, so the columns after a ligature don't move. A ligature never crosses a
change of color, style or background, and the cell under the cursor is
shaped on its own, so the character there shows as itself. **Render bold and
italic** (`render_bold_italic`: `both`, `bold`, `italic` or `neither`)
decides which of a program's bold and italic attributes are drawn in those
faces.

**Force bold and italic styles** (`synthesize`, off by default) appears
when the terminal font lacks a style. Turn it on to slant upright glyphs
or thicken strokes when **Automatic** cannot select a heavier weight.
Fallback fonts keep their own native styles. Switching to a font with all
styles hides this control without clearing your choice.

**Font smoothing** (`smoothing`, on by default) softens the edges of
terminal text. Turn it off for solid pixels. Neither setting changes the
grid, color emoji, built-in fallback icons or text in the app's controls.

The actions `client.setting.terminal.advanced_fonts.synthesize` and
`client.setting.terminal.advanced_fonts.smoothing` take a boolean `value`.
Omit `value` to toggle the setting.

**Bold text uses bright colors**, under **Settings > Terminal > Colors**
(`bold_bright`: `off`, `always`, `light_themes` or `dark_themes`, **Off** by
default), draws bold text in one of the eight standard ANSI colors in the
matching bright color. Many programs print bold text this way and expect the
terminal to brighten it. **For light themes** and **For dark themes** apply
only while the window uses its light or dark theme. Text in the default
color, a bright color, a 256-color index above 15 or a direct color keeps
its color, and bold text stays bold. A program that changes a bright color
with OSC 4 gets its own color. `rex-tui` draws through the outer terminal
and has no such setting.

**Icon style**, under **Settings > Interface** (`icon_style`: `glass`, `flat`
or `monochrome`), sets how the tiles in **Settings** and **Rex Ox Diagnostics**
are drawn: as lit glass, as one flat color, or with no color of their own and
the glyph in the text color. A theme file can tune the finish with five
optional keys, each a percentage of Glass's value from 0 to 200:
`rex-icon-gradient`, `rex-icon-rim`, `rex-icon-sheen`,
`rex-icon-sheen-height` and `rex-icon-glow`. A key the theme leaves out
takes the style's value. The theme editor shows them under **Icons**. Ghostty
doesn't know these keys, so keep them to themes in
`~/.config/rex-gui/themes`.

An SVG in `~/.config/rex-gui/glyphs` (under `$XDG_CONFIG_HOME` when it is
set) replaces a built-in glyph: `NAME-16.svg` or `NAME-20.svg` for one size,
or `NAME.svg` for both. The names are `bell`, `cloud`, `command`, `globe`,
`laptop`, `palette`, `plug`, `server`, `terminal`, `window` and `wrench`.
Only the shape counts; the tile paints it in its own ink. The sidebar draws
glyphs at 16 px and cards and sheets at 20 px, so draw an override for the
16 or 20 px grid with its edges on whole pixels, or it looks soft. A
`NAME.svg` drawn for 16 px is scaled up for the 20 px tiles. Draw letters as
paths: `<text>` and `<image>` elements are dropped. A file that doesn't
parse or draws nothing is skipped with a log line, and the glyph falls back
to `NAME.svg`, then to the built-in one. `rex-gui` reads the folder once, so
restart it after changing a file.

The app follows the desktop's light or dark appearance and gives its colors
to the session's terminals, so programs that ask for the background get the
one they're drawn on.

## Accessibility

Rex Ox gives screen readers names for some workspace controls. The
following checks used an AT-SPI inspector on X11 and GNOME Wayland with
Rex Server 1.0.1 (API r31). Pane host labels were checked separately on
X11 at r55 and GNOME Wayland at r57. The checks did not cover daily use
with a screen reader.

- The workspace toolbar names its buttons and tabs. You can activate
  **New Tab** from the accessibility tree. The tree reports which tab is
  selected, even if you focus a different tab through the tree. Run
  **Focus Toolbar Tabs** to enter the selected tab in the Above or Below
  layout. Press Left or Right to move between tabs, Enter to open a tab,
  or Escape to return to the pane without switching tabs. In the Left
  or Right layout, the action focuses **Filter Tabs** instead.
- Pane headers give the full pane title and any host label, even when the
  text doesn't fit. They name controls such as **Split Right** and
  **Close Pane**. On a single pane, **Close Pane** is present but disabled.
- The sidebar names sessions, tabs and **Filter Tabs**. A session row
  reports when it expands or collapses. In **Filter Tabs**, Up and Down
  change which result is selected without switching tabs. Enter opens
  that result.
- Each sidebar tab row has a **Close Tab** button named after the tab,
  such as "Close Tab: Lab Alpha", whether or not the pointer is over the
  row.
- The **Command Palette** names its search field and results. The field
  keeps focus as you move through the results. A disabled result such as
  **Move Tab to New Window** in a one-tab session gives a reason and does
  not run when you press Enter.
- **Settings** names its pages and the controls on **Interface**. The
  **Toolbar behavior** picker reports when it opens. The **Reset All
  Shortcuts?** dialog takes focus and names its **Cancel** and
  **Reset All** buttons. Activate **Cancel** from the tree to close it.
- The tree includes the window's **Close** button when Rex Ox draws it.
  It appeared in the workspace and **Settings** on GNOME Wayland, but
  not in the X11 check.

A screen reader can announce these workspace notices without moving
keyboard focus.

- **Copy Version Info** and **Copy Debug Info** announce the confirmation.
  Update notices are also announced.
- When you switch to another session on the same host, the app announces
  “Session switched” when the new view opens, “Session switch failed”
  for a switch error notice, or “Session switch cancelled” if you cancel
  the pending switch. This does not cover tab or host switches.
- A file transfer card announces whether an upload or download completed,
  failed, stopped after a connection change or was cancelled. A download
  can also report skipped links. An upload can report that some files may
  have changed or that the outcome is unknown. Closing a file chooser
  before starting a transfer does not announce a cancellation.

These outcome messages omit file names, paths, host names, terminal output
and server error text. The transfer confirmation still names the files
and destination. Press Ctrl+Alt+Shift+. for **Dismiss Notice**. If both a
notice and a finished transfer card are present, dismiss the notice first.
Dismissing a notice never stops a running transfer.

In private X11 and GNOME Wayland labs, Orca 50.3 requested speech for
the next tab's name when Right moved focus, before Enter selected it.
It requested “Copied version info” once per **Copy Version Info** action.
The pane received keyboard input after **Dismiss Notice** and after
the notice expired.

With Rex Server 1.0.1 (API r31), each lab recorded one AT-SPI announcement
and one Orca speech request per result for two completed session switches,
three failures, one cancellation, a completed upload and download, a
failed upload and a cancelled upload. One failure replaced another. The
synthetic server error appeared on screen. Its host name, path and program
output stayed out of the announcements and speech log. These checks used
Orca's English speech log with sound muted. They did not assess
pronunciation or interruptions.

Rex Ox does not expose terminal text, scrollback, or text selections to
screen readers. The server owns the terminal, and the desktop app cannot
verify that the output is safe to share. A terminal with screen reader
support may let you read output from
[`rex-tui`](terminal-client.md#screen-reader-review). To read a pane as
text without attaching, run `rex capture -s SESSION -b BLOCK --trim`.
Run **Copy Block ID** from the palette to get the block ID.

### Use the keyboard

Press Ctrl+Shift+P to open the **Command Palette**. Type the name of an
action, use Up or Down to choose a result, and press Enter to run it.
Press Escape to close the palette. See [Keys](#keys) for the default
shortcuts. Run **Change Shortcut** from the palette to look up a key or
record your own.

Run **Focus Tab Filter** from the palette to focus the sidebar filter.
If you use a toolbar layout, first run **Tabs on the Left** or
**Tabs on the Right** to show the sidebar.

Press the Menu key in a focused terminal to open the pane menu. This
works in the main window and in a separate pane window. A whole tab in
its own window has no pane menu.

Up and Down move between available items. Home and End move to the first
and last available items. Screen readers can follow the highlighted item.
Press Enter to choose it or Escape to return to the pane.

Use **Focus Toolbar Tabs** to reach the tabs above or below the panes.
To switch tabs directly, run **Show Next Tab** or **Show Previous Tab**.

### Reduce motion and change contrast

In GNOME, turn on **Settings > Accessibility > Seeing > Reduced Motion**
to turn off Rex Ox motion without restarting. You can also choose **Off**
under **Settings > Interface > Animation style**, or start with
`REX_GUI_MOTION=off rex-gui`. See [Motion](#motion) for how Rex Ox combines
these settings and GNOME's separate animations setting.

With motion off, copy confirmations stay still even if **Play animation
on copy** is on under **Settings > Terminal > Selection**. Notices stay
fully visible until you dismiss them or they expire.

**Known limit:** Outside GNOME, Rex Ox needs the desktop portal to report
**Reduced Motion**.

Turn on **High Contrast** in your desktop’s accessibility settings. When
your desktop reports the setting through the Settings portal, Rex Ox
makes toolbar, sidebar, **Settings**, **Command Palette**, and menu
text, borders, and focus outlines easier to see without restarting.
This also works with a fixed theme. The interface temporarily uses
high-contrast colors instead of **Tint with theme**. Your terminal theme
and program colors do not change.

To change terminal colors, choose **GitHub Light High Contrast** or
**GitHub Dark High Contrast** with **Change Theme** or in **Settings >
Themes**. Terminal programs can still set their own colors.

## Settings from the palette and keys

Setting actions are in the palette, under Keys, and each row says what Enter
does, as the Mac app's rows do. A switch reads as the change it makes, such
as **Enable Focus Follows Mouse** or **Hide Key Sequence Hints**. The toolbar
layout, pane style, pane headers and color scheme have a row per choice,
such as **Tabs on the Left** or **Compact Pane Style**, with the one in use
ticked. Other choice and input rows say Change, such as **Change Cursor
Style**, with what it is now at the row's end and a chevron: it lists the
values to choose from, or for a number or a path, takes what is typed. A
change is saved and shows at once, in every window and in an open
**Settings** window, as if it were made there.

The palette's rows follow the Mac app's order: sessions, tabs, hosts and the
window first, then the Pane group, then the Keys group. Typed matches are
grouped under Commands, Pane, Sessions and Tabs.

Each is an action under the Mac's name, so `init.lua` can bind it and
`rex do` runs it when [Remote Control](#remote-control) is allowed for that
host. The tested servers don't offer client-script actions; see
[client scripts](client-scripts.md). The `value` argument sets it
directly. Without arguments, a switch toggles and a cycling choice advances
in the advertised order and wraps. The palette and **Customize View** still
let you pick a value directly. The opacity actions are
`client.setting.interface.inactive_panes.content_opacity` and
`client.setting.interface.inactive_panes.surface_opacity`. The trackpad
gesture switch accepts both
`client.setting.interface.gestures.use_gestures` and the Mac action name
`client.setting.interface.keyboard_trackpad.use_gestures`.

`client.setting.interface.window.window_width` controls **Preserve width
when resizing sidebar**. Set `value` to `true` to keep the window width or
`false` to let the window resize. Omit `value` to toggle the setting.

Stepped number settings, including pane opacities and sidebar text size,
also take `increase` and `decrease` as whole numbers of steps. For pane
opacities, each step changes the saved value by five percentage points, up
to 100% or down to 0%. Use `reset` to return to the default. A call names
exactly one of `value`, `increase`, `decrease` and `reset`.

```lua
rex.bind("ctrl+shift+y", "client.setting.interface.panes.headers", { value = "on_hover" })
rex.bind("ctrl+shift+h", "client.setting.interface.panes.headers")    -- next choice
rex.bind("ctrl+shift+j", "client.setting.terminal.cursor.force")       -- flips it
rex.bind("ctrl+shift+u", "client.setting.terminal.typography.size")    -- asks
rex.bind("ctrl+=", "client.setting.terminal.typography.size", { increase = 1 })
rex.bind("ctrl+-", "client.setting.terminal.typography.size", { decrease = 1 })
rex.bind("ctrl+0", "client.setting.terminal.typography.size", { reset = true })
```

The four status activities,
`client.setting.notifications.activity.status_*`, take `value` to enable or
disable the status, and `dock_badge`, `notifications`, `sound`, `sound_name`
and `tabs` to set each part in the same call. With no arguments at all the
action toggles the status.
`client.setting.notifications.activity.dock_badge` controls the global badge
switch independently of those per-status options.

| Setting | `value` | Key binding with no arguments |
| --- | --- | --- |
| A switch | `true` or `false` | Toggles |
| A fixed choice that cycles | the advertised Mac value, such as `on_hover` for Show on Hover; old keys such as `hover` also work | Advances to the next choice |
| A theme, font or font style | its name | Opens the picker |
| A number | the number Settings shows: `16` for a 16 pt font, `75` for 75% | Opens the input step |
| A font weight | a number from 100 to 900, or its name such as `bold` or `Extra Light` | Opens the picker |
| **Fallback fonts** | family names as one comma-separated string, in lookup order; a JSON array is also taken, and empty restores the built-in list | Opens the input step |
| **SSH agent** | `system`, a named agent such as `1password`, or `custom` to open its editor | Opens the chooser without cycling |
| **Agent socket** | a path, or `""` for the agent in `SSH_AUTH_SOCK` | Opens the input step |
| **Startup command** | an executable and quoted arguments, or `""` for the default login shell | Opens the input step |
| **Default folder** | an absolute path, `~` or a path starting with `~/`, or `""` to clear | Runs nothing |

The Linux terminal can draw color emoji from installed bitmap and COLRv0
fonts and from COLRv1 fonts such as Fedora's Noto Color Emoji. It tries
Noto Color Emoji before Symbola by default. Add a monochrome family in
**Fallback fonts** if you prefer its emoji outlines. A character with a
text variation selector stays monochrome. A digit stays text unless it
is part of an emoji keycap.

`rex-gui` uses its bundled Symbols Nerd Font for missing private-use icons
in terminals, the Rex file browser, and tab and pane titles. Your terminal
font and **Fallback fonts** still take priority. The app draws box, block and
Powerline separator characters itself, so they always fill the line.

If a display scale makes a color drawing too expensive, the terminal can
use a lower-resolution tile at the same size and position. It tries
another glyph if the drawing still exceeds the limits at the font's
logical size, or if the color drawing uses unsupported features. These
include sweep and variable linear gradients, PostScript outlines and
paints that use the text color. Ordinary PostScript text still uses its
font's outlines.

`rex do` refuses missing arguments rather than opening a picker or input
step, including for **SSH agent**. For a stepped number supply one of
`value`, `increase`, `decrease` or `reset`.

The old `client.setting.interface.active_panes.fade` action still sets
**Off**, **Surface**, **Content** or **Surface & Content**. It applies the
stronger current fade to the chosen parts. If both opacities are 100%, it
uses the old 30% default fade. The old
`client.setting.interface.active_panes.fade_amount` action changes each
opacity that is below 100%. If neither part is faded, it has no effect.

**Settings > Terminal > Shell > Startup command** applies only to new
terminals on This Computer. The client splits the text into arguments without
evaluating shell syntax. New tabs, splits and floating panes inherit the
source terminal's directory when available. `rex do` cannot change this
setting; values supplied by a key binding or script require confirmation in
the window.

**Settings > Terminal > New Sessions > Default folder** sets the starting
folder for the first terminal in a new session on This Computer, including
when you use **New Window**. Choose a folder or enter its path if it isn't
listed. A leading `~` means your home folder. Clear the path to use the
server's default folder. If the selected folder is unavailable, the session
opens in the server's default folder and the app shows a notice. If the
folder check outlasts the time allowed for switching hosts, no session is
created and the app says so. New tabs, splits and floating panes still
inherit the source terminal's folder when available. `rex-gui -e` and
`--dir` start in their own folder instead. The setting does not change
remote sessions or `rex-tui`.

In a key binding or script, use
`client.setting.terminal.new_sessions.default_folder` with a string
`value`. **Remote Control** (`rex do`) cannot change this setting.

`client.setting.terminal.links.custom_schemes` (**Links That Open Apps**)
takes `ask`, `always` or `never` (or the older `ask_first`, `always_open` and
`never_open`). `rex do` and server scripts cannot change it. A key binding
that would select **Always Open**, explicitly or by advancing from **Ask
First**, opens the picker without saving until you choose a value.

The settings the Mac app has no action for, or doesn't have, are named in
the same way, by where they sit in **Settings**:
`client.setting.interface.window.opacity`,
`client.setting.interface.window.back_forward_buttons`,
`client.setting.interface.appearance.icon_style`,
`client.setting.interface.active_panes.glow`,
`client.setting.interface.panes.shadows`,
`client.setting.interface.panes.progress`,
`client.setting.interface.launch.reopen_last_session`,
`client.setting.notifications.activity.each_process`,
`client.setting.notifications.activity.animate_blocked`,
`client.setting.terminal.typography.weight`,
`client.setting.terminal.advanced_fonts.character_spacing_px`,
`client.setting.terminal.mouse.right_click_menu` and
`client.setting.terminal.links.handling`. `rex -C <client> actions` lists
them all with their arguments. The Mac's **Label**, **Remote Control** and
**Let agents name sessions** have no action, here or there; neither do the
shortcuts and the remote hosts.
