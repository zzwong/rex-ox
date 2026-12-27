# Vendor patches

See [Standalone GPUI dependencies](../docs/gpui-port.md) for version
constraints and checks to run when updating the GUI.

## Verify all seven trees

From the repository root, pass local copies of the seven published crate
archives:

```sh
scripts/verify-vendor-replay.sh /path/to/gpui_platform_linux-0.3.0.crate /path/to/gpui_renderer_wgpu-0.3.0.crate /path/to/accesskit_atspi_common-0.21.2.crate /path/to/gpui-0.3.0.crate /path/to/ghostty-vt-sys-0.9.0+ghostty-vt.1.0.1.crate /path/to/ghostty-vt-0.9.0+ghostty-vt.1.0.1.crate /path/to/zbus-5.19.0.crate
```

The archives can come from Cargo's `registry/cache/` directory if it already
has them. Or run `scripts/verify-vendor-replay.sh --fetch` to download the
pinned archives from `static.crates.io` over HTTPS. The required `checks` CI
job runs that command on every push and for pull requests that change
`vendor/`, `patches/`, the replay scripts or the CI workflow. The verifier
checks each archive's SHA-256 sum against the value in the script before
unpacking it. It omits selected example files, the borrowed text-wrapping
sample, the old sRGB implementation and Ghostty's shell integration scripts
and module. It then applies [`series`](series) in order with
`patch -p3 --fuzz=0`.
It works in a temporary directory. The verifier stops before printing a
diff if the text-wrapping example differs or either Ghostty resource tree
contains files other than the three reviewed terminfo files. Check the
reported paths and patches, then rerun the verifier to see any other drift.
Otherwise, the verifier prints a diff against the checkout's `vendor/`,
including uncommitted changes. Cargo and CI builds use the vendored files
directly. Add new patches to `series` in replay order and describe them below.

To exercise the verifier's success and failure paths with the same inputs:

```sh
sh scripts/test-vendor-replay.sh /path/to/gpui_platform_linux-0.3.0.crate /path/to/gpui_renderer_wgpu-0.3.0.crate /path/to/accesskit_atspi_common-0.21.2.crate /path/to/gpui-0.3.0.crate /path/to/ghostty-vt-sys-0.9.0+ghostty-vt.1.0.1.crate /path/to/ghostty-vt-0.9.0+ghostty-vt.1.0.1.crate /path/to/zbus-5.19.0.crate
```

## Source licences and modifications

See [Source licence and credits](../docs/source-licences.md) for the terms,
additional licences, and example and test dispositions. The GPUI core
replay omits five media files, the eight examples that need them and the
example helper that embeds them. The `*-source-notices.patch` entries add
source notices and licence texts. The core patch also removes the
corresponding Cargo targets and README entries.
When changing another upstream file, add the modification notice in the file
and record it in the patch that first changes it.

## D-Bus header extensions

