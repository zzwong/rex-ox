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
