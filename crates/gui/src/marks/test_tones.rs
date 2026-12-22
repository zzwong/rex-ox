//! Checks that text and icons in a theme's accent or danger color read on what is painted under them.

use std::{collections::HashSet, rc::Rc};

use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context, Hsla, IntoElement, MouseMoveEvent, ParentElement,
    Pixels, PlatformInput, Point, Quad, Render, Styled, Window, WindowHandle, WindowingModes, div, point, px, size,
};

use super::test_scene::{PaintedScene, SceneProbe};
use crate::{
    contrast,
    theme::{Theme, color},
};

/// Grays, with an accent and a danger color, the only colors in it, too close to the surfaces to read as text.
pub(crate) fn faint_tones(dark: bool) -> Theme {
    let gray = |rgb: u32| {
        let [r, g, b] = [16, 8, 0].map(|shift| rgb >> shift & 0xff);
        (r * 54 + g * 183 + b * 19) / 256 * 0x01_01_01
    };
    let base = if dark { Theme::kiln() } else { Theme::paper() };
    let [accent, danger] = if dark { [0x2c4a70, 0x702c2c] } else { [0x8cb4e6, 0xe69a9a] };
    Theme {
        name: "Faint".into(),
        fg: gray(base.fg),
        bg: gray(base.bg),
        cursor: gray(base.cursor),
        cursor_text: gray(base.cursor_text),
        ansi: base.ansi.map(gray),
        chrome: gray(base.chrome),
        raised: gray(base.raised),
        text: gray(base.text),
        muted: gray(base.muted),
        faint: gray(base.faint),
        accent,
        danger,
        ok: gray(base.ok),
        selection: gray(base.selection),
        selection_text: gray(base.selection_text),
        ..base
    }
}

fn rgb(ink: Hsla) -> u32 {
    u32::from(ink.to_rgb()) >> 8
}

/// Mixing a tone with a gray keeps its hue.
fn is_toned(ink: Hsla) -> bool {
    let hue = |ink: Hsla| ink.h * 360.0;
    let theme = faint_tones(false);
    let channels = [16, 8, 0].map(|shift| rgb(ink) >> shift & 0xff);
    let colored = channels.iter().max().unwrap() - channels.iter().min().unwrap() > 12;
    let near = |tone: u32| {
        let apart = (hue(ink) - hue(color(tone))).abs();
        apart.min(360.0 - apart) < 12.0
    };
    ink.a > 0.01 && colored && [theme.accent, theme.danger].into_iter().any(near)
}

/// How many toned glyphs `scene` shows, after checking each at 4.5:1.
fn toned_glyphs(scene: &PaintedScene, ground: u32) -> usize {
    let toned = scene
        .glyphs
        .iter()
        .filter(|glyph| is_toned(glyph.color) && glyph.content_mask.bounds.contains(&glyph.bounds.center()));
    toned
        .inspect(|glyph| {
            let at = glyph.bounds.center();
            let fills = |over: bool| {
                let here = move |quad: &&Quad| {
                    let shown = quad.bounds.contains(&at) && quad.content_mask.bounds.contains(&at);
                    shown && (quad.order > glyph.order) == over
                };
                scene.quads.iter().filter(here).filter_map(|quad| quad.background.as_solid())
            };
            let blend = |under, fill: Hsla| contrast::mix(under, rgb(fill), fill.a);
            let under = fills(false).fold(ground, blend);
            let ink = blend(under, glyph.color);
            // A veil tints the glyph too. Black dims the window behind a modal, which is not there to be read.
            let veils = fills(true).take_while(|fill| fill.a < 0.99 && rgb(*fill) != 0);
            let [ink, under] = veils.fold([ink, under], |seen, veil| seen.map(|part| blend(part, veil)));
            let ratio = contrast::ratio(ink, under);
            assert!(ratio >= 4.5, "#{ink:06x} on #{under:06x} is {ratio:.2} at {at:?}");
        })
        .count()
}

type BuildSwatches = dyn Fn(&mut Window, &mut App) -> Vec<AnyElement>;

struct Swatches {
    ground: u32,
    build: Rc<BuildSwatches>,
}

impl Render for Swatches {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = (self.build.clone())(window, cx);
        let rows = rows.into_iter().map(|row| div().flex().child(row));
        div()
            .size_full()
            .bg(color(self.ground))
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .text_size(px(13.0))
            .children(rows)
    }
}

