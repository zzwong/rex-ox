use std::{cell::Cell, rc::Rc, sync::LazyLock};

use gpui_kit::{prelude::*, *};

use super::{SettingsWindow, kit, search_marks::MAX_ROW_TINT};
use crate::{
    a11y::Control,
    theme::{Theme, color},
    themes::{contrast_ratio, mix},
};

const RING_WIDTH: Pixels = px(2.0);
const RING_GAP: Pixels = px(1.0);
const MIN_CONTRAST: f32 = 3.0;

fn composite(surface: u32, overlay: Hsla) -> u32 {
    mix(surface, u32::from(overlay.to_rgb()) >> 8, overlay.a)
}

#[derive(Clone, Copy)]
struct FocusColors {
    accent: u32,
    row: u32,
    chrome: u32,
    hover: Hsla,
    track: Hsla,
    border: Hsla,
}

impl FocusColors {
    fn new(theme: &Theme) -> Self {
        Self {
            accent: theme.accent,
            row: theme.raised,
            chrome: theme.chrome,
            hover: kit::control_hover(theme),
            track: kit::control_bg(theme),
            border: kit::hairline(theme),
        }
    }

    fn surfaces(self) -> impl Iterator<Item = u32> + Clone {
        let tinted = mix(self.row, self.accent, MAX_ROW_TINT);
        // The gap around a segmented choice shows its translucent track, and
        // the outline can reach its border. Check both with and without the cue
        // so the same outline can stay visible as the search tint clears.
        [self.row, tinted]
            .into_iter()
            .flat_map(move |row| {
                let track = composite(row, self.track);
                [row, composite(row, self.hover), track, composite(track, self.border)]
            })
            .chain([self.chrome])
    }

    fn bands(self) -> (u32, Option<u32>) {
        let ink = Theme::ink_on(self.row);
        let surfaces = self.surfaces();
        for color in [self.accent, ink, 0x000000, 0xffffff] {
            // Allow for rounding each translucent layer separately in the renderer.
            if surfaces.clone().all(|surface| contrast_ratio(color, surface) >= MIN_CONTRAST + 0.05) {
                return (color, None);
            }
        }
        // A custom theme can put very light and very dark surfaces side by side.
        (0xffffff, Some(0x000000))
    }
}

static NEUTRAL_FOCUS: LazyLock<[FocusColors; 2]> = LazyLock::new(|| {
    [false, true].map(|dark| FocusColors::new(&Theme::for_appearance(dark).for_interface(false, dark)))
});

#[derive(Clone, Copy)]
enum RingPlacement {
    Outside,
    InsideRow,
}

impl RingPlacement {
    fn reveal_bounds(self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        match self {
            Self::Outside => bounds.inset(-(RING_WIDTH + RING_GAP)),
            Self::InsideRow => bounds,
        }
    }
}

fn paint_ring(window: &mut Window, bounds: Bounds<Pixels>, placement: RingPlacement, colors: FocusColors) {
    let bounds = Bounds::from_corners(
        bounds.origin.map(|edge| window.pixel_snap(edge)),
        bounds.bottom_right().map(|edge| window.pixel_snap(edge)),
    );
    let (outer, inner) = colors.bands();
    let radius = match placement {
        RingPlacement::Outside => {
            // A medium radius fits the smaller buttons and capsules without covering their face.
            px(9.0).min(bounds.size.height / 2.0)
        }
        RingPlacement::InsideRow => px(7.0),
    };
    let bounds = match placement {
        RingPlacement::Outside => placement.reveal_bounds(bounds),
        // Cards clip their rows. Keep the outline away from the rounded card edge.
        RingPlacement::InsideRow => bounds.inset(px(4.0)),
    };
    let width = if inner.is_some() { RING_WIDTH / 2.0 } else { RING_WIDTH };
    let mut stroke = |bounds, radius, ink| {
        window.paint_quad(quad(bounds, radius, transparent_black(), width, color(ink), BorderStyle::Solid));
    };
    stroke(bounds, radius, outer);
    if let Some(inner) = inner {
        stroke(bounds.inset(width), radius - width, inner);
    }
}

#[derive(Clone, Copy)]
enum RevealScope {
    Detail,
    Theme,
}

pub(super) struct TabReveal {
    target: FocusHandle,
    bounds: Cell<Option<Bounds<Pixels>>>,
}

impl TabReveal {
    pub(super) fn new(target: FocusHandle) -> Rc<Self> {
        Rc::new(Self { target, bounds: Cell::new(None) })
    }

    pub(super) fn begin_frame(&self) {
        self.bounds.set(None);
    }

    #[cfg(test)]
    pub(super) fn measured_bounds(&self) -> Option<Bounds<Pixels>> {
        self.bounds.get()
    }
}

pub(crate) struct DetailFocus {
    handle: FocusHandle,
    reveal: Option<Rc<TabReveal>>,
    colors: FocusColors,
    keyboard_only: bool,
}

