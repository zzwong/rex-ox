# Terminal rendering: redraw and bulk output

Redrawing a grid exercises GPUI's glyph paint path. Streaming output that
scrolls off the grid also exercises `libghostty-vt`'s scrollback storage.
Measure the two workloads separately: redraw timing does not tell you how
quickly bulk output reaches the terminal.

## Glyph tile reuse

Each GPUI window caches raster bounds and atlas tiles across paints. A
hit requires equality of the full `RenderGlyphParams`, including the font,
glyph, scale and subpixel variant. The window still positions, clips and
colors each sprite in draw order. At 16,384 entries, the next miss clears
the cache before insertion.

A scale change clears the window cache. Removing a glyph or resetting the
atlas marks its tiles invalid. The window consumes that flag before drawing
again. Reading atlas statistics leaves the flag intact.

## Terminal glyph options

**Force bold and italic styles** and **Font smoothing** affect terminal
spans and the Settings sample. IME preedit text follows smoothing only.
`WindowTextSystem::shape_line_with_options` keeps the requested weight
and style in the layout key even when the primary face lacks them.
Listed and automatic fallbacks can satisfy the request independently.

After shaping, the Linux renderer compares the selected weight with the
base weight in the same family and style. It keeps native increases,
including a variable weight capped below the requested weight. When needed,
it widens strokes horizontally and shears upright masks about the baseline.
With smoothing off, it requests alpha coverage and thresholds it at 128.
These operations change raster bounds and pixels, not advances or grid
positions. Color emoji and the private icon face bypass them.

Each distinct mask gets a drawable `FontId` before GPUI looks up raster
bounds or atlas tiles. Unchanged ink reuses the original ID. Switching
options needs no cache flush and leaves ordinary UI text unchanged.

## Reproducing the comparison

