//! Paint focus on the visible field, without changing the editor's focus or layout.

use std::{any::TypeId, panic::Location};

use gpui_kit::{
    component::input::{AnyInputState, Copy as CopyText, Cut},
    *,
};

use crate::{
    theme::{Theme, alpha},
    themes::{contrast_ratio, luminance, mix},
    workspace::mark_explicit_clipboard_write,
};

pub(crate) const RING_WIDTH: Pixels = px(3.0);
const MIN_CONTRAST: f32 = 3.0;
const SHADOW_OPACITY: f32 = 0.35;

fn field_focus_ring(accent: u32, dark: bool, surfaces: [u32; 3]) -> (u32, f32) {
    let opacity = if dark { 0.65 } else { 0.75 };
    let limits = surfaces.map(luminance);
    let light = limits.into_iter().fold(0.0, f32::max);
    let shade = limits.into_iter().fold(1.0, f32::min);
    // Use the same contrast polarity across the field. A ring can cross onto the
    // tab track or the shadow can darken the terminal by different amounts.
    // Leave room for separate rounding of the backdrop and ring by the renderer.
    let minimum = MIN_CONTRAST + 0.05;
    let passes = |ink, opacity| {
        let y = luminance(ink);
        (y > light || y < shade)
            && surfaces.into_iter().all(|surface| contrast_ratio(mix(surface, ink, opacity), surface) >= minimum)
    };
    if passes(accent, opacity) {
        (accent, opacity)
    } else if passes(accent, 1.0) {
        (accent, first_passing(opacity, |a| passes(accent, a)))
    } else {
        let ink = Theme::ink_on(surfaces[0]);
        let ink = if passes(ink, 1.0) {
            ink
        } else {
            // The usual dark ink can be too light against the darkest surface.
            [0, 0xffffff].into_iter().find(|&ink| passes(ink, 1.0)).unwrap_or(ink)
        };
        (mix(accent, ink, first_passing(0.0, |t| passes(mix(accent, ink, t), 1.0))), 1.0)
    }
}

/// Keep the most accent possible, with enough precision for an 8-bit surface.
fn first_passing(start: f32, passes: impl Fn(f32) -> bool) -> f32 {
    let (mut low, mut high) = (start, 1.0);
    for _ in 0..12 {
        let mid = (low + high) * 0.5;
        if passes(mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    high
}

fn ring_radius(bounds: Bounds<Pixels>, radius: Pixels, width: Pixels) -> Pixels {
    if radius == Pixels::ZERO { radius } else { radius.min(bounds.size.width.min(bounds.size.height) / 2.0) + width }
}

pub(crate) fn field_frame(
    frame: impl IntoElement,
    editor: impl Into<AnyInputState>,
    radius: Pixels,
    theme: &Theme,
    surface: impl Into<FieldSurface>,
    enabled: bool,
) -> FieldFrame {
    FieldFrame {
        frame: frame.into_any_element(),
        editor: editor.into(),
        radius,
        accent: theme.accent,
        dark: theme.dark,
        opaque_ink: theme.high_contrast.then_some(theme.text),
        surface: surface.into(),
        enabled,
        shadowed: false,
    }
}

/// The field's immediate surface, followed by any other colors its ring crosses.
#[derive(Clone, Copy)]
pub(crate) struct FieldSurface([u32; 3]);

impl From<u32> for FieldSurface {
    fn from(surface: u32) -> Self {
        Self([surface; 3])
    }
}

impl From<[u32; 3]> for FieldSurface {
    fn from(surfaces: [u32; 3]) -> Self {
        Self(surfaces)
    }
}

/// Reuse the child's layout node, hitboxes, and accessibility tree verbatim.
pub(crate) struct FieldFrame {
    frame: AnyElement,
    editor: AnyInputState,
    radius: Pixels,
    accent: u32,
    dark: bool,
    opaque_ink: Option<u32>,
    surface: FieldSurface,
    enabled: bool,
    shadowed: bool,
}

impl FieldFrame {
    pub(crate) fn on_surface(mut self, surface: u32) -> Self {
        self.surface = surface.into();
        self
    }

    pub(crate) fn with_overlay_shadow(mut self) -> Self {
        // The endpoints bound the blurred black shadow over the pane paper.
        let paper = self.surface.0[0];
        self.surface = [paper, mix(paper, 0, SHADOW_OPACITY), paper].into();
        self.shadowed = true;
        self
    }

    fn fence_clipboard_actions(&self, window: &mut Window) {
        // The field's action path includes the edit menu as well as keys. Let the
        // input handle the action; only fence operations its selection permits.
        for (action, cut) in [(TypeId::of::<CopyText>(), false), (TypeId::of::<Cut>(), true)] {
            let editor = self.editor.clone();
            window.on_action(action, move |_, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    cx.propagate();
                    return;
                }
                let (copyable, editable, focused) = match &editor {
                    AnyInputState::Input(state) => {
                        let state = state.read(cx);
                        (state.is_copyable(), state.is_editable(), state.has_selection_focus(window, cx))
                    }
                    AnyInputState::Textarea(state) => {
                        let state = state.read(cx);
                        (state.is_copyable(), state.is_editable(), state.has_selection_focus(window, cx))
                    }
                    AnyInputState::Editor(state) => {
                        let state = state.read(cx);
                        (state.is_copyable(), state.is_editable(), state.has_selection_focus(window, cx))
                    }
                    AnyInputState::Otp(_) => return,
                };
                if focused && copyable && (!cut || editable) {
                    mark_explicit_clipboard_write(cx);
                }
            });
        }
    }
}

