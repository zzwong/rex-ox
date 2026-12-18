# Touchpad momentum in terminal scrollback

**Smooth Scrolling** follows fractional pointer motion and stops at finger
lift. A short coast after a flick would move the local view farther into
scrollback without sending input to the program. This study compared direct
scrolling with a lab-only prototype on one headless GNOME Wayland display
and a virtual pointer. Keep the default unchanged and defer merging a coast
until a physical touchpad check covers how it feels.

## How scroll input reaches scrollback

On Wayland, GPUI's pointer scroll state collects `wl_pointer.axis` values by
frame. An explicit `axis_source(finger)` marks the stream as finger scrolling;
pixel deltas are scaled by three and carried as `ScrollDelta::Pixels`. When
the finger lifts, the compositor sends `axis_stop`; GPUI ends the active
stream with a zero-delta `TouchPhase::Ended` sample and sets finger provenance
only for that dispatch. `wl_pointer` has no separate kinetic flag. Its
protocol says `axis_source.finger` plus `axis_stop` ends finger motion at
lift so clients can implement kinetic scrolling themselves. A `continuous`
source is not finger scrolling in this client.

In `crates/gui/src/stage/pointer.rs`, a zero-delta lift returns before
retiring a resize preview. Other finger scroll first passes through the
sidebar swipe. A claimed horizontal swipe toggles the sidebar once and
consumes its tail. Scrolling then picks a route:

- Programs that report the mouse use `Wheel::Report` and receive encoded
  wheel button reports.
- Programs using arrow-key scrolling, including the alternate screen with
  mode 1007, use `Wheel::Arrows` and receive arrow keys.
- **Smooth Scrolling** on the primary screen with a ready fractional mirror
  and no Find, Copy, marked text or selection drag uses `ScrollRoute::Precise`
  and calls `smooth_scroll` on the local view.
- Everything else uses `ScrollRoute::History`, which scrolls whole rows.

Only the precise route moves a fractional local view and writes nothing to
the PTY. The prototype coasts only on that route.

## Prototype

The prototype is kept as
[lab-scroll-momentum.patch](lab-scroll-momentum.patch). It is off unless
`REX_LAB_SCROLL_COAST=1` is set at launch. It records
precise finger scroll samples from the last 50 ms and remembers the last
sample time. On a zero-delta `Ended` event it computes rows per second and
coasts only when the last sample is at most 40 ms old and the speed is at
least 20 rows/s. Launch speed is capped at 60 rows/s.

Each 16 ms tick moves the local view with `smooth_scroll`. Speed decays with
an 80 ms time constant. A coast stops at 2 rows/s, at 0.25 s, at 6 rows of
coasted distance, or when `smooth_scroll` leaves the view unchanged at the
scrollback limit. Horizontal sidebar swipes, discrete wheels, alternate
screens and mouse-reporting programs never record precise finger samples, so
they never start a coast.

A running coast stops before its next move on focus loss, a tab change, a
pane focus change or a closed pane, **Reduced Motion** (`Style::Off`) or a
switch to it, any key down, a mouse press, any new scroll that is not the
lift, or a route that is no longer precise and not busy. The coast calls
`smooth_scroll` and requests a paint only; it never encodes or writes
terminal input.

## Workspace tests

The tests that pin today's behaviour land in the source. They send finger or
wheel events, advance forty 16 ms frames after the lift and check the view
and the program's received bytes:

- A finger lift on the primary screen leaves the scroll where the finger
  left it and sends no bytes.
- A horizontal sidebar swipe closes the sidebar once; its tail and lift do
  not move the scrollback, reopen the sidebar or send bytes.
- Three discrete wheel notches scroll once and stay put after the last notch.
- A finger lift on an alternate screen with mode 1007 leaves arrow keys to
  the finger and adds nothing after the lift.
- A finger lift in a mouse-reporting program leaves mouse reports to the
  finger and adds nothing after the lift.

