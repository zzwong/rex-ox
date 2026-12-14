# Typing over a delayed connection

At 150 ms of simulated round-trip delay, a reply took 154 ms to paint
on idle GNOME Wayland and 165 ms during redraws, at the median. The
first frame after the key handler took about 3 ms from injection.
That frame could show local feedback, but the client could not tell
whether the program would display the key. Predicting the next
character exposed input the program chose to hide.

## Where the time goes

The lab injects a single `x` and waits for a unique marker from the
terminal program before injecting another. For an ordinary focused
pane, the GUI routes the key through `send_key_with_prefix_ordinary`.
`TerminalInput` orders the press with other input and sends `client.key`
on the control connection. The program reads the key from its PTY and
writes the marker. The GUI feeds the data stream into the terminal
mirror. The benchmark records the marker when the stage paints it.

Each row covers 40 keys across two launches. Times are median / p95 in
milliseconds. The p95 is the 38th value in ascending order. **Delay**
is the requested round trip. **Ping** uses a separate control socket.
**Handler** starts at injection. **To PTY** runs from the handler to
the program's read. **Return** runs from that read to the marker paint.
**Frame** and **Reply** both start at injection. **Frame** ends at the
first subsequent stage paint in the same window. **Reply** ends when
the marker appears.

| Display | Load | Delay | Ping | Handler | To PTY | Return | Frame | Reply |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| X11 | idle | 0 | 0.5/0.7 | 0.2/0.4 | 0.7/0.9 | 16.8/17.4 | 1.9/2.2 | 17.8/18.3 |
| X11 | idle | 30 | 30.7/31.1 | 0.2/0.3 | 15.8/16.1 | 16.9/17.7 | 1.6/2.6 | 33.1/34.4 |
| X11 | idle | 80 | 81.0/82.1 | 0.2/0.3 | 40.9/41.2 | 42.2/43.1 | 1.7/2.1 | 83.4/84.9 |
| X11 | idle | 150 | 151.3/152.3 | 0.2/0.3 | 76.2/77.0 | 76.9/77.9 | 1.3/1.7 | 153.5/154.8 |
| X11 | busy | 0 | 0.3/0.4 | 1.4/5.1 | 0.5/0.6 | 9.2/17.6 | 2.4/6.4 | 11.4/19.5 |
| X11 | busy | 30 | 31.5/33.3 | 1.9/6.0 | 16.0/17.0 | 26.6/32.3 | 2.9/7.3 | 43.2/49.9 |
| X11 | busy | 80 | 81.5/82.1 | 1.8/6.2 | 41.2/41.6 | 49.1/57.2 | 2.6/7.5 | 91.7/100.4 |
| X11 | busy | 150 | 151.5/152.8 | 2.0/6.7 | 76.2/77.4 | 80.2/84.8 | 3.2/7.7 | 161.2/167.6 |
| Wayland | idle | 0 | 0.4/0.6 | 1.3/1.7 | 0.6/0.8 | 3.8/5.5 | 2.9/3.3 | 5.7/7.5 |
| Wayland | idle | 30 | 30.7/31.1 | 1.2/1.7 | 15.8/15.9 | 16.9/17.4 | 2.7/3.4 | 33.9/34.9 |
| Wayland | idle | 80 | 81.0/82.0 | 1.1/2.6 | 41.0/41.2 | 42.4/43.3 | 2.8/3.6 | 84.7/85.8 |
| Wayland | idle | 150 | 151.2/152.3 | 1.3/1.8 | 76.1/77.4 | 76.9/77.9 | 2.4/3.0 | 154.4/155.8 |
| Wayland | busy | 0 | 0.4/0.8 | 2.5/3.8 | 0.5/0.6 | 9.4/17.7 | 3.3/4.9 | 12.0/20.2 |
| Wayland | busy | 30 | 31.5/33.0 | 1.3/3.2 | 16.1/16.6 | 26.2/32.9 | 2.6/4.6 | 43.6/51.7 |
| Wayland | busy | 80 | 81.6/82.2 | 1.5/3.3 | 41.0/41.6 | 51.5/58.0 | 2.8/4.3 | 93.9/102.1 |
| Wayland | busy | 150 | 151.8/153.0 | 2.4/3.5 | 76.1/76.7 | 87.9/92.3 | 3.3/4.6 | 165.2/172.4 |

