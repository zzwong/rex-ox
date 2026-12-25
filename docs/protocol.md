# How a client talks to Rex

A client and a Rex server talk over a versioned API on the server's control
and data connections. This page summarizes how rex-ox uses them.
[README.md](../README.md) covers what the clients do.

The default API offer is **r20–r73**; the clients use the highest shared
revision. Rex Server 1.0.1 advertises r0–r31, so both clients select r31.
Rex 1.1.0-snapshot.3842 offers r0–r74. Both clients use r73 with it.
They also use r73 on Rex 1.1.0-snapshot.3811, r69 on
1.1.0-snapshot.3779 and 1.1.0-preview.4, r67 on 1.1.0-snapshot.3750, r65 on
1.1.0-preview.3, and r57 on 1.1.0-preview.1, 1.1.0-snapshot.3518 and
1.1.0-snapshot.3555.
Rex 1.0.2-snapshot.3468 advertises r0–r55, so both clients select r55.
1.0.2-snapshot.3416 advertises r0–r50, so both clients select r50.
1.0.2-snapshot.3317 advertises r0–r47, so both clients select r47.
1.0.2-preview.3 and 1.0.2-snapshot.3133 advertise r0–r41, so both
clients select r41.
See [Rex server API compatibility](rex-api-compatibility.md) for negotiated
pins, client policy, qualification results, and observed server quirks.

For general method semantics and discovery, use Rex's own documentation:

- [Server API guide](https://www.superlogical.com/rex/docs/automate/server-api#discovering-methods)
  for discovering and calling methods (`rex api list`, `rex api describe`,
  and `rex api call`), including
  [block methods](https://www.superlogical.com/rex/docs/automate/server-api#block-methods).
- [Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)
  for control method semantics.
- A running server's `GET /llms.txt` for that build's wire reference:
  control envelopes, events, error status codes, sequence numbers and
  watermarks, reconnect and resume rules, binary data framing, and typed
  block methods. When qualifying, start a named [lab](lab.md) (such as
  `api`, or substitute another running lab name) and query its socket rather
  than an installed desktop server:

```sh
d=$(tools/lab/lab.py api path) && curl -s --unix-socket "$d/rex-run/server.sock" http://rex/llms.txt
```

How rex-ox uses the connections:

- **Control** is a WebSocket at `/api/control` with the subprotocol
  `rex.control.v1`. It carries JSON `hello` and `welcome`, `request` and
  `response` messages, and `event` messages with per-connection `seq`
  numbers.
- **Data** connections use `/api/data`. Opening a stream with a fresh ticket
  sends a 17-byte binary HELLO, and resuming a dropped terminal stream sends
  a 25-byte binary RESUME. The server answers both with a 32-byte binary
  WELCOME:
  - **Terminals** (`rex.data.terminal.v1`) open one terminal stream per
    shown terminal block. The client gets a ticket from `data.connect`
    (`data_ref_id: "terminal"`), then reads a Ghostty snapshot followed by
    raw program output. Rex interleaves its own messages (`resize`, `theme`,
    `child_exited`) as `ESC _ rex1;<nonce>;<json> ESC \`.
  - **Byte streams** (`rex.data.bytes.v1`) carry tunnels and file transfers.
    Tunnels multiplex by opening a new stream per accepted connection via
    `data.connect` (`data_ref_id: "conn:<uuid>"`). Terminal uploads,
    `rex open` downloads, and r23 filesystem transfers receive their tickets
    directly from `*_begin` (`upload_begin` or `download_begin`) without
    calling `data.connect`.
- **Terminal input** (keystrokes and terminal writes) goes over the control
  connection (`client.key` or the terminal's `write` method), never over a
  data connection. File uploads and tunnels do send client-to-server bytes
  over `rex.data.bytes.v1`.

The snapshot byte format is versioned separately from `libghostty`'s ABI. If
a Rex upgrade makes the snapshot fail to decode, move `ghostty-vt` to a
release that matches the Ghostty commit the server links. Check
`SnapshotRecords` in `crates/core/src/pane.rs` when changing format
versions: it reads the v1 record headers to find FINISH before asking
Ghostty to decode the snapshot.
