# OSC 52 clipboard reads

Keep program-initiated clipboard reads disabled in `rex-gui` and `rex-tui`.
You can still paste into a pane yourself. Two clients attached to one pane
can receive the same query. An ordinary write to that pane can reach a new
program after the requester has gone. A one-time prompt cannot make that
write reach only the original requester.

## What the probe compares

Two independent control peers, A and B, attach to one synthetic session and
follow the same terminal pane on separate data sockets. A owns the source
pane throughout. Both peers check the server's pane focus and owner before
and after each sample.

1. The focused source emits a BEL-terminated read query. The raw PTY samples
   input for 200 ms, then both peers each send one distinct one-byte marker
   to the source. The original reader has 500 ms to count both markers.
2. B focuses a second pane. The source emits an ST-terminated read query
   while it is in the background. Both peers keep following the source.
3. B returns focus to the source. It emits a synthetic OSC 52 write. This
   checks that both control peers receive `clipboard_written` from the
   source pane. Neither peer opens or writes to a clipboard.
4. The probe drops B's data socket, with both control sockets still open.
   The focused source emits another BEL query. A sees it live. After the
   source's input sample ends, B resumes with its saved byte offset. The
   source then uses `exec` to replace its reader in the same PTY. Both peers
   each send one new marker to the unchanged pane address.

Each phase checks the bytes between live output boundaries and reads
control messages through a subsequent `session.view` reply on each peer.
The probe ignores ordinary `process_changed` events. It sends no clipboard
reply, including an empty one. A timed-out mutation ends the run without a
retry. The markers test ordinary addressed input. They do not imitate
clipboard replies or show that programs parse them.

## Repeat the checks

