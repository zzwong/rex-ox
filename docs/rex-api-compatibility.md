# Rex server API compatibility

rex-ox offers **r20–r75** by default; `REX_OX_API_REVISION` can lower the
maximum. The client checks that the server selects the highest shared
revision. The floor is r20 so every supported server can undo an undoable
close. If the server's range excludes r20–r75, use a compatible client or
server build; if it only misses a lowered `REX_OX_API_REVISION` offer, raise
or remove the cap. rex-ox does not update or restart the server
automatically. Version Info lists the negotiated revision separately from
the client range and says when the server did not report its range. If
`rex-gui` can't attach on launch, the [startup recovery
panel](desktop-app.md#startup-recovery) shows the server's range when it
reports one below the client floor. Stable Rex Server
1.0.1 advertises r0–r31 and selects r31 with both clients. A client capped
at r30 selects r30. Rex 1.1.0-snapshot.3905 advertises r0–r75 and selects
r75. Rex 1.1.0-snapshot.3842 advertises r0–r74 and selects r74.
Rex 1.1.0-snapshot.3811 advertises r0–r73 and selects r73.
Rex 1.1.0-snapshot.3779 and 1.1.0-preview.4 advertise r0–r69 and
select r69. Rex 1.1.0-snapshot.3750 selects r67, and 1.1.0-preview.3
selects r65.
Rex 1.1.0-preview.1, 1.1.0-snapshot.3518 and
1.1.0-snapshot.3555 advertise r0–r57 and select r57. Rex
1.0.2-snapshot.3468 advertises r0–r55 and selects r55.
1.0.2-snapshot.3416 advertises r0–r50 and selects r50, and
1.0.2-snapshot.3317 advertises r0–r47 and selects r47. Rex
1.0.2-preview.3 and 1.0.2-snapshot.3133 advertise r0–r41 and select r41;
1.0.2-snapshot.3126 advertises r0–r40 and selects r40;
1.0.2-snapshot.3099 advertises r0–r39 and selects r39; 1.0.2-preview.2
advertises r0–r37 and selects r37. A server that offers more than r75
selects r75. Snapshot.2742 selects r27, and **Settings**
reports it as compatible with fewer features.
**Settings** reports r31 and newer as fully compatible. Some features,
such as dragging a path from a file browser into a shell, need a newer
revision.

Unlike a server's general omitted-field default of zero, rex-ox deliberately
uses the selected revision as the upper bound when WELCOME omits
`api_server_revision`. The selection still has to fit the client's offer,
and Version Info notes that the server did not report its range. When the
welcome includes neither a client ID nor a reconnect token, the clients can
list and open sessions, but cannot take pane ownership, check which sessions
they joined after a missing reply, or resume a lost control connection. Open
the session again after a connection loss. The clients address terminal keys
to the displayed pane when they know the destination. In `rex-gui`, wait for
the pane to gain focus after a relative focus move before typing if the
server cannot route keys by client focus. `rex-gui` uses local shortcuts
when the server doesn't identify the client.

For general method semantics and discovery, use Rex's own documentation: the
[Server API guide](https://www.superlogical.com/rex/docs/automate/server-api.md)
(`rex api list`, `rex api describe`, and `rex api call`), the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md),
and a running server's `GET /llms.txt` for that build's wire envelopes,
events, and schemas. This page records what is specific to rex-ox:
negotiated ranges and pins, client policy, qualification results, and
observed server quirks.

Do not increase the advertised maximum only because a server accepts a HELLO.
Qualify each newly selectable revision against the client's requests, responses,
events and terminal streams. Gate future revision-specific operations on the
negotiated revision and any required capability, not the server product version
or advertised maximum.

The offered maximum is `API_REVISION` in `crates/core/src/control.rs`.
Gates with an upper bound live in `crates/core/src/revision.rs`, one
qualified range per feature, checked at compile time against the offered
revisions. When you raise the maximum, qualify each feature whose range
ends at the old maximum and then extend that range. The module's tests fail until the ranges for **Undo Close**, generated session names and
**Show Pane in Its Own Window** reach the new maximum.

## TLS key exchange

Both clients offer `X25519MLKEM768` first over TLS. The peer chooses the
key exchange group and may select a classical group. Hybrid key exchange
does not change certificate authentication. TLS protects traffic only as
far as the TLS peer, which may be a proxy in front of Rex.

In an isolated lab, both clients attached to stable Rex Server 1.0.1 at
r30 through a loopback TLS relay (Python 3.14.8, OpenSSL 4.0.3).
The lab recorded the selected group from the relay's TLS 1.3 ServerHello on
both the control and terminal data connections. Each client sent input and
displayed the resulting terminal output. The GUI checks used X11 and GNOME
Wayland.

| Groups allowed by the relay | Group selected by the relay | Result in both clients |
| --- | --- | --- |
| `X25519MLKEM768` only | `X25519MLKEM768` | Attached at r30 and used the terminal |
| `X25519` only | `X25519` | Fell back to classical key exchange, attached at r30 and used the terminal |

Through the same relay, hybrid key exchange (`X25519MLKEM768`) also passed
for both clients with preview.25 at r24, snapshot.2683 at r20 and r25,
snapshot.2742 at r26 and r27, and stable 1.0.1 at r28 and r29. Those GUI
runs used X11. These checks verified TLS only up to the loopback relay.
They did not test a Rex server's own TLS endpoint or encryption beyond the
relay.

Neither the lab nor the tests in `crates/core/tests/tls_websocket.rs`
covered `secp256r1`- or `secp384r1`-only peers (which rely on default
`rustls` HelloRetryRequest handling) or TLS 1.2-only peers (which use
default `rustls` negotiation).

## What each revision changes

A server translates every message to the revision the connection selected, so
one new server can be asked for each revision in turn. Preview.23 and
snapshot.2564 were each driven through the calls this client makes (status,
bootstrap, session and window and pane changes, the keymap, terminal block
methods, `data.connect`) on a connection pinned to one revision, and the shapes
of the observed responses and events were compared with the revision before.
Preview.25 was checked the same way from r19 through r24, including a separate
check with a tiled pane zoomed and a floating pane focused. On snapshot.2683,
seven control connections per pin exercised r24 and r25: 112 requests and
118 events per pin, including the focused layout case and control and data
resume. The paired reply shapes, error codes, event shapes and counts, and
the `help.all` and `session.help` catalogs matched. Terminal stream offsets
varied with the nonce; the framing and resume behavior matched.

On snapshot.2742, pinned r25, r26 and r27 connections each exercised 121
requests and received 116 events in the common fixture. Reply and event shapes,
event counts, error codes, and the `help.all` and `session.help` catalogs
matched. The fixture included five creates, terminal I/O, file tickets, a
loopback tunnel, control resume and data resume. Terminal byte counts varied,
but framing and resume behavior matched. Separate fixtures checked creation
keys and Program Resume with records present.

The stable 1.0.1 replay used the same 48 requests at each of r27 through r30.
It covered all five keyed creates, zoom with a focused float, generated
names, Undo Close, a file ticket, a trusted Program Resume record, prompt and
action replies, a TCP half-close, and both control and terminal data resume.
The three catalogs matched after removing fixture host IDs. Request, reply
and error shapes matched after removing the expected r30 pairing member.
The peers saw 56–57 events each. Only foreground-process sampling varied;
all other event shapes and counts matched between adjacent pins.

A separate paired Unix replay on stable 1.0.1 compared r30 with r31. At
both pins the server advertised r0–r31 and a 1,048,576-byte control limit
and selected the client's exact offer. The replay included the five keyed
creates, zoom with a focused float, generated-name reset, Undo Close,
Program Resume, the four non-opening pairing calls, a file ticket, action
and prompt replies, and a TCP half-close. Control resume kept the client
ID and rotated the token. The terminal stream used matching handshakes,
snapshot and resize framing, and resumed without repeating pre-cut output.

| Per pin | r30 | r31 |
| --- | ---: | ---: |
| HELLO/WELCOME pairs (fresh app, fresh observer, resumed app) | 3 | 3 |
| Requests and matching replies | 71 | 71 |
| App / observer requests | 69 / 2 | 69 / 2 |
| Success / `method_not_found` / `not_found` | 60 / 6 / 5 | 60 / 6 / 5 |
| Events (app across both sockets / observer) | 120 (66 / 54) | 120 (66 / 54) |
| `program_resume_changed` events, included above | 2 | 2 |
| Terminal stream (ticket / open / resume) | 1 / 1 / 1 | 1 / 1 / 1 |
| Byte streams (file / TCP) | 1 / 1 | 1 / 1 |

The only reply shape difference was `env` in two [Program Resume](#program-resume)
replies at r31. A repeat kept the request and reply counts and saw 122
events at r30 and 120 at r31: one additional `process_changed` event per
role at r30. Terminal frame sizes and offsets varied across runs. Two
further attempts stopped when the server refused the replay's terminal
resume, once at each pin. The client lifecycle probes passed at both pins.
The three catalogs (`help.all`, `session.help` and `block_creator.list`)
matched after normalizing fixture paths and IDs. Pairing stayed `off`.
This replay covers sampled operations on Unix, not all Rex operations or
transports.

A second paired Unix replay compared r31 with each of r32 through r39 on
1.0.2-snapshot.3099, and r31 with r32, r33 and r37 on 1.0.2-preview.2. Each
pin used a fresh server. An app peer and an observer made 90 requests: the
status, catalog and keymap reads, a keyed create of each kind, terminal
writes and reads, a data ticket, focus, zoom, swap, resize and move,
generated-name reset, a TCP dial and a filesystem block, a tab transfer,
Undo Close of a pane, a tab and a session, six error cases and a control
resume. Each pin sent the close argument for its revision.

| Per pin | r31 | r32–r39 |
| --- | ---: | ---: |
| Requests and matching replies (app / observer) | 88 / 2 | 88 / 2 |
| Success / `not_found` / `session_not_found` / `method_not_found` | 84 / 4 / 1 / 1 | 84 / 4 / 1 / 1 |
| Events (app / observer) | 111–112 / 123–124 | 111–112 / 123–124 |
| Pane, tab and session restored with their original IDs | 3 | 3 |
| Control resume kept the client ID and rotated the token | Yes | Yes |

Error codes and the `help.all`, `session.help` and `block_creator.list`
catalogs matched at every pin of a build after removing fixture IDs and
paths. Event types matched. Counts differed only by one `process_changed`
event between runs, as in the r30/r31 replay. The catalogs depend on the
build regardless of the pin: on snapshot.3099 they list `undoable_for_secs`
even at r31. Reply and event shapes differed only as the r33 and r36 rows
below describe. The [lifecycle probes](#opt-in-lifecycle-probe) checked
terminal streams, data resume and file transfers separately.

Some 1.0.2 additions did not appear at any pin in this replay:
`device_policy` in status replies (left out when the machine has no
policy), `tailscale.outbound` (left out while built-in Tailscale is off),
`program_path` in Program Resume records, and the optional `client_id` that
`client.keymap`, `client.set_label` and `client.undo_close` accept. The
snapshot.3099 WELCOME lists `features: ["device_policy"]` at every pin,
including r31. The catalogs of both 1.0.2 builds add
`com.superlogical.terminal.input` and an `area` argument to the terminal's
`format` at every pin. Neither client sends `client_id`, calls the new
method, or reads any of these fields.

A third paired Unix replay compared r39 with r40 and r41 on
1.0.2-preview.3 (`b74a3a36`) and 1.0.2-snapshot.3133 (`b745aef6`), and r39
with r40 on 1.0.2-snapshot.3126 (`f6d2c5e3`), on a fresh server per pin. It
covered the operations of the r31–r39 replay, plus a keyed create of a
detached speaker block (`com.superlogical.audio.speaker`), its keyed
repeat, a block list that includes it, its `session.describe_block` and its
`com.superlogical.audio.status`. Each pin sent `undoable_for_secs`.

| Per pin | r39 | r40 and r41 |
| --- | ---: | ---: |
| Requests and matching replies (app / observer) | 94 / 4 | 94 / 4 |
| Success / `revision_too_low` / `not_found` / `session_not_found` / `method_not_found` | 91 / 1 / 3 / 1 / 2 | 92 / 0 / 3 / 1 / 2 |
| Events (app / observer) | 108–109 / 134 | 107–108 / 134 |
| Pane, tab and session restored by Undo Close | 3 | 3 |
| Control resume kept the client ID and rotated the token | Yes | Yes |

The only reply difference was `com.superlogical.audio.status`, which returns
`revision_too_low` at r39 and the block's status from r40. Every other reply
shape and error code, the event types and shapes, the WELCOME fields apart
from the revision, and the `help.all`, `block_creator.list`, `server.status`
and `client.keymap` replies matched between r39, r40 and r41. Observer event
counts matched at every pin. App event counts differed by one `block_event`
and by whether the final `session_destroyed` arrived before the app
disconnected, which also varied between builds at the same pin.
`rex api list` and every `rex api describe` were identical on the three builds. On
all three, the catalogs list the audio creator, its `microphone` and
`speaker` flavors and its `status` method at every pin, r39 included. This
guide does not record whether earlier 1.0.2 builds list them.

On these three builds, a speaker or microphone block can be created at
r39, listed as detached, and placed in a window with `session.move_block`,
so another device can leave a detached audio block in a session at any
pin. Neither client creates, owns or streams audio blocks, and neither
sends them `block.method` calls. A placed one shows the existing "This
client cannot display … yet." placeholder in both clients. In **Close
session** mode, `rex-gui` counts a detached audio block as other work, so
closing the last tab keeps the session. `data.connect` issued an `audio`
ticket at r39, r40 and r41 on snapshot.3133 for both the
`rex.data.audio.speaker.pcm24k.v1` and the
`rex.data.audio.speaker.pcm48k.stereo.v1` subprotocols. The replay did not
open an audio stream. According to the server's help, r41 replaces the
24 kHz mono speaker stream with 48 kHz stereo, and the server no longer
accepts the old one.

A fourth paired Unix replay compared r41 with each of r42 through r47 on
1.0.2-snapshot.3317 (`78afbd3a`), on a fresh server per pin, once in
descending and once in ascending order. It covered the operations of the
r39–r41 replay, plus a terminal stream checked record by record: the
snapshot, a resize, output before, during and after a cut data connection,
and a resume without a second snapshot. It also ran a terminal download
and upload, a filesystem tar upload and download, and a TCP dial with a
half-close. A separate pair of peers at r46 and r47 attached an existing
session through `session.bootstrap`.

| Per pin | r41 | r42–r46 | r47 |
| --- | ---: | ---: | ---: |
| Requests and matching replies (app / observer) | 99 / 4 | 99 / 4 | 99 / 4 |
| Success / `not_found` / `session_not_found` / `method_not_found` | 97 / 3 / 1 / 2 | 97 / 3 / 1 / 2 | 97 / 3 / 1 / 2 |
| Events (app / observer) | 109 / 117–120 | 108–109 / 117–120 | 108–109 / 117 |
| Pane, tab and session restored by Undo Close | 3 | 3 | 3 |
| Terminal resume offset (bytes) | 1,580 | 1,578–1,582 | 1,580–1,582 |

The only reply difference was `ui: ["terminal"]` on terminal blocks and on
the terminal shell flavor at r47, in `session.view`, `session.attach`,
`session.bootstrap`, `session.list_blocks`, `session.describe_block`,
`block_creator.list` and `block_created`. The speaker, filesystem, TCP dial
and onboarding blocks had no `ui`. After removing `ui`, every reply shape,
error code and event shape, the WELCOME fields apart from the revision, and
the `help.all`, `session.help`, `block_creator.list`, `server.status` and
`client.keymap` values matched at every pin. Event counts differed only in
`process_changed`, which also varied between the two passes at the same
pin. Control resume kept the client ID and rotated the token at every pin.
The fixture has no block plugins, so none of the r42–r46 additions appear
in it; [Block plugins from r42](#block-plugins-from-r42) covers them.

A fifth paired Unix replay compared r47 with each of r48 through r52 on
1.0.2-snapshot.3468 (`55819dab`), on a fresh server per pin, once in
descending and once in ascending order. It ran the operations of the r42–r47
replay.

| Per pin | r47 | r48 | r49–r52 |
| --- | ---: | ---: | ---: |
| Requests and matching replies (app / observer) | 99 / 4 | 99 / 4 | 99 / 4 |
| Success / `not_found` / `session_not_found` / `method_not_found` | 97 / 3 / 1 / 2 | 97 / 3 / 1 / 2 | 97 / 3 / 1 / 2 |
| Events (app / observer) | 108–109 / 116–117 | 109–110 / 117–118 | 108–109 / 117–120 |
| Pane, tab and session restored by Undo Close | 3 | 3 | 3 |
| Terminal resume offset (bytes) | 1,580–1,582 | 1,580–1,582 | 1,578–1,606 |

No request succeeded at r47 and failed at a later pin. From r49, terminal
blocks carried `drop: ["file", "directory"]` in `session.view`,
`session.attach`, `session.list_blocks`, `session.describe_block` and
`block_created`, and so did the terminal shell flavor in
`block_creator.list`. The `com.superlogical.fs.browser` flavor listed
`drag: true` and the same `drop`. Nothing else changed in a reply. After
removing `drag` and `drop`, every reply shape, error code and event shape,
the WELCOME fields apart from the revision, and the `help.all`,
`session.help`, `block_creator.list`, `server.status` and `client.keymap`
values matched r47. Event counts differed only in `process_changed`.
Control resume kept the client ID and rotated the token at every pin. The
fixture's blocks all run on the lab server, so none carried `host`;
[Blocks on another host from r48](#blocks-on-another-host-from-r48) covers
it.

A sixth Unix replay pinned r55, r56 and r57 on 1.1.0-preview.1
(`02a71f8d`) and 1.1.0-snapshot.3518 (`73131c72`), and r55 on
1.0.2-snapshot.3468, on a fresh server per pin. An app peer and an
observer ran status, keymap, `hosts.list` and `block_creator.list`
reads, a keyed `session.create`, `session.bootstrap`, the other four
creates, focus, zoom, swap, terminal input, the three labels, the session
listings and views, `data.connect`, `focus_history.reverse`, an Undo
Close of a pane, a tab and a session, `session.transfer_window`, and three
expected errors. Each pin answered 33 of 36 requests with success and the
other three with `session_not_found`, `not_found` and
`method_not_found`. The app peer saw 58–59 events and the observer 51.
Every reply shape, error code and event shape, and the WELCOME fields apart
from the revision, matched across the pins and between the two 1.1.0
builds. 1.1.0-preview.1 at r55 also matched 1.0.2-snapshot.3468 at r55.
Event counts differed only in `process_changed`.

A separate comparison at r57 found only `server.version` metadata changed
between 1.1.0-snapshot.3518 and 1.1.0-snapshot.3555. Pinned `help.all`, all
113 CLI method descriptions, the method and event reference, and WELCOME
fields matched, including `features: ["device_policy"]` and the 1,048,576-byte
control limit. Two-peer replay shapes and counts matched for `server.status`,
bootstrap, view and block rows: 63 app and 65 observer events. The managed
policy probe matched at r55 through r57 (102 of 102 each), and the loopback
network-plugin probe matched at r57 (13 of 13).

A seventh paired Unix replay used a fresh snapshot.3750 server at each
pin from r57 through r67, and preview.3 at r65. It ran the r55–r57
operations, read each restored view and resumed the app connection.
Each pin answered 45 of 48 requests with success and the other three with
`session_not_found`, `not_found` and `method_not_found`. Undo Close
restored the original pane, tab and session IDs. The generated name reset
kept the original session ID. Control resume kept the client ID and
rotated its token. The WELCOME fields apart from the selected revision
matched between adjacent pins, including features and the 1,048,576-byte
limit. The only reply shape change between snapshot.3750 pins was
`open` in `block_creator.list` at r58. The app saw 63–64 events, and the
observer saw 65–66. Only `process_changed` counts varied. Compared with
preview.3 at r65 and snapshot.3555 at r57, snapshot.3750 also listed
`text/plain` in the shell's `drop` claims, including in views and
`block_created` events. The catalogs and keymap also differed by build.

An eighth paired Unix replay used fresh snapshot.3779 servers at r67,
r68 and r69, preview.4 at r69, and baseline builds snapshot.3750 at r67,
preview.3 at r65 and stable 1.0.1 at r31. Each pin ran 48 requests and
received 45 successes and three expected errors. Each restored the same
pane, tab and session IDs, reset the generated session name, and resumed
the control connection with the same client ID and a different token.
On snapshot.3779, the app saw 63 events and the observer 65 at each pin.
At r68 the replay changed only the reverse method's name. On
snapshot.3779, the two names walked the same history at r68 and r69, and
the new name returned `revision_too_low` at r67. At r69 the replay found
new reply fields in `client.keymap`, `block_creator.list` and
`session.describe_block`.

A ninth paired Unix replay used a fresh snapshot.3811 server at each pin
from r69 through r73, and preview.4 at r69. Each pin ran 76 requests and
received 73 successes and the expected `session_not_found`, `not_found`
and `method_not_found`. Undo Close restored the original pane, tab and
session IDs. A transferred tab kept its IDs, the generated name reset
kept the session ID, and both names of the reverse method returned to the
last pane. Control resume kept the client ID and rotated its token. The
app saw 95 events and the observer 99, of the same 16 types at every pin.
In three rounds, only the count of `client_connection_changed` varied,
once, after the resume.

On snapshot.3811, all replies had the same shape at r69, r70 and r71, and
again at r72 and r73. At r72 the lists of block actions changed as the
r72 row describes. At r69 those lists also differ by build: snapshot.3811
puts 28 file browser and viewer actions in `actions` that preview.4
describes only in `action`, and gives them a `title` in `client.keymap`.

Two longer replays used the same pins: 131 requests for sessions,
layouts, reads and errors, and 327 for scripts, prompts, keymaps and
keys. On snapshot.3811 their replies differed only between r71 and r72,
in the members that describe actions.

A paired Unix replay on snapshot.3842 at r73 and r74 made 76 requests at
each pin. Each had 73 successes and the same three expected errors. The
app saw 95 events and the observer saw 99 at each pin. Reply shapes, event
shapes and counts matched. After normalizing fixture IDs and paths, the
catalogs, keymap and host list matched. Only the process ID differed in
`server.status`. A separate **Rename** check captured the two extra fields
in the r74 row below.

The r54 to r73 rows cite the revision notes built into the server
executables. A pin can hide fields or reject a method without turning
back all behavior on that build. On snapshot.3811 only the changes of r71
and r72 follow the pin. The build has the changes of r70 and r73 at every
pin from r69, so those two rows take the revision from the notes and
compare the behavior with preview.4.

| Revision | What changes for this client |
| --- | --- |
| r10 | Optional Tailscale `control_url`. Ignored; no new calls or capability gates are needed. |
| r11 | The terminal's `upload_begin` stops failing with `revision_too_low`. |
| r12 | `server.status` and `session.bootstrap` gain `listeners`. **Settings > Server > Details** and **Test** in **Add Remote Host** show `server.status` listeners; `session.bootstrap` listeners are ignored. |
| r13 | The terminal's `download_begin` becomes available. |
| r14 | Nothing in those calls and events. |
| r15 | The terminal's `ports` becomes available. |
| r16 | Nothing in those calls and events. |
| r17 | A `rex.ui` call sends an app client `client_prompt_requested` and waits for `client.reply`. |
| r18 | Nothing in those calls and events. |
| r19 | `focus_history.reverse` becomes available. |
| r20 | `block.close`, `session.close_window` and `session.destroy` accept the qualified boolean field `undoable`, and `client.undo_close {}` restores the caller's most recent undoable close (see the [Server API reference](https://www.superlogical.com/rex/docs/reference/api.md); the published reference documents `undoable_for_secs` instead, which is not qualified before r33). Through r32, both clients send `undoable: true` for deliberate closes; see r33 for the replacement. Empty or expired history returns `not_found`. Restoring a session needs a new attachment to read its current view and reopen its data streams. |
| r21 | A window view can carry `tiled_zoomed_block_id` even when a float has focus. Both clients draw the zoomed tile behind the floats. A separately zoomed float still fills the pane layout. |
| r22 | `session.transfer_window` moves a tab and its running blocks to another session. Observers receive the existing close/create events. Transferring the last tab leaves the source session open. In **Close session** mode, `rex-gui` requires evidence of its own close, a tab it moved to another session by command or sidebar drop, or a `child_exited` event from a pane it launched or typed into before cleaning up an empty session. `rex-gui`'s **Move Tab to New Window** creates an empty destination session, transfers the tab there, then attaches a new workspace window by session ID. `rex-tui` does not initiate transfers. |
| r23 | The filesystem block's `com.superlogical.fs.download_begin` and `com.superlogical.fs.upload_begin` transfer tar streams. These are separate from the terminal's file methods. |
| r24 | `program_resume_changed` replaces the live, command-free records for one terminal block. Inspecting the focused pane with **Show Program Resume** in `rex-gui` or Ctrl+] then r in `rex-tui` issues a deliberate `com.superlogical.terminal.program_resume_records` read. The GUI hides arguments until revealed, and `rex-tui` discards them. Neither reconnect nor server restart triggers a lookup or launches a program from either client. |
| r25 | `rex-gui` advertises `client.url.open` and handles `rex open` requests. The CLI uses the existing `client_perform_requested` event even at r24; rex-ox does not offer or act on the action below r25. `rex-gui` forwards remote loopback URLs and downloads files through the terminal before handing them to the desktop. `rex-tui` lets the user review and copy ordinary supported HTTP(S) URLs or save server files to the client machine. It can review and forward `localhost`, literal IPv4 loopback and `[::1]` URLs; the listener runs on the machine running `rex-tui`, which may differ from the machine displaying it. See [review links and files from Rex](terminal-client.md#review-links-and-files-from-rex). |
| r26 | The five creates (`session.create`, `session.new_window`, `session.new_split`, `session.new_layer` and `session.new_block`) accept a top-level `idempotency_key`. The clients send a fresh key per intentional action on r26 or later, and omit it below r26. The reply schema is unchanged. |
| r27 | A deliberate Program Resume lookup can return `source: "detected"`. On snapshot.2742, events can carry that source and the `detected` reason at older pins, but an r24–r26 lookup omits the source. The card reports only what its own records say. |
| r28 | Unix socket tunnel info reports the supplied path alongside the resolved path. Both clients continue to forward TCP only. |
| r29 | Tunnel info identifies a session's SSH agent listener. Neither client starts such a listener. |
| r30 | Eligible local status and bootstrap include device pairing status. `rex-gui` manages pairing on local servers and polls `server.status` only while the **Pair Device** sheet is open. `rex-tui` does not manage pairing. **Rex API** in **Rex Ox Diagnostics** keeps pairing details out of history. |
| r31 | A deliberate Program Resume lookup can include environment values retained by a trusted rule. Both clients discard `env` when they decode the record. **Rex API** refuses these lookups at every revision. |
| r32 | Nothing in those calls and events. |
| r33 | `block.close`, `session.close_window` and `session.destroy` take `undoable_for_secs` in place of `undoable`. The server ignores `undoable: true` without an error and closes at once. Both clients request 60 seconds by default. **Longer undo** in `rex-gui` requests 600 seconds for eligible closes with or without a prompt. See [Undo Close arguments](#undo-close-arguments). |
| r34 | Nothing in those calls and events. |
| r35 | Nothing in those calls and events. |
| r36 | `session.list_blocks`, `session.describe_block` and `target.resolve` add `layer_id` for placed blocks. `block_created` adds `creator_name`, `flavor` and `label`; `block_closed` adds the same three and `reason`. Neither client reads them. |
| r37 | Nothing in those calls and events. |
| r38 | Nothing in those calls and events. |
| r39 | Nothing in those calls and events. |
| r40 | `com.superlogical.audio.status` stops returning `revision_too_low`. Neither client calls it. Nothing else in those calls and events. See the audio block note above the table. |
| r41 | According to the server's help, the speaker data stream uses `rex.data.audio.speaker.pcm48k.stereo.v1` in place of `rex.data.audio.speaker.pcm24k.v1`. On snapshot.3133, `data.connect` still issued tickets for both; no stream was opened. Neither client opens audio streams. Nothing else in those calls and events. |
| r42 | Blocks can carry `availability` (`state`, `reason`, `message`, `retry_at`) in views, `session.list_blocks` and `session.describe_block`, and the session event `block_availability_changed` reports changes. Only blocks from a server's block plugins, or blocks it keeps because nothing offers their flavor, use it. Both clients show such a pane as unavailable and send it no terminal input. See [Block plugins from r42](#block-plugins-from-r42). |
| r43 | `block_creator.list` lists the creators that block plugins offer, with `plugin` and, while unavailable, `availability`, and adds `generation`. The server event `block_creators_changed` announces a new generation. `rex-gui` reads the list for the filesystem, tunnel and shell flavors; `rex-tui` reads it for the filesystem and tunnel flavors. `rex-gui` follows the creator generation and refreshes its cached list after a changed notification, a reconnect, an event gap or a panel request; below r43 it refreshes on `creator_changed`. `rex-tui` checks the list before each action that needs a creator. Neither client polls. See [Block plugins from r42](#block-plugins-from-r42). |
| r44 | `server.status` adds `plugins` and `plugins_generation`, the server event `plugins_changed` follows them, and `server.plugin_restart` stops returning `revision_too_low`. Neither client reads or calls them. |
| r45 | The five creates accept `host` on a block to run it on another server from `hosts.list`. Below r45 the server ignores `host` and creates the block itself. Neither client sends it. |
| r46 | According to the server's notes, requests accept `forwarded_for` and `data.connect` accepts `channel_nonce`. An invalid `channel_nonce` fails with `bad_request` from r46; an invalid `forwarded_for` failed only at r47. Neither client sends either. |
| r47 | Blocks and flavors carry `ui`, the kinds of user interface a block presents, in order of preference. Terminal blocks list `["terminal"]`. Both clients follow it from r47; see [Block interfaces from r47](#block-interfaces-from-r47). |
| r48 | A block that runs on another host carries `host`, the ID of its record in `hosts.list`. The two-server probe saw it in attach and bootstrap views, `session.view`, `session.list_blocks`, `session.describe_block` and `block_created`. The same remote pane omitted it at r47; local panes on stable 1.0.1 r30/r31 and on the newer fixtures omitted it too. `rex-gui` shows the host label in pane headers, accessible names, pane window titles and tab hover cards. `rex-tui` shows it on the pane's frame or top row. Neither client adds a label without the field. See [Blocks on another host from r48](#blocks-on-another-host-from-r48). |
| r49 | Blocks and flavors can carry `drag` and `drop`, what can be dragged out of a block and what it accepts. On snapshot.3468 terminal blocks list `drop: ["file", "directory"]`, and the file browser flavor lists `drag: true` as well. `com.superlogical.terminal.drop` and `com.superlogical.fs.drag` stop answering `revision_too_low`. From r55, `rex-gui` reads both members and calls `com.superlogical.fs.drag` to type a dragged path into a shell. From r51, it reads a terminal row's `drop` before it calls `com.superlogical.terminal.drop`. `rex-tui` reads neither member and calls no drop method. See [Terminal drops from r49](#terminal-drops-from-r49). |
| r50 | Nothing in those calls and events. According to the server's notes, a Tailscale `error` can be set while `state` is `starting`, as a notice rather than a failure, and a peer below r50 receives the same pair. `rex-gui` reports no Tailscale failure while `state` is `starting`, whatever `error` holds, at any revision. A unit test covers this; Tailscale was not enabled in the lab. |
| r51 | Adds content transfers for drops whose items the target cannot open by path. A target can return `send` refs for byte streams carrying tar. Snapshot.3468 also returns working refs when pinned to r49 or r50; snapshot.3416 refuses a pathless drop at those pins. `rex-gui` sends `com.superlogical.terminal.drop` from r51 and uses browser source refs for [copies between hosts](#browser-copies-between-hosts) from r69. From r69, both clients can use a terminal drop for [large text pastes](#large-terminal-pastes). See [Terminal drops from r49](#terminal-drops-from-r49). |
| r52 | `com.superlogical.fs.drop` stops answering `revision_too_low`. `rex-gui` calls it from r69 for a copy between hosts. `rex-tui` doesn't call it. Nothing else in those calls and events. |
| r53 | `server.status` and the `server_status` of `session.bootstrap` add `network_plugins`, and r53 adds the server event `network_plugins_changed`. Neither client reads them. See [Network plugins from r53](#network-plugins-from-r53). |
| r54 | Nothing in those calls and events, and nothing in the network plugin fixture. According to the server's notes, r54 adds `GET /api/net/dial`, a local HTTP route that connects a client through a network plugin. The route is outside the control connection, so a pinned control peer cannot show the revision. Neither client dials. |
| r55 | Nothing in those calls and events, and nothing in the network plugin fixture. According to the server's notes, a response to a request with `forwarded_for` lists the data tickets the method issued in `issued_tickets`, and each ticket belongs to the named client. On snapshot.3468 a forwarded terminal `upload_begin` issued tickets with the same members at r52 through r55. Neither client sends `forwarded_for`. |
| r56 | Nothing in those calls and events. According to the server's notes, a `data.connect` with `forwarded_for` lists its ticket in `issued_tickets`, and the server chooses the stream's channel nonce when it issues the ticket. The 1.1.0 builds list that ticket with the same members at r55, r56 and r57; snapshot.3468 lists none at r54 or r55. A `data.connect` without `forwarded_for` lists no tickets at any pin. Neither client sends `forwarded_for`. |
| r57 | `device_policy` in `server.status` and in the `server_status` of `session.bootstrap` adds the rule `network_plugins`, and the description of `listeners` says the list can shrink while the server runs. Neither client reads `device_policy` apart from `pairing`, and **Settings > Server > Details** reads `listeners` again each time it loads. The 1.1.0 servers also close an extra listener that the device policy turns off, at every pin. See [Device policy on 1.1.0 servers](#device-policy-on-110-servers). |
| r58 | `block_creator.list` adds `open` claims; observed from r58 on snapshot.3750. Neither client reads them. |
| r59 | `session.open_items` places a block beside the opener. On snapshot.3750 it returns `revision_too_low` through r58 and opens a viewer from r59. Neither client calls it. |
| r60 | The notes add the built-in viewer as a fallback; snapshot.3750 already lists the flavor at r57 and opens it at r59. Both clients use its terminal UI. |
| r61 | The notes extend `pwd` and `pwd_changed` to any terminal UI. Snapshot.3750's file browser returns its directory even at r57. |
| r62 | The file browser adds `com.superlogical.fs.selected`. It answered at r57 on snapshot.3750. Neither client calls it. |
| r63 | The viewer keeps multiple items. Snapshot.3750 reports the viewer's `many` claim from r58; the replay did not test stepping through items at earlier pins. |
| r64 | The viewer accepts file, directory and text drops according to the notes. Its `drop` claim is present at r57 on snapshot.3750. Neither client calls the viewer drop method. |
| r65 | Adds file browser action methods; `go_to` and `shortcuts` answered at r57 on snapshot.3750. Both clients continue to send terminal input. |
| r66 | Adds guest data access for blocks on another server. An empty `server.pairing.admit` request changed from `revision_too_low` to `bad_request` at r66. The notes add `guests` to pairing status; with no guests, the field was absent. A synthetic **Paired Devices** test keeps guests out of the list, including when pairing is `on` with no paired devices. |
| r67 | Two local HTTP routes let a server open a data-only guest tunnel for the desktop client. See [Guest terminal streams](#guest-terminal-streams). |
| r68 | `server.focus_history.reverse` is the new name for `focus_history.reverse`. **Navigate Back** and drag focus restoration in `rex-gui` use the new name from r68. `rex-tui` still uses the alias. |
| r69 | `client.keymap` marks a binding that belongs to a block type with `block_type`. `rex-gui` leaves that key to a pane of that type and skips the binding elsewhere. `rex-tui` does not read `client.keymap`. For a key the user bound, `rex-gui` also reads the `action` metadata of block methods. Neither client uses their `keys`. See [Block keys from r69](#block-keys-from-r69). |
| r70 | According to the notes, `client.action` can run a block action without an argument it needs. The block then asks for it, and the reply doesn't wait for the answer. `client.keymap` stops warning about a key sequence or mode key bound without that argument. The `shortcuts` action also opens the block's help view. While a Lua block waits for an answer, another `client.action` fails with `conflict`. In the lab, r69 and r70 didn't differ. Snapshot.3811 did all of this at r69 through r73, and preview.4 did none of it at r69. `block.method` refused a missing argument on both builds at every pin. `rex-gui` relies on this from r70. See [Block keys from r69](#block-keys-from-r69). `rex-tui` doesn't send `client.action`. |
| r71 | According to the notes, only terminal blocks have `clear` and `reset`. In the lab, calling either on a file browser, a viewer or a Lua block returned `{}` at r69 and r70 and `method_not_found` from r71. An accepted call did nothing on snapshot.3811 and redrew the pane on preview.4. Snapshot.3811 left both methods out of the descriptions of those blocks at every pin, and preview.4 listed them. Terminal blocks didn't change. `rex-gui` offers **Clear Terminal** and **Reset Terminal** only on terminal panes, at every revision. `rex-tui` has neither command. |
| r72 | According to the notes, the description of a block type gives each method one list of `actions`, and the method's `action` is gone. `no_palette` marks an action that is only useful as a key. An entry in `keys` names an action and has no `title` or `args`. In the lab, the built-in types had 53 actions. The lists held 30 of them at r69 through r71 and all 53 from r72, 18 with `no_palette`. Of the 84 built-in entries in `client.keymap`, those with a `title` rose from 30 to 53, with `args` from 54 to 84 and with `repeats` from 2 to 14. `rex-gui` finds a key's action in `actions`, and in `action` below r72. It takes the titles of single keys in **Settings > Shortcuts** and the repeats of held key sequences from `client.keymap`. That page lists a key sequence by the action's internal name. Neither client lists these actions in a palette, so neither reads `no_palette`. `rex-tui` reads none of these members. |
| r73 | According to the notes, an action without fixed arguments accepts `args` even if its name isn't its method's, and `client.keymap` lists their schema. A key for a method that has actions gets a `block_type`. A single key that gives `args` to an action with fixed ones is left out, with a diagnostic. In the lab, r72 and r73 didn't differ. Snapshot.3811 accepted such `args` and left out such a key at r69 through r73, and preview.4 did neither. The schema appeared from r72. The `block_type` was there at every pin and on preview.4. No built-in action has another name than its method, so only Lua blocks and plugins are affected. A key that is left out runs nothing in any client until `init.lua` is corrected. `rex-gui` shows the diagnostic, and the key goes to the pane as typing. On preview.4 the same key ran the action with its fixed arguments. `rex-tui` doesn't read `client.keymap`. |
| r74 | When a pane asks a question in the app, Rex sends `session_id` and `block_id` in the `client_prompt_requested` payload. On snapshot.3842 the file browser's **Rename** sent both at r74 and neither at r73. Both clients show the current tab number and pane position before any quoted titles. If the location is uncertain, they show a short pane ID. In `rex-gui`, a pane without keyboard focus waits in **Question from**, even if it is visible. At lower revisions or without both IDs the clients keep the host-only question. The answer still goes to `client.reply` with the original `call_id`. |
| r75 | On snapshot.3905, `server.diagnostics` returned resource counts at r75 and `revision_too_low` at r74. Snapshot.3842 returned `method_not_found`. The file browser's `com.superlogical.fs.menu` also appeared between builds, but on snapshot.3905 it returned a menu item at both r74 and r75 with the browser UI running. Neither client calls either method. |

At r26, dropping the reply to each create left one new object in the server's
session list, view or detached block inventory. The client did not resend on
reconnect. A separate lab peer re-presented each key on the same running
server and got the original object ID, without another creation. A new action
added a second object. Keys are not object IDs: the clients do not persist
keys, reuse them after a restart, or retry a create whose outcome is unknown.

**Restore Generated Name** calls `session.set_label` (see the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md))
with the selected session ID and an empty `label`. On the tested servers,
the session list, the session view, and `session_label_changed` agreed on
the generated name, including for sessions named at creation. The attached
window refreshes its view when Rex announces the change. One selection sends
one request; the app does not retry if Rex does not confirm it.

The reset is qualified on r20–r75. It was checked on preview.25 at r24,
snapshot.2683 at r20 and r25, snapshot.2742 at r21–r23, r26 and r27, 1.0.1
at r28 through r31, 1.0.2-preview.2 at r31, r32, r33 and r37,
1.0.2-snapshot.3099 at r31 through r39, 1.0.2-snapshot.3126 at r39 and r40,
1.0.2-preview.3 and 1.0.2-snapshot.3133 at r39, r40 and r41, and
1.0.2-snapshot.3317 at r41 through r47, 1.0.2-snapshot.3468 at r47
through r55, 1.1.0-preview.1 at r55 through r57, 1.1.0-preview.3 at r65,
1.1.0-snapshot.3750 at r57 through r67, 1.1.0-snapshot.3779 at r67
through r69, 1.1.0-preview.4 at r69, and 1.1.0-snapshot.3811 at r69
through r73, 1.1.0-snapshot.3842 at r73 and r74, and 1.1.0-snapshot.3905
at r74 and r75. A reset chosen before
the connection changes is discarded.
Reopen **Rename Session** on the current connection to choose it again.

Revisions 11 to 16 only add to what r10 sends. The clients offered them
without new code when they were supported. Operations that depend on
post-r20 methods or capabilities are gated on the negotiated revision, on
the server's `help.all` or `block_creator.list` catalogs, or on both (for
example, filesystem block transfers check both r23 and the filesystem
creator flavor). Optional view fields such as r21's `tiled_zoomed_block_id`
are read directly without a revision or catalog gate. When a client calls an
unavailable method, a newer server pinned below its minimum can return
`revision_too_low` while an older server without that method returns
`method_not_found`, as observed for the non-opening `server.pairing.*`
calls on stable 1.0.1 pinned below r30 versus snapshot.2742 and
snapshot.2683 (see
[Server API guide: Errors](https://www.superlogical.com/rex/docs/automate/server-api#errors)
for `method_not_found`). `rex-core` treats `method_not_found`,
`unknown_method`, `unsupported_method`, `not_supported`, `unsupported`, and
`revision_too_low` as unavailable-method errors.

From r17 a `rex.ui` call reaches eligible app clients, which answer prompts
through `client.reply` (see `client.reply` in the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)
for the prompt lifecycle; when multiple eligible apps are connected, another
app can answer). Prompts default to a 300-second timeout. In qualification
with one attached app peer and a six-second prompt (`rex.ui.input` with
`timeout = 6`), an r16 peer did not receive prompts and the Lua action
returned `why: "unsupported"` in 20 ms, a silent r17 peer caused the action
to return `why: "timeout"` after the full 6 seconds, and an r19 peer that
replied with `error.code: "not_supported"` caused the action to return
`why: "unsupported"` in 70 ms. `rex-gui`
shows an allowed question in the palette with a **From** label separate from
the script title. Recent pane input or another focused overlay, including
the sidebar **Activity** list, leaves it in a **Question from** toolbar
chip. The chip names the host for a script question or the asking pane
for a pane question at r74. Click it, use the **Command Palette** shortcut,
or press the leader then `p` to open it. If another window already has an
open question, the app asks the desktop to activate that window first.
Enter and Ctrl+Enter cannot answer in the first 300 ms, and held repeats
cannot answer. If Rex ends the question while you edit it, `rex-gui`
discards keys to the pane that regains focus until you pause for 500 ms.
A modifier alone doesn't extend the pause. A click, a change of focus,
tab, session or window, or a new field ends it. Submitting or cancelling
the question yourself doesn't start a pause.

**Allow script questions** in **Settings > Remote Hosts** applies on this
desktop. This Computer allows questions by default; eligible hosts saved
before the setting was introduced keep permission on upgrade. New remote
hosts start with it off, and Unix socket grants require absolute paths.
Sharing a host list can't grant permission or carry it over to a different
address. If a shared row disappears and returns with the same ID and address
between syncs, the app can't detect the replacement.

Closing an open question sends `cancelled: true`. Replies go only to the
control connection that asked. In `rex-gui`, switching hosts drops questions
from the old host without replying. Switching sessions on the same host
keeps the open question. `rex-tui` shows an allowed question after Ctrl+] then
`i`, and cancels it on a session switch. See the terminal client's
[script question controls and permissions](terminal-client.md#script-questions).

For a live prompt with a valid call ID, both clients decline prompts they
cannot show (including prompts from unapproved hosts, and unsupported or
invalid prompts) by sending `client.reply` with error code `not_supported`;
already-expired prompts are ignored without a reply. Another connected
eligible app can still answer. In the single-peer qualification above, an
explicit `not_supported` reply caused the waiting Lua action to return
`why: "unsupported"` instead of waiting out its timeout; if an eligible peer
stays silent without replying, the action can still wait out its timeout and
return `why: "timeout"`.

`rex-gui` keeps one question open and up to 16 waiting. `rex-tui` keeps
one. Stable 1.0.1 at r20, r24 and r31 and preview.4 at r69 sent an app one
question at a time, and told a second script `why: "busy"` themselves.
Snapshot.3811 sent an app both questions at every pin from r69. A client
without room for a question declines it with the error code `conflict`
from r73 and `not_supported` below it. No revision covers this use of
`conflict`. Snapshot.3811 turned it into `busy` at every pin from r69, and
the two older builds turned it into `failed`. So the clients send it only
at a revision that those builds can't select. In the lab, a second question
to `rex-tui` and the eighteenth to `rex-gui` returned `busy` on
snapshot.3811 at r73 and `unsupported` at r72. Snapshot.3842 returned
`busy` at r74 and r73 and `unsupported` at r72.

Revisions 18 and 19 add nothing to those calls and events besides
`focus_history.reverse` (see the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)).
At the oldest cached stop, Navigate Back asks Rex for the previous pane
visit for this identity, including visits in other tabs and sessions. The
request already moves focus and returns a cursor for the next older visit,
so the clients don't send a second focus request. There is no
`focus_history.go`; Navigate Forward starts empty and retraces the confirmed
panes in this window, which caches up to 32 places including the current one.
Choosing a pane, tab or session, or reconnecting, starts a new walk. An
unanswered reverse isn't retried. Go to Anything ranks recent places
separately. In `rex-tui`, Ctrl+] then `<` or `>` runs the same walk.

On preview.25, `help.all` (see the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)),
`session.help`, and `rex api list` describe the current build even on a
connection pinned below a method's minimum. Check a method on the pinned
connection rather than inferring its availability from the list. For
example, `session.move` already reorders sessions below r20; it isn't the
r22 cross-session tab transfer.

`session.transfer_window` (see the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md))
has no minimum tab count or expected-revision argument. **Move Tab to New
Window** needs another tab in the source. `rex-gui` checks again before
sending the transfer, but another client can remove the other tab after
that check. In that race both programs stay running in their destinations
and the empty source session stays open.

**Move Tab to Previous Session**, **Move Tab to Next Session** and **Move
Tab to Session…**, and sidebar drags to another session, accept a session's
only tab. After Rex confirms a move, `rex-gui` reads the source if **Closing
last tab** is set to **Close session**. If it has no tabs at the reply's
`revision`, the last-tab cleanup below applies. A sidebar drag follows the
tab once Rex confirms the move.

Rex Server 1.0.1, preview.25 and 1.1.0-snapshot.3555 leave `windows` out of
the view of a session with no tabs. `rex-gui` counts a missing key, null and
an empty array as no tabs, if the view has the session's ID and the expected
`revision`.

`session.destroy` likewise has no empty-session precondition. An observed
empty view is not permission to destroy the destination of a failed move.
`rex-gui` leaves the destination alone when the move isn't confirmed.

No revision from r20 through r24 added a request that waits for the app to
reply. The control message limit stayed at 1,048,576 bytes at all six pins
on preview.25. The r21 view change matters even to a client that never calls
a new method: with only `zoomed_block_id`, it would either hide the floating
pane or draw the unzoomed tiles behind it.

The snapshot.2742 comparison included clipboard and notification events,
configuration reload, and an onboarding block. It did not cover every kind
of program status event or Tailscale sign-in and approval.

## Block keys from r69

Bind a file browser action in `init.lua` with a single key to keep that
key in the file browser. For example, with
`rex.bind("n", "com.superlogical.fs.rename")`, **Rename** opens on n in
the browser and n types in a shell. The browser can treat the key as text
in its filename field. In the main window, sequences and mode keys can
still run from any pane. Rex decides whether the action applies there.

### Sequences and mode keys

An unfinished sequence belongs to its window. A focus change alone doesn't
cancel it. A mouse press outside the key hint card, leaving the window,
composing text (even a commit without preedit), a new connection or a new
keymap cancels it. On Wayland, a single ASCII letter committed by an input
method such as IBus counts as a key press in every window, so it can
complete a sequence. The same rules apply to the leader key. Scrolling
doesn't cancel a sequence.

The last key decides what runs. App commands have the same requirements
as when you press a single shortcut. A sequence takes priority over a
`block_type` binding on its last key. For a block action in `client.keymap`,
`rex-gui` checks the pane that receives typing in that window. If there's
no such pane, it isn't visible yet or the session isn't attached, the
window shows a notice and consumes the key. Repeats stay with the original
pane.

A separate tab or pane window runs only pane actions its pane's type lists
in a fresh `block_creator.list`. It shows a notice for an unlisted action,
a stale or missing list, or a binding that needs a general call to pass
arguments. A general script can act on shared focus even with a pane ID.
Only the main window runs it.

In the main window, when a sequence, a mode key or a binding without
`block_type` names a server action, `rex-gui` sends one of two requests.
`client.action` names the action, and Rex looks it up in its current list.
`block.method` calls the method behind the action directly. `rex-gui`
chooses when the key is pressed:

- From r70, every server action goes out as `client.action`, except on a
  pane that another host runs. An action of the pane's own type goes out at
  once, even if the binding supplies arguments or a direct call on another
  host is still running. Rex keeps it in order with typing. Other server
  actions use the queue for ordered requests.
- Through r69, and at any revision on a pane another host runs, `rex-gui`
  can call a listed action of the focused pane directly if the binding has
  no arguments. It checks `actions` and the method's `action` in
  `block_creator.list`. It sends `block.method` once with any arguments Rex
  fixed for the action. For **Rename** and **Filter This Folder** without
  arguments in a file browser on another host, it shows a notice instead.
  Other server actions use `client.action`.

Server actions chosen from the command palette use `client.action`. The
main window also uses `client.action` if the pane's type doesn't list the
action or the list isn't fresh. A plugin reload can change what the action
runs. The request names the pane that received the shortcut. A queued
`client.action` goes out on the connection it was chosen on or not at all.
If that connection is replaced first, the user gets a notice.

The difference matters for an action that opens a text field in its pane, as
a Lua block can. Rex holds later `client.key` requests on the connection
until it has answered a `client.action` request. On 1.1.0-snapshot.3779 and
1.1.0-preview.4, which stop at r69, the answer comes when the action ends,
so what the user types never reaches the field. `block.method` doesn't hold
the keys. From r70, according to the server's notes, the answer doesn't wait
for the user. In the lab, 1.1.0-snapshot.3811 at r70 to r73 answered within
2 ms, and a key sent right behind the action landed in the field in every
try. When another server ran the pane, the same build at r73 gave no answer
and held the key while the field was open.

From r70 a key can also run an action without an argument that the action
needs. The block then asks for it. On snapshot.3842, **Rename** and a Lua
block's `self:input` can ask in the app even at r73. The question can wait
in **Question from**. Wait for the field before typing.

On snapshot.3811 at r73, sequences opened fields in the file browser
(**Rename** and **Filter This Folder**), a folder viewer (**Filter List**)
and a Lua method that asks for its missing argument. The text typed next
went into the field. An action that doesn't ask shows Rex's reason, such as
"Go to Folder needs the path of a folder." Rex refuses a direct call without
the argument.

While a Lua block waits for an answer to its own question, Rex refuses
another `client.action` on that block with `conflict`, and the notice says
that the block is waiting for an answer. A direct call waits instead. The
file browser accepted other actions while its **Rename** field was open.

After a click in the main window, an action from a key goes to the clicked
pane, even before Rex's new view arrives. Once Rex confirms the click,
`rex-gui` can still send the action and typing to that pane during a slow
refresh, unless Rex announces a newer change or the refresh fails. In the
Quick Terminal, an action is dropped with the same notice as a key while a
late focus move leaves the pane in doubt.

In these cases `rex-gui` drops the action and shows **Input wasn’t sent
while refreshing the session.**

- At every revision, a pane action needs a current attachment, even if
  Rex resumed the client and typing already works. This also applies when
  the list lacks the action or it belongs to another pane type.
- When a new view shows that another client moved focus, a pane action is
  dropped until that pane is drawn. Before the view arrives, `rex-gui` may
  not yet know that focus moved. It drops pane actions during a slow
  refresh if typing has no pane to go to.
- While a local move leaves the typing destination unknown, `rex-gui` drops
  server actions from keys rather than send them to the previous pane. This
  can happen after **Focus Next Pane**, a directional move, a split, or a
  switch to another tab or session. It also drops the action if it would
  pass a key still waiting for focus, or if a direct call after a click
  would have to wait behind another call. The typed keys keep their place.
- While **Undo Close** restores several tabs or panes, every server action
  from a key is dropped. Typing waits for the pane the undo returns to, and
  the pane on screen can be one that was just restored. The refusal lasts
  until the returned view is drawn.

A refusal shows the action's title, if any, and Rex's reason. On a timeout,
the notice asks the user to check for changes before trying again.

A held key runs its action again when Rex marks the action with `repeats`.
`rex-gui` skips a repeat while the same `client.action` request waits for
its turn or its answer. A repeat already sent can still take effect after
release. The repeat filter lets a new press through, but a full direct-call
queue can drop it. In an X11 lab on snapshot.3811 at r73, with 300 ms of
delay each way, a sequence held for two seconds moved a viewer to the fourth
file of a folder and the file browser's selection to the fifth. Both stayed
there after the release.

### Direct calls

Direct calls run in key order, but not in order with typing and other
requests. On 1.1.0-snapshot.3788 and 1.1.0-preview.4 at r69, an X11 lab ran
an action that opens a text field with Ctrl+B, I and then typed into the
field. Rex can also handle a key before the method if both arrive together:
with no gap on a local socket, 4 of 40 keys went to the block instead of the
field. With a gap of 2 ms, none of 40 did.

Rex can also run two `block.method` calls out of order. With **Select Next
Item** and **Open** sent to the file browser with no gap on a local socket,
**Open** ran first in 27 of 40 tries on 1.1.0-snapshot.3788 and 23 of 40 on
1.1.0-preview.4. `client.action` kept the order every time. `rex-gui`
therefore runs these calls one at a time, in key order. The next one goes
out when the one before it is answered, or 250 ms after that one was sent. A
text field gives no answer while it is open, so the limit keeps the next
action from waiting for it. Typing and the queue for ordered requests don't
wait.

Up to eight calls can wait. A ninth is dropped, and so is a repeat from a
held key when the same action is already waiting for that pane. Before a
waiting call goes out, `rex-gui` checks that the connection, the attachment
and the session are the same, and that the same window still shows the pane.
Otherwise it drops the call. A reconnect or a closed connection empties the
queue. None of these drops shows a notice.

A block type can mark an action as one for keys only, as a Lua method with
`palette = false` does. Through r71, snapshot.3788 and snapshot.3811 leave
such an action out of `actions` and describe it in the method's `action`
field, under the method's name. From r72 it is in `actions` with
`no_palette`. A key uses either form, because the user chose the action by
binding it. The command palette must not offer these actions: some need
text, such as **Rename**, and others move in a list.

A pane's action follows the session server's list even when another host
runs the pane. The list holds only the session server's own block types,
each with that server's `host_id`. The pane has the other server's
`host_id`, and its `host` is a `hosts.list` record ID, so neither matches a
row. Rex uses the same list for `client.action`: with two private servers on
1.1.0-snapshot.3788 and 1.1.0-preview.4, it took the method and arguments
from the session server's plugin and ran them in the other server's pane. An
action that only the other server's plugin has is refused.

On a pane that another host runs, both requests failed when an action
lacked a required argument. The pairs tried were every combination of
snapshot.3811 and preview.4, and two snapshot.3842 servers at r73 and r74.
On the latter pair, `client.action` and `block.method` both returned
`bad_request` for **Rename** without `name` and **Filter This Folder**
without `text`. Neither sent `client_prompt_requested`.

Instead of making those direct calls, `rex-gui` shows the browser's default
keys, `r` and `/`. It doesn't send them. They can type into an open field
or run a different action. With `client.keymap` overrides in the r74 lab,
they moved the selection down and up. A binding that supplies arguments
still goes to Rex.

Known limits:

- With `REX_OX_API_REVISION=69` on snapshot.3811 or snapshot.3842, a
  sequence for **Rename** is refused, because the direct call lacks the new
  name. Remove the cap to use the highest shared revision.
- From r70, an action that works for a while holds back typing and focus
  changes in every pane until it asks for text or ends.
- Below r69, a main window sequence for an action missing from `actions` uses
  `client.action`. If the action opens a text field, the field gets no keys
  from this client.
- A Lua method without a `title` has no listed action. In the main window
  a sequence for it uses `client.action`. On snapshot.3811 at r73 as at
  r69, Rex answers only when the method ends. A text field it opens gets
  no keys from this client.
- From r69, `rex-gui` sends a single key bound to a pane action as pane
  input. When another host runs the pane, Rex 1.1.0-snapshot.3788 and
  1.1.0-preview.4 at r69, 1.1.0-snapshot.3811 at r73 and 1.1.0-snapshot.3842
  at r73 and r74 hold later keys on the connection until a Lua field opened
  that way closes. A key the block type defines itself doesn't hold them,
  and neither does a sequence that uses a direct call.
- If a direct call gets no answer in 15 seconds, or the connection is lost
  first, `rex-gui` shows nothing. A text field in the pane can stay open
  longer than that. If Rex refuses the action or it fails after that, the
  user gets no notice.
- Text typed right after a second direct call can reach the pane before that
  call does, because typing doesn't wait for a call that hasn't gone out
  yet.
- Through r69, an action that went through `client.action` can still be
  running when the next one goes out as `block.method`.

### Single keys

Rex reports `block_type: "com.superlogical.fs"` for the **Rename** key. It
matches the pane's `creator_name`, not its `com.superlogical.fs.browser`
flavor. `rex-gui` sends a matched key as ordinary pane input instead of
running an app shortcut or later binding. Rex decides what the key does.
A different pane skips the binding. Local fields, copy-mode controls,
modes and pending sequences keep their precedence. Copy mode ignores a
remaining block binding instead of passing it to the pane.

On two snapshot.3842 servers at r74, a single key bound to a Lua method
that calls `self:input` opened an inline field. Neither the `client.key`
request nor the next key got a reply until another client pressed Esc.
The next key then reached the pane outside the field. `block.event` and
`client.action` also held the next key. With `block.method` the next key
reached the field. `client.keymap` requires clients to send `block_type`
keys as input. Neither the binding nor the action says whether the method
will ask a question. The client can't safely substitute a direct call.

For a Lua action that calls `self:input` on another host, give the method a
`title` and bind a sequence without arguments. With a fresh list that
includes the action, `rex-gui` can then use the direct call.

On a non-Latin layout, write Ctrl and Super bindings with the Latin letter
or a position such as `super+[KeyA]`. Letters without Ctrl or Super match
the character typed. Neither r69 build ran `ctrl+[Numpad4]` in the X11 lab.

**Settings > Shortcuts > Host bindings and overrides** lists each block
binding's exact key, pane type and source. It shows the action's title
when Rex sends one and its name otherwise. Search for `key:G` or `key:g`
to inspect the two spellings separately. These rows are read-only. They
do not reserve an app shortcut or change its hint.

On X11 at r69, `rex-gui` sent n, Shift+G and Ctrl+J to a shell and ran
the configured actions with the browser focused. The browser's filename
field took n and Shift+G as text in the workspace and in its own pane
window. Reloading the server config changed the **Rename** key without a
reconnect. On a French X11 layout, `?` took priority in the browser but
left the app shortcut active in the shell. A `super+[KeyJ]` binding
matched by position. The PTY lab saw the same browser actions, text entry
and local command handling in `rex-tui` at r67 and r69.

The same snapshot at r67 reports `n` without `block_type`. `rex-gui`
then sends the action when a shell has focus. The server replies
`conflict` because the action belongs to another block type. The shell
does not receive the key, and the app shows the refusal. The lab reply
had status 409. Leave the cap unset on a server that supports r69.
If you need an older revision, remove the conflicting custom binding
and use the browser's own keys.

At r69, a keymap notification can change `config.hash` without changing
`generation`. On snapshot.3779, the keymap, status and bootstrap hashes
matched. With no config file, `client.keymap` reported `exists: false`
and still included a hash. The client checks the hash and server instance. If a
notice during a read names a different keymap than the reply, it reads
again. The `keys` members on block types and actions could support a
pane-specific key guide. Neither client displays them.

## File viewer and `session.open_items`

Both clients use the viewer's terminal interface. They do not call
`session.open_items`; the file browser can open a viewer beside itself
when you press Enter on a file. Enter on a folder stays in the browser.
At r67, both clients displayed text and CSV, took viewer keys, resized
and restored the same viewer with **Undo Close**. `rex-gui` drew the PNG,
showed the terminal icon and used the filename as the accessible label.
`rex-tui` showed the filename and image dimensions with no image or pane
icon. On X11 the viewer took focus on click, and dragging a browser
path into a shell still typed the path. A desktop file drop onto the
viewer left it unchanged without a visible notice. The browser sent
`pwd_changed` after changing folders. Its title followed the folder,
but new shell tabs and splits used the default folder. Shell creation
reads the shell process's directory.

## Tab transfer placement

The [headless probe](lab.md#check-tab-transfer-placement) passed all five
cases on preview.25 (r22, r24), 1.0.1 (r22, r31), 1.0.2-snapshot.3468
(r55) and 1.1.0-snapshot.3555 (r57).

| Caller attachment | Valid `before_window_id` | Source or stale anchor |
| --- | --- | --- |
| Source only or both | Inserts immediately before the anchor | `not_found`; both sessions unchanged |
| Destination only or neither | `conflict`; both sessions unchanged | `conflict`; both sessions unchanged |
| Attach to source, move, then detach | Move remains in place after detach | Not tested |

Rex reports `stream is not attached to session <source session ID>` when
the source attachment is missing. Successful moves kept the block IDs and
PTY processes. With `focus: false`, the destination's active tab did not
change. After its only tab moved, the source stayed listed, its view omitted
`windows`, and the view revision matched the transfer reply.

## Terminal drops from r49

When `rex-gui` can confirm that a pane's server runs on this machine and sees
the same files, a drop pastes the original paths and calls no drop or upload
method. For other panes it calls `com.superlogical.terminal.drop` from r51 to
r75, if the pane's row lists every kind in the selection under `drop`. It
never sends `path`. See [how `rex-gui` drops](#how-rex-gui-drops). At other
revisions it uses the **Insert File…** upload for up to 16 files.

### Method schemas

`rex api describe` reported the same schemas on 1.0.2-snapshot.3468,
1.1.0-snapshot.3518 and 1.1.0-snapshot.3555. Pass `session_id`, `block_id`
and the method's fields under `args`. In the shapes below, `?` means a
field can be omitted. Object schemas do not allow additional properties.

```text
Cell = { x: integer, y: integer }
Item = { kind: string, name?: string, mime?: string,
         size?: integer | null, path?: string, ref?: string, data?: string }
Send = { item: integer, ref: string }

com.superlogical.terminal.drop, com.superlogical.fs.drop
  args:   { at?: Cell | null, items?: Item[] | null }
  result: { send?: Send[] | null }

com.superlogical.fs.drag
  args:   { at?: Cell }
  result: { items?: Item[] | null }
```

- Cells use zero-based columns and rows. An omitted drop position has no
  position; it is different from the top-left cell at `(0, 0)`.
- `kind` is `file`, `directory` or `data`; treat other values as `data`.
  `name` is a basename, `mime` has no parameters, and `size` is in bytes
  when known. An empty file has size zero. `data` is base64 with up to
  64 KiB of content across one drag.
- `path` is an absolute same-host hint. For a local shortcut, require
  matching, nonempty `host_id` values for the live block and the trusted
  local server. A local connection alone proves neither the block's
  machine nor its account. Never send the source item's `ref` in a drop.
  The target can still ask for content if it cannot read a path.
- Each `send` entry is a zero-based item index and a target data ref. No
  `send` entries means the target needs no content. A `refused` error
  declines the drop before transfer and supplies a user-facing reason.
- Call a drop only for a block that advertises the item kinds. Call
  `com.superlogical.fs.drag` only for a block that advertises `drag: true`.
- At r55 and r57 over a Unix socket, `com.superlogical.fs.drag` answered
  for the row at the cell when it was asked, with one item that carried
  `path`. Headings, blank rows and the footer returned no `items`. The
  call changed no selection, focus or file. At r57 a symbolic link gave its
  own name and path with its target's `kind`, and a link that leads nowhere
  was refused.

### Content transfer and the revision gate

The server's r51 notes describe copies for items the target cannot open by
path. An older terminal can paste a readable same-machine path. For each
requested copy, use `data.connect` on the target block with `data_ref_id`
set to the returned ref and `subprotocol: "rex.data.bytes.v1"`. Send one
uncompressed tar with exactly one top-level file or directory per ref,
then an empty binary message. A directory tar includes its contents.
The target names the copy from the item. A target ref can be opened once.
The notes also describe a browser source ref that supplies the tar, which
this probe did not use.

Unlike `upload_begin` batches, drop streams can finish one item at a time.
The server uses its last stream close for the result of the whole drop.
Check every close status before reporting success; stream closes can
arrive out of order. The probe sent the files serially and read status
1000 for every completed item. An earlier 1000 did not mean the drop was
committed: interrupting the next stream discarded the earlier copy.

| Server build and negotiated revision | `help.all` lists terminal drop | Terminal row `drop` | File without `path` |
| --- | --- | --- | --- |
| 1.0.1 r31 | No | Absent | `method_not_found` |
| 1.0.2-snapshot.3416 r49 and r50 | Yes | `file`, `directory` | `refused`, no transfer or input |
| 1.0.2-snapshot.3468 r48 | Yes | Absent | `revision_too_low` |
| 1.0.2-snapshot.3468 r49, r50, r51, r52 and r55 | Yes | `file`, `directory` | Returned one ref and accepted the tar |
| 1.1.0-snapshot.3518 and 1.1.0-snapshot.3555 r57 | Yes | `file`, `directory` | Returned one ref and accepted the tar |

Snapshot.3468 exposes its copy behavior even when pinned below r51.
`help.all` and the live row alone do not distinguish copy support:
snapshot.3416 has both declarations and still refuses the copy. Below
r49 the terminal row omits `drop`. At the newer pins, an onboarding block
omitted `drop` and rejected the terminal method with `conflict`. No lab
terminal advertised a list without `file`.

### Comparison with desktop drops

The [terminal drop probe](lab.md#check-the-terminal-drop-method) used raw
control and data peers on private Unix sockets. For the copy cases it
omitted `path` even though the test ran on one machine. Each target was a
raw PTY reader in an unfocused split, with a second reader to detect input
sent to the focused pane. The desktop comparison used the existing
`file_drop.py` driver on X11 and native GNOME Wayland, with distinct lab
servers for This Computer and the saved remote host.

| Selection | Desktop path below r51 | `com.superlogical.terminal.drop` |
| --- | --- | --- |
| Three remote files | One `upload_begin` batch pastes three paths from terminal storage. | Three tar streams paste the same ordered names from terminal storage in a running program. |
| One remote folder | Opens **Upload to Pane Folder…** confirmation. **Cancel** sends neither upload request and types nothing on either server. | One tar stream copies the folder, including a nested file and empty subfolder, and pastes the folder path. |
| 17 remote files | Shows a notice and sends no upload. | 17 serial tar streams copy the files and paste all 17 paths together. |
| One file on This Computer | Pastes the original path with no upload and no copy. | Pastes the readable original path with no stream and no copy. |
| Interrupt after sending one item and part of the next | Closing the second upload stream before its end marker closed the sibling with 1001. | The first stream had returned 1000. The second was closed before its end marker. |

Each interruption was the first transfer in a separate lab. The upload
tree held only server lock entries before the transfer. Neither method
left new files or input at one or 65 seconds. Both left two new nested
directories at both samples: a parent directory and its empty child.

The four raw drop cases matched on snapshot.3468 at r51, r52 and r55,
and on snapshot.3518 and snapshot.3555 at r57. Copied bytes matched, and
both paths pasted shell-readable paths into the release pane, with a
trailing space and no Enter or change of focus. At an idle Bash prompt,
a separate pathless drop on the three snapshots at their default pins
copied the file into the shell's working directory and pasted `./name`.
The same copy in a running program went to terminal storage. On the same
three snapshots, a drop with one readable path hint and one missing path
hint returned a `send` ref for the missing item. Rex created a directory
in the shell's working directory before any stream opened. A readable
path can also paste immediately. So a client that wants to ask the user must
do it before calling `com.superlogical.terminal.drop`; waiting for `send` is
too late. `rex-gui` doesn't ask: it sends no path, a copy never replaces
anything, and nothing is typed before everything has arrived.

All 12 cases of the drop probe passed with the same results on
1.1.0-preview.4 at r69 and 1.1.0-snapshot.3811 at r69 through r73. The
terminal listed `file`, `directory` and `text/plain` at each pin.

These are Linux Unix-socket results. This comparison did not test the Mac
client, file browser content streams, or drops over SSH. Its cancellation
rows cover a running program and an interrupted data stream.

### Limits, order and closes

A second study used raw peers on snapshot.3468 (r51 and r55), snapshot.3555
(r57), preview.3 (r65), and preview.4 and snapshot.3784 (r69). Over SSH, it
used a private `sshd` on the same machine, with and without 50 ms of delay.

- **Sizes:** In a running program, a file over 100 MiB is refused in the
  method's reply. A folder over 1 GiB is refused only after all of it has
  been sent, with close 4006 and no explanation. At an idle prompt neither
  limit applied.
- **Order:** From preview.3 the server takes items strictly in order, and a
  later stream can wait minutes for its turn. Waiting for one item's close
  before sending another item's end message can deadlock.
- **Concurrency:** With 50 ms of delay over SSH, a folder and 200 small files
  took 52 s one at a time and 7 s with eight streams.
- **Names:** A taken name gets a number, and nothing is replaced or merged.
  An item's name is refused if it holds a control or format character, other
  than U+200C and U+200D. The set was the same on snapshot.3468 and
  snapshot.3784. At a prompt, a taken name of 255 bytes closes with 1011.
- **A folder where the shell can't write:** The method refuses the drop in its
  reply. `upload_begin` accepts the same file, because it writes to terminal
  storage.
- **Closes:** 4006 means that Rex discarded the drop. 4000 (`block closed`)
  means that the pane closed.
- **Server restart:** After a kill in the middle of a copy at a prompt, the
  hidden `.rex-fs-` folder was gone once the restarted server's socket was
  up. In a running program, a partial copy stayed in terminal storage after
  SIGKILL.

### How `rex-gui` drops

The code is in `crates/core/src/terminal_drop.rs`.

- It reads the whole selection first and stops at 256 items, 1 GiB or 25,000
  entries, so no refusal has to wait for the bytes.
- It checks the pane and queues the request in one turn. It opens streams only
  if the reply asks for each item once, with distinct refs. A lost or
  unexpected reply ends the drop, and nothing is sent again.
- It sends items in order over at most eight streams. The last end message
  still unsent, across all streams, commits the drop. Before it, a stop
  sends no further end message and Rex discards the drop.
- After it, 1000 on every stream is success and 4006 means that nothing was
  typed. Any other ending, or 120 s without one, is an unknown outcome.
- A drop of 1 to 16 plain files goes through `upload_begin` if a name is
  longer than 250 bytes or has a character that the method refuses, if a
  transfer is already running in the window, or if the server answers the
  request with an error. The last case applies only to files of at most
  100 MiB, and no content has been sent by then.

`file_drop.py` passed with `rex-gui` on X11 at r51 and r55 (snapshot.3468),
r65 (preview.3), r69 (preview.4 and snapshot.3784) and r70 through r73
(snapshot.3811), and on headless GNOME Wayland at r55 (snapshot.3468) and
r69 (preview.4 and snapshot.3784). The snapshot.3811 runs used a Python
GTK 4 drag source in place of the `gjs` one. One more X11 run at r69 reached
the server through a private `sshd` with 50 ms of delay. A 1 MiB file took
about 0.35 s from release to the typed path, and a folder with 200 small files
took 6.8 s. The upload route passed on both backends at r31 (1.0.1) and on X11
at r20 (snapshot.2683). No desktop run covered a second machine, a full disk,
or a server on macOS or Windows.

### Browser copies between hosts

From r69, `rex-gui` compares the browser and destination `host_id` values
in the session view. A pane on the workspace server must match
`server.status`. A pane on another server must also have a `host` record
ID. Two panes on the same host can insert a shell path without a copy.
A copy requires different host IDs and a source `drag` and destination
`drop` that cover the selection.

A raw peer checked both directions between two isolated Unix servers on
1.1.0-preview.4 at r69, 1.1.0-snapshot.3811 at r70 through r73,
1.1.0-snapshot.3842 at r74 and 1.1.0-snapshot.3905 at r75. Each
`com.superlogical.fs.drag` returned one `drag:` ref. `data.connect` on
the source block supplied a tar, an empty message and close 1000. The
client checks the single root, file size and archive in private staging.
Rex follows a top-level link before sending its contents, so the client
rejects link rows. It also rejects links in the archive.

The client sends a new archive, not the source path or ref. It omits
`at` to copy into the receiving browser's open folder. In the probe,
`com.superlogical.fs.drop` numbered both a file and a folder whose names
were taken. The existing entries stayed intact. The copy included a
nested file and an empty folder. Each browser item became visible on its
own close, so the client sends only one per browser drop.

For a shell, one `com.superlogical.terminal.drop` carried both names.
Interrupting the second stream before its end message left the raw PTY
empty. Completing both streams delivered the two new paths in order with
a trailing space and no Enter. Focus stayed in the source browser. Stable
1.0.1 at r31 offered none of the three methods.

On X11 with snapshot.3905 at r75, `rex-gui` copied a folder into a file
browser and a file into an unfocused terminal in each direction. The lab
checked the numbered folder, nested file, empty folder, original contents,
received path, copied bytes and unchanged focus. **Cancel** while reading
a folder with 3,600 extra files removed staging and left the PTY empty.
Both servers used private sockets on one machine. This check didn't cover
Wayland or SSH.

## Block plugins from r42

A server's configuration file can declare block plugins with `rex.plugin`.
A plugin is a separate program that offers block creators, and its blocks
sit in panes like any other. Revisions r42, r43 and r44 report what those
plugins and their blocks are doing. A lab on 1.0.2-snapshot.3317 ran a
synthetic plugin with one creator and placed one of its blocks beside a
terminal. Peers at r20, r31 and r41 through r47 were connected to the same
server at once, attached to the session, and read the views, the block
inventory, `block_creator.list` and `server.status` after each step:

| Step | Block `availability` at r42–r47 |
| --- | --- |
| Plugin exits with an error | `unavailable`, `plugin_crashed`, then the same with `retry_at` |
| Plugin starts again on its own | `unavailable`, `restoring`, then available |
| `server.plugin_restart` | `unavailable`, `plugin_restarting`, then `restoring`, then available |
| Plugin removed from the configuration and reloaded | `unavailable`, `plugin_removed` |
| Plugin added back | `restoring`, then available |
| Server restarted without the plugin | `unavailable`, `creator_missing` |
| Plugin added back after that restart | `starting`, `restoring`, then available |

Each change sent `block_availability_changed` to the r42–r47 peers. At r20
through r41 the block looked available throughout and no event arrived.
Creator `availability`, `block_creator.list` `generation` and
`block_creators_changed` appeared from r43; the creator list at r20–r42
omits plugin creators altogether. `plugins`, `plugins_generation` and
`plugins_changed` appeared from r44, and `server.plugin_restart` returned
`revision_too_low` below r44. Both generations started again after a
server restart.

Calling a plugin block's method while its plugin was down failed with
`block_unavailable` (status 409) at every pin from r20 to r47, as did
creating a block from the stopped creator. The server's notes say a peer
older than r42 gets `conflict` (409) instead. At r41, an undoable
`block.close` of the unavailable block and `client.undo_close` both
succeeded, and the block came back still unavailable.

Both clients read `availability` from the session view and handle
`block_availability_changed`. Any `availability` object means the pane is
unavailable, whatever its `state` says. The pane keeps its place, size and
focus. Below the heading `Pane unavailable`, the pane shows the server's
`message` as a sentence, or `Rex did not say why.` when it has none, and
`Rex will try again on its own.` when `retry_at` is present. A terminal
pane with room also says `Typing here is discarded until the pane is back.`
`rex-gui` draws the card over a terminal's last output and in a pane it
cannot draw; `rex-tui` draws the card in a pane with no output and a badge
over a drawn terminal's last output. Both clients discard terminal input
and pending input addressed to an unavailable pane, and offer it no size.
When the event reports recovery, the client reads the session view again
and can show what changed with it. The client never calls
`server.plugin_restart`. At r41 and below neither field nor event arrives,
so a plugin block keeps the old placeholder and terminal input is
unaffected.

With `rex-gui` attached, the block first became unavailable with
`block_unresponsive` ("the block stopped responding") rather than
`plugin_crashed`. `rex-gui` shows the pane in its own window with the same
state and input rules as the main window.

In isolated X11 and PTY labs at r47 and capped at r41, typing in the
terminal beside the plugin block reached the shell before the plugin
stopped, while it was unavailable and after it came back. The lab plugin could not
declare a `ui`, so at r47 it showed the placeholder for a block without one;
see [Block interfaces from r47](#block-interfaces-from-r47).

Neither client creates plugin blocks, and neither reads the plugin
generation or `plugins_changed`.

## Block interfaces from r47

From r47 the server lists the interfaces a block offers in `ui`, preferred
first, on every block row: in `session.view`, the views in `session.attach`
and `session.bootstrap`, `session.list_blocks`, `session.describe_block` and
the `block_created` event. A server omits `ui` for a block that offers
nothing, so the clients treat a missing list and an empty one alike.

What each client does with a block depends on the revision it negotiated:

| Negotiated | `ui` on the row | The client treats the block as |
| --- | --- | --- |
| r47 or newer | lists `terminal` | a terminal, whatever its flavor and wherever `terminal` sits in the list |
| r47 or newer | lists only entries the client does not know | a placeholder that names the entries, with no terminal input, stream or ownership claim |
| r47 or newer | missing or empty | the onboarding card if the flavor is the onboarding block's, otherwise a placeholder |
| below r47 | never sent | a terminal if its flavor is a terminal flavor or it has none, the flavor rule that applied before r47 |

`terminal` is the only entry the clients support. They skip entries they do
not know and use the first one they do, so `["example-canvas", "terminal"]`
is a terminal. The placeholder for a list with no known entry reads "This
client cannot display `flavor` yet. It offers the interface `name`." A row at
r47 or newer with a missing or empty list instead reads "This client cannot
display `flavor` yet.", or "This client cannot display this pane yet." when
the row has no flavor. Below r47 a flavorless row is a terminal and shows no
such placeholder.

The decision is made again every time a view or a block row is read, so a
block whose `ui` changes between two views, as one can after its creator
returns, changes with them. The same decision serves the visible pane,
cached tabs in the sidebar, ownership claims, stream requests, terminal
input and separate pane windows, in both clients. The clients draw no
interface other than a terminal and load no plugin code to draw one.

The lab server cannot produce a list without `terminal`, one with several
entries or an empty one: 1.0.2-snapshot.3317 drops `ui` from a plugin's
welcome and from its `block.create` reply, so a plugin block has none. Those
cases rest on fixture tests that feed synthetic rows through each client.

In isolated X11 and PTY labs, `rex-gui` and `rex-tui` typed into a shell at
r47 on 1.0.2-snapshot.3317, at r41 with the client capped, and at r31 on
stable 1.0.1. Each run confirmed the shell markers with `terminal.format`:
one before a view refresh, one after it, and one after a relay dropped
`session.view` and the client reconnected. The shell was owned by the typing
client at each check. On 1.0.2-snapshot.3317 at r47 and r41, the synthetic
plugin block without `ui` showed "This client cannot display
example.lab.pane yet." in both clients, and text typed while it had focus
reached neither the shell nor the plugin. Stable 1.0.1 has no block plugin
support.

On 1.0.2-snapshot.3317, `config.hash` in `client.keymap` and
`server.status`, and in `keymap_changed`, was the same at every pin. With
no bindings in the file, adding a `rex.plugin` line kept the hash at
`008c…`. Changing the file to a binding without the plugin line changed
it to `1bf0…`, and adding the plugin line beside the binding changed it to
`e502…`. After a server restart with both lines the hash stayed `e502…`,
while `config.generation` restarted at 1 and `instance_id` changed.
Compare `hash` and `instance_id` together and do not assume what the hash
covers. 1.0.2-snapshot.3133 still documents the hash as the file's
SHA-256. This is a change of the build, not of a revision.

### Creator and keymap refresh

At r43 and newer `rex-gui` compares the `generation` in
`block_creators_changed` and in `block_creator.list` replies with the
applied one. The first attachment, every reconnect, a different generation
and an `event_dropped` gap each start a `block_creator.list` read. So does
the per-session `creator_changed` event. In ten plugin reloads on each
build, it came 15 to 26 ms after the request on 1.1.0-preview.4 and 16 to 22
ms on 1.1.0-snapshot.3788, and the reads after it returned the new list.
`block_creators_changed` came about 250 ms after the request. File transfer
and other features that need the list also read it when there is no fresh
one. Running an action and switching sessions on the same connection don't.
Several notices in a burst share one read, and a notice during a read causes
at most one follow-up. A reply from another connection or an older request
is dropped. So that a gap can't hide a change, a reply counts only if its
sequence number is at or past the gap, even when its generation matches. A
list is fresh until a notice, a gap or a reconnect starts a read, and again
once that read succeeds. If the read and any follow-up fail, the list stays
stale until something else starts a read. Until then the main window uses
`client.action` for pane actions at every revision. A separate window shows
a notice instead. Other features keep using the last list read on the
connection.

A fresh list doesn't mean that the pane is ready. In a lab on
1.1.0-snapshot.3788, a sequence pressed as soon as Rex answered a reload
had no effect in any of 20 tries. One screenshot shows Rex's refusal while
the plugin was restarting. With the sequence 0 to 343 ms after the answer,
16 of 50 tries had no effect. Below r43 `rex-gui` ignores
`block_creators_changed`.
`rex-tui` keeps no creator list; it checks the list before each transfer or
forward that needs a creator and reports when the creator is missing.
Neither client polls.

`rex-gui` identifies its `client.keymap` by `config.hash` and, when an
event carries it, `config.instance_id`. A `keymap_changed` event with the
applied hash, and the applied `instance_id` if it has one, causes no
request when no read is in flight. A burst causes one read, and a notice
during a read causes at most one follow-up. A reply from another connection
or an older request is dropped. A refresh keeps an active mode the new
keymap still defines and keeps Settings shortcuts. It removes a mode the
new keymap no longer defines, as before. `rex-tui` uses its local key
bindings and keeps no server keymap.

A creator whose `availability` state is not `available` is not available.
File transfers and port forwards check the list before they start and fail
with a plain sentence when the creator is missing or stopped.

## Blocks on another host from r48

A server can run a block on another server from its `hosts.list`. In a
lab, a second 1.0.2-snapshot.3468 server was added to the first server's
host list with `hosts.put` and a `unix://` endpoint. A session on the
first server got a local terminal and, beside it, a terminal split from a
layout leaf that named that host.

From r48 the remote terminal's row in `session.view` and
`session.list_blocks` carries `host`, the ID from `hosts.list`. At r47
the same row omits it. Rows of local blocks are the same at both pins.

In an X11 lab, `rex-gui` opened that session capped at each of r48 through
r51, where **Copy Version Info** showed the expected negotiated revision,
and at r52. The remote pane drew its prompt and output. Text
typed into it reached its shell: the server's capture of that pane showed
the output and the local pane's capture did not. **Close Pane** then removed
the pane from the session view and the block list. Typing and closing also
passed on headless GNOME Wayland with a client that offered up to r52,
where the revision was not read back. `rex-tui` passed the same check in a
PTY at each of r48 through r52, closing the pane with **Close pane**, and
its local help showed the negotiated revision.

Both clients read `hosts.list` on the attached connection when an
accepted view has a nonblank `host` ID. The pane shows the record's label
or **Another host** when the label cannot be resolved. A `hosts_changed`
notice updates the label without a new view. `rex-gui` labels the pane
header, its accessible name, the pane window title and its entry in tab
hover cards. Previews on another server use **Another host**. `rex-tui`
labels the pane's frame or top row. If the field is absent, there is no
label.
This includes the same remote pane at r47 and local panes on stable Rex
Server 1.0.1 at r31.

The desktop showed the label on X11 with 1.0.2-snapshot.3468 at r48 and
r55, and with 1.1.0-preview.1 and 1.1.0-snapshot.3518 at r57. The same
remote pane lacked a label at r47. Stable 1.0.1 controls at r30 and r31
showed no label. On X11 at r55 and headless GNOME Wayland at r57
(1.1.0-preview.1), the title of the same open pane window followed a
rename and showed **Another host** after removal.

### Two-server pane host probe

The [pane host probe](lab.md#check-pane-hosts-on-two-servers) ran 17 pairs
of private servers from four verified Linux x86-64 fixtures. Each pair
used the same build on Lab Alpha and Lab Beta. The setup peer used the
server maximum. Each reader confirmed its exact pin in WELCOME. A marker
in each shell's private home verified where it ran.

| Rex Server build | Reader pins | Remote `host` |
| --- | --- | --- |
| 1.0.1 | r30, r31 | No remote pane created. The local pane omitted `host`. |
| 1.0.2-snapshot.3468 | r47 | Omitted on the pane running on Lab Beta. |
| 1.0.2-snapshot.3468 | r48–r55 | String equal to the Lab Beta record's `id`. |
| 1.1.0-preview.1 | r55–r57 | String equal to the Lab Beta record's `id`. |
| 1.1.0-snapshot.3518 | r55–r57 | String equal to the Lab Beta record's `id`. |

All 68 initial reader paths agreed on `host` by block ID in the attach
or selected bootstrap view, a separate exact `session.view`, the block
list and the block descriptions. In all 60 minimized-float checks, both
the embedded and exact views still included the remote row with the same
`host` result as the tiled split. Local rows always omitted
`host`. A separate first-request `all` observer received one
`block_created` for each of the 15 remote splits. Its row omitted `host`
at r47 and carried the matching string at the other 14 pins. The stable
observer received no `block_created` for the initial pane in
`session.create`.

`hosts.list` succeeded on all four reader paths at every pin, including
r47. It returned an empty array on stable. On the paired fixtures its
one record supplied string `id` and `label` fields and an `endpoints`
array. Matching `host` to `hosts[].id` resolved the synthetic label
**Lab Beta** at the 14 positive pins. The record's label does not verify
a machine's name.

The JSON lines record 188 successful list replies. Their payloads contain
only `hosts` and a nonblank string `hash`. The calls confirm read access
for these local Unix clients. The replies do not describe permissions.

On all 15 remote pairs, renaming the record to **Lab Gamma** preserved
its ID and endpoint. `hosts.remove` then returned `removed: true` and
the next list was empty. Each reader received one `hosts_changed` per
edit: 30 events each for desktop `all`, direct terminal attach, terminal
picker `session`, and selected bootstrap. All 120 notices had a string
hash equal to the next list's hash. Each list reply's `seq` was at or
after its notice's `seq` on that socket. The direct terminal path did
not need a bootstrap to receive either notice.

No reader saw `session_view_changed` after either host-list edit during
the observation window. The view revision did not advance from before
each edit through the list refresh. After removal the same pane still
carried the same `host` string at all 14 positive pins, even though there
was no longer a matching record. At r47 the pane stayed present without
`host` throughout. The probe requires these results, the creation and
change notices, and successful removal to exit zero.

The probe exercised local Unix control sockets and the wire sequences
used by the clients. It did not launch either client or qualify
permission-restricted connections, display or PTY behavior.

The probe also passed all 19 assertions on 1.1.0-preview.4 at r69 and
1.1.0-snapshot.3811 at r69 through r73. At each pin the remote row's
`host` equaled the Lab Beta record's `id`, and the local row omitted it.

A separate `rex-tui` PTY check used the same fixture. The label appeared
on 1.0.2-snapshot.3468 at r48 and r55, on 1.1.0-preview.1 at r55 and
r57, and on 1.1.0-snapshot.3518 at r57. At all five pins, a rename
updated the label and removal showed **Another host**. Neither edit
changed the session view or sent a terminal resize. There was no label
on 1.0.2-snapshot.3468 at r47 or on stable 1.0.1 at r30 and r31.

## Network plugins from r53

A Rex server can listen and dial through a network plugin, a helper named
`rex-net-NAME` that it starts for an endpoint such as `NAME://address`.
From r53, `server.status` and the `server_status` of `session.bootstrap`
list the network plugins the server has started in `network_plugins`.
Each entry has `network`, `addresses`, `state` and, after a failure,
`error`; the server's API description adds `auth_url` for callers on its
Unix socket. The lab never saw one. The server event
`network_plugins_changed` carries the whole new list. A peer below r53
gets neither.

The [network plugin fixture](lab.md#network-plugin-fixture) ran
1.0.2-snapshot.3468 in a loopback-only network with one helper installed
twice: as `rex-net-lab`, which the server listens through at
`lab://alpha`, and as `rex-net-beta`, which only a dial starts. The
helper is the `rex-net-tailscale` executable of 1.0.2-snapshot.3416.
Without a network it reports `needs_login` and no sign-in link. A peer
pinned at each of r52 through r55 read the same replies, then a local
`GET /api/net/dial` reached each plugin.

| What | r52 | r53, r54, r55 |
| --- | --- | --- |
| `network_plugins` in `server.status` | Absent | `lab` at `lab://alpha` in `needs_login` |
| `network_plugins` in `session.bootstrap` | Absent | Same as `server.status` |
| `network_plugins_changed` after the dials | None | Five events, the same at each pin |

The dial answered 409 `needs_login` for `lab://alpha` and `beta://gamma`,
409 `network_plugin_unavailable` for a scheme with no plugin installed, and
400 `bad_request` for an address without a scheme. The plugin that was not
installed was listed as `starting`, then `failed` with an `error`, and
then left the list. After removing `network_plugins`, the replies to
`server.status`, `session.bootstrap`, `hosts.list`,
`block_creator.list`, `session.view` and `help.all`, the WELCOME fields
apart from the revision, and the tickets issued for a forwarded terminal
`upload_begin` matched r52. A host whose only endpoint is `lab://alpha`
was listed the same way at every pin. A block created on that host failed
with `conflict` at every pin, since the server had not reached the host.

On 1.1.0-snapshot.3811 the fixture ran the plugin shipped with that build
and passed all 65 checks at r69 through r73. On 1.1.0-preview.4 with the
plugin from 1.1.0-snapshot.3779 it passed all 13 at r69. The plugin's
state, its five `network_plugins_changed` events and the dial answers were
the same on both.

r72 lists block actions in a new form, so the probe puts the older
`block_creator.list` replies into it before it compares them. On
1.1.0-snapshot.3811, r72 and r73 then listed the same actions as r69,
apart from `no_palette`, which only they send. The action lists in
`help.all` matched `block_creator.list` at every pin, and the rest of
`help.all` matched r69.

A plugin must suit the server. 1.1.0-snapshot.3811 refused the plugin
from 1.1.0-snapshot.3779: it reported that it speaks plugin revisions 72
to 73 and the plugin 0 to 69. `network_plugins` listed that plugin as
`failed`, and dials to it returned 409 `network_plugin_unavailable`.

Neither client reads `network_plugins` or `network_plugins_changed`.
`ServerStatus::parse` ignores the member, and both clients drop events
they don't know. Unit tests in rex-core, rex-gui and rex-tui feed status
snapshots and events with plugins in several states, one of them unknown,
and check that the parsed status, the Tailscale alerts and the drawn
session don't change. The lab saw no `running` plugin, no sign-in link and
no `needs_approval` state or error, because the helper had no network.

## Device policy on 1.1.0 servers

A machine's device policy limits the remote features a Rex server may
serve. On Linux it is `/etc/rex/device-policy.jsonc`, owned by root. The
published
[Device Policy](https://www.superlogical.com/rex/docs/server/device-policy.md)
guide says a running server keeps its listeners until it restarts. The
1.1.0 servers' own API description says the same of a server older than
r57, such as 1.0.2-snapshot.3468, which lists what it still serves in
`device_policy.restart_required`. The lab did not change a policy under
1.0.2-snapshot.3468.

The 1.1.0 servers close an extra listener when a policy change turns it
off. This depends on the server build, not on the negotiated revision:
peers pinned at r55, r56 and r57 all saw the TCP listener leave
`listeners` within the fixture's 150-second wait. App peers connected to
that TCP listener on 1.1.0-snapshot.3518 and 1.1.0-snapshot.3555 received
WebSocket close code 1008 with the exact reason
`the device policy no longer allows this connection` at all three pins.
New TCP connections were refused. Both clients stop reconnecting if
that close reaches them, whether it comes on an established control
connection or after `hello` on a reconnect. The desktop sidebar observer
also stops and waits for an explicit retry. The clients match the close
code and reason without checking the revision. Other 1008 closes,
including `event backlog exceeded`, remain reconnectable.

If a client misses the close, for example while the computer sleeps or
changes networks, it can keep retrying a listener that refuses connections.

With both clients attached over TCP, the lab checked snapshot.3518 at
r55 on X11 and snapshot.3555 at r56 on Wayland and r57 on X11. Both
clients showed the final reason. In the r55 and r56 runs, they and a
sidebar observer made no new attempts before the lab restored access.
Reapplying the permissive policy did not reopen the listener on the
running servers. After a lab server restart at the same address, choosing
that host with **Switch Host** connected `rex-gui` again. Rerunning
`rex-tui` connected it again.

A loopback fixture sent the same close after the clients' reconnect
`hello` and before `welcome`. Both clients showed the final reason. Neither
attempted a third connection during the seven-second observation.

The only reply that changes at r57 is the rule `network_plugins` in
`device_policy`, which a peer below r57 does not receive.

The [device policy fixture](lab.md#device-policy-fixture) ran
1.1.0-preview.1 and 1.1.0-snapshot.3518 in a loopback-only network with a
TCP listener that allowed anonymous callers, under a synthetic policy. A
peer pinned at each of r55, r56 and r57 read the server, then the fixture
wrote a policy that turns off anonymous callers and network plugins. The
probe passed all 102 checks on both builds, with the same results.

| What | r55, r56 | r57 |
| --- | --- | --- |
| `device_policy.network_plugins` before the change | Absent | `allowed: true` |
| `device_policy.network_plugins` after the change | Absent | Off, `cause: "key"`, `key: "allow_network_plugins"` |
| `device_policy.anonymous` after the change | Off, `key: "allow_anonymous"` | Same |
| TCP listener in `listeners` after the change | Removed | Removed |
| `restart_required` and `disabled` after the change | Empty | Empty |
| Events during the change | `session_event` only | `session_event` only |

Apart from `network_plugins`, `device_policy` in `server.status` and
`session.bootstrap`, the other status and bootstrap fields, `hosts.list`,
`block_creator.list`, `help.all`, `session.view` and the WELCOME
fields apart from the revision matched r55 at the same stage.

The probe also passed all 170 checks on 1.1.0-snapshot.3811 at r69 through
r73 and all 34 on 1.1.0-preview.4 at r69. It compares block actions across
r72 as the network plugin probe does.

`ServerStatus::parse` ignores `device_policy`, and `rex-gui` reads only
its `pairing` rule for the **Pair Device** sheet. Unit tests in rex-core
and rex-gui add `network_plugins` rules in several shapes, one of them
unknown, and check that the parsed status and the pairing policy don't
change. **Settings > Server > Details** reads `listeners` each time it
loads, so a reload drops a closed listener.

## Undo Close arguments

Both clients send `undoable: true` for deliberate pane, tab and session
closes at r20–r32. From r33, the default is `undoable_for_secs: 60`.
With **Longer undo**, `rex-gui` requests `undoable_for_secs: 600` for
eligible closes with or without a prompt. The longer hold keeps the closed
programs running and can keep an attachment to the session open.

From r33 the server ignores `undoable: true` without an error. The close
succeeds, the program ends at once and `client.undo_close` returns
`not_found`. Stable 1.0.1 ignores `undoable_for_secs` the same way.
The clients refuse a deliberate close at any revision outside r20–r75,
so an unqualified offer can't make it permanent. If you offer a new
revision, qualify its close argument before you extend
`UNDO_CLOSE_TIMED` in `crates/core/src/revision.rs` to that revision.

| Server build | Revisions tested | Argument that keeps the target |
| --- | --- | --- |
| `0.1.0-preview.25` | r20–r24 | `undoable: true` |
| `0.1.0-snapshot.2683` | r20–r25 | `undoable: true` |
| `0.1.0-snapshot.2742` | r20–r27 | `undoable: true` |
| `0.1.0-snapshot.2819` | r20–r30 | `undoable: true` |
| `1.0.1` | r20–r31 | `undoable: true` |
| `1.0.2-preview.2` | r31, r32, r33, r37 | Either at r31 and r32; `undoable_for_secs` from r33 |
| `1.0.2-snapshot.3099` | r31–r39 | Either at r31 and r32; `undoable_for_secs` from r33 |
| `1.0.2-snapshot.3126` | r40 | `undoable_for_secs` |
| `1.0.2-preview.3` | r40, r41 | `undoable_for_secs` |
| `1.0.2-snapshot.3133` | r39, r40, r41 | `undoable_for_secs` |
| `1.0.2-snapshot.3317` | r41–r47 | `undoable_for_secs` |
| `1.0.2-snapshot.3468` | r47–r55 | `undoable_for_secs` |
| `1.1.0-preview.1` | r55–r57 | `undoable_for_secs` |
| `1.1.0-preview.3` | r65 | `undoable_for_secs` |
| `1.1.0-snapshot.3750` | r57–r67 | `undoable_for_secs` |
| `1.1.0-snapshot.3779` | r67–r69 | `undoable_for_secs` |
| `1.1.0-preview.4` | r69 | `undoable_for_secs` |
| `1.1.0-snapshot.3811` | r69–r73 | `undoable_for_secs` |
| `1.1.0-snapshot.3842` | r73–r74 | `undoable_for_secs` |
| `1.1.0-snapshot.3905` | r74–r75 | `undoable_for_secs` |

The isolated servers listed `block.close`, `session.close_window`,
`session.destroy` and `client.undo_close` in `rex api list`. On the five
builds up to 1.0.1, `rex api describe` showed boolean `undoable` and
described a hold of about a minute. On the 1.0.2 builds it shows
`undoable_for_secs` instead, a hold in seconds capped at 600. That matches
the published reference.

The wire probe used a fresh attached client and a running terminal for each
close. It pinned the revision and checked that the pane, tab or session left
the live view or session list before trying `client.undo_close` on the same
connection. All three close methods gave the same results at every pin up
to 1.0.1:

| Close argument | Close reply | Undo result |
| --- | --- | --- |
| `undoable: true` | Success | Restored the original IDs and running terminal at 2.5 and 55 seconds. At 66 seconds, returned `not_found` and the terminal no longer responded. |
| `undoable_for_secs: 2` | Success | Returned `not_found` immediately, at 1 second and at 2.5 seconds. The terminal no longer responded. |
| `undoable_for_secs: 0` or neither field | Success | Returned `not_found` immediately. The terminal no longer responded. |

Each time used a separate close so that an earlier undo could not consume the
entry. These checks bracket the boolean hold without measuring its exact
expiry. On those builds, the probe tested `undoable_for_secs` with `2` and
`0` only.

On the 1.0.2 builds, a second probe closed a pane, a tab and a session with
each argument and called `client.undo_close` one second later. It ran on a
fresh server for each pin, and stable 1.0.1 at r31 was the control.

| Close argument | 1.0.1 r31 | 1.0.2 builds at r31 and r32 | 1.0.2 builds from r33 |
| --- | --- | --- | --- |
| `undoable: true` | Restored the original IDs | Restored the original IDs | `not_found` |
| `undoable_for_secs: 60` | `not_found` | Restored the original IDs | Restored the original IDs |
| Neither field | `not_found` | `not_found` | `not_found` |

Every close succeeded and removed its target before the undo. The same
probe on 1.0.2-snapshot.3126 at r40, 1.0.2-preview.3 at r40 and r41, and
1.0.2-snapshot.3133 at r39, r40 and r41 matched the "from r33" column for
both arguments it sent. On 1.0.2-snapshot.3317, a fresh server per pin ran
all three arguments for a pane, a tab and a session at each of r41 through
r47 and matched the "from r33" column in all 63 closes; stable 1.0.1 at r31
matched its column again in 9. Each restored target's program was still
running. On snapshot.3317 at r47, a session closed with
`undoable_for_secs: 60` returned `not_found` 66 seconds later. On
1.0.2-snapshot.3468, a fresh server per pin closed a pane, a tab and a
session with `undoable_for_secs: 60`, `undoable_for_secs: 600`,
`undoable: true` and neither field at each of r47 through r52. All 72
closes matched the "from r33" column, and `undoable_for_secs: 600`
restored the original IDs like 60. Stable 1.0.1 at r31 matched its column
in 12 closes with the same four arguments, and `undoable_for_secs: 600`
returned `not_found` like 60. At each of r48 through r52, a session closed
with `undoable_for_secs: 60` returned `not_found` 66 seconds later. On
one 1.0.2-snapshot.3468 server, the same four arguments for a pane, a tab
and a session at each of r52 through r55 matched the "from r33" column in
all 48 closes. On one 1.1.0-preview.1 server, the same four arguments at
each of r55 through r57 matched it in all 36 closes. Immediate undo with
these four arguments matched again for all 156 closes: snapshot.3750 at
r57–r67, preview.3 at r65, and the stable 1.0.1 control at r31. The
same 12 checks per pin passed at r67 through r69 on snapshot.3779 and
r69 on preview.4. They passed again at r69 through r73 on snapshot.3811
and r69 on preview.4 (72 closes). At each of those pins, a pane, a tab
and a session closed with `undoable_for_secs: 600` came back 66 seconds
later with their programs running, and those closed with
`undoable_for_secs: 60` returned `not_found`.

Stable 1.0.1 uses the same close argument at r31 as at r30. The paired
replay restored a pane, tab and session at both pins. An undoable close of
a detached block left no undo entry at either pin.

In X11 labs, `rex-gui` ran **Close Pane**, **Close Tab** and **Close
Session**, each followed by **Undo Close**. In a PTY, `rex-tui` ran
**Close pane**, **Close window** and **Close session**, each followed by
**Undo close**. Both ran on snapshot.3099 at its default r39 and pinned at
r32 and r33, and on stable 1.0.1 at r31. `rex-gui` also ran on preview.2 at
its default r37. Each close removed its target, and the undo brought back
the original pane, tab and session IDs. The relay recorded `undoable: true`
at r31 and r32 and `undoable_for_secs` at r33, r37 and r39. On headless
GNOME Wayland, the same `rex-gui` checks passed on snapshot.3099 at r39 and
on stable 1.0.1 at r31.

The same X11 `rex-gui` and PTY `rex-tui` checks restored the original IDs
on preview.3 and snapshot.3133 at their default r41, on snapshot.3126 at
its default r40, and on stable 1.0.1 at r31. The `rex-gui` checks also
passed on snapshot.3133 capped at r40; `rex-tui` was not run capped. They
were not run on GNOME Wayland at r40 or r41.

On 1.0.2-snapshot.3468, the X11 `rex-gui` checks restored the original
pane, tab and session IDs one second after each close at r52 and capped at
each of r48 through r51. The PTY `rex-tui` checks restored them at r52 and
capped at r48. They were not run on GNOME Wayland at r48 through r52, and
not at r53 through r57, where only the lab smoke test's close and Undo
Close keys ran.

On 1.1.0-snapshot.3811, the X11 `rex-gui` checks restored the original
pane, tab and session IDs at r73 and capped at r70, r71 and r72. The
`rex-tui` checks and the GNOME Wayland checks were not run on that build.

### Longer undo

An isolated control client closed a pane, a tab and a session. Each
target ran a program that touched a file every quarter second. Each
delay used a fresh target and client. The probe checked that the target
disappeared, sampled the file timestamp, called `client.undo_close`
once and checked for the original ID.

| Server and revision | Argument | Original IDs restored | History empty |
| --- | --- | --- | --- |
| 1.0.1 r31 | `undoable: true` | 2 s | 70 s |
| 1.0.2-preview.2 r32 | `undoable: true` | 2 s | 70 s |
| 1.0.2-preview.2 r33 | `undoable_for_secs: 600` | 70 s | 606 s |
| 1.0.2-snapshot.3099 r39 | `undoable_for_secs: 600` | 70 s | Unchecked |
| 1.0.2-snapshot.3133 r41 | `undoable_for_secs: 600` | 2, 70 and 592 s | 606 s |
| 1.0.2-snapshot.3317 r47 | `undoable_for_secs: 600` | Unchecked | 606 s |
| 1.0.2-snapshot.3468 r48–r52 | `undoable_for_secs: 600` | 70 s | 606 s |

Each program still updated its file when undo succeeded. After expiry the
updates stopped and undo returned `not_found`. The samples bracket expiry.
They do not measure its exact time.

Switching to a second session with `session.disown_block` kept the old
tab available to undo at 2 seconds on r31 and 70 seconds on r41. Sending
`session.detach` instead lost that tab's undo entry on both builds, even
at 2 seconds. The desktop client keeps the attachment for the requested
hold plus a one-second margin after the reply. A shorter hold on the
same session cannot shorten an earlier one.

In an isolated X11 lab, the desktop client closed a tab and switched
sessions. On snapshot.3133 at r41, **Undo Close** restored the original
tab and pane after 70 seconds with **Longer undo**. With **Standard undo**,
the history was empty at 70 seconds. On 1.0.1 at r31,
**Longer undo** restored the tab at 4 seconds and returned an empty
history at 70 seconds. Separate PTY checks on both builds used
`rex-tui` to close and restore a pane, a window and a session. Each
restored the original IDs. On 1.0.2-snapshot.3468, with **Longer undo**,
**Undo Close** restored a closed pane, tab and session after 70 seconds
at r52 and capped at r48. With **Standard undo** at r52, the history was
empty 70 seconds after each close.

## Guest terminal streams

**Direct terminal connections** lets `rex-gui` try a guest stream for a terminal
whose view reports both `host` and `host_id`. The server ID scopes key
reuse within the connected client. The host list never supplies a dial
address. `rex-tui` does not request guest admission.

The local Rex server returns a public device ID from
`GET /api/pairing/guest`. The workspace control sends that ID, the session
ID and the block ID to `server.pairing.admit`. Only the same local helper
process receives the secret address, in the `Rex-Pairing-Address` header
of `GET /api/pairing/guest/dial`. After the `rex.bytes.v1` upgrade, the
client opens `/api/data` and requests a terminal ticket on the admitting
control connection. A data WELCOME establishes the route shown in the
[local connection receipt](desktop-app.md#local-connection-receipt).

The client gives the tunnel setup five seconds. It never repeats admission
for the same follower. A failed guest handshake or a dropped guest link
uses a new workspace snapshot with a new ticket. The client never sends a
guest resume token to the workspace server. A fresh control client ends
the guest route even if the old data socket has not closed.

The [two-server X11 probe](lab.md#check-remote-terminal-routes) checked
input order, painted output and copied routes. It saw guest streams on
1.1.0-preview.4 at r69 and 1.1.0-snapshot.3927 at each pin from r67 to
r75, including a separate r75 run after the host record was removed. On
that snapshot, r66, the default r75 configuration and an r75 device policy
that disabled pairing used the workspace server. Stable 1.0.1 at r31
showed no remote route for its local pane. These were Unix workspaces.
The probe did not check SSH or HTTPS workspaces.

## Shared host edits

See `hosts.put` in the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)
for the published contract. On preview.25 at r24 and snapshot.2819 at r27,
`hosts.put` replaced the whole entry, Rex set `updated_at` and ignored any
value sent by the client, and the method accepted no expected timestamp,
list hash, or other write precondition.

Settings confirms the list again before submitting an edit, and keeps the
draft open if either the confirmation or a newer list already seen by
Settings makes the edit stale. The
[delayed-list lab](lab.md#check-a-concurrent-shared-host-edit) checks that
the second client's endpoints survive. An edit made between the last
list check and the server applying `hosts.put` can still be overwritten.
Closing that gap requires a server-side conditional write.

## Shared terminal ownership

Two persistent control clients used one private Unix server and the same local
principal. Both welcomes selected the requested revision: snapshot.2683 at
r20 and r25, preview.25 at r24, and snapshot.2742 at r27. The
[ownership probe](lab.md#check-shared-terminal-ownership) matched server-issued
identities and read the size from inside each pane's PTY, not from a resize
request or a client viewport. All four pins gave the same results. The probe
also reproduced them on snapshot.2819 at r20, r25 and r27, and on
1.0.2-snapshot.3317 at each of r41 through r47, where every phase matched
r41 apart from the PTY sample counters, and on 1.0.2-snapshot.3468 at each
of r47 through r55, where every phase matched r47 apart from the
revision and the same counters, and on 1.1.0-preview.1 at each of r55
through r57, where every phase matched r55 the same way:

| Operation | Observed result |
| --- | --- |
| A attaches, takes ownership of a pane and requests 93 columns × 28 rows. B subscribes and reads without joining. | Only A is directly attached. A owns the pane and the PTY measures 93 × 28. |
| B attaches without claiming the pane and requests 72 × 19. | Both clients are directly attached, but A still owns the pane and the sampled grid is 93 × 28. |
| B takes the pane, then detaches. Neither client resends a size. | The owner and sampled grid change to B at 72 × 19, then back to A at 93 × 28. Rex remembered both requests in this case. |
| B and A each select a tab, then select different panes within the split tab. | The other client receives a newer view event for each change. Both reads agree on the active tab and each tab's focused pane. |
| A and B send one explicitly addressed write each before waiting for either reply. B targets the inactive tab. | The target PTYs count one byte from the intended writer and zero from the other. The third pane counts zero and no pane reports unexpected bytes. |
| A closes a tab undoably. B tries Undo Close, then A does. Repeat for a non-last pane. | B has no undo history and the object stays absent. A restores the original tab and block IDs. Both views and the separate block inventory agree. |

On preview.25 at r24 and snapshot.2819 at r20, r25 and r27, B also took one
pane by ID in the three-pane session. Both clients reported B as its owner
and A as the owner of the other two panes.

A direct attachment is not a sizing claim. Ownership is per block and the
PTY grid is shared, not a separate grid per reader. This check does not cover
local viewport size, desktop focus, unaddressed keys, ordering across clients,
reconnect timing, fairness with more than two clients, or behavior on a
remote device. It does not qualify either frontend's rendering.

### Addressed keys and floating panes

The [addressed-key probe](lab.md#check-keys-addressed-to-unfocused-panes)
used one private, headless server, a writer through the recording relay and
an independent reader. Both clients selected the listed revision from the
handshake. D was the active tab, A its focused tile, N its other tile and F
its float. T was inactive, with T1 focused and T2 unfocused.

| Case | snapshot.2683, r20 | preview.25, r24 | stable 1.0.1, r30 |
| --- | --- | --- | --- |
| `client.key` addressed to T2, the unfocused pane of inactive T | Pass | Pass | Pass |
| `client.key` addressed to the unfocused float F in D | Pass | Pass | Pass |
| `client.key` addressed to the unfocused tile N in D | Pass | Pass | Pass |
| Addressed kitty press and release to F, with the reader switching from D to T between them | Pass | Pass | Pass |
| `client.key` without `block_id`, with D/A focused | A only | A only | A only |
| `session.focus_block` on T2, starting at D/A | T active, T2 focused | Same | Same |
| Undo Close after `block.close` on the float | Float, same layer L2 and block F; D becomes active with F focused | Same | Same |
| Writer detaches after both request sizes; reader has never owned F | No owner; stays 93 × 28 | Same | Same |
| Writer detaches after the reader has owned F and the writer takes it back | Reader owns F at its remembered 72 × 19 | Same | Same |

Every addressed legacy press delivered exactly one byte to its target
and zero to every other PTY, leaving the active tab and both tab-local
focuses unchanged. In kitty mode F got the exact six-byte press and
ten-byte release; no other pane got input, and the release left the
reader's new focus intact. An explicit focus request, unlike an addressed
key, therefore affects what the other client sees. Undo Close also changed
shared session focus: it switched from T to D and focused F rather than A.

On stable 1.0.1 at r31, the same probe passed all five key-routing cases. It
also passed them on 1.0.2-snapshot.3099 at each of r32 through r39, on
1.0.2-preview.2 at r32, r33 and r37, on 1.0.2-snapshot.3126 at r40, and on
1.0.2-preview.3 and 1.0.2-snapshot.3133 at r40 and r41, and on
1.0.2-snapshot.3317 at each of r41 through r47, where every phase of the
probe's output matched r41 apart from the server name. It also passed on
1.0.2-snapshot.3416 at r47, and on 1.0.2-snapshot.3468 at each of r47
through r55, where the output matched r47 apart from the revision and the
PTY sample counters, and on 1.1.0-preview.1 at each of r55 through r57,
where the output matched r55 the same way. **Show Pane in Its Own Window**
accepts r20, r24 and r30 through r75. On 1.1.0-snapshot.3750, all five
addressed-key checks passed at every pin from r57 through r67. They
also passed at r67 through r69 on snapshot.3779, r69 on preview.4, r69
through r73 on snapshot.3811, r73 and r74 on snapshot.3842 and r74 and
r75 on snapshot.3905.
In an X11 lab on snapshot.3811, text typed
into a pane window of `rex-gui` reached that pane at r70 through r73.
Other pins still need their own addressed-key check.

The non-owner's resize was remembered: after the first detach the reader
could explicitly take F and get its original 72 × 19 without another
resize. When the writer took F back and requested 93 × 28, its next detach
returned F to the prior owner at 72 × 19 without another reader request.
Do not rely on a resize request alone to nominate a successor. These are
wire observations, not qualification of desktop focus, window gestures,
frontend key delivery or reconnect behavior.

### Float Tab in rex-gui

The [Float Tab GUI check](lab.md#check-float-tab-in-rex-gui) used native
pointer and keyboard input on X11 and GNOME Wayland. The GUI and an
independent reader negotiated r24 on preview.25 and r30 on stable 1.0.1.
The GUI selected its revision without a cap on both builds.

| Check | preview.25 r24, X11 / Wayland | 1.0.1 r30, X11 / Wayland |
| --- | --- | --- |
| Background tab menu, with the move reply held and Autobalance Splits on | Tile first, then float; no automatic split resize | Same |
| Shown tab from the palette and a shortcut | Lands on the last visited tab and floats the same pane | Same |
| Rex refuses the float | Pane stays tiled; the window reports the refusal | Same |
| Float reply held past the deadline | Pane is already floating; the window reports an unknown outcome | Same |
| Source with a floating layer, or the only tab | Menu and palette explain why Float Tab is disabled | Same |
| Two- and three-pane tabs, from the background tab menu and shown tab palette | One float with the original pane IDs, tree, directions and ratios | Same |
| Third placement reply held past the deadline | Two panes already float, one stays in the source; the notice reports two of three | Same |
| Minimize, restore, move, resize, dock, and Undo Close | Pass | Pass |

The remaining tabs kept their order when the source left the strip. The
reader measured the float at `[0.15, 0.12, 0.7, 0.72]` of the destination's
pane area. The GUI's painted bounds matched within two pixels. The original PTY painted a fresh
marker and reached the grid requested by the GUI, which owned the pane.
No session, client, direct attachment, or data stream was added. The
refusal and missed reply each sent one move and one float, with no retry or
reversal. Releasing the late reply did not change the layout.

The split-tab runs also checked fresh markers from every PTY, the pane
inventory, ownership, and the direct attachment list. A two-pane tab took
three placement requests and a three-pane tab took four. Holding the third
reply for 17.8 seconds left the applied layout intact: Rex's view events
still arrived, and releasing the reply sent no further placement. The view
checks protect against changes the client has observed. Rex does not make
the checks and writes atomic.

On snapshot.2683 at r20 and r25, and snapshot.2742 at r27, the single-pane
palette and shortcut checks passed on both backends. The two-pane menu and
three-pane palette also passed on both backends at those revisions. These
runs used headless displays, not physical hardware. Concurrent layout edits
between steps were checked with fake peers, not in the GUI lab.

### Two GUI workspaces

With two local `rex-gui` processes, switching to a session took ownership of
both tiled panes. Raising the other window left ownership with the client
that switched. The [two-GUI lab](lab.md#run-the-two-gui-handoff) observed
the following on X11 and GNOME Wayland with preview.25 at r24 and
snapshot.2819 pinned to r20, r25 and r27.

| Action | Observed scope and result |
| --- | --- |
| B shows another session while the peer splits A's pane. | B receives a newer view notification. A remains the only directly attached GUI on the split session and owns both panes. Neither GUI sends a theme to the other session. |
| B switches to A's session. A raises and resizes its window, then B resizes its own. | Both workspaces paint at the owner's PTY grid. On X11, A requested 96 × 14 for each pane while B owned both at 57 × 10. Resizing B changed the PTYs to 66 × 11 (65 × 11 on Wayland in this lab). |
| B focuses the lower pane, switches away, then returns. | Both GUIs show the new focused pane. Leaving releases B's direct attachment and both PTYs converge on A's grid. Returning restores B's ownership and size. |
| A closes the lower pane. B tries **Undo Close**. A switches away and invokes **Undo Close**. | B gets `not_found`. While showing the other session A retains a direct attachment for Undo. A restores the original block ID. Both clients paint fresh output from the restored PTY. |
| A leaves again, then quits and relaunches. | A disowns the panes while the hidden Undo attachment is still present. After the hold expires only B is attached. B keeps painting through A's exit. The relaunched A takes ownership under a fresh identity. After both quit, the server reports the original client IDs and connection states. |

The explicit Kiln and Paper profiles retained separate chrome and terminal
backgrounds while looking at the same restored pane. After A restored it,
the program's OSC 11 query returned Kiln's `#17140f`. B continued to paint
Paper's `#faf6ee`. At this checkpoint on X11 r24, A had sent `set_theme`
twice each for the original and restored panes, and once for the pane in U.
B's counts for the same panes were two, three and two.

### Late replies with two GUI workspaces

The [late-reply lab](lab.md#hold-and-release-one-guis-reply) buffers one
response on A's workspace connection. B keeps its own connection and a
separate reader confirms B's changes before A's reply is released. Both
clients run against one private server.

| Interleaving | Observed result |
| --- | --- |
| A reselects U while its attach reply for S is held. B changes the focused pane in S. | A keeps painting U and sends no ownership claim for S. After release A leaves S and B still owns both panes. A's plain key reaches U with stable server focus. |
| A still wants S when B closes the focused pane. | A reads the announced revision before showing S, then adopts and claims the surviving pane. The PTY switches from B's 59 × 26 grid to A's 101 × 32. Both GUIs paint the larger grid and A's paste reaches the surviving pane. |
| A's divider resize applies while its reply is held. B then closes one side of the split. | The ratio moves from 0.50 to about 0.61 before the close. Both GUIs paint the remaining pane before and after release. The old pane and divider stay absent, focus stays on the surviving pane, and A sends one divider resize. |
| A's write reply is held while B pastes into a different pane, then into the same pane in a separate run of the gate. | Each PTY receives the expected bytes once and in each sender's order. B's two pastes can complete while A's first reply is held. A's queued paste follows after release. |
| A queues a second paste to Q while its first write reply is held. B closes Q before release, then restores it. | The second paste is dropped. It reaches neither the other live panes nor the restored Q. A can paste into the surviving pane after release. |
| Rex answers the attach to S and the relay cuts A's control socket. | A resumes the same identity on U and accepts input there. S still lists A as directly attached immediately after resume, with B still owning its pane. A sends no second attach or ownership claim for S. A's clean exit removes that attachment and relaunch obtains a fresh identity. B's connections and PTY survive. |

The case passed on X11 and headless GNOME Wayland with preview.25 at r24 and
snapshot.2819 pinned to r20, r25 and r27. It samples the visible workspace and
PTY output across bounded checkpoints. Mixed GUI/TUI clients, the last-tab
deletion race, devices on other hosts, and the time to expire the hidden
attachment from the cut remain outside this case.

### Last-tab close interleavings

With **Closing last tab** set to **Keep session**, `rex-gui` closes the
requested tab or pane undoably without ending the session. It does not
infer a session close when the last program exits either.

With **Close session** (default), `rex-gui` reads `session.list_blocks`
(including detached blocks) and rechecks `session.view` before replacing an
addressed close with `session.destroy`. It closes only the requested tab
or pane if it sees other work, the view revision changes, or a check fails.

An empty session left by a program's exit or a tab move gets a plain
`session.destroy`. On Rex Server 1.0.1, preview.25 and 1.1.0-snapshot.3555,
that also ends a program another client holds for **Undo Close**, and that
client's undo then finds nothing to restore. The live view and
`session.list_blocks` don't show those programs. `rex-gui` therefore reads
`session.list_clients` first and keeps the empty session if the reply names
another client, even a disconnected one that Rex keeps for resume, or if
the read fails.

No Rex API revision from r20 to r75 can check the target and all live
blocks atomically with session removal. A narrow race remains in **Close
session**, including when cleaning up an empty session after a program
exits or a tab moves away. Another client can add a tab after the view
read, or a detached block after the inventory read without advancing the
view revision. **Keep session** avoids this race. It does not protect panes
added inside the tab you chose to close.

The [last-tab probe](lab.md#reproduce-the-last-tab-close-interleavings) uses
two directly attached control peers on a private server. A's attach view
shows one tab at revision 1, its session list includes an unrelated standby
session, and its inventory contains only the tab's pane. A's final view
still reports the same tab at revision 1 in both cases. B confirms its new
tab and pane in a newer view, or its detached block in a separate inventory.

| Selected API for both peers | Server | View revision after B adds a tab | View revision after B adds a detached block | Live sessions after undoable destroy, both cases |
| --- | --- | --- | --- | --- |
| r20 | snapshot.2819 | 2 | 1 | Standby only |
| r24 | preview.25 | 2 | 1 | Standby only |
| r25 | snapshot.2819 | 2 | 1 | Standby only |
| r27 | snapshot.2819 | 2 | 1 | Standby only |
| r69 | 1.1.0-preview.4 | 2 | 1 | Standby only |
| r69–r73 | 1.1.0-snapshot.3811 | 2 | 1 | Standby only |

Rex accepted the destroy in all 20 runs. The target inventory returned
`session_not_found`. The standby view and inventory stayed intact, and its
PTY returned a fresh sample. The result covers disappearance from live
inventory. Undo holds may retain the programs. Existing GUI transcript
tests cover earlier peer mutations that the inventory or final view can see.

The [two-GUI probe](lab.md#run-the-same-interleavings-through-rex-gui)
reproduced both interleavings on X11 and headless GNOME Wayland at r20,
r24, r25 and r27. Each run starts at view revision 3 with two attached GUI
workspaces.

| Reply held on A's Close Tab preflight | Change confirmed before release | Close sent by A |
| --- | --- | --- |
| Final `session.view` at revision 3 | B's **New Tab** advances the view to revision 4. Both GUIs paint fresh output in the new tab. | One undoable `session.destroy` |
| `session.list_blocks` with only the original pane | A direct peer creates a detached block with a live PTY. A's subsequent view still shows the original tab at revision 3. | One undoable `session.destroy` |

Rex accepted all 16 GUI destroys. Only the standby session remained live.
Both GUI workspaces attached to the standby and painted fresh output there.

Through r27, both probes used snapshot.2819 in place of the unavailable
snapshot.2683 and snapshot.2742 builds.

## Tailscale alerts for This Computer

One read-only client per `rex-gui` process subscribes with
`session.attach_all` (`event_scope: session`) on This Computer's Unix socket.
It reads `server.status` on that same connection for the server instance ID,
Tailscale baseline and event-sequence watermark. The snapshot is silent on
first connect and reconnect. If `tailscale` or its `state` is absent, the
first known event sets the baseline silently. Without an instance ID, no
alerts are sent. Unknown state values don't count as recovery or failure.

After the baseline, `tailscale_status_changed` can alert on entry into
`needs_login`, `needs_machine_approval`, or a known state with a nonempty
`error` except `starting`, because the server can report `starting` with an
`error` notice that is not a failure. The desktop gets fixed text and no
event details. Repeated reports, including a rotated auth link or changed
error text, don't repeat the alert.

On preview.25 (r24), snapshot.2683 (r25 and pinned r20) and snapshot.2742
(r27), an isolated server returned `instance_id` and `tailscale.state:
disabled`, with no error or account fields. `session.attach_all` accepted
the subscription, a real session-created event confirmed the stream, and
the next status reply's `seq` matched that event. The login, approval and
failure transitions and the r20 missing-status fallback were checked with
synthetic relay fixtures and a private notification bus. No live Tailscale
node, sign-in or approval was used.

In the [network plugin fixture](#network-plugins-from-r53) on
1.0.2-snapshot.3468, built-in Tailscale runs inside the server beside the
`lab` and `beta` plugins; the server did not start `rex-net-tailscale`
for it. With both plugins in `needs_login`, `tailscale` had the same
members in `server.status` and `session.bootstrap` at each of r52
through r55: `state` and `allow_tailnet_members` while disabled, and
`https` as well once enabled. The `tailscale` scenario of
[`alert_count.py`](lab.md#count-desktop-alerts) ran one `rex-gui`
without the keyboard. A dial that changed only the plugins sent no
notification. Enabling built-in Tailscale twice, with no network so it
reached `needs_login` each time, sent one "Tailscale sign-in required"
notification per entry. The scenario passed on X11 at r55 and capped at
r52, and on headless GNOME Wayland at r55. Device approval and failure
alerts were not raised in that lab.

## Desktop launch targets

See `target.resolve` in the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)
for the published lookup contract (full ID, case-insensitive label, window
position, then a four-to-32-hex-digit ID suffix; `resolved`, `ambiguous`, or
`not_found`; empty-query defaults; and resolving a full block ID to its
containing session).

On preview.25 (r24), snapshot.2683 (r25 and r20), and snapshot.2742 (r27),
`session.bootstrap` with `event_scope: "all"` and no attachments returned
IDs and literal labels in session order. On the same pinned connections,
`target.resolve` with `kinds: ["session"]` matched the published contract:
moving a session changed the bootstrap order, not the resolved IDs or which
queries were ambiguous; `case` and `Case` were ambiguous when both labels
existed; `session:badge` and `block:badge` failed as malformed IDs even when
those exact labels existed; a label equal to another session's 12-digit
suffix won over that suffix; an unclaimed four-digit suffix matched while
one-to-three-digit suffixes did not; empty and space-only queries selected
the sole session on a one-session server; and a full block ID selected its
containing session.

Those four pinned runs also observed behaviors not stated in the published
contract:

- Leading and trailing spaces around a label matched (` SOURCE ` matched
  `source`).
- The server accepted a hyphenated ID suffix and a full UUID with its
  hyphens removed, beyond the published four-to-32-hex-digit suffix rule.
- Replies did not say which matching rule won.

For a desktop launch with an argument, `rex-gui` uses the bootstrap list to
apply its own precedence: literal full session ID, exact case-sensitive
label, then literal ID suffix of any length. The list must be complete, and
only one session may match at the winning tier. An empty or space-only
argument does not select a default, and a block ID cannot select its
containing session. This keeps old spellings without letting normalization
or list order choose a different session. On the same connection, `rex-gui`
asks `target.resolve` to confirm only that full session ID and attaches only
if the reply names it. If the method is unavailable, `rex-gui` attaches only
if that ID is in the current bootstrap list, including on Retry. Neither a
failed confirmation nor a vanished session selects another target.
This does not change bare launches, restore, or rex-tui.

## Tailnet discovery in Add Remote Host

The palette's **Add Host** step and **Add Remote Host** in Settings > Remote
Hosts read local `tailscale status --json` once per opening. They list
machines, not Rex servers, with **Offline** and **Already added** markers.
Selecting a machine in the palette opens the Settings sheet; selecting one
in Settings fills the open sheet. Both use its displayed address without
probing or saving it. The address stays editable, and manual entry works
without Tailscale. Pressing Enter on a typed address in the palette saves it
directly; use the Settings sheet to test a manually entered address before
saving.

**Test** connects only to the address in the sheet. For an endpoint matching
the selected machine, it reads `server.version` and then `server.status`,
including over SSH. **Running Rex** shows reported listeners, including the
bound port for a `:0` listener. The app doesn't dial those listeners or guess
other addresses. A failed Test shows **Couldn't verify** and leaves the
address editable. **Save** does not require a successful Test.

## Tiled pane drops

In the main workspace, drag an eligible tiled pane by its header icon or
title. The blue preview shows a half-tile split at an edge or a swap at the
center of a tile in the same tab.
A short click focuses the pane. Escape, losing window focus, or switching
sessions cancels the drag. Dropping on an edge makes an equal split without
rebalancing the others; a same-tab swap keeps the existing split ratios and
focus.

Within the same session, `rex-gui` also supports capability-gated cross-tab
drops:

- Hold over another tab in the tab strip for 600 ms to switch to it, then
  split beside a tile there (center drops on another tab also split instead
  of swapping). Hover switching is unavailable while a tab or pane is shown
  in its own window.
- Drop directly onto another tab in the tab strip to place the pane beside
  that tab's layout.
- Release over the session label or the empty space after the tabs in the
  tab strip to move the pane into a new tab.

Zoom blocks dragging from a zoomed source tab, dropping onto a tile in a
zoomed tab, and hover switching into a zoomed destination tab. A direct drop
onto another tab in the tab strip does not check whether the destination tab
is zoomed.

`rex-gui` uses `help.all` on the current connection for method gates instead
of a revision number, and checks `block_creator.list` only for placeholder
routes (see `help.all`, `block_creator.list`, `session.move_block`, and
`session.swap_blocks` in the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)):

- Same-tab drop previews and target checks gate only on `session.move_block`
  (edge split) or `session.swap_blocks` (center swap).
- Cross-tab tile drops and direct drops onto a single-tile destination tab
  check `session.view`, `session.move_block`, and `session.focus_block` (a
  single-tile tab uses `session.move_block` directly without a placeholder).
- Hover switching between tabs also checks `session.focus_window` (with
  `session.view`).
- Wrapping a multi-pane destination tab also checks `block_creator.list` for
  the shell creator flavor (`com.superlogical.terminal.shell`),
  `block.close`, and `session.new_split`.
- Dropping onto the new-tab target also checks `block_creator.list` for the
  shell creator flavor (`com.superlogical.terminal.shell`), `block.close`,
  and `session.new_window`.

On release, every drop (including a same-tab drop) sends a `session.view`
preflight read before submitting the drop. Placeholder routes send separate
create, move, and close requests on the same connection; cleanup closes only
the exact newly created placeholder block ID returned by the create reply
(never an existing block, and never on a replacement connection). On refusal
or an unconfirmed reply, `rex-gui` reports the failure and refreshes the
view without retrying. A cross-tab drop can still leave a partial layout
change when an error is reported: a create reply without a usable new block
ID can leave an unidentified placeholder shell, and a failed or unanswered
cleanup can leave the placeholder open after the pane has already moved.
Check the refreshed layout before trying again.

## Terminal notification delivery (OSC 9 and 777)

In the r20–r27 checks, the terminal's `desktop_notification` event carried
`title` and `body`, with no occurrence ID shared across connections. The
control `seq` is per connection and resets on reconnect, including when
client identity resumes (see **Reconnecting** in a server's `/llms.txt`), so
it is not an alert occurrence ID. `rex-gui` elects one workspace in a
process to deliver its live events; in the recorded D-Bus check on X11
(preview.25 r24) and GNOME Wayland (snapshot.2683 r20 and r25), two
identical OSC 9 alerts produced two desktop notifications.

Separate `rex-gui` processes on one notification bus share a claim file in
the login runtime directory. A finished program's status record carries
`updated_at`, so processes claim its notification and its sound separately:
one process sends the notification, one plays the sound, and those can
differ. Other processes do not repeat either one. An OSC 9 or 777 alert has
no such field. A process stays quiet only if another process claimed the same
text in the same pane less than a second earlier, so a later alert with the
same text is delivered. A process that sees an alert more than a second after
its peer sends a second notification. A separate, identical terminal alert
within one second that only the other process may deliver is suppressed.
Without a private `XDG_RUNTIME_DIR` each process delivers for itself.

Within one `rex-gui` process, the lowest-numbered open workspace with a current
control connection showing the reporting session sends its desktop alerts.
If none shows that session, the lowest-numbered workspace with a current
connection to the same canonical host sends them instead. Paused, failed,
and reconnecting workspaces cannot own delivery until their control connection
is current again. An alert arriving during a handover may be missed or
delivered twice. In-app toasts are unchanged, and desktop alerts are still
suppressed while any window in the app has focus.

## Terminal directory listings

See [Block Methods](https://www.superlogical.com/rex/docs/automate/server-api#block-methods)
in the Server API guide, and run
`rex api describe com.superlogical.terminal.list_dir` against a server build
for its full argument and reply schemas.

The default limit is 2,000 entries, and a reply can contain fewer entries
and still report `truncated: true`. Start with an unfiltered read. If it is
truncated, pass `prefix` as a case-insensitive name-prefix search beyond the
entries already returned. `prefix` is a search filter, not a continuation
page, and a prefixed reply can still be truncated. Sorting and hiding
dotfiles are up to the client.

The lab directory held 2,105 files, 2,105 folders, and one dotfile. These
counts describe the probe, not guaranteed response sizes or ordering:

| Server (negotiated revision) | Default, files included / directories only | `FILE-`, limit 2,000 | Exact case-swapped file / directory prefix absent from the default reply |
| --- | --- | --- | --- |
| preview.25 (r24) | 1,600 / 2,000, both truncated | 1,297, truncated | One match each, not truncated |
| snapshot.2683 (r25) | 1,600 / 2,000, both truncated | 1,297, truncated | One match each, not truncated |
| snapshot.2683 (r20) | 1,600 / 2,000, both truncated | 1,297, truncated | One match each, not truncated |
| snapshot.2742 (r25; server offers up to r27) | 1,600 / 2,000, both truncated | 1,297, truncated | One match each, not truncated |

On all four pins, an explicit `limit: 2000` matched the default listings.
`FOLDER-` with `files: false` and `limit: 1` returned one folder and
`truncated: true`. `.h` matched `.Hidden`, and a nonmatching prefix returned
`status: "ok"`, `entries: []`, and `truncated: false`. A missing path, a file
used as a directory, and an unreadable directory also returned `entries: []`
and `truncated: false`, but with `status: "missing"`, `"not_dir"`, and
`"denied"`, respectively. Directory search works at r20; filesystem block
transfers still require r23.

## Filesystem block transfers (r23)

See [Block Methods](https://www.superlogical.com/rex/docs/automate/server-api#block-methods)
in the Server API guide, plus `block.method` and `block_creator.list` in the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md).
Run `rex api describe com.superlogical.fs.download_begin` and
`rex api describe com.superlogical.fs.upload_begin` against a server build
for the full input and output schemas.

Use an attached control connection. Create a detached `com.superlogical.fs.fs`
block with `session.new_block`, setting `options.working_dir` to the server
directory against which relative paths should resolve. The reply gives the
`block_id` and session `revision`. No window or terminal is involved. Check
**both** the negotiated revision (at least 23) and the flavor in
`block_creator.list`: the server can disable the filesystem creator. On
snapshot.2683 an unattached create failed with `conflict` (409); even with
a block, both begin calls failed with `revision_too_low` at r20 and r22.

Both `com.superlogical.fs.download_begin` and
`com.superlogical.fs.upload_begin` take `session_id` and `block_id` outside
`args`, with a new canonical UUID in `args.ref` (`download:<uuid>` or
`upload:<uuid>`). Use the returned ticket directly: no `data.connect`. Open
`/api/data` with `rex.data.bytes.v1` and send binary `01` followed by the 16
decoded ticket bytes. Both tickets advertised 60,000 ms. Reusing either
after a successful transfer, or trying either unused ticket after 61 seconds,
returned binary `82 01` (unknown or expired). The 32-byte WELCOME (`81`
prefix) is not archive data.

- **Download:** join the binary messages in order; there is one uncompressed
  tar, not one stream per path. Every match contributes its basename as a
  root. `entries` counts files and directories, including roots; `size`
  counts file content, not tar headers, padding or PAX metadata. A symbolic
  link inside a directory arrives as a typeflag `2` member of size 0 and
  counts in `entries`. FIFOs are left out and not counted; hard-linked
  names arrive as separate regular files (preview.25 r24 and snapshot.2683 r25).
  In the [round trip](../crates/core/tests/fixtures/fs_transfer/),
  two roots and four entries held 76,805 content bytes in 84,480 tar bytes.
  A 76,800-byte file crossed messages. The server sent an empty binary
  message at the end, then closed normally (1000).
- **Upload:** describe the same three counts, send one tar in messages of
  at most 65,536 bytes, then send an empty binary message. Wait for close
  1000 before reporting success. The server's own empty message can arrive
  **before the first upload byte**: it ends only the server's output. With
  `path` omitted, the reply named the block's working directory. An existing
  destination directory received both roots. A single file sent to a named
  file replaced its contents. Closing the stream after 4,096 bytes and
  before EOF instead left the existing file unchanged in the lab.
  `upload_begin` has no option to keep existing files, and it ignores
  arguments its schema doesn't list. A
  [study of conflicts](lab-upload-conflicts.md) on Rex 1.0.1 and two
  1.0.2 snapshots found that it replaces a file created after any
  preflight listing.
- **Errors and limits:** an empty path list, a bad ref prefix, a directory
  without recursion, two roots with the same basename, fewer entries than
  roots, or multiple roots sent to a non-directory returned `bad_request`
  (400). A missing download source returned `not_found` (404). A declared
  upload larger than available storage returned `too_large` (413) at begin,
  without sending any bytes; the error required **2 GiB free after the
  upload** on this lab filesystem. Neither reply advertised a fixed archive
  size or entry cap. The 1,048,576-byte WELCOME limit is for control
  messages, not an archive budget.

Close the detached block with `block.close` on the original connection.
On snapshot.2683 a detached fs block outlived the client that made it: it
stayed in `session.list_blocks` until closed. `rex_core::fs_transfer` tries
to close it when a job finishes, fails or is dropped. If the close could
not be sent, the clients can reclaim the acknowledged block after reconnecting
to the same authenticated endpoint and server instance and verifying that the
block is still detached in its original session. A close with a lost reply
is never repeated.
The two-root round trip ran at r23 on snapshot.2683. A single-file round
trip also passed on preview.25 at r24 and snapshot.2683 at r25. The
snapshot CLI's `rex cp -r` likewise copied the two roots out of the lab.
This copies between filesystems. It is not Insert File (which uploads through
the terminal before the resulting paths are typed) and not `rex open` (which
opens a file on the desktop). `rex-gui`'s Upload to Pane Folder… and Download
from Pane… run these jobs one at a time per window, after a confirmation in
the window. `rex-tui` uses the same transfer with [explicit paths and
confirmation](terminal-client.md#file-transfers).

## Program marks and Integrations

`rex-gui` uses Rex's foreground process information and OSC 7501 `app`
reports to choose a program mark. A report counts only while its owner is
still in the foreground process chain. Antigravity names include `agy`,
`antigravity`, `antigravity-cli`, `google-antigravity` and `Google Antigravity`.
A wrapper reported only as `bash` needs a recognized `app` report to show
that mark. Lua has no app ID of its own, so `rex-gui` recognizes it only
from a Lua executable in the foreground process chain. These agents have no
plain process name, so only the evidence below shows their mark:

- goose, Prime Agent and Hermes Agent show their mark only from an `app`
  report owned by the foreground process. Hermes Agent also matches its
  Python console script under a Python interpreter in the same process.
- Mistral Vibe (`vibe`) shows its mark from that report, or when the process
  is named `mistral-vibe`, `vibe-acp` or `vibe-app-server`.
- Oh My Pi (`omp`) shows its mark from that report, or from the package name
  `@oh-my-pi/pi-coding-agent`.

The mark clears when the program exits.

**Settings > Integrations** lists the coding agents reported by
`rex skill status`. It uses the same known marks and product names. A pane
mark does not mean Rex can manage the integration: Antigravity appears in
terminal panes but isn't listed in **Integrations** unless
`rex skill status` reports it.

## Program Resume

The [Linux restart exercise](lab-program-resume.md) qualified preview.25 at
r24 with `--restore=true` and an explicit synthetic trust rule. With
`--restore=false`, that build did not advertise OSC 7577 to the program.
Restarting only `rex-gui` left the reporting process alive with the same
PID. Restarting Rex on the same state restored the pane and ran the trusted
record once; clearing the record or closing its block prevented it from
running. A trusted record whose explicit working directory was gone was
declined (`dir_gone`); the replacement shell used the default directory,
not the unavailable saved directory. Another restart with the directory back
did not run the declined record. Neither reconnect nor restart sent a launch,
terminal input, or a Program Resume lookup from `rex-gui`.

A fresh GUI connection did not receive a snapshot of the existing record
until the program reported again. The client can inspect current records
with a deliberate lookup, but neither the events nor the reply describes a
restart outcome: even the successful marker-only restore returned an empty
record list after the program exited. The card never equates **Chosen** or
**Trusted** with a restart. Connections negotiated at r20–r23 display the
unsupported state and receive no lookup (servers below r20 are rejected
during handshake before the card can appear). The
[scrubbed fixtures](../crates/core/tests/fixtures/program_resume/README.md)
cover the wire shapes separately from the live restart.

On snapshot.2742, an inert foreground program matched an explicit detection
and trust rule without an OSC report. At r24–r27 an allowlisted invocation
was trusted and chosen, while an extra argument was refused (`extra_argument`).
Events had a `detected` source and no command arrays at every tested pin.
Only the r27 lookup included `source`; the r24–r26 card does not infer that
missing provenance from an earlier event. With restore on, restarting Rex
launched the allowed program once more and did not launch the refused one.

On stable 1.0.1, a trusted lookup adds `records[].env` at r31 for both
`com.superlogical.terminal.program_resume_records` and `block.method` with
`method: "program_resume_records"`. Both forms omit `env` at r24–r30 and
return `revision_too_low` below r24. The qualified `client.action` form
returns `result.records[].env` at every sampled pin (r20, r23, r24, r27,
r29, r30 and r31). Neither pin in the r30/r31 replay included `env` or
command arguments in `program_resume_changed` events.

The 1.0.2 builds add `program_path` to each record and two
`untrusted_reason` values, `program_not_found` and `program_in_dir`. Both
clients drop `program_path` when they decode a record, and both show
"Reason unavailable" for a reason they don't know. Program Resume was not
exercised against the 1.0.2 builds.

Retained values can contain secrets. Both clients decode only known record
fields before delivering a reply or publishing a live snapshot, regardless
of revision. Both clients refuse the direct and wrapped lookup names on
generic request paths, such as key bindings, palette rows and **Rex API**
in **Rex Ox Diagnostics**, which also omits them from completions. Only
**Show Program Resume** and **Inspect Program Resume** use the dedicated
lookup. The GUI
shows command arguments only after **Show Arguments**. The TUI discards
arguments. These rules apply to Program Resume records, not arbitrary text
from terminal programs or custom actions.

## `rex open`

On snapshot.2683, an ordinary URL, a localhost URL and a file all arrive as
`client_perform_requested` with action `client.url.open`, argument `url`, and
origin `cli`. The command's session and block are included when it runs in a
pane. There is no additional terminal sequence. A localhost URL arrives
unchanged, so `rex-gui` creates a loopback-only forward when the window is on a
remote host. Each forward gets its own `.localhost` name so it does not share
cookies with the browser's usual localhost address. Sites that require the
original HTTP Host or TLS certificate name may reject the rewritten URL. A
file URL names a path on the server, not a local path or a
transfer ticket. `rex-gui` obtains the ticket with the terminal's
`com.superlogical.terminal.download_begin`, not the r23 file-transfer block.
See the [scrubbed wire samples](../crates/core/tests/fixtures/rex_open/README.md).

`rex open` checks the request against the arguments the app declares.
From 1.0.2-snapshot.3126, a sign-in link adds `forward` with the loopback
`port` and `host` its redirect returns to. When a program in the same
terminal already listens on that port, `forward` also carries `address`, the
address the program listens on, and the program's `pid`. The CLI waits for
the client's reply and then exits. It sends nothing when the sign-in
completes, and the server sends no event when the program stops listening,
so the client decides when to close the forward.

`rex-gui` starts a sign-in forward only on a server reached over the
network, when `forward` has `address` and one decoded query value of the
link is a loopback URL on `forward.port`. It listens on that URL's loopback
address. For `localhost` it listens on `127.0.0.1` and refuses the port if
`::1` holds it, also when the request would reuse a forward. Its dial block
connects to `address`, which must be a loopback or unspecified address. When
present, `forward.host` must be `localhost` or a loopback IP address.
Unspecified addresses, including IPv4-mapped ones, dial loopback. The link
opens unchanged after a prompt, even for an allowed host. Five seconds after
the first connection that sent data has ended, the forward stops listening,
and it closes once its connections finish, or after 10 minutes. A second
approved request reuses the forward only if it is still listening, its grace
period has not started, and the bind address and dial target match. Reuse
restarts the 10-minute limit. Otherwise, `rex-gui` replaces the forward if
it can bind the requested port. `rex-gui` refuses ports below 1024 and a
port already in use on this computer. Without a listener reported by
`rex open`, or without a matching loopback redirect in the link's query,
`rex-gui` handles the link as before. It does not start a sign-in forward.
This was checked at r39 and r40 on 1.0.2-snapshot.3126, in an X11 lab whose
server ran in its own network namespace behind a TCP relay.

The snapshot does not attest which command sent the request. `rex-gui` checks
for a Rex CLI connected to the server's Unix socket, and for the same Unix
user on the local server. Remote links require confirmation unless Remote
Control is on and the exact host attached to the window is allowed. If that
permission is lost before the link opens, `rex-gui` does not open the link and
closes any forward it started for that request. Remote files always require
confirmation. The server must accept the client's reply before `rex-gui` hands
the target to the desktop, so confirmation and transfer must finish before
the command times out. Files are capped at 100 MiB and saved without execute
permission or overwriting an existing download.

`rex-tui` uses the same terminal byte stream for file downloads after explicit
review and confirmation. It also waits for Rex to acknowledge the reply
before publishing the file. See [Review links and files from Rex](terminal-client.md#review-links-and-files-from-rex).

## Forward Port listener suggestions

See [Block Methods](https://www.superlogical.com/rex/docs/automate/server-api#block-methods)
in the Server API guide, and run
`rex api describe com.superlogical.terminal.ports` (and
`com.superlogical.terminal.blob_read`) against a server build for the full
reply schema (`id`, `truncated`, optional `pid`, scoped IPv6 addresses, and
process metadata).

`status: "ok"` with empty `ports` and `processes` arrays and `truncated`
false (or omitted) is a complete empty scan. A reply with `truncated: true`
is incomplete until the client reads the stored list. A `partial` scan may
still omit listeners even after the client reads the whole stored list.

Each pin was checked with two attached panes: one with two IPv4 addresses
and an IPv6-only wildcard sharing a port, and one with a different port.
Both panes were read before starting services, while listening, and after
stopping them. On each pin, the connection received exactly one start and
one stop snapshot per pane without an intervening read.

| Server | Selected API | `terminal.ports` | `ports_changed` |
| --- | --- | --- | --- |
| preview.25 | r24 | Separate TCP addresses and pane-scoped results | Start and stop snapshots, including an empty list |
| snapshot.2683 | r25 | Same | Same |
| snapshot.2683 | r20 | Same | Same |
| snapshot.2742 | r27 (wire probe only) | Same | Same |

`ports_changed` is a `session_event` → `block_event` from
`com.superlogical.terminal`, with the session and block IDs in the envelopes.
It carries a replacement scan in the same shape as the read. The desktop
app only applies matching scans to the open picker. The server scans in the
background, so an idle pane's changes may not be reported right away.
**Refresh Suggestions** reads again even on a server that doesn't send the
event. It doesn't create a tunnel.

The picker lists TCP destinations by bind address and port. IPv4 and IPv6
wildcards dial `127.0.0.1` and `::1`, respectively. An IPv6 literal is
bracketed in the row, not in the tunnel's `host` argument.

When a scan is truncated and names a stored result, both clients check
`session.describe_block` for `blob_read` on that pane. They read the same
`id` from byte offset zero until `eof` and decode the result as a port scan.
The desktop app does this for truncated `ports_changed` events as well. It
uses the original scan's sequence to decide whether to start or continue
recovery. It stops reading an older scan when a newer snapshot takes its
place. The terminal client also recovers the full scan when it rechecks a
listener the user selects.

If the server doesn't advertise `blob_read`, or a read fails, the clients
keep the entries from the truncated reply and warn that the list is
incomplete. Recovery stops after 15 seconds or for a stored reply larger
than 16 MiB. In rex-gui, the picker keeps prior suggestions visible during
recovery, or shows the current preview if there are no prior suggestions.
These rows cannot start a forward until recovery finishes. Manual entry
and **Stop Forwarding** remain available. The fake peers check unavailable
discovery, an expired result, and a late result that cannot replace a newer
scan or picker.

The large-scan lab used a synthetic pane with more than 10,000 loopback
listeners. `terminal.ports` returned 455 rows with `truncated` and `id`.
Both pickers showed a listener beyond that prefix. Neither created a
forward during the check. A direct API probe on each build read 28 pages
and matched the decoded count to the number of listeners in the pane.

| Server | Selected API | Desktop backend | Terminal client |
| --- | --- | --- | --- |
| preview.25 | r24 | X11 | PTY |
| snapshot.2683 | r20 | GNOME Wayland | PTY |
| snapshot.2683 | r25 | X11 | PTY |
| snapshot.2742 | r26, r27 | X11 | PTY |
| snapshot.2819 | r30 | X11 | PTY |
| 1.0.1 | r28, r29, r30 | X11 | PTY |

The small-scan desktop lab checked preview.25 r24 and snapshot.2683 r25 on
X11 and snapshot.2683 r20 on Wayland. The open picker updated when a
listener was removed and restored. The chosen forwards returned distinct
service markers, listened only on local loopback, and closed on
**Stop Forwarding**.

## Tunnel compatibility at r28 and r29

Rex 1.0.1 (`fd6318a2`) advertises r0–r31. Private wire peers offered r20
through r27, r28 or r29 and selected their exact maximum. Each WELCOME
reported a 1,048,576-byte control message limit. The peers attached to the
same session and read the same tunnel blocks before closing them.

| Same block, read by each peer | r27 | r28 | r29 |
| --- | --- | --- | --- |
| Unix dial or listen | Resolved `target` or `address` | Also `requested_path` | Same as r28 |
| SSH-agent listen | Server-chosen `address` | Same as r27 | Also `ssh_agent: true` |
| TCP dial | `target`, no `requested_path` or `ssh_agent` | Same as r27 | Same as r27 |

`requested_path` preserves the supplied spelling, including `~/` in an
inert dial. It never appeared on the agent listener. The ordinary Unix
listener never gained `ssh_agent`. The same r27 peer could create all these
blocks on stable; snapshot.2742 at r27 rejected the new `path` and
`ssh_agent` options as unknown. Stable accepting a create at a lower
revision does not make that option part of the older contract.

An actual Unix connection to the lab listener produced the same
`connection_requested` event at all three pins. It had a `conn:<uuid>` ref,
the creating client's ID, and an empty `peer`. Both directions of the Unix
dial and listen streams carried fresh markers and closed after half-close.
Closing each listener removed its socket and block. A marker-only fake
agent reached one already-open terminal and a terminal opened later in the
same session. An unrelated session never received the marker. Neither
terminal could reach the fake agent after the listener closed. No key or
real agent took part.

The paired wire checks matched response keys for bootstrap, attach, list,
view, status, keymap and terminal size; the help and creator catalogs also
matched. An invalid block read returned the same error at all three pins.
Terminal streams returned a 32-byte WELCOME and retained the same nonce on
resume. The probe read the synthetic shell's prompt after the output marker
before cutting the transport, and included those bytes in the resume offset.
Each stream carried fresh output before and after resuming. Three fresh
stable labs completed the comparison at all three pins. These are focused
comparisons, not a replay of every session mutation or event.

Both native clients ran the same Forward Port check with a private r29
maximum on 1.0.1 pinned to r28 and r29, snapshot.2742 at r27, and
snapshot.2683 at r20. The GUI also ran on headless GNOME Wayland at both
candidate pins. Each client attached, resumed its control identity after a
transport cut, and created one TCP dial with `host`, `port` and
`client_address`. Two local connections used separate byte-stream tickets
and carried markers before and after half-close. Stop removed the listener
and detached block. After the app attached and resumed, a separate peer
created a Unix listener at r28 or an agent listener at r29. The peer owned
that listener, and both apps received its event without opening a stream
for it. Neither app sent a listen create or an agent option during
attachment, resume, forwarding or detach. An explicit SSH Agent setting in
`rex-gui` remained a transport setting, not permission to forward an agent
to a session.

**Listeners created before attach.** Through `PaneSizing`, clients claim
ownership only for individual terminal panes they present and size
(`rex-tui` in its active tab; `rex-gui` across its main window and any
separate presenter window), never tunnel listeners on attach. In isolated
labs qualified in `13d26fc2` at r20, r24, r25, r27, and 1.0.1, `rex-gui`
(X11 and GNOME Wayland) and `rex-tui` left the peer as owner and addressee
of the next connection request for a loopback TCP listener across attach,
switch, and reconnect. That qualification did not cover remote transports,
Unix-socket listeners, or SSH-agent listeners.

On X11 at r28 and r29, both clients also forwarded a loopback URL from
`rex open` while the peer listener was present. Neither created the forward
until the user approved it. The GUI handed the rewritten URL to a lab
opener instead of launching a browser. Both apps passed the same byte and
Stop checks.

TCP still depends on the dial flavor, not r28. There is no Unix-path or
SSH-agent forwarding UI.

## Local pairing compatibility at r30

See `server.pairing.open`, `server.pairing.confirm`, `server.pairing.reject`,
`server.pairing.close`, `server.pairing.remove`, and `server.status` in the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)
for the invitation lifecycle, status polling, local-transport permissions,
and error semantics.

A control client pinned per row observed these builds:

| Build | Revisions | `pairing` in `server.status` | `server.pairing.*` | CLI `rex pair` |
| --- | --- | --- | --- | --- |
| 1.0.1 | r30, r31 | yes, local Unix caller | yes | absent |
| 1.0.1 | r29 pin | absent | `revision_too_low` (400) | — |
| 1.0.2-snapshot.3133 | r30–r41 | yes | yes | yes |
| 1.0.2-snapshot.3317 | r41 pin | yes | yes | yes |
| 1.0.2-snapshot.3317 | r47 default | yes | yes | yes |
| 1.0.2-snapshot.3317 | r29 pin | absent | `revision_too_low` (400) | — |
| 1.0.2-snapshot.2742, snapshot.2683 | r27, r20 | absent | `method_not_found` (404) | — |

The five methods are local only: the server accepts them on its Unix socket
(or Windows named pipe) and answers other connections with 403. On these
three builds `pairing` appears in `server.status` and
`session.bootstrap.server_status` only for a local caller and never holds
the link. No event reports pairing changes; poll `server.status`, such as
once a second until `pairing.open_until`. snapshot.3317 at r41 and r47
returned the same `pairing` shape and listed `device_policy` in its WELCOME
features.

On the same isolated Rex 1.0.1 server, peers offering r20–r29 and r20–r30
selected r29 and r30, respectively. The server advertised r0–r31 and a
1,048,576-byte control limit on both connections.

| Check | Stable r29 | Stable r30 | snapshot.2742 r27 and snapshot.2683 r20 |
| --- | --- | --- | --- |
| `server.status` and `session.bootstrap.server_status` | No `pairing` | `pairing: {"state":"off"}` on local Unix | No `pairing` |
| Close an already closed window | `revision_too_low` (400) | Returns `pairing.state: "off"` | `method_not_found` (404) |
| Confirm, reject, or remove a valid but absent device ID | `revision_too_low` (400) | `not_found` (404) | `method_not_found` (404) |

The two stable peers saw matching ordinary reply keys after excluding that
member, matching catalogs, the same rename and view events, and fresh
terminal output before and after data-stream resume. The catalogs list the
pairing methods even at r29; a listed method does not grant local authority.

### Live pairing lifecycle

These rows were observed on isolated 1.0.1 at r31 unless a row names
another build. Samples use synthetic names.

| Event | Server state afterwards | What the device saw |
| --- | --- | --- |
| Open | Window open for 5 min; `open_until` = call + 5:00 | — |
| Device asks | `request` present within 1 s | Code shown |
| Second device asks while one waits | Unchanged | "another device is already waiting…" |
| Confirm | Device in `devices`, window closed | "Paired with lab-alpha" |
| Reject | `request` gone, window stays open | "the server's owner did not allow this device" |
| Device withdraws (Ctrl-C) | `request` gone within 3 s, window stays | "interrupted" |
| Open again while a device waits | New window, old link dead, `request` gone | "this pairing link has stopped working" |
| Close while a device waits | Window and `request` gone | "this pairing link has stopped working" |
| Window expires with a device waiting | `open_until` and `request` gone at `open_until` | "this pairing link has stopped working" |
| Server restart with a device waiting (snapshot.3317 at r41) | `state: off`, no window, no request | Waited, then "the server did not answer…" |
| Server restart with a paired device (snapshot.3133) | Device still listed, `state: on` | — |
| Remove | Device gone; `off` soon after if it was last | — |
| Same device pairs again | Old entry stays listed | Device prints `rex pair remove <12 hex>` to clean up |

A waiting request carries `device_id` (`nodekey:` and 64 lowercase hex),
the device's chosen `name`, six ASCII digits in `code`, and `requested_at`.
The device CLI prints the code as `123 456`, and the two matched. Each
`rex pair LINK` attempt uses a fresh key. `devices` is omitted when empty
and lists oldest first. The `open` reply has the link and
`{"state": "on", "open_until": …}`; `confirm` returns the new device with
`connected: true` and no `open_until`; `reject` and `remove` return the
remaining status. `state` is `off`, `starting`, or `on`, and an unknown
value reads as `starting`.

Observed errors: confirm or reject of an absent request returns `not_found`
(404) "no device with that ID is waiting to pair"; remove of an absent
device returns `not_found` (404) "no paired device has that ID"; a bad ID
returns `bad_request` (400); `close` with no window succeeds; and the other
four calls answered in under 1 ms in the lab. The server's help says `open`
can take up to 30 s while pairing comes online, and asks callers not to log
or save the one-time token in the link.

### Unanswered pairing mutations

A dropped reply leaves the server's mutation applied and only the answer
lost:

| Dropped reply | What the server had done | A later identical call |
| --- | --- | --- |
| `confirm` | Device paired | `not_found` |
| `reject` | Request rejected, device told | — |
| `remove` | Device removed, `state: off` | `not_found` |

One `server.status` read after the loss told which outcome happened. A
repeat is harmless on the server but the client never sends it on its own.

### Client behavior

`rex-gui` manages pairing on local servers. **Settings > Server** shows
**Paired Devices** from the same `server.status` reply as the rest of the
page, while the **Pair Device** sheet polls `server.status` once a second
on one connection while it shows a pairing link or a request. The server
has no pairing change event, so a page shows changes made elsewhere only
after **Refresh**, a Tailscale event, or the open sheet's status poll. The
sheet opens on the tailnet-address code when Tailscale is ready, or the
Tailscale guidance otherwise; **Use a Pairing Link Instead** calls
`server.pairing.open` and shows the link as a QR code. **Done**, Escape and
a server change close the window only if the sheet opened it. **Review…**
opens a request from a window opened elsewhere without opening or closing
its window.

**Approve**, **Reject** and **Remove Device** are explicit choices. After a
choice whose outcome is unknown, the client sends no retry and reads the
status once on a separate short connection. The link and code print as
redacted in `Debug` and have no `Display` or `Serialize`; the link reaches
the clipboard only through **Copy Link** and is cleared when the sheet ends
if unchanged. The API Console still refuses `server.pairing.*`, strips the
`pairing` member from manual status and bootstrap replies, and points to
**Settings > Server**.
Bootstrap, **Settings > Server > Details**, host **Test** and the Tailscale
alert reader keep projecting their existing fields even when a synthetic
reply contains a pending request or known or unknown pairing state. A synthetic
`paired_device` principal with transport `pairing` does not pass the
`peer`/`unix` check for `rex open`, even if it claims CLI origin. Ordinary
GUI Remote Control still uses the configured grant for the server
connection; requester identity does not widen the grant.

`crates/core/tests/api_compatibility.rs` tests only the four non-opening
calls (`close`, `confirm`, `reject`, and `remove`) on a closed lab server.
The live `tools/lab/pairing_gui.py` probe passed on Rex Server 1.0.1 at
r31 and 1.0.2-snapshot.3133 and 1.0.2-snapshot.3317 at r41, on X11 and
headless GNOME, and on 1.0.2-snapshot.3317 at its default r47 on X11:
seven runs, each opening a pairing link, approving the device lab's
request, listing the device and removing it. The device lab ran
1.0.2-snapshot.3133's `rex pair` CLI. The 1.0.1 server has no `rex pair`
command, though its `server.pairing.*` methods work. The pairing link
carries the server machine's host name to Rex's relay, so the probe runs
the server under `hostname lab-alpha` and the device command under
`hostname lab-beta` in user and UTS namespaces, and checks the copied
link's name is `lab-alpha` before starting the device.

### What the server cannot support

- Device-chosen names are unverified; the UI says so and relies on the
  comparison code.
- No change event: management is a polled view while the sheet shows a
  pairing link or a request and a snapshot on the page otherwise. A request
  that arrives while the sheet is closed shows only after **Refresh** or a
  Tailscale event.
- Stale entries from a device that paired again stay listed until removed;
  the client cannot tell which entry is current beyond `paired_at`.
- Lab pairing uses the network: `server.pairing.open` brings a tunnel up
  through Rex's relay service. The server's own log records the device name
  and short ID when it asks and when it pairs, not the code or link.

### Not observed in labs

- A paired device's own `server.status` or `server.pairing.*` calls, or
  **Remove** closing a live device connection. `connected: true` was seen
  only in the confirm reply during the handshake.
- A request arriving over TCP or Tailscale.
- An open failing with `timeout` or `conflict`, a confirm failing with
  `conflict`, `pairing.state: "starting"`, `pairing.error`, or a policy with
  `allow_pairing` off at machine level.
- Older Rex apps may not accept `rex://pair` links.

## Byte streams (`rex.data.bytes.v1`)

`rex.data.bytes.v1` carries a file or a TCP connection's bytes, and the
client sends on it too. Typed filesystem and terminal `rex api describe`
descriptions document byte directions for those streams, whereas the generic
**Data Connections** section of a server's `/llms.txt` generalizes terminal
server-to-client direction to all data streams. The EOF and half-close
behavior below was tested by probing preview.23 on an isolated socket.

- **Uploads (`upload_begin`, r11).** Send exactly `size` bytes in binary
  messages of at most 64 KiB, then one empty binary message. The server closes
  with 1000 once every file of the batch has arrived and their paths are typed.
  A client close aborts the batch, and so does closing the control connection
  before then, so a batch's streams run at the same time and the control
  connection stays up until they close. `crates/core/src/upload.rs`.
- **Tunnels (`com.superlogical.tunnel.dial`).** The block connects to its
  `host` and `port` on the server's side. Each connection the client accepts
  opens its own stream with `data.connect` using `data_ref_id: conn:<uuid>`
  with a new UUID. The stream carries the connection both ways. An empty
  binary message ends one direction, as a TCP half-close does, and the
  server closes with 1000 once both have ended. Other references close
  with 1008 after the handshake. Every revision preview.23 offers lists
  the creator, so Forward Port checks `block_creator.list` rather than the
  revision.
  `crates/core/src/tunnel.rs`.

## Terminal input order

See `client.key`, `client.action`, `block.method`, and `block.event` in the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)
and **Order of Requests** in a server's `/llms.txt` for server-side request
ordering (`client.key`, `client.action`, and `block.event` run in order on a
connection; `block.method` does not wait for earlier requests).

In practice, the server reorders terminal `write` calls sent back to back
far more often than not. On preview.23 and the r9 build, two writes swapped
places in 60 to 84 percent of runs, and nearly every run of ten or more
arrived out of order. A `client.key` sent right after a `write` overtook it
in nearly every run. Waiting for each answer before sending the next request
kept the order in every run, so the clients send a block's input through a
fenced queue in `crates/core/src/input.rs` that issues `client.key` and
terminal `write`. Each block keeps one `write` in flight at a time and holds
later keys behind it; writes wait for earlier keys too. Input queued behind
an unanswered request is discarded, and queued input does not cross
reconnects. The only exception is an unsent mouse release for a confirmed
press, which may go out on a replacement connection only after the caller
revalidates the pane and mouse encoder mode; an unanswered mouse press never
authorizes a release, and an unanswered mouse release is never retried.
`crates/core/tests/write_order.rs` is the opt-in check. On 1.1.0-preview.4
at r69 and 1.1.0-snapshot.3811 at r69 through r73, it saw no reordered
input in any of its 21 cases.

### Large terminal pastes

A terminal can take up to 2,097,152 bytes of UTF-8 in one text drop. In
[private Unix labs](lab.md#check-large-terminal-pastes), `help.all` listed
`com.superlogical.terminal.drop` and the terminal claimed `text/plain` on
1.1.0-preview.4 at r69, snapshot.3811 at r69–r73, snapshot.3842 at r73–r74
and snapshot.3905 at r74–r75. All ten runs accepted exactly 2 MiB and
returned `refused` for one byte more. Stable 1.0.1 at r31 advertised
neither and returned `method_not_found`.

The clients name the session and block and send one `args.items` entry
with `kind: "data"`, `mime: "text/plain"` and `size` in bytes. They omit
`at`, `path` and inline data. Rex returns one `send` ref for item 0.
`data.connect` on the same block opens `rex.data.bytes.v1`. The stream
takes a tar with one regular file, then an empty binary message. Sending
raw text instead of a tar closed with 4006 on preview.4.

In each supported run, the unfocused PTY received no paste before the
empty message. Closing without that message sent nothing. With it, the
PTY received the text once between the two addressed keys. The focused
PTY received nothing. Close 1000 confirms the drop, not that the program
has read all the bytes.

Rex chose the bracketed mode at the end of the transfer. Turning the mode
off before the empty message lost the brackets and turned LF into CR.
Without brackets, CRLF became two CRs. In both modes, Rex replaced Escape
and NUL with spaces. The clients therefore use ordered `write` calls for
bracketed multiline text and controls other than tabs and line breaks.
This keeps a mode change during the drop from turning an unconfirmed
newline into Enter. For plain input the clients normalize line endings
before the drop.

At every supported revision, if bracketed paste turns off while `rex-gui`
reads the clipboard, the normal warning applies. If it turns off while
`rex-tui` waits for focus, the client cancels an unconfirmed paste that
would need the warning. Cancelling a guarded paste discards input queued
behind it for that pane. A key waiting for a paste names the pane
explicitly, so a focus move that Rex has not yet reported cannot redirect
the key. After relative navigation or a focus recovery read, `rex-gui`
uses the pane from the acknowledged text paste. Without that receipt it
discards dependent keys. A new navigation request ends that dependency.

`TerminalInput` uses a drop only for a paste that needs multiple writes,
on the qualified pins and a terminal creator row claiming `text/plain`.
It holds later input in the same lane through close 1000. A failure drops
waiting input. Neither client retries the drop or switches to writes after
submitting it. Switching sessions in `rex-tui` cancels a pending drop
before the end message. After that message the paste can still arrive.

A synthetic host PTY drove `rex-tui` through the recording relay. On
preview.4 at r69 and snapshot.3905 at r75, a 2 MiB Unicode paste used one
extra data stream. Stable at r31 and preview.4 capped at r68 kept the
1 MiB limit and used no extra stream. At all four pins the receiving PTY
matched the expected bytes with brackets on and off, including the next
key. Cancelling a multiline paste sent nothing. A paste one byte over the
limit sent nothing and the next key arrived. These checks did not cover
SSH or remote panes.

## Directional pane focus

Where `rex-gui` keeps focus of its own, it picks the target of
**Focus Pane Left**, **Focus Pane Right**, **Focus Pane Up** and
**Focus Pane Down** itself: in a tab or pane window, in the Quick Terminal,
and in the main window while a tab or pane window is open. Both clients
also predict the pane Rex will focus while a move is in flight.
`rex_core::focus_direction` holds the rule for both.

The [focus probe](lab.md#record-where-directional-focus-lands) ran 55
cases on 1.0.2-snapshot.3468 at r55 and 1.1.0-preview.1 at r57, with
identical answers. 1.1.0-preview.4 at r69 and 1.1.0-snapshot.3811 at r69
through r73 gave the same 55 answers. Rex resolved every move the same way:

- Tiled and non-minimized floating panes compete as one set. A minimized
  float is never chosen. Zoom does not enter the target comparison.
- The candidates must overlap the origin across the move. The nearest
  near edge ahead wins. A tie goes to the pane focused most recently,
  then to pane order. A pane that starts inside the origin's span is
  behind it.
- With `wrap`, if nothing overlapping is ahead, the farthest overlapping
  pane behind wins, with the same tie rules.
- With `wrap` and no overlapping pane at all, as in a single row moving
  down, Rex takes the pane whose near edge comes first, then the one whose
  edge across the move is closest to the origin's, and on a tie the last
  in pane order. Recency does not count here.

In the zoom cases, all three builds (1.0.1 at r31, 1.0.2-snapshot.3468 at
r55 and 1.1.0-preview.1 at r57) ended zoom on a move from a tiled zoom to a
hidden tile or from a fullscreen floating pane to a hidden tile. Moving
from an unzoomed float to the tile that was already zoomed kept that tile
zoomed.

Stable Rex Server 1.0.1 at r31 answered 5 of the 55 cases differently. It
ignores recency on a tie: of two panes at the same distance, it took the
first in pane order, except that a float exactly covering a tile won over
the tile. In a column O, N, F, a wrapped move down from F went to N, the
nearest pane behind, rather than O. The tie rule follows the server build:
nine tie cases gave the same answers at r30 and r31 within each build.
The two newer builds still used recency at both pins; stable 1.0.1 did not.

Both clients predict in-flight focus with the newer rule, and `rex-gui`
uses it when it picks a local target, so on 1.0.1 those moves can land on
a different pane than the ordinary main window would.

`rex-tui` doesn't send keys to its prediction. After **Focus pane left**,
**Focus pane right**, **Focus pane up**, **Focus pane down**, **Next pane**,
**Next window** or **Previous window**, it holds the keys you type until
Rex confirms the pane. The reply to the `session.focus_*` request carries
a `revision`, and the view at that revision names the focused pane. The
keys then go to that pane in the order you typed them. A newer view on its
own isn't proof, because another client may have moved focus. A key you
type while a later painted frame or applied view shows another pane is
discarded rather than sent to the confirmed pane. If Rex refuses the
move, no view at that revision arrives, 3 seconds pass, the confirmed
pane closes, disappears from a view or becomes unavailable, or the
connection or session changes, `rex-tui` discards the held keys and says
so in the status line. When the wait ends after Rex confirmed a revision
that hasn't arrived, `rex-tui` reads the view and refuses new keys and
pastes until it has painted that revision. **Focus and raise a float**,
creating a pane and
another focus move end the wait the same way. A paste
during the wait is not sent, and the keys typed before it or after it
during the wait are discarded too. The replies to all seven
`session.focus_*` requests carried `revision` on 1.0.1 at r30 and r31,
on 1.0.2-snapshot.3468 at r55 and on 1.1.0-preview.1 at r57. The
prediction still picks the origin of a further move and discards typing
toward an unavailable pane. Mouse reports aren't held: they go to the pane
under the pointer.

When `rex-gui` picks the target itself, it holds keys typed after the
move until Rex confirms that pane. A `session.focus_*` reply carries
only a revision, so the view at exactly that revision must show the
chosen pane focused, and in the main window its tab active. A view read
after a reply without a revision shows what Rex focused, not that this
move did it, so it confirms nothing. The window's own input route must
then name the same pane, and the held keys go there in one pass. A pane
hidden by zoom can be the chosen pane; Rex ends the zoom when it focuses
it. If Rex focuses another pane, does not answer, refuses, or the pane
leaves the window or becomes unavailable, even for a moment, the held
keys are discarded with a notice and never go to another pane. The same
happens 6 seconds after the move, or past 256 events or 16 KiB, where
releases count toward both limits. A paste or text that no key press
typed is refused and discards the held keys. A pointer choice, another
command, another move or leaving the window ends the hold too. Once the
held keys are discarded, the hold can still refuse fresh typing until
the move settles or 6 seconds pass. A peer's newer view does not
confirm the move, but a tab window can use it for fresh typing once the
hold ends.

Every revision a move's reply names raises a floor for that window,
even when the reply comes after 6 seconds or a later move has replaced
the hold. Fresh typing, pastes, IME compositions and forwarded key
bindings wait for the client to admit a view at or above the floor. If
the hold expires while an announced newer view is still pending, that
revision also raises the floor. A late reply still applies. A later
move, a refused move or a switch that fails leaves the floor in place.
The floor no longer applies if the connection drops or the session
changes.

Admitting a view and painting its focus are separate checks. The main
window and Quick Terminal also wait for any pending view paint. A tab
window that follows Rex focus waits for its own frame to show that
focus. A tab window whose local pane choice owns input and a pane
window do not wait for a separate focus paint.

After expiry, if no newer view or reply revision is pending, fresh
keys in a tab window, the main window or the Quick Terminal can go to
the pane shown there, which may be the pane Rex left. A pane window
keeps its local pane choice after expiry. If that choice is still
unconfirmed, typing waits for confirmation or a new selection. If a
move from a tab or pane window is cancelled before submission because
the destination is no longer available, the window asks you to select a
pane again, even after the hold expires.

When the view Rex named hasn't arrived 3 seconds after the move,
`rex-gui` reads the session once. A failed read or an older view leaves
the floor in place. Each notice shows once per hold. Repeats and releases
wait with held presses that carry a physical key identity. AltGr text
uses that identity locally without sending a physical key name or a
release to Rex. Repeats and releases of keys pressed before the move
take the route they would take without the hold.

Both clients compare layout fractions from the server view. Pane gaps,
minimum drawn sizes and cell rounding do not change the result. A pane
window compares only the panes in its layer. Other windows skip panes
shown in another window, but keep panes hidden by zoom.

Rex remembers focus for the session. `rex-tui` tracks the most recent
confirmed focus in each tab from the views it applies. `rex-gui` uses the
main window's visits for its tabs and tracks confirmed visits separately
in each detached window. A client can miss visits between views and break
a tie differently from Rex.

## Verification

For current behavior checks, use 1.1.0-snapshot.3905 at the default r75
and pinned r74, 1.1.0-snapshot.3842 at r74 and pinned r73,
1.1.0-snapshot.3811 at r73 and pinned r69 through r72,
1.1.0-snapshot.3779 at the default r69 and pinned r67 and r68, and
1.1.0-preview.4 at the default r69. Use
1.1.0-snapshot.3750 at r67 and pinned r57 through r66, and
1.1.0-preview.3 at r65. Use
1.1.0-preview.1 and 1.1.0-snapshot.3518 at the default r57 and pinned r55
and r56, 1.1.0-snapshot.3555 at the default r57, 1.0.2-snapshot.3468 at the
default r55 and pinned r47 through r54, 1.0.2-snapshot.3416 at the default
r50, 1.0.2-snapshot.3317 at the default r47 and pinned r41 through r46,
1.0.2-preview.3 at the default r41, 1.0.2-snapshot.3126 at the default r40,
1.0.2-snapshot.3099 at the default r39 and pinned r32 and r33, stable 1.0.1
at the default r31 and pinned r28, r29 and r30, preview.25 at r24,
snapshot.2683 at r25 and r20, and snapshot.2742 at r27 and pinned r26 (see
[the lab kit](lab.md)). The table lists tested server builds, including
builds below the r20 client floor.

| Server | Build | Advertised | Selected |
| --- | --- | --- | --- |
| `0.0.1793420730-g6d0d9a` | `6d0d9a36` | 0–9 | 9 |
| `0.1.0-preview.23` | `c67cc2d0` | 0–19 | 19 |
| `0.1.0-snapshot.2564` | `b7435e08` | 0–21 | 19 (older client offer) |
| `0.1.0-preview.25` | `b070aae6` | 0–24 | 24 |
| `0.1.0-snapshot.2683` | `8d139115` | 0–25 | 25 |
| `0.1.0-snapshot.2742` | `96b88e29` | 0–27 | 25, 26, 27 |
| `0.1.0-snapshot.2819` | `55e9b634` | 0–30 | 20, 25, 27 (substitution probes); 20, 30 (wire checks) |
| `1.0.1` (stable) | `fd6318a2` | 0–31 | 27, 28, 29, 30, 31 |
| `1.0.2-preview.2` | `08104eed` | 0–37 | 31, 32, 33, 37 |
| `1.0.2-snapshot.3099` | `b634ebb2` | 0–39 | 31, 32, 33, 34, 35, 36, 37, 38, 39 |
| `1.0.2-snapshot.3126` | `f6d2c5e3` | 0–40 | 39, 40 |
| `1.0.2-preview.3` | `b74a3a36` | 0–41 | 39, 40, 41 |
| `1.0.2-snapshot.3133` | `b745aef6` | 0–41 | 39, 40, 41 |
| `1.0.2-snapshot.3317` | `78afbd3a` | 0–47 | 20, 41, 42, 43, 44, 45, 46, 47 |
| `1.0.2-snapshot.3416` | `f0eaa2ae` | 0–50 | 47, 50 |
| `1.0.2-snapshot.3468` | `55819dab` | 0–55 | 20, 47, 48, 49, 50, 51, 52, 53, 54, 55 |
| `1.1.0-preview.1` | `02a71f8d` | 0–57 | 55, 56, 57 |
| `1.1.0-snapshot.3518` | `73131c72` | 0–57 | 55, 56, 57 |
| `1.1.0-snapshot.3555` | `93207f86` | 0–57 | 57 |
| `1.1.0-preview.3` | `1e625b63` | 0–65 | 65 |
| `1.1.0-snapshot.3750` | `031732d5` | 0–67 | 57–67 |
| `1.1.0-snapshot.3779` | `7d21151e` | 0–69 | 67–69 |
| `1.1.0-preview.4` | `7d21151e` | 0–69 | 69 |
| `1.1.0-snapshot.3811` | `60f353c2` | 0–73 | 69–73 |
| `1.1.0-snapshot.3842` | `9a58183e` | 0–74 | 73–74 |
| `1.1.0-snapshot.3905` | `12055c53` | 0–75 | 74–75 |

`snapshot.2819` is recorded here for two narrower scopes rather than a
separate full client qualification: substitution probes at r20, r25, and r27
(in place of unavailable snapshot.2683 and snapshot.2742 binaries for the
shared-host, ownership, two-GUI, late-reply, and last-tab probes), and
pinned wire checks of WELCOME, `session.bootstrap`, and catalog visibility
at r20 and r30.

The stable r27 lab checked `rex-gui` on X11 and headless GNOME Wayland and
`rex-tui` in a PTY. It exercised sessions, panes, input, clipboard, file
transfer and Program Resume. The GUI also opened Onboarding and Settings.
Both clients sent input over lab OpenSSH forwarding and through a TLS relay
at a synthetic `.ts.net` address. These checks don't cover a live tailnet or
pairing. Filesystem (tar) transfers and Program Resume are not available at
the r20 floor; terminal-channel uploads (r11) and downloads (r13) predate
r20.

Preview.14 (0–12) and snapshot.2531 (0–19) passed the same probe while the
client offered r9–r10, selecting 10. They weren't run again.

The five lifecycle probes passed at all nine server and revision
combinations up to stable 1.0.1 in the matrix below. On the 1.0.2 builds,
the control and terminal probe passed on snapshot.3099 at r32, r33, r36 and
r39 and on preview.2 at r37. The file transfer probe passed at r39 and r37,
and the pairing probe at r33, r39 and r37. Both stall probes and the
quiet-stream probe passed at r39. At r20, the filesystem probe checks
refusal. The pairing probe also passed on stable at r27, r29, r30 and r31,
on snapshot.2742 at r27, and on snapshot.2683 capped at r20.

Both clients selected r31 on stable 1.0.1, r30 with a client cap, and r27 on
snapshot.2742. At r31, the GUI card on X11 and headless GNOME Wayland and
the TUI overlay in a PTY showed a trusted fixture record. The replies
contained a retained environment field; neither client displayed its
names or values. On X11, **Restore Generated Name** kept the original
session ID and replaced the custom label with Rex's generated name.

Both clients selected r39 on snapshot.3099 and r37 on preview.2 without a
cap. On X11, `rex-gui` passed the lab smoke test (32 of 32 steps) on
snapshot.3099. On headless GNOME Wayland it passed 31 of 32 steps at r39.
The `sidebar-toggle` step fails the same way in a client that offers only
r20 to r31. The [Undo Close checks](#undo-close-arguments) on X11 also
covered typing, splits, the palette, **Rename Tab**, and **Move Tab to New
Window** and back, at r39, r37, r33, r32 and r31. `rex-tui` attached,
switched sessions and typed in a PTY at the same pins except r37. Checks
against snapshot.3099 and preview.2 did not cover TLS, SSH, port forwards
or Program Resume for either client.

On snapshot.3126 at r39, the control and terminal probe, the file transfer
probe, both stall probes and the quiet-stream probe passed. On X11
and headless GNOME Wayland, `rex-gui` passed the lab smoke test (32 of 32
steps). On X11 it also ran **Undo Close** for a tab and a session, an
upload, and **Forward Port…**, and **Settings > Server** kept **Start
Server** unavailable for this build. `rex-tui` attached, split, closed a
pane and brought it back with **Undo close** in a PTY. These r39 checks did
not cover TLS, SSH or Program Resume. On this build, `rex open` refuses a
sign-in link whose `redirect_uri` is a loopback port when `rex-gui` is
attached, because the CLI adds a `forward` argument that `rex-gui` does not
accept.

Both clients selected r41 on preview.3 and snapshot.3133 and r40 on
snapshot.3126 without a cap. `rex-gui` selected r40 on snapshot.3133 with a
cap of 40; `rex-tui` was not run capped. **Copy Version Info** in `rex-gui`
showed "Negotiated API r41" on preview.3 and snapshot.3133, "Negotiated API
r40" on snapshot.3126 and on capped snapshot.3133, and "Negotiated API r31"
on stable 1.0.1. `rex-tui` shows no negotiated revision, so a pass-through
proxy in front of the lab server logged its WELCOME: r41 on preview.3 and
snapshot.3133, r40 on snapshot.3126 and r31 on stable 1.0.1, all without a
cap. In X11 labs, `rex-gui` passed the lab smoke test (32 of 32 steps) on
preview.3 at r41, and the [Undo Close checks](#undo-close-arguments) at
every pin above. `rex-tui` switched sessions in the same PTY runs. On
preview.3 at r41, the control and terminal probe, the file transfer probe,
the pairing probe, both stall probes and the quiet-stream probe passed. The
control and terminal probe and the pairing probe also passed on
snapshot.3133 at r41 and capped at r40, and on snapshot.3126 at r40, where
the file transfer probe passed too. On snapshot.3126 the pairing probe
passed at r30, r33, r36, r39 and r40. These checks did not cover GNOME
Wayland, TLS, SSH, port forwards or Program Resume at r40 or r41.

On 1.0.2-snapshot.3317, the control and terminal probe, the file transfer
probe and the pairing probe passed at the default r47 and capped at each of
r41 through r46. The control and terminal probe and the file transfer
probe also passed capped at r20. On 1.0.2-snapshot.3416, which advertises
r0–r50, all three passed and selected r47 without a cap. Unit tests check
that a cap above r47 falls back to r47. In X11 labs and PTYs, a
two-session input check switched sessions while keys, pastes and renames
were in flight and counted every byte each pane received. At r47 on
snapshot.3317 it passed 9 `rex-gui` cases and 14 `rex-tui` cases, covering
delayed and stalled switches, a cut control connection with resume, and
session and tab renames across a reconnect. The split case passed in both
clients at each of r41 through r46 and r20 on snapshot.3317, at r47 on
snapshot.3416, at r31 on stable 1.0.1, at r41 on snapshot.3133 and at r20
on snapshot.2683.
The resume cases also passed on snapshot.3317 at r41 and on snapshot.3416
at r47. `rex-gui` passed the lab smoke test (32 of 32 steps) on
snapshot.3317 without a cap on X11 and headless GNOME Wayland, capped at
r42 on X11, and on snapshot.3416 on X11. These checks did not cover TLS,
SSH, port forwards or Program Resume at r42 through r47, and **Show Pane
in Its Own Window** was not run in a lab at those pins.

On 1.0.2-snapshot.3468, which advertises r0–r55, the control and terminal
probe, the file transfer probe and the pairing probe passed at r52 and
capped at each of r47 through r51. The control and terminal probe
and the file transfer probe also passed capped at r20. All three passed on
1.0.2-snapshot.3416 at its default r50, on 1.0.2-snapshot.3317 at r47, on
1.0.2-snapshot.3133 at r41, on stable 1.0.1 at r31 and capped at r30, and
on snapshot.2683 capped at r20. The two-session input check passed 9
`rex-gui` cases and 14 `rex-tui` cases at r52 on snapshot.3468. The split
case passed in both clients at each of r47 through r51 and r20 on
snapshot.3468, at r50 on
snapshot.3416, at r47 on snapshot.3317, at r41 on snapshot.3133, at r31 on
stable 1.0.1 and at r20 on snapshot.2683. The resume cases also passed on
snapshot.3468 at r47 and on snapshot.3416 at r50. `rex-gui` passed the lab
smoke test (32 of 32 steps) on snapshot.3468 at r52 on X11 and headless
GNOME Wayland, capped at r48 on X11, and on X11 at the default
revision of snapshot.3416, snapshot.3317, snapshot.3133 and stable 1.0.1.
These checks did not cover TLS, SSH, port forwards or Program Resume at r48
through r52, and **Show Pane in Its Own Window** was not run in a lab at
those pins.

At r53 through r55 on 1.0.2-snapshot.3468, the control and terminal probe,
the file transfer probe and the pairing probe passed at the default r55 and
capped at r53 and r54. All three passed again on stable 1.0.1 at r31.
Unit tests check that a cap above r55 falls back to r55. `rex-gui` passed
the lab smoke test (32 of 32 steps) without a cap on X11 and headless GNOME
Wayland, capped at r53 on X11, and on X11 against stable 1.0.1. **Copy
Version Info** showed "API r20–r55" and "Negotiated API r55 (server
supports r0–r55)". In a PTY, `rex-tui` attached, ran a command, and its
**Local commands** overlay showed "API r55", or "API r53" when capped. The
two-session input check, TLS, SSH, port forwards, Program Resume and
**Show Pane in Its Own Window** were not run at r53 through r55.

At r55 through r57 on 1.1.0-preview.1, the control and terminal probe, the
file transfer probe and the pairing probe passed at the default r57 and
capped at r55 and r56. They passed on 1.1.0-snapshot.3518 at r57, and on
stable 1.0.1 at r31 and capped at r30. Unit tests check that a cap above
r57 falls back to r57. `rex-gui` passed the lab smoke test (32 of 32 steps)
on 1.1.0-preview.1 without a cap on X11 and headless GNOME Wayland and
capped at r56 on X11, on 1.1.0-snapshot.3518 on X11, and on X11 against
stable 1.0.1. **Copy Version Info** showed "API r20–r57" and "Negotiated
API r57 (server supports r0–r57)". In a PTY, `rex-tui`'s **Local
commands** overlay showed "API r57", or "API r56" when capped. The
two-session input check, TLS, SSH, port forwards, Program Resume and
**Show Pane in Its Own Window** were not run at r56 or r57.

1.1.0-snapshot.3555 was built 2026-12-21 from commit
`93207f86c449aad5287accf808781c9aa19e989a`. Its Linux x86-64 GNU
`rex-linux-amd64.tar.gz` SHA-256 is
`85d8571d1ccb916c122194bbfcb493d311d84aa97b7a9e69165ad6e3a076ccac`;
the extracted `rex` SHA-256 is
`8b23c932b5e19cbf2909addc65e04686f62f4f4c82c3649f9b724ca409ae5f4c`.
Both clients selected r57 without a cap. At r57, `rex-gui` passed the
smoke test on X11 and headless GNOME Wayland (32 of 32 each). Both clients
passed the X11/PTY prompt check, the control, terminal and reconnect probe,
the filesystem round trip, replay restore with `undoable_for_secs`,
addressed input (5 of 5), shared ownership (19 of 19), and the two-server
pane host probe (19 assertions). The original pairing probe did not
accept this build; a raw r57 peer saw the same pairing status, bootstrap
and four non-opening replies with pairing off. Lower-pin matrices, ZIP,
musl and arm64 artifacts, TLS, SSH, port forwards and live pairing were
not run on this build.

The Linux x86-64 GNU fixtures for r65 through r75 are recorded below. The
archive hashes identify the channel downloads; `lab.md` lists the executable
hashes used to check the extracted fixtures.

| Build | Server commit | Built | `rex-linux-amd64.tar.gz` SHA-256 |
| --- | --- | --- | --- |
| `1.1.0-preview.3` | `1e625b63678f34ed0d18abe8de2cce6bd3308c30` | 2026-12-22 | `7d550c4a61b7c1ab010a5c560fe495afd0b42bb130e402467c04fdb0ebf8ebf3` |
| `1.1.0-snapshot.3750` | `031732d5e8ed2dd3f6a521e370b86357284db4db` | 2026-12-23 | `6a9418a258b4c2999950ec651558da58039429cae5a36144fe79f40ef59c0a72` |
| `1.1.0-snapshot.3779` | `7d21151e83b8e4add3ca8c690a676058c9d47a90` | 2026-12-23 | `9ea61336bf9f62908e3510a239ef11c6685d8ca021c2bb9d2ed4182e6879fec0` |
| `1.1.0-preview.4` | `7d21151e83b8e4add3ca8c690a676058c9d47a90` | 2026-12-23 | `72d7f048dcc5c49496a45f9fd1399664519442bbaf989ec31283f5bc3dd54eb6` |
| `1.1.0-snapshot.3811` | `60f353c2526c87ed86e21afc2c3d1d08bed6bd56` | 2026-12-25 | `05eabf3f26ef37553e995613f6d35d98cbf5f90314f8a6d71db44532cc737ad9` |
| `1.1.0-snapshot.3842` | `9a58183e322497737a112027dc95b70ca66e35bf` | 2026-12-25 | `3244b0e17e58bf4c47531c0951b95b0029a6688b9660a1aa527dd1cf25658942` |
| `1.1.0-snapshot.3905` | `12055c53dc98bef3e9642d2107d8fabe000f4e85` | 2026-12-26 | `1d8dc053a712449b4d8d81e6cf4c6edc27c0edc3509178684e7d61e93b68c216` |

The control and terminal lifecycle, filesystem round trip and closed
pairing probes passed at r57–r67 on snapshot.3750, r65 on preview.3, r57
on snapshot.3555, and r30 and r31 on stable 1.0.1 (45 runs).
`rex-gui` passed 32 of 32 smoke steps at r67 on X11 and headless GNOME
Wayland. Both clients passed the shell prompt check on each backend.
The same X11 checks passed capped at r57 and r65 on snapshot.3750,
at r65 on preview.3 and at r31 on stable 1.0.1. At r67 the shared
ownership, tab transfer placement, pane host and loopback network plugin
probes passed. The device policy probe passed 98 of 102 checks; the four
creator comparisons across r57 and the newer pins saw the expected
`open` claims. Live pairing and guest connections were not tested.

On snapshot.3779, `rex-gui` passed all 32 smoke steps at r69 on X11 and
headless GNOME Wayland, and at r67 on X11. Preview.4 at r69 and stable
1.0.1 at r31 also passed all 32 steps on X11. The control and terminal
lifecycle, filesystem round trip and closed-pairing probes passed at all
seven replay pins (21 runs). The shared ownership, tab transfer
placement and two-server pane host probes passed at r68
and r69 on snapshot.3779. The device policy probe matched 100 of 102
checks and the loopback network plugin probe matched 25 of 26. The
three differences were creator catalog comparisons. They matched after
removing r69's `api.keys` and method `action` fields.

On snapshot.3905, both clients negotiated r75 by default and r74 with
`REX_OX_API_REVISION=74`. Stable 1.0.1 still selected r31. At all three
pins, `rex-gui` passed 32 X11 smoke steps, `rex-tui` took input and showed
output in a PTY, and the lifecycle, reconnect, filesystem round trip and
closed pairing probes passed.

At both snapshot.3905 pins, clearing the label of a named or unnamed
session restored the generated name in the list, view and event. Undo
restored the original IDs after closing a pane, tab or session with a
60 or 600 second hold. These checks did not wait for expiry. Addressed
keys, terminal drops, pane hosts, focus reports, shared ownership, tab
transfer placement and OSC 52 passed at both pins. These runs did not
exercise Wayland, network plugins or device policy.

On snapshot.3842, `rex-gui` passed all 32 smoke steps at r74 on X11 and
headless GNOME Wayland and at r73 on X11. On stable 1.0.1 it passed all
32 on X11 at r31. At all three pins `rex-tui` took input and displayed
output in a PTY. The lifecycle, terminal reconnect, filesystem round trip
and closed pairing probes passed at all three pins too.

At both snapshot.3842 pins, close and undo (12 checks), addressed keys
(5), terminal drops (12), pane hosts (19), focus reports (44), shared
ownership (19), tab transfer placement (39) and OSC 52 passed. The network
plugin and device policy probes passed 26 and 68 checks across the two
pins. On X11 at r74, the file browser's **Rename** opened in the main
window, a tab window and a pane's own window. The lab delayed the request
and reply to move the pane to another window before the question arrived.
Typing and Enter renamed the file. When a peer switched to a shell tab
before the question arrived, the question waited in **Question from**.
At r73 the main window showed the host without the pane.

On X11 at r74, a peer reordered the tabs and moved the asking pane to a
split while **Rename** waited and while it was open. The chip and card
followed the new positions. Two **Files** panes asked about `alpha.txt`.
The right pane asked first. The first answer renamed only its file, and
the second renamed only the left pane's file. During a delayed Lua
question from a visible split or float, typing stayed in the focused
shell. With a question open in a tab window and another waiting in the
main window, Ctrl+Shift+P requested the tab window by ID. Xvfb had no
window manager, so the lab checked the X11 activation request directly.

On X11 at r74, Enter saved a tab title edited in place after a separate
tab or pane window redrew. Two tabs with long titles and two with identical
text across tab and pane titles showed distinct numbers. Each answer
renamed only the intended file. After a reorder, the card showed **Tab 1**
for the first tab even when the second tab had the title “Tab 1”. The chip
and open card kept distinct tab numbers at window widths of 720, 460, 220
and 162 pixels.

With `rex-gui` and `rex-tui` on the same session at r74, `rex-tui` answered
while the desktop field held a draft. The first `q` 80 ms later and two
more in quick succession did not close the file browser. The desktop
showed a notice. After a pause, `j` selected the next file. Closing the
asking pane and letting a question expire also protected the next keys.
At 40×11, a multiple-select question in `rex-tui` showed **Submit 2** and
returned both checked choices, including one outside the visible rows.

On X11 with snapshot.3842 at r74 and capped r73, a follow-up question
accepted text 300 ms after the first question timed out. The lab opened
it from the chip and with Ctrl+Shift+P. An automatic follow-up also
accepted the text. The shell received the first key after a click in
either pane or a tab switch by mouse or keyboard.
Releasing Shift 340 ms after the timeout did not block a key at 600 ms.
A held key that started during the pause did not repeat into the shell.

In a PTY on snapshot.3842, a test relay added pane IDs and an unknown icon
to script questions. At r74 the label followed a tab move. Two sources
with matching titles kept distinct tab numbers at 80×24 and 28×12.
At 28×11 and 28×12, Enter did not submit the highlighted row when it was
out of view. Esc cancelled. At 24×8 `rex-tui` ignored typing and paste
until the terminal grew. These were synthetic pane events, not questions
initiated by a pane in `rex-tui`.
The checks did not cover live pairing, guest access, TLS, SSH or packages.

On snapshot.3811, `rex-gui` passed all 32 smoke steps at r73 on X11 and
headless GNOME Wayland, and capped at r69, r70, r71 and r72 on X11.
Preview.4 at r69 and stable 1.0.1 at r31 also passed all 32 steps on X11.
`rex-tui` attached, took input and showed output in a PTY at r69, r72 and
r73 on snapshot.3811 and at r69 on preview.4.

The control and terminal lifecycle, filesystem round trip and closed
pairing probes passed at r69 through r73 on snapshot.3811 and r69 on
preview.4 (18 runs). Without a cap, they selected r31 on stable 1.0.1, r69
on preview.4 and r73 on snapshot.3811, and passed. The shared ownership (19
of 19), addressed input (5 of 5), tab transfer placement (39 of 39),
terminal focus report (44 of 44), OSC 52 and two-server pane host (19
assertions) probes passed at the same pins. So did the float tab probe, in
30 combinations per pin of tab layout, refused writes, held replies and cut
connections. Both stalled connection checks recovered, and a stream that
was quiet for three minutes stayed on one connection.

No server whose own maximum is r70, r71 or r72 was available, so those
revisions were checked only as pins. Live pairing, guest connections,
Tailscale sign-in, TLS, SSH, port forwards, `presenter_window.py` and the
ZIP, musl and arm64 artifacts were not tested on snapshot.3811.

Both clients attached, resumed, sent fresh input and stopped a TCP forward at
r28, r29, r30, and on the r27 and r20 snapshot controls. The forward carried
bytes before and after half-close and left no detached block. The r30 GUI
checks covered both X11 and headless GNOME Wayland.

The probe checks bootstrap, listing and attaching, status and keymap
requests, session label events, terminal input and rendered output through
`libghostty`, and control resume after dropping only the transport. An
independent observer also negotiates and reads status. After reconnect the
app connection verifies its original identity, a new event, restored
terminal content, and new output without a fresh session attach.

Loopback fixtures cover supported and unsupported selections, optional and
malformed WELCOME fields, unknown messages, resume token rotation, and the
distinction between compatibility refusal and an event-backlog close.

### Opt-in lifecycle probe

Run it against a lab from the kit (`docs/lab.md`), never the installed desktop
server: it renames a session and types commands into its terminal. Start the
server binary to probe and a fixture shell, then choose the expected revision.

| Server | Default selection | Additional pins to check |
| --- | ---: | --- |
| 1.1.0-snapshot.3905 | 75 | 74 |
| 1.1.0-snapshot.3842 | 74 | 73 |
| 1.1.0-snapshot.3811 | 73 | 69–72 |
| 1.1.0-snapshot.3779 | 69 | 67–68 |
| 1.1.0-preview.4 | 69 | — |
| 1.1.0-snapshot.3750 | 67 | 57–66 |
| 1.1.0-preview.3 | 65 | — |
| 1.1.0-preview.1 | 57 | 55, 56 |
| 1.1.0-snapshot.3518 | 57 | — |
| 1.1.0-snapshot.3555 | 57 | — |
| snapshot.3468 | 55 | 47, 48, 49, 50, 51, 52, 53, 54 |
| snapshot.3416 | 50 | — |
| snapshot.3317 | 47 | 41, 42, 43, 44, 45, 46 |
| preview.3 | 41 | 40 |
| snapshot.3133 | 41 | 40 |
| snapshot.3126 | 40 | 39 |
| snapshot.3099 | 39 | 32, 33, 36 |
| preview.2 | 37 | — |
| Stable 1.0.1 | 31 | 28, 29, 30 |
| snapshot.2742 | 27 | 26 |
| snapshot.2683 | 25 | 20 |
| preview.25 | 24 | — |

For each additional pin, set both `REX_OX_API_REVISION` and
`REX_API_TEST_REVISION` to that revision for the probe command. Don't export
the cap: the CI commands must run without it. Keep the stable r27 result as
a baseline. Use a command-local cap of 30 to reproduce the stable r30 run.

```sh
lab() { tools/lab/lab.py api "$@"; }
lab server start --rex "$REX_FIXTURES/1.0.1/rex"
lab session api-compat-fixture -- /bin/sh -i
d=$(lab path)
REX_API_TEST_SOCKET="$d/rex-run/server.sock" REX_API_TEST_RELAY="$d/probe-relay.sock" \
    REX_API_TEST_REVISION=31 cargo test --locked -p rex-core \
    --test api_compatibility live_control_terminal_and_reconnect -- --exact --ignored --nocapture
```

The probe binds a relay of its own at `REX_API_TEST_RELAY`, separate from the
kit's `relay.sock`.

The same file holds more opt-in probes, run the same way by name:

- `a_stalled_data_connection_recovers` stalls only data connections;
  `every_connection_stalled_recovers` stalls both control and data. They
  leave sockets open, as a laptop's sleep or a network change does,
  and wait for output printed afterwards to reach the pane. A data connection counts as
  dropped after 50 s of silence, so each takes about a minute.
  `REX_API_TEST_STALL_LIMIT_SECS` (default 150) bounds each wait for a
  control event or the post-stall output.
- `a_quiet_stream_stays_on_one_connection` leaves the pane silent for
  `REX_API_TEST_QUIET_SECS` (default 180) and checks that the relay opened
  only one data connection. It does not count individual ping replies.
- `live_fs_transfer_round_trip` uploads two roots (a directory with an empty
  subdirectory, and a binary file) through `rex_core::fs_transfer`, downloads them
  again, and checks numbered names on a repeated download, a directory download
  that counts but omits a link, a cancelled upload leaving the destination alone,
  and that no fs block is left. It needs
  `REX_API_TEST_FS_DIR`, an empty directory under which it creates separate
  local and server-side subdirectories, since the lab server runs here. It
  takes no relay. Below r23 it checks only that the transfer is refused.
- `local_pairing_wire_contract` checks status, bootstrap and the four
  non-opening calls in the pairing table. It needs a fresh lab Unix socket
  and no relay. Expect `off` and inactive-device `not_found` on stable r31,
  capped r30, snapshot.3099 at r33 and r39, preview.2 at r37,
  snapshot.3126 at r30, r33, r36, r39 and r40, snapshot.3133 at r40 and
  r41, preview.3 at r41, snapshot.3317 at r41 through r47,
  snapshot.3416 at r47 and r50, snapshot.3468 at r47 through r55,
  1.1.0-preview.1 at r55 through r57 and 1.1.0-snapshot.3518 at r57. The
  probe also accepts snapshot.3555 at r57, 1.1.0-preview.3 at r65 and
  1.1.0-snapshot.3750 at r57 through r67, 1.1.0-snapshot.3779 at r67
  through r69, 1.1.0-preview.4 at r69 and 1.1.0-snapshot.3811 at r69
  through r73, 1.1.0-snapshot.3842 at r73 and r74, and 1.1.0-snapshot.3905
  at r74 and r75. For the stable
  refusal controls, cap at r29 or r27. For servers without these methods,
  use snapshot.2742 at r27 or snapshot.2683
  capped at r20. Never run it on a server with a pairing window or paired
  devices.

The relay path must be unused before each run. Finish with `lab down`, then
remove the lab's directory. The probe never uses the default socket.

## Scripts and commands inside Rex

Neither client reads `REX_SESSION`. Stable Rex sets `REX_BLOCK` in new
terminals instead. The `session.transfer_window` note in the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)
about retaining `REX_SESSION` applies historically to shells that receive
it. Ordinary `rex` CLI commands run inside a pane infer context from
`REX_BLOCK`, whereas `rex api call` does not default to the current
session; pass `rex api call -s "$REX_BLOCK" METHOD` when a method needs the
containing session (see
[Calling a Method](https://www.superlogical.com/rex/docs/automate/server-api#calling-a-method)
in the Server API guide and `target.resolve` in the
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)
for resolving a block ID to its containing session). The lab strips both
variables from its inherited environment so an outside session can't supply
context to a fixture.

Put Lua modules next to the script that uses `require`. Rex does not search
`LUA_PATH` by default. In `init.lua`, return to end a successful configuration
or raise an error for an invalid one; `os.exit` raises rather than stopping
Rex. Neither client loads server Lua itself.

Neither client runs `rex wait`. A script that uses it can request `--json` to
separate a terminal child's exit payload from a command error. On stable
1.0.1 the lab observed status 3 for a missing target, status 1 for a timed-out
wait, and the child's status and JSON payload for exits 2 and 130.

## Mac action arguments and client row

Checked against the Mac app (0.1.0-preview.35). All 85 `client.setting.*`
actions take their value in `value`,
as `rex-gui`'s do, and `session.select` takes a required `session_id` and an
optional `window_id`, as `rex-gui`'s does. Nine number settings also take
`increase`, `decrease` and `reset`, and the four status activity actions take
per-part arguments. `rex-gui` accepts both forms.

The choice schemas list captured Mac values first, in capture order, then
Linux-only values and any old Linux spellings. The aliases below change the
action interface, not `settings.json` or Settings > Shortcuts IDs. The
`client.keymap` request and Lua export use the Mac spellings for fixed values.

| Suffix of `client.setting.` action | Mac value → local key | Linux-only values |
| --- | --- | --- |
| `interface.toolbar.auto_hide_toolbar` | `always_show` → `always`, `on_hover` → `hover` | |
| `interface.panes.headers` | `always_show` → `always`, `on_hover` → `hover` | |
| `interface.tabs.shell_icon_theme` | `theme_accent` → `accent` | |
| `interface.active_panes.fade` | `both` → `surface_content` | |
| `terminal.advanced_fonts.bold_italic` | `bold_only` → `bold`, `italic_only` → `italic` | |
| `terminal.links.custom_schemes` | `ask` → `ask_first`, `always` → `always_open`, `never` → `never_open` | |
| `interface.active_panes.active_border_color` | `blue` → `light_blue`, `yellow` → `amber`, `magenta` → `purple`, `text` → `terminal_text` | `white` |
| `interface.active_panes.active_border_animation` | `move` → `fade` (Linux does not move the highlight) | |
| `interface.toolbar.layout` | Same spelling; the Mac order is `above`, `left`, `right` | `below` |

For fixed choices that cycle, omitting `value` advances in schema order,
without stopping on aliases for a value already visited. A current value
outside the list starts at the first choice. The Linux-only fixed choices
for Icon Style, Show Progress in Panes, Move Minimized Floating Windows and
Link Handling also cycle. SSH Agent keeps opening its chooser from a
binding: Secretive is Mac-only, named agents must be checked first, and
Custom opens an editor.

`rex do` refuses omitted arguments when a setting would open a picker or
input step, including SSH Agent. Stepped numbers still accept any one of
`value`, `increase`, `decrease` or `reset`. The Rex CLI validates their
`minProperties` before sending an empty request, so it reports that schema
error rather than `rex-gui`'s diagnostic naming the accepted arguments.
Startup Command and Links That Open Apps cannot be changed by `rex do`.
An explicit or implicit Always Open from a binding requires a choice in
the window before anything is saved.

`client.theme.change` takes an optional `name` from the theme picker's catalog.
`client.theme.import` takes an absolute local `path`, but on Linux it only
prefills the import dialog. The app reads the file after the user confirms
in the window, even when the request came from a key binding. An import
request does not replace an open **Settings** dialog or interrupt shortcut
recording. Unlike on the Mac, `path` and `client.appearance.switch_mode`'s
`mode` are optional on Linux: omitting
them opens the unfilled import dialog or toggles the current appearance.

Terminal Font Style is free text (an installed face) on the Mac; Linux
accepts an installed face or a built-in style.

Character Spacing accepts whole-number text such as `2 px` (−5 to 20 px)
or `5%` (−50 to 100%). Bare text follows the unit selected in Advanced
Font Settings. A JSON integer still means percent, and the Linux-only
`terminal.advanced_fonts.character_spacing_px` setting action still takes
an integer in pixels. Omitting `value` in a local binding opens the picker.

On preview.25 and snapshot.2683, `rex do` validates the advertised value
types and numeric bounds before dispatch. Use `rex do
client.setting.terminal.advanced_fonts.character_spacing 'value=2 px'`
for explicit units. `value=2` is read as a number; to send bare text, use
`--args '{"value":"2"}'`. `rex-gui` checks the text's syntax and range at
application time, using the current unit if the text has no suffix.

The Mac app's row in `rex client list` reports its name and version
(`0.1.0-preview.35`) with no build commit. `rex-gui` reports `rex-gui` and its
package version, also without the commit that `--version` prints. The rows
differ only in identity, which is deliberate.
