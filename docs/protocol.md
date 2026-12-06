# How a client talks to Rex

A client and a Rex server talk over a versioned API on the server's control
and data connections. This page summarizes it. [README.md](../README.md)
covers what the clients do.

The default API offer is **r20–r30**; the clients use the highest shared
revision. Rex Server 1.0.1 advertises r0–r31, so both clients select r30.
See the [compatibility matrix](rex-api-compatibility.md) for tested
builds and the
[Rex API reference](https://www.superlogical.com/rex/docs/reference/api.md)
for the current protocol. A running server serves the reference for its own
build at `GET /llms.txt`:

```sh
curl -s --unix-socket /run/user/$UID/rex/server.sock http://rex/llms.txt
```

- **Control** is a WebSocket at `/api/control` with the subprotocol
  `rex.control.v1`. It carries JSON: one `hello` and `welcome`, then `request`
  messages answered by `response`, plus `event` messages that carry `seq`.
- **Data** is one WebSocket per block at `/api/data` with the subprotocol
  `rex.data.terminal.v1`. Get a ticket from `data.connect`, then send a 17-byte
  binary HELLO and read a 32-byte WELCOME. After that the stream is a Ghostty
  snapshot followed by raw program output. Rex's own messages (`resize`,
  `theme`, `child_exited`) are interleaved as `ESC _ rex1;<nonce>;<json> ESC \`.
- **Input** goes over the control connection (`client.key` or the terminal's
  `write` method), never over the data connection.

The snapshot byte format is versioned separately from `libghostty`'s ABI. If a
Rex upgrade makes the snapshot fail to decode, move `ghostty-vt` to a release
that matches the Ghostty commit the server links. Check `SnapshotRecords` in
`../crates/core/src/pane.rs` when changing format versions: it reads the v1
record headers to find FINISH before asking Ghostty to decode the snapshot.
