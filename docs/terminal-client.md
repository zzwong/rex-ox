# The terminal client (`rex-tui`)

`rex-tui` attaches to a session on a Rex server and shows it in the terminal
you run it from, the way `tmux attach` does. This page covers launching it,
reconnecting, its keys and copy mode, the mouse, and the host terminal.
[The desktop app](desktop-app.md) covers the other client, and the
[README](../README.md#install) covers installing both, or `rex-tui`
alone. For a first session, see the [Quick start](../README.md#quick-start).

## What the client shows

Each Rex pane is mirrored in its own `libghostty` terminal and drawn into a
split layout. Typing goes back to the server as key events, so Rex encodes
them for each program and its keybindings still apply.

Your screen reader sees the terminal you launch `rex-tui` from. It can
read across pane boundaries. [Check the review keys](#screen-reader-review)
before using them in a live pane. A key that reads a line can also send
input to the program.

Opening or switching to a session takes ownership of its terminals. Each
pane has one shared PTY grid, sized by its current owner. When another
client takes over, `rex-tui` draws that grid within the space available in
its own terminal. Resizing a client that does not own the pane leaves the
shared grid at the owner's size. In the two-client lab, leaving the session
returned ownership and sizing to the remaining client.

Tab and pane focus are shared. A paste following a click waits for confirmation
of the clicked pane instead of going to the previously focused pane.
You can paste up to 2 MiB of UTF-8 text into a terminal that offers text
drops on Rex API r69–r75. Other panes and local prompts keep the 1 MiB
limit. `rex-tui` refuses larger pastes in full and resumes input after the
closing marker. Switching sessions or hosts while `rex-tui` reads the
paste discards it. If the host never sends the closing marker, input
stays blocked until you restart the client.

Your host terminal must mark the input as a paste. When bracketed paste is
off in the pane, a line break can run a command. Before pasting line breaks
or control characters other than tabs, `rex-tui` asks you to press `p` for
**Paste** or Esc for **Cancel**. If the question and both choices don't fit,
enlarge the terminal or press Esc to cancel.

**Paste** sends the text to the original pane using its current bracketed
paste mode. If the client can't verify that mode, it cancels the paste.
**Cancel** sends nothing. Bracketed pastes and plain single lines go through
without a prompt. To skip the prompt, set
`"confirm_multiline_paste": false` at the top level of
[`keys.json`](#customize-prefix-keys) and restart `rex-tui`.

When text would need several writes, `rex-tui` uses one terminal text
[drop](rex-api-compatibility.md#large-terminal-pastes) where possible.
Bracketed multiline text and text with controls other than tabs or line
breaks still use ordered writes. If bracketed paste turns off while
`rex-tui` waits for focus, it cancels a paste that now needs confirmation
and discards input queued behind it. This also applies on older servers.
Switching sessions cancels a drop until `rex-tui` sends its end marker.
If Rex doesn't confirm the paste, check the pane before pasting again.

In a legacy terminal, a paste marker starts with the same bytes as Escape
or Alt+[. After startup, a pause of 10 ms after the first byte can send
Escape to the pane before the paste prompt appears. **Cancel** cannot
recall that key. A pause of 150 ms or more before the first digit of
the marker can make the remaining bytes look like typing. Once the
client recognizes the numeric prefix, it waits for another byte to
distinguish the paste from ordinary keys. This can delay a literal
`2` typed immediately after Alt+[.

Deliberate closes enter this client's **Undo close** history. Press Ctrl+],
then uppercase `U` to restore the latest item. When the GUI restores a pane,
an attached TUI can show its live output without reattaching. See the
[Undo close lifetime rules](#undo-close) and the
[mixed-client lab](lab.md#run-the-mixed-gui-and-tui-handoff).

## Screen reader review

Orca's **Flat Review** can read a line, a word or a character in
`rex-tui`. Test the keys in an idle session first. In a GTK 3 terminal
the program sometimes received arrow and page keys and a minus sign
while Orca requested speech. This happened even outside Rex.

In a private X11 lab with GTK 4 and VTE 0.84.1, these steps let Orca
50.3 read the output without sending any review keys to either program.
The check used Orca's desktop keyboard layout with Num Lock off.

1. Press Ctrl+] then `[` for [copy mode](#keyboard-copy-mode). Check
   that the status line says COPY. Review keys may move the copy cursor.
2. Press keypad 8 for the current line. Review started on the COPY line.
   Insert+keypad 7 moved to the top of the window. Keypad 9 then moved
   down to the first line of output.
3. Use keypad 5 for the current word and keypad 6 for the next word.
   Keypad 2 read the current character, including `界`.
4. Press keypad minus to leave **Flat Review**, then Escape to leave
   copy mode.

In GTK 4, the programs received no review keys even outside copy mode.
In GTK 3 with the same VTE version, copy mode kept the keys out of the
programs, but after keypad 3 and keypad 6 Orca read COPY again.

Each terminal showed three synthetic lines in the same 80 × 24 window,
first directly, then through `rex-tui` with Rex Server 1.0.1 (API r31).
AT-SPI exposed the text on both paths. With two panes, line review read
across both. Outside copy mode, Ctrl+] then `o` moved focus. Word and
character review then started in the second pane. This still worked
after resizing to 96 × 28.

Automatic speech varied. In the GTK 3 check Orca logged “blank” on
initial focus. It saw the direct text insertion but skipped speech
because it could not identify a cause. After keyboard input it treated
the `rex-tui` update as command output and requested all three lines.

The checks compared muted English speech requests with raw input logs.
They did not test pronunciation or establish that arbitrary terminal
output is safe to share with a reader.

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
rex-tui --version       # versions and build commit
```

`probe` creates a temporary `rex-tui-probe` session on the selected server,
writes test output and attempts to clean it up. It is not a read-only check.

`rex-tui` never starts a server. If nothing is listening on a local socket,
it prints the socket path, then says to start one with `rex server start`
or to choose another server with `-S`. Press Ctrl+] then `?` to open
**Local commands**; its footer shows the Rex Server version and the
negotiated API revision, such as `Rex Server 1.0.1 · API r31`. If the
server reports no version, it says `Rex Server version not reported`. If
the request fails or goes unanswered, it says
`Rex Server version unavailable`.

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
`rex-tui` tries HTTPS on port 443, then HTTPS on port 7297, then plain HTTP on
port 7297. It uses plain HTTP only if both ends of the socket are loopback
or both are in Tailscale address ranges, excluding 4via6. The range check
does not verify the route; carrier-grade NAT can use the same IPv4 range.
Rex does not encrypt plain HTTP. The status line shows a notice when a
session first opens over this fallback. `rex-tui` remembers the choice until
it exits. Reconnects and pane streams keep the chosen scheme and port.
HTTPS looks up the name again; plain HTTP keeps the original socket
address. Use `https://HOST` or `HOST:PORT` for a single HTTPS address,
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

Press Ctrl+] then `g`, or `g` from the session list. Select a host and then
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
session. When the status line shows a link request, press Ctrl+] `b` to
review the full URL. Press `c` to copy it or Escape to decline. If the full
URL does not fit, resize the terminal before copying. Rex must accept the
reply before the request expires.

The Rex server receives the command, `rex-tui` asks you, and the outer
terminal receives the copy through OSC 52 after Rex accepts your reply.
On a local desktop all three can run on one machine. Over SSH, `rex-tui` can
run on a headless machine, Rex can run on a third machine, and the clipboard
belongs to the terminal displaying `rex-tui`. The terminal and any multiplexer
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

When `rex open` requests a loopback URL, press Ctrl+] `b` to review the URL
and the address on Rex. Press `f` to forward it or Escape to decline. After
Rex accepts the reply, the **local forwards** list shows the HTTP(S) endpoint
on `127.0.0.1` with a free port on the machine running `rex-tui`. Press `c` on
that row to copy the rewritten URL, including its path, query and fragment.
`rex-tui` leaves the choice of browser or HTTP client to you. The destination
service sees the rewritten URL's authority from your HTTP client, so HTTPS
and services that require a specific host name may need separate setup.

On a desktop PTY running `rex-tui` locally, the copied URL reaches the local
listener directly. If `rex-tui` runs on a headless SSH host, the local listener
is on that host. To use the copied URL from the machine displaying your
terminal, set up a separate SSH forward to that listener using the same
local port or adjust the copied URL to match your SSH port. OSC 52 only
copies the text. It does not forward the connection to your machine.

Press Enter on the forward to stop it. To find it again after closing the
picker, press Ctrl+] `f` and then Tab. The forward also ends when `rex-tui`
disconnects, changes session or host, or exits. If the request expires
while Rex is starting the tunnel, `rex-tui` releases the listener and closes
the tunnel after Rex confirms its block ID.

The isolated r27 PTY lab reached separate IPv4 and IPv6 HTTP fixtures. In
a headless OpenSSH session, the outer terminal received the rewritten URL
and a separate SSH forward reached the fixture from the outer machine.

### Save a server file

Run `rex open FILE` from a pane to request a download. Press Ctrl+] `b` to
see the server file URL and the destination under Downloads, then press `s`
after the full review appears or Escape to decline. Downloads uses
`XDG_DOWNLOAD_DIR` when configured and defaults to `$HOME/Downloads` on
the machine running `rex-tui`. In a headless SSH session that can be the SSH
host even when the outer terminal and the Rex server are elsewhere.

This flow accepts a single regular file per request, with an absolute UTF-8
server path and a 100 MiB limit. Use the manual download command for folders
or another destination. Rex must acknowledge the reply before `rex-tui`
publishes the file. If the local name exists, the saved file gets a numbered
name. Saved files have no execute permission. The file stays on the machine
running `rex-tui` and no browser, viewer or shell command is launched.

The r27 lab exercised file review and download in Alacritty on X11 and
over a headless SSH connection with separate homes for Rex, `rex-tui` and
the outer terminal. The download went to the `rex-tui` home.

## Reconnect and floating panes

If the connection drops, such as when the laptop sleeps or changes networks,
the status line turns red and the client reconnects on its own. If the server
accepts the resume token, it continues the same client. Otherwise the client
attaches again and takes its terminals back. Panes resume their output where
it stopped. The client detaches if a local socket stays unreachable for about
a minute.

If the server's device policy close reaches `rex-tui`, it exits and
prints "closed by server device policy". Run the same `rex-tui` command
again once the listener is available. If the close never reaches the
client, it can keep retrying a listener that refuses connections.

Floating panes cover the panes behind them, even when they fill the window.
The frame shows as much of the pane label as fits in its top edge. If the
frame leaves no room for pane content, only the frame is shown.

Press Ctrl+] `F` to open a floating shell in the current window. Press
Ctrl+] `O` to focus the front float from a tile or cycle through floats,
raising the selected float to the front. For the focused float, Ctrl+] `m`
lets you move it with the arrows or resize its right and bottom edges
with Shift+arrows. Each key changes one cell when there is room, and the
next step waits for Rex's layout. Press Enter or Escape when done.
Ctrl+] `x` closes the focused pane, including a floating shell.

