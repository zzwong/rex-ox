# Window transparency and desktop appearance

Defer a desktop-following transparency setting. Keep **Window opacity**
as the per-window control, with an opaque default. The background-only
prototype passes the visual checks below, but there is no desktop
preference to follow and no reliable way to judge contrast against the
desktop behind the window.

## What exists today

**Settings > Interface > Panes** holds the controls. Under **Inactive
Panes**, **Content opacity** and **Surface opacity** set 0% to 100% in
steps of 5, defaulting to 70%. They change unfocused panes only.
**Content opacity** fades text inks toward the pane surface. **Surface
opacity** mixes the pane background toward the theme's chrome color and
adds a translucent veil. **Fade panes for inactive windows** applies the
same fade to every pane while their window is in the background. Focus
changes are springs unless motion is off. When the window is
translucent, the shared fade veil also changes how much of the desktop
shows through an inactive pane.

**Window opacity** is under **More** on the same page. It takes 30% to
100% in 10% UI steps and defaults to 100%; its description is
"Translucent window chrome over your desktop." It sets
`Settings.opacity` and affects the main workspace only:

- The root window background, transient toolbar rows and the folding
  toolbar draw their chrome color with that alpha.
- Tiled pane paper uses `Paper::Surface` at that alpha. This covers the
  default terminal background, padding and the opaque header backdrop.
- Tile edges and the header's contrast backdrop use the same value.
- Explicit cell backgrounds (`Paper::Cell`), text, cursor, selection
  tint, inline images, menus, palettes and floating cards stay at their
  own opacity. Floating cards force 1.0.
- Separate pane windows paint a solid root background. Settings, About
  and Diagnostics use their own opaque roots.
- **Quick Terminal Window > Transparency** follows **Window opacity**
  by default. You can override it for Quick Terminal alone or choose
  **Inherit** to follow the workspace again.

Two effects are easy to miss. The root chrome fill and the pane paper
are separate alpha layers in the same window surface, so their alphas
compound: at 85% the pane background is about 97.75% opaque, and at 70%
it is about 91% opaque. The window's client-side drop shadow is painted
behind the root content, so it also shows through translucency on
Wayland. On X11 the window surface is always created with a 32-bit
visual for client-side shadows. The app does not check for a compositing
manager before applying the setting. On bare Xvfb, **Window opacity** at
70% darkened the pane background from `#17140f` to `#13110c`.

`crates/gui/src/desktop_theme.rs` follows the local Ghostty palette.
One watcher resolves `ghostty/config.ghostty`, then `ghostty/config`,
under the config directory, with `config-file` includes and the Ghostty
theme folders. It watches the resolved files, symlinks and nearest
existing parent directories. A 150 ms quiet period and one-second burst
limit coalesce writes. Invalid or missing sources keep the last valid
light/dark pair and produce one notice; a fresh start without a valid
source uses Paper and Kiln. All windows, including Settings, update
without saving the followed colors. The active terminal defaults are
sent once per eligible attached block. Auto color scheme uses the
window's system appearance; **Reduced Motion** and **High Contrast**
come separately from the desktop portal settings and GNOME's
`org.gnome.desktop.a11y.interface reduced-motion` and
`org.gnome.desktop.interface enable-animations` keys.

## The background-only prototype

The prototype is in [the patch](lab-window-transparency.patch). It adds
`crates/gui/src/background_opacity.rs` and changes chrome, pane paper,
selection and the client frame. It is enabled only by the lab variable
`REX_LAB_BACKGROUND_OPACITY`, a whole percentage from 1 to 100. With
the variable unset, defaults and **Window opacity** behavior are
unchanged. It never writes `settings.json`.

On Wayland the switch applies directly. On X11
`background_opacity::install` checks whether a window manager owns the
`_NET_WM_CM_<screen>` selection. Without one it prints a fallback
message and keeps the window opaque. The check runs once at startup, so
a compositor that starts later does not change the window.

The main workspace paints one translucent root background in the
terminal background color. Tiled pane paper with `Paper::Surface` is
not painted again, so the desktop shows at the requested alpha instead
of two stacked layers. Explicit cell backgrounds stay opaque. Text,
cursor, inline images, menus, palettes and floating cards keep their
normal fills. Separate pane windows and floating cards force opaque
pane paper and a solid root. When the window background is translucent,
a theme-tinted selection is painted with the composited opaque color it
would have over opaque paper, so its highlight does not let the desktop
through; the selection text stays at full opacity. The lab switch also
skips the client-side window drop shadow because the shadow behind
translucent content darkened the whole window on Wayland. X11 has no
blur path here; `WindowBackgroundAppearance::Blurred` only uses
Wayland's `ext-background-effect`, and the legacy KDE blur path is not
built.