`zbus-5.19.0-header-extensions.patch` adapts the [upstream field
fix](https://github.com/z-galaxy/zbus/commit/89ab0aa37821aecc275c6e4d79ff9cd4bc3d857d)
and the 6.x handling of unknown flag bits to the 5.x API. The portal and
accessibility libraries still depend on 5.x. Keep the published version
and MIT licence. As with the other crates, omit the upstream `Cargo.lock`.

The 5.x decoder uses Serde and `zvariant`. It ignores unknown flag bits,
rejects field code zero and skips extension values without resolving file
descriptors. Known fields still go through the original type checks.
Run `cargo test --locked -p rex-gui --test dbus_header` to exercise the
portal's copy, including nested values and both byte orders.

`cargo deny` does not establish that a local source contains a registry
fix. Check [RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724),
review the patch and replay it against the pinned archive. The vendored
graph check requires the local 5.x crate and also permits the separate
registry release `zbus` 6.9.0. Remove the backport, graph exception and
notice pins once the dependencies use a fixed upstream release. Check
both Linux inventories and re-run the header tests before removing them.

## AT-SPI bridge

`vendor/accesskit_atspi_common` starts from the published 0.21.2 archive
(SHA-256 `49d8189d4f4ea662799d2ecfc5274643d6c00ae0537f3b117e59cb71674ebb0a`).
Exclude the standalone `Cargo.lock` and Cargo's `.cargo-ok` cache marker.
This release includes the disabled-state handling from AccessKit `6ee0558`.
Run `cargo test --locked -p accesskit_atspi_common@0.21.2`.

`accesskit_atspi_common-0.21.2-expanded.patch` reports an explicitly set
expanded property as Expandable and either Expanded or Collapsed, including
for non-tree disclosures. Keep it until independently verified redundant.
Its unit tests cover both tree items and buttons with all three property values.

## GPUI core

`vendor/gpui` starts from the published 0.3.0 crate without its standalone
`Cargo.lock`. The core patches are:

1. `gpui-0.3.0-finger-scroll-dispatch.patch` consumes the native
   finger marker before opening the app update and scopes it to that window
   input dispatch, before GPUI flushes deferred effects. It does not change the
   scroll event type. `cargo test --locked -p rex-gui stage::pointer::tests::finger_provenance`
   runs real GPUI listeners, including nested dispatch and deferred redispatch.
   Remove the core patch and path override when the locked GPUI delivers equivalent
   provenance without leaking it into either case.
2. `gpui-0.3.0-window-close-capability.patch` adds an optional platform
   capability for a client-drawn Close button without changing `WindowControls`
   or the application's close action. Remove it with the corresponding Linux
   patch when the locked GPUI reports that capability.
3. `gpui-0.3.0-source-notices.patch` adds modification notices and
   licence texts, and removes the Cargo targets and README entries for the
   omitted examples.
4. `gpui-0.3.0-file-drop-release.patch` exposes native file drop release
   and cleanup to element listeners without translating them to mouse motion.
   It exposes the release identity during the existing drop callback and adds
   modification notices to `src/interactive.rs` and `src/elements/div.rs`.
   Remove it with the matching Linux patch.
5. `gpui-0.3.0-original-text-example.patch` adds a modification notice
   and a replacement wrapping sample. Replay removes the old literal from
   the checksum-verified crate before applying the patch so the patch does
   not redistribute the borrowed prose. The new English prose is original
   rex-ox work under MIT; the surrounding example remains under Apache-2.0.
   The sample still exercises a long word, Chinese and Japanese text, and a
   plain-text URL. Apply after GPUI core entries 1–4.
6. `gpui-0.3.0-emoji-sprite-bounds.patch` draws emoji at their device
   bounds even when the atlas stores fewer pixels. Apply with the renderer's
   COLR patch. The `color_emoji` tests check both texture and sprite bounds.
7. `gpui-0.3.0-sync-open-window.patch` makes `App::open_window_sync`
   public and adds a modification notice to `src/app.rs`. `App::open_window`
   creates the window in a spawned task. `rex-gui` opens windows inside
   platform scopes such as the X11 activation timestamp, so it needs the
   window created before the call returns. Remove the patch when `rex-gui`
   opens windows asynchronously and keeps the activation checks passing.
8. `gpui-0.3.0-activation.patch` lets a window check support and submit a
   caller-provided token. Debug output redacts the startup token.
9. `gpui-0.3.0-last-resort-font.patch` asks the platform for any font that
   can draw text when a family and all of GPUI's fallback families are
   missing, instead of panicking. It adds a modification notice to
   `src/text_system.rs`. A font set that resolved before resolves the same
   way. Apply with renderer entry 15. Remove both when GPUI starts with only
   an unlisted family installed.
10. `gpui-0.3.0-missing-glyph-font.patch` lets an application supply one
    private face and a character filter before first layout. It exposes the
    private font ID so terminal paint can fit its icons without changing the
    grid. Apply with renderer entry 16.
11. `gpui-0.3.0-glyph-options.patch` lets one shaped line request glyph
    synthesis and binary coverage. Non-default options get a platform font
    ID before the layout cache lookup. Apply after core entry 10 and with
    renderer entry 17.
12. `gpui-0.3.0-file-copy.patch` lets a custom gesture hand file paths to a
    copy-only platform source. It ties the handoff to native press and motion
    dispatch and tracks the window and press through cleanup. It adds notices
    to `src/app/test_app.rs` and `src/platform/test/window.rs`. Apply after
    core entries 1–11. Run the `file_copy_requires_native_exit_and_matching_cleanup`
    GPUI test and `cargo test --locked -p rex-gui --bin rex-gui file_drag::`.
    Remove with Linux entries 39–40 when GPUI provides equivalent checks.

## Linux platform

Cargo builds the tracked `vendor/gpui_platform_linux` sources through
`[patch.crates-io]`. The baseline is the published 0.3.0 crate without its
standalone `Cargo.lock`. The patch series is:

1. `gpui_platform_linux-0.3.0-accesskit.patch`: align AccessKit with the patched AT-SPI bridge.
2. `gpui_platform_linux-0.3.0-activation.patch`: Wayland startup activation.
3. `gpui_platform_linux-0.3.0-keycode.patch`: physical key data and repeat tracking.
4. `gpui_platform_linux-0.3.0-x11-demand.patch`: wake X11 rendering on demand.
5. `gpui_platform_linux-0.3.0-startup-token.patch`: accept a Wayland startup token captured by the caller.
6. `gpui_platform_linux-0.3.0-x11-activation.patch`: carry an X11 input timestamp across an asynchronous window open and request focus once the window manager can show it, unless newer input supersedes it.
7. `gpui_platform_linux-0.3.0-atlas-stats.patch`: report per-window atlas counters on X11 and Wayland with the optional `atlas-stats` feature.
8. `gpui_platform_linux-0.3.0-x11-file-drop.patch`: use the XDND event position and a complete URI list for file drops, and dispatch drag motion only after GPUI has the file payload.
9. `gpui_platform_linux-0.3.0-wayland-file-drop.patch`: accept URI offers with the drag's enter serial and keep coordinates current while reading the paths.
   The included `uri_read_uses_the_latest_drag_position` unit test is not run
   by `cargo test --workspace` because `gpui_platform_linux` is not a workspace member.
10. `gpui_platform_linux-0.3.0-external-activation.patch`: submit an external
    token directly to a Wayland surface. This patch and the core activation
    patch match Diffz. The application chooses the target window and handles
    fallback. A submitted request can still leave focus elsewhere.
11. `gpui_platform_linux-0.3.0-altgr.patch`: report XKB LevelThree in key-down metadata on X11 and Wayland, and preserve the text it selects when Ctrl is held.
    The new unit tests in `src/linux/x11/client.rs` are not run by
    `cargo test --workspace` because `gpui_platform_linux` is not a workspace member.
12. `gpui_platform_linux-0.3.0-x11-min-size.patch`: convert logical window minimums to device pixels using the fixed scale of the X11 connection, without exceeding the GPU size limit.
13. `gpui_platform_linux-0.3.0-late-file-drop.patch`: retain released file drops until the URI list arrives, and reject stalled transfers on X11 and Wayland.
    The new Wayland unit tests in `src/linux/wayland/client.rs` are not run by
    `cargo test --workspace` because `gpui_platform_linux` is not a workspace member.
14. `gpui_platform_linux-0.3.0-x11-key-release.patch`: request XKB detectable auto-repeat so the server reports only real releases; preserve consecutive releases in the fallback for servers that do not support it.
15. `gpui_platform_linux-0.3.0-key-held.patch`: expose the current key-down's repeat flag to GPUI actions and keystroke interceptors, which get no raw key-down event.
16. `gpui_platform_linux-0.3.0-key-up-code.patch`: expose the XKB keycode and raw modifiers during nonmodifier release dispatch on X11 and Wayland without replacing key-down metadata.
17. `gpui_platform_linux-0.3.0-wayland-pane-clipboard.patch`: prefer supported images for pane paste on Wayland, request bytes only when the paste starts, bound the background read by size and time, and reject replaced selections. Ordinary clipboard and PRIMARY reads and X11 paste keep their existing behavior.
18. `gpui_platform_linux-0.3.0-x11-pane-clipboard.patch`: negotiate and read pane paste data off the X11 event thread, page image data within the size and time limits without staging a second copy of the tail, and discard reads from replaced owners.
    For the X11 integration tests, set `REX_TEST_PANE_X11_DISPLAY` and `XAUTHORITY` to a private lab's Xvfb display and authority file, then run `cargo test --locked -p gpui_platform_linux --lib pane_clipboard::tests::x11_ -- --ignored --nocapture` from the workspace root.
19. `gpui_platform_linux-0.3.0-reveal-result.patch`: let callers opt into receiving the result of a folder reveal on X11 and Wayland without changing the existing `reveal_path` behavior.
20. `gpui_platform_linux-0.3.0-pane-clipboard-properties.patch`: run Wayland's `read_bounded` loop with a scripted read closure and X11's `PropertyTransfer` loop with scripted property I/O. The fd adapter still polls and enforces its deadline; the X11 adapter still observes owner changes and takes the server grab for short tails. The tests use the repository's shared seed helper, so run them from the workspace root: `cargo test --locked -p gpui_platform_linux --lib pane_clipboard`.
21. `gpui_platform_linux-0.3.0-finger-scroll.patch`: expose Wayland finger provenance to synchronous `ScrollSource::Pointer` listeners and send one zero-delta end when the last raw axis stops. The patch starts from the Linux tree with entries 1–20 applied. `cargo test --locked -p gpui_platform_linux --lib` covers frame assembly and axis stops. Remove it when the locked GPUI reports equivalent finger provenance and lifecycle boundaries without changing wheel or pixel deltas, and the same checks pass.
22. `gpui_platform_linux-0.3.0-finger-scroll-boundaries.patch`: ignore zero-axis packets when deciding whether a finger stream is still active, and reset the stream when the pointer target is blocked by a modal or loses keyboard focus. Remember the blocked frame's source for wheel unit conversion without delivering its movement or advancing the gesture. Run `cargo test --locked -p gpui_platform_linux --lib wayland::scroll`. Remove this with the finger-scroll patch when the replacement passes the same boundary tests.
23. `gpui_platform_linux-0.3.0-finger-scroll-dispatch.patch`: mark native finger input for the GPUI core dispatch patch rather than keeping it set across the platform callback. Apply after the core patch and Linux entries 1–22. Remove it with the matching core patch.
24. `gpui_platform_linux-0.3.0-keyboard-preview.patch`: expose the focused window's Ctrl+Shift key-down candidates from the active XKB state. Apply after the finger-scroll dispatch patch. The preview excludes LevelThree and Compose-owned keys without changing live input state. Run `cargo test --locked -p gpui_platform_linux --lib keyboard_preview` to check layout mapping and Compose isolation.
25. `gpui_platform_linux-0.3.0-x11-finger-scroll.patch`: mark smooth scroll from X11 slave pointers that advertise at least two gesture or dependent-touch contacts. Devices with scroll axes alone and button-emulated motion keep ordinary pointer scrolling. Button-emulated scrolling interrupts a pending finger burst even on the same device. End a burst after 120 ms without scroll movement; this is an idle threshold, not a finger-lift signal. Track each XI2 master pointer's hovered window, reseed its scroll axes when a grab sends a leave, and read its paired modifiers at idle. Button-free motion confirms delivery when a grab ends over its own window without an enter. Preserve the deadline across restacks that do not change geometry. Apply after the core patch and Linux entries 1–24. Run `cargo test --locked -p gpui_platform_linux --lib` for the classifier, fractional deltas, idle deadline, emulated motion, ungrab and geometry checks. Remove this patch when the locked GPUI supplies equivalent provenance and boundaries without changing wheel deltas, and the same checks pass.
26. `gpui_platform_linux-0.3.0-bounded-text-pane-clipboard.patch`: bind text-only pane pastes to the original selection without requesting images. On X11, cap text before reading property data and after Latin-1 conversion. Wayland keeps its bounded pipe read. Ordinary clipboard and PRIMARY reads are unchanged. Run the `pane_clipboard` tests and the private Xvfb tests described in entry 18.
27. `gpui_platform_linux-0.3.0-x11-primary-text.patch`: request only text targets for X11 PRIMARY, retaining UTF-8 and Latin-1 `STRING` decoding. CLIPBOARD keeps its image priority. Apply after Linux entries 1–26. With the private Xvfb environment from entry 18, run `cargo test --locked -p gpui_platform_linux --lib x11_primary_requests_only_text -- --ignored`. Remove this patch when the locked GPUI can read PRIMARY text without requesting images and passes the same checks.
28. `gpui_platform_linux-0.3.0-remove-kde-blur.patch`: remove the legacy KDE Blur fallback so the release does not link bindings generated from the LGPL protocol XML. Keep Wayland's `ext-background-effect` support and leave opacity unchanged. Check both Linux release dependency graphs with `python3 -I -B scripts/test-linux-notices.py` and check the release GUI ELFs for `org_kde_kwin_blur` with `strings`. Apply after Linux entries 1–27. Drop when the locked GPUI no longer binds KDE Blur.
29. `gpui_platform_linux-0.3.0-focused-compose.patch`: let local XKB Compose affect input only when the current focus accepts text, on X11 and Wayland. On X11, a rejected press's repeats stay out of Compose until release. The server's keymap snapshot on focus return retains held keys and forgets releases outside the window. Apply after Linux entries 1–28. Run `cargo test --locked -p gpui_platform_linux --lib` for the native Compose tests. This does not change XIM or Wayland text-input protocol handling.
30. `gpui_platform_linux-0.3.0-open-uri-result.patch`: let callers receive the desktop URI handoff result on X11 and Wayland without changing the GPUI trait. Portal cancellation does not report failure. Apply after Linux entries 1–29. Remove when GPUI exposes an equivalent result and preserves Wayland activation.
31. `gpui_platform_linux-0.3.0-button-layout.patch`: report `None` when the desktop portal supplies no valid layout, so the app can keep its own fallback. Keep explicit empty and right-hand layouts distinct. Apply after Linux entries 1–30. Verify startup and live updates with a private settings portal on Wayland and X11. Remove this patch when the locked GPUI preserves the same distinction.
32. `gpui_platform_linux-0.3.0-live-window-buttons.patch`: subscribe before reading the portal layout so a change during startup is not lost. Add the modification notice to `src/linux/xdg_desktop_portal.rs`. A supplied layout with only unsupported names remains empty. On X11, track minimize, maximize and fullscreen in the window manager's allowed-actions property, including updates and removal. Apply after Linux entries 1–31. The private `tools/lab/titlebar_buttons.py` check covers these paths. Remove this patch when the locked GPUI passes the same checks.
33. `gpui_platform_linux-0.3.0-window-button-restrictions.patch`: honor the X11 allowed-actions hint for Close, without intercepting a window-manager close request. Interpret a single-field GNOME layout as leading and keep listening after malformed portal updates. Apply after Linux entries 1–32 and the core Close capability patch. `tools/lab/titlebar_buttons.py` covers each case. Remove these changes when the locked GPUI passes those checks.
34. `gpui_platform_linux-0.3.0-portal-layout-owner.patch`: subscribe before reading each settings portal owner's button layout and discard obsolete replies and signals. Keep the last layout while the portal has no owner. Report no preference when a new owner has no layout. Apply after Linux entries 1–33. Run `tools/lab/titlebar_followups.py --case restart` on X11 and Wayland. Remove this patch when the locked GPUI follows portal ownership and passes the same checks.
35. `gpui_platform_linux-0.3.0-x11-compose-held-key.patch`: remember when the focus rejects Compose on the initial press, even if its keysym does not start a sequence. A modifier change can give the same held key a Compose keysym. Apply after Linux entries 1–34. Remove when the locked GPUI passes the X11 `tools/lab/tab_menu_compose.py` check.
36. `gpui_platform_linux-0.3.0-file-drop-release.patch`: report the release position and identity before a delayed URI list arrives on X11 and Wayland. Keep the existing enter, motion, submit and exit events in order. Apply after Linux entries 1–35 and the matching GPUI core patch. Run `cargo test --locked -p gpui_platform_linux --lib`, `cargo test --locked -p rex-gui --bin rex-gui insert_file::`, and `tools/lab/file_drop.py` on X11 and native GNOME Wayland. Remove when GPUI exposes equivalent release and cancellation boundaries and passes those checks.
37. `gpui_platform_linux-0.3.0-startup-discovery.patch`: start Vulkan discovery after taking the Wayland startup environment and before loading fonts. Pass the result only to the initial display connection. Keep the compositor GPU hint on that connection's shared context for recovery from any window. Start the X11 renderer and window state with the transparent background Rex requests, so applying decorations does not build an unused opaque pipeline set. Apply after Linux entries 1–36 and renderer entry 14. Check the first frame, a second window and `tools/lab/renderer_startup.py` on X11 and Wayland. For the startup tests, add both `vendor/gpui_platform_linux` and `vendor/gpui_renderer_wgpu` to the scratch workspace described in renderer entry 6. Set `REX_TEST_X11_DISPLAY`, `DISPLAY` and `XAUTHORITY` to a private two-screen Xvfb lab with lavapipe and software GL. Run `cargo test -p gpui_platform_linux --features test-support --lib NAME -- --ignored` separately for `shared_renderer_adopts_context_across_x_screens`, `x11_startup_consumes_discovery` and `x11_startup_continues_to_gl`. These check both instance sources, recovery selection, first-window pipeline counts and GL fallback. Remove when GPUI overlaps discovery, retains the hint and uses the requested background from the start.
38. `gpui_platform_linux-0.3.0-defer-pointer-hide.patch` delays hiding the pointer by 16 ms when the same Wayland window has pointer and keyboard focus and its frame loop is parked. Active frames keep the immediate hide. On Mutter, an immediate hide can delay the first reply after pointer motion by a frame. New keys share one timer. Motion, focus changes and device removal cancel it. Apply after Linux entries 1–37. Run the first-key controls in the [lab guide](../docs/lab.md#compare-the-first-key-with-later-keys) and check pointer restoration. Remove when the upstream backend passes the same checks without this delay.
39. `gpui_platform_linux-0.3.0-wayland-file-copy.patch` offers complete URI lists with the copy action only. It checks the original Wayland surface and button press, rejects overlap and custom drag re-entry, and matches source callbacks by object and gesture. Cleanup bypasses modal input filtering. Apply after Linux entries 1–38 and core entry 12. Run `cargo test --locked -p gpui_platform_linux --lib wayland` for URI encoding, late events and modal cleanup. Remove with core entry 12 when the backend passes the same checks.
40. `gpui_platform_linux-0.3.0-x11-file-copy.patch` adds a copy-only XDND source for core entry 12. It checks the held XI2 pointer on a local display and uses a fresh `XdndSelection` owner per target visit. Only the accepting window or a helper on its X connection can request `text/uri-list` after release. The `res` feature of `x11rb` checks helper ownership. See [X11 limits](../docs/file-drag-export.md#x11-limits). Apply after Linux entries 1–39. Run `cargo test --locked -p gpui_platform_linux --lib file_copy` for pointer identity, copy acceptance, expiry, one-shot conversion and modal cleanup. Check outbound copies and `tools/lab/file_drop.py` on isolated X11. Remove with core entry 12 when GPUI passes the same checks.

## Renderer

Cargo also builds `vendor/gpui_renderer_wgpu` through `[patch.crates-io]`. Its
baseline is the published 0.3.0 crate without its standalone `Cargo.lock`.
The first three patches carry the changes from the
[renderer fork](https://github.com/zzwong/gpui-pre-wgpu/tree/6484ffb059a0dc81ff3e2d83bd48a0a09abae9f5),
which has no 0.3.0 revision. The patch series is:

1. `gpui_renderer_wgpu-0.3.0-vulkan-first.patch`: create the first GPU context
   with Vulkan alone on Linux and the BSDs, and initialise GL only when no
   Vulkan adapter can drive the surface. A hardware GL adapter still wins
   over a CPU Vulkan adapter.
2. `gpui_renderer_wgpu-0.3.0-variable-font-weight.patch`: shape and draw Linux
   text at the requested weight on a variable font's `wght` axis, with a
   separate font ID for each instanced weight.
3. `gpui_renderer_wgpu-0.3.0-instance-buffer.patch`: start the instance buffer at
   1 MiB instead of 2 MiB so a window-sized depth texture fits in the
   allocator's first block.
4. `gpui_renderer_wgpu-0.3.0-atlas-stats.patch`: count atlas lookups and actual
   queue writes, which aren't visible through `PlatformAtlas`.
   Nested workload guards use a depth counter. GPUI's window owns glyph
   reuse and consumes the atlas invalidation flag.
5. `gpui_renderer_wgpu-0.3.0-lazy-pipelines.patch`: prepare underline, color sprite,
   and subpixel sprite pipelines only for a frame that will use them. Keep path
   tiles eager and remove the unused WGPU surface pipeline. The renderer tests
   count builds and binds and read back pixels on Linux. To run them, add
   `vendor/gpui_renderer_wgpu` to the workspace members in a scratch checkout and run
   `cargo test -p gpui_renderer_wgpu --features test-support --lib -- --test-threads=1`.
   Run the tests serially because the renderers share a headless device. The
   crate's text tests also need these Zed fixtures in the workspace's `assets/fonts/`:
   `lilex/Lilex-Regular.ttf`, `lilex/Lilex-Bold.ttf`, and
   `ibm-plex-sans/IBMPlexSans-Regular.ttf`.
6. `gpui_renderer_wgpu-0.3.0-concurrent-startup-pipelines.patch`: build the five
   required pipelines in three scoped lanes for the first qualifying Linux
   window on Vulkan RADV with at least four available logical CPUs. Leave
   later windows, pipeline rebuilds, device recovery, and headless rendering
   serial. The policy and grouped-builder tests run with the vendored renderer
   tests above.
7. `gpui_renderer_wgpu-0.3.0-ui-font-fallback.patch`: keep IBM Plex Sans when
   installed. Otherwise, resolve the Linux UI alias to a sans-serif family
   from Fontconfig's `sans-serif` order that can draw weight 400 for regular
   text and a heavier face for semibold and bold. Check both static faces
   and variable weight axes. Explicit font requests and per-glyph fallback
   are unchanged. Apply after renderer entries 1–6. Run
   `cargo test --locked -p rex-gui --test ui_font_fallback` with `fc-match`
   and `fc-pattern` on `PATH`. The tests swap the alias order and skip both
   regular-only and thin-and-bold families. Remove the patch when GPUI
   preserves UI weights without Plex and passes the same checks.
8. `gpui_renderer_wgpu-0.3.0-srgb-transfer.patch`: replace the omitted shader
   implementation with the IEC 61966-2-1 transfer equations; retain the Oklab
   reference implementation under MIT with its notice. Run the `srgb_transfer`
   renderer test in a scratch workspace as above. It dispatches the real
   shader on a headless GPU and compares scalar and RGB results with the
   baseline equations, including at and around both breakpoints.
9. `gpui_renderer_wgpu-0.3.0-ui-bold-weight.patch`: prefer a sans-serif fallback
    that resolves Bold to weight 700 over an earlier family that only offers
    another heavy weight. Rank with `fc-match --all`, but consider only families
    in the `fc-pattern -c` sans-serif expansion or the built-in list, ignoring
    case and whitespace when comparing family names. Keep the first qualifying
    sans-serif if none can draw Bold. Restore the preferred UI family when GPUI
    registers it; previous layouts keep their font IDs. Apply after renderer
    entries 1–8. The `ui_font_fallback` tests cover lowercase spaced aliases and
    check that serif and monospace Bold do not displace a semibold-only sans-serif.
    Remove this patch when the locked renderer passes those tests without it.
10. `gpui_renderer_wgpu-0.3.0-shared-pipelines.patch`: reuse explicit layouts and
    drawing pipelines across compatible targets on the same device generation.
    Surfaces, texture and buffer bindings, and atlas contents stay with each
    renderer. Weak cache entries let the last compatible renderer release the
    set. Optional pipelines are built on first use, and first-window RADV
    construction keeps its existing policy. Apply after renderer entries 1–9.
    Run the renderer tests serially as above. Remove the patch when the renderer
    shares compatible pipelines without extending their lifetime or reusing them
    after device recovery.
11. `gpui_renderer_wgpu-0.3.0-fallback-weight.patch`: draw Linux fallback glyphs at
    the weight used to shape them. Try faces that cover the cluster in the
    listed families before using system fallback. Clamp the requested weight
    to the selected variable face's range, or use the nominal weight for a
    static face. Keep nearby primary glyphs unchanged. Apply after renderer
    entries 1–10. Run
    `cargo test --locked -p rex-gui --test variable_font`. Remove this patch
    when the locked renderer passes the same checks for listed and automatic
    fallbacks without it.
12. `gpui_renderer_wgpu-0.3.0-colrv1-emoji.patch`: draw supported COLR and bitmap
    glyphs into the existing color atlas on Linux. Bound the paint graph,
    outlines, bitmap decoder and tile size before rendering. Use a bounded
    texture without shrinking the sprite if device-scale paint exceeds the
    budget. Keep monochrome PostScript text on the Swash outline path, even
    when its face has color tables. Keep the listed family order and shape
    each candidate in its exact face and weight.
    Apply after `gpui_renderer_wgpu-0.3.0-fallback-weight.patch`. Run
    `cargo test --locked -p rex-gui --test color_emoji --test variable_font`
    with the original font fixtures and `scripts/check.sh atlas` for the
    color atlas check. Check the same rows on X11 and Wayland, including a
    scale change with a large flag glyph. Remove when the locked GPUI passes
    these checks and keeps glyphs visible across display scales.
13. `gpui_renderer_wgpu-0.3.0-startup-discovery.patch`: let the first window take a
    Vulkan instance and its adapters from a worker. Supply the display handle
    with each surface only if the instance has none. Keep adapter ordering,
    device creation, surface checks and GL fallback on the window thread.
    A failed discovery worker skips Vulkan. Driver calls cannot be safely
    cancelled, so the window thread still waits for a stalled driver.
    Collect both Fontconfig queries concurrently with a shared 250 ms
    startup budget. Workers start cleanup at 225 ms and reap their own
    helpers even if cleanup outlasts the window thread's deadline.
    Keep completed results and the existing built-in family and weight rules.
    Apply after renderer entries 1–12. Run the serial renderer tests above and
    `cargo test --locked -p rex-gui --test ui_font_fallback`. Remove with the
    matching Linux patch when GPUI supports display-independent discovery and
    resolves fallback fonts without serial helper launches.
15. `gpui_renderer_wgpu-0.3.0-last-resort-font.patch`: answer GPUI core entry 9
    on Linux with the UI fallback, or else with an installed family that can
    draw text. Upright, regular-weight and proportional faces come first, and
    ties go by family name. Let a caller choose the Fontconfig startup budget;
    the default stays at 250 ms. Apply after renderer entries 1–14. Run
    `cargo test --locked -p rex-gui --test ui_font_fallback`, which sets a
    longer budget so a busy machine does not change the chosen font. Remove
    with GPUI core entry 9.
16. `gpui_renderer_wgpu-0.3.0-missing-glyph-font.patch` parses the private
    face only on an eligible missing character and keeps it out of the
    ordinary font database. It fills unresolved glyphs after installed,
    listed and emoji fallback and keeps the original vertical metrics.
    Apply after renderer entry 15 and GPUI core entry 10. Run
    `cargo test --locked -p rex-gui --bin rex-gui terminal_icons::tests`.
    Remove both patches when GPUI offers an equivalent private fallback.
17. `gpui_renderer_wgpu-0.3.0-glyph-options.patch` resolves missing styles
    per Linux face after fallback and variable weight selection. It keys
    raster bounds and atlas tiles by the effective mask, and keeps native
    ink, color emoji and private icons on their original IDs. Apply after
    renderer entry 16 and GPUI core entry 11. Run
    `cargo test --locked -p rex-gui --test variable_font --test color_emoji`
    and `cargo test --locked -p rex-gui --bin rex-gui`. Remove both patches
    when GPUI supports per-line synthesis and aliased text with the same
    fallback and cache behavior.

The `gpui-base` fork stops caret timers in inactive windows and reports
disabled and read-only states on the editor's accessibility node. The frame
delegates text semantics to the editor. The fork is pinned by revision in
`Cargo.toml`. The client sets the idle timeout through the published theme API.

To regenerate a Linux patch, compare the edited vendor sources against that
patch's baseline, with paths rooted at `vendor/gpui_platform_linux/`. On the
baseline tree, `git apply --check <patch>` should succeed, and applying the
patches in order should reproduce the tracked sources. For a follow-up patch,
use the existing patched tree as the incremental baseline rather than
recording previous changes again.

## libghostty-vt

No published `ghostty-vt` release wraps libghostty-vt 1.1.0, so Cargo
builds `vendor/ghostty-vt-sys` and `vendor/ghostty-vt` through
`[patch.crates-io]`. Both start from the published
`0.9.0+ghostty-vt.1.0.1` archives without their standalone `Cargo.lock`
(SHA-256 `c76694a0234d400d12615c0c6ee95977437b42621ac431ad4e2102ec98ce9f66`
for `ghostty-vt-sys` and
`5f231031b00f8d9ccc373eb692877f4ac1df715daac4fc7784019cfd12fa4fcf` for
`ghostty-vt`). The patches are:

1. `ghostty-vt-sys-0.9.0-libghostty-vt-1.1.0.patch` points `GHOSTTY.lock`
   at the `vt-1.1.0` release (commit
   `58deb5fb92503433c9da25047f9e7932b0ef1a2c`) and sets the crate version
   to `0.9.0+ghostty-vt.1.1.0`, which the build script requires to match
   the lock. The source tarball's SHA-256 is
   `e6bc7f1299b57c74c61fbf8d8a05cc102974d0a848731dae568bb7a362eee570` and
   the dependency tarball's is
   `a4165a3ad16193a0740eb77d1b1379d43cfd90f42d42a89bf74ce21794eb5ac8`. The
   build script still checks both before it runs Zig. The lock's digests
   match the release's `SHA256SUMS`. The minisign signatures of
   `SHA256SUMS`, the source tarball and the dependency tarball verify with
   the Ghostty release key.
2. `ghostty-vt-0.9.0-libghostty-vt-1.1.0.patch` sets the safe crate's
   version to `0.9.0+ghostty-vt.1.1.0`. Its build script requires the same
   build metadata as `ghostty-vt-sys`.
3. `ghostty-vt-0.9.0-omit-shell-integration.patch` removes the module export
   and updates the crate docs and licence summary. Replay omits
   `resources/shell-integration/` and `src/shell_integration.rs` before
   patching so the patch does not copy the scripts. Replay requires all
   seven scripts and the module at their expected paths in the pinned
   archive. Neither client uses them. The Kitty-derived bash and zsh
   scripts use GPL-3.0-or-later, and `bash-preexec.sh` has separate terms.
   Keep Ghostty's MIT-licensed terminfo source and compiled entries.
4. `ghostty-vt-sys-0.9.0-submodule-watch.patch` watches the Git metadata
   only when the submodule exists. Cargo treats a missing input as changed
   on every build. The lock file and the linked archive remain inputs.

`src/bindings.rs` and the rest of the safe API match the 1.0.1 crates.
libghostty-vt 1.1.0 is ABI compatible with 1.0, so the existing bindings
link against it. They do not declare the functions and data keys that 1.1.0
adds. Both clients' tests run against the 1.1.0 library:
`cargo test --locked --workspace`. The build cache keys a vendored
`ghostty-vt-sys` by its files, so a library built for the published 1.0.1
crate is never reused for this one. Remove both trees and patches when a
published `ghostty-vt` release wraps 1.1.0 or later.

The build script looks for a `third_party/ghostty` source tree two
directories above the crate, which is now the root of this checkout. If that
directory existed, the build would use it ahead of the checked tarball,
without a SHA-256 check and outside the build cache key. Keep it absent.