With Rex API r20, focusing a float shows the unzoomed tiles behind it.
The tiled zoom returns when focus returns to the zoomed tile. API r21 and
later show the zoomed tile behind the float.

## Panes on another host

When Rex reports that a pane runs on another server, its top edge shows
its title and the host label, for example **Shell · Lab Beta**. The label
comes from the session server's host list. It can differ from the name
the shell reports. **Another host** appears while the list loads or when
no usable label is available. Panes without host information keep their
usual appearance, including on stable Rex Server 1.0.1 at API r31.

A single-pane float uses its existing frame. A tiled pane, an unframed
zoomed pane, or a pane in a split float uses its first row for the label,
leaving one fewer row for content. If the pane has only one row, that row
keeps its content. Click a pane's label to focus the pane without sending
a mouse press to the terminal. Renaming a host does not resize its panes.

## Prefix keys

The default local prefix is Ctrl+]. Press it, then `?` to open **Local
commands**. Type to filter by command title, ID, or key. Use Up and Down to
select a result, Enter to run it, and Escape to close. The menu shows your
active bindings, including the current prefix in its title.

Rex processes ordinary pane keys with the server's `init.lua` bindings.
`rex-tui` consumes the prefix and the next key locally, even if that key has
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
| `undo-close` | `U` | **Undo close** |
| `copy-mode` | `[` | Enter keyboard copy mode |
| `program-resume` | `r` | Inspect the focused pane's Program Resume records |
| `upload`, `download` | `u`, `D` | Upload to or download from the Rex server |
| `transfer-status` | `t` | Show the current transfer or its last result |
| `review-link` | `b` | Review a pending link or file request |
| `help` | `?` | Open local command help |
| `send-prefix` | The prefix again | Send one copy of the prefix |