## Visual checks

Three isolated labs ran on Fedora 44, Linux 7.2.13, with Rex Server
1.0.1 at r31, a release `rex-gui` 1.6.0 build with `terminal-bench`, and
software Vulkan (lavapipe). Two were 1800×1000 Xvfb displays: one with
a private X11 compositing manager that owns `_NET_WM_CM_S0` and paints
the synthetic wallpaper (a minimal compositor in scratch), and one bare
Xvfb with no compositor. The third was headless GNOME Shell 50.6 on
Wayland at 1800×1000. The X11 composites had no window manager or
client-side frame shadow. Every lab used the Kiln dark theme, motion
off, and a fresh synthetic terminal session with rows of `M`, a 12×6
cell kitty image with four solid quadrants, and a block cursor.

The synthetic wallpaper was a 1800×1000 grid of bright cream, yellow,
blue, pink, green and lavender blocks with white stripes for **light**,
and dark navy, charcoal, purple, teal and brown blocks with blue stripes
for **dark**. Each pair reset the session and launched a fresh GUI.
Pixels came from full-screen captures: for each of 216 text cells the
most common cell color was the background and the farthest-contrast
pixel was the glyph core. Ratios use WCAG relative luminance.

| Backend | Opacity | Wallpaper | Text contrast, median (range) | Background sample |
| --- | ---: | --- | ---: | --- |
| X11 compositor | 100% | light | 13.883 | `#17140f` |
| X11 compositor | 100% | dark | 13.883 | `#17140f` |
| X11 compositor | 85% | light | 9.613 (8.947–9.757) | `#363128` |
| X11 compositor | 85% | dark | 13.467 (13.156–13.861) | `#181615` |
| X11 compositor | 70% | light | 6.036 (5.170–6.112) | `#565042` |
| X11 compositor | 70% | dark | 12.941 (12.414–13.812) | `#18191a` |
| X11, no compositor | 100%, 85%, 70% | both | 13.883 (opaque fallback) | `#17140f` |
| Wayland | 100% | light | 13.883 | `#17140f` |
| Wayland | 100% | dark | 13.883 | `#17140f` |
| Wayland | 85% | light | 9.613 (8.947–9.724) | `#373128` |
| Wayland | 85% | dark | 13.467 (13.156–13.699) | `#181615` |
| Wayland | 70% | light | 6.036 (5.170–6.112) | `#565042` |
| Wayland | 70% | dark | 12.941 (12.414–13.515) | `#18191a` |

All 216 samples per cell run stayed above 4.5:1. The minimum fell from
13.883 at 100% to 8.947 at 85% and 5.170 at 70% over the light
wallpaper. Dark wallpaper stayed above 12.4:1 because the dark theme's
light foreground has more contrast against it. The cursor block measured
10.415:1 at 100%, 6.712–7.161:1 at 85% over light, and 3.842–4.399:1
at 70% over light; cursor pixels were the exact theme color `#ffb454`
(148 pixels) in every capture. Theme-tinted selection text measured
6.909–6.940:1, and its opaque highlight was `#5c4424` at 100% on X11;
Wayland at 100% over the dark wallpaper measured `#5d4424`, as did both
backends below 100%. Only the default terminal foreground was measured;
muted and faint palette colors and inactive-pane opacities were not.

| Feature | X11 compositor | X11 no compositor | Wayland |
| --- | --- | --- | --- |
| Selection changed pixels | 1756 in every run | 1756 in every run | 1756 in 5 of 6 runs; 0 at 100% light |
| Cursor exact `#ffb454` pixels | 148 every run | 148 every run | 148 every run |
| Image exact quadrant pixels each | 2773 every run | 2773 every run | 2773 every run |
| Menu exact `#221e18` pixels | 104542 (84.2%) | 104542 (84.2%) | 104558 (84.2%) |
| Palette exact expected color pixels | 200991 (27.8%) | 200991 (27.8%) | 200991 (28.8%) |
| Floating card exact `#17140f` pixels | 419773 (91.6%) | 419773 (91.6%) | 379535 (91.0%) |
| Separate pane background samples | 6 of 6 `#17140f` | 6 of 6 `#17140f` | 6 of 6 `#17140f` |