The prototype patch adds tests for its own bounds and every stop: a fast
flick coasts no more than 6 rows and 0.25 s with no PTY bytes; a slow drag or
rested finger does not coast; a key, click, new finger scroll, wheel or
compositor tail, focus loss, tab change, **Reduced Motion**, switching
motion off mid-coast, a pane focus change and the scrollback limit all stop
it.

## Repeat the comparison

Apply the [lab patch](lab-scroll-momentum.patch) in a disposable checkout
that contains this record, using the [lab prerequisites](lab.md), and build
a release `rex-gui` with `terminal-bench` and the pinned Zig version from
`mise.toml`:

```sh
git apply /path/to/lab-scroll-momentum.patch
export ZIG=/path/to/zig-0.17.1
scripts/build-cache.sh run --ensure --kache -- \
    cargo build --locked --release -p rex-gui --features terminal-bench
tools/lab/scroll_momentum.py --lab scroll-study \
    --rex /path/to/isolated-server-build --bin target/release/rex-gui \
    --out /path/to/new-report --runs 12 --unchanged-runs 10
```

The driver starts one private headless GNOME Wayland display at 1400×900,
one isolated Rex Server 1.0.1 at r31, and a pane program that prints 20,000
numbered lines and keeps raw input so it can count every byte it receives.
The GUI uses lavapipe and the lab's default profile. It uses the existing
virtual pointer swipe tokens (`swipe:-2x18@16`, `swipe:-6x18@8`,
`swipe:-15x18@8`, `swipe:12x12@8`, `swipe-x`, and `scroll:-4`) and sends
all events as virtual pointer input. Direct and coast launches alternate
order each round. The prototype binary is a release build with animations on
(`REX_GUI_MOTION=natural`).

Each run measures distance from the pane's logged scroll position, time from
the final lift to the last view change, largest interval between client
paints, and redraws plus GUI CPU for 5 s after a 0.8 s settle. Programs'
received bytes are counted from the pane worker. Repeated runs are grouped
by gesture and path; values are medians and ranges.

## Results

All 12 runs per gesture and path completed and settled before the 5 s idle
window. Values are medians with ranges in parentheses.

| Gesture | Path | Distance (px) | After lift (px) | Stop (ms) | Median gap (ms) | Max gap (ms) | Idle redraws/s | Idle CPU (%) | PTY bytes |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Slow drag | Direct | 34.1 (24–34.1) | 0 | 0 | 16.7 (16.2–16.8) | 17.5 (17–34) | 0 (0–0.2) | 0.4 (0.2–1.2) | 0 |
| Slow drag | Coast | 34.1 (34.1–34.1) | 0 | 0 | 16.6 (16.5–16.7) | 18.1 (17.3–18.9) | 0 (0–0.2) | 0.4 (0.2–0.8) | 0 |
| Moderate flick | Direct | 102 (102–102) | 6 (6–6) | 6.2 (5.9–6.7) | 16.7 (16.5–16.8) | 17.3 (16.9–18.2) | 0 (0–0.2) | 0.2 (0.2–0.4) | 0 |
| Moderate flick | Coast | 156.8 (156.8–156.9) | 60.8 (60.8–60.9) | 255.9 (254.9–256.7) | 16.7 (16.5–16.7) | 17.6 (17.1–18.5) | 0 (0–0.4) | 0.3 (0–1) | 0 |
| Fast flick | Direct | 255 (255–255) | 15 (15–15) | 6.4 (5.8–6.6) | 16.7 (16.6–16.9) | 17.1 (16.9–17.4) | 0 | 0.2 (0–0.4) | 0 |
| Fast flick | Coast | 346.8 (346.8–346.8) | 106.8 (106.8–106.8) | 273.1 (272.5–273.7) | 16.7 (16.6–16.8) | 17.4 (17.1–18.4) | 0 | 0.2 (0–0.6) | 0 |