All 640 keys had a frame before the reply. Across the 16 rows, the
median difference between the two launches' median reply times was
0.4 ms. The largest difference was 3.6 ms on busy X11 at 80 ms of
delay (90.6 and 94.2 ms).

At 80 ms the median handler-to-PTY interval stayed near 41 ms on both
displays with and without output. The median return interval on Wayland
rose from 42.4 to 51.5 ms during redraws. That interval includes the
program, server, data transport, parser and frame scheduling. It cannot
isolate a GUI cost. A ping on another connection cannot remove those
costs from a sample. To isolate the time the client can save, measure
from arrival of the reply in the GUI to its stage paint, with the same
motion settings in both cases.

## Reproduce the measurements

Build both clients in release mode with `--features rex-gui/terminal-bench`
as described in the [lab guide](lab.md). Run each display separately.

```sh
tools/lab/terminal_bench.py --rex /path/to/lab/rex --bin target/release/rex-gui \
    --only key-idle,key-busy --link-rtt 0,30,80,150 --panes 1 --repeat 2 \
    --backend x11 --out /path/to/new-x11-results
```

Repeat with `--backend gnome` and a fresh output directory. Pool the raw
`key_samples` by display, case and `target_rtt_ms`. Each key uses the
same monotonic clock across the GUI, driver and PTY worker. The sums of
the individual intervals match the full time per key. Percentiles need
not add up.

The runs used Rex Ox 1.4.0, a private Rex Server 1.0.1 at its default
r31, Xvfb and headless GNOME Wayland with lavapipe at 1400×900.
Idle runs used natural motion. Busy runs disabled motion and targeted
60 redraws per second. The comparison does not isolate the effect of
redraws. All busy runs finished at 170 columns by 40 rows.
At 150 ms the workers initially reported 80 columns by 24 rows. The
busy workers each recorded one resize. The timing ends before physical
display presentation. The relay delays both directions on a local
machine. These measurements exclude real network loss and jitter.

## Would an earlier frame help?

A separate experiment drew a fixed `x` or a dot on the stage. The lab
used one focused pane, one key at a time and a fresh workspace per
trial. Both cues occupied the same position outside the terminal
mirror. The GUI painted the cue while the previously visible marker
remained on screen and removed it on the first changed marker. Each
trace contained one handler and one matching PTY reply per press.
The experiment left `TerminalInput` unchanged. Neither cue requested
an extra frame.

The program ran in raw mode. It returned a new marker on every key and
repeated a sequence of five display choices. It printed `x` twice, hid
the third key, masked the fourth with `*` and printed uppercase `X` for
the fifth. It entered the alternate screen on the tenth response. The
synthetic marker let the lab time a correction even when the program hid
the key. An ordinary program may stay silent indefinitely.

Each row has one launch of 20 keys per cue. Times are median / p95 in
milliseconds. **Glyph** and **Dot** run from injection to the first
paint of the cue.
**Glyph reply** and **Dot reply** measure injection to the marker paint
in each run. The baseline and cue runs used different programs and
builds. Their reply times do not measure the cost of adding a cue.
**Wrong until reply** covers the interval from the first incorrect
glyph to the paint that removed it, for the 12 mismatches per row.

