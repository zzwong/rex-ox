# The terminal client (rex-tui)

`rex-tui` attaches to a session on a Rex server and shows it in the terminal
you run it from, the way `tmux attach` does. This page covers launching it,
reconnecting, its keys and copy mode, the mouse, and the host terminal.
[README.md](../README.md) covers the desktop app, and
[building.md](building.md) covers installing and building.

## What the client shows

Each Rex pane is mirrored in its own libghostty terminal and drawn into a
split layout. Typing goes back to the server as key events, so Rex encodes
them for each program and its keybindings still apply.

Opening or switching to a session takes ownership of its terminals. Each
pane has one shared PTY grid, sized by its current owner. When another
client takes over, rex-tui draws that grid within the space available in
its own terminal. Resizing a client that does not own the pane leaves the
shared grid at the owner's size. In the two-client lab, leaving the session
returned ownership and sizing to the remaining client.

Tab and pane focus are shared. A paste following a click waits for confirmation
of the clicked pane instead of going to the previously focused pane. Host
bracketed pastes are limited to 1 MiB; larger pastes are refused in full, not
truncated, and input resumes after the closing marker.

Deliberate closes enter this client's Undo Close history. Press `ctrl+]`, then
uppercase `U` to restore the latest item. When the GUI restores a pane, an
attached TUI can show its live output without reattaching. See the
[Undo Close lifetime rules](#undo-close) and the
[mixed-client lab](lab.md#run-the-mixed-gui-and-tui-handoff).

## Launching and connecting

```sh
rex-tui                 # first session, or a new one named main
rex-tui work            # a session by label, ID, or ID suffix
rex-tui attach work     # require one existing session
rex-tui create work     # create a new shell session and attach to it
rex-tui attach ls       # attach to a session named ls
rex-tui ls              # list sessions
rex-tui ls --json        # list session IDs and labels for scripts
rex-tui probe           # test a Rex terminal using a temporary session
rex-tui -S rex.example.test     # replace with your Rex server's address
rex-tui --version       # version and build commit
```

`probe` creates a temporary `rex-tui-probe` session on the selected server,
writes test output and attempts to clean it up. It is not a read-only check.

`attach` checks for a full ID first, then an exact label, then an ID suffix.
If the first matching tier has more than one session, use a full ID to choose
one. A missing or ambiguous target leaves the server's sessions untouched.
`create` asks Rex to make a new session each time. Use `--` before a target
or name that starts with a dash, as in `rex-tui attach -- -work`. Use
`rex-tui -- ls` (or `-- probe`, `-- attach`, or `-- create`) to use the
original positional syntax with a command name as the target.

`ls --json` writes one JSON array in server order, followed by a newline.
Each object has two string fields, `id` (the full session ID to pass to
`attach`) and `label` (the display name). An empty server returns `[]`.
Exit status is 0 when the list is written, 1 on connection, read or
output failure, and 2 for invalid command-line arguments. Errors go
to stderr. Connection and inventory failures leave stdout empty.

`ls` writes one line per session: the label, the window count, then the
ID. A label or ID that contains a control character, a bidi formatting
character or a line or paragraph separator is written with it escaped,
as in `\u{a}` for a newline, `\u{1b}` for an escape or `\u{202e}` for a
right-to-left override, so one session stays on one line and in order.
A backslash is written as `\\`, distinguishing literal text from escapes.
The label column is padded up to 40 columns; a longer label prints in
full without widening the other rows.

`-S` takes a socket path, `unix://PATH`, or a host. With no scheme or port,
rex-tui tries HTTPS on port 443, then HTTPS on port 7297, then plain HTTP on
port 7297. It uses plain HTTP only if both ends of the socket are loopback
or both are in Tailscale address ranges, excluding 4via6. The range check
does not verify the route; carrier-grade NAT can use the same IPv4 range.
Rex does not encrypt plain HTTP. The status line shows a notice when a
session first opens over this fallback. rex-tui remembers the choice until
it exits. Reconnects and pane streams keep the chosen scheme and port.
HTTPS looks up the name again; plain HTTP keeps the original socket
address. Use `https://HOST` or `HOST:PORT` for just one HTTPS address,
`http://HOST:PORT` for plain HTTP on a network you trust, or
`ssh://[user@]host[:port][/socket]` to connect through SSH. Without `-S`, the
client uses `$REX_SERVER`, then `$REX_SOCKET`, then
`$REX_RUNTIME_DIR/server.sock` if `REX_RUNTIME_DIR` is absolute, or
`/run/user/$UID/rex/server.sock` otherwise.

### Saved hosts

Add endpoints to `$XDG_CONFIG_HOME/rex-tui/hosts.json` (or
`$HOME/.config/rex-tui/hosts.json` when `XDG_CONFIG_HOME` is unset or relative).

```json
[
  {"id": "work", "name": "Work", "address": "ssh://rex.example.test"},
  {"id": "lab", "name": "Lab", "address": "/run/user/1000/rex-lab/server.sock"}
]
```

Give each entry a unique ID and address. Saved Unix sockets need absolute paths.
The TUI reads the file each time you open the host picker. A refused address
shows **Invalid address**. Press Enter on that row to see what to fix in
`hosts.json`. Launch still uses `-S` and the usual environment and socket
defaults.

Press `ctrl+]` then `g`, or `g` from the session list. Select a host and then
an existing session using the arrow keys and Enter. If a host is unavailable
or incompatible, press `r` to retry listing its sessions or Escape to go back.
A failed or canceled switch leaves your current session open. Saved bare
hosts use the same order as `-S`: HTTPS on 443, HTTPS on 7297, then plain
HTTP on 7297 only when both socket addresses are loopback or both are in
Tailscale ranges (not 4via6). The picker shows the transport beside the
current host when it uses port 7297. A bare host and `http://HOST:7297`
remain separate entries.

SSH uses the host keys already trusted by OpenSSH. Verify unknown or changed
keys through OpenSSH before reconnecting.

## Review links and files from Rex

With Rex API r25 or newer, run `rex open URL` from a pane in the current Rex
session. When the status line shows a link request, press `ctrl+] b` to
review the full URL. Press `c` to copy it or Escape to decline. If the full
URL does not fit, resize the terminal before copying. Rex must accept the
reply before the request expires.

The Rex server receives the command, rex-tui asks you, and the outer
terminal receives the copy through OSC 52 after Rex accepts your reply.
On a local desktop all three can run on one machine. Over SSH, rex-tui can
run on a headless machine, Rex can run on a third machine, and the clipboard
belongs to the terminal displaying rex-tui. The terminal and any multiplexer
in between must allow OSC 52 clipboard writes. The status line confirms the
handoff to the terminal because OSC 52 writes have no clipboard acknowledgment.

The request accepts HTTP(S) URLs up to 2,048 bytes, with ASCII input
(use percent-encoding in paths and punycode for internationalized hostnames).
The TUI declines URL credentials, other schemes and wildcard addresses.
It offers a forward for `localhost`, literal IPv4 loopback addresses and
`[::1]`. `localhost` dials `127.0.0.1` on Rex. Use `[::1]` for an IPv6-only
service. Other localhost names and abbreviated IPv4 addresses are declined.

The isolated r27 checks pasted the reviewed URL back from the desktop
clipboard in Alacritty on X11. A headless OpenSSH session sent the same URL
once to the outer PTY, with no OSC 52 write for declined, unsupported or
expired requests. That headless check observed the terminal bytes.

### Forward a loopback URL

When `rex open` requests a loopback URL, press `ctrl+] b` to review the URL
and the address on Rex. Press `f` to forward it or Escape to decline. After
Rex accepts the reply, the **local forwards** list shows the HTTP(S) endpoint
on `127.0.0.1` with a free port on the machine running rex-tui. Press `c` on
that row to copy the rewritten URL, including its path, query and fragment.
rex-tui leaves the choice of browser or HTTP client to you. The destination
service sees the rewritten URL's authority from your HTTP client, so HTTPS
and services that require a specific host name may need separate setup.

On a desktop PTY running rex-tui locally, the copied URL reaches the local
listener directly. If rex-tui runs on a headless SSH host, the local listener
is on that host. To use the copied URL from the machine displaying your
terminal, set up a separate SSH forward to that listener using the same
local port or adjust the copied URL to match your SSH port. OSC 52 only
copies the text. It does not forward the connection to your machine.

Press Enter on the forward to stop it. To find it again after closing the
picker, press `ctrl+] f` and then Tab. The forward also ends when rex-tui
disconnects, changes session or host, or exits. If the request expires
while Rex is starting the tunnel, rex-tui releases the listener and closes
the tunnel after Rex confirms its block ID.

The isolated r27 PTY lab reached separate IPv4 and IPv6 HTTP fixtures. In
a headless OpenSSH session, the outer terminal received the rewritten URL
and a separate SSH forward reached the fixture from the outer machine.

### Save a server file

Run `rex open FILE` from a pane to request a download. Press `ctrl+] b` to
see the server file URL and the destination under Downloads, then press `s`
after the full review appears or Escape to decline. Downloads uses
`XDG_DOWNLOAD_DIR` when configured and defaults to `$HOME/Downloads` on
the machine running rex-tui. In a headless SSH session that can be the SSH
host even when the outer terminal and the Rex server are elsewhere.

This flow accepts a single regular file per request, with an absolute UTF-8
server path and a 100 MiB limit. Use the manual download command for folders
or another destination. Rex must acknowledge the reply before rex-tui
publishes the file. If the local name exists, the saved file gets a numbered
name. Saved files have no execute permission. The file stays on the machine
running rex-tui and no browser, viewer or shell command is launched.

The r27 lab exercised file review and download in Alacritty on X11 and
over a headless SSH connection with separate homes for Rex, rex-tui and
the outer terminal. The download went to the rex-tui home.

## Reconnect and floating panes

If the connection drops, such as when the laptop sleeps or changes networks,
the status line turns red and the client reconnects on its own. If the server
accepts the resume token, it continues the same client. Otherwise the client
attaches again and takes its terminals back. Panes resume their output where
it stopped. The client detaches if a local socket stays unreachable for about
a minute.

Floating panes cover the panes behind them, even when they fill the window.
The frame shows as much of the pane label as fits in its top edge. If the
frame leaves no room for pane content, only the frame is shown.

Press `ctrl+] F` to open a floating shell in the current window. Press
`ctrl+] O` to focus the front float from a tile or cycle through floats,
raising the selected float to the front. For the focused float, `ctrl+] m`
lets you move it with the arrows or resize its right and bottom edges
with Shift+arrows. Each key changes one cell when there is room, and the
next step waits for Rex's layout. Press Enter or Escape when done.
`ctrl+] x` closes the focused pane, including a floating shell.

With Rex API r20, focusing a float shows the unzoomed tiles behind it.
The tiled zoom returns when focus returns to the zoomed tile. API r21 and
later show the zoomed tile behind the float.

## Prefix keys

The default local prefix is `ctrl+]`. Press it, then `?` to open **Local
commands**. Type to filter by command title, ID, or key. Use Up and Down to
select a result, Enter to run it, and Escape to close. The menu shows your
active bindings, including the current prefix in its title.

Rex processes ordinary pane keys with the server's `init.lua` bindings.
rex-tui consumes the prefix and the next key locally, even if that key has
no command. Escape cancels a pending prefix. Press the prefix twice to
send one copy of it through the normal pane input path.

| Command ID | Default key after the prefix | Action |
| --- | --- | --- |
| `detach` | `q`, `d` | Detach |
| `focus-left`, `focus-down`, `focus-up`, `focus-right` | Arrows, `h` `j` `k` `l` | Focus the pane in that direction |
| `resize-left`, `resize-down`, `resize-up`, `resize-right` | Shift+arrows, `H` `J` `K` `L` | Move a divider next to the focused tiled pane |
| `next-pane` | `o` | Focus the next pane |
| `history-back`, `history-forward` | `<`, `>` | Go back or forward through pane visits across tabs and sessions |
| `next-window`, `previous-window` | `n`, `p` | Go to the next or previous window |
| `window-1` through `window-9` | `1` through `9` | Go to that window |
| `new-window` | `c` | Open a new window |
| `new-float` | `F` | Open a floating shell |
| `focus-float` | `O` | Focus and raise a float |
| `adjust-float` | `m` | Move or resize the focused float |
| `swap-panes` | `w` | Swap the focused tiled pane with another pane in the current window |
| `move-pane` | `M` | Move the focused tiled pane beside a pane in this or another window |
| `balance-splits` | `B` | Balance the tiled splits in the current window |
| `name-window` | `,` | Name the window. Clear the name to restore the automatic name. |
| `name-session` | `$` | Name the session |
| `sessions` | `s` | List sessions. Press `/` there to find a session, window or pane, or `n` to make a session |
| `hosts` | `g` | List saved hosts |
| `activity` | `a` | Find program activity on the current host |
| `listeners` | `f` | Inspect TCP listeners in the focused pane and manage local forwards |
| `script-question` | `i` | Open the waiting script question |
| `split-right` | `\|`, `%` | Split right |
| `split-down` | `-`, `"` | Split down |
| `zoom` | `z` | Zoom the focused pane or restore the layout |
| `close-pane` | `x` | Close the focused pane |
| `close-window` | `X` | Close the active window |
| `close-session` | `S` | Confirm closing the attached session |
| `undo-close` | `U` | Undo Close |
| `copy-mode` | `[` | Enter keyboard copy mode |
| `program-resume` | `r` | Inspect the focused pane’s Program Resume records |
| `upload`, `download` | `u`, `D` | Upload to or download from the Rex server |
| `transfer-status` | `t` | Show the current transfer or its last result |
| `review-link` | `b` | Review a pending link or file request |
| `help` | `?` | Open local command help |
| `send-prefix` | The prefix again | Send one copy of the prefix |

New windows, splits, and floats start in the focused shell’s working directory
when Rex can report it, or in the default directory otherwise.

### Customize prefix keys

Create `$XDG_CONFIG_HOME/rex-tui/keys.json`, or `~/.config/rex-tui/keys.json`
when `XDG_CONFIG_HOME` is unset or relative. rex-tui reads it when you launch
an interactive session. A missing file uses the defaults. This configuration
changes the prefix, help, window naming, and detach keys.

```json
{
  "prefix": "ctrl+a",
  "bindings": {
    "help": ["/"],
    "name-window": ["N"],
    "detach": ["q", "e"]
  }
}
```

Either field can be omitted. Each listed command replaces all of its default
keys with the given nonempty list. Keys must be unique after the overrides
are applied. Use one printable ASCII character other than space, or one of
`left`, `down`, `up`, `right`, optionally with `shift+`. Use the resulting character for shifted letters and punctuation,
such as `D` or `?`. The prefix accepts `ctrl+a` through `ctrl+z` except
`ctrl+h`, `ctrl+i`, `ctrl+j`, and `ctrl+m`, which can collide with
Backspace, Tab, or Enter on legacy terminals. It also accepts `ctrl+]` and
`ctrl+\` (write the latter as `"ctrl+\\"` in JSON). Double-prefix always sends
the configured prefix, so `send-prefix` has no override. Invalid files stop
interactive launch with the file path and the reason.

This file belongs to rex-tui. GUI shortcuts, tmux configuration, and the
server keymap have their own settings.

Back follows the pane visits Rex recorded for your identity on the current
server, including visits from another client. Forward retraces the current
walk, which caches up to 32 confirmed places including the current pane.
Choosing a pane, window, or session, or reconnecting, starts a new walk.
Wait for the destination to appear before typing into it.

Split Right needs at least three columns and Split Down needs at least three
rows in the focused pane, measured at its unzoomed size. This leaves one cell
for each pane and one for the divider.

Keyboard resize moves the divider on the focused pane’s edge in the direction
you press. If that edge has no divider, it moves the divider on the opposite
edge. Each step moves about 5% of that split, rounded to at least one cell.
Resize applies to tiled panes in the unzoomed layout.

### Undo Close

Undo Close asks Rex to reopen the most recent item this client closed. Rex
keeps it briefly, with its running programs. After confirming a session
close, you can undo it from the closed-session screen or press `ctrl+]`
then `s` to pick another session. Switching away from a session releases
its pane and window undo history when the client detaches. Rex can also
discard previously held panes when closing an already empty session.

## Find a session, window or pane

Press `ctrl+]` then `s` to open the session list. Move with the arrow keys
or `j` and `k`, then press Enter to switch. You can also press a numbered
shortcut to switch directly. Press `n` for a new session, `g` for saved
hosts, or Tab for Activity.

Press `/` in the list to search the current host. Type part of a session,
window or pane label, a pane's running program name, or an ID. Search
ignores case, and space-separated words can match different parts of a
row. Each result shows its kind, parent labels and, where space allows,
the end of its ID. An asterisk marks the targets you're currently viewing.
Use the arrow keys to move `>` to the exact row and press Enter to open it.
Escape returns to the session list. Press Escape again to go back to the
terminal.

The search opens with the sessions and the windows and panes already in
your view. Typing a query looks up other sessions and program names as
results arrive. It starts terminal streams only for the window it opens.
If a highlighted target disappears, use the arrows or change the query to
select another result.

## Activity picker

Press `ctrl+]` then `a`, or press Tab in the session list. Activity lists
panes with reported status in priority order: blocked, error, working, and
done. Each row shows its session, window and pane ID suffix. An asterisk
marks rows in the attached session. Use the arrow keys to move the `>` to
a row, Enter to open its pane, or Escape to close the picker. Type to filter by
state, session, window, program, message or ID.

The picker reads activity from the current host while open. It checks up to
64 sessions and 256 terminal panes, starting with your attached session, and
marks partial results. It reads status from the server's control connection
and opens terminal streams when you go to a pane. A closed pane disappears
from the picker. If the highlighted pane closes, use the arrow keys or
change the filter to pick another one.

## Port forwarding

Press `ctrl+]` then `f` to see the focused pane’s TCP listener addresses, ports,
and process names when Rex reports them. Use Up and Down to select a listener,
then Enter to forward it. The TUI rechecks the selected listener and pane before
creating the tunnel. If the listener has changed, reopen the picker to see a
fresh list. Wildcard addresses dial loopback on Rex’s machine using the same
address family as the listener.

The **local forwards** list shows the actual loopback endpoint on the machine
running `rex-tui`. The TUI tries the server port locally and uses a free port if
it is occupied. If you run `rex-tui` inside an outer SSH session, use a separate
SSH forward to reach that endpoint from your own machine.

Tab switches between listeners and local forwards. Select a local forward and
press Enter to stop it. Escape closes the picker and cancels a start still in
progress. Confirmed forwards stay open when you dismiss the picker. They end
when the TUI disconnects, changes session or host, or exits.

## Script questions

When a script on the attached server calls `rex.ui.input` or `rex.ui.pick`,
the status line shows **Script question**. Press `ctrl+]` then `i` to open it.
Enter submits and Escape cancels. Use Up and Down to move through choices,
Space to toggle a choice in a multi-select list, or choose **Other answer**
when the script allows free text. Typed and pasted text is masked. Backspace
removes the last character and Ctrl+U clears the field, including any initial
value. Keys and pastes are local while the question is open.

A pick lists up to 2,000 items and scrolls ten rows at a time. Use a known icon
name, such as `folder`, to draw a one-cell symbol beside the item's title.
The icon column stays one cell wide even where the terminal treats
ambiguous-width characters as double. An item without an icon leaves that
cell blank so the titles stay aligned.

No qualified Rex server (r20 to r30) sends unknown item icon names. Rex Server
1.0.1, preview.25, snapshot.2683, and snapshot.2742 all leave those names out,
so the row stays selectable without an icon or a warning. If a server sends an
unknown name, rex-tui leaves the cell blank, adds **Icons omitted** to the
question's title, and shows the first affected item, its icon name, and a
count of any other affected items when the question opens.

A multiple-select question names how many rows are ticked beside the confirm
label, such as `Enter Stage 3`, and leaves the label bare when nothing is ticked.
A long label is cut to leave room for the count. An empty list opens like any
other question, says it has no items, and cancels with Escape; with **Other
answer** the field still takes a typed answer.

A question stays available until its deadline or until the server withdraws
it. Switching sessions cancels it. If an open question ends on its own or
the connection changes, press Escape to return to the pane. rex-tui handles
one waiting or open question at a time.

This Computer's socket can ask by default. To grant permission to a different
endpoint, add its `-S` address to
`$XDG_CONFIG_HOME/rex-tui/script-questions.json` and launch rex-tui again.
When `XDG_CONFIG_HOME` is unset or relative, use
`$HOME/.config/rex-tui/script-questions.json` instead. Use an absolute path
for a Unix socket. For example, this
permits only the listed endpoint.

```json
{
  "local_allow_script_questions": false,
  "allowed_hosts": ["https://rex.example.test:8443"]
}
```

## File transfers

Use `ctrl+]` then `u` to upload or uppercase `D` to download. Enter one
file or folder per transfer. Local paths are absolute paths on the machine running
`rex-tui`. If you run rex-tui inside an SSH login, those paths are on the
login host. The other path belongs to the Rex server. Enter literal paths
without shell quoting or expansion. On the server, a relative path uses
the original pane's shell directory. For an upload, leaving the server
folder blank uses that directory.

Review both paths and press `y` to start. Uploads refuse conflicts shown
in the server listing. Rex can replace broken links omitted by that listing
or replace files and merge folders created after the check. Downloads
keep an existing local entry and give the new copy a numbered name.

The terminal remains usable during a transfer. Use `ctrl+]` then `t` to
see progress and results or press `x` there to cancel before the final
write. Finish or cancel the transfer before detaching or switching sessions.
An unconfirmed upload may have reached its destination.
Check the server before trying again.

Transfers need Rex API r23 or newer and the server's filesystem creator.
Each transfer is limited to 100 MiB of content and 4,096 entries.

## Rearrange tiled panes

Press `ctrl+] w` to swap or `ctrl+] M` to move the focused tiled pane.
Type a pane label, window label or ID to filter the targets. Each row shows
the window number and the pane ID suffix so you can distinguish duplicate
names. Use Up and Down to select, Enter to confirm, or Escape to cancel.
For a move, Tab cycles through right, below, left and above. To move to
another window, choose the pane you want to split in that window.

A swap keeps the existing split ratios. A move makes an equal split
beside the target and keeps the moved pane's running program. Focus
follows the pane. Use `ctrl+] B` to give panes in each row or column equal
shares. Restore the layout before rearranging panes in a zoomed window.

## Keyboard copy mode

Press `ctrl+]` then `[` to move through the focused pane without sending keys
to its program. With the kitty keyboard protocol, `ctrl+shift+space` then `[`
also works, the same leader sequence as rex-gui. Older terminal protocols
send `ctrl+shift+space` as `ctrl+space` (a NUL), losing Shift; `ctrl+]` is
the portable prefix instead. rex-gui has no separate default Copy Mode
shortcut; the Mac's `shift+cmd+c` is not the Linux default.

The status line shows COPY, the selection shape, a count or character find in
progress, or the `/` or `?` search prompt. Search matches are yellow, the
current match cyan, and the copy cursor magenta (both cells of a wide
character). A count such as `5k` repeats a motion.

| Keys | Do |
| --- | --- |
| `h j k l`, arrows | Move a character or row |
| `w b e`, `W B E` | Next word, previous word, end of word; capitals use space-delimited words |
| `0 ^ $`, home, end | Start of line, first nonblank, end of line |
| `{ }`, `H M L` | Previous/next paragraph; top/middle/bottom of view |
| `ctrl+u ctrl+d`, `ctrl+b ctrl+f`, page up/down | Half page; full page |
| `ctrl+y ctrl+e`, `g G` | Scroll a row; top/bottom of history |
| `/ ?`, enter, `n N` | Search forward/backward, run search, repeat/reverse; wrap at the ends |
| `f F t T`, `; ,` | Find/till a character forward/backward; repeat/reverse |
| `v`, `V`, `ctrl+v`, `o` | Select characters, lines, a rectangle; swap ends |
| `y`, enter, `D` | Yank selection, or yank to end of line, and exit |
| escape, `q`, `ctrl+c` | Exit; in the search prompt, escape or `ctrl+c` only cancels the prompt |

Wrapped rows form one line for `0`, `^`, `$`, `D`, and character finds. Yank
uses the same clipboard path as mouse selection, including OSC 52 to the host
terminal. Exiting clears the selection and restores the entry view (or
follows the live screen if entry was live). The alternate screen can be
copied, but cannot expose the primary screen's history. A screen change,
terminal replacement, or focus change ends copy mode. Mouse input is ignored
in copy mode; bracketed paste adds its first line to an open search prompt and
otherwise does nothing.

Like the client's prefix commands, copy mode is local: all its keys,
including unknown keys, are consumed before `client.key`, so server
`init.lua` bindings do not override them. Outside copy mode, keys still go
through the server's bindings as before. rex-tui does not register desktop
copy-mode actions or load rex-gui's shortcut settings.

## Mouse and scrollback

The mouse works without the prefix:

| Do | Gets |
| --- | --- |
| Click a pane | Focus it |
| Click a window tab | Go to that window |
| Click the session name | List sessions |
| Drag a border | Resize the split |
| Drag in a pane | Select text; letting go copies it. Past the top or bottom, the pane scrolls |
| Double-click, triple-click | Select a word or a line, and copy it |
| Wheel | Scroll the pane's history, or pass the wheel to a program that wants it |
| `shift+PgUp`, `shift+PgDn` | Scroll the focused pane a page |

Scrolling moves only this client's view, and a badge at the pane's bottom
right shows how far back it is. Typing returns to the bottom.

A selection stays on its text while new output scrolls it. The pointer can't
go above the screen, so in a pane at the top of the screen, dragging onto its
first row scrolls it.

A program that turns on mouse reporting, such as vim with `mouse=a` or htop,
gets clicks and the wheel instead. Hold shift to select text in it anyway, if
the host terminal passes shift-clicks through. Full-screen programs without
mouse reporting, such as less, get the wheel as arrow keys.

## Notifications, colours and input

A window without a name of its own shows the title of the program in its
focused pane. A `!` on a window tab means a program there rang the bell, and
desktop notifications that programs send (OSC 9 and 777) go to `notify-send`.

Panes use the host terminal's colors. At startup the client asks the host
terminal for its default colors and its 16 ANSI colors and gives them to each
terminal it owns. A program that asks for the background, as editors do to
choose light or dark colors, then gets the host's. Palette colors reach the
host terminal as palette indices, so they show in its theme. A host terminal
that doesn't answer leaves Rex's built-in colors in place.

The client asks again when the host terminal reports a switch between light
and dark (mode 2031), and when it regains focus. A script question does not
pause color updates. A theme changed in a terminal without mode 2031 reaches
the panes when you come back to it, if the terminal reports focus and answers
color queries.

The client asks the outer terminal about synchronized output (DEC mode 2026)
at startup. When the terminal reports that the mode is supported and off,
rex-tui brackets updates of up to 4 KiB so the host can show each update
once it is complete. Larger updates and terminals without that reply use
ordinary output. Ghostty 1.4.0+omarchy.1, Alacritty 0.17.0, and foot 1.28.0
answered the query and drew bracketed updates in the lab.

With a host terminal that speaks the kitty keyboard protocol, such as Ghostty,
kitty, foot or WezTerm, each key reaches Rex as the physical key it is, with
the text it typed, so any keyboard layout works the way it does in the Mac
app. Other terminals report only the character, which the client maps to the
key that types it on a US keyboard. The text still types, and bindings such
as ctrl+n still match, since they go by character. The client also accepts
xterm's `modifyOtherKeys` reports, including modified Enter and Tab, when the
host terminal uses that encoding.

When the host reports press, repeat, and release events, repeats and releases
follow their press to the same pane, even after focus moves. Keys consumed by
rex-tui commands and panels stay local. A reconnect ends the pairing for keys
that were already held.

Copies go to the clipboard two ways: OSC 52 to the terminal showing the
client, which works over SSH, and `wl-copy` when the client runs in a Wayland
session. A program can copy with OSC 52 from the focused pane on screen,
while the pane has input focus. rex-tui pauses program copies after the
outer terminal reports focus loss and resumes them after it reports focus
gain. If the outer terminal or a multiplexer sends no focus reports,
rex-tui can check pane focus only. Program copies are limited to 16 MiB.

## Outer-terminal checks

In a direct Ghostty session, rex-tui preserves OSC 8 hyperlinks to validated
HTTP and HTTPS URLs. In the Ghostty 1.4.0 Wayland lab at r27, Ctrl+Shift
while hovering displayed the URL and Ctrl+Shift+click handed it to the
desktop. The URL updated when the pane changed the target under the same label.
Targets with credentials, control bytes, invalid syntax, loopback or wildcard
addresses, or more than 2,048 bytes display as plain labels. Other URL
schemes, other terminals and nested tmux or screen also display plain labels.

### X11 and PTY matrix

These are lab observations, not a promise that every feature works on every
terminal. The X11 checks used real terminals on Xvfb with injected keyboard
and pointer events. A recording PTY captured both directions. The pane
fixture independently logged the input bytes and its actual grid size.

| Host path | Version and `TERM` seen by rex-tui | Rex API | Observed |
| --- | --- | --- | --- |
| Ghostty, direct X11 | 1.4.0-1.fc44, `xterm-ghostty` | r20, r24, r30 | Kitty flags `0` before attach, `31` while attached. Modified keys, US/German key positions, paste, resize, red and wide text, click and wheel, drag selection and pane OSC 52 reached the X11 clipboard, Ctrl-Z reached the pane, suspend/resume and detach restored the outer shell. |
| Ghostty → tmux | 1.4.0-1.fc44 / 3.8, `tmux-256color` | r27 | No Kitty reply or flag push. Legacy keys, paste, resize, red and wide text, click and wheel, drag selection, Ctrl-Z, suspend/resume and detach. tmux did not pass clipboard writes to X11 with default settings. |
| Ghostty → tmux → tmux | 1.4.0-1.fc44 / 3.8 / 3.8, `tmux-256color` | r25 | Same legacy input and clipboard limits as one tmux layer. Paste, resize, red and wide text, click and wheel, drag selection, Ctrl-Z, suspend/resume and detach. |
| Ptyxis on Xvfb | 50.1-2.fc44, `TERM` not observed | Not checked | The window opened, but Ptyxis could not start a shell without a systemd user scope. |
| Synthetic PTY | Lab legacy, color and Kitty profiles; not real terminals | r20, r24, r25, r27; r30 for paste, style and link bytes | Visible grid and target checks, session switch, split, copy mode, reconnect, mode restoration, and Kitty repeat/release routing. The r30 style fixture checks emitted bytes, not how another terminal draws them. |

The five input and resize runs used snapshot.2683 at r20 and r25,
preview.25 at r24, snapshot.2742 at r27, and stable 1.0.1 at its default
r30. Each socket selected the revision in the table. Bracketed paste reached
the pane with both delimiters. The pane resized from 90×24 to 77×19 direct,
90×23 to 77×18 under one tmux and 90×22 to 77×17 under two. Each run
attached, restored the same outer termios after `SIGTSTP` and detach,
accepted a new key after `fg`, and left the session running. Under the
synthetic legacy profile at r20 and r30, a paste one byte over 1 MiB was
refused in full. The pane received only the next paste, sent in pieces,
and the following key.

Direct Ghostty sent `CSI 122::121;;122 u` for `z` at the US `y` position
on the German layout. The pane received the same bytes. Ghostty sent a
series of press events and then one release for a held `a` in X11, not
repeat events. tmux sent a bare `CR` for Ctrl+Enter and `0x1a` for Ctrl-Z;
direct Ghostty sent `CSI 13;5 u` and `CSI 122;5 u` plus releases. Ghostty's
default Ctrl+Enter binding toggles fullscreen and was disabled for the lab.
Under tmux, a drag-selection copy reached tmux as an OSC 52 write, but the
X11 clipboard stayed unchanged with tmux's default settings. All three paths answered the synchronized-output
query as supported and reset and supplied the configured foreground
`#e5e5e5` and background `#252932` at startup and on resume.

On Ghostty at r30, the lab's isolated desktop settings portal signaled a
switch from Builtin Dark to Builtin Light while a script question stayed
open. Ghostty sent `CSI ? 997 ; 2 n` without a focus change. The client
asked the host again, and after the question closed the pane reported
`#ffffff`. A separate check with a color set directly in the host and an
explicit scheme query changed the pane's reply from `#252932` to `#334455`.
These checks do not cover live notifications in tmux or other hosts.

Kitty, WezTerm, foot, Alacritty and xterm were not available for this matrix.
The earlier results below still apply to the recorded versions. Physical
keyboards, other layouts and IMEs, laptop checks and SSH were not tested in
this matrix.

### Earlier host checks

The first qualification slice used an isolated X11 lab and Rex
snapshot.2819 pinned to API r27. In Ghostty and Alacritty, the client attached
to a lab session, typed an ASCII shell command, displayed its result, and detached
with `ctrl+] d`; the session remained on the server.

| Host | Version | `TERM` | Observed |
| --- | --- | --- | --- |
| Ghostty | 1.4.0+omarchy.1 | `xterm-ghostty` | Attach, ASCII input, resize, red and wide-cell display, keyboard flags, pane mouse click, pane OSC 52, detach |
| Alacritty | 0.17.0 (94e7c887) | `alacritty` | Attach, ASCII input and output, keyboard flags, detach |
| foot | 1.28.0 | `foot` | Attach, ASCII input, clipboard paste, rex-tui mouse selection, red and wide-cell display, detach |
| Kitty | 0.51.1 | `xterm-kitty` | Attach, ASCII input, paste, resize, wide-cell display, keyboard flags, pane mouse click, pane OSC 52, color re-query, suspend and detach |
| WezTerm | 20240203-110809-5046fc22 | `xterm-256color` | Attach, ASCII input, paste, resize, wide-cell display, keyboard flags, pane mouse click, pane OSC 52, color re-query, suspend and detach |
| Ghostty + tmux | 1.4.0+omarchy.1 + 3.8 | `tmux-256color` | Attach, ASCII input and output, red and wide-cell display, detach; UTF-8 locale |
| Synthetic PTY, legacy reply | lab grid fixture | fixture | Attach, ASCII input and visible grid, detach and tracked mode restoration |
| Synthetic PTY, color replies | lab grid fixture | fixture | Bracketed paste, wide-cell output, resize, detach and tracked mode restoration |

The first two real-host slices did not capture startup replies or negotiated
keyboard flags. The synthetic PTY responds to device attributes and is not a
real terminal.
The lab's `tui` command with `--host legacy` and `--grid-bin` reproduces the
synthetic check; see [the PTY lab](lab.md#rex-tui-under-a-pty).

A second slice used snapshot.2819 at r27. On Ghostty, resizing the window
changed the pane's `stty size` from 24 rows by 78 columns to 15 by 58;
a red ANSI sample and a two-column character were visible. On foot under
headless GNOME Wayland, a clipboard paste reached the shell, and dragging
across its output used rex-tui's mouse selection to copy text to the lab
clipboard. A pane's OSC 52 write also reached that clipboard. The client also
uses `wl-copy` on Wayland, so the observed result can come from either path.
In tmux, the same red and wide output was visible with `LANG=C.UTF-8`.
These real-host checks did not capture negotiation flags. The synthetic
color fixture repeats paste, wide output, resize and restoration on preview.25
at r24 and snapshot.2819 at r20, r25 and r27. It supplies color replies;
it does not establish a real terminal's color-query behavior. With a fresh
single-pane lab session named s1 and the grid helper built as described in
[the PTY lab](lab.md#rex-tui-under-a-pty), replay it with a synthetic paste
file. Set the client API cap for the server under test (r27 in this example).
The pane has one fewer row than the host terminal because of the status line.

```sh
paste_file="$(lab path)/qualification-paste.txt"
printf 'printf "PASTE-%%s\\n" OK' > "$paste_file"
lab tui --bin target/debug/rex-tui --grid-bin target/debug/examples/lab_grid \
    --host color --session s1 --api-revision 27 --size 120x40 --out qualification \
    'wait-grid:lab$' "paste:$paste_file" 'key:enter' 'wait-grid:PASTE-OK' \
    'text:printf "\\033[2J\\033[H界%s\\n" OK\r' 'wait-cell:0,0:界' 'wait-cell:2,0:OK' \
    'text:printf "BEFORE-%s\\n" "$(stty size)"\r' 'wait-grid:BEFORE-39 120' \
    'resize:80x24' \
    'text:for n in {1..100}; do size=$(stty size); [ "$size" = "23 80" ] && break; sleep 0.05; done; printf "AFTER-%s\\n" "$size"\r' \
    'wait-grid:AFTER-23 80' detach restored
```

A third slice used snapshot.2819 at r27 in an isolated X11 lab. A `script`
PTY between each host and rex-tui recorded both directions. Ghostty and
Alacritty each answered the initial Kitty keyboard query with `CSI ? 0 u`;
the client sent `CSI > 29 u`, and a second query while attached returned
`CSI ? 29 u`. This establishes the selected flags, not the behavior of every
key or layout. Both hosts also answered the synchronized-output query as
supported and reset (`CSI ? 2026 ; 2 $ y`).

In Ghostty, a synthetic pane program enabled mouse modes 1000 and 1006 and
read its input in raw mode. One left click at pane cell 26,5 delivered
`ESC [ < 0 ; 26 ; 5 M` followed by `ESC [ < 0 ; 26 ; 5 m` to the program.
A pane OSC 52 write containing `QUAL7-OSC52-OK` appeared in the client-to-host
trace and in the X11 clipboard. The client ran with `XDG_SESSION_TYPE=x11`
and no Wayland display, isolating the terminal OSC 52 path from `wl-copy`.
These checks cover a click and a write in Ghostty, not drags, wheel events,
clipboard reads, other panes or other host terminals.

A further slice used snapshot.2819 at r27 and recorded both sides of a
`script` PTY between the client and each host. The initial OSC 10 and 11
queries were `ESC ] 10 ; ? ESC \` and `ESC ] 11 ; ? ESC \`. Replies were:

| Host and path | `TERM` | OSC 10 reply | OSC 11 reply | Keyboard negotiation |
| --- | --- | --- | --- | --- |
| Alacritty 0.17.0 (94e7c887), X11 | `alacritty` | `rgb:d8d8/d8d8/d8d8` | `rgb:1818/1818/1818` | `CSI ? 0 u`, then client requested `CSI > 31 u` |
| Ghostty 1.4.0+omarchy.1, X11 | `xterm-ghostty` | `rgb:ffff/ffff/ffff` | `rgb:2828/2c2c/3434` | `CSI ? 0 u`, then client requested `CSI > 31 u` |
| foot 1.28.0, GNOME Wayland | `foot` | `rgb:ffff/ffff/ffff` | `rgb:2424/2424/2424` | `CSI ? 0 u`, then client requested `CSI > 31 u` |
| foot 1.28.0 + tmux 3.8, GNOME Wayland | `tmux-256color` | `rgb:ffff/ffff/ffff` | `rgb:2424/2424/2424` | No Kitty reply or flag request observed |

Color replies were OSC strings terminated by `ESC \`; the values are the
lab hosts' configured colors, not defaults promised by the terminals. The
flag request is recorded, but this slice did not query the active flags after
it. When rex-tui ran as the first command in a fresh tmux session, startup
color replies varied across runs. The client still attached when neither
reply arrived.

In foot, rex-tui received `SIGTSTP`, restored the shell, and resumed
with `fg`. While stopped, the shell set OSC 10 to `#112233`
and OSC 11 to `#334455`. After resume the client queried again and received
`rgb:1111/2222/3333` and `rgb:3333/4444/5555`; a fresh shell command reached
the pane. This checks changed colors across suspend, not a live host theme
change notification. It did not test Ctrl-Z or suspend in the other hosts.

A separate foot run used OpenSSH 10.6p1 through a user-level daemon on
loopback, with a disposable key and a PTY, to run rex-tui on the same machine
against the isolated server socket. ASCII input, output and detach worked;
the session remained available. Its OSC replies and keyboard request matched
the direct foot run. This checks a terminal SSH hop, not a remote machine or
rex-tui's `ssh://` server transport.

A Kitty and WezTerm slice used isolated X11 labs on preview.25 at r24 and
snapshot.2819 at r27. Both attached, accepted ASCII shell input and detached
at r24; the session remained on the server. The following additional checks
used r27. A `script` PTY recorded host bytes in both directions. Kitty used
its default configuration; WezTerm used software rendering and
`enable_kitty_keyboard = true`. The Kitty query `CSI ? u` received `CSI ? 0 u`,
the client requested `CSI > 31 u`, and a second query received `CSI ? 31 u`.
WezTerm with that option gave the same three responses. With the option unset
at r24, WezTerm sent no Kitty reply and the client sent no flag request;
ASCII input and detach still worked.

The initial OSC 10/11 replies were `rgb:dddd/dddd/dddd` and
`rgb:0000/0000/0000` in Kitty, and `rgb:b2b2/b2b2/b2b2` and
`rgb:0000/0000/0000` in WezTerm. The queries were `ESC ] 10 ; ? ESC \` and
`ESC ] 11 ; ? ESC \`, and the replies were OSC strings terminated by
`ESC \`. While attached, the lab set foreground `#112233` and background
`#334455` with OSC, then moved focus away and back. In both hosts rex-tui re-queried
and received `rgb:1111/2222/3333` and `rgb:3333/4444/5555`. This tests
focus-triggered refresh, not a live theme-change notification.

In each r27 host, a bracketed clipboard paste reached the pane; Kitty's trace
contained `ESC [ 200 ~ echo KITTY-PASTE-OK ESC [ 201 ~`, and WezTerm's used
the same delimiters around `echo WEZ-PASTE-OK`. Resizing changed the pane
from 19×71 to 31×111 in Kitty and 23×80 to 26×98 in WezTerm. A wide
character was visible. One click in a pane program requesting mouse modes
1000 and 1006 yielded `ESC [ < 0 ; 28 ; 5 M` and `ESC [ < 0 ; 28 ; 5 m`
in Kitty, and `ESC [ < 0 ; 25 ; 3 M` and `ESC [ < 0 ; 25 ; 3 m` in WezTerm.
A pane OSC 52 write reached the outer X11 clipboard in each, with no Wayland
clipboard path. The client-to-host traces contained `ESC ] 52 ; c ;
S0lUVFktT1NDNTItT0s= BEL` and `ESC ] 52 ; c ; V0VaLU9TQzUyLU9L BEL`,
respectively. These checks do not cover drags, wheel events or clipboard reads
through the terminal.

Ctrl-Z stopped a foreground job in the pane and `fg` resumed that job in both
hosts. In a separate run, SIGTSTP sent to rex-tui restored the outer shell;
`fg` resumed rex-tui and a new command reached the pane in both hosts. Ctrl-Z
was forwarded to the pane rather than suspending rex-tui itself. The broader
r27 cases were not repeated at r24. Colored text was not verified in WezTerm.
That slice did not check live theme notifications, remote-machine SSH,
or xterm.

The red SGR sample from that Kitty run was investigated in a separate r27
lab. With `NO_COLOR=1`, the earlier client sent `ESC [ 0 m ESC [ m ESC [ m
RED` to Kitty, matching the reported missing-color trace. Without `NO_COLOR`,
the same client sent `ESC [ 0 m ESC [ 38 ; 5 ; 1 m ESC [ 49 m RED` and Kitty
showed red. Crossterm had suppressed the color parameters; the empty SGRs
reset the pen. rex-tui now preserves pane and interface colors regardless of
`NO_COLOR`. With the fix and `NO_COLOR=1`, Kitty 0.51.1, Ghostty 1.4.0 and
foot 1.28.0 each received the latter sequence. Kitty displayed the red sample.
The PTY fixture also checked the bytes at r24, r20, r25 and r27. The original
run's environment was not recorded, so the matching trace does not establish
whether `NO_COLOR` caused that particular observation.

### Kitty graphics investigation

Image presentation remains deferred: rex-tui draws the pane's text but has no
host graphics presentation layer. A graphics query response is not evidence
that the outer terminal can display the pane's images. Host image ownership,
clipping, layering, deletion and bounded resource management still need a
safe design. A positive query alone does not turn on image display.

A local loopback SSH check used OpenSSH 10.6p1, a private unprivileged sshd
and key, tmux 3.8 with an empty configuration, rex-tui, and an isolated
preview.25 server at r24. Ghostty 1.4.0+omarchy.1 and Alacritty 0.17.0
(94e7c887) ran on X11; foot 1.28.0 ran on headless GNOME Wayland. In each,
a pane's 1×1 RGB direct-data query received `i=31;OK` within two seconds.
A subsequent 64×64 RGBA direct placement did not appear, while the text
following it did. The same query and placement through SSH and tmux under a
synthetic Kitty-keyboard PTY yielded the reply and text, with no Kitty APC in
the outer PTY transcript. Thus the pane reply does not qualify the outer host
or passthrough. These checks used loopback only, default tmux passthrough, one
pane and one placement; they did not test an actual remote machine, image
lifecycle or rendering through passthrough.

A separate bounded synthetic PTY run on preview.25/r24 used a fresh single
pane and 120×40 host grid for each case. The four-quadrant RGBA fixture used
4,096-byte base64 chunks, distinct image IDs and direct 16×8-cell placements;
the largest case used four 600×600 images (5,760,000 decoded pixel bytes)
and 7,697,139 fixture output bytes. A post-image marker was generated only
after writing the fixture. Each run showed the marker, detached and restored
tracked host modes and termios. `wait4` measured total rex-tui process peak
RSS, and the host PTY transcript counted the entire attach-to-detach output:

| Image size | Placements | Fixture output bytes | Host PTY bytes | Peak RSS KiB |
| --- | ---: | ---: | ---: | ---: |
| 64×64 | 1 | 21,963 | 5,747 | 16,908 |
| 256×256 | 2 | 700,731 | 5,786 | 17,060 |
| 600×600 | 4 | 7,697,139 | 5,788 | 23,428 |

No host PTY transcript contained a Kitty APC. These are single-run, total
process high-water measurements of the current text fallback, not image-only
allocations, presentation bandwidth, a throughput benchmark, or proposed
runtime limits. The fixture bounds do not establish safe per-pane or aggregate
limits; compressed data, animation, virtual placements, concurrent panes,
eviction and host-side storage remain unqualified.