pub(crate) struct ToneProbe {
    probe: SceneProbe,
    pub app: gpui_kit::HeadlessAppContext,
}

impl ToneProbe {
    pub(crate) fn new() -> Self {
        let probe = SceneProbe::default();
        let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
        let mut app = probe.app_with_text_system(platform.text_system());
        app.update(gpui_kit::init);
        Self { probe, app }
    }

    pub(crate) fn open<V: Render + 'static>(
        &mut self,
        [width, height]: [f32; 2],
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V,
    ) -> WindowHandle<V> {
        let window = self
            .app
            .open_window(size(px(width), px(height)), |window, cx| cx.new(|cx| build(window, cx)))
            .expect("test window");
        self.app.update_window(window.into(), |_, window, _| window.activate_window()).unwrap();
        self.app.run_until_parked();
        window
    }

    fn scene(&mut self, window: AnyWindowHandle) -> PaintedScene {
        let probe = self.probe.clone();
        self.app
            .update_window(window, |_, window, cx| {
                window.draw(cx).clear(cx);
                probe.capture(window)
            })
            .unwrap()
    }

    /// Draws `window` and checks its toned glyphs. Returns how many there are.
    pub(crate) fn check(&mut self, window: impl Into<AnyWindowHandle>, ground: u32) -> usize {
        toned_glyphs(&self.scene(window.into()), ground)
    }

    pub(crate) fn point_at(&mut self, window: impl Into<AnyWindowHandle>, position: Point<Pixels>) {
        self.app
            .update_window(window.into(), |_, window, cx| {
                let moved = MouseMoveEvent { position, ..Default::default() };
                window.dispatch_event(PlatformInput::MouseMove(moved), cx);
            })
            .unwrap();
    }

    /// Checks `window` with the pointer at each step across `area`. Returns the most toned glyphs seen at once.
    pub(crate) fn sweep(
        &mut self,
        window: impl Into<AnyWindowHandle>,
        area: Bounds<Pixels>,
        step: Pixels,
        ground: u32,
    ) -> usize {
        let window = window.into();
        let (columns, rows) = (area.size.width / step, area.size.height / step);
        let mut most = 0;
        for row in 0..=rows as usize {
            for column in 0..=columns as usize {
                self.point_at(window, area.origin + point(step * column as f32, step * row as f32));
                most = most.max(self.check(window, ground));
            }
        }
        most
    }

    /// Checks what `build` returns on `ground`, at rest and hovered. Returns the most toned glyphs seen at once.
    pub(crate) fn swatches(
        &mut self,
        ground: u32,
        build: impl Fn(&mut Window, &mut App) -> Vec<AnyElement> + 'static,
    ) -> usize {
        let build = Rc::new(build);
        let window = self.open([640.0, 480.0], |_, _| Swatches { ground, build });
        let most = self.hover(window.into(), ground, |_| true);
        self.app.update_window(window.into(), |_, window, _| window.remove_window()).unwrap();
        most
    }

    /// Checks `window` at rest and with the pointer over each toned glyph.
    pub(crate) fn hover_tones(&mut self, window: impl Into<AnyWindowHandle>, ground: u32) -> usize {
        self.hover(window.into(), ground, is_toned)
    }

    fn hover(&mut self, window: AnyWindowHandle, ground: u32, over: impl Fn(Hsla) -> bool) -> usize {
        let rest = self.scene(window);
        let mut most = toned_glyphs(&rest, ground);
        let scale = self.app.update_window(window, |_, window, _| window.scale_factor()).unwrap();
        let mut seen = HashSet::new();
        for glyph in rest.glyphs.iter().filter(|glyph| over(glyph.color)) {
            let at = glyph.bounds.center().map(|part| part.0 / scale);
            if seen.insert([at.x, at.y].map(|part| (part / 12.0) as i32)) {
                self.point_at(window, point(px(at.x), px(at.y)));
                most = most.max(self.check(window, ground));
            }
        }
        most
    }
}

#[::core::prelude::v1::test]
#[should_panic(expected = "is 2.")]
fn the_probe_sees_ink_that_only_opacity_makes_unreadable() {
    let theme = faint_tones(false);
    let ink = color(theme.legible(theme.danger, [theme.bg]));
    ToneProbe::new()
        .swatches(theme.bg, move |_, _| vec![div().opacity(0.6).text_color(ink).child("Faded").into_any_element()]);
}
