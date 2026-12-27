//! Initial geometry for an ordinary toplevel used by Quick Terminal.

use gpui_kit::{
    App, Bounds, Context, DisplayId, Pixels, Point, Size, Window, WindowBounds, WindowKind, WindowOptions, px, size,
};

use crate::{
    settings::{QuickTerminalDisplay, QuickTerminalPin, Settings},
    workspace::{Workspace, window_state::x11},
};

#[derive(Clone, Copy)]
struct Dimensions {
    width: u8,
    height: u8,
}

impl Dimensions {
    fn from_settings(settings: &Settings) -> Self {
        Self { width: settings.quick_terminal_width, height: settings.quick_terminal_height }
    }

    fn visible(self, work: Size<Pixels>) -> Size<Pixels> {
        size(work.width * f32::from(self.width) / 100., work.height * f32::from(self.height) / 100.)
    }
}

pub(crate) struct Source {
    pub display: Option<DisplayId>,
    pub scale: f32,
    pub client_frame: bool,
}

impl Source {
    fn logical_work_area(&self, area: Bounds<i32>) -> Bounds<Pixels> {
        // The root can grow after GPUI enumerates displays. Its width is not a scale measurement.
        area.map(|n| px(n as f32 / self.scale))
    }

    fn x11_bounds(
        &self,
        area: Bounds<i32>,
        shadow: Pixels,
        pin: QuickTerminalPin,
        dimensions: Dimensions,
    ) -> Option<Bounds<Pixels>> {
        if !self.scale.is_finite() || self.scale <= 0. {
            return None;
        }
        let mut bounds = place(self.logical_work_area(area), shadow, pin, dimensions);
        // GPUI adds two device pixels to X11 CreateWindow's x coordinate.
        if dimensions.width == 100 || matches!(pin, QuickTerminalPin::Left | QuickTerminalPin::Right) {
            bounds.origin.x -= px(2. / self.scale);
        }
        let device = bounds.to_device_pixels(self.scale);
        // Keep GPUI's X11 origin adjustment from wrapping a signed protocol coordinate.
        (i16::try_from(device.origin.x.0).is_ok()
            && device.origin.x.0 <= i32::from(i16::MAX) - 2
            && i16::try_from(device.origin.y.0).is_ok()
            && (1..=i32::from(u16::MAX)).contains(&device.size.width.0)
            && (1..=i32::from(u16::MAX)).contains(&device.size.height.0))
        .then_some(bounds)
    }
}

fn apply_window_identity(options: &mut WindowOptions, compositor: &str) {
    // Wayland rules must match Quick Terminal before the compositor can show its first frame.
    if compositor == "Wayland" {
        options.app_id = Some(format!("{}.QuickTerminal", crate::DESKTOP_APP_ID));
    }
}

pub(crate) fn ordinary_options(source: Option<Source>, settings: &Settings, cx: &App) -> WindowOptions {
    let mut options = crate::workspace::window_options(cx);
    apply_window_identity(&mut options, cx.compositor_name());
    let display = source
        .as_ref()
        .and_then(|s| s.display)
        .and_then(|id| cx.find_display(id))
        .or_else(|| cx.primary_display())
        .or_else(|| {
            let displays = cx.displays();
            (displays.len() == 1).then(|| displays[0].clone())
        });
    let display_id = display.as_ref().map(|display| display.id());
    let fallback = display
        .map_or_else(|| Bounds::new(Point::default(), size(px(1280.), px(820.))), |display| display.visible_bounds());
    let is_x11 = cx.compositor_name() == "X11";
    // Without client decorations even the outermost pixels contain controls.
    let shadow = if is_x11 && source.as_ref().is_some_and(|s| !s.client_frame) {
        px(0.)
    } else {
        px(crate::chrome::WINDOW_SHADOW)
    };
    let dimensions = Dimensions::from_settings(settings);
    let requested = source.filter(|_| is_x11).and_then(|source| {
        let follow_mouse = settings.quick_terminal_open_on == QuickTerminalDisplay::Mouse;
        let (id, area) = x11::quick_work_area(follow_mouse)?;
        cx.find_display(id)?;
        let bounds = source.x11_bounds(area, shadow, settings.quick_terminal_pin_to, dimensions)?;
        Some((Some(id), bounds))
    });
    let (display_id, bounds) =
        requested.unwrap_or_else(|| (display_id, fallback_bounds(fallback, shadow, is_x11, dimensions)));
    options.window_bounds = Some(WindowBounds::Windowed(bounds));
    options.window_min_size = Some(smaller_minimum(bounds.size, shadow));
    options.kind = WindowKind::Normal;
    options.display_id = display_id;
    options
}

