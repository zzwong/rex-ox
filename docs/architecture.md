# Client architecture

How `rex-gui` and `rex-tui` own control connections, session views, terminal
streams, and pane sizing. For product boundaries and what belongs in the
clients, see [Design and scope](design.md).

## Key terms

- **Incarnation:** A monotonic counter that advances each time a workspace
  installs a new control connection. Replies stamped with an older socket or
  incarnation are ignored.
- **Direct attachment (lease):** A server-side record that a client is
  attached to a session. Showing a view does not prove a lease, and a failed
  view fetch does not undo an active direct attachment.
- **View revision floor:** The minimum server view revision that `Displayed`
  admits, keeping announced revisions separate from views that have arrived.
- **Follower and mirror:** Within a client workspace, each followed terminal
  block has at most one active data-stream follower feeding a local
  `libghostty-vt` mirror (`Term` in `rex-gui`, `Pane` in `rex-tui`). A new
  `Open` starts a fresh snapshot; a resumed transport keeps feeding the
  existing mirror.
- **Size candidate:** A debounced local pane size waiting to settle before
  the presenting window sends a resize request to Rex.

## Scrollback on reconnect

A tab switch or transport resume keeps the existing mirror. A fresh stream
starts with an empty mirror. For the same terminal block in the same
session, [`ScrollAnchor`](../crates/core/src/pane/scroll_anchor.rs) records
the top row, history length, column count and a fingerprint of all the old
history text. Removing a block or switching sessions drops its position.

After decoding the snapshot, the mirror checks that the primary screen's
history still starts with the old history at the same width. The check
streams text without storing it. It runs only on replacement and skips
histories over 1,048,576 cells or fingerprints that would read over 1 MiB
of text. A skipped check, mismatch or blank history leaves the pane at live
output. Identical history text cannot distinguish repeated output.

The mirror restores the viewport before feeding any live bytes in the same
chunk. At that point `rex-gui` also binds the saved copy mode entry row to
the new grid so it follows later output.

## Resizing a split

Moving a divider changes the split ratio in Rex. Both clients use
[`PaneResize`](../crates/core/src/session/resize.rs) to send the session,
split direction, ordered block IDs and the before side's share. Focus can
change which divider moves. It never reverses the order of the two IDs.

`rex-gui` measures pixels around a gap. `rex-tui` reserves one cell for the
border and rounds each side to whole cells. Each client computes its own
ratio and keeps its own input and reply handling. The resulting terminal
grid sizes travel separately from the split request.

## Unavailable panes

From Rex API r42 a block row can carry `availability`, and the session
event `block_availability_changed` reports a change. Both clients keep what
those events said in [`Reported`](../crates/core/src/availability.rs) and
follow these rules:

- The admitted session view is the authority. An event changes what the
  pane shows at once, and the next newer view replaces it. A view at the
  same or an older revision, read before the event, does not undo it.
- An event counts only for the connection and session it arrived on. When
  the client accepts another connection or shows another session, it drops
  what earlier events said and goes by the view. A host switch replaces the
  workspace or client state with its own events channel, so a late event
  from the previous host cannot reach it even when connection numbers
  repeat.
- Any `availability` object means the block is unavailable, whatever its
  `state` says. The pane shows the server's message in a sentence, or a
  generic sentence when there is none, and never a raw reason code alone.
- An unavailable pane keeps its place, size and focus. The client closes,
  moves and re-creates nothing, and offers the block no size. A terminal
  pane keeps its last output visible behind the message.
- [`TerminalInput`](../crates/core/src/input.rs) refuses input addressed to
  an unavailable block and discards input already waiting for it, including
  pending pastes and reserved paste positions, so nothing typed or queued
  meanwhile arrives after recovery. A request already sent can still reach
  the block.
- When an event says the block is back, the client reads the session view
  again, which brings the block's row and anything that changed with it.
- The client never calls `server.plugin_restart` and never repeats a
  failed call to an unavailable block.

## Desktop app (`rex-gui`)

Each `rex-gui` workspace is one Rex client, with at most one installed
control connection. Showing a tab in its own window adds a second local view
of that workspace. It shares the attachment, admitted layout, and terminal
followers; it does not create or change a Rex session. Each visible pane
takes input and offers sizes only from the window presenting it. The
assignment is local to the running workspace and is not saved. Close
receipts belong to the workspace because a submitted close can still be
pending after its native window is gone.