Build the baseline and candidate in release mode with `--features terminal-bench`
and keep the binaries at separate paths. Choose a known baseline with the
same benchmark instrumentation. Follow the
[lab benchmark setup](lab.md#terminal-benchmark) and run:

```sh
tools/lab/terminal_bench.py --rex /path/to/lab/rex --bin /path/to/baseline \
    --compare /path/to/candidate --backend gnome --gpu --only redraw,seq --repeat 6
```

Run at the default 1400×900 and again with `--size large` (2560×1440).
Compare builds in the same session of the benchmark driver: it alternates
order between pairs and keeps the server and display fixed, with a fresh
Rex session per trial. Record `uptime` with each trial and repeat under
comparable load. Compare CPU-side `paint_term` time summed across panes
per stage paint. `fps` counts stage paints, not GPU presentations. Compare
`seq` separately by time to the completion paint.

For [atlas diagnostics](lab.md#atlas-diagnostics), rebuild both clients with
`--features terminal-bench-atlas` and run `--only redraw` with `--out` set to
a new results directory. Compare persistent terminal glyph hits and misses
with actual queue uploads during the workload, excluding startup. These
counters do not include hits in the window cache. Time in an
atlas lookup alone does not tell you whether a tile was already resident.
Keep counters and profilers out of the timing runs.

## Live output and the Rex record scanner

Once the terminal snapshot is restored, `Pane::feed` can pass a nonempty
chunk directly to `libghostty-vt` if it contains no ESC byte (`0x1b`) and the
scanner holds no partial Rex record. That avoids a copy through the scanner,
not terminal parsing. Chunks that can start or complete a record still go
through the scanner. Snapshot accumulation is unchanged.

## Terminal text and accessibility

Screen readers can use pane headers, but Rex does not publish terminal
rows, selection or text-change events. The [private lab probe](lab.md#terminal-privacy-qualification)
checks the terminal mirror against a child that can read back its own PTY
flags. This qualifies a privacy signal, not a new Rex API revision.

| Rex server | Negotiated API | X11 | Wayland |
| --- | --- | --- | --- |
| preview.25 | r24 | Unsupported | Unsupported |
| snapshot.2683 | r20 | Unsupported | Unsupported |
| snapshot.2683 | r25 | Unsupported | Unsupported |
| snapshot.2742 | r27 | Unsupported | Unsupported |
| 1.0.1 | r31 | Unsupported | Unsupported |
| snapshot.3133 | r41 | Unsupported | Unsupported |

On both displays the PTY turned off echo in canonical mode without
writing output, and the render snapshot did not report password input.
The bit also stayed clear after synthetic hidden input, after another
output update, and on reconnect and fresh attach while echo remained off.
The observer reads the cursor state even when no cursor is drawn. Raw
mode and entering and leaving the alternate screen did not provide a
positive privacy signal either.

A local Ghostty PTY can detect canonical mode with echo off, and
`libghostty-vt` can render and serialize that state. The Rex mirror doesn't
own the PTY. `Pane::feed_live` passes VT output to Ghostty; `apply_rex`
handles resize, exit and theme, not live termios. A restored snapshot is
not a guarantee about what happens after restoration. A clear password
bit, a prompt mark, matching prompt text, masked glyphs, cursor shape or
silence cannot authorize a read. Programs can draw secrets with echo on.

### Eligibility policy

Make one decision per current pane and viewport before reading any rows:
allow only with an active assistive-technology client, a visible active
workspace window, terminal keyboard focus, a server-confirmed active
session, tab and focused terminal block with no pending local switch,
a ready current stream, a visible unoccluded grid, no competing input
owner (including a modal, SSH prompt, palette, popover, or **Find**), **and**
positive proof of a non-sensitive source and viewport. Missing, erroneous
or stale state denies the read. No tested server provides that proof, so
there is no grant, opt-in or cached accessibility text for remote panes.

When a qualified source exists, invalidate the decision before text
updates are coalesced. Drop pending work, text runs and selection, and
remove the old node on the next tree update. Fence work by workspace,
stream and viewport generation so a late event can't republish a switched
or closed pane. Renew access only to an independently proved clean or
replaced viewport. Echo returning, clearing the display and scrolling
back aren't provenance; a sensitive row must not become readable on
revisit. Never stash suppressed text, read the clipboard for this,
or include terminal content in diagnostics. Removing a node cannot erase
anything a previously authorized client already received. Until a producer
and stream contract can prove provenance, any text prototype belongs only
on explicitly controlled non-secret lab fixtures.

To qualify a future server, bind its safety signal to the exact stream
generation, screen and range of output that produced every visible row.
Test a mixed viewport with one synthetic private row. Delay, reorder
and drop the signal across a resize, a screen switch and a reconnect.
Inspect the tree and speech log before and after scrolling back. Require
the node to stay absent until the server proves the entire new viewport
safe. Check that queued updates from the old stream cannot restore it.

The `terminal-a11y-viewport-lab` feature exercises the AT-SPI Text
interface on one settled tiled pane. The lab identifies the pane at
launch. The feature compares the painted viewport with a small set of
compiled-in screens and builds text runs from those constant strings.
Ghostty's cell boundaries supply geometry for wide characters and
combining marks. A mismatch withdraws the node, as do focus loss,
competing controls, a clipped or unsettled grid, and a switch away from
the fixture pane. The prototype maps the visible caret or one selected
span to matched cells. Both halves of a wide cell map to one character.
A base and its combining mark stay together. AT-SPI offsets count Unicode
scalar values. The prototype omits selections across rows, selection
direction, trailing blank rows and scrollback. It queues no announcements
and keeps no accessibility text for a later frame.

In private X11 and GNOME Wayland labs with Rex Server 1.0.1 at r31,
Orca 50.3 requested the caret line after **Command Palette** closed and
the first line on the alternate screen. Initial focus could announce
only the tab. The speech log did not reliably identify the selection.
AT-SPI reported the selected range from offset 18 up to 24, including
the wide character and both parts of the combining sequence. The lab
muted audio, so these results do not establish pronunciation.

Released builds do not include the fixture. See
[Synthetic terminal viewport](lab.md#synthetic-terminal-viewport).

## Diagnosing scrollback page clears

To trace bulk output, retain symbols in the release GUI and run the benchmark
in a private X11 lab with `--only seq --perf --out /path/to/new-results`.
For call stacks, add `--call-graph dwarf,8192 --user-callchains` to the
`perf record` invocation in `tools/lab/terminal_profile.py`. Look for
`Terminal.linefeed` and `PageList.grow` in the callers of `fastMemset`:
clearing a recycled backing page is distinct from clearing a newly visible row.

Stack samples identify callers, not bytes. In a separate diagnostic run,
count the length of zero fills at the linked memset entry, grouped by return
address from workload release to completion paint. Match the recycle call
site against the linked library so unrelated clears are excluded. Compare a
full `seq 1 2000000` run with a short `--quick` control at each geometry.
This counts bytes passed to the routine, not inline stores or memory-bus
traffic. The recycled pages belong to `libghostty-vt`; their initialization
rules cannot be changed in the terminal mirror.