The slow drag used `swipe:-2x18@16`; one direct run delivered fewer pointer
deltas and ended at 24 px. No slow-drag run coasted. The moderate flick used
`swipe:-6x18@8` and the fast flick used `swipe:-15x18@8`. Direct paths show
up to one frame of late paint after the lift timestamp, which accounts for
their small nonzero stop times and after-lift distances. Every scroll
gesture sent zero bytes to the pane program.

### Reversal and new input

The reversal added `swipe:12x12@8` 65–91 ms after the fast flick's lift. The
first coast stopped on the new scroll event in all 12 coast runs. The
reverse swipe's own fast lift then started a new coast in the opposite
direction, which is visible in the after-lift column below. Distance and
path are totals over both strokes; "before reverse" is from the first lift
until the reverse swipe began.

| Reversal path | Total path (px) | Before reverse (px) | After final lift (px) | Stop after final lift (ms) |
| --- | ---: | ---: | ---: | ---: |
| Direct | 399 (399–399) | 15 (15–15) | 12 (0–12) | 4.3 (0–6.4) |
| Coast | 551.6 (524.7–551.8) | 75.9 (58.4–76) | 103.8 (91.8–103.8) | 270.3 (268.5–277.7) |

The 12 coast runs recorded `start 60.0 / stop scroll / start -60.0 /
stop time`. The largest frame gap was 83.6 ms (66.7–100.2) for direct and
17.4 ms (17.1–33.5) for coast. Both medians were 16.7 ms; the driver pause
before the reverse stroke accounts for the direct maximum.

The key trial added a typed `x` 55–82 ms after lift. Distance before the key
excludes the later return to live output that typing triggers. The program
received one byte (`x`) in every run on both paths.

| Key trial | Distance before key (px) | Stop before key (ms) | Key delay (ms) | Coast events after key | PTY bytes | Idle redraws/s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Direct | 255 (255–255) | 8.6 (6–9.5) | 72.1 (55.5–81.6) | 0 | 1 | 2 |
| Coast | 308 (298.5–308.3) | 74.8 (55.9–76.1) | 78.9 (57.3–80.4) | 0 | 1 | 2 |

All 12 coast runs stopped with reason `key` before the key reached the
program. The direct and coast views then changed once when typing returned
the pane to live output. The 2 redraws per second during idle are the
cursor blink on rows at the live screen; the scroll gestures that ended in
history showed zero idle redraws at the median.

### Routes kept unchanged

Ten runs per path were compared for each route. No coast started on any of
these runs.

| Case | Path | Distance (px) | PTY bytes | Distinct received streams | Bytes 200 ms after input |
| --- | --- | ---: | ---: | ---: | ---: |
| Horizontal swipe | Direct | 0 | 0 | 1 | 0 |
| Horizontal swipe | Coast | 0 | 0 | 1 | 0 |
| Discrete wheel | Direct | 180 | 0 | 1 | 0 |
| Discrete wheel | Coast | 180 | 0 | 1 | 0 |
| Alternate screen | Direct | 0 | 39 (39–42) | 2 | 0 |
| Alternate screen | Coast | 0 | 39 (39–42) | 2 | 0 |
| Mouse reporting | Direct | 0 | 143 (143–154) | 2 | 0 |
| Mouse reporting | Coast | 0 | 143 (143–154) | 2 | 0 |

The horizontal swipe ran on the default top toolbar rather than a sidebar;
the workspace test covers the sidebar swipe. On the alternate screen and in
the mouse-reporting program, existing finger scrolling sent the same two
byte streams on both paths (13 or 14 arrow sequences, and 13 or 14 wheel
reports, depending on how many virtual pointer deltas arrived). The coast
added nothing after the lift. The discrete wheel moved 180 px and sent no
bytes on either path.

### Reduced motion