impl DetailFocus {
    pub(super) fn keyboard_only(mut self) -> Self {
        self.keyboard_only = true;
        self
    }

    pub(super) fn track(&self, control: Stateful<Div>) -> Stateful<Div> {
        self.track_with_ring(control, RingPlacement::Outside)
    }

    pub(super) fn track_row(&self, control: Stateful<Div>) -> Stateful<Div> {
        self.track_with_ring(control, RingPlacement::InsideRow)
    }

    fn track_with_ring(&self, control: Stateful<Div>, placement: RingPlacement) -> Stateful<Div> {
        let focus = self.handle.clone();
        let colors = self.colors;
        let keyboard_only = self.keyboard_only;
        let reveal = self.reveal.clone();
        control.track_focus(&focus).when(keyboard_only, |d| d.relative()).child(
            canvas(
                move |bounds, _, _| {
                    if let Some(reveal) = &reveal {
                        reveal.bounds.set(Some(placement.reveal_bounds(bounds)));
                    }
                },
                move |bounds, (), window, _| {
                    // Use exact focus, not focus within, selection, or the appearance of a hovered control.
                    if window.is_window_active()
                        && focus.is_focused(window)
                        && (!keyboard_only || window.last_input_was_keyboard())
                    {
                        paint_ring(window, bounds, placement, colors);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }

    pub(super) fn with_bounds<E: ParentElement + Styled>(&self, element: E) -> E {
        let Some(reveal) = self.reveal.clone() else { return element };
        element.relative().child(
            canvas(
                move |bounds, _, _| {
                    // Report the whole control, even when it is clipped or its editor wants to reveal a caret.
                    reveal.bounds.set(Some(bounds));
                },
                |_, (), _, _| (),
            )
            .absolute()
            .inset_0(),
        )
    }
}

fn tab_offset(control: Bounds<Pixels>, viewport: Bounds<Pixels>, offset: Pixels, max: Pixels) -> Pixels {
    let delta = if control.top() < viewport.top() || control.size.height > viewport.size.height {
        viewport.top() - control.top()
    } else {
        (viewport.bottom() - control.bottom()).min(px(0.0))
    };
    (offset + delta).clamp(-max, px(0.0))
}

impl SettingsWindow {
    pub(super) fn detail_focus(&self, handle: FocusHandle) -> DetailFocus {
        self.control_detail_focus(handle, self.detail_tab_reveal.as_ref())
    }

    pub(super) fn theme_detail_focus(&self, handle: FocusHandle) -> DetailFocus {
        self.control_detail_focus(handle, self.theme_editor.as_ref().and_then(|editor| editor.tab_reveal.as_ref()))
    }

    fn control_detail_focus(&self, handle: FocusHandle, pending: Option<&Rc<TabReveal>>) -> DetailFocus {
        let reveal = pending.filter(|reveal| reveal.target == handle).cloned();
        let colors = if self.high_contrast {
            FocusColors::new(&self.interface_theme())
        } else if self.data.tint_with_theme {
            FocusColors::new(self.displayed_theme())
        } else {
            NEUTRAL_FOCUS[usize::from(self.data.effective_dark(self.system_dark))]
        };
        DetailFocus { handle, reveal, colors, keyboard_only: false }
    }

    pub(super) fn secondary_element(&self, element: Stateful<Div>, cx: &App) -> Stateful<Div> {
        let handle = self.control_focus(Element::id(&element).expect("Settings control id"), cx);
        self.detail_focus(handle).keyboard_only().track(element)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn secondary_button(
        &self,
        id: impl Into<ElementId>,
        label: &str,
        style: kit::ButtonStyle,
        enabled: bool,
        theme: &Theme,
        cx: &App,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Control {
        self.secondary_control(kit::button(id, label, style, enabled, theme, on_click), cx)
    }

    pub(super) fn secondary_control(&self, control: Control, cx: &App) -> Control {
        // A running action can disable its button without moving focus. It still leaves the Tab order.
        let handle = self.control_focus(control.id().expect("Settings control id"), cx).tab_stop(control.enabled());
        control.map_element(|d| self.detail_focus(handle).keyboard_only().track(d))
    }

    /// Moves the keyboard onto `next` when `removed` is about to leave the tree.
    ///
    /// A secondary control that removes itself, such as the sidebar text size
    /// reset turning into a spacer, keeps its focus handle but stops being a
    /// Tab stop. Without this, the next Tab starts again from the top of
    /// Settings instead of from where the user was.
    pub(super) fn focus_after_removal(
        &self,
        removed: &FocusHandle,
        next: FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) {
        if removed.is_focused(window) {
            next.focus(window, cx);
        }
    }

    /// Scrolls the page to the control with the keyboard once it has been drawn.
    pub(super) fn reveal_focused(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.searching() {
            self.detail_tab_reveal = window.focused(cx).map(TabReveal::new);
            cx.notify();
        }
    }

    pub(super) fn reveal_detail_tab(&self, scroll: ScrollHandle, cx: &Context<Self>) -> Option<AnyElement> {
        Some(Self::render_tab_reveal(self.detail_tab_reveal.clone()?, scroll, RevealScope::Detail, cx))
    }

    pub(super) fn reveal_theme_tab(&self, scroll: ScrollHandle, cx: &Context<Self>) -> Option<AnyElement> {
        let reveal = self.theme_editor.as_ref()?.tab_reveal.clone()?;
        Some(Self::render_tab_reveal(reveal, scroll, RevealScope::Theme, cx))
    }

    fn render_tab_reveal(
        reveal: Rc<TabReveal>,
        scroll: ScrollHandle,
        scope: RevealScope,
        cx: &Context<Self>,
    ) -> AnyElement {
        let entity = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                let control = reveal.bounds.get();
                let viewport = bounds.intersect(&scroll.bounds()).intersect(&window.content_mask().bounds);
                window.defer(cx, move |window, cx| {
                    let _ = entity.update(cx, |sw, cx| {
                        let pending = match scope {
                            RevealScope::Detail => &mut sw.detail_tab_reveal,
                            RevealScope::Theme => {
                                let Some(editor) = sw.theme_editor.as_mut() else { return };
                                &mut editor.tab_reveal
                            }
                        };
                        if !pending.as_ref().is_some_and(|current| Rc::ptr_eq(current, &reveal)) {
                            return;
                        }
                        *pending = None;
                        if let Some(control) = control
                            && !viewport.is_empty()
                            && window.is_window_active()
                            && reveal.target.is_focused(window)
                        {
                            let offset = scroll.offset();
                            let y = tab_offset(control, viewport, offset.y, scroll.max_offset().y);
                            if y != offset.y {
                                scroll.set_offset(point(offset.x, y));
                                cx.notify();
                            }
                        }
                    });
                });
            },
            |_, (), _, _| (),
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn focus_ring_has_contrast_on_tinted_and_neutral_surfaces() {
        for dark in [false, true] {
            let themed = FocusColors::new(&Theme::for_appearance(dark));
            for colors in [themed, NEUTRAL_FOCUS[usize::from(dark)]] {
                let (outer, inner) = colors.bands();
                assert!(inner.is_none());
                for surface in colors.surfaces() {
                    assert!(contrast_ratio(outer, surface) >= MIN_CONTRAST);
                }
            }
        }
    }

    #[::core::prelude::v1::test]
    fn focus_ring_contrasts_with_the_search_tinted_segment_track_and_edge() {
        let mut theme = Theme::kiln();
        theme.chrome = 0x8c3a0a;
        theme.raised = 0xa34d1b;
        theme.accent = 0xd9d4c8;
        let (outer, inner) = FocusColors::new(&theme).bands();
        for surface in [0xaa5b2d, 0xb26a40, 0xb16c43, 0xb87954] {
            let ratio = contrast_ratio(outer, surface).max(inner.map_or(0.0, |ink| contrast_ratio(ink, surface)));
            assert!(ratio >= 3.0, "contrast {ratio:.2}:1 against #{surface:06x}");
        }
    }

    #[::core::prelude::v1::test]
    fn focus_ring_uses_two_bands_when_one_cannot_contrast_with_all_surfaces() {
        let colors = FocusColors { accent: 0x777777, row: 0, chrome: 0xffffff, ..FocusColors::new(&Theme::kiln()) };
        let (outer, inner) = colors.bands();
        let inner = inner.expect("one ink cannot contrast with these surfaces");
        for surface in colors.surfaces() {
            assert!(contrast_ratio(outer, surface).max(contrast_ratio(inner, surface)) >= MIN_CONTRAST);
        }
    }

    #[::core::prelude::v1::test]
    fn tab_reveals_the_outline_when_the_control_meets_the_viewport_edge() {
        let viewport = Bounds::new(point(px(0.0), px(0.0)), size(px(100.0), px(100.0)));
        let control = Bounds::new(point(px(14.0), px(80.0)), size(px(36.0), px(20.0)));
        let offset =
            |placement: RingPlacement| tab_offset(placement.reveal_bounds(control), viewport, px(0.0), px(200.0));
        assert_eq!(offset(RingPlacement::Outside), -(RING_WIDTH + RING_GAP));
        assert_eq!(offset(RingPlacement::InsideRow), px(0.0));
    }

    #[::core::prelude::v1::test]
    fn tab_reveals_only_the_clipped_amount() {
        let rect = |y| Bounds::new(point(px(0.0), px(y)), size(px(50.0), px(20.0)));
        let viewport = Bounds::new(point(px(0.0), px(10.0)), size(px(80.0), px(100.0)));
        let offset = |y| tab_offset(rect(y), viewport, px(-60.0), px(200.0));
        assert_eq!(offset(11.0), px(-60.0));
        assert_eq!(offset(96.0), px(-66.0));
        assert_eq!(offset(2.0), px(-52.0));
    }
}