/// Call once when building the window. Wayland names the actual output only
/// after mapping on multi-output desktops; later moves and resizes stay local.
pub(crate) fn correct_initial_size(window: &mut Window, settings: &Settings, cx: &mut Context<Workspace>) {
    if cx.compositor_name() != "Wayland" {
        return;
    }
    let mut initial = InitialOutput { seen: false, dimensions: Dimensions::from_settings(settings) };
    correct_on_output(window, cx, &mut initial);
    if !initial.seen {
        window.observe_window_display(move |window, cx| correct_on_output(window, cx, &mut initial)).detach();
    }
}

fn fallback_bounds(work_area: Bounds<Pixels>, shadow: Pixels, is_x11: bool, dimensions: Dimensions) -> Bounds<Pixels> {
    let mut bounds = place(work_area, shadow, QuickTerminalPin::Off, dimensions);
    if !is_x11 {
        // A Wayland toplevel has no client-selected global position.
        bounds.origin = Point::default();
    }
    bounds
}

fn place(work_area: Bounds<Pixels>, shadow: Pixels, pin: QuickTerminalPin, dimensions: Dimensions) -> Bounds<Pixels> {
    let mut frame = Bounds::centered_at(work_area.center(), dimensions.visible(work_area.size));
    match pin {
        QuickTerminalPin::Off => {}
        QuickTerminalPin::Top => frame.origin.y = work_area.top(),
        QuickTerminalPin::Bottom => frame.origin.y = work_area.bottom() - frame.size.height,
        QuickTerminalPin::Left => frame.origin.x = work_area.left(),
        QuickTerminalPin::Right => frame.origin.x = work_area.right() - frame.size.width,
    }
    frame.inset(-shadow)
}

fn smaller_minimum(initial: Size<Pixels>, shadow: Pixels) -> Size<Pixels> {
    size(initial.width.min(px(460.) + shadow * 2.), initial.height.min(px(crate::chrome::TITLE_H + 60.) + shadow * 2.))
}

struct InitialOutput {
    seen: bool,
    dimensions: Dimensions,
}

impl InitialOutput {
    fn target(&mut self, output: Option<Size<Pixels>>) -> Option<Size<Pixels>> {
        if self.seen {
            return None;
        }
        let output = output?;
        self.seen = true;
        let work = Bounds::new(Point::default(), output);
        Some(fallback_bounds(work, px(crate::chrome::WINDOW_SHADOW), false, self.dimensions).size)
    }
}

