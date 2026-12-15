# Replay a client property test

The tests use deterministic seeds and print the suite, seed, executed prefix,
and expected and actual traffic or reader state on a mismatch. A failed seed
can be replayed without increasing the default workload. For example, from the
workspace root:

```sh
export ZIG=/path/to/zig  # Use the version pinned in mise.toml.
eval "$(scripts/build-cache.sh env --kache)"
REX_PROP_SEED=3 cargo test --locked -p rex-core --lib property_input_lanes
REX_PROP_SEED=3 cargo test --locked -p rex-core --lib property_scanner_partitions
REX_PROP_SEED=3 cargo test --locked -p rex-core --lib property_tar_staging
REX_PROP_SEED=3 cargo test --locked -p rex-core --lib property_snapshot_framing
REX_PROP_SEED=3 cargo test --locked -p rex-core --lib property_snapshot_mirror_matches_direct_vt
REX_PROP_SEED=3 cargo test --locked -p rex-tui property_host_input_partitions
REX_PROP_SEED=3 cargo test --locked -p rex-gui --bin rex-gui property_workspace_paste_routing
REX_PROP_SEED=3 cargo test --locked -p rex-gui --bin rex-gui property_tiled_drops
REX_PROP_SEED=3 cargo test --locked -p gpui_platform_linux --lib property_clipboard_wayland
REX_PROP_SEED=3 cargo test --locked -p gpui_platform_linux --lib linux::x11::pane_clipboard::properties::property_clipboard_x11 -- --exact
```

The default sweep uses seeds 0–63 for the scanner and scripted clipboard
readers, 0–31 for tar, snapshot framing and terminal mirror tests, and 0–15
for input and drops. For a longer sweep, loop over decimal
seeds and stop at the first failure, for example:

```sh
for seed in $(seq 64 255); do
  REX_PROP_SEED=$seed cargo test --locked -p rex-core --lib property_scanner_partitions || break
done
```

## What the tests exercise

The core input test uses a small write budget and two independently gated
panes through `TerminalInput`. It also parks an old reply callback until
there is a write and queued key on the replacement connection. Its peer
records requests that were submitted, including the unanswered write,
separately from the bytes and keys that never left their lane. The workspace
suite holds the focus view and memory clipboard result separately. Seed 0
includes the real control deadline for the second text chunk; the other
seeds use a refusal for that step. The existing targeted tests still cover
**Go to Directory…** reservations and mouse reports queued behind paste.

The scanner's fixed-size cases separately check `MAX_MESSAGE - 1`,
`MAX_MESSAGE`, and `MAX_MESSAGE + 1`, including cuts before and inside the
terminator and a bytewise feed with empty chunks. The generated cases check
the ordered transcript and held suffix with and without the plain-output
fast path.

The tar test streams small generated archives through the tar reader and real
local staging directory. It checks that valid archives publish the expected
bytes, that nested symlinks count but are never written, and that unsafe paths,
root symlinks, hard links, duplicates, oversized headers, count overflow and
truncation leave neither published files nor staging debris. Absolute paths
and link targets in the test refer only to its temporary directory.

The snapshot framing test partitions Ghostty snapshots, including malformed
envelopes, READY and FINISH headers, bad checksums and truncation. It checks
when a pane waits or rejects the stream, whether it attempts a decode, and
whether a truncated prefix can resume. The terminal mirror test compares a
pane restored from a partitioned snapshot with a direct `ghostty-vt` terminal.
Live VT starts in the chunk that ends the snapshot. Checkpoints compare the
visible grid, cell widths and styles, and cursor state across wide and combining
characters, SGR, alternate-screen switches and a streamed resize. These three
suites need no display or running Rex server.

The drop test uses `release_tiled_drag` and `PaneDrop::run` with a fake
control peer to check the mutation and the workspace's reaction to a view.
It compares painted divider positions with the model and keeps **Autobalance
splits** on after establishing each seed's baseline. The fake peer does not
prove how Rex applies the mutation. Existing cross-tab and cross-session
tests remain separate.

For a private lab replay, seed 7 starts with a horizontal 0.42 split between
`(pane-3, pane-1)` and `(pane-2, pane-0)`, each a vertical 0.23 split. With
**Autobalance splits** on, replay these drops in order:

| Source | Target | Zone |
| --- | --- | --- |
| pane-2 | pane-1 | Left |
| pane-1 | pane-0 | Right |
| pane-0 | pane-2 | Top |
| pane-3 | pane-2 | Bottom |
| pane-1 | pane-3 | Middle |

After each drop, use `lab rex window inspect -s SESSION --json` (with the
`lab` wrapper from [the lab guide](lab.md)) to check the tree. Every original
block ID should still appear once. Old splits keep their IDs, orientations,
and ratios unless the source move removes the split. The root remains at
0.42 throughout, and the left 0.23 split survives until the fourth drop.

The clipboard properties use no desktop or live clipboard. The fixed 16 MiB
reader tests generate source bytes as needed. The X11 suite checks the
64 KiB property request cap (in four-byte units) and the retained payload
bound of the result limit plus one property page. A reply page can remain
live during the copy into the result; seed 0 of
`property_clipboard_x11_retained_bound` covers that overlap with a two-byte
property. The suite also checks termination and owner changes. INCR hints
are lower bounds for refusal, not allocation sizes.
