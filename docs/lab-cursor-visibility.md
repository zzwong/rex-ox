# Cursor visibility and motion

A terminal cursor has to stay visible when a program changes its shape, when
the window loses focus and when text is selected. This study measured the
cursor `rex-gui` draws before any new setting is added. It found three
visibility defects, fixed them, and left blinking and cursor animation as
they are.

## The controls today

| Control | Where | Values and effect |
| --- | --- | --- |
| **Cursor style** | **Settings > Terminal > Cursor** | **Block** (default), **Bar** or **Underline**. |
| **Blink speed** | same | **Off**, **Slow** (750 ms), **Normal** (530 ms, default), **Fast** (300 ms) or **Custom**. The time is the half period: how long the cursor stays lit, then dark. |
| **Blink interval** | same, shown for **Custom** | 100 to 2000 ms in steps of 50. |
| **Force style** | same | Ignores a program's request for another shape. Off by default. |
| **Cursor shaders** | same | `cursor_trail`. Draws a short smear behind the cursor when it jumps. Off by default, and drawn only while motion is on. The **Shader** row below it is disabled with "Not on Linux yet". |
| **Cursor** and **Cursor Text** | the theme editor, or `cursor-color` and `cursor-text` in a Ghostty theme | The fill, and the color of the character under a block. Without a **Cursor Text** value the character takes the terminal background. |

There is no control for the thickness of a bar or underline, or for how the
cursor looks in an inactive pane or an unfocused window. A bar and an
underline are 2 logical pixels thick at every font size.

No control is named **Reduced Motion** for the cursor. The desktop's
**Reduced Motion** preference, GNOME's animations switch, **Settings >
Interface > Animation style** set to **Off** and `REX_GUI_MOTION=off` all
turn motion off. With motion off the cursor does not blink and stays lit.

### What a program can change

- DECSCUSR (`CSI Ps SP q`) selects a shape. libghostty reports a block both
  by default and when a program asks for one, so a block means "no request"
  and takes **Cursor style**. A bar or underline request wins unless **Force
  style** is on. A program therefore cannot ask for a block while **Cursor
  style** is **Bar** or **Underline**.
- The steady and blinking forms of DECSCUSR are read and ignored. Only
  **Blink speed** decides whether the cursor blinks.
- DECTCEM (`CSI ? 25 l`) hides the cursor and `CSI ? 25 h` shows it.
- OSC 12 sets the cursor color and OSC 112 resets it. The color replaces the
  theme's **Cursor** for the filled cursor. It does not change the character
  color, and the inactive-pane outline keeps the theme color.

### How the cursor is drawn

| State | Drawing |
| --- | --- |
| Focused pane in the active window | The chosen shape in the cursor color, with a faint glow. It blinks at **Blink speed** and lights again when it moves or you type. |
| Another pane has focus | A one pixel outline of the whole cell at 70% of the theme's **Cursor** color, whatever the shape. It does not blink. |
| The window is not active | The same filled cursor as the focused pane, steady, under **Fade panes for inactive windows**. |
| An input method's preedit text is showing | The terminal cursor is not drawn. |

## What was captured

The build was `rex-gui` 1.6.0 at the commit before this change (a release
build with `terminal-bench`) and again with the change. Both ran against Rex
Server 1.0.1 (Linux x86-64, executable SHA-256
`302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f`), which
selects r31 with the client's default API revision selection. The lab did
not log the negotiated revision separately. JetBrains Mono was the terminal
font, and every capture used synthetic text.

| Axis | Values |
| --- | --- |
| Display | Xvfb at 1000x640 with software rendering, and headless GNOME Shell (Wayland) with a 1000x640 virtual monitor, and a 2000x1280 one for scale 2. |
| Scale | X11: 1, 1.25 and 2. Wayland: 1 and 2. |
| Font size | 10, 14 and 28 on both displays. |
| Theme | Kiln (dark) and Paper (light) on both displays, plus Nord Light and Catppuccin Latte on X11. |
| Shape | Block, bar and underline, set by DECSCUSR and by **Cursor style**. |
| Cell under the cursor | A letter, a wide character (two cells), a blank cell. |
| State | Focused, inside a selection (a double-click on the word), in an inactive pane, with the window unfocused. |
| Program request | A shape request over each **Cursor style**, **Force style**, and OSC 12 colors close to and far from the background. |