The lab launched with `REX_GUI_MOTION=off` for 10 runs per path. Every coast
attempt recorded `refuse reduced-motion`; direct and coast both scrolled
255 px, sent zero PTY bytes and showed about 16.7 ms median frame gaps and no
idle redraws. The prototype's tests also turn motion off while a coast is
running and check that the next tick stops without moving.

### Scrollback limit

Starting with the coast path and three runs at each history size, the view
stopped at the oldest line for 50 and 51 visible rows. At 52 or more rows the
coast reached its 0.25 s limit first.

| Visible history lines | Runs | Coast distance (px) | Stop reason |
| ---: | ---: | ---: | --- |
| 50 | 3 | 325 | Limit |
| 51 | 3 | 345 | Limit |
| 52–61 | 30 | 346.8 | Time |

The prototype's tests also check that the view ends at offset zero and
that the limit, not the clock, ends the coast when only one row of history
remains.

## What the virtual pointer run does not show

Everything measured here came from a virtual pointer on a headless GNOME
Wayland display. It is not a physical touchpad run and cannot establish how a
coast feels with a real finger, palm rejection, hardware scroll rate or
compositor acceleration. GNOME's virtual pointer sends `axis_source(finger)`
and `axis_stop`; a `WAYLAND_DEBUG=client` capture of three flicks recorded
201 `wl_pointer` events, source `finger` throughout, three `axis_stop`
events, and no nonzero axis event within 2 s after any stop. The protocol has
no momentum bit: if a compositor synthesized finger axis events before
`axis_stop`, the client could not distinguish them from finger motion. The
prototype relies on the protocol's finger semantics and cancels on any new
scroll stream. It did not add a coast on top of a compositor tail in this
run, but this is a limitation to keep in mind for other compositors.

Paint times are client work and exclude display presentation. The frame gap
maximum includes pauses introduced by the driver between gestures, notably
the virtual keyboard delay for the key trial and the pause before the
reverse swipe. A click alone is covered by the prototype's tests. The key
trial used a typed `x`; typing returns the pane to its live screen, as the
normal client does, so the table reports distance before the key separately
from the later jump to live output. The coast's 0.25 s limit ends its motion;
the measured stop time includes the timer tick and final paint. The machine
was shared, and the idle CPU percentage is an observation rather than a
controlled comparison. The lab binary was built before the last two
prototype edits (the bench `key-down` trace line and the focused-pane
guard); the measured distances match the current patch's constants, and the
lab never reached the 6-row distance cap, so only the prototype's tests
cover it.

## A physical touchpad check

A physical Wayland run belongs to the separate hardware touchpad check and
was not run here. To repeat it on a desktop with a two-finger touchpad, use a
disposable checkout with the patch and a private lab server. The driver's
`physical` mode starts the lab GUI on the desktop's own Wayland socket while
keeping the lab's HOME, settings and server:

```sh
tools/lab/scroll_momentum.py physical --lab scroll-hw \
    --rex /path/to/isolated-server-build --bin target/release/rex-gui \
    --display /run/user/<uid>/wayland-0 --coast 0 --flicks 10
```

Put the pointer over the terminal, flick two fingers up ten times, pausing
3 s between flicks, then press Enter. Repeat with `--coast 1`. Compare
distance, time to stop, frame gaps, paint work after the lift and the bytes
the pane program received. Also check a reversal, a key immediately after a
lift, focus loss, a tab or pane change, the scrollback limit, **Reduced
Motion**, horizontal sidebar swipe, a discrete wheel, an alternate screen
and a mouse-reporting program. Review the physical feel and any compositor
kinetic behaviour before shipping the coast.

## Decision

Keep the default at direct scrolling and defer merging the coast. The
virtual-pointer run shows the prototype is bounded, interruptible, writes
nothing to the PTY, and leaves the unchanged routes alone. It does not show
whether a coast is worth using with a physical touchpad, and the protocol
offers no way to distinguish compositor-supplied finger motion before the
stop. Revisit after the physical Wayland touchpad check.
