# Standalone GPUI port

Keep keyboard input, focus, accessibility and rendering consistent across
the switch. Target [GPUI Kit 1.0.0](https://crates.io/crates/gpui-kit/1.0.0)
with `gpui-base` and `gpui-component` 1.0.0. Use `gpui`,
`gpui_platform_linux` and `gpui_renderer_wgpu` 0.3.0. The published Kit
manifest still calls the default feature `gpui-pre`. It selects
`gpui = "=0.3.0"`. The separate `gpui-pre-macros` 0.3.16 dependency
provides procedural macros. Check the resolved runtime packages with
`cargo tree -p rex-gui` before switching.

## Dependency check

A fresh `cargo tree --target x86_64-unknown-linux-gnu -e normal,dev`
for the six packages above resolved one GPUI runtime and wgpu 31.0.1.
The default graph selected AccessKit 0.24.1, `accesskit_unix` 0.22.1 and
`accesskit_atspi_common` 0.19.1. It bypassed the local AT-SPI fixes.

In a second fresh resolution, local copies of the core and Linux manifests
pinned AccessKit to 0.25.2 and the Linux manifest pinned `accesskit_unix`
to 0.24.1. With the repository's AT-SPI patch, the graph selected the
local bridge 0.21.2. Recheck the lockfile when porting. The first
resolution locked an optional dependency on the Unix adapter to 0.24.2,
which conflicted with the exact 0.24.1 pin until Cargo resolved it again.

The isolated crate used Kit, Base, Component and the Linux platform as
regular dependencies. Its dev dependencies were the renderer and core
with core defaults off and `test-support` enabled. With the caret fix
applied, `cargo check --locked --tests` flagged two uses of the deprecated
`accesskit::Tree` alias in core. Replacing both with `TreeInfo` in
`src/window.rs` and `src/window/a11y.rs` passed the same check with
`CARGO_BUILD_WARNINGS=deny`. This compiled the dependency graph only.
It did not build or run the ported client.

## Patch decisions

Read each suffix with the package and version in its heading. For example,
`activation` in the Linux group means
`gpui-pre-linux-0.3.16-activation.patch`. Preserve the order in
[`patches/series`](../patches/series) within each tree.

Of 66 patches, keep 31, rework 33 and drop two. The six patches outside
GPUI keep their current targets.

The trial checked the published archives against their registry SHA-256
digests. For each GPUI tree, start with a fresh unpacked archive. Run GNU
`patch -p3 -F0 --batch --forward` from the crate root for each matching
entry, with the absolute patch path after `-i`. Leave successful hunks in
place when another hunk fails. This exposes dependent changes and can
produce further rejects. Discard the trial trees afterward.

**Keep** preserves the change. **Rework** means at least one hunk failed
or the target needs a different implementation. **Drop** removes a local
implementation covered upstream. The trial measures textual fit only.
It does not establish that the target builds or behaves correctly.

### `gpui-pre-0.3.16`

- **Keep** `finger-scroll-dispatch`, `window-close-capability`,
  `file-drop-release`.
- **Rework** `source-notices`, `original-text-example`,
  `emoji-sprite-bounds`, `sync-open-window`.

### `gpui-pre-linux-0.3.16`

- **Keep** `activation`, `x11-demand`, `x11-file-drop`, `wayland-file-drop`,
  `x11-min-size`, `late-file-drop`, `x11-key-release`,
  `finger-scroll-boundaries`, `finger-scroll-dispatch`,
  `bounded-text-pane-clipboard`, `x11-primary-text`, `button-layout`,
  `window-button-restrictions`, `portal-layout-owner`,
  `x11-compose-held-key`.
- **Rework** `keycode`, `startup-token`, `x11-activation`, `atlas-stats`,
  `notification-activation`, `altgr`, `key-held`, `key-up-code`,
  `wayland-pane-clipboard`, `x11-pane-clipboard`, `reveal-result`,
  `pane-clipboard-properties`, `finger-scroll`, `keyboard-preview`,
  `x11-finger-scroll`, `remove-kde-blur`, `focused-compose`,
  `open-uri-result`, `live-window-buttons`, `source-notices`,
  `file-drop-release`, `startup-discovery`.
- **Drop** `glyph-paint-cache`.

### `gpui-pre-wgpu-0.3.16`

- **Keep** `vulkan-first`, `variable-font-weight`, `instance-buffer`,
  `concurrent-startup-pipelines`, `ui-font-fallback`, `ui-bold-weight`,
  `fallback-weight`.
- **Rework** `atlas-stats`, `lazy-pipelines`, `source-notices`,
  `srgb-transfer`, `shared-pipelines`, `colrv1-emoji`, `startup-discovery`.
- **Drop** `glyph-paint-cache`.

### `accesskit_atspi_common-0.21.2`

- **Keep** `expanded`, `source-notices`.

### `ghostty-vt-0.9.0`

- **Keep** `libghostty-vt-1.1.0`, `omit-shell-integration`.

### `ghostty-vt-sys-0.9.0`

- **Keep** `libghostty-vt-1.1.0`, `submodule-watch`.

## Why both cache patches can go

The [published window code](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui/src/window.rs#L1454-L1476)
caches raster bounds and atlas tiles in `WindowGlyphCache`. It clears
them on scale changes and when the atlas reports invalidation. This
replaces the renderer's paint-local tile cache and the Linux export of
its scope guard. Remove the guard in `crates/gui/src/stage/paint.rs` and
its Cargo feature in the same change. Keep the measurements. Reading
statistics must leave `take_glyphs_invalidated` for the window to consume.
Verify repeated glyphs, two atlases with colliding indices, a scale change,
eviction and color emoji before accepting the replacement.

## Port order

1. Record the existing behavior with `scripts/check.sh`. The baseline
   passed the Settings dialog focus restoration test, the header tests for
   accessible names and button bounds, and all four `atlas_stats` tests.
   Repeat the isolated X11 and Wayland checks in the [lab guide](lab.md)
   on both builds. Include keyboard layouts, IME input, palette recovery
   and the AT-SPI terminal and toolbar checks.
2. Rebase the inactive-window caret fix on `gpui-base` 1.0.0. All seven
   hunks of `eb5a383` applied with offsets at zero fuzz in the isolated crate.
   Test two windows and confirm that the inactive caret stops blinking.
3. Port core and Linux accessibility together. Both published manifests
   request AccessKit 0.24 and Linux requests `accesskit_unix` 0.22.
   Align the two crates on AccessKit 0.25.2 and the Unix adapter on
   0.24.1. Check the resolved path to the patched AT-SPI bridge 0.21.2
   and verify expanded, disabled and focus states in the lab.
4. Port the remaining core and Linux patches. Keep synchronous window
   creation because `open_window_sync` is crate-private. Update activation
   and its tests for `GPUI_HEADLESS`. Check key release, AltGr, scroll
   boundaries, clipboard ownership, file drops and window controls on
   both backends. Remove the KDE blur binding from the new Linux crate.
5. Port the renderer to wgpu 31. Update the device descriptors and atlas
   tests, replace the two cache patches and check font weight, fallback
   and emoji bounds. Compare the same terminal workload before and after
   the switch.
6. Land Kit, the caret fork, renamed dependencies, sources, lockfile,
   notices, replay scripts and patch series together. Rebuild both clients.
   Run `scripts/verify-vendor-replay.sh --fetch`, `scripts/check.sh` and
   the baseline lab checks before merging. Keep the current pins until
   those checks pass on the integration branch.
