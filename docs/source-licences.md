# Source licence and credits

The root [MIT licence](../LICENSE) covers original rex-ox work. It does not
relicense third-party code, data or artwork. The copyright holder approved
keeping the notice in `LICENSE` as written under MIT for the public source
distribution. Keep that notice intact in curated history. An author or
committer name in Git is not a licence notice.

A checkout or Git source archive includes the texts below. This does not
require building either client or generating the Linux package notices.

## CI problem matcher

[`.github/rust-matcher.json`](../.github/rust-matcher.json) is an unchanged
copy of [`rust.json` from `actions-rust-lang/setup-rust-toolchain`](https://github.com/actions-rust-lang/setup-rust-toolchain/blob/a188e68d0fd2bd36ad51dccb2b07ba6e75105f30/rust.json).
Keep the upstream [MIT copyright and permission notice](../.github/rust-matcher.LICENSE)
from that same revision alongside the copy.

## Vendored code

| Source in this checkout | Pinned source and local changes | Terms and credits to retain |
| --- | --- | --- |
| [`gpui`](../vendor/gpui) | Published `gpui` 0.3.0, from `zed-industries/gpui` at `531fd5df2f7fb9c6f8406f885c5254dfa5755ba9`; local finger-scroll dispatch, file drop release, synchronous window opening, modification notices and the example omissions below. | Zed's [Apache-2.0 text](../vendor/gpui/LICENSE-APACHE) and original manifest credits. `src/platform.rs` credits Microsoft Terminal; keep the [pinned MIT notice](../vendor/gpui/LICENSE-MIT-Microsoft-terminal). `src/style.rs` also carries Taffy declarations and documentation; keep the [Taffy MIT notice](../vendor/gpui/LICENSE-MIT-Taffy). |
| [`gpui_platform_linux`](../vendor/gpui_platform_linux) | Published `gpui_platform_linux` 0.3.0 and the Linux platform patches. | Zed's [Apache-2.0 text](../vendor/gpui_platform_linux/LICENSE-APACHE) and original manifest credits. Use the Apache-2.0 option of the Arboard-derived X11 clipboard code and retain its source notice. The X11 refresh-rate implementation credits winit 0.29.11; keep its [Apache-2.0 licence](../vendor/gpui_platform_linux/LICENSE-APACHE-winit). The cited GTK click defaults and Chromium cursor names are values and identifiers. |
| [`gpui_renderer_wgpu`](../vendor/gpui_renderer_wgpu) | Published `gpui_renderer_wgpu` 0.3.0, with the sRGB omission below and the local patches. The first three patches carry the Vulkan priority, variable font weight and instance buffer changes from the [renderer fork](https://github.com/zzwong/gpui-pre-wgpu/tree/6484ffb059a0dc81ff3e2d83bd48a0a09abae9f5). | Zed's [Apache-2.0 text](../vendor/gpui_renderer_wgpu/LICENSE-APACHE) and the credits in `src/shaders.wgsl`. Keep the [Microsoft Terminal MIT notice](../vendor/gpui_renderer_wgpu/LICENSE-MIT-Microsoft-terminal) and the [Slug MIT notice](../vendor/gpui_renderer_wgpu/LICENSE-MIT-Slug). |
| [`accesskit_atspi_common`](../vendor/accesskit_atspi_common) | Published `accesskit_atspi_common` 0.21.2, from `adapters/atspi-common` at AccessKit `6d0a5fef47a2b4a4395b8689eb6db9d35874f7f8`. The expanded-state patch changes `src/node.rs`. | Use the [Apache-2.0 option](../vendor/accesskit_atspi_common/LICENSE-APACHE) of upstream's `MIT OR Apache-2.0`. `src/adapter.rs` and `src/node.rs` also carry Chromium credits. Keep the [BSD-3-Clause notice](../vendor/accesskit_atspi_common/LICENSE.chromium) alongside them. Both texts are copied from the AccessKit source pin. |
| [`ghostty-vt-sys`](../vendor/ghostty-vt-sys) and [`ghostty-vt`](../vendor/ghostty-vt) | Published `ghostty-vt-sys` and `ghostty-vt` `0.9.0+ghostty-vt.1.0.1` from `gpui-cn`. The patches pin libghostty-vt 1.1.0 in `GHOSTTY.lock` and set both crate versions to match. The build script watches Git metadata only for a present submodule. The safe crate omits the shell integration module and scripts and retains Ghostty's MIT-licensed terminfo data. | Each crate's [Apache-2.0 text](../vendor/ghostty-vt-sys/LICENSE) and [Ghostty's MIT notice](../vendor/ghostty-vt-sys/LICENSE-GHOSTTY), which both crates ship. |
| [`zbus`](../vendor/zbus) | Published `zbus` 5.19.0 from `z-galaxy/zbus` at `7518d73db4dbf830ec1c9c43865bf8aeae9a8ffd`, with the header compatibility changes adapted from [upstream](https://github.com/z-galaxy/zbus/commit/89ab0aa37821aecc275c6e4d79ff9cd4bc3d857d) for the 5.x decoder. | Keep the [MIT licence and copyright notice](../vendor/zbus/LICENSE) in source and binary distributions. |

The pinned crate archives contain no `NOTICE` file; the
AccessKit source pin has no root `NOTICE` either. Preserve applicable source
credits, including author names and addresses, as well as the licence texts.
Changed files carry a modification notice. The [patch series and replay
instructions](../patches/README.md) identify each change and the exact seven
baseline inputs. Replay removes the listed example files, the borrowed
wrapping sample, the old sRGB implementation and Ghostty's shell integration
module and scripts from the pinned inputs before applying the patches. It
then compares all paths and bytes with `vendor/`.

The Terminal licence is `LICENSE` from `microsoft/terminal` at
`1283c0f5b99a2961673249fa77c6b986efb5086c`, with LF line endings. The Slug
MIT option is `LICENSE-MIT` from `EricLengyel/Slug` at
`be3c13eb7d63f9e8aa5c583e42d92c374cb91d98`. Both pins match the upstream
source comments. The winit text is `LICENSE` from its published 0.29.11 crate.

The GPUI core marks seven declarations in `src/style.rs` as Taffy copies:
`AlignItems`, `AlignContent`, `Display`, `FlexWrap`, `FlexDirection`, `Overflow`
and `Position`. They retain upstream explanatory prose, not only layout
identifiers. The declarations do not identify the original revision. Taffy
0.9.2 (`8f30e394106af09dbf131d184e3cff25d20cc207`) matches six enum bodies
verbatim and `Display` apart from feature gates, the default and one comment.
The vendored notice is that revision's `LICENSE.md`, including its credit to
the original contributors and Visly. The GPUI crate declares a dependency on
Taffy 0.16.1, which the rex-ox lockfile resolves; that revision has a
[separate MIT notice](../packaging/linux/notices/taffy-0.16.1-LICENSE.txt).

### Renderer color conversions

- **sRGB:** The baseline's component-selection code followed Game Development Stack Exchange answers [148088](https://gamedev.stackexchange.com/a/148088) (CC BY-SA 3.0) and [194038](https://gamedev.stackexchange.com/a/194038) (CC BY-SA 4.0), not only their numeric constants. Replay removes that implementation before patching. This checkout implements the IEC 61966-2-1 transfer equations as scalar branches applied to each channel. It keeps the standard constants and the baseline's branch choice at the exact breakpoints. It does not carry the old code in the replacement patch. Exclude that old implementation from every public history state; this disposition does not decide whether share-alike applied to the prior code.
- **Oklab:** The existing WGSL follows the [published reference implementation](https://bottosson.github.io/posts/oklab/#converting-from-linear-srgb-to-oklab), including the two matrix products and cubing in the inverse. The author offers public-domain or MIT terms. Use the [author's MIT text](../vendor/gpui_renderer_wgpu/LICENSE-MIT-Oklab) and keep the credit beside the conversions. The conversion code is unchanged.

### Renderer shadows

`erf7` in `src/shaders.wgsl` adapts `compute_erf7` from Raph Levien's
[blurred rounded rectangles article](https://raphlinus.github.io/graphics/2020/04/21/blurred-rounded-rects.html):
the WGSL clamps the input and uses the sample's polynomial and normalization.
The author licenses [blog code snippets](https://raphlinus.github.io/about/)
under Apache-2.0, separately from the article prose (CC BY 4.0).

`prepare_blurred_rounded_rect` and `blurred_rounded_rect` implement the
approximation using adjusted radii, an eccentricity correction, a rounded
rectangle distance and a difference of error functions. The sequence and
constants follow `gen_distfield` in the separate
[`blurrr` reference implementation](https://github.com/raphlinus/blurrr/blob/3daa6066a87cd71a8057e95cadc7f1bdad30fb78/src/distfield.rs).
The WGSL splits that calculation across stages and supports four corner radii.
That revision offers MIT or Apache-2.0. Use the [Apache-2.0 text](../vendor/gpui_renderer_wgpu/LICENSE-APACHE)
for both code sources and keep the shader's credit to Raph Levien. The
`blurrr` manifest credits Raph Levien <raph.levien@gmail.com>; the revision
has no `NOTICE`. These terms cover the code adaptations, not the equations.

### Fetched GPUI Base dependency

`gpui-base` is a fetched dependency, not part of the source clone or archive.
The lock pins `745edb5b11f99f3d6cbb22530395a07cdb383c57`. The base commit,
`be64777f8b60c0f3afcfaf352f59f7a1b3ca33c6`, imports the published 1.0.0
snapshot (`9c586e3a6ee147841a75aed97a33dcc8f47a870f`, `crates/base`). The fork
changes `src/input/base/state.rs` and `src/a11y_disabled.rs` to stop inactive
caret timers and report disabled and read-only states on the editor node.
The fork retains the Apache-2.0 licence and Longbridge credit and has no
`NOTICE` file at the pinned revision. Both changed files include a
modification notice.

The remaining Cargo dependencies and native Ghostty build inputs are fetched,
not carried in this source distribution. Their versions are locked separately;
see the [Linux package notices](package-notices.md) for the inputs carried
forward into a binary release.

The X.Org colour data in `crates/gui/src/themes/x11-rgb.txt` comes from
Ghostty v1.2.0. The [permission texts](../packaging/linux/notices/x11-rgb.txt)
are in the checkout as well as the package notices. The AppStream metadata
uses CC0-1.0, separately from the program's licence.

## Program artwork

A checkout or Git source archive includes the 209 monochrome masks in
`crates/gui/assets/marks/` and the 90 official colour SVGs in
`crates/gui/assets/marks/colour/`, alongside the Lua logo carrier. The
[program mark credits](../crates/gui/assets/marks/SOURCES.md) record each
pinned source, retrieval date, SHA-256, policy label and the stated
artwork, licence and trademark terms. The rows record Apache-2.0, MIT,
CC0-1.0, CC BY 4.0, CC BY-SA 4.0, CC BY-NC-SA 4.0 and FSL-1.1-MIT terms;
36 mask rows and 33 colour rows carry a recorded restricted policy. A
recorded term is not upstream approval, and trademarks stay with their
owners. The MPL-2.0 Helix and Syncthing SVGs in the source archive are their
exact Corresponding Source.

## Theme files

A checkout or Git source archive includes the 28 Ghostty theme files in
`crates/gui/assets/themes/`. They are unchanged copies from
iTerm2-Color-Schemes, whose MIT licence covers the collection and leaves
each theme's terms to its author. The
[terminal theme sources](../crates/gui/assets/themes/SOURCES.md) record each
file's pinned source and SHA-256, the licence and copyright line found
upstream (MIT for 25 files, Apache-2.0 for the three TokyoNight files), and
the full licence texts.

## Source-only examples and tests

| Input | Disposition |
| --- | --- |
| [`docs/images/`](images/) | Original lab captures with synthetic session content under the root [MIT licence](../LICENSE). The captures show Rex Ox and `rex-tui` 1.14.0 with an invented transit project. The root MIT licence does not relicense the [program marks](../crates/gui/assets/marks/SOURCES.md) or the [Rex documentation](https://www.superlogical.com/rex/docs/build/program-status) shown in [terminal-browser](https://github.com/zenbu-labs/terminal-browser). Redistribution terms for the documentation page are unverified. The theme clip uses Omarchy's [MIT-licensed palettes](https://github.com/basecamp/omarchy/blob/master/LICENSE) with generated wallpapers. |
| GPUI `examples/image/app-icon.png`, `black-cat-typing.gif`, `arrow_circle.svg`, `color.svg` | Omitted from the Linux client source distribution. The icon includes EXIF metadata, the GIF is animated artwork, and the examples that use these images are excluded. The crate’s Lucide notice for `color.svg` remains in `examples/image/color.svg.LICENSE`. |
| GPUI `examples/svg/dragon.svg` | Omitted. The file credits Wikimedia Commons' `Dragon_clip_art.svg` and identifies CC BY-SA 3.0, not the crate's Apache-2.0 licence. |
| GPUI `examples/example_support/image_http.rs`, `examples/image_gallery.rs` | Omitted. The helper embeds the omitted icon and SVG files at build time, and the gallery demo needs the helper. |
| GPUI `test_fonts/GpuiTestColor.ttf` | Retained from the published crate as a functional test vector. Its [generator](../vendor/gpui/test_fonts/make_test_color_font.py) draws one square layer for one COLRv0 glyph and uses no external font data. The name table holds only the generated family, style and version names. |
| GPUI `examples/image/exif-orientation-rotate-180.jpg` | Retained from the published crate as a functional test vector. It is a 16 × 32 frame split into 256 white and 256 black pixels, with orientation 3 to test a 180° rotation. The orientation is the only EXIF entry. It contains no photograph or drawing. |
| GPUI [`examples/text_wrapper.rs`](../vendor/gpui/examples/text_wrapper.rs) | The replacement English prose is original rex-ox work under the root [MIT licence](../LICENSE). The retained GPUI example source uses [Apache-2.0](../vendor/gpui/LICENSE-APACHE). Vendor replay drops the borrowed prose before applying the insertion-only patch. |
| Remaining GPUI example source, resource scripts and tests | Retained from the same GPUI crate under its Apache-2.0 terms. The example sources that need omitted assets are excluded too. References to externally fetched assets are not copies of those assets. |
| `mac-setting-args.json` | Records only the interface facts used by the tests: action identifiers, parameter names and types, enum values and minimum property counts. The previous fixture copied complete schemas and titles from the Mac action list. The current fixture omits captured descriptions and titles. `rex-gui` writes its own help for the same arguments. |
| `mac-setting-enums.json` | Retains 24 action identifiers and ordered value lists from the Mac client and its [action reference](https://www.superlogical.com/rex/docs/reference/mac-actions). Order is part of cycling behavior. No descriptions, screenshots, full action list or app resources are included. |
| `weight-test.ttf` | Original test fixture; the [generator](../crates/gui/tests/fixtures/build_weight_font.py) uses no external font data. |
| `lab-*.ttf`, `lab-cff*.otf` | Original color and monochrome test fixtures; the [generator](../crates/gui/tests/fixtures/build_color_fonts.py) uses no external font data. |
| [`scripts/fixtures/legacy-rex-ox.svg`](../scripts/fixtures/legacy-rex-ox.svg) | Introduced as original project artwork. The installer tests retain the former launcher byte for byte. Retained only to test recognition of a previously installed icon; it is not one of the current launcher PNGs and is not installed. Original project work uses the root MIT terms. No separate asset-level grant was found for this drawing. |

Core protocol fixtures document which interface shapes were captured and how
private values were replaced: [file transfer](../crates/core/tests/fixtures/fs_transfer/README.md),
[Program Resume](../crates/core/tests/fixtures/program_resume/README.md), and
[`rex open`](../crates/core/tests/fixtures/rex_open/README.md). The file transfer
archive contains synthetic input. The [TLS fixture](../crates/core/tests/fixtures/tls/README.md)
is independently generated for loopback tests.

These dispositions do not change the launcher, program marks, Settings glyphs
or Kit icons. See the [program mark credits](../crates/gui/assets/marks/SOURCES.md),
[Settings glyph credits](../crates/gui/assets/glyphs/SOURCES.md) and
[package artwork review](package-notices.md) for
those inputs. A record of use is not an artwork or trademark grant. A curated
history must not reintroduce the omitted media or Mac prose through earlier
commits or patches.