The workspace gives each group of **Close Other Tabs** or **Close Other
Panes** jobs one shared batch descriptor. Its kept address tells close
preflight what must still be in place. The ordered worker's
[`CloseHistory`](../crates/gui/src/workspace/close_history.rs) counts only
confirmed closes in the latest group. **Undo Close** captures a separate
return address from the tab and pane shown when the user queues it. The
worker consumes the group before it checks the attachment, even if the
check fails. Rex still owns which closed items can be restored, and the
worker uses the replies to decide whether to request return focus.

[`HoverTips`](../crates/gui/src/tooltip/hover_tips.rs) keeps the shown tip and
its dismissed key in the workspace. Element callbacks share one store in
the GPUI app for ordered tooltip hovers, per-window layout marks, and the
separate row highlight. A frame drops hovers missing from the preceding
layout, then prepaint marks the controls that can show a tip in the new
frame. The app drops the window's hovers and layout marks on close, even
if its workspace is gone.

[`ControlState`](../crates/gui/src/workspace/control_state.rs) owns its
handle, an incarnation that changes on every installation, the last handshake
the window accepted, and the first handshake of the current server-side
client. It also owns the window's endpoint, which stays the same while the
window is offline, and the connection status the banner shows, which changes
only through named transitions. A change of host replaces the window's
`Workspace`. Only a handshake on the installed handle's live socket can
advance the accepted handshake. Until then a newer live socket is not
current, and `Workspace` drops replies stamped with another socket or
incarnation. `Workspace` decides what an accepted handshake changes, and in
what order: input, views, terminal streams, and attachment recovery.
[`Attachments`](../crates/gui/src/attachments.rs) owns attachment leases and
[`SwitchState`](../crates/gui/src/workspace/switching.rs) owns switches in
progress. Features read these facts through the queries in
[`target_queries.rs`](../crates/gui/src/workspace/target_queries.rs), which
keep a live socket, an accepted handshake, direct attachment, and the painted
view apart.

[`Displayed`](../crates/gui/src/workspace/displayed.rs) owns the shown
session ID, last direct attachment evidence, and the single installed view.
It admits views against a revision floor and keeps announcements separate
from what has arrived. Features can borrow the last view even when it is
stale, and pending work can subscribe to its progress. A fresh client resets
admission without discarding the last picture. Showing a view does not prove
a lease, and a refused or unavailable view does not undo a successful direct
attach. A pending switch is a destination, not the shown ID. `Workspace` runs
the view and switch effects in order, including sending the switch
acknowledgement; the serialized lease transaction acts on that
acknowledgement.

`Displayed` also owns whether the shown attachment was destroyed, the last
known list position, and the pending check for a missing session. A session
list entry can request restoration, but only a direct attach that started
after the latest destruction can revive the attachment. `Displayed` checks
the restore attempt when admitting a switch or reconnect reply.
[`SwitchState`](../crates/gui/src/workspace/switching.rs) owns the in-flight
switch and the bounded choice of a successor or one replacement. `Workspace`
checks the control socket before delivering probe and recovery replies, and
runs the resulting RPC, input, gesture, and notification effects in order.
The lease transaction still determines direct attachment, including checking
the direct client list on resumed restoration.

[`TerminalStreams`](../crates/gui/src/workspace/terminal_streams/collection.rs)
owns the window's terminal inbox, the one follower installed for each
followed block, and its local mirror and error. `Workspace` asks it to follow
every terminal in the shown view, including hidden tabs, once a control is
installed. An ended stream keeps its registration so its error stays visible
instead of triggering another start. A server-closed block is suppressed
until the inbox is replaced. A session switch (including a same-ID restore)
drops the old mirrors and errors and rotates the inbox. A fresh server client
also rotates the inbox and drops the errors, but keeps the last mirrors while
reattaching. A resumed data transport feeds the same mirror; only a new
`Open` begins a snapshot. Each queued message names its follower's
installation, so late output can't change a returned block or invalidate its
presentation.

