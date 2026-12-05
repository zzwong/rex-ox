//! Pointer capture and the drop preview for a tiled pane. The server owns the layout.

use gpui_kit::{
    AnyElement, BorderStyle, Bounds, ContentMask, Context, DispatchPhase, IntoElement, MouseButton, MouseDownEvent,
    MouseUpEvent, ParentElement, Pixels, Point, SharedString, Size, Styled, Window, canvas, div,
    prelude::FluentBuilder, px, quad,
};

use super::{Drag, Workspace};
use crate::{
    history::Location,
    stage::{RADIUS, float_drawn_bounds},
    theme::{Theme, alpha, color},
    toolbar::PaneDropStripHit,
};

pub(super) mod hover;
mod presentation;
pub(crate) use presentation::Presentation;
pub(super) mod protocol;
#[cfg(test)]
mod tests;

pub struct Capture {
    connection: u64,
    incarnation: u64,
    session: String,
    window: String,
    source: String,
    navigation: u64,
    focus_before_drag: Option<Location>,
    hover: hover::Hover,
    painted_tab: bool,
    area: Bounds<Pixels>,
    title: SharedString,
    press: Point<Pixels>,
    pointer: Option<Point<Pixels>>,
    started: bool,
    other_button_released: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReleaseSuppression {
    Held,
    UnknownButton,
    Released,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Zone {
    Left,
    Right,
    Top,
    Bottom,
    Middle,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Target {
    Tile { window: String, block: String, zone: Zone },
    Tab { window: String },
    NewTab,
}

#[derive(Debug, PartialEq, Eq)]
enum Release {
    Cancel,
    Focus,
    Drop(Target),
}

impl Capture {
    fn moved(&mut self, at: Point<Pixels>) {
        self.started |= self.past_threshold(at);
        self.pointer = Some(at);
    }

    fn past_threshold(&self, at: Point<Pixels>) -> bool {
        let delta = at - self.press;
        delta.x.as_f32().powi(2) + delta.y.as_f32().powi(2) > 4.0_f32.powi(2)
    }

    fn plan_release(
        &self,
        at: Point<Pixels>,
        valid: bool,
        on_source: bool,
        target: impl FnOnce() -> Option<Target>,
    ) -> Release {
        if !valid {
            Release::Cancel
        } else if self.started || self.past_threshold(at) {
            target().map_or(Release::Cancel, Release::Drop)
        } else if on_source {
            Release::Focus
        } else {
            Release::Cancel
        }
    }

    fn active_pointer(&self) -> Option<Point<Pixels>> {
        self.pointer.filter(|_| self.started)
    }

    fn painted_pointer(&self, mouse: Point<Pixels>) -> Option<Point<Pixels>> {
        self.active_pointer().filter(|at| *at == mouse)
    }
}

impl Zone {
    fn at(r: Bounds<Pixels>, p: Point<Pixels>) -> Self {
        let x = ((p.x - r.left()) / r.size.width).clamp(0.0, 1.0);
        let y = ((p.y - r.top()) / r.size.height).clamp(0.0, 1.0);
        let across = x.min(1.0 - x);
        let down = y.min(1.0 - y);
        if across <= 0.25 && across <= down {
            if x < 0.5 { Self::Left } else { Self::Right }
        } else if down <= 0.25 {
            if y < 0.5 { Self::Top } else { Self::Bottom }
        } else {
            Self::Middle
        }
    }

    fn preview(self, mut r: Bounds<Pixels>) -> Bounds<Pixels> {
        match self {
            Self::Left | Self::Right => {
                r.size.width /= 2.0;
                if self == Self::Right {
                    r.origin.x += r.size.width;
                }
            }
            Self::Top | Self::Bottom => {
                r.size.height /= 2.0;
                if self == Self::Bottom {
                    r.origin.y += r.size.height;
                }
            }
            Self::Middle => {}
        }
        r
    }
}

fn tile_at<'a>(
    tiles: impl DoubleEndedIterator<Item = (&'a str, Bounds<Pixels>)> + Clone,
    at: Point<Pixels>,
    gap: Pixels,
) -> Option<(&'a str, Bounds<Pixels>)> {
    // Use draw order if tiles overlap during an animation.
    if let Some(tile) = tiles.clone().rfind(|(_, r)| r.contains(&at)) {
        return Some(tile);
    }
    let gap = gap.as_f32();
    let mut sides = [[(f32::INFINITY, f32::INFINITY); 2]; 4];
    let mut nearest = None;
    for tile @ (_, r) in tiles {
        let [left, right, above, below] =
            [at.x - r.right(), r.left() - at.x, at.y - r.bottom(), r.top() - at.y].map(Pixels::as_f32);
        let dx = left.max(right).max(0.0);
        let dy = above.max(below).max(0.0);
        if dx > gap || dy > gap {
            continue;
        }
        // Each side of a gutter must span the pointer on the other axis.
        // Two tiles can span it at a junction; a lone corner cannot. Keep
        // the nearest transverse edge in each direction, breaking ties by depth.
        for ([start, end], (edge, before, after)) in sides.iter_mut().zip([
            (left, above, below),
            (right, above, below),
            (above, left, right),
            (below, left, right),
        ]) {
            if edge >= 0.0 {
                let from_start = (before.max(0.0), edge);
                if after <= 0.0 && from_start < *start {
                    *start = from_start;
                }
                let from_end = (after.max(0.0), edge);
                if before <= 0.0 && from_end < *end {
                    *end = from_end;
                }
            }
        }
        let distance = dx * dx + dy * dy;
        if nearest.is_none_or(|(d, _)| distance < d) {
            nearest = Some((distance, tile));
        }
    }
    let [left, right, above, below] =
        sides.map(|[(before, start), (after, end)]| if before + after <= gap { start.max(end) } else { f32::INFINITY });
    if left + right <= gap || above + below <= gap { nearest.map(|(_, tile)| tile) } else { None }
}

fn tiled_contains(window: rex_core::view::Window<'_>, block: &str) -> bool {
    window.raw()["layers"].as_array().into_iter().flatten().any(|layer| {
        layer["kind"] == "tiled"
            && layer["blocks"].as_array().is_some_and(|blocks| blocks.iter().any(|b| b["block_id"] == block))
    })
}

fn zoomed(window: rex_core::view::Window<'_>) -> bool {
    window.tiled_zoomed_block_id().is_some() || window.fullscreen_zoomed_block_id().is_some()
}

impl Workspace {
    pub(crate) fn tiled_drag_obscured(&self) -> bool {
        self.drag_obscured_by_overlay() || self.surface.find.is_some() || self.resume_card.is_some()
    }

    pub(crate) fn can_drag_tiled(&self, block: &str) -> bool {
        let caps = self.pane_drop_capabilities();
        if !(caps.move_block || caps.swap_blocks) || self.terminals.is_suppressed(block) {
            return false;
        }
        let Some(window) = self.snapshot().active_window().filter(|w| !zoomed(*w)) else { return false };
        if self.surface.stage_window.as_deref() != window.id() || self.surface.placement.float_of(block).is_some() {
            return false;
        }
        self.focused_block().as_deref() != Some(block) || window.blocks().count() == 1
    }

    pub(crate) fn arm_tiled_drag(&mut self, source: String, at: Point<Pixels>) -> bool {
        if self.surface.stage_frame.is_none()
            || !self.can_drag_tiled(&source)
            || self.was_destroyed()
            || self.tiled_drag_obscured()
            || self.last_direct_epoch() != self.accepted_epoch()
        {
            return false;
        }
        let Some(active) = self.snapshot().active_window() else { return false };
        let Some(window) = active.id().map(str::to_owned) else { return false };
        self.surface.hover_focus.cancel();
        self.surface.header_press = None;
        self.sidebar_top_press = None;
        self.title_press = false;
        let title = self.block_presentation(&source).title.into();
        self.surface.drag = Some(Drag::Tiled(Box::new(Capture {
            connection: self.accepted_epoch(),
            incarnation: self.incarnation(),
            session: self.shown_id().to_owned(),
            hover: hover::Hover::new(window.clone()),
            painted_tab: true,
            window,
            source,
            navigation: self.navigation,
            focus_before_drag: self.location(),
            area: self.surface.stage_area,
            title,
            press: at,
            pointer: Some(at),
            started: false,
            other_button_released: false,
        })));
        true
    }

    fn tiled_capture_current(&self, capture: &Capture) -> bool {
        !self.was_destroyed()
            && !self.tiled_drag_obscured()
            && !capture.hover.failed_switch()
            && capture.incarnation == self.incarnation()
            && capture.connection == self.last_direct_epoch()
            && self.current_control(capture.connection)
            && capture.session == self.shown_id()
            && capture.area == self.surface.stage_area
            && capture.navigation == self.navigation
            && !self.terminals.is_suppressed(&capture.source)
            && self.snapshot().window(&capture.window).is_some_and(|w| !zoomed(w) && tiled_contains(w, &capture.source))
    }

    pub(super) fn validate_tiled_drag(&mut self) {
        let Some(Drag::Tiled(capture)) = &self.surface.drag else { return };
        let valid = self.tiled_capture_current(capture);
        let Some(Drag::Tiled(mut capture)) = self.surface.drag.take() else { unreachable!() };
        let active = self.snapshot().active_window().filter(|w| !zoomed(*w)).and_then(|w| w.id());
        let keep = active.filter(|_| valid).is_some_and(|id| {
            capture.painted_tab &= id == capture.hover.shown;
            capture.hover.observe(id)
        });
        self.surface.drag = Some(Drag::Tiled(capture));
        if !keep {
            self.cancel_tiled_drag();
        }
    }

    pub(crate) fn note_tiled_drag_stage_painted(&mut self) {
        if let Some(Drag::Tiled(capture)) = &mut self.surface.drag {
            capture.painted_tab = self.surface.stage_window.as_deref() == Some(&capture.hover.shown);
        }
    }

    pub(super) fn close_tiled_source(&mut self, block: &str) {
        if matches!(&self.surface.drag, Some(Drag::Tiled(capture)) if capture.source == block) {
            self.cancel_tiled_drag();
        }
    }

    pub(crate) fn cancel_tiled_drag(&mut self) -> bool {
        let Some(Drag::Tiled(capture)) = &self.surface.drag else { return false };
        capture.hover.stop();
        self.surface.tiled_release_pending = Some(if capture.other_button_released {
            ReleaseSuppression::UnknownButton
        } else {
            ReleaseSuppression::Held
        });
        self.surface.drag = None;
        true
    }

    pub(crate) fn tiled_pointer_captured(&self) -> bool {
        matches!(self.surface.drag, Some(Drag::Tiled(_)))
            || matches!(
                self.surface.tiled_release_pending,
                Some(ReleaseSuppression::Held | ReleaseSuppression::UnknownButton)
            )
    }

    pub(crate) fn divider_hover_blocked_for_drop(&mut self, at: Point<Pixels>, tiled: bool) -> bool {
        let tiled_blocked = self.surface.tiled_drop_presentation.tiled_divider_hover_blocked(at);
        self.tiled_pointer_captured() || (tiled && tiled_blocked)
    }

    fn swallow_tiled_release(&mut self, button: MouseButton) -> bool {
        button == MouseButton::Left && self.surface.tiled_release_pending.take().is_some()
    }

    pub(crate) fn tiled_pointer_left(&mut self) -> bool {
        if self.surface.tiled_release_pending == Some(ReleaseSuppression::UnknownButton) {
            self.surface.tiled_release_pending = Some(ReleaseSuppression::Released);
            return true;
        }
        let Some(Drag::Tiled(capture)) = &mut self.surface.drag else { return false };
        capture.hover.point_at(None, std::time::Instant::now());
        capture.pointer.take().is_some()
    }

    pub(crate) fn move_tiled_drag(
        &mut self,
        at: Point<Pixels>,
        pressed: Option<MouseButton>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Drag::Tiled(capture)) = &mut self.surface.drag else {
            if let Some(pending) = &mut self.surface.tiled_release_pending {
                let next = match (*pending, pressed) {
                    (ReleaseSuppression::Held, None) => ReleaseSuppression::Released,
                    (ReleaseSuppression::UnknownButton, Some(MouseButton::Left)) => ReleaseSuppression::Held,
                    (pending, _) => pending,
                };
                if *pending != next && next == ReleaseSuppression::Released {
                    cx.notify();
                }
                *pending = next;
                return next != ReleaseSuppression::Released;
            }
            return false;
        };
        if pressed == Some(MouseButton::Left) {
            capture.other_button_released = false;
        }
        if pressed.is_none() && !capture.other_button_released {
            self.cancel_tiled_drag();
            self.surface.tiled_release_pending = Some(ReleaseSuppression::Released);
            cx.notify();
            return false;
        }
        capture.moved(at);
        self.toolbar_pointer_at(at, window, cx);
        self.update_tiled_hover(window, cx);
        true
    }

    pub(crate) fn release_tiled_drag(
        &mut self,
        ev: &MouseUpEvent,
        stage_hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.swallow_tiled_release(ev.button) {
            return true;
        }
        if let Some(pending) = &mut self.surface.tiled_release_pending
            && *pending != ReleaseSuppression::Released
        {
            *pending = ReleaseSuppression::UnknownButton;
            return true;
        }
        let Some(Drag::Tiled(capture)) = &mut self.surface.drag else { return false };
        if ev.button != MouseButton::Left {
            // Wayland can clear the only pressed-button slot on another button's release.
            capture.other_button_released = true;
            return true;
        }
        let Some(Drag::Tiled(capture)) = self.surface.drag.take() else { unreachable!() };
        capture.hover.stop();
        let at = ev.position;
        self.surface.tiled_drop_presentation.release_at = Some(at);
        let valid = window.is_window_active() && self.tiled_capture_current(&capture);
        let on_source = stage_hovered
            && !self.tiled_point_obscured(at, window)
            && self.surface.painted.iter().any(|(block, r)| block == &capture.source && r.contains(&at));
        match capture.plan_release(at, valid, on_source, || {
            self.strip_target(&capture, at)
                .or_else(|| stage_hovered.then(|| self.tiled_target(&capture, at, window).map(|hit| hit.0)).flatten())
        }) {
            Release::Cancel => {}
            Release::Focus => {
                self.surface.focus.focus(window, cx);
                self.close_find(window, cx);
                self.focus_pane(&capture.source, cx);
            }
            Release::Drop(target) => self.enqueue_pane_drop(&capture, target, at),
        }
        true
    }

    fn strip_target(&self, capture: &Capture, at: Point<Pixels>) -> Option<Target> {
        match self.pane_drop_strip_hit(at)? {
            PaneDropStripHit::Tab(window) if window != capture.window && self.tab_drop_supported(&window) => {
                Some(Target::Tab { window })
            }
            PaneDropStripHit::NewTab if self.new_tab_drop_supported() => Some(Target::NewTab),
            _ => None,
        }
    }

    pub(crate) fn tiled_drag_strip_preview(&self) -> Option<PaneDropStripHit> {
        let Some(Drag::Tiled(capture)) = &self.surface.drag else {
            return self.new_tab_drop_pending().then_some(PaneDropStripHit::NewTab);
        };
        match self.strip_target(capture, capture.active_pointer()?)? {
            Target::Tab { window } => Some(PaneDropStripHit::Tab(window)),
            Target::NewTab => Some(PaneDropStripHit::NewTab),
            Target::Tile { .. } => None,
        }
    }

    fn tiled_target(&self, capture: &Capture, at: Point<Pixels>, window: &Window) -> Option<(Target, Bounds<Pixels>)> {
        let active = capture.hover.shown.as_str();
        if !capture.painted_tab
            || !capture.hover.tile_targets_ready()
            || self.surface.stage_window.as_deref() != Some(active)
            || !capture.area.contains(&at)
            || self.tiled_point_obscured(at, window)
        {
            return None;
        }
        let tiles = self.surface.painted.iter().filter_map(|(b, r)| {
            (self.surface.placement.float_of(b).is_none() && r.size.width > px(0.0) && r.size.height > px(0.0))
                .then_some((b.as_str(), *r))
        });
        let (block, bounds) = tile_at(tiles, at, px(self.gap()))?;
        let zone = Zone::at(bounds, at);
        let caps = self.pane_drop_capabilities();
        let swap = zone == Zone::Middle && active == capture.window;
        if block == capture.source
            || self.terminals.is_suppressed(block)
            || (active != capture.window && !self.cross_tab_tile_drop_supported())
            || !(if swap { caps.swap_blocks } else { caps.move_block })
        {
            return None;
        }
        let preview = if zone == Zone::Middle && !swap { Zone::Left } else { zone };
        Some((Target::Tile { window: active.to_owned(), block: block.to_owned(), zone }, preview.preview(bounds)))
    }

    fn tiled_point_obscured(&self, at: Point<Pixels>, window: &Window) -> bool {
        self.over_folding_toolbar(at, window)
            || self.surface.float_shelf.covers_point(at)
            || self.surface.float_shelf.silhouettes().iter().any(|f| f.bounds.contains(&at))
            || self.surface.placement.floats.iter().any(|f| {
                !self.surface.float_shelf.hides_float(&f.layer)
                    && float_drawn_bounds(f, &self.surface.painted, Point::default()).contains(&at)
            })
    }

    pub(crate) fn paint_tiled_drop(&self, stage_hovered: bool, window: &mut Window) {
        let Some(Drag::Tiled(capture)) = &self.surface.drag else { return };
        if stage_hovered
            && let Some(at) = capture.painted_pointer(window.mouse_position())
            && let Some((Target::Tile { zone, .. }, preview)) = self.tiled_target(capture, at, window)
        {
            let swap = zone == Zone::Middle && capture.hover.shown == capture.window;
            const DROP_BLUE: u32 = 0x589cff;
            window.with_content_mask(Some(ContentMask { bounds: capture.area }), |window| {
                window.paint_quad(quad(
                    preview,
                    px(if swap { RADIUS } else { 5.0 }),
                    alpha(DROP_BLUE, 0.23),
                    px(2.0),
                    color(DROP_BLUE),
                    BorderStyle::Solid,
                ));
            });
        }
    }

    pub(crate) fn tiled_drag_ghost(
        &self,
        theme: &Theme,
        frame_origin: Point<Pixels>,
        viewport: Size<Pixels>,
    ) -> Option<AnyElement> {
        let Some(Drag::Tiled(capture)) = &self.surface.drag else { return None };
        let (top, inset, from_right, width) = ghost_position(capture.active_pointer()? - frame_origin, viewport);
        Some(
            div()
                .absolute()
                .map(|d| if from_right { d.right(inset) } else { d.left(inset) })
                .top(top)
                .max_w(width)
                .h(GHOST_HEIGHT)
                .flex()
                .items_center()
                .px(px(9.0))
                .rounded_full()
                .bg(color(theme.raised))
                .border_1()
                .border_color(alpha(theme.faint, 0.5))
                .text_color(color(theme.text))
                .child(div().truncate().child(capture.title.clone()))
                .into_any_element(),
        )
    }
}

const GHOST_HEIGHT: Pixels = px(26.0);

fn ghost_position(at: Point<Pixels>, viewport: Size<Pixels>) -> (Pixels, Pixels, bool, Pixels) {
    let gap_y = px(14.0);
    let limit = (viewport.height - GHOST_HEIGHT).max(px(0.0));
    let top = if at.y + gap_y <= limit { at.y + gap_y } else { at.y - gap_y - GHOST_HEIGHT };
    let right = (viewport.width - at.x - px(12.0)).clamp(px(0.0), viewport.width);
    let left = (at.x - px(12.0)).clamp(px(0.0), viewport.width);
    let preferred = px(240.0);
    let from_right = right < preferred && left > right;
    let available = if from_right { left } else { right };
    (top.clamp(px(0.0), limit), viewport.width - available, from_right, available.min(preferred))
}

pub(crate) fn hover_input(cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let this = cx.entity().downgrade();
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            let _ = this.update(cx, |ws, cx| ws.update_tiled_hover(window, cx));
        },
    )
    .absolute()
    .size(px(0.0))
}

/// The stage can disappear if the session changes or its last pane closes. Keep
/// swallowing the captured release at the window until a new press supersedes it.
pub(crate) fn cancelled_release_input(cx: &Context<Workspace>) -> impl IntoElement + use<> {
    let this = cx.entity().downgrade();
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            let pressed = this.clone();
            window.on_mouse_event(move |ev: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = pressed.update(cx, |ws, cx| {
                        ws.cancel_tiled_drag();
                        if ws.surface.tiled_release_pending.take().is_some() {
                            cx.notify();
                        }
                    });
                }
            });
            let released = this.clone();
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    let _ = released.update(cx, |ws, cx| {
                        if ws.swallow_tiled_release(ev.button) {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                }
            });
        },
    )
    .absolute()
    .size(px(0.0))
}
