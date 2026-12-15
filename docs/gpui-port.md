# Standalone GPUI dependencies

The GUI uses GPUI Kit, Base and Component 1.0.0 with `gpui`,
`gpui_platform_linux` and `gpui_renderer_wgpu` 0.3.0. The published Kit
manifest calls the default feature `gpui-pre`. It selects
`gpui = "=0.3.0"`. Its separate `gpui-pre-macros` dependency provides
procedural macros. Qualify Kit derives such as `gpui_kit::IntoElement`
when a glob import also brings the standalone derive into scope.

## Checks for a dependency update

1. Check `cargo tree --locked -p rex-gui` for a single GPUI runtime.
   The Linux platform and renderer use the local names `gpui_linux` and
   `gpui_wgpu` in the client. The [patch series](../patches/README.md)
   records the changes to each published archive.
2. Check the path from the Linux platform to the patched AT-SPI bridge
   with `cargo tree --locked -p rex-gui -i accesskit_atspi_common@0.21.2`.
   The published core and Linux manifests request AccessKit 0.24.
   The patches align them on 0.25.2 with `accesskit_unix` 0.24.1 and use
   `TreeInfo` for both window tree constructors. Verify expanded, disabled
   and focus states with the [accessibility probes](lab.md).
3. Check inactive input carets in two windows. The pinned Base fork stops
   the timer on deactivation. Run the X11 and Wayland activation checks
   with a private profile. `GPUI_HEADLESS` forces headless operation.
4. Verify keyboard layouts, IME input, clipboard ownership, file drops,
   scroll boundaries and window controls on both backends. Recheck
   palette delivery after reconnecting the lab relay.
5. Run `scripts/check.sh` and `scripts/verify-vendor-replay.sh --fetch`.
   Compare the same [terminal workload](terminal-rendering.md) on both
   builds. Verify repeated glyphs, atlas invalidation, scale changes,
   fallback fonts and emoji. The renderer uses ICU's compiled emoji
   properties to avoid tying Linux glyph selection to the web platform's
   exact `unicode-properties` pin.