When all panes share one window, the data pump can skip a redraw if the
whole batch contains only live output for hidden tabs. It still updates
each mirror and checks its title before and after the feed. A title change,
a new snapshot or a stream ending still requests a redraw. Separate windows
keep their own redraw rules.

[`Workspace`](../crates/gui/src/workspace.rs) runs the data pump and orders
presentation cleanup, activity reads, and notifications around the
collection's transitions. [`Term`](../crates/gui/src/term.rs) holds the pane
mirror, its painted frame, and local resize preview. Drawing, **Find**, and
copy mode borrow it through
[`PresentedTerm`](../crates/gui/src/term/presentation.rs), which exposes
named edits but can't feed output, replace the mirror, or change its
follower. Each stage's [`Surface`](../crates/gui/src/stage/surface.rs) keeps
painted grids and interaction state; its `SurfaceKey` identifies Main or a
presenter token. [`Presenters`](../crates/gui/src/workspace/presenters.rs)
alone owns each token's tab or layer assignment, which the stage resolves
against the admitted view. A suspended presenter keeps its assignment
without accepting input; a revoked token has no target even while its
native window is closing. The window owns the image atlas and
[releases textures during painting](../crates/gui/src/stage/paint.rs) as
mirrors stop being drawn.

Only the window that presents a pane offers its size. Each surface tracks
viewport size in native bounds callbacks and at layout. A change cancels
that surface's pending candidates, even if the viewport returns to its
previous size before the next layout. Only layout samples the pane grid
and cell size.

When an ordinary resize starts after 90 ms of quiet, the first layout with
a changed viewport can send a new size immediately for a ready pane the
presenter already sized and owns. During the drag, further changes and
changes for peer-owned panes wait for 90 ms with no change to the viewport,
grid or cell size.
`TerminalStreams` owns the waiting candidates. A candidate is neither a
request nor the PTY's actual size. `Term` remembers the last requested grid
and cell size across a new `Open` of the same block. Accepting a new control
handshake clears that history even if the mirror stays.
[The workspace size path](../crates/gui/src/workspace/terminal_streams.rs)
schedules a redraw when that window's candidate changes. A handoff cancels
the old candidate without resetting ownership history. The timer only asks
the current presenter to redraw: a later layout can send the size in that
frame, on the current control, using the ownership history in
[`PaneSizing`](../crates/core/src/session/sizing.rs). Rex still decides which
client's size applies to the PTY.

### Desktop update restart

When both versions support workspace restore, **Restart Rex Ox** tries to
reopen the workspace windows of this process. It leaves sessions, tabs and
running programs on the server. The
[restart supervisor](../crates/gui/src/updates/restart.rs) reserves
startup, waits for normal quit and checks the selected install again
before launching its public entry point. The selected GUI advertises
`workspace-restore-v1` in `--version`. Without it, only the single-window
launch protocol is available.

Each desktop process from a one-line install tries to register before
activation or window creation. A shared
[presence lock](../crates/gui/src/updates/presence.rs) covers the release
store across displays and profiles. A short entry lock covers registration
and lock conversion. Only a sole holder can reserve restart. Without the
entry lock, a process still takes a shared claim if it can open a
presence lock that passes the ownership and permission checks. If neither
file is accessible, the process can start unregistered. Neither fallback
can authorize a restart.

The supervisor receives the reservation on the restart socket. It passes
the same open file description to a replacement that supports the protocol.
The replacement starts returning to shared access when the readiness watch
ends; contention on the entry lock can delay it. A timeout, disconnect or
lost window ends the watch without reporting success. If the entry lock is busy, release retries off the UI thread.
Other launches check the selection after entry. Only the installer can
switch releases under its own locks.

Older desktops do not register. Rex Ox also checks for running desktop
executables from the same store, but cannot exclude a late launch by an
older version.

The [handoff](../crates/gui/src/updates/restart/restore.rs) carries up to
32 destinations in activation order, within 64 KiB. It uses private
sockets, separate from the saved last session. Each destination holds a
fingerprint of the pinned local or configured host identity, the directly
attached session ID and window geometry. The sender checks the current
control generation and saved hosts. The receiver resolves the fingerprint
against its own settings and publishes each window before attempting an
exact attach. The window keeps the original host identity through a failed
attempt and **Retry**. It checks the identity and pause state in memory
and on disk before each attempt and before accepting the result. If a
shared host change invalidates a pending or failed attempt, that window
offers **Change Host** instead of switching to **This Computer**. A
missing session also leaves the window in startup recovery. There is no
first-session or creation fallback.