The one Wayland 100% light selection drag did not register; the same
binary selected correctly on that theme and wallpaper at 85% and 70%,
and on dark at 100%. Menu, palette, floating pane and separate pane
exact colors did not change at 100%, 85% or 70% or between wallpapers.
The X11 fallback kept all pane backgrounds `#17140f` and all text
at 13.883:1 at 70%, so the window stayed opaque.

Defaults stayed opaque. The main binary with no switch and the
prototype with `REX_LAB_BACKGROUND_OPACITY` unset both produced pane
background `#17140f`, 13.883:1 text contrast, selection `#5c4424` and
the same feature counts. For comparison, the main binary with
**Window opacity** 85% on the same X11 compositor produced pane
background `#1b1812` over light wallpaper (contrast 13.345:1), and at
70% on bare Xvfb produced `#13110c` (no opaque fallback).

**Reduced Motion**: on Wayland with 70% background opacity and
`org.gnome.desktop.a11y.interface reduced-motion` set to `reduce`,
setting `org.gnome.desktop.interface enable-animations` to `false`
stopped motion: two captures 1.1 s apart differed in 0 pixels, the
cursor stayed visible in both, and the pane background stayed `#565042`
with the wallpaper visible. The control with `no-preference` and
animations enabled differed in 1580 pixels (cursor changed between
hidden and visible). The reduced-motion key alone, with animations
enabled, still blinked in this lab even though `gsettings get` returned
`'reduce'` for both the setter and the GUI profile. The cause was not
isolated; the private session bus may have activated a portal that
reported a default appearance. A private Settings portal returning
reduced motion was not completed. The prototype adds no motion; the
GNOME animations key stopped all motion at 70% opacity.

## Redraws and switching cost

The comparison ran 10 baseline/candidate pairs for each case on one
1400×900 Xvfb display with lavapipe, Rex Server 1.0.1 at r31, and the
release `terminal-bench` builds. The prototype wrapper exported
`REX_LAB_BACKGROUND_OPACITY=85`. Each pair used the same seeded session
content and reversed the run order on even repetitions. `idle` used
natural motion and measured stage paints over 8 s; tab and session
switches used motion off, timed 10 sidebar clicks per trial, and
reported the median of 10 run medians. Values are milliseconds or
redraws per second, median (minimum–maximum) across 10 runs per client.

| Measurement | `main` | Prototype at 85% |
| --- | ---: | ---: |
| Idle redraws/s | 2.0 (2.0–2.0) | 2.0 (2.0–2.0) |
| Idle frames per 8 s run | 16 (16–16) | 16 (16–16) |
| Idle GUI CPU, % | 6.0 (5.01–7.0) | 6.0 (5.0–6.5) |
| Tab switch, run median | 17.05 (16.999–17.192) | 17.065 (16.986–17.237) |
| Session switch, run median | 17.589 (17.361–17.822) | 17.607 (17.521–17.975) |

All 100 tab-switch samples per client pooled at 17.05 ms (16.733–17.599)
for `main` and 17.052 ms (16.826–18.299) for the prototype. All 100
session-switch samples pooled at 17.577 ms (17.262–18.641) and 17.619 ms
(3.974–20.008); the prototype's 3.974 ms sample was one cached paint
before the destination's final marker. The stock session-switch driver
timed out on the cached sidebar row IDs in this checkout, so a scratch
wrapper matched the same row by its trailing window ID. The idle rate is
the cursor blink, not a background redraw; the prototype added no
frames.

## Palette watcher limits and desktop preferences

The Ghostty palette watcher follows only color configuration. It does
not read the desktop wallpaper, compositor blur, transparency
preferences, image-based theme files or a desktop theme manager's own
state. It reads Ghostty `config-file` includes, not arbitrary shell or
template commands. Large catalogues, procfs magic links and bind mounts
over special files are unsupported. Invalid or missing sources keep the
last valid pair, so a desktop changing both its wallpaper and an
unsupported palette source leaves the app on stale colors. The watcher
debounces changes and watches the local filesystem once for all
windows; switching tabs, sessions or Rex hosts keeps the local desktop
palette. It has no notion of whether the wallpaper behind a translucent
window is light or dark, so it cannot choose a contrast-safe background
opacity.

