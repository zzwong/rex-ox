# Filesystem block transfer, r23

`roundtrip.json` pairs each control request's method and payload with its
response payload (`result` here). IDs, refs, tickets and the working path
are placeholders; no reconnect tokens are recorded. Stream lengths exclude
the binary HELLO and WELCOME. The arrays record one run, not required tar
record or message boundaries.

`roundtrip.tar.gz` is that download, compressed **only for storage**. The
upload sent the uncompressed bytes back. `gzip -dc roundtrip.tar.gz |
sha256sum` gives the digest in the JSON; `tar -tvzf roundtrip.tar.gz` lists
its four members. The sources were deliberately synthetic: `note\n`, all
256 byte values repeated 300 times, and an empty directory. All member
times were fixed before the capture; owner names are empty and numeric
owners are zero. The PAX timestamps are metadata, not file entries.

The lab compared both destination files byte for byte with the sources
and checked that the empty directory existed. See the [compatibility
notes](../../../../../docs/rex-api-compatibility.md#filesystem-block-transfers-r23)
for the revision gate, expiry, failure cases and how to tell success from
a half-close.
