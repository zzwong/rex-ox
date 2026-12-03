# Settings tile glyphs

The solid glyphs on Settings' tiles, one SVG per glyph and pixel grid, named
`<glyph>-<grid>.svg` as `crates/gui/src/glyphs.rs` names them. Each is drawn
for its own grid, 16 or 20 px, and shown only at that size.

Most come from Microsoft's Fluent UI System Icons, filled style, at commit
[`a3de63245b4fa49c30e20d9838593a105affe774`][fluent]. Fluent was chosen over
Heroicons' 16 px solid set because it has a place-of-interest sign and a
laptop, where Heroicons has neither. Four glyphs are drawn for rex-gui
instead, because Fluent's drawings of them don't read at 16 px on a 1x
screen: the command sign (1.5 px strokes on half pixels), the palette (a
sub-pixel thumb hole and 1 px wells), the plug (thin, on the diagonal) and
the prompt (no 16 px drawing). Those are drawn on the pixel grid: every
straight edge on a whole pixel, every stroke and hole at least 2 px, so only
curves and diagonals are antialiased.

## Files

Every file was rewritten to one `<svg viewBox="0 0 N N">` holding only
`<path>` elements filled black (GPUI draws an SVG as a one-colour mask). The
source's `width`, `height`, root `fill="none"` and path `fill="#212121"` were
removed. Path data is the source's, unchanged, except where the table says
otherwise.

| File | Source, under `assets/` upstream | Changes |
| --- | --- | --- |
| `bell-16.svg` | `Alert/SVG/ic_fluent_alert_16_filled.svg` | The dome's straight sides moved from x 3.5 and 12.5 to 4 and 12, with its curve's control points to match, so they sit on whole pixels |
| `bell-20.svg` | `Alert/SVG/ic_fluent_alert_20_filled.svg` | None |
| `cloud-16.svg` | `Cloud/SVG/ic_fluent_cloud_16_filled.svg` | None |
| `cloud-20.svg` | `Cloud/SVG/ic_fluent_cloud_20_filled.svg` | None |
| `command-16.svg` | Drawn for rex-gui after `Key Command/SVG/ic_fluent_key_command_16_filled.svg` | Redrawn with 2 px loops and bars on whole pixels: loops centred 4 px in from each edge with an outer radius of 3 and a hole of radius 1, bars from 5 to 7 and 9 to 11. Fluent's 1.5 px strokes leave one edge of every bar on a half pixel |
| `command-20.svg` | Drawn for rex-gui after `Key Command/SVG/ic_fluent_key_command_20_filled.svg` | Redrawn the same way: loops 6 px in, outer radius 3, hole radius 1, bars from 7 to 9 and 11 to 13 |
| `globe-16.svg` | `Globe/SVG/ic_fluent_globe_16_filled.svg` | None |
| `globe-20.svg` | `Globe/SVG/ic_fluent_globe_20_filled.svg` | The two gaps between the bands moved from y 6.5–7.5 and 12.5–13.5 to 6–7 and 13–14, with the outline's points at those heights moved onto the circle |
| `laptop-16.svg` | `Laptop/SVG/ic_fluent_laptop_16_filled.svg` | None |
| `laptop-20.svg` | `Laptop/SVG/ic_fluent_laptop_20_filled.svg` | None |
| `palette-16.svg` | Drawn for rex-gui | A disc of radius 6 with a round bite from its lower right and three 2 px wells centred on whole pixels. Fluent's `color_16_filled` has a sub-pixel thumb hole and 1 px wells that render grey |
| `palette-20.svg` | Drawn for rex-gui | The same at radius 8, with 3 px wells centred on half pixels |
| `plug-16.svg` | Drawn for rex-gui | An upright plug: 2 px prongs, a body rounded at the bottom, a 2 px cord. Fluent's plugs lie on the diagonal and come out thin at 16 px |
| `plug-20.svg` | Drawn for rex-gui | The same at 20 px |
| `server-16.svg` | `Server/SVG/ic_fluent_server_16_filled.svg` | None |
| `server-20.svg` | `Server/SVG/ic_fluent_server_20_filled.svg` | None |
| `terminal-16.svg` | Drawn for rex-gui | A prompt: a 45° chevron with a 2 px stroke and round caps, and a 2 px underscore from x 9 to 14. Fluent has no 16 px console, and its 20 px one is a window with a 1 px prompt inside |
| `terminal-20.svg` | Drawn for rex-gui | The same at 20 px, the underscore from x 11 to 17 |
| `window-16.svg` | `Window/SVG/ic_fluent_window_16_filled.svg` | None |
| `window-20.svg` | `Window/SVG/ic_fluent_window_20_filled.svg` | None |
| `wrench-16.svg` | `Wrench/SVG/ic_fluent_wrench_16_filled.svg` | None |
| `wrench-20.svg` | `Wrench/SVG/ic_fluent_wrench_20_filled.svg` | None |

[fluent]: https://github.com/microsoft/fluentui-system-icons/tree/a3de63245b4fa49c30e20d9838593a105affe774/assets

The set's 24 px drawings are not used: their 1.5 px strokes put inner edges on
half pixels at 1x. Larger tiles show the 20 px drawing instead.

## Notice

Fluent UI System Icons (every file above not marked "Drawn for rex-gui", and
the two command signs drawn after it). The glyphs drawn for rex-gui are
original to this repository, under its terms.

```
MIT License

Copyright (c) 2020 Microsoft Corporation

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