Desktop preferences and per-window state stay separate. Existing
desktop values arrive from `org.freedesktop.appearance` or GNOME
settings and live in app globals (`SystemMotion`, `SystemContrast`,
`DesktopTheme`), not in `settings.json` or a window record.
`Settings.opacity` and the inactive-pane opacities are per-profile,
per-window paint settings. The prototype's switch is process-local lab
state and is never saved. A shipped desktop-following setting would
need a named desktop source and precedence rules; it should not
overwrite a user's **Window opacity** or store a desktop request in the
window state. There is currently no desktop appearance key for
transparency: the portal exposes only the appearance settings the app
already reads.

## Decision

Defer a shipped desktop-following transparency setting. The prototype
shows that background-only opacity can keep text, selection, cursor,
images, menus, palettes, floating panes and separate pane windows
readable and opaque, fall back to opaque on X11 without a compositor,
and keep redraw and switch cost close to `main`. The missing piece is a
desktop preference and contrast model: the palette watcher follows
Ghostty colors only, wallpapers vary behind the window, and the portal
has no transparency preference to follow. Keep **Window opacity** and
its opaque default as the only user control. If the manual control is
revisited separately, its stacked alpha layers and missing X11
compositor fallback need their own change and tests.

## What would change the decision

Revisit if the desktop portal or a Linux desktop defines a transparency
preference with clear precedence over per-window settings, or if a
manually applied background-only fix to **Window opacity** is wanted
without desktop following. That change would also need a Wayland shadow
solution, compositor-aware X11 fallback after startup, and contrast
checks over moves, resizes, inactive panes, muted and faint palette
colors, and more themes and wallpapers on physical displays.

## Repeat the comparison

Apply [the patch](lab-window-transparency.patch) in a disposable
checkout of `800954b8`. Leave the source tree unchanged when done. Run
the prototype only in isolated labs through `tools/lab/lab.py`, with
`REX_LAB_BACKGROUND_OPACITY=100`, `85` or `70` in the GUI environment.
Vary the wallpaper behind the window: a private X11 compositing manager
for X11, and a private desktop background for GNOME. Set
`org.gnome.desktop.interface enable-animations` to `false` in the GUI
profile to check Reduced Motion in the absence of a portal fixture, or
provide a private Settings portal that reports the portal appearance
values.
Capture the screen and measure cell background and glyph pixels, menu,
palette, floating-card and presenter pixels, and the kitty image
quadrants as described above. Compare the prototype with `main` using
the release `terminal-bench` builds and the commands in
[the lab guide](lab.md#terminal-benchmark):

```sh
tools/lab/terminal_bench.py --rex /path/to/rex \
    --bin /path/to/main/rex-gui \
    --compare /path/to/opacity-wrapper/rex-gui \
    --backend x11 --only idle,tab-switch,session-switch \
    --repeat 10 --out /path/to/new-report
```

The wrapper exports `REX_LAB_BACKGROUND_OPACITY=85` before executing
the prototype binary. Use the same server, display size, renderer,
motion and workload on both sides. For session-switch, match a cached
sidebar row by its trailing window ID when the stock matcher waits only
for `w:` rows. The prototype has no extra source outside the patch; the
lab helper scripts and compositor used for the numbers above were
scratch fixtures, not shipped tools.

## Limits

X11 was tested on bare Xvfb and with a minimal scratch compositing
manager that has no window manager or client-side frame shadow. A real
X11 desktop compositor and window manager could differ, especially
around shadows and transparency. Wayland ran on headless GNOME Shell
50.6 with lavapipe, not a physical monitor. Only the built-in Kiln dark
theme and two flat synthetic wallpapers were measured; muted and faint
colors, inactive panes, light themes, blur and live wallpaper changes
were not. The X11 compositor check tests selection ownership once at
startup. The reduced-motion check used GNOME's animations key; the
reduced-motion key alone still animated in the lab and a private portal
fixture was not completed.
All performance numbers came from one Xvfb display with lavapipe, and
no Wayland performance run was made.

With `REX_LAB_BACKGROUND_OPACITY` below 100, the prototype paints one
root fill in the theme background color and skips each pane's own
default background (`Paper::Surface`). A program that changes its
pane's default background with OSC 11 therefore shows the theme color
through the translucency, not its own. The opaque selection is mixed
over the pane's own background, so in that case the selection and the
area under it do not match. Skipping that background also drops the
part of **Surface opacity** fading beyond the shared veil when
**Surface opacity** is below **Content opacity**; nothing is lost at
the 70/70 defaults.

The prototype removes the window drop shadow while active, which is a
visible change at the edges.
