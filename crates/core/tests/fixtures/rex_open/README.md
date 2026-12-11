# `rex open` wire samples

`requests.json` starts with three `client.perform` events observed with the
snapshot.2683 CLI running in a lab pane whose owner was an attached app.
The same shapes arrived with the app pinned to r24 and r25 against that
snapshot, and at r24 against preview.25. The preview.25 CLI itself has no
`open` command. rex-ox only advertises and accepts this action at r25 or newer.
The live probe also attached the terminal data stream: it contained command
echo and normal terminal output, not an open escape sequence.
The fourth sample in `requests.json` is a sign-in link from the
1.0.2-snapshot.3126 CLI, with the `forward` argument it adds for the
redirect's loopback port. In the fifth, a program in the same terminal
already listened on that port, so `forward` also names the address it
listened on and its process ID.
`no_context.json` records an explicit client target on a server with several
sessions: the CLI left out both the session and block IDs.

The file request contains a server-side file URL, not a ticket. In
`download.json`, the client obtains a ticket using the terminal block (not
an r23 file transfer block). The bytes stream sent the file, an empty binary
message, and a normal close, in that order. The localhost URL arrived
unchanged, including when the app was attached over TCP. A remote app must
forward it before opening it.

IDs, ticket, timestamps, process details and paths are synthetic.