impl Element for FieldFrame {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.frame.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.frame.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.shadowed {
            window.paint_drop_shadows(
                bounds,
                Corners::all(self.radius),
                &[BoxShadow {
                    color: alpha(0, SHADOW_OPACITY),
                    offset: point(px(0.0), px(8.0)),
                    blur_radius: px(24.0),
                    spread_radius: px(0.0),
                    inset: false,
                }],
            );
        }
        // GPUI refreshes the window on focus, blur and activation changes.
        if self.enabled && window.is_window_active() && self.editor.focus_handle(cx).is_focused(window) {
            // Snap the field edges first so the inner edge stays flush at fractional scales.
            let bounds = Bounds::from_corners(
                bounds.origin.map(|edge| window.pixel_snap(edge)),
                bounds.bottom_right().map(|edge| window.pixel_snap(edge)),
            );
            let width = window.pixel_snap(RING_WIDTH);
            let surfaces = self.surface.0;
            let (ink, opacity) = match self.opaque_ink {
                Some(ink) if surfaces.into_iter().all(|surface| contrast_ratio(ink, surface) >= MIN_CONTRAST) => {
                    (ink, 1.0)
                }
                _ => field_focus_ring(self.accent, self.dark, surfaces),
            };
            window.paint_quad(quad(
                bounds.extend(Edges::all(width)),
                ring_radius(bounds, self.radius, width),
                transparent_black(),
                width,
                alpha(ink, opacity),
                BorderStyle::Solid,
            ));
        }
        self.fence_clipboard_actions(window);
        self.frame.paint(window, cx);
    }
}

#[cfg(test)]
mod call_site_tests;

#[cfg(test)]
mod tests {
    use super::{MIN_CONTRAST, RING_WIDTH, SHADOW_OPACITY, field_focus_ring, field_frame, ring_radius};
    use crate::{
        theme::Theme,
        themes::{contrast_ratio, mix},
    };
    use gpui_kit::{
        AppContext, Bounds, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement,
        Render, Styled, TestAppContext, VisualTestContext, Window, component::input::InputState, div, point, px, size,
    };