New windows, splits, and floats start in the focused shell's working directory
when Rex can report it, or in the default directory otherwise.

### Customize prefix keys

Create `$XDG_CONFIG_HOME/rex-tui/keys.json`, or `~/.config/rex-tui/keys.json`
when `XDG_CONFIG_HOME` is unset or relative. `rex-tui` reads it when you launch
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

All fields are optional. Each listed command replaces all of its default
keys with the given nonempty list. Keys must be unique after the overrides
are applied. Use one printable ASCII character other than space, or one of
`left`, `down`, `up`, `right`, optionally with `shift+`. Use the resulting character for shifted letters and punctuation,
such as `D` or `?`. The prefix accepts `ctrl+a` through `ctrl+z` except
`ctrl+h`, `ctrl+i`, `ctrl+j`, and `ctrl+m`, which can collide with
Backspace, Tab, or Enter on legacy terminals. It also accepts `ctrl+]` and
`ctrl+\` (write the latter as `"ctrl+\\"` in JSON). Double-prefix always sends
the configured prefix, so `send-prefix` has no override. Invalid files stop
interactive launch with the file path and the reason.

This file belongs to `rex-tui`. GUI shortcuts, tmux configuration, and the
server keymap have their own settings.

Back follows the pane visits Rex recorded for your identity on the current
server, including visits from another client. Forward retraces the current
walk, which caches up to 32 confirmed places including the current pane.
Choosing a pane, window, or session, or reconnecting, starts a new walk.
Wait for the destination to appear before typing into it.

Split Right needs at least three columns and Split Down needs at least three
rows in the focused pane, measured at its unzoomed size. This leaves one cell
for each pane and one for the divider.

Keyboard resize moves the divider on the focused pane's edge in the direction
you press. If that edge has no divider, it moves the divider on the opposite
edge. Each step moves about 5% of that split, rounded to at least one cell.
Resize applies to tiled panes in the unzoomed layout.

### Undo close

**Undo close** asks Rex to reopen the most recent item this client closed. Rex
keeps it briefly, with its running programs. After confirming a session
close, you can undo it from the closed-session screen or press Ctrl+]
then `s` to pick another session. Switching away from a session releases
its pane and window undo history when the client detaches. Rex can also
discard previously held panes when closing an already empty session.

## Find a session, window or pane

Press Ctrl+] then `s` to open the session list. Move with the arrow keys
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

Press Ctrl+] then `a`, or press Tab in the session list. Activity lists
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

Press Ctrl+] then `f` to see the focused pane's TCP listener addresses, ports,
and process names when Rex reports them. Use Up and Down to select a listener,
then Enter to forward it. The TUI rechecks the selected listener and pane before
creating the tunnel. If the listener has changed, reopen the picker to see a
fresh list. Wildcard addresses dial loopback on Rex's machine using the same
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
the status line shows **Script question**. Press Ctrl+] then `i` to open it.
Enter submits and Escape cancels. Use Up and Down to move through choices,
Space to toggle a choice in a multi-select list, or choose **Other answer**
when the script allows free text. Typed and pasted text is masked. Backspace
removes the last character and Ctrl+U clears the field, including any initial
value. Keys and pastes are local while the question is open.

If the question doesn't fit, `rex-tui` asks you to enlarge the terminal.
It ignores answers and pastes until it can show the field or highlighted
choice. You can still press Esc to cancel. In a multi-select list, Enter
submits all ticked choices, including those outside the visible rows.

From Rex API r74, a question from a pane shows its current tab number below
the host. If the tab has several panes, the pane's position follows the
number. Titles appear in quotes and can be cut short. The label follows
moves and renames. If `rex-tui` can't locate the pane in the current
layout, it shows the end of the pane ID instead.

A pick lists up to 2,000 items and scrolls ten rows at a time. Use a known icon
name, such as `folder`, to draw a one-cell symbol beside the item's title.
The icon column stays one cell wide even where the terminal treats
ambiguous-width characters as double. An item without an icon leaves that
cell blank so the titles stay aligned.

In the r20–r30 checks, Rex Server 1.0.1, preview.25, snapshot.2683, and
snapshot.2742 omitted unknown icon names. Those rows stayed selectable
without an icon or a warning. If a server sends an unknown name,
`rex-tui` leaves the cell blank, adds **Icons omitted** to the question's
title, and shows the first affected item, its icon name, and a count of any
other affected items when the question opens.

A multiple-select question names how many rows are ticked beside the confirm
label, such as `Enter Stage 3`, and leaves the label bare when nothing is ticked.
A long label is cut to leave room for the count. An empty list opens like any
other question, says it has no items, and cancels with Escape; with **Other
answer** the field still takes a typed answer.

A question stays available until its deadline or until the server withdraws
it. Switching sessions cancels it. If an open question ends on its own or
the connection changes, press Escape to return to the pane. `rex-tui` handles
one waiting or open question at a time. On stable 1.0.1, preview.4 and from
r73, extra questions get `busy` unless another app takes them. With the
client capped at r72 on snapshot.3811 or snapshot.3842, they get
`unsupported` instead.

This Computer's socket can ask by default. To grant permission to a different
endpoint, add its `-S` address to
`$XDG_CONFIG_HOME/rex-tui/script-questions.json` and launch `rex-tui` again.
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

Use Ctrl+] then `u` to upload or uppercase `D` to download. Enter one
file or folder per transfer. Local paths are absolute paths on the machine running
`rex-tui`. If you run `rex-tui` inside an SSH login, those paths are on the
login host. The other path belongs to the Rex server. Enter literal paths
without shell quoting or expansion. On the server, a relative path uses
the original pane's shell directory. For an upload, leaving the server
folder blank uses that directory.

Review both paths and press `y` to start. Uploads refuse conflicts shown
in the server listing. Rex can replace broken links omitted by that listing
or replace files and merge folders created after the check. Downloads
keep an existing local entry and give the new copy a numbered name.

The terminal remains usable during a transfer. Use Ctrl+] then `t` to
see progress and results or press `x` there to cancel before the final
write. Finish or cancel the transfer before detaching or switching sessions.
An unconfirmed upload may have reached its destination.
Check the server before trying again.

Transfers need Rex API r23 or newer and the server's filesystem creator.
Each transfer is limited to 100 MiB of content and 4,096 entries.

## Rearrange tiled panes

Press Ctrl+] `w` to swap or Ctrl+] `M` to move the focused tiled pane.
Type a pane label, window label or ID to filter the targets. Each row shows
the window number and the pane ID suffix so you can distinguish duplicate
names. Use Up and Down to select, Enter to confirm, or Escape to cancel.
For a move, Tab cycles through right, below, left and above. To move to
another window, choose the pane you want to split in that window.

A swap keeps the existing split ratios. A move makes an equal split
beside the target and keeps the moved pane's running program. Focus
follows the pane. Use Ctrl+] `B` to give panes in each row or column equal
shares. Restore the layout before rearranging panes in a zoomed window.

## Keyboard copy mode

Press Ctrl+] then `[` to move through the focused pane without sending keys
to its program. With the kitty keyboard protocol, Ctrl+Shift+Space then `[`
also works, the same leader sequence as `rex-gui`. Older terminal protocols
send Ctrl+Shift+Space as Ctrl+Space (a NUL), losing Shift; Ctrl+] is
the portable prefix instead. `rex-gui` has no separate default Copy Mode
shortcut; the Mac's Shift+Cmd+C is not the Linux default.

The status line shows COPY, the selection shape, a count or character find in
progress, or the `/` or `?` search prompt. Search matches are yellow, the
current match cyan, and the copy cursor magenta (both cells of a wide
character). A count such as `5k` repeats a motion.

| Keys | Action |
| --- | --- |
| `h j k l`, Arrows | Move a character or row |
| `w b e`, `W B E` | Next word, previous word, end of word; capitals use space-delimited words |
| `0 ^ $`, Home, End | Start of line, first nonblank, end of line |
| `{ }`, `H M L` | Previous/next paragraph; top/middle/bottom of view |
| `%` | Jump to the matching bracket in `()`, `[]` or `{}` |
| Ctrl+U, Ctrl+D | Half page up or down |
| Ctrl+B, Ctrl+F, PageUp, PageDown | Full page up or down |
| Ctrl+Y, Ctrl+E, `g G` | Scroll a row; top/bottom of history |
| `/ ?`, Enter, `n N` | Search forward/backward, run search, repeat/reverse; wrap at the ends |
| `f F t T`, `; ,` | Find/till a character forward/backward; repeat/reverse |
| `v`, `V`, Ctrl+V, `o` | Select characters, lines, a rectangle; swap ends |
| `y`, Enter, `D` | Yank selection, or yank to end of line, and exit |
| Escape, `q`, Ctrl+C | Exit; in the search prompt, Escape or Ctrl+C only cancels the prompt |

`%` uses the bracket under the cursor or the next one to the right on the
same line, including wrapped rows. It follows nested pairs across lines and
extends an active selection to the match. If it doesn't find a pair within
65,536 terminal cells, the cursor stays put.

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
through the server's bindings as before. `rex-tui` does not register desktop
copy-mode actions or load `rex-gui`'s shortcut settings.

## Mouse and scrollback

The mouse works without the prefix:

| Action | Result |
| --- | --- |
| Click a pane | Focus it |
| Click a window tab | Go to that window |
| Click the session name | List sessions |
| Drag a border | Resize the split |
| Drag in a pane | Select text; letting go copies it. Past the top or bottom, the pane scrolls |
| Double-click, triple-click | Select a word or a line, and copy it |
| Wheel | Scroll the pane's history, or pass the wheel to a program that wants it |
| Shift+PgUp, Shift+PgDn | Scroll the focused pane a page |

Scrolling moves only this client's view, and a badge at the pane's bottom
right shows how far back it is. Typing returns to the bottom.

Each pane keeps its place when you switch tabs. After a reconnect, `rex-tui`
checks that the old history still matches the start of the new snapshot.
If the width changed, the history no longer matches or there's too much
history to check, the pane shows live output instead.

A selection stays on its text while new output scrolls it. The pointer can't
go above the screen, so in a pane at the top of the screen, dragging onto its
first row scrolls it.

A program that turns on mouse reporting, such as `vim` with `mouse=a` or `htop`,
gets clicks and the wheel instead. Hold Shift to select text in it anyway, if
the host terminal passes Shift-clicks through. Full-screen programs without
mouse reporting, such as `less`, get the wheel as arrow keys.

## Notifications, colors and input

A window without a name of its own shows the title of the program in its
focused pane. A `!` on a window tab means a program there rang the bell, and
desktop notifications that programs send (OSC 9 and 777) go to `notify-send`.
A pane shows at most one notification every 2 seconds. Later ones are
dropped, not shown after the wait.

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
color queries. `rex-tui` handles outer focus locally, so a program in a pane
does not get a report when only the host terminal loses or gains focus.
[Rex's pane and tab switches](lab-terminal-focus.md) can still send reports
to a program that requests them.

The client asks the outer terminal about synchronized output (DEC mode 2026)
at startup. When the terminal reports that the mode is supported and off,
`rex-tui` brackets updates of up to 4 KiB so the host can show each update
once it is complete. Larger updates and terminals without that reply use
ordinary output. See the matrix below for observed support.

When a terminal reports both the physical key and the text it typed using
the Kitty keyboard protocol, `rex-tui` sends both to Rex. When the host only
reports the character, the client maps it to the key that types it on a US
keyboard. The text still types, and bindings such as Ctrl+N still match by
character. The client also accepts xterm's `modifyOtherKeys` reports,
including modified Enter and Tab, when the terminal uses that encoding.

Legacy terminals encode F3 with Shift, Alt or Ctrl as `CSI 1;2R` through
`CSI 1;8R`. A cursor position report for row 1, columns 2 through 8, has
the same bytes. The client never asks the host for its cursor position,
so it treats those sequences as keys. An unsolicited report for one of
those positions can therefore trigger a modified F3.

When the host reports press, repeat, and release events, repeats and releases
follow their press to the same pane, even after focus moves. Keys consumed by
`rex-tui` commands and panels stay local. A reconnect ends the pairing for keys
that were already held.

Copies go to the clipboard two ways: OSC 52 to the terminal showing the
client, which works over SSH, and `wl-copy` when the client runs in a Wayland
session. A program can copy with OSC 52 from the focused pane on screen,
while the pane has input focus. `rex-tui` pauses program copies after the
outer terminal reports focus loss and resumes them after it reports focus
gain. If the outer terminal or a multiplexer sends no focus reports,
`rex-tui` can check pane focus only. Program copies are limited to 16 MiB.
It does not answer or forward OSC 52 reads. Use your terminal's paste
command to send clipboard text to a pane. See the
[OSC 52 lab study](lab-osc52.md).

## Outer-terminal checks

In a direct Ghostty session, `rex-tui` preserves OSC 8 hyperlinks to validated
HTTP and HTTPS URLs. In the Ghostty 1.4.0 Wayland lab at r27, Ctrl+Shift
while hovering displayed the URL and Ctrl+Shift+click handed it to the
desktop. The URL updated when the pane changed the target under the same label.
Targets with credentials, control bytes, invalid syntax, loopback or wildcard
addresses, or more than 2,048 bytes display as plain labels. Other URL
schemes, other terminals and nested tmux or screen also display plain labels.

### Compatibility matrix

The X11 rows use real terminals on Xvfb. The container Wayland row uses
foot on headless Sway. The tests inject keyboard and pointer events, record
both directions of the outer PTY, and measure the pane's own input and size.
These are lab observations, not guarantees for other versions or settings.

The full interactive checks cover attach, ASCII and modified keys, Ctrl+Z
reaching the pane, bracketed paste, resize, red and two-cell text, pane mouse
click and wheel, and drag selection. The client restores the outer shell
on suspend and detach. After `fg`, a fresh key reaches the pane. Detach
leaves the Rex session running. Ctrl+Z reaching the pane and suspending the
client are separate checks. The last column records differences and whether
copy reached the OS clipboard.

| Host path | Version and `TERM` seen by `rex-tui` | Rex API | Active Kitty flags / synchronized output | Other observations |
| --- | --- | --- | --- | --- |
| Ghostty, X11 | 1.4.0-1.fc44, `xterm-ghostty` | r20, r24, r30 | `31` / supported | US and German key positions. Drag selection and pane OSC 52 reach the clipboard. At r30, a desktop dark-to-light notification reaches the client. The lab disables Ghostty's Ctrl+Enter fullscreen binding. |
| Ghostty → tmux | 1.4.0-1.fc44 / 3.8, `tmux-256color` | r27 | No Kitty reply / supported | Legacy keys. tmux's default settings leave the X11 clipboard unchanged. |
| Ghostty → tmux → tmux | 1.4.0-1.fc44 / 3.8 / 3.8, `tmux-256color` | r25 | No Kitty reply / supported | Same input and clipboard limits as one tmux layer. |
| xterm, X11 | XTerm(411), `xterm-256color` | r30 | No Kitty reply / unsupported | Legacy keys by default. With `modifyOtherKeys: 2`, Ctrl+Enter and Ctrl+Tab stay distinct. Drag selection and pane OSC 52 write to xterm; the default X11 clipboard stays unchanged. |
| Kitty, X11 | 0.47.1, `xterm-kitty` | r30 | `31` / supported | Drag selection and pane OSC 52 reach the clipboard. No Ctrl+Tab press reached the client. |
| Alacritty, X11 | 0.17.0, `alacritty` | r30 | `31` / supported | Modified Enter and Tab reach the pane. Drag selection and pane OSC 52 reach the clipboard. |
| WezTerm, X11 | 20240203-110809-5046fc22, `xterm-256color` | r30 | `31` / supported | With software rendering and `enable_kitty_keyboard = true`. Drag selection reaches the clipboard. One pane OSC 52 copy left it unchanged; a repeat with the same text for both copy paths reached the clipboard from both. Ctrl+Tab sends a release but no press to `rex-tui`. An explicit background change produced no live scheme report. |
| foot, Sway Wayland | 1.27.0, `foot` | r30 | `31` / supported | Modified Enter and Tab reach the pane. Drag selection and pane copies reach the clipboard with `wl-copy` available. With `wl-copy` bypassed, the OSC 52 writes alone did not change the clipboard. An explicit background change produced no live scheme report. |
| Kitty → GNU screen, X11 | 0.47.1 / 5.0.1, `screen` | r20, r24, r25, r27, r30 | No Kitty reply / no reply | Legacy keys. At r30, Ctrl+Tab produced no bytes at Kitty's PTY. On attach and resume, `rex-tui` waits at most 100 ms after device attributes for the background before continuing to paint. If it still needs the background, it accepts a complete reply that reaches the main input loop within one second of the startup query. An active color refresh collects replies as usual. No focus reports reach the client and OSC 52 writes do not change the clipboard. |
| Kitty → Zellij, X11 | 0.47.1 / 0.46.1, `xterm-kitty` | r30 | `1` / supported | Zellij reports only disambiguation in the active flags and sends legacy text and repeats. Ctrl+Tab produced no bytes at Kitty's PTY. Drag selection and pane OSC 52 reach the clipboard. |
| foot → loopback SSH | foot 1.28.0 / OpenSSH 10.6p1, `foot` | r27 | Requested `31`; active flags not measured | ASCII input, output, color replies, and detach. This is an SSH terminal hop on one machine, not a remote Rex endpoint. |
| Ptyxis on Xvfb | 50.1-2.fc44, `TERM` not observed | Not checked | Not checked | The window opens but cannot start a shell without a systemd user scope. |
| Synthetic PTY | Lab legacy, color, and Kitty profiles; not real terminals | r20, r24, r25, r27; r30 for paste, style and link bytes | Fixture replies | Visible grid and input target, session switch, split, copy mode, reconnect, mode restoration and repeat/release routing. Style and link checks observe emitted bytes, not another terminal's rendering. |

The full interactive checks use snapshot.2683 at r20 and r25, preview.25 at
r24, snapshot.2742 at r27, and stable 1.0.1 at r30. Direct Ghostty, Kitty,
Alacritty, WezTerm and foot reported Kitty flags `0` before attach, and
Kitty, Alacritty, WezTerm, foot and Zellij reported `0` again after detach.
At the US `y` position on a German layout, Ghostty, Kitty and WezTerm include
the US position in their key report. Alacritty, foot and Zellij in these
checks report the typed `z` without that position. The client forwards the text
on both paths. A held `a` uses repeat reports in Kitty, Alacritty and foot;
Ghostty sends a series of presses and one release. The synthetic legacy
fixture refuses a paste one byte over 1 MiB in full, then delivers the next
fragmented paste and key. On stable 1.0.1/r30, a synthetic legacy host sent
Alt+[ and then `x` 65 ms later during color negotiation. Both keys reached
the pane byte-for-byte on attach and resume. The same lab split a paste
opener and an OSC 52 reply across three reads, with a 65 ms pause and the
first frame drawn before the last read. The pane received only the paste
payload, not its opener or the reply, on both attach and resume. See
[the PTY lab](lab.md#rex-tui-under-a-pty).

Direct xterm, Kitty, Alacritty, WezTerm and foot passed the configured background
`#252932` on attach and `#334455` after a background change and a focus round
trip. Kitty → Zellij passed the same check. GNU screen returned `#252932`
on attach and resume but did not report the background change. In foot
1.28.0 → tmux 3.8 on GNOME Wayland at r27, startup color replies vary; the
client attaches even without them.
In the Ghostty desktop theme check at r30, the pane reports `#ffffff` after an
open script question closes, without a focus change. The additional checks
below use a Ghostty config reload and a foot theme switch. The
[layout, input method and SSH checks](#layouts-input-methods-and-ssh-paths)
add a desktop color scheme change in Kitty. Physical input devices are
untested.

On Omarchy with Hyprland 0.56.2, fcitx5 with Mozc composed in `rex-tui`
inside foot. The preedit appeared at the caret, the candidate list opened
below it, and 日本語 was committed once. The layout, input method and SSH
checks cover fcitx5 Pinyin in Kitty, Alacritty, WezTerm and xterm.
The [Ghostty checks](#ghostty-with-loopback-ssh-and-pinyin) cover IBus
with libpinyin on Wayland, directly and through two tmux servers.

On a physical desktop running Fedora 44 with GNOME 50.6 on Wayland, in
Ghostty 1.4.0 against Rex Server 1.0.1 at r30, keys were injected through
Mutter's RemoteDesktop API. Letters, arrows, Alt+A, Shift+Enter, F5 and
Ctrl+Z each arrived once, a paste delivered its bytes once, and the CJK,
emoji, combining-mark and wrapped rows stayed aligned. The same checks passed
over `ssh -t` to a second machine running Arch Linux. There, resizing
Ghostty reflowed both panes, and Ctrl+] then `q` detached with SSH exit
status 0. Ghostty keeps Ctrl+Enter for its fullscreen toggle, so that key
does not reach `rex-tui`.

#### Additional input and live-theme checks

On stable 1.0.1 at r30, a byte-recording pane requested Kitty event reports.
The X11 checks used XTEST on Xvfb; the foot check used a virtual keyboard on
headless Sway. The active flags below were queried while rex-tui was attached,
not inferred from its request. A live result means a mode 2031 notification,
a new color query and the changed background reaching the pane without a
focus round trip.

| Host | `TERM` / active flags | Runtime change | Live result / pane background |
| --- | --- | --- | --- |
| Ghostty 1.4.0+omarchy.1, X11 | `xterm-ghostty` / `31` | Reload private config with Ctrl+Shift+comma | Yes; `#252932` → `#eeeeee`. Ctrl+Enter fullscreen binding disabled. |
| Kitty 0.51.1, X11 | `xterm-kitty` / `31` | OSC 11 background change | No scheme report; host changed to `#eeeeee`, pane remained at `#252932` during observation. |
| Alacritty 0.17.0, X11 | `alacritty` / `31` | Automatic private config reload | No scheme report; host changed to `#eeeeee`, pane remained at `#252932` during observation. |
| WezTerm 20240203-110809-5046fc22, X11 | `xterm-256color` / `31` | Automatic private config reload | No scheme report; host changed to `#eeeeee`, pane remained at `#252932` during observation. Software rendering and Kitty keyboard enabled. |
| xterm 413, X11 | `xterm-256color` / no reply | OSC 11 background change | No scheme report; host changed to `#eeeeee`, pane remained at `#252932` during observation. `modifyOtherKeys: 2`. |
| foot 1.28.0, Sway Wayland | `foot` / `31` | SIGUSR2 switches configured dark/light themes | Yes; `#252932` → `#f1f2f3`. |

On these six direct hosts, Ctrl+Z reached the pane. A separate SIGTSTP to
rex-tui stopped it; the shell's terminal settings matched their pre-attach
value, and a fresh key reached the pane after `fg`. In all these checks the
shell ran inside a PTY recorder; its outermost PTY stayed raw. There is no
local rex-tui suspend key binding. On Alacritty 0.17.0 → tmux 3.8,
`TERM=tmux-256color`, Ctrl+Z also reached the pane and the same signal/`fg`
check passed. tmux used legacy input; Ctrl+Tab and modified Enter arrived
without modifiers. The tmux-side active flags were not measured, and live
theme changes were not tested.

Ctrl+Enter, Shift+Enter, Alt+A and F1/F5/F12 reached the pane on all six
direct hosts; Ctrl+Tab reached it on Alacritty, xterm and foot. Ghostty and
Kitty's default Ctrl+Tab bindings intercepted it. WezTerm sent a Tab release
but no press to the client. Kitty sent Shift+Enter's press but no Enter
release in these XTEST checks; the missing release was already absent at the
host PTY. A clipboard paste containing `界🙂` reached each pane; the host
sent bracketed-paste markers. This checks bytes, not rendered cell geometry.
The xterm and tmux paths do not report key releases.

With WezTerm's `enable_kitty_keyboard` option unset at r24, ASCII input and
detach work without a Kitty reply. At r27, Kitty 0.51.1 and WezTerm with
Kitty keyboard enabled report active flags `31`; pane OSC 52 reaches the
X11 clipboard in those checks. `rex-tui` preserves pane and interface colors
even with `NO_COLOR` set.

#### Layouts, input methods and SSH paths

These checks used stable 1.0.1 at r31, read from the welcome message at a
lab relay. The terminals ran in a rootless Arch Linux container on Xvfb.
foot ran in Sway 1.12, nested on Xvfb through its X11 backend. `setxkbmap`
set the layout and `xdotool` injected XTEST key events. A recorder in the
Rex pane logged each read without asking for Kitty reports, and the same
recorder ran directly in the outer terminal for comparison. The active
flags were queried from a PTY recorder between the outer terminal and
`rex-tui` while it was attached. Hand-typed physical input is untested.

| Host path | Version and `TERM` seen by `rex-tui` | Rex API | Active Kitty flags | Observed results |
| --- | --- | --- | --- | --- |
| Kitty, X11 | 0.51.1, `xterm-kitty` | r31 | `31` | Both layouts and Pinyin match the direct run. |
| Alacritty, X11 | 0.17.0, `alacritty` | r31 | `31` | Both layouts and Pinyin match the direct run. The Pinyin commit reaches `rex-tui` as a bracketed paste. |
| WezTerm, X11 | 20260716-195552-76b606ec, `xterm-256color` | r31 | `31` | With software rendering and `enable_kitty_keyboard = true`. Both layouts and the Pinyin commit match the direct run. A pending preedit is dropped when the input method is switched off while Kitty flags are active, also without `rex-tui`. |
| xterm, X11 | XTerm(414), `xterm` | r31 | No Kitty reply | Both layouts and Pinyin match the direct run. |
| foot, Sway nested on Xvfb | 1.28.0, `foot` | r31 | `31` | Both layouts match the direct run. Pinyin untested. |
| Kitty → SSH, Alacritty → SSH | 0.51.1 or 0.17.0 / OpenSSH 10.6p2, `xterm-kitty` or `alacritty` | r31 | `31` | German keys match the direct run. Resize reaches the pane, and Ctrl+] `d` detaches. |
| Kitty → tmux → SSH, Alacritty → tmux → SSH | 0.51.1 or 0.17.0 / 3.8a / OpenSSH 10.6p2, `tmux-256color` | r31 | No Kitty reply | Same as the SSH row, with legacy keys. |
| Kitty → SSH → tmux, Alacritty → SSH → tmux | 0.51.1 or 0.17.0 / OpenSSH 10.6p2 / 3.8a, `tmux-256color` | r31 | No Kitty reply | Same as the SSH row, with legacy keys. |

On `us(intl)`, the dead acute, grave, diaeresis, circumflex and tilde keys
followed by a letter or Space, then AltGr with `q`, `s`, `5` and `y`, gave
`é à ü ô ñ ' ä ß € ü`. On `de`, the dead circumflex, acute and grave keys,
AltGr with `q`, `e`, `7`, `8`, `ß` and `+`, and the `ü`, `ö`, `ß` and `z`
keys gave `ê é à @ € { [ \ ~ ü ö ß z`. The pane received the same bytes as
the direct run in every terminal. A dead key followed by a letter it does
not combine with produced nothing in either run. On `de`, Ctrl+AltGr+9
(Ctrl+]) then `d` detached on every path. With Kitty flags active, Kitty,
Alacritty and WezTerm report AltGr keys with different key codes but the
same associated text.

The input method was fcitx5 5.1.25 with Pinyin from fcitx5-chinese-addons
5.1.16. Kitty connected through the fcitx5 IBus frontend and the other X11
terminals through XIM. Typing `nihao` and Space committed 你好 once.
Preedit and candidate window placement were not checked.

The SSH paths used a private, unprivileged `sshd` on loopback in the same
container, with tmux running an empty configuration. They are terminal hops
on one machine, not a separate Rex endpoint. The pane followed the outer
window from 900×600 to 700×450 pixels on each path.

Kitty 0.51.1 with dark and light automatic theme files followed a private
desktop settings portal. Switching its color scheme to light sent a mode
2031 notification. `rex-tui` asked for colors again, and the pane's
background changed from `#252932` to `#eeeeee` with no focus report. foot
1.28.0 gave the same result at r31 for SIGUSR2. Live theme changes in
Alacritty, WezTerm and xterm were not retested. Paste, mouse, clipboard,
wide cells and suspend were not checked on these paths.

#### Ghostty with nested tmux on X11

On Xvfb, Ghostty 1.4.0-1.fc44 delivered the same bytes to a raw pane
directly and through one or two tmux 3.8 servers with empty configs.
Each path used a fresh isolated Rex Server 1.0.1 and a relay that
recorded r31. A PTY recorder queried the active Kitty flags while
`rex-tui` was attached.

| Host path | `TERM` | Kitty flags | Pane grid before and after resize |
| --- | --- | --- | --- |
| Ghostty | `xterm-ghostty` | `31` | 102×33 to 78×20 |
| Ghostty → tmux | `tmux-256color` | No reply | 102×32 to 78×19 |
| Ghostty → tmux → tmux | `tmux-256color` | No reply | 102×31 to 78×18 |

XTEST typed `atlas` and pasted `界🙂` from the private clipboard with
Ctrl+Shift+V. The outer window shrank from 1040×780 to 800×520.
With the client still attached, `setxkbmap` switched to `us(intl)`
for dead acute then E and AltGr+5, then to `de` for AltGr+Q and dead
acute then E. The pane received exactly `atlas界🙂é€@é`. Back on `us`,
Ctrl+] then D detached with exit status zero. These runs checked bytes
and grid dimensions. They did not check physical input, glyph placement,
SSH or an input method.