That is 388 pairs of captures: 194 scenes at the commit before this change
and the same 194 with the change. For each pair the program printed the same
screen twice, once with the cursor hidden and once with it shown. The pixels
that differ inside the pane are the cursor and its glow; a desktop top-bar
change between a pair on Wayland was excluded. The most common color among
them is the cursor color, the pixels within a few levels of it give the
cursor's size in device pixels, and the most common color of those cells in
the hidden capture is what is behind it. Contrast is the WCAG ratio between
the two. A block cursor with text also gets the ratio of the character to
the cursor. Blinking was off, so each capture shows the lit phase. [Repeat
the captures](#repeat-the-captures) describes the method.

The Wayland measurements agree with the X11 ones at the same scale to within
a pixel at an anti-aliased edge. Fractional Wayland scales were not run.
Selection at Wayland scale 2 matched X11 after translating the screenshot
coordinates to logical pixels.

## Results

### Thickness and edges

A bar and an underline are 2 logical pixels thick. The painter snaps them to
whole device pixels, so the size is 2, 3 and 4 pixels at scales 1, 1.25 and
2, with no partial coverage across the thickness. All sizes are device
pixels.

| Scale | Font | Cell | Bar, before | Bar, after | Underline, before | Underline, after |
| ---: | ---: | --- | --- | --- | --- | --- |
| 1 | 10 | 6x15 | 2x11 | 2x15 | 6x2, never full color | 6x2 |
| 1 | 14 | 8x20 | 2x16 | 2x20 | 4x2 of 8 | 8x2 |
| 1.25 | 14 | 10x25 | 3x23 | 3x25 | 8x3 of 10 | 10x3 |
| 2 | 14 | 16x40 | 4x36 | 4x40 | 12x4 of 16 | 16x4 |
| 1 | 28 | 17x41 | 2x37 | 2x41 | 13x2 of 17 | 17x2 |
| 2 | 28 | 34x82 | 4x78 | 4x82 | 30x4 of 34 | 34x4 |

The table uses Kiln; Paper differed by up to two anti-aliased pixels at scale
2. "Before" counts the pixels at full cursor color. The cursor drew every
shape with a corner radius of 2 logical pixels. On a block that is a soft
corner. On a shape 2 pixels thick it takes the ends: the bar lost 1 to 2
pixels at each end and an underline lost a quarter of its width at each end.
At font size 10 and scale 1 the underline never reached full color, so its
contrast with the background fell from 10.4 to 2.5 on Kiln and from 2.7 to
1.45 on Paper. Only the block keeps its rounded corners now.

At the same cell size the thickness follows the display scale, not the cell.
Scale 2 with font 14 and scale 1 with font 28 have almost the same cell
(16x40 and 17x41 device pixels). The bar is 4 pixels in one and 2 in the
other. Both are fully visible at 10.4:1 on Kiln.

### Contrast with what is behind the cursor

These are the lit cursor on Kiln and Paper, the two built-in themes, at
scale 1 and font size 14. A block, bar and underline measure the same. A
wide character gives a block of two cells and the same ratios.

| State | Kiln | Paper |
| --- | ---: | ---: |
| Focused pane | 10.4 | 2.7 |
| Inside a selection | 5.2 | 2.1 |
| Window not active | 5.6 | 2.3 |
| Inactive pane, outline | 3.4 | 1.8 |
| Character under a block, on the cursor | 10.4 | 2.7 |

Paper's cursor is below 3:1 against its own background. The ratio is
luminance only. The cursor's hue differs from the page, which the ratio does
not count. The inactive-pane outline is one pixel wide, drawn at 70% of the
cursor color and then dimmed with the pane by **Content opacity** and
**Surface opacity** under **Settings > Panes > Inactive Panes**. On the
light themes it measured 1.4:1 to 1.8:1.

Static contrast of the bundled themes' own colors, from their files:

- Cursor against background is below 3:1 in Catppuccin Latte (2.3),
  Everforest Light Med (2.2), Nord Light (1.9) and One Half Light (2.0).
- Nine themes set the cursor color equal or close to the selection color
  (ratio below 1.6): the four Catppuccin themes, Gruvbox Light, both
  Kanagawa themes, Nord and One Half Light. In Latte the painted selection
  is exactly the cursor color, so a bar or underline inside a selection
  measured 1.0:1 and was invisible.
- The text drawn on a block is the theme's **Cursor Text**, or the terminal
  background without one. It is below 3:1 in Latte (2.3), Everforest Light
  Med (2.2), GitHub Dark Default (1.9), GitHub Light Default (1.8), both
  GitHub High Contrast themes (1.8 and 2.0) and One Half Dark (1.8). These
  are themes' own choices and are unchanged.

### Program requests

- A program's bar or underline request over **Cursor style** **Block** and
  over **Bar** or **Underline** drew the requested shape. With **Force
  style** on, the configured shape won. A program's block request is ignored
  while **Cursor style** is **Bar** or **Underline**.
- **Cursor style** and a program's DECSCUSR give the same pixels. The bar
  and underline sizes above are the same for both. The same shape and
  **Force style** checks ran on Wayland at scale 1 and matched X11.
- OSC 12 colors: mid grey is visible on both themes (4.7:1 on Kiln, 3.7:1 on
  Paper), black and white are visible against the opposite theme, and a
  color close to the background hides the cursor (1.06:1 on Kiln, 1.0:1 on
  Paper). That last case is the program's choice.
- Before this change the character under a block took the terminal
  background whatever the cursor color. A program that set a white cursor on
  Paper left a white block with a character of the same color, and a program
  that set black on Kiln did the same in the other direction. The fix is
  below.

### Unfocused window and inactive pane

An inactive pane draws the hollow outline. An unfocused window keeps the
filled cursor, steady, and relies on **Fade panes for inactive windows** (on
by default) to dim it. The contrast values are in the table above. The
window case never showed an outline, so a user watching two windows learns
which has focus only from the dimming.

### Blink, redraws and latency

All motion cases ran on Xvfb with software rendering (lavapipe), release
build, one pane at 1400x900, eight idle seconds and 20 keys, three repeats,
with the stock `tools/lab/terminal_bench.py` driver. A scratch copy let the
blink setting and `REX_GUI_MOTION` vary (see [Repeat the
captures](#repeat-the-captures)). Key latency is the time from the injected
key event to the paint that shows the typed character. Each value in the
last column is the median of the three repeats' medians, and the p95 is the
median of their p95 values.

| Setting | Idle paints per second | Idle CPU of one core | Key to paint, median (p95) |
| --- | ---: | ---: | --- |
| **Blink speed** **Normal**, motion on (default) | 2.0 | 6.7% to 7.9% | 2.23 ms (2.9 ms) |
| **Fast** (300 ms) | 3.4 | 11.5% to 13.4% | 2.15 ms (2.9 ms) |
| **Blink speed** **Off** | 0 | 0.1% | 2.20 ms (2.9 ms) |
| **Normal**, motion off (Reduced Motion) | 0 | 0.0% to 0.2% | 2.39 ms (3.1 ms) |

Each idle paint of a lit-or-dark flip costs about 35 ms of CPU under
software rendering. The latency differences between rows are inside the
run-to-run spread (medians 2.15 to 2.39 ms). While every pane redraws at 60
Hz (`redraw`) the client paints 60.1 frames per second, the output rate, so
blinking adds none. With output at 60 Hz a key took 10.4 to 13.1 ms across
repeats (median 11.4 ms) to reach a paint (`key-busy`), which is the frame
interval.

### Rapid movement

Rapid movement used bash's line editor: 40 Left key presses in one input
call, then a capture at least 0.4 s later (the lab's capture delay),
repeated six times after pauses that put the blink phase at different
points. With **Custom** at 2000 ms, all six captures showed the lit cursor,
so moving the cursor restarts the lit phase. With **Normal** (530 ms) the
lit phase had ended before each capture (0 of 6 lit), so that run cannot
show it. With motion off all six were lit. Captured every 0.23 s while idle,
the cursor was lit in 4 of 10 captures at 530 ms and 6 of 10 at 2000 ms,
which is the blink. Redraw counts for held keys came from the `redraw` and
`key-busy` rows above, not from a held key.

## Findings

### Fixed in this change

Each fix has a unit test in `crates/gui/src/stage/paint/tests.rs`.

1. **Bar and underline ends faded.** The corner radius of 2 logical pixels
   applied to every shape. Bar and underline now have square corners and
   fill their full cell height and width
   (`only_the_block_cursor_rounds_its_corners`). Re-captured on X11 at
   scales 1, 1.25 and 2 and on Wayland at 1 and 2: the bar is the full cell
   height, the underline the full cell width at font sizes 10, 14 and 28,
   and the font size 10 underline is 10.4:1 on Kiln.
2. **The character under a block was unreadable when the cursor color
   matched the terminal background.** The block drew its character in the
   theme's **Cursor Text**, or the terminal background, whatever color the
   cursor had, so an OSC 12 color near the background hid it. With **Improve
   text contrast** on (the default), the character now passes through the
   same legibility floor as other text, 1.6:1
   (`block_text_stays_readable_on_any_cursor_color`). A white cursor on
   Paper now shows the character at 1.7:1 and a black cursor on Kiln at
   2.1:1. A theme's own legible pair is untouched.
3. **A cursor was lost inside a selection of its own color.** When the
   cursor and the selection under it are closer than 1.6:1, the cursor gets
   a one pixel edge in black or white, whichever contrasts with it
   (`a_cursor_that_matches_its_selection_gets_an_edge`). In Latte a bar over
   a selected word went from 1.0:1 to about 8:1, and the edge shows on a
   block too. The nine themes above gain the edge only when the cursor sits
   in a selection.

### Improvements that belong in existing controls

These are not done, and each needs its own decision.

- **The thickness of a bar and an underline** follows the display scale and
  ignores the cell: 2 pixels on a 41 pixel cell at scale 1 and font 28.
  Scaling it with the cell width would keep it in proportion at large fonts,
  with no new setting. **Cursor style** is the place for it.
- **The inactive-pane outline** is 1.4:1 to 1.8:1 on the light themes. A two
  pixel outline, or one in the cursor's own contrasting color, would fix it
  under **Cursor style**. Until then **Content opacity** and **Surface
  opacity** under **Settings > Panes > Inactive Panes** set how much the
  pane, and the outline, are dimmed.
- **The unfocused window** keeps a filled cursor. Showing the outline there,
  as an inactive pane does, would tell the two states apart. It belongs to
  **Fade panes for inactive windows**.
- **A program's steady or blinking request** (the DECSCUSR forms) is
  ignored. Honoring a steady request would let a full-screen program keep
  the cursor lit under **Blink speed**. This is a policy choice for **Blink
  speed**, and it changes how programs with a blinking default look.
- **A raised floor for the character under a block** above 1.6:1 (for
  instance 3:1) would change the pairs of seven bundled themes listed above.
  **Improve text contrast** is the control, and the floor is shared with all
  other text.
- **A program cannot request a block** while **Cursor style** is **Bar** or
  **Underline**, because libghostty reports a block for both.

### Ideas that stay out

- **A cursor fade or glide.** The client has no cursor animation and the
  measurements do not support adding one. A lit-and-dark flip costs one
  paint, about 35 ms of CPU under software rendering, and a 150 ms fade at
  60 Hz would take nine paints for each flip: 2 idle paints per second
  become about 18. That fails the bar of no extra idle redraws, and keys
  already reach the screen in 2.2 ms with or without blinking, so there is
  no latency to win. **Cursor shaders** (a short smear when the cursor
  jumps) is the one existing animation. It is off by default, gated on
  motion, and was not measured here.
- **A cursor thickness or weight setting.** Every size measured, from 2
  pixels on a 15 pixel cell to 4 pixels on an 82 pixel cell, was fully
  visible at the theme's contrast. A proportional default (above) is the
  smaller change.
- **Changing a theme's cursor or selection colors.** Ghostty themes set
  them, and the **Cursor** and **Selection** swatches in the theme editor
  already change them. The edge in fix 3 covers the case that left no
  visible cursor.
- **Choosing a color when a program sets one that matches the background.**
  The program asked for it. Fix 2 keeps the character readable.

## Repeat the captures

Build `rex-gui` and start a lab with an X11 display and a Rex server (see
[the lab kit](lab.md)). A session program that reads scene files from a FIFO
lets one launch show many screens. This `sh` script makes the FIFO and
prints what it receives:

```sh
#!/bin/sh
stty -echo
rm -f "$1/ctl"; mkfifo "$1/ctl"; : > "$1/ready"
while :; do if read -r f < "$1/ctl"; then cat "$f"; fi; done
```

Start it as the session's command with `lab session S -- ./scenes.sh DIR`. A
scene file clears the screen, prints the text, sets a shape with DECSCUSR
(`ESC [ 2 SP q` block, `4` underline, `6` bar), optionally sets a color with
`ESC ] 12 ; #rrggbb ESC \`, moves to a cell with `ESC [ row ; col H`, and
ends with `ESC [ ? 25 l` (hidden) or `ESC [ ? 25 h` (shown). Write the
hidden scene, capture it, write `ESC [ ? 25 h`, and capture again.

```sh
lab gui start --bin target/release/rex-gui --session S \
    --settings '{"font_size":14,"blink_speed":"off"}' \
    --motion off
GPUI_X11_SCALE_FACTOR=1.25 lab gui start ...    # a different X11 scale
lab shot hidden
lab shot shown
magick compare -fuzz 4% hidden.png shown.png -compose src diff.png
magick diff.png -trim -format '%w %h %X %Y\n' info:
```

Crop the terminal pane before comparing, so desktop changes such as the
Wayland top bar are not counted. The trim prints the size and offset of the
changed region, which is the cursor. Sample colors with `magick shown.png
-crop 1x1+X+Y -format '%[pixel:p{0,0}]' info:` and compute the ratio from
relative luminance, `(L1 + 0.05) / (L2 + 0.05)` with the lighter color first.
For a selection, click the cursor's cell once with `lab input move:X,Y
click`, then run `lab input click click` to double-click between the two
captures. On Wayland, move the click to logical pixels by dividing
screenshot coordinates by the display scale. Put selection scenes last in a
launch so a selection does not persist into later captures. For an inactive
pane run `lab rex split -s S -- sleep 3600` first. The unfocused-window
captures moved X11 input focus to the root window with `XSetInputFocus`, and
on GNOME used `Meta.Display.unset_input_focus`. Set `color_scheme` to
`light` or `dark` in the settings for a theme. On Wayland, start `lab gnome
start --size 2000x1280` and set scale 2 with Mutter's
`org.gnome.Mutter.DisplayConfig.ApplyMonitorsConfig`, as
`tools/lab/hardware/desktop.py` does for its virtual outputs.

For the motion table, use a scratch copy of `tools/lab` and read two
environment variables in `terminal_bench.py`: replace the `blink_speed`
value in `make_profile` with `os.environ.get("STUDY_BLINK", "normal")` and
the `REX_GUI_MOTION` value for the idle cases in `gui_environment` with
`os.environ.get("STUDY_MOTION", "natural")`. Then run
`tools/lab/terminal_bench.py --rex /path/to/rex --bin target/release/rex-gui
--only idle,key-idle --repeat 3` with `STUDY_BLINK` set to `normal`, `off`
or `fast` and `STUDY_MOTION` to `natural` or `off`. The binary needs
`--features terminal-bench`.

## Limits

- Captures are software-rendered and show the lit blink phase. Colors from a
  GPU and a color-managed display can differ.
- Wayland ran scales 1 and 2 only. X11 ran 1, 1.25 and 2. Neither backend
  ran a fractional Wayland scale. On Wayland the desktop top bar can change
  between the two captures; measurements inside the pane exclude it.
- Latency and idle numbers come from Xvfb with lavapipe on one machine that
  was shared with other jobs. They compare settings, not machines. The GNOME
  motion cases were not run.
- One server build (stable 1.0.1) was used. The cursor is drawn by the
  client, so the server does not change it.
- The glow and the 1.6:1 floor are judgments about legibility and
  distinguishability, not conformance claims.