    #[test]
    fn ring_follows_the_field_corners() {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(180.0), px(28.0)));
        for (radius, outer) in [(0.0, 0.0), (7.0, 10.0), (8.0, 11.0), (50.0, 17.0)] {
            assert_eq!(ring_radius(bounds, px(radius), RING_WIDTH), px(outer));
        }
    }

    #[test]
    fn paints_only_for_the_enabled_editor_in_the_active_window() {
        struct Fields {
            editor: Entity<InputState>,
            pane: FocusHandle,
            enabled: bool,
        }
        impl Render for Fields {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = Theme::kiln();
                let focus = self.editor.read(cx).focus_handle(cx);
                div()
                    .p(px(10.0))
                    .child(field_frame(
                        div().id("field").track_focus(&focus).w(px(180.0)).h(px(28.0)),
                        self.editor.clone(),
                        px(7.0),
                        &theme,
                        theme.raised,
                        self.enabled,
                    ))
                    .child(div().id("pane").track_focus(&self.pane))
            }
        }

        let mut app = TestAppContext::single();
        let handle = app.add_window(|window, cx| Fields {
            editor: cx.new(|cx| InputState::new(window, cx)),
            pane: cx.focus_handle(),
            enabled: true,
        });
        let mut view = VisualTestContext::from_window(handle.into(), &app);
        view.simulate_scale_factor_change(1.0);
        let assert_band = |view: &mut VisualTestContext, want: Option<f32>| {
            view.update(|window, cx| {
                window.draw(cx).clear(cx);
                let quad = window.painted_quads().into_iter().find(|q| !q.border_color.is_transparent());
                assert_eq!(quad.map(|q| q.border_widths.top.0), want);
            });
        };
        handle
            .update(&mut view, |fields, window, cx| {
                window.activate_window();
                fields.editor.read(cx).focus_handle(cx).focus(window, cx);
            })
            .unwrap();
        view.run_until_parked();
        assert_band(&mut view, Some(3.0));
        view.simulate_scale_factor_change(1.25);
        assert_band(&mut view, Some(4.0));
        view.deactivate_window();
        assert_band(&mut view, None);
        view.update(|window, _| window.activate_window());
        view.run_until_parked();
        assert_band(&mut view, Some(4.0));
        handle.update(&mut view, |fields, _, _| fields.enabled = false).unwrap();
        assert_band(&mut view, None);
        handle
            .update(&mut view, |fields, window, cx| {
                fields.enabled = true;
                fields.pane.focus(window, cx);
            })
            .unwrap();
        assert_band(&mut view, None);
    }

    #[test]
    fn overlay_ring_contrasts_with_paper_across_the_shadow() {
        for (accent, dark) in [(0x5b9cf5, true), (0x1f5fbf, false), (0xe04040, true)] {
            for paper in [0x17140f, 0xfaf6ee, 0x989898, 0x638854, accent] {
                let (ink, opacity) = field_focus_ring(accent, dark, [paper, mix(paper, 0, SHADOW_OPACITY), paper]);
                for step in 0..=35 {
                    let surface = mix(paper, 0, step as f32 / 100.0);
                    assert!(contrast_ratio(mix(surface, ink, opacity), surface) >= MIN_CONTRAST);
                }
            }
        }
    }

    #[test]
    fn ring_contrasts_with_resolved_interface_surfaces() {
        let custom = Theme { name: "Fog".into(), accent: 0x25242b, ..Theme::kiln() };
        for raw in [Theme::paper(), Theme::kiln(), custom] {
            for tint in [false, true] {
                let theme = raw.for_interface(tint, raw.dark);
                let sidebar = crate::settings_window::kit::sidebar_rgb(&theme);
                for surface in [theme.chrome, theme.raised, theme.bg, sidebar] {
                    let (ink, opacity) = field_focus_ring(theme.accent, theme.dark, [surface; 3]);
                    assert!(
                        contrast_ratio(mix(surface, ink, opacity), surface) >= MIN_CONTRAST,
                        "{} on {surface:06x}",
                        theme.name
                    );
                }
            }
        }
        // An already distinct accent shouldn't be altered or made opaque.
        assert_eq!(field_focus_ring(0xffffff, true, [0; 3]), (0xffffff, 0.65));
    }
}