#### Ghostty with loopback SSH and Pinyin

Ghostty 1.4.0-1.fc44 delivered the same input to `tui-demo` on four
Xvfb paths. Each used a fresh Rex Server 1.0.1 at r31. OpenSSH 10.2p1
used a private loopback server. Both tmux 3.8 servers used empty configs.
A PTY recorder queried the active Kitty flags while `rex-tui` was attached.

| Host path | `TERM` | Kitty flags | Pane grid before and after resize |
| --- | --- | --- | --- |
| Ghostty | `xterm-ghostty` | `31` | 103×35 to 79×23 |
| Ghostty → SSH | `xterm-ghostty` | `31` | 103×35 to 79×23 |
| Ghostty → tmux → tmux | `tmux-256color` | No reply | 103×33 to 79×21 |
| Ghostty → SSH → tmux → tmux | `tmux-256color` | No reply | 103×33 to 79×21 |

XTEST repeated the [layout and paste sequence](#ghostty-with-nested-tmux-on-x11)
with window decorations off. Each pane received exactly `atlas界🙂é€@é`.
A click sent one press and release at column 24, row 10. OSC 10 and 11
returned `#ffffff` and `#282c34`. The recorder sent SIGTSTP, waited for
`rex-tui` to stop and sent SIGCONT. The pane received `resume` once.
Ctrl+] then D detached with status zero.