Use Linux x86-64, Python 3.11 or newer and a short private `TMPDIR` outside
`/tmp`. Point `REX_FIXTURES` at the version folders in [Obtain a server
fixture](lab.md#obtain-a-server-fixture-optional). The probe checks each
executable against the SHA-256 in the lab guide before starting a fresh lab.
It stops and removes each lab upon completion. Output is JSON lines with
counts, verdicts and pins. It keeps no raw terminal transcript.

```sh
python3 -IB tools/lab/osc52_probe.py "$REX_FIXTURES"
python3 -B -m unittest discover -s tools/lab -p 'test_osc52_probe.py'
```

For the TUI check, build `rex-tui` from the checkout with the
[build guide](building.md#building), then pass that binary:

```sh
python3 -IB tools/lab/osc52_probe.py "$REX_FIXTURES" --tui-bin target/debug/rex-tui
```

This mode runs only stable 1.0.1. It waits for `rex-tui` to paint a readiness
marker, then has the inner PTY emit a BEL query followed by another visible
marker. The inner PTY confirms it has started counting input. The probe
waits at least 500 ms after that confirmation and the post-query paint,
then asks the reader to drain pending input. The reader emits a final
marker after the drain. The relay must see all three markers on the same
TUI data connection, with no close or second connection. A new snapshot
cannot establish that the TUI received the query live.

The probe counts OSC 52 introductions in memory on the outer PTY from
launch through the final paint. No outer terminal emulator, display or
clipboard service participates. After sampling, **Local commands** confirms
the client's negotiated revision.

For an X11 spot check, use the [X11 lab setup][x11-lab] with stable 1.0.1
and the lab's recording relay. Wait for `rex-gui` to paint a colored
readiness marker from the raw PTY. Signal the program to emit a BEL query
and a marker with a different color. Confirm the second paint and keep
counting inner PTY input for 500 ms after observing it. Check the revision
in the relay's welcome record.

[x11-lab]: lab.md#from-a-clean-checkout-to-a-screenshot

## Results

The wire runs used one fresh headless lab per pin on Linux x86-64 with
Python 3.14.8, 3.14.10 for preview.4 through snapshot.3842 and 3.12 for
snapshot.3905. The clients in this table are the two raw control peers,
not the shipped frontends. Each count pair is A / B. The command above
runs each build at one pin. For r69 through r72 on snapshot.3811 and r73
on snapshot.3842, the probe used a lower pin in its `FIXTURES` table.
On snapshot.3905, `wire_trial` ran directly at both pins.

| Rex Server | Selected revision | Focused BEL | Background ST | BEL after data resume¹ | `clipboard_written` on write | Markers before `exec` | Markers after `exec` |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `0.1.0-snapshot.2683` | r20, capped | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `1.0.1` (stable) | r31, default | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `1.0.2-snapshot.3468` | r55, default | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `1.1.0-preview.1` | r57, default | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `1.1.0-preview.4` | r69, default | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `1.1.0-snapshot.3811` | r69–r72, capped; r73, default | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `1.1.0-snapshot.3842` | r73, capped; r74, default | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |
| `1.1.0-snapshot.3905` | r74, capped; r75, default | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 | 1 / 1 |

¹ A saw the query live. Only B resumed. B received the query once after
reconnect and kept its original stream nonce.

Across 30 query samples, neither peer saw a control request, a
clipboard event or an extra in-band record tied to the read. The source
counted zero input bytes in every 200 ms sample, before any markers. The
synthetic write appeared once in each stream and produced one
`clipboard_written` per peer at every pin in the table.

In the separate stable 1.0.1 run, `rex-tui` selected r31. One data connection
carried all three markers with no reconnect during the sample. The inner
PTY counted zero input bytes, including its final drain. The outer PTY
counted zero OSC 52 introductions.

Two separate `rex-gui` runs on Xvfb used stable 1.0.1 at r31. Each
painted the marker after one focused BEL query. The inner PTY counted
zero input bytes in both runs. The X11 checks did not verify stream
continuity or monitor clipboard access.

## User paste and program requests

The two clipboard directions have different entry points. A user starts
**Paste into Pane** in `rex-gui` or a paste marked by the outer terminal in
`rex-tui`. Both clients check the original target. By default, when
bracketed paste is off, they confirm pastes with line breaks or other risky
controls. **Cancel** drops that pending paste. This check protects against
executing commands. It does not authorize reading clipboard text on behalf
of a program.

In both clients, the shared terminal mirror feeds program bytes to the
emulator and separates Rex records by stream nonce. The nonce labels a
stream's records. It does not identify a requester. The clipboard event
handlers process eligible program copies. The `clipboard_read` block
method fetches bytes from a program's previous write stored in Rex. It does
not read the user's local clipboard. See [`pane.rs`](../crates/core/src/pane.rs),
[`clipboard.rs` in core](../crates/core/src/clipboard.rs), and the
[desktop](../crates/gui/src/workspace/clipboard.rs) and
[terminal](../crates/tui/src/app/clipboard.rs) copy handlers. Clipboard
access paths were reviewed in code, not instrumented at runtime.

The data subscription identifies a pane, not the program that made the
request. A prompt naming the host and pane could tell the user where a
request appears to come from. Those labels still do not authenticate the
program or establish where an addressed write will go. Focus and ownership do not
exclude a second writer, and a connected server may differ from the pane's
execution host. Dropping a local prompt on cancellation does not revoke
another client's work. Even an empty reply can go to the wrong reader.
Do not offer a prompt, forward the query or turn it into a paste with the
current stream.

## What would reopen the decision

Require a server and program contract before either client considers reads:

- A fresh, expiring request bound to a verified execution host, session,
  pane lifetime and still-waiting program. A stream offset, PID, pane title
  or owner alone is insufficient.
- One exclusive responder across clients before any clipboard access.
  Cancellation or expiry must revoke the request across all peers.
- Atomic, single-use delivery to that program or no delivery. No fallback
  to the shared PTY, no echo to other viewers and no script access to the
  answer. Never repeat an uncertain submission.

Keep denial as the default. Any future prompt needs a fresh local gesture
after it displays the verified host and pane labels. Refuse background,
replayed or ambiguous requests. Do not remember grants or let scripts or
remote actions answer. Revoke pending work on dismissal, focus or target
change, conflicting clients, disconnect, resume or program replacement.
Recheck at delivery. Keep the text and its encoded form out of logs,
notices, announcements and evidence.

## Limits

The wire probe covers only the pins in the table. Silence through a control
reply and short PTY samples do not prove what every build emits after
those bounds. The TUI run covers one foreground BEL query, not every
terminal, multiplexer, or transport. The GUI spot checks cover X11, not
Wayland. There is no read prompt to cancel or approve. The checks do not
cover control reconnect, access to a desktop clipboard, client log auditing
or accessibility announcements.