fn correct_on_output(window: &mut Window, cx: &App, initial: &mut InitialOutput) {
    let output = window.display(cx).map(|display| display.visible_bounds().size);
    if let Some(target) = initial.target(output)
        && !window.is_maximized()
        && !window.is_fullscreen()
        && target != window.bounds().size
    {
        window.resize(target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::point;

    const HALF: Dimensions = Dimensions { width: 50, height: 50 };

    #[test]
    fn quick_terminal_has_a_separate_wayland_id_but_keeps_the_x11_class() {
        let app = gpui_kit::TestApp::new();
        app.read(|cx| {
            let mut options = crate::workspace::window_options(cx);
            assert_eq!(options.app_id.as_deref(), Some("io.github.zzwong.RexOx"));
            apply_window_identity(&mut options, "X11");
            assert_eq!(options.app_id.as_deref(), Some("io.github.zzwong.RexOx"));
            apply_window_identity(&mut options, "Wayland");
            assert_eq!(options.app_id.as_deref(), Some("io.github.zzwong.RexOx.QuickTerminal"));
        });
    }

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    fn centered_half(work: Bounds<Pixels>, shadow: Pixels) -> Bounds<Pixels> {
        fallback_bounds(work, shadow, true, HALF)
    }

    #[test]
    fn half_of_a_1400_by_900_work_area_is_700_by_450_before_shadow() {
        let work = rect(0., 0., 1400., 900.);
        assert_eq!(centered_half(work, px(0.)), rect(350., 225., 700., 450.));
        let buffer = centered_half(work, px(20.));
        assert_eq!(buffer, rect(330., 205., 740., 490.));
        assert_eq!(buffer.inset(px(20.)), rect(350., 225., 700., 450.));
        assert_eq!(buffer.center(), work.center());
    }

    #[test]
    fn centers_the_visible_frame_on_offset_monitors_with_panel_reservations() {
        for work in [rect(-1600., 48., 1400., 900.), rect(1920., -852., 1400., 900.)] {
            let placed = centered_half(work, px(20.));
            let visible = placed.inset(px(20.));
            assert_eq!(visible.size, size(px(700.), px(450.)));
            assert_eq!(visible.origin, work.origin + point(px(350.), px(225.)));
            assert_eq!(visible.center(), work.center());
        }
    }

    #[test]
    fn quick_x11_adding_a_second_monitor_does_not_double_the_scale() {
        let source = Source { display: Some(DisplayId::new(0)), scale: 1., client_frame: true };
        let startup_width = 1920;
        let root_width = 3840;
        let right = Bounds::new(point(startup_width, 0), size(root_width - startup_width, 1080));
        let visible = source.x11_bounds(right, px(20.), QuickTerminalPin::Off, HALF).unwrap().inset(px(20.));
        assert_eq!(visible, rect(2400., 270., 960., 540.));
    }

    #[test]
    fn scales_the_work_area_before_adding_one_logical_shadow_per_edge() {
        let device = Bounds::new(point(-2400, 72), size(2100, 1350));
        let buffer = Source { display: None, scale: 1.5, client_frame: true }
            .x11_bounds(device, px(20.), QuickTerminalPin::Off, HALF)
            .unwrap();
        assert_eq!(buffer, rect(-1270., 253., 740., 490.));
        assert_eq!(buffer.inset(px(20.)), rect(-1250., 273., 700., 450.));
    }

    #[test]
    fn pins_only_the_visible_frame_to_the_chosen_edge_after_scaling() {
        let source = Source { display: None, scale: 1.5, client_frame: true };
        let area = Bounds::new(point(-2400, 72), size(2100, 1350));
        let work = rect(-1600., 48., 1400., 900.);
        let shadow = px(20.);
        for (pin, x, y) in [
            (QuickTerminalPin::Top, -1250., 48.),
            (QuickTerminalPin::Bottom, -1250., 498.),
            (QuickTerminalPin::Left, -1600., 273.),
            (QuickTerminalPin::Right, -900., 273.),
        ] {
            let buffer = source.x11_bounds(area, shadow, pin, HALF).unwrap();
            let mut visible = buffer.inset(shadow);
            if matches!(pin, QuickTerminalPin::Left | QuickTerminalPin::Right) {
                visible.origin.x += px(2. / source.scale);
            }
            assert_eq!(visible, rect(x, y, 700., 450.));
            assert_eq!(visible.intersect(&work), visible);
        }
    }

    #[test]
    fn declines_unusable_native_geometry_instead_of_wrapping_coordinates() {
        let wide = Bounds::new(point(32000, 0), size(4000, 1080));
        let source = Source { display: None, scale: 1., client_frame: true };
        assert!(source.x11_bounds(wide, px(20.), QuickTerminalPin::Left, HALF).is_some());
        assert!(source.x11_bounds(wide, px(20.), QuickTerminalPin::Right, HALF).is_none());
        let invalid = Source { display: None, scale: f32::NAN, client_frame: true };
        assert!(invalid.x11_bounds(wide, px(20.), QuickTerminalPin::Left, HALF).is_none());
    }

    #[test]
    fn percentages_follow_the_scaled_visible_area_and_the_first_wayland_output() {
        let source = Source { display: None, scale: 1.5, client_frame: true };
        let area = Bounds::new(point(-2400, 72), size(2100, 1350));
        let dimensions = Dimensions { width: 75, height: 30 };
        let frame = source.x11_bounds(area, px(20.), QuickTerminalPin::Bottom, dimensions).unwrap().inset(px(20.));
        assert_eq!(frame, rect(-1425., 678., 1050., 270.));
        let mut initial = InitialOutput { seen: false, dimensions };
        assert_eq!(initial.target(None), None);
        assert_eq!(initial.target(Some(size(px(1600.), px(1000.)))), Some(size(px(1240.), px(340.))));
        assert_eq!(initial.target(Some(size(px(1920.), px(1080.)))), None);
    }

    #[test]
    fn full_width_accounts_for_the_native_x11_offset_even_when_pinned_above() {
        let source = Source { display: None, scale: 1., client_frame: true };
        let area = Bounds::new(point(1600, 40), size(1400, 900));
        let dimensions = Dimensions { width: 100, height: 20 };
        let buffer = source.x11_bounds(area, px(20.), QuickTerminalPin::Top, dimensions).unwrap();
        let visible = buffer.inset(px(20.)) + point(px(2.), px(0.));
        assert_eq!(visible, rect(1600., 40., 1400., 180.));
    }

    #[test]
    fn a_small_output_is_not_enlarged_to_the_ordinary_workspace_minimum() {
        for shadow in [px(0.), px(20.)] {
            let initial = centered_half(rect(0., 0., 600., 160.), shadow).size;
            assert_eq!(smaller_minimum(initial, shadow), initial);
            assert_eq!(
                smaller_minimum(size(px(1000.), px(700.)), shadow),
                size(px(460.) + shadow * 2., px(crate::chrome::TITLE_H + 60.) + shadow * 2.)
            );
        }
    }

    #[test]
    fn saved_x11_placement_does_not_affect_non_x11_window_options() {
        let app = gpui_kit::TestApp::new();
        app.read(|cx| {
            assert_ne!(cx.compositor_name(), "X11");
            let source = || Some(Source { display: None, scale: 1., client_frame: true });
            let base = Settings::default();
            let initial = ordinary_options(source(), &base, cx);
            let pinned = Settings {
                quick_terminal_open_on: QuickTerminalDisplay::Primary,
                quick_terminal_pin_to: QuickTerminalPin::Right,
                ..base
            };
            let options = ordinary_options(source(), &pinned, cx);
            assert_eq!(options.display_id, initial.display_id);
            assert_eq!(options.window_bounds, initial.window_bounds);
            assert_eq!(options.window_bounds.unwrap().get_bounds().origin, Point::default());
        });
    }

    #[test]
    fn quick_wayland_half_size_is_the_visible_untiled_frame() {
        let screen = rect(-1600., 48., 1400., 900.);
        assert_eq!(fallback_bounds(screen, px(20.), false, HALF), rect(0., 0., 740., 490.));
        let output = screen.size;
        let insets = crate::chrome::client_frame_insets(gpui_kit::Decorations::Client { tiling: Default::default() });
        let buffer = InitialOutput { seen: false, dimensions: HALF }.target(Some(output)).unwrap();
        assert_eq!(crate::chrome::inset_frame(buffer, insets).size, size(px(700.), px(450.)));
    }

    #[test]
    fn waits_for_initial_output_and_never_corrects_later_resizes_or_output_changes() {
        let mut initial = InitialOutput { seen: false, dimensions: HALF };
        assert_eq!(initial.target(None), None);
        assert!(!initial.seen);
        let first = size(px(1400.), px(900.));
        assert_eq!(initial.target(Some(first)), Some(size(px(740.), px(490.))));
        assert_eq!(initial.target(Some(first)), None);
        assert_eq!(initial.target(None), None);
        assert_eq!(initial.target(Some(size(px(1920.), px(1080.)))), None);
    }
}