On headless GNOME 50.6 Wayland, the same Ghostty and tmux versions used
Rex Server 1.0.1 at r31. Direct Ghostty reported `xterm-ghostty` and
Kitty flags `31`. Through two tmux servers, `tmux-256color` gave no
Kitty reply. On both paths, IBus 1.5.34 with libpinyin 1.16.5 showed
candidates below the preedit for `nihao`. The pane received no bytes
until Space committed `你好` once. Both clients detached with status zero.

These runs did not check a separate SSH machine, physical typing, copying
a selection, wide glyph placement or live desktop theme notifications.

#### xterm with nested tmux and loopback SSH

On Xvfb, xterm 411 delivered the same input to `tui-demo` on four
paths. Each used a fresh Rex Server 1.0.1 at r31. The two SSH paths
used OpenSSH 10.2p1 with a private loopback server. Both tmux 3.8
servers used empty configurations. A PTY recorder queried Kitty
keyboard flags while `rex-tui` was attached.

| Host path | `TERM` | Kitty flags | Pane grid before and after resize |
| --- | --- | --- | --- |
| xterm | `xterm` | No reply | 86×32 to 66×21 |
| xterm → SSH | `xterm` | No reply | 86×32 to 66×21 |
| xterm → tmux → tmux | `tmux-256color` | No reply | 86×30 to 66×19 |
| xterm → SSH → tmux → tmux | `tmux-256color` | No reply | 86×30 to 66×19 |

