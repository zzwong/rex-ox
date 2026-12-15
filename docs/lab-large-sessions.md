# Typing and switching tabs in large sessions

On a headless Wayland display with 64 tabs, the first terminal painted a
reply in 12 ms at the median while the other 63 terminals produced output.
The first visit to an adjacent tab took 30 ms at the median. These times
describe one lab setup. Use the same machine and display for both builds
when checking a change.

## Setup

The [large-session workload](lab.md#large-sessions) used a release build
of `rex-gui` 1.4.0 (`5bacdea3`) with `terminal-bench`, libghostty-vt 1.1.0
and an isolated Rex Server 1.0.1. All GUI connections negotiated r31.
Both displays used lavapipe at 1400×900 with motion off. Each tab had
one terminal. All final grids were 170 columns by 40 rows.

Run the following against the same build. Keep the default eight idle
seconds and 20 probes per typing case.

```sh
tools/lab/terminal_bench.py --rex /path/to/rex --bin /path/to/rex-gui \
    --only large-session --tabs 1,10,50,64 --repeat 2 --tab-cache shared \
    --out /path/to/x11
tools/lab/terminal_bench.py --rex /path/to/rex --bin /path/to/rex-gui \
    --only large-session --tabs 1,10,50,64 --repeat 2 --tab-cache shared \
    --out /path/to/wayland \
    --backend gnome --rapid-switches
```

## Application paint times

All values are milliseconds. The two launch columns give the median and
range across two fresh launches. **Content** ends at the first correct
visible marker. **Reply** includes window setup, focus and the first
typed response.

The remaining columns give the median and p95 across individual actions.
Each typing cell includes 40 probes. **Busy** means every hidden tab
produced about 180 bytes per second. **Adjacent** includes first visits
only. The 10-tab runs had 16 such switches, so only the median is shown.
The 50- and 64-tab runs had 96 and 124 respectively. A dash means the
operation needs another tab.

| Display | Tabs | Content | Reply | Idle | Busy | Adjacent |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| X11 | 1 | 470 (269–670) | 491 (299–683) | 17.9 / 18.5 | — | — |
| X11 | 10 | 249 (239–259) | 278 (269–287) | 18.6 / 19.9 | 18.0 / 20.2 | 18.5 |
| X11 | 50 | 283 (283–284) | 313 (312–314) | 19.3 / 20.6 | 18.9 / 21.5 | 19.3 / 35.8 |
| X11 | 64 | 514 (299–729) | 541 (329–753) | 19.3 / 20.6 | 19.0 / 22.3 | 35.2 / 37.4 |
| Wayland | 1 | 295 (258–332) | 379 (353–404) | 7.8 / 19.2 | — | — |
| Wayland | 10 | 198 (187–209) | 250 (210–291) | 9.0 / 13.1 | 9.6 / 19.0 | 22.7 |
| Wayland | 50 | 221 (207–236) | 276 (264–288) | 10.5 / 25.9 | 18.1 / 21.9 | 35.5 / 43.2 |
| Wayland | 64 | 209 (205–213) | 304 (300–308) | 10.4 / 14.8 | 12.0 / 23.3 | 30.2 / 42.4 |

## Limits

X11 used Xvfb with 120 ms before each shortcut. The X11 helper also
waited 60 ms after sending each shortcut, even in rapid mode. Headless
GNOME used neither pause. Compare tab counts within one display.
Three earlier rapid X11 trials stopped after a destination paint without
a matching GUI key event. Two stopped at tab 13 and one at tab 25. The
cause is unknown. The table excludes those trials.

The 64-tab X11 samples came from an alternating comparison in a separate
invocation. Launches within each invocation shared the lab cache. Early
launches could warm the cache for later ones. The machine was shared and
even idle workers checked for control files about ten times per second.
These samples cannot establish how much each additional tab costs at
startup. Use the default fresh caches for new startup comparisons.
Timings exclude physical display latency.

## Following fewer tabs

With 63 hidden tabs producing output on Wayland, following fewer
streams reduced typing latency in the first tab. Median key-to-paint time
fell from 17.0 to 10.1 ms. After the writers stopped, the first visit
to an adjacent tab took 9.3 ms longer at the median. On both displays,
the client transferred more data over the full run when it followed
fewer streams.

The regular client follows every terminal. The experimental build
followed the selected tab and up to two tabs on each side. This left
three streams at tab 1 and up to five in the middle of the session.
Both builds used the setup above with 64 tabs. The paired measurements
below are separate from the Wayland baseline above.

### Results

Each pair of rows used the same machine and display. Each build ran
twice, first in one order and then in the reverse order. Each run used a
fresh profile and session. The table gives median / p95 in milliseconds
for 40 keys during background output and 124 first visits to adjacent
tabs per row. The writer count applies to typing. The driver stops all
writers and waits for their final reports before switching tabs.

| Display | Hidden writers | Streams | Key to paint | First adjacent visit |
| --- | ---: | --- | ---: | ---: |
| X11 | 63 | All | 19.0 / 22.3 | 35.2 / 37.4 |
| X11 | 63 | Nearby | 18.7 / 19.8 | 34.7 / 36.4 |
| Wayland | 63 | All | 17.0 / 23.0 | 28.6 / 41.8 |
| Wayland | 63 | Nearby | 10.1 / 14.4 | 37.9 / 42.7 |
| Wayland | 1 | All | 9.8 / 20.1 | 35.8 / 39.4 |
| Wayland | 1 | Nearby | 8.0 / 10.9 | 27.0 / 39.1 |

The next table gives the median and range across the two launches.
CPU and background traffic cover the busy typing interval. One core is
100%. Resident memory and cumulative relay traffic include the sweep
and the final half second. Traffic includes both directions.

| Display | Hidden writers | Streams | GUI CPU (%) | Background (KiB) | Final RSS (MiB) | Total (KiB) |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| X11 | 63 | All | 109.0 (98.5–119.6) | 47.2 (47.1–47.2) | 233.3 (224.8–241.8) | 6338.0 (6337.9–6338.1) |
| X11 | 63 | Nearby | 59.3 (57.7–60.9) | 8.2 (8.2–8.2) | 196.0 (195.8–196.2) | 6394.2 (6394.0–6394.4) |
| Wayland | 63 | All | 21.2 (21.1–21.3) | 48.4 (47.2–49.6) | 183.2 (177.2–189.2) | 6339.1 (6337.7–6340.4) |
| Wayland | 63 | Nearby | 11.8 (11.1–12.5) | 8.2 (8.2–8.2) | 149.8 (149.5–150.0) | 6393.8 (6393.7–6393.9) |
| Wayland | 1 | All | 10.0 (9.8–10.1) | 9.6 (9.6–9.6) | 184.0 (178.5–189.5) | 6300.6 (6300.5–6300.7) |
| Wayland | 1 | Nearby | 5.0 (4.8–5.2) | 7.0 (7.0–7.0) | 151.1 (150.1–152.0) | 6392.0 (6392.0–6392.0) |

### Comparison setup

The experiment changed the view update in `crates/gui/src/workspace.rs`
in a local benchmark build. After normal view cleanup, it collected the
block IDs of windows within two positions of the selected tab. It passed
that set to `TerminalStreams::retain_in_view` and called `ensure_stream`
only for blocks in that set. The client does not ship this mode.

Use the current lab driver with two binaries built from `5bacdea3`.
In a disposable checkout, follow the [build guide](building.md) and build
the baseline with the benchmark feature.

```sh
cargo build --locked --release --features rex-gui/terminal-bench -p rex-gui -p rex-tui
```

Keep a copy of `target/release/rex-gui` for `--bin`. Save the diff below
as `nearby.patch`, run `git apply nearby.patch` in that checkout and
repeat the build. Use the second binary only in the isolated lab.

<details>
<summary>Experimental change for the single-window fixture</summary>

```diff
diff --git a/crates/gui/src/workspace.rs b/crates/gui/src/workspace.rs
index 0c190b24..33f8fedd 100644
--- a/crates/gui/src/workspace.rs
+++ b/crates/gui/src/workspace.rs
@@ -3013,7 +3013,23 @@ impl Workspace {
         self.terminals.retain_in_view(&alive);
         self.theme_delivery.retain(&alive);
         self.terminals.retain_size_candidates(&alive);
+        // Experiment only. The fixture has one window and no separate presenters.
+        #[cfg(feature = "terminal-bench")]
+        let warm: HashSet<String> = {
+            let shown = self.stage_tab_entry().map_or(0, |(i, _)| i);
+            self.snapshot().windows().enumerate()
+                .filter(|(index, _)| index.abs_diff(shown) <= 2)
+                .flat_map(|(_, tab)| tab.blocks())
+                .filter_map(|block| block.id().map(str::to_owned))
+                .collect()
+        };
+        #[cfg(feature = "terminal-bench")]
+        self.terminals.retain_in_view(&warm.iter().map(String::as_str).collect());
         for block in &terminals {
+            #[cfg(feature = "terminal-bench")]
+            if !warm.contains(block) {
+                continue;
+            }
             self.ensure_stream(block);
         }
         self.observe_pane_sizes();
```

</details>

To compare the two builds with the same workload, add
`--compare /path/to/candidate` to the commands above and change `--tabs`
to `64`. For the single writer, use the Wayland command with
`--busy-tabs last` in place of `--rapid-switches`. Give each run a separate
output directory. Both the pause and the number of writers changed
between the Wayland comparisons. The measurements cannot isolate the
effect of either change.

### Why keep the current policy

The experiment dropped local terminal mirrors, error records and pane
size presenters when a tab left the set. The benchmark checked final
marker paints and input routing. It did not check the full terminal
contents, selection, scroll position, search, copy mode, bells, images,
reconnects, split panes, zoom, separate windows or a second client.
Two launches per build also leave startup timings inconclusive.

Before changing the default, test whether opening the visible stream
first and starting other streams in batches can reduce startup work
while preserving the state users expect when they return to a tab.

The [follow-up comparison](lab-stream-budget.md) adds recent tabs and
separate pane windows to the working set and checks what survives eviction.
