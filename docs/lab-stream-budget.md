# Terminal streams in recently visited tabs

Keep following every terminal by default. With four tabs in the working
set, returning to an evicted tab lost the user's scroll position and text
selection. Reopening a stream brought back terminal content, including a
small inline image. It could not recover where the user was reading.

## What changed in the experiment

The release build used the same view, session metadata, input path and
theme delivery for both policies. The baseline opened a stream for every
terminal. The prototype requested streams for panes on screen first,
including panes in separate windows. It then kept all terminals from up
to four tabs in this order.

1. The selected tab, including panes hidden by zoom.
2. Its next and previous neighbors, without wrapping.
3. The most recently selected tabs outside that set, up to the limit.

The limit counts tabs. The prototype starts requests in that order
without waiting for the first snapshot. At the first tab with no history,
only two tabs qualify. Eviction drops the follower, mirror and errors.
The prototype reuses the presenter's size reconciliation to update the
set. The experiment covers one session per launch.

## Repeat the comparison

Use a disposable checkout at `0d0b93fb` with the
[experiment patch](lab-stream-budget.patch) saved outside the checkout.
Apply it only for the isolated lab. It changes the relay log clock and the
large-session workload. The two roles run the same executable. The driver
sets `LAB_STREAM_TABS` to zero for the baseline and four for the prototype.

```sh
git apply /path/to/lab-stream-budget.patch
cargo build --locked --release -p rex-gui --features terminal-bench
tools/lab/terminal_bench.py --rex /path/to/isolated-server-build \
    --bin target/release/rex-gui --compare target/release/rex-gui \
    --only large-session --busy-tabs last --tab-cache shared \
    --tabs 64 --repeat 4 --backend gnome --rapid-switches --api-revision 31 \
    --out /path/to/new-report
```

Run each pair on the same headless GNOME Wayland display with lavapipe
at 1400×900. Each launch gets a fresh profile and session on an isolated
Rex Server 1.0.1. The driver reverses the order on each repetition. All
launches share the graphics cache. The first baseline launch can pay for
cold caches. The machine was shared. Times end at application paint and
exclude physical display latency.

## Timing boundaries

The first tab takes one launch key, then 20 keys at idle and 20 with one
hidden writer in tab 64. The other 62 hidden tabs stay idle. After the
writer stops, the driver waits for all worker reports, jumps to tab 8,
returns to tab 1, steps through every tab, then visits 1, 2 and 1.
The driver checks each destination's final marker and sends a key on
each first visit. Each worker reports how many keys it received.

Each relay time ends when the local relay logs the marker from the
server. It includes the work before stream creation. It does not measure
decoding alone. The first reply also includes window setup and focus.
After the sweep, the driver stops the relay, asks the first worker to
write a fresh marker, waits for its acknowledgment and restarts the
relay. Restart times include starting the relay and reconnecting.
They exclude time offline.

Values are medians (minimum–maximum) in milliseconds. Counts are per
policy. The typing and switch rows pool individual actions across runs.

| Action | Samples | All tabs | Four tabs |
| --- | ---: | ---: | ---: |
| Launch to first relay marker | 4 | 214.3 (193.0–348.0) | 180.6 (163.0–195.6) |
| Launch to content | 4 | 230.2 (212.2–381.1) | 202.5 (189.7–220.4) |
| Launch to first reply | 4 | 294.4 (250.6–478.3) | 307.1 (238.2–325.8) |
| First key to reply | 4 | 21.7 (17.5–25.3) | 21.2 (16.3–26.3) |
| Restart to relay marker | 4 | 401.4 (354.2–413.3) | 393.4 (360.2–402.1) |
| Restart to paint | 4 | 411.0 (374.5–429.9) | 403.8 (369.8–420.0) |
| Idle typing | 80 | 10.9 (7.4–42.6) | 9.4 (5.2–26.9) |
| Busy typing | 80 | 11.0 (6.3–22.3) | 9.5 (6.1–14.1) |
| First jump to tab 8 | 4 | 64.4 (42.6–71.8) | 42.4 (33.2–52.1) |
| Immediate return to tab 1 | 4 | 48.5 (43.0–53.1) | 43.0 (41.0–48.5) |
| First adjacent visit | 248 | 39.0 (18.1–57.1) | 33.5 (9.5–181.5) |
| Tab 64 to tab 1 | 4 | 54.6 (37.4–61.7) | 46.5 (24.2–48.6) |
| Final adjacent revisits | 8 | 37.6 (24.4–42.1) | 35.7 (22.9–40.3) |

With four tabs, the relay saw the destination marker after the shortcut
on two jumps per run. From tab 1 to tab 8 it took 33.6 ms (29.3–37.6).
From tab 64 back to the evicted tab 1 it took 33.1 ms (21.4–37.0).
On other switches the relay had already seen the marker before the
shortcut. The baseline had it in advance for every switch.

