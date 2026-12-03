# Program marks

The marks rex-gui shows for a program it recognises in a pane, one SVG per
program, named by `Program::key` in `rex_core::program`.

Each logo is its owner's trademark. rex-gui shows it only to say which program
is running in a pane, and implies no endorsement. Every mark can be dropped or
swapped by changing this directory and `crates/gui/src/marks.rs`.

## Files

Every file was rewritten to one `<svg viewBox="0 0 24 24">` holding only
`<path>` elements filled black (GPUI draws an SVG as a one-colour mask). The
path data is the source's, unchanged. Titles, sizes, styles and `currentColor`
were removed; Lobe Icons' root `fill-rule="evenodd"` was moved onto each path.

| File | Program | Source | Licence |
| --- | --- | --- | --- |
| `claude-code.svg` | Claude Code | Simple Icons `claude` ([icons/claude.svg][si]), drawn from https://claude.ai | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `pi.svg` | Pi | Simple Icons `pi` ([icons/pi.svg][si]), drawn from https://pi.dev/favicon.svg | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `opencode.svg` | OpenCode | Simple Icons `opencode` ([icons/opencode.svg][si]), drawn from OpenCode's `packages/identity/mark.svg` | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `gemini-cli.svg` | Gemini CLI | Simple Icons `googlegemini` ([icons/googlegemini.svg][si]), drawn from https://gemini.google.com | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `cursor-agent.svg` | Cursor Agent | Simple Icons `cursor` ([icons/cursor.svg][si]), drawn from https://cursor.com/brand | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `qwen-code.svg` | Qwen Code | Simple Icons `qwen` ([icons/qwen.svg][si]), drawn from https://qwen.ai | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `copilot.svg` | GitHub Copilot CLI | Simple Icons `githubcopilot` ([icons/githubcopilot.svg][si]), from Primer Octicons `copilot-24` | MIT, as Simple Icons records it; notice below |
| `codex.svg` | Codex | Lobe Icons `codex` ([packages/static-svg/icons/codex.svg][lobe]) | MIT; notice below |
| `amp.svg` | Amp | Lobe Icons `amp` ([packages/static-svg/icons/amp.svg][lobe]) | MIT; notice below |
| `antigravity.svg` | Antigravity | Lobe Icons `antigravity` ([packages/static-svg/icons/antigravity.svg][lobe]) | MIT; notice below |
| `aider.svg` | Aider | Drawn for rex-gui: a geometric lowercase "a", a ring and a stem. Not Aider's logo, which no source here licenses. | Original to this repository, under its terms |

[si]: https://github.com/simple-icons/simple-icons/tree/801eaab5b70f4933137069397ebbd2ce5f9ad56e
[lobe]: https://github.com/lobehub/lobe-icons/tree/05260484d9f4de68f90cc87a634ae68fa4043efd

Simple Icons releases its collection under CC0-1.0, and its disclaimer says
that an icon without a recorded licence is not thereby CC0: the drawing may
still belong to the brand. The brand colours `crates/gui/src/marks.rs` uses
are the `hex` values Simple Icons records for Claude, Google Gemini and Qwen,
and Antigravity's blue is the one Lobe Icons' `antigravity-color.svg` uses.

## Notices

Lobe Icons (`antigravity.svg`, `codex.svg`, `amp.svg`):

```
MIT License

Copyright (c) 2023 LobeHub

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

Primer Octicons (`copilot.svg`): the same MIT terms, with the notice
`Copyright (c) 2026 GitHub Inc.`
