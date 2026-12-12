//! Initial geometry for an ordinary toplevel used by Quick Terminal.

use gpui_kit::{
    App, Bounds, Context, DisplayId, Pixels, Point, Size, Window, WindowBounds, WindowKind, WindowOptions, px, size,
};

use crate::workspace::{Workspace, window_state::x11};

pub(crate) struct Source {
    pub display: Option<DisplayId>,
    pub scale: f32,
}

impl Source {
    fn logical_work_area(&self, area: Bounds<i32>) -> Bounds<Pixels> {
        // The root can grow after GPUI enumerates displays. Its width is not a scale measurement.
        area.map(|n| px(n as f32 / self.scale))
    }
}

pub(crate) fn ordinary_options(source: Option<Source>, cx: &App) -> WindowOptions {
    // Keep the workspace's decorations and desktop identity, but do not apply
    // its saved launch geometry or mode to this independent window.
    let mut options = crate::workspace::window_options(cx);
    let display = source
        .as_ref()
        .and_then(|s| s.display)
        .and_then(|id| cx.find_display(id))
        .or_else(|| cx.primary_display())
        .or_else(|| {
            let displays = cx.displays();
            (displays.len() == 1).then(|| displays[0].clone())
        });
    let mut display_id = display.as_ref().map(|display| display.id());
    let fallback = display
        .map_or_else(|| Bounds::new(Point::default(), size(px(1280.), px(820.))), |display| display.visible_bounds());
    let is_x11 = cx.compositor_name() == "X11";
    let work_area = if is_x11 && let Some(source) = source {
        x11::pointer_work_area(cx).map_or(fallback, |(id, area)| {
            display_id = Some(id);
            source.logical_work_area(area)
        })
    } else {
        fallback
    };
    let shadow = px(crate::chrome::WINDOW_SHADOW);
    let mut bounds = centered_half(work_area, shadow);
    if !is_x11 {
        // A Wayland toplevel has no client-selected global position.
        bounds.origin = Point::default();
    }
    options.window_bounds = Some(WindowBounds::Windowed(bounds));
    options.window_min_size = Some(smaller_minimum(bounds.size, shadow));
    options.kind = WindowKind::Normal;
    options.display_id = display_id;
    options
}

/// Call once when building the window. Wayland names the actual output only
/// after mapping on multi-output desktops; later moves and resizes stay local.
pub(crate) fn correct_initial_size(window: &mut Window, cx: &mut Context<Workspace>) {
    if cx.compositor_name() != "Wayland" {
        return;
    }
    let mut initial = InitialOutput::default();
    correct_on_output(window, cx, &mut initial);
    if !initial.seen {
        window.observe_window_display(move |window, cx| correct_on_output(window, cx, &mut initial)).detach();
    }
}

fn centered_half(work_area: Bounds<Pixels>, shadow: Pixels) -> Bounds<Pixels> {
    Bounds::centered_at(work_area.center(), half_buffer(work_area.size, shadow))
}

// Both the initial bounds and the Wayland resize request include the untiled shadow.
fn half_buffer(output: Size<Pixels>, shadow: Pixels) -> Size<Pixels> {
    let visible = output / 2.;
    size(visible.width + shadow * 2., visible.height + shadow * 2.)
}

fn smaller_minimum(initial: Size<Pixels>, shadow: Pixels) -> Size<Pixels> {
    size(initial.width.min(px(460.) + shadow * 2.), initial.height.min(px(crate::chrome::TITLE_H + 60.) + shadow * 2.))
}

#[derive(Default)]
struct InitialOutput {
    seen: bool,
}

impl InitialOutput {
    fn target(&mut self, output: Option<Size<Pixels>>) -> Option<Size<Pixels>> {
        if self.seen {
            return None;
        }
        let output = output?;
        self.seen = true;
        Some(half_buffer(output, px(crate::chrome::WINDOW_SHADOW)))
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

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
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
        let source = Source { display: Some(DisplayId::new(0)), scale: 1. };
        let startup_width = 1920;
        let root_width = 3840;
        let right = Bounds::new(point(startup_width, 0), size(root_width - startup_width, 1080));
        let visible = centered_half(source.logical_work_area(right), px(20.)).inset(px(20.));
        assert_eq!(visible, rect(2400., 270., 960., 540.));
    }

    #[test]
    fn scales_the_work_area_before_adding_one_logical_shadow_per_edge() {
        let device = Bounds::new(point(-2400, 72), size(2100, 1350));
        let logical = Source { display: None, scale: 1.5 }.logical_work_area(device);
        let buffer = centered_half(logical, px(20.));
        assert_eq!(buffer, rect(-1270., 253., 740., 490.));
        assert_eq!(buffer.inset(px(20.)), rect(-1250., 273., 700., 450.));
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
    fn quick_wayland_half_size_is_the_visible_untiled_frame() {
        let output = size(px(1400.), px(900.));
        let insets = crate::chrome::client_frame_insets(gpui_kit::Decorations::Client { tiling: Default::default() });
        let buffer = InitialOutput::default().target(Some(output)).unwrap();
        assert_eq!(crate::chrome::inset_frame(buffer, insets).size, size(px(700.), px(450.)));
    }

    #[test]
    fn waits_for_initial_output_and_never_corrects_later_resizes_or_output_changes() {
        let mut initial = InitialOutput::default();
        assert_eq!(initial.target(None), None);
        assert!(!initial.seen);
        let first = size(px(1400.), px(900.));
        assert_eq!(initial.target(Some(first)), Some(size(px(740.), px(490.))));
        assert_eq!(initial.target(Some(first)), None);
        assert_eq!(initial.target(None), None);
        assert_eq!(initial.target(Some(size(px(1920.), px(1080.)))), None);
    }
}
