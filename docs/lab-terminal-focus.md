# Terminal focus reports

Keep outer focus local in both clients. A program that enables terminal focus
reports can receive them when Rex switches panes or tabs. In an isolated
`rex-tui` lab, the same program received no reports when only the host
terminal lost or gained focus. Forwarding those reports as input could tell
an editor it lost focus while another client still uses it.

## What was compared

Rex tracks the selected tab and each tab's focused pane. Terminal ownership
is separate: it determines whose size Rex applies. The
[Server API reference](https://www.superlogical.com/rex/docs/reference/api.md)
describes `block.event` as input addressed to a block. A focus event carries
an `in` or `out` action. Its reply acknowledges delivery to the block, not
bytes read by the program.

The headless probe uses two control peers, A and B, with distinct identities
under one local principal. P and Q are split panes. R is in another tab.
Raw PTY recorders request or reset DEC mode 1004 inside the panes. The probe
compares session selection, addressed focus events and attachment changes.
It waits 200 ms after each action or group of actions before sampling. Each
sample uses a fresh `CSI 5 n` status query and counts its `CSI 0 n` reply
separately. Silence means no focus bytes in that sample, not a guarantee
about later delivery. Requests are sequential, including across peers.

## Repeat the comparison

Use the [verified server fixtures](lab.md#obtain-a-server-fixture-optional)
and set `TMPDIR` to short, private scratch outside `/tmp`. Use a fresh lab
name for each run. The probe starts and stops its own server. It needs no
client binary or display.

```sh
tools/lab/focus_report_probe.py focus-r20 --rex "$REX_FIXTURES/0.1.0-snapshot.2683/rex" --revision 20
tools/lab/focus_report_probe.py focus-r31 --rex "$REX_FIXTURES/1.0.1/rex" --revision 31
tools/lab/focus_report_probe.py focus-r55 --rex "$REX_FIXTURES/1.0.2-snapshot.3468/rex" --revision 55
tools/lab/focus_report_probe.py focus-r57 --rex "$REX_FIXTURES/1.1.0-preview.1/rex" --revision 57
tools/lab/focus_report_probe.py focus-r69 --rex "$REX_FIXTURES/1.1.0-preview.4/rex" --revision 69
for pin in 69 70 71 72 73; do
    tools/lab/focus_report_probe.py "focus-new-r$pin" --rex "$REX_FIXTURES/1.1.0-snapshot.3811/rex" --revision "$pin"
done
for pin in 73 74; do
    tools/lab/focus_report_probe.py "focus-3842-r$pin" --rex "$REX_FIXTURES/1.1.0-snapshot.3842/rex" --revision "$pin"
done
python3 -I -B -m unittest discover -s tools/lab -p test_focus_report_probe.py
```

Both welcomes must select the requested revision. The JSON lines report
build, pin, step results, ordered focus markers and byte counts. They omit
raw input and server IDs. A completed run exits nonzero if any PTY sample
differs from the expected result. A rejected request, timeout or failed
teardown also exits nonzero. The probe does not retry a mutation. It removes
the lab directory only after checking that no processes remain.

## Server results

Each build ran once at each pin shown. All 44 checkpoints in each run agreed
with the expected focus markers. Each checkpoint sample contained one
status reply and no unrelated input. Both peers read the same view revision,
selection and owners throughout the two addressed peer orders.

| Rex Server build | Negotiated pin, A and B | Checkpoints passed | PTY samples at checkpoints |
| --- | --- | ---: | ---: |
| `0.1.0-snapshot.2683` | r20 | 44/44 | 116 |
| `1.0.1` | r31 | 44/44 | 116 |
| `1.0.2-snapshot.3468` | r55 | 44/44 | 116 |
| `1.1.0-preview.1` | r57 | 44/44 | 116 |
| `1.1.0-preview.4` | r69 | 44/44 | 116 |
| `1.1.0-snapshot.3811` | r69–r73 | 44/44 at each pin | 116 at each pin |
| `1.1.0-snapshot.3842` | r73–r74 | 44/44 at each pin | 116 at each pin |
| `1.1.0-snapshot.3905` | r74–r75 | 44/44 at each pin | 116 at each pin |

`I` means `ESC [ I`, `O` means `ESC [ O` and `-` means no focus bytes.
Panes not named in the result were silent. These results matched at every
pin in the table.

| Action | PTY result |
| --- | --- |
| A sends out then in to P with mode 1004 off, then repeats with it on. With it off again, B and A each send in then out. | P `-`, `OI`, `-`. Rex accepts all the requests. |
| With mode 1004 on in all panes, B selects Q, then A selects P. | P `O` and Q `I`, then P `I` and Q `O`. |
| A selects R's tab. B returns to P's tab. A reselects P. | P `O` and R `I`, then P `I` and R `O`. Reselecting P is silent. |
| A owns P. Starting with P out, A sends in, B sends in, A sends out, B sends out. | P `I`, `-`, `O`, `-`. |
| Reverse the peers: B sends in, A sends in, B sends out, A sends out. | P `I`, `-`, `O`, `-`. B can change state without owning P. |
| A reports out on P. B selects Q, then A selects P again without a host gain. | P `O`, then Q `I`, then Q `O` and P `I`. |
| B switches to R's tab. A sends in then out to hidden P, then returns to P's tab. | P `O` and R `I`, then P `IO` while hidden, then P `I` and R `O`. |
| B takes P. B and then A detach. A reattaches and takes P. Then A sends out, detaches again as the last peer and reattaches. | Only A's explicit out produces `O`. Taking ownership, detaching and reattaching are silent. |
| B takes P, sends out and disconnects with a normal WebSocket close. A takes the now unowned P and sends in. | P `O`, then silence on disconnect and ownership claim, then P `I`. |

## Outer focus through rex-tui

One headless run used `rex-tui` 1.8.0 with stable Rex Server 1.0.1 at the
default r31. The driver checked the attached client's welcome through the
lab relay. It confirmed the client requested mode 1004 on the outer PTY.
The raw inner recorder also enabled mode 1004. Two directly addressed
control events delivered `OI`, so the recorder could see real reports.

With no pane switch, the outer PTY sent one out and one in, with an inner
sample after each. Neither reached the pane. Test keys `x` and `y` sent
through `rex-tui` before and after the pair arrived in the pane. The client
queried the host colors again after gain. To repeat the host input, wait for
a recorder to paint and for outer mode 1004, then use `focus:out` and
`focus:in` in [`lab.py`'s TUI driver](lab.md#rex-tui-under-a-pty).
Before testing the query on gain, wait at least one second after startup
with no color query pending, because `rex-tui` limits focus refreshes to
one a second.

`rex-tui` handles these reports before routing input to the workspace or
an overlay. Three existing tests passed: the reader fences clipboard
copies when its queue is full, the app observes that fence before input
dispatch, and host colors refresh during a script question. The GUI's
window activation handlers also keep activation local, as checked in the
source. The lab did not run the GUI.

## Decision and limits

The server results fit one shared in/out state for each terminal, with
repeated states suppressed. With mode 1004 on, one state change produced
one report in the sequences above. That is not one report per effective
keyboard-focus change. If both clients can type into P, either client's
loss can send `O` while the other still has focus. Ownership protects size,
so checking it would miss changes from a non-owner. A delayed event can
reach a hidden pane. Echoing a pane switch would compete with the reports
Rex already emits.

Keep the existing clipboard fence and theme refresh. Do not send raw
focus escapes as text, keys or paste. An out-of-date mirror can miss the
program resetting mode 1004. Do not replay a host report after dismissing
an overlay, or send one after reconnecting based on old pane selection.
A welcome cannot recover focus changes the client missed, and an unanswered
request has an unknown outcome.

The lab did not run Neovim, two live frontends, or physical host focus on
X11 or Wayland. It did not exercise every overlay, concurrent request
arrivals, lost replies, or resume and fresh reconnect. The two wire peers
show why forwarding to an editor is unreliable without those frontend
checks. The sampled pins do not qualify other revisions or builds.

Revisit in a minor release only if Rex defines who participates in keyboard
focus, including silent or older clients and overlays. The contract needs
atomic target and connection-generation checks, server-side mode checks,
and ordered, idempotent updates that reconcile with pane switches and
clean up on disconnect. Only Rex should emit the resulting transitions. Any
client operation would need to use the ordered `TerminalInput` path and
keep a no-send fallback for servers without that contract.