XTEST repeated the Ghostty sequence above with Shift+Insert and a
GTK 3 UTF-8 primary selection. xterm used `-u8` and
`VT100.i18nSelections: true`. Each pane received exactly
`atlas界🙂é€@é`. With mouse reporting on, a click produced one press
and one release at column 20, row 9. OSC 10 and 11 returned black
on white. Ctrl+] then D detached with exit status zero.

On all four paths, the PTY recorder sent SIGTSTP to `rex-tui`, waited
for the process to stop and sent SIGCONT. The pane received `resume`
once after the client resumed.

On both paths without tmux, the recorder changed xterm's foreground
and background with OSC 10 and 11. After focus left and returned, the
pane reported `#ebdcab` and `#142738`. This checks a focus refresh.
It does not test desktop notifications or live changes through tmux.

These paths did not test a second machine, physical typing, glyph
placement or IME composition.

### Kitty graphics

`rex-tui` draws the pane's text, not its graphics. A pane program can get a
positive graphics query reply from the terminal mirror even when the image
cannot appear in the outer terminal.

A local loopback SSH check used OpenSSH 10.6p1, a private unprivileged `sshd`
and key, tmux 3.8 with an empty configuration, `rex-tui`, and an isolated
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
tracked host modes and termios. `wait4` measured total `rex-tui` process peak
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