Restart waits for **Float Tab** to finish, including the gaps between
pane moves. A transfer can outlive its card or workspace. Restart stays
blocked until its worker exits and the original `block.close` attempt
finishes, if there is one. If the connection drops first, cleanup can
continue after reconnection, and restart does not wait for that request.

Readiness covers all expected workspace handles. Visible windows must
paint. Hidden windows can respond on the UI event loop without another
frame. On X11, an initial hidden state does not prove that a window has
mapped. A map or paint still counts after minimization. Readiness does not
depend on monitor geometry or a server login.

**Install Update and Relaunch** reserves the install and desktop before
applying the download. The writer waits for a fresh workspace check on the
UI thread before it authorizes the switch. The supervisor keeps both
reservations and the window list across one possible fallback. An ordinary
launcher keeps its presence descriptor open while it waits. Under exclusive
presence the supervisor can distinguish these registrations from older
processes that never registered.

**Relaunch when Idle** ties one [wait](../crates/gui/src/updates/idle.rs)
to a verified download or an installed pair. A visibility or activation
change invalidates the current ten-second interval. The writer checks the
interval again before commit. If a window returns after commit, the app
releases the reservations and waits with the installed pair. It rechecks
that pair before a restart without another install. No intent survives quit.

Both versions must advertise `quiet-restore-v1` for this handoff. The
replacement and fallback request minimization before the first map and
skip foreground activation. On X11 the window manager's iconic state can
confirm startup readiness, but an initial unmapped window cannot start an
idle interval. On Wayland only compositor suspension counts as hidden.

The replacement reports one terminal outcome on the handoff socket:
**ready** after every expected window responds or **unconfirmed** if the
watcher loses a window, stops observing or the app quits normally first.
Either outcome ends automatic recovery. Each guarded launch has one
25-second deadline for readiness and exit confirmation. A separate restart
waits 15 seconds for readiness. If the readiness channel closes, the
supervisor waits up to 250 ms for the process to exit, but never beyond
the original deadline. An exit confirmed at or after the deadline cannot
trigger rollback. A malformed reply or lost observation also ends recovery.

Only a failed spawn or confirmed exit before a terminal outcome can trigger
fallback. The installer checks the exact selected and saved releases again
under its locks. The replacement downgrades its exclusive presence to a
shared claim when observation ends. The supervisor releases its copies of
the presence and desktop activation reservations before showing recovery
or exiting. A stalled replacement can still hold inherited locks until it
responds or exits. The supervisor never tries a second fallback.

## Terminal client (`rex-tui`)

Rex owns session membership, layout, pane ownership, and the PTY grid. The
terminal client owns its accepted attachment, subscriptions, mirrors, and
host screen.

- [`AcceptedAttachment`](../crates/tui/src/app/attachment.rs) owns the
  current endpoint and control handle, the last processed handshake, and the
  accepted session view. A `Back` reconnect event alone does not authorize
  input on the recovered connection.
- [`AttachAttempts`](../crates/tui/src/app/attach_attempts.rs) tracks the
  latest selection separately from pending opens and possible extra
  attachments. It checks attachment inventory after a timed-out detach rather
  than sending the detach again.
- [`Terminals`](../crates/tui/src/app/terminals.rs) owns one cancellable
  subscription per followed block. Only data from the installed generation
  can update the block's mirror. The size and theme caches record what the
  client requested, not what Rex applied to the PTY.
- [`DisplayFence`](../crates/tui/src/app/display_fence.rs) records the last
  successful paint and keeps host input stamped with its original workspace
  and target. The TUI chooses modal targets and tracks workspace and host
  geometry changes.

The [application root](../crates/tui/src/app.rs) orders events and performs
host I/O. [`events.rs`](../crates/tui/src/app/events.rs) applies the control
connection's events, and the
[core stream supervisor](../crates/core/src/stream.rs) handles bounded data
delivery and cancellation.