| Display | Load | Delay | Glyph | Glyph reply | Dot | Dot reply | Wrong until reply |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| X11 | idle | 0 | 1.4/2.7 | 17.7/18.3 | 1.5/2.2 | 17.4/18.2 | 16.1/16.7 |
| X11 | idle | 30 | 1.6/3.2 | 33.3/44.4 | 1.4/2.2 | 32.9/33.6 | 31.8/44.5 |
| X11 | idle | 80 | 1.3/2.4 | 83.3/85.6 | 1.4/2.2 | 83.1/84.4 | 81.6/83.5 |
| X11 | idle | 150 | 1.2/1.6 | 152.9/155.2 | 1.2/2.0 | 153.2/156.8 | 151.8/154.0 |
| X11 | busy | 0 | 2.5/8.5 | 11.8/18.9 | 5.1/12.2 | 12.2/27.3 | 8.7/17.4 |
| X11 | busy | 30 | 3.0/8.8 | 43.4/49.6 | 4.4/11.2 | 47.1/56.9 | 40.7/42.5 |
| X11 | busy | 80 | 3.6/9.2 | 94.8/101.2 | 4.2/13.1 | 97.4/102.3 | 89.3/96.3 |
| X11 | busy | 150 | 2.6/11.7 | 162.9/175.4 | 2.8/9.5 | 164.2/167.8 | 157.7/170.2 |
| Wayland | idle | 0 | 2.4/3.8 | 4.9/7.9 | 2.3/3.1 | 5.8/8.2 | 2.4/4.6 |
| Wayland | idle | 30 | 2.3/3.1 | 33.3/35.5 | 2.3/3.1 | 33.6/35.2 | 31.1/31.5 |
| Wayland | idle | 80 | 2.4/3.6 | 84.0/85.0 | 2.5/6.0 | 84.2/90.8 | 81.6/82.7 |
| Wayland | idle | 150 | 2.3/3.4 | 155.1/156.5 | 2.1/2.6 | 153.7/155.1 | 152.8/154.0 |
| Wayland | busy | 0 | 3.6/5.2 | 13.7/20.5 | 3.5/4.7 | 13.8/20.5 | 11.7/16.1 |
| Wayland | busy | 30 | 3.5/4.7 | 46.3/51.7 | 2.5/6.2 | 44.7/52.3 | 46.2/48.5 |
| Wayland | busy | 80 | 3.4/5.7 | 97.1/103.6 | 3.0/4.6 | 93.5/99.3 | 96.9/100.1 |
| Wayland | busy | 150 | 4.0/5.7 | 164.6/172.0 | 3.4/4.7 | 165.6/171.1 | 161.7/166.4 |

## Decision and limits

Keep the server's output authoritative. The fixed glyph was wrong on
192 of 320 presses. It exposed 64 hidden inputs, bypassed 64 masks and
showed the wrong case 64 times. Two matching characters did not predict
whether the next one should be visible. The fixture deliberately forced
these outcomes. The counts do not estimate how often they occur in use.

A separate [privacy test](lab.md#terminal-privacy-qualification) used
debug builds without cues on X11 and GNOME Wayland. On both Rex Server
1.0.1 at r31 and snapshot.3133 at r41, the child disabled echo without
writing output. The mirror's password flag stayed clear through hidden
input, new output, reconnect and fresh attach. The timing fixture alone
cannot test this transition because it always uses raw mode.

A dot avoids revealing the character but can still reveal timing. The
marker also gives the lab a way to clear it that real applications lack.
A response to another operation could arrive before the key, especially
during redraws. The experiment measured how soon the GUI could paint a
cue. It did not establish that a cue helps users type or confirms delivery.

Leave both cues out of the client and standard benchmark. Reconsider
character prediction only with a positive, current signal for the specific
input. See [terminal privacy](terminal-rendering.md#eligibility-policy).
Any future feedback must expire when the pane, focus, connection or
input owner changes. Keep predictions out of terminal history, search,
selection, clipboard, accessibility text and logs.

## Input during state changes

The [terminal privacy probe](lab.md#terminal-privacy-qualification) with
`--input-boundaries` checked delivery separately from the timing trials.
On X11 and GNOME Wayland, Rex Server 1.0.1 at r31 and snapshot.3133 at
r41 each passed these checks with the instrumented GUI and no cues.

- The PTY echoed the first character and disabled echo before the next
  character on the same line. The program received the exact line once.
  The hidden suffix and a subsequent paste produced no mirror output.
- After the relay disconnected and reconnected, the program received
  the next line once. Each read checked for a second complete line for
  150 ms. This cannot exclude a later duplicate.
- Vim 9.2 entered the alternate screen. The saved file matched the
  typed line byte for byte. The primary screen returned on exit.
- A delayed frame arrived after focus moved to another pane. The old
  pane stayed outside the accessibility tree.

GUI input handler tests also exercise composition cancellation during
a session change. A late commit after cancellation or landing sends no
key. The next ordinary commit reaches the input path. These tests do
not exercise a desktop input method service.

No prediction enters the mirror, search, selection, clipboard, accessible
text or diagnostics because the GUI builds no speculative text. The
timing trials do not measure bursts or qualify a prediction algorithm.