The prototype painted content earlier at the median. First reply and
reconnect times overlapped across the four pairs. One adjacent visit took
181.5 ms. These samples cannot establish a reliable startup or tail
latency improvement.

## Resource use

Each row gives the median and range of four launches per policy.
RSS measures the GUI process. CPU uses 100% for one core. Traffic counts
both directions through the relay, including control messages. The first
two traffic totals start at launch. Restart has a new counter and ends one
second after recovery paint.

Idle lasts eight seconds after a half-second pause. Background covers the
single writer at about 179 bytes per second, typing and final markers.
Sweep covers the shortcuts and first-visit probes. The final memory and
traffic samples include another half second after the sweep.

| Measurement | Runs | All tabs | Four tabs |
| --- | ---: | ---: | ---: |
| Idle streams | 4 | 64 (64–64) | 2 (2–2) |
| Idle RSS (MiB) | 4 | 155.2 (154.4–166.5) | 150.6 (148.5–151.8) |
| Idle traffic (KiB) | 4 | 1342.8 (1342.6–1343.0) | 860.8 (860.7–861.0) |
| After sweep streams | 4 | 64 (64–64) | 4 (4–4) |
| After sweep RSS (MiB) | 4 | 179.5 (179.0–191.3) | 152.2 (151.0–153.7) |
| After sweep traffic (KiB) | 4 | 6324.2 (6323.8–6324.4) | 6387.8 (6387.1–6388.2) |
| After restart streams | 4 | 64 (64–64) | 4 (4–4) |
| After restart traffic (KiB) | 4 | 1197.1 (1197.0–1197.1) | 971.7 (971.6–971.8) |
| Idle CPU (%) | 4 | 0.19 (0.00–0.25) | 0.12 (0.00–0.12) |
| Idle interval (KiB) | 4 | 0.0 (0.0–0.3) | 0.1 (0.0–0.3) |
| Background CPU (%) | 4 | 6.85 (6.32–7.19) | 5.56 (5.11–5.98) |
| Background interval (KiB) | 4 | 9.6 (9.6–9.6) | 7.0 (7.0–7.0) |
| Sweep CPU (%) | 4 | 53.68 (49.62–55.61) | 47.01 (41.31–50.97) |
| Sweep interval (KiB) | 4 | 4963.2 (4963.0–4963.6) | 5511.8 (5511.3–5512.0) |

Keeping four tabs saved 27.3 MiB of median RSS after the sweep. It
deferred some traffic. By the end of the sweep it had transferred
63.6 KiB more at the median. All eight runs ended with 170×40 grids
and all 104 keys accounted for in the intended panes, including after
reconnect. The workload sends keys after the destination paints.

## What survived a return

An eight-tab Xvfb lab compared both policies on Rex Server 1.0.1 at r31.
It also exercised the prototype on 1.0.2-snapshot.3133 at r41. Each
scenario used a fresh profile and a relay. These are functional checks,
separate from the timing samples.

- **Reading position.** Print 200 numbered lines, a marker and a 48×48
  Kitty image in tab 1. Scroll back 18 rows and select part of line 162.
  Visit tabs 8, 5, 3 and 7, then return. The baseline kept the selection
  and offset. Both prototype runs returned to the bottom with no selection.
  The image reappeared. **Find** located the marker and **Enter Copy Mode**
  allowed a new visual selection. The check did not keep a search or copy
  session open across eviction.
- **Hidden output.** Repeat the route. Have a worker in tab 1 print a
  new marker and a bell, then report working and done via OSC 7501. In
  all three runs the bell left the tab unmarked. The progress indicator
  and unseen completion dot appeared in order. The new marker appeared
  on return. The check covered visible marks only.
- **Other surfaces.** Split right, use **Zoom Pane** twice, then choose
  **Float Pane** and **Show Pane in Its Own Window**. After the main
  window followed the same route away from tab 1, the separate pane
  still accepted a command and painted its reply.
- **Another client.** Before GUI launch, a second control client attached,
  took ownership of tab 2's pane and set its size and theme. Its PTY
  reported 83×26 and background `#224466` via OSC 11 before and after
  the GUI attached on tab 1 and prepared tab 2. The view still named the
  second client as owner. The GUI still sends session-wide theme requests.
  The check measured the effective background, not every palette entry.

The normal workspace tests inject queued output, late opens and closes
from retired followers. They also exercise uncertain destinations and
lost attachment replies. The benchmark leaves those guards unchanged.
Its key counts cannot rule out every input race.

A future experiment could defer the first visit to an untouched tab
and keep its mirror once visited. It would need to measure memory after
a full sweep and preserve the reading position before replacing the
current policy.
