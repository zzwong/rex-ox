# Two hosts side by side

Keep two tiled windows for editing on one host while watching another.
The split put both terminals in one desktop window and let the user
swap them with a key. It also hid **Find** and rejected file drops on the second
host. Both cursors stayed visible under one window title. Defer a
setting or saved layout.

## What the user sees

The lab opened **Atlas** on each of two isolated servers. Both sessions
had an **Edit** tab and a **Spare** tab. Each tab ran one synthetic
terminal program. The prototype opened **Edit** on both sides. Each
heading showed the host, session, tab and connection state. The active
terminal had a teal heading.

These keys belonged only to the experiment.

| Key | Effect |
| --- | --- |
| F5 or F6 | Focus Alpha or Beta, even after swapping sides. |
| F7 | Switch between equal widths and 60% for Alpha. |
| F8 | Swap positions and keep focus on the same host. |
| F9 | **Remove Beta view · Keep programs running**. Alpha fills the window. |

Unlike **Close Pane**, F9 removed only a local view. After removal the
original Beta program accepted a fresh paint request with the same
worker identity. The lab checked removal on X11 at r31 and on Wayland
with Rex 1.0.2-snapshot.3133 at r41. The keys covered one fixed pair.
The prototype had no general view picker.

## Which host received input

The lab compared Xvfb on X11 and headless GNOME on Wayland. Alpha used
the local connection. Beta used a saved host. Separate Unix relays led
to separate Rex Server 1.0.1 instances at r31. Identical labels made
the terminal receipts more reliable than the titles for checking input.

- After focusing each host, the lab typed `x`, sent preedit `ka` and
  committed `界`, then pasted `paste` with Ctrl+Shift+V. Each **Edit**
  worker's byte count and digest matched `x界paste`. Neither **Spare**
  received input. The composition check called the GUI input handler
  directly. It did not exercise a desktop input method or candidate UI.
- Ctrl+Shift+F showed **Find** on Alpha. On Beta it appeared in a
  tiled window, but was invisible in the split on both
  backends. The shared title identified Beta even with both hosts open.
- Alpha had permission to ask script questions. Its Lua action checked
  the exact answer. Beta lacked permission and its answer assertion
  failed. Neither question added terminal bytes.
- With the opposite host focused before each drag, the lab moved the
  pointer over both terminals and dragged a GTK file onto each. In
  tiled windows, each server stored the correct file bytes and only
  the target PTY received its path. In the split, Alpha passed the
  same check. Beta rejected the drop on both backends. Neither server
  received a file or terminal input from that drop. Earlier attempts
  without the pointer movement also lost drops in tiled windows.

## Ownership and recovery

With the split at 60/40, Alpha had 124 columns and Beta had 81. After
the swap, typing with Alpha focused still reached Alpha alone. A second
client took ownership of Beta and set its grid to 77×25. Resizing the
split or the tiled Beta window left that client in control at 77×25.

With Beta's relay down, Alpha still took a key and painted a fresh
marker. After reconnect, Beta painted a new marker and answered another
key. Closing Beta's source tab through the server left **Source tab
closed · View unavailable** in the split. A subsequent key reached
neither Alpha nor the surviving **Spare** on Beta. Both layouts used
a lab guard that pinned the original tab ID for this check.

## Cost of showing both terminals

Both layouts kept two streams per host, including the hidden tab.
The split lost three rows per terminal. Its heading and key hints each
used 28 pixels. The X11 split used less resident memory. On Wayland
the ranges overlapped. Neither backend showed a typing advantage for
the split.

| Display and layout | Each grid | GUI RSS in MiB | Key to paint in ms |
| --- | --- | --- | --- |
| X11 tiled | 103×40 | 225.5 (222.6–225.8) | 17.2 (16.9–17.9) |
| X11 split | 103×37 | 214.8 (213.8–215.1) | 17.5 (17.1–18.2) |
| Wayland tiled | 102×40 | 161.5 (158.2–166.2) | 4.6 (3.6–5.7) |
| Wayland split | 103×37 | 159.1 (158.5–159.7) | 5.1 (4.3–6.5) |

Values are medians with minimum and maximum. Each backend ran four
pairs on the same machine, split first in the first pair and then in
alternating order. Each launch used a fresh profile, two fresh servers
and one GUI process. Both layouts used the same release executable with
`terminal-bench`, lavapipe and animations off. The lab requested one
1720×900 window or two 860×900 windows on a 1760×1040 display. The
grids come from the visible PTYs at equal widths.

Each row has four process RSS samples after warmup and 80 key samples,
ten per host per launch. Each worker armed a unique marker before the
lab injected a key. Timing ran from XTest or the GNOME virtual keyboard
through the PTY response to the first application paint with that
marker. The lab checked the byte counts on all four workers. Times
exclude focus changes and display presentation. Both servers ran
locally. Compare layouts within a backend only.

## What another prototype would need

The experiment opened a second native window with `open_window` for
the tiled case. The split instead created a second `Workspace` with
`Workspace::build_base` inside the first window. Each server still
owned its own tabs, panes and programs. The experiment changed
`pump_msgs` and `pump_events` to update the originating workspace
through a weak handle. Looking up the window root alone misses the
second workspace.

A diagnostic build traced Beta's drop through `drop_on_stage`.
After inspecting the file, `inspect_dropped_files` returned through the
window handle to Alpha. Its origin check correctly rejected the
mismatch. Keep that check and return to the originating view instead.

A future split needs one visible input destination for the whole
window. Position overlays within the selected view. Keep the identity
of the host, session, tab and pane through asynchronous operations and
reject a stale destination. Verify desktop input methods and native
file drops before reconsidering the layout.

## Repeat the study

Apply the [lab patch](lab-host-views.patch) in a disposable checkout of
`b028e344`. Use the [lab prerequisites](lab.md) and a dedicated server
build. The patch changes focus, tab selection and keyboard handling.
Run the patched binary only through the driver. Discard the checkout
afterward.

```sh
git apply /path/to/lab-host-views.patch
cargo build --locked --release -p rex-gui --features terminal-bench
python3 -IB tools/lab/host_views.py x11 split metrics \
    --rex /path/to/isolated-server-build --out /path/to/new-report
```

Use `tile` for separate windows and `gnome` for Wayland. Use a new output
directory per launch. Save stdout for the metrics. The directory holds
screenshots and logs. Replace `metrics` with `exercise` for routing and
recovery, `drops` for GTK file drags or `remove` for F9 in the split.
Compare the **Find** screenshots and check each drop against the two
servers' uploads and input digests. The driver lists worker byte counts
in order by host, **Edit** first and **Spare** second.
