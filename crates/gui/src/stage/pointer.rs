//! Routes pointer events through the stage's painted geometry. Stage paint installs
//! the listeners and refreshes link hover against the just-painted grid.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use ghostty_vt::{
    mouse,
    screen::{Screen, TrackedGridRef},
    terminal::PointSpace,
};
use gpui_kit::{assets::IconName, prelude::*, *};
use rex_core::pane::{MouseHit, PanePoint, Wheel};

use crate::{
    contextmenu::Entry,
    drag_resize::{
        FloatHeaderRelease, Target, divider_geometry, float_drag_start, float_geometry, float_header_release,
    },
    float_resize::{self, FloatDrag},
    float_shelf::{Press as ShelfPress, Release as ShelfRelease, Target as ShelfTarget},
    header,
    links::{self, Hover, Projection},
    settings::CustomSchemes,
    split::Divider,
    term::{LinkViewRevision, PresentedTerm, Term},
    workspace::{
        Command, Drag, PointerWriteTarget, SelectionDrag, Workspace,
        mouse_reports::{MouseMode, ReportPress},
    },
};

use super::{
    GridView, StageHits,
    sidebar_swipe::{Outcome, Target as SwipeTarget},
};

/// gpui_platform_linux uses SCROLL_LINES for X11 buttons 4–7 and Wayland AxisDiscrete/AxisValue120.
const GPUI_LINES_PER_DETENT: f64 = 3.0;

pub struct HeldReports {
    // Keep the press grid available if the pane stops being drawn.
    grid: GridView,
    presses: [Option<ReportPress>; 3],
}

impl HeldReports {
    // Match Ghostty's motion priority, independent of press order.
    const BUTTONS: [mouse::Button; 3] = [mouse::Button::Left, mouse::Button::Right, mouse::Button::Middle];

    fn new(grid: GridView, button: mouse::Button, press: ReportPress) -> Self {
        let mut held = Self { grid, presses: [None, None, None] };
        *held.slot(button) = Some(press);
        held
    }

    pub(crate) fn check_recovery_mode(&mut self, mode: Option<MouseMode>) {
        for press in self.presses.iter_mut().flatten() {
            press.check_recovery_mode(mode);
        }
    }

    fn slot(&mut self, button: mouse::Button) -> &mut Option<ReportPress> {
        &mut self.presses[Self::BUTTONS.iter().position(|&b| b == button).expect("physical mouse button")]
    }

    fn first(&self) -> Option<(mouse::Button, &ReportPress)> {
        Self::BUTTONS.into_iter().zip(&self.presses).find_map(|(button, press)| Some((button, press.as_ref()?)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScrollRoute {
    History,
    Report,
    Arrows,
    Precise,
}

#[derive(Clone, Copy)]
pub struct ScrollRows {
    pub(super) route: ScrollRoute,
    pending: f32,
    wheel: ReportWheel,
}

impl ScrollRows {
    fn new(route: ScrollRoute) -> Self {
        Self { route, pending: 0.0, wheel: ReportWheel::default() }
    }

    fn with_route<T>(
        state: &mut HashMap<String, Self>,
        block: &str,
        route: ScrollRoute,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let acc = if let Some(acc) = state.get_mut(block) {
            acc
        } else {
            state.entry(block.to_owned()).or_insert_with(|| Self::new(route))
        };
        if acc.route != route {
            *acc = Self::new(route);
        }
        f(acc)
    }

    fn push(&mut self, dy: f32) -> isize {
        self.pending += dy;
        let rows = self.pending.trunc() as isize;
        self.pending -= rows as f32;
        rows
    }
}

#[derive(Clone, Copy, Default)]
struct ReportWheel {
    x: WheelAxis,
    y: WheelAxis,
}

#[derive(Clone, Copy, Default)]
struct WheelAxis {
    pending: f64,
    units_per_step: f64,
}

impl WheelAxis {
    fn push(&mut self, delta: f64, units_per_step: f64) -> isize {
        if delta == 0.0 || !delta.is_finite() || !units_per_step.is_finite() || units_per_step <= 0.0 {
            return 0;
        }
        // Keep the remainder in source units so six half-lines add to exactly
        // one three-line detent. Rescale only when the input units change.
        if self.units_per_step != units_per_step {
            if self.pending != 0.0 {
                self.pending = self.pending / self.units_per_step * units_per_step;
            }
            self.units_per_step = units_per_step;
        }
        let total = self.pending + delta;
        let steps = total / units_per_step;
        let nearest = steps.round();
        // GPUI delivers f32 deltas. At a whole-step boundary, discard the
        // rounding residue on either side so it cannot affect the next notch.
        if nearest != 0.0 && (steps - nearest).abs() <= f64::from(f32::EPSILON) * nearest.abs() {
            self.pending = 0.0;
            return nearest as isize;
        }
        self.pending = total % units_per_step;
        steps.trunc() as isize
    }
}

impl ReportWheel {
    fn units(delta: ScrollDelta, cell: Size<Pixels>, shift: bool) -> (Point<f64>, Size<f64>) {
        let (x, y, width, height) = match delta {
            // Vertical reports follow rows; horizontal reports follow detents.
            ScrollDelta::Lines(l) => (f64::from(l.x), f64::from(l.y), GPUI_LINES_PER_DETENT, 1.0),
            ScrollDelta::Pixels(p) => (
                f64::from(p.x.as_f32()),
                f64::from(p.y.as_f32()),
                f64::from(cell.width.as_f32()),
                f64::from(cell.height.as_f32()),
            ),
        };
        // The platform sends Shift-wheel on the horizontal axis for local
        // scrolling. Terminal programs expect a vertical report with Shift.
        let delta = if shift && (y == 0.0 || !y.is_finite()) { point(0.0, x) } else { point(x, y) };
        (delta, size(width, height))
    }

    fn push(&mut self, (delta, step): (Point<f64>, Size<f64>)) -> (isize, isize) {
        (self.x.push(delta.x, step.width), self.y.push(delta.y, step.height))
    }
}

fn within_click(start: Point<Pixels>, end: Point<Pixels>) -> bool {
    (end.x - start.x).abs() < px(4.0) && (end.y - start.y).abs() < px(4.0)
}

fn wheel_delta(delta: ScrollDelta, line_h: Pixels) -> f32 {
    match delta {
        ScrollDelta::Pixels(p) => p.y.as_f32() / line_h.as_f32(),
        ScrollDelta::Lines(l) => l.y,
    }
}

fn scroll_route(smooth: bool, primary_ready: bool, busy: bool, wheel: Wheel) -> ScrollRoute {
    match wheel {
        Wheel::Report => ScrollRoute::Report,
        Wheel::Arrows => ScrollRoute::Arrows,
        Wheel::Scrollback if smooth && primary_ready && !busy => ScrollRoute::Precise,
        Wheel::Scrollback => ScrollRoute::History,
    }
}

struct WheelEffect {
    repaint: bool,
    program_rows: isize,
}

fn scroll_in_pane(
    term: &mut PresentedTerm<'_>,
    accumulators: &mut HashMap<String, ScrollRows>,
    block: &str,
    route: ScrollRoute,
    event: &ScrollEvent,
    line_h: Pixels,
) -> Option<WheelEffect> {
    let dy = wheel_delta(event.delta, line_h);
    if !dy.is_finite() || dy == 0.0 {
        return None;
    }
    if route == ScrollRoute::Precise {
        accumulators.remove(block);
        term.smooth_scroll(f64::from(dy));
        return Some(WheelEffect { repaint: true, program_rows: 0 });
    }
    let mut repaint = term.align_scroll();
    let mut program_rows = ScrollRows::with_route(accumulators, block, route, |acc| acc.push(dy));
    if route == ScrollRoute::History && program_rows != 0 {
        term.scroll_rows(-program_rows);
        repaint = true;
        program_rows = 0;
    }
    Some(WheelEffect { repaint, program_rows })
}

/// How often a selection dragged past an edge scrolls a row.
const AUTOSCROLL: Duration = Duration::from_millis(50);

impl Workspace {
    pub(crate) fn valid_shelf_press(&self, press: &ShelfPress) -> bool {
        self.palette.is_none()
            && self.surface.menu.is_none()
            && self.settings.minimized_float_corner == press.original()
            && self.valid_shelf_target(&press.tab, &press.target)
    }

    pub(crate) fn cancel_shelf_press(&mut self) -> bool {
        if matches!(self.surface.drag, Some(Drag::MinimizedFloat(_))) {
            self.surface.drag = None;
            true
        } else {
            false
        }
    }

    pub(super) fn register_mouse(&mut self, hits: &StageHits, window: &mut Window, cx: &mut Context<Self>) {
        let stage = hits.stage.clone();
        let this = cx.entity().downgrade();
        let key = self.surface.key;
        if !self.stage_pointer_in(window) {
            return;
        }
        let main = key.allows_stage_input();
        window.on_mouse_event({
            let (this, stage) = (this.clone(), stage.clone());
            move |ev: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    let _ = key.update(&this, cx, |ws, cx| {
                        ws.surface.momentum.stop();
                        ws.dismiss_title_card(cx);
                        if main {
                            ws.sidebar_swipe.reset();
                        }
                        if ws.press_during_file_drag(ev.button, cx)
                            || (ev.button != MouseButton::Left && ws.pane_drag_captures_pointer())
                            || ws.press_held_report(ev)
                        {
                            cx.stop_propagation();
                        }
                    });
                } else if stage.is_hovered(window) {
                    let _ = key.update(&this, cx, |ws, cx| ws.mouse_down(ev, window, cx));
                }
            }
        });
        // Quick Terminal tracks its top edge independently of the stage.
        let track_toolbar = main && !self.is_quick_terminal();
        window.on_mouse_event({
            let this = this.clone();
            move |ev: &MouseExitEvent, phase, window, cx| {
                let _ = key.update(&this, cx, |ws, cx| {
                    if phase == DispatchPhase::Capture {
                        if main {
                            ws.sidebar_swipe = Default::default();
                        }
                    } else {
                        ws.lent_shelf_hover(None, cx);
                        ws.surface.hover_focus.left();
                        let drag_changed = ws.leave_cancelled_pane_drag()
                            | ws.tiled_pointer_left()
                            | ws.leave_file_drag(ev.pressed_button);
                        ws.hover_link(None, false, cx);
                        if track_toolbar {
                            ws.toolbar_pointer(None, window, cx);
                        }
                        ws.dismiss_title_card(cx);
                        if ws.header_pointer(None, cx) || drag_changed {
                            ws.redraw_entered_stage(cx);
                        }
                    }
                });
            }
        });
        window.on_mouse_event({
            let (this, stage) = (this.clone(), stage.clone());
            move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    // GPUI turns desktop drag motion into mouse motion. A
                    // tracking terminal must not receive it as program input.
                    if cx.has_active_drag() {
                        return;
                    }
                    if track_toolbar {
                        let _ = key.update(&this, cx, |ws, cx| ws.toolbar_pointer_at(ev.position, window, cx));
                    }
                    let stage_hovered = stage.is_hovered(window);
                    let _ = key.update(&this, cx, |ws, cx| ws.mouse_move(ev, stage_hovered, window, cx));
                } else {
                    let _ = key.update(&this, cx, |ws, cx| {
                        ws.surface.title_hover.armed = ev.pressed_button.is_none();
                        ws.follow_title(&stage, window, cx);
                        if main
                            && ws.sidebar_swipe.pending()
                            && (!ws.sidebar_swipe_allowed(ev.modifiers, window, cx)
                                || !ws.sidebar_swipe.continues_on(ws.sidebar_swipe_target(ev.position, &stage, window)))
                        {
                            ws.sidebar_swipe.reset();
                        }
                        if ws.move_cancelled_pane_drag(ev.pressed_button, cx)
                            || ws.move_tiled_drag(ev.position, ev.pressed_button, window, cx)
                            || ws.move_file_drag(ev, window, cx)
                        {
                            cx.stop_propagation();
                            ws.redraw_entered_stage(cx);
                            return;
                        }
                        let Some(Drag::Divider { capture, .. } | Drag::Float { capture, .. }) = &mut ws.surface.drag
                        else {
                            return;
                        };
                        if ev.pressed_button == Some(MouseButton::Left) {
                            capture.other_button_released = false;
                        }
                        if ev.pressed_button.is_none() && !capture.other_button_released {
                            if ws.cancel_geometry_capture() {
                                ws.redraw_entered_stage(cx);
                            }
                        } else if !cx.has_active_drag() {
                            ws.sample_geometry_drag(ev.position, false, cx);
                        }
                    });
                }
            }
        });
        window.on_mouse_event({
            let (this, stage) = (this.clone(), stage.clone());
            move |ev: &MouseUpEvent, phase, window, cx| {
                // Chrome may consume the release before it bubbles.
                if phase == DispatchPhase::Capture {
                    let _ = key.update(&this, cx, |ws, cx| {
                        let stage_hovered = stage.is_hovered(window);
                        // A key held back from the browser still ends hover, but not this drag.
                        let over_stage = stage.is_hovered_at(ev.position, window);
                        if ws.release_cancelled_pane_drag(ev.button)
                            || ws.release_tiled_drag(ev, stage_hovered, window, cx)
                            || ws.release_file_drag(ev, over_stage, window, cx)
                        {
                            if main && ev.button == MouseButton::Left {
                                let insets = crate::chrome::client_frame_insets(window.window_decorations());
                                let frame = Bounds {
                                    origin: point(insets.left, insets.top),
                                    size: crate::chrome::frame_viewport(window),
                                };
                                if frame.contains(&ev.position) {
                                    ws.toolbar_pointer_at(ev.position, window, cx);
                                }
                            }
                            ws.update_release_hover(ev, stage_hovered, cx);
                            cx.stop_propagation();
                            ws.redraw_entered_stage(cx);
                            return;
                        }
                        if ev.button != MouseButton::Left
                            && let Some(Drag::Divider { capture, .. } | Drag::Float { capture, .. }) =
                                &mut ws.surface.drag
                        {
                            // Wayland can clear its only pressed-button slot on another button's release.
                            capture.other_button_released = true;
                        }
                        let geometry_released = ws.release_geometry_drag(ev, window, cx);
                        let report_released = !geometry_released && ws.release_mouse_report(ev);
                        if geometry_released || (report_released && ev.modifiers.control && ws.surface.drag.is_none()) {
                            ws.update_release_hover(ev, stage_hovered, cx);
                        }
                        if geometry_released || report_released {
                            cx.stop_propagation();
                            ws.redraw_entered_stage(cx);
                        }
                    });
                } else if !cx.has_active_drag() {
                    let stage_hovered = stage.is_hovered(window);
                    let _ = key.update(&this, cx, |ws, cx| ws.mouse_up(ev, stage_hovered, window, cx));
                }
            }
        });
        window.on_mouse_event({
            let (this, stage) = (this.clone(), stage.clone());
            move |ev: &PinchEvent, phase, window, cx| {
                if !main {
                    return;
                }
                let _ = key.update(&this, cx, |ws, cx| {
                    if phase == DispatchPhase::Capture {
                        ws.surface.momentum.stop();
                        ws.sidebar_swipe.pinch(ev.phase);
                    } else {
                        ws.pinch_pane(ev, &stage, window, cx);
                    }
                });
            }
        });
        window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
            let finger = ev.source == ScrollSource::Pointer && gpui_linux::current_scroll_is_finger();
            if phase == DispatchPhase::Capture {
                let _ = key.update(&this, cx, |ws, cx| {
                    ws.surface.momentum.interrupt(ev, finger, cx.background_executor().now());
                    ws.scroll_during_file_drag(cx);
                    ws.surface.title_hover.armed &= ev.delta.pixel_delta(px(1.0)) == Point::default();
                    ws.follow_title(&stage, window, cx);
                    if ws.pane_drag_captures_pointer() {
                        if main {
                            ws.sidebar_swipe.reset();
                        }
                        cx.stop_propagation();
                    } else if let Some(Drag::Report { block, held, .. }) = &ws.surface.drag {
                        if main {
                            ws.sidebar_swipe.reset();
                        }
                        let block = block.clone();
                        let grid = ws.captured_report_grid(&block, held.grid);
                        if let Some(target) = ws.pointer_write_target(&block) {
                            ws.report_wheel(&block, target, grid, true, ev, cx);
                        }
                        cx.stop_propagation();
                    } else if main && ws.capture_sidebar_swipe(ev, finger, &stage, window, cx) {
                        cx.stop_propagation();
                    }
                });
            } else {
                // A wheel can follow typing without moving the pointer out of keyboard modality.
                let hovered =
                    if finger || !main { stage.is_hovered_at(ev.position, window) } else { stage.is_hovered(window) };
                if !hovered {
                    return;
                }
                let _ = key.update(&this, cx, |ws, cx| {
                    if !ws.surface.float_shelf.covers_point(ev.position)
                        && !matches!(ws.surface.drag, Some(Drag::MinimizedFloat(_)))
                    {
                        let outcome = if main && finger {
                            ws.sidebar_swipe_sample(ev, &stage, window, cx)
                        } else {
                            Outcome::Pass
                        };
                        match outcome {
                            Outcome::Pass => {
                                ws.scroll(ev, cx);
                                if !main && ev.touch_phase == TouchPhase::Ended {
                                    ws.schedule_presenter_scroll(window, cx);
                                }
                            }
                            Outcome::Consume => cx.stop_propagation(),
                            Outcome::Toggle => {
                                ws.command_in(Command::ToggleSidebar, window, cx);
                                cx.stop_propagation();
                            }
                        }
                    }
                });
            }
        });
    }

    pub(crate) fn drop_pane_at(&self, point: Point<Pixels>, window: &Window) -> Option<String> {
        if !self.stage_input_in(window)
            || self.surface.float_shelf.occludes_point(point)
            || self.divider_at(point).is_some()
        {
            return None;
        }
        let block = if let Some((front, _)) =
            float_resize::topmost_at(&self.surface.placement, &self.surface.painted, point, &self.surface.float_shelf)
        {
            // A gap in the front card covers the pane behind it, even where a resize handle overlaps.
            self.surface.painted.iter().rev().find(|(b, r)| front.blocks.contains(b) && r.contains(&point))?.0.clone()
        } else {
            self.pane_at(point)?
        };
        self.is_terminal_block(&block).then_some(block)
    }

    fn cancel_resize_preview(&mut self, block: &str, cx: &mut Context<Self>) {
        if let Some(mut t) = self.terminals.present(block) {
            t.cancel_resize_preview();
        }
        cx.notify();
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Captured presses are routed before hit-testing the stage.
        let main = self.surface.key.allows_stage_input();
        if (main && self.pending_terminal_link.is_some())
            || (ev.button == MouseButton::Left && self.surface.drag.is_some())
            || matches!(self.surface.drag, Some(Drag::Report { .. } | Drag::Float { .. } | Drag::Divider { .. }))
        {
            return;
        }
        if self.surface.float_shelf.covers_point(ev.position) {
            if main
                && ev.button == MouseButton::Left
                && let Some(slot) = self.surface.float_shelf.hit(ev.position)
                && let Some(tab) = self.surface.float_shelf.tab()
            {
                let press = ShelfPress::new(tab.clone(), slot, ev.position, self.settings.minimized_float_corner);
                if self.valid_shelf_press(&press) {
                    self.surface.hover_focus.cancel();
                    self.surface.header_press = None;
                    self.surface.drag = Some(Drag::MinimizedFloat(press));
                    cx.notify();
                }
            }
            cx.stop_propagation();
            return;
        }
        if ev.button == MouseButton::Left && self.surface.float_shelf.morph_covers_point(ev.position) {
            return;
        }
        // The note at a pane's top right only reports. A primary press on it
        // chooses the pane; other presses on it do nothing, rather than
        // reaching the menu, a header or float gesture, or the program.
        if !self.over_folding_toolbar(ev.position, window)
            && let Some(block) = self.note_under(ev.position)
        {
            if ev.button == MouseButton::Left {
                self.surface.focus.focus(window, cx);
                self.surface.hover_focus.cancel();
                self.surface.header_press = None;
                self.focus_pane(&block, cx);
            }
            cx.stop_propagation();
            self.redraw_entered_stage(cx);
            return;
        }
        if main
            && ev.button == MouseButton::Left
            && let Some(block) = self.tiled_drag_handle_at(ev.position, window, cx)
        {
            self.press_elsewhere(ev, window, cx);
            if self.arm_tiled_drag(block, ev.position) {
                self.hover_link(None, false, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        self.surface.focus.focus(window, cx);
        self.surface.hover_focus.cancel();
        if ev.button == MouseButton::Left {
            self.surface.header_press = None;
        }
        // Any press in the stage closes find so its field doesn't keep the keys.
        if main || self.is_layer_stage() {
            self.close_find(window, cx);
        }
        if main && ev.button == MouseButton::Left && self.sidebar_toggle_at(ev.position, window).is_some() {
            self.command(Command::ToggleSidebar, cx);
            cx.notify();
            return;
        }
        if let Some(hit) = self.painted_button_at(ev.position) {
            if ev.button == MouseButton::Left && hit.enabled && self.pointer_pane_current(&hit.block) {
                self.surface.drag = Some(Drag::HeaderButton { key: hit.key.clone(), block: hit.block, btn: hit.btn });
                self.surface.hovered_btn = Some((hit.key, hit.btn));
            }
            self.redraw_entered_stage(cx);
            return;
        }
        let float_hit = float_resize::topmost_at(
            &self.surface.placement,
            &self.surface.painted,
            ev.position,
            &self.surface.float_shelf,
        );
        // Header presses never reach the program.
        let on_header = match float_hit {
            Some((f, f_b)) => header::bar(f_b).contains(&ev.position).then(|| self.float_target(f)),
            None => self.header_at(ev.position),
        };
        if let Some(block) = &on_header
            && (main || self.is_layer_stage())
            && ev.button == MouseButton::Right
        {
            // An enabled Show Pane row must be usable without sending server focus.
            // Ordinary main-window headers still choose their pane even if the menu is dismissed.
            if main && self.pointer_pane_current(block) && self.pane_window_scope(Some(block)).is_err() {
                self.focus_pane(block, cx);
            }
            self.open_terminal_menu(block, Some(ev.position), cx);
            return;
        }
        if !main && on_header.is_some() && ev.button != MouseButton::Left {
            return;
        }
        if let Some((f, f_b)) = float_hit {
            if ev.button == MouseButton::Left {
                let resize_enabled = self.float_resize_enabled(f);
                let resize = resize_enabled.then(|| float_resize::handle_at(f_b, ev.position)).flatten();
                let block = self.pane_at(ev.position).filter(|b| f.blocks.contains(b));
                let alt = ev.modifiers.alt
                    && block.as_ref().is_some_and(|b| !self.terminals.get(b).is_some_and(|t| t.pane.mouse_tracking()));
                let action =
                    resize.map(FloatDrag::Resize).or_else(|| (on_header.is_some() || alt).then_some(FloatDrag::Move));
                if let Some(action) = action {
                    let Some(capture) = self.geometry_capture(Target::Layer(f.layer.clone()), ev.position, cx) else {
                        return;
                    };
                    let animation_target = (!resize_enabled).then_some(f.bounds);
                    let start = float_drag_start(f.wire_bounds, f_b, capture.area, animation_target);
                    let block = block.or_else(|| f.blocks.first().cloned());
                    let header =
                        block.as_ref().filter(|_| action == FloatDrag::Move && on_header.is_some()).map(|block| {
                            let drop = if main
                                && resize_enabled
                                && self.current_header_float(&capture, block).as_ref() == Some(f)
                                && f_b == f.bounds
                            {
                                self.settled_float_drop(f, block, window)
                            } else {
                                None
                            };
                            float_resize::HeaderDrag { block: block.clone(), drop, preview: None }
                        });
                    // Only a main-window header drop can lend the card without selecting it on Rex.
                    let focus_now = if main && header.is_some() { None } else { block };
                    #[cfg(feature = "terminal-bench")]
                    if header.is_some() {
                        crate::terminal_bench::tab_drag::press_float_header(window, ev.position);
                    }
                    self.surface.drag = Some(Drag::Float { start, action, capture, header });
                    if let Some(b) = focus_now {
                        self.focus_pane(&b, cx);
                    }
                    self.redraw_entered_stage(cx);
                    return;
                }
                if let Some(d) = self.divider_at(ev.position).cloned() {
                    self.start_divider_drag(d, ev.position, cx);
                    self.redraw_entered_stage(cx);
                    return;
                }
            }
        } else if ev.button == MouseButton::Left
            && let Some(d) = self.divider_at(ev.position).cloned()
        {
            self.start_divider_drag(d, ev.position, cx);
            self.redraw_entered_stage(cx);
            return;
        }
        let Some(block) = self.pane_at(ev.position).filter(|block| self.pointer_pane_current(block)) else { return };
        let grid = self.surface.painted_grids.get(&block).copied();
        let press = self.terminals.get(&block).map(|t| {
            press_action(
                ev.button,
                ev.modifiers.shift,
                grid.is_some() && t.pane.mouse_tracking(),
                self.settings.right_click_menu,
            )
        });
        // The menu has its own target. Inspecting it need not select that pane.
        if on_header.is_none() && press == Some(Press::Menu) {
            if !grid.is_some_and(|g| g.projected) {
                self.open_terminal_menu(&block, Some(ev.position), cx);
            }
            return;
        }
        self.clear_pointer_selections(&block);
        self.focus_pane(&block, cx);
        if on_header.is_some() {
            if main && ev.button == MouseButton::Left {
                if self.double_click(&format!("header:{block}")) {
                    self.command_on(&block, Command::RenamePane, window, cx);
                } else if self.settings.toolbar_layout.has_sidebar()
                    && (self.over_folding_toolbar(ev.position, window)
                        || self.tiled_drag_title_at(ev.position, window).is_none())
                {
                    self.surface.header_press = Some(ev.position);
                }
            }
            self.redraw_entered_stage(cx);
            return;
        }
        let Some(grid) = grid else {
            self.redraw_entered_stage(cx);
            return;
        };
        let Some(press) = press else { return };
        if grid.projected {
            if matches!(press, Press::Select | Press::Report { .. }) {
                self.cancel_resize_preview(&block, cx);
            } else {
                cx.notify();
            }
            return;
        }
        // Ctrl can open a link before normal routing, but a stale translated
        // link hit must not suppress the fallback program report.
        let link_at = (ev.button == MouseButton::Left
            && links::opens_on_press(self.settings.link_handling, ev.modifiers.control))
        .then(|| grid.link_hit_cell(self.terminals.get(&block)?, ev.position))
        .flatten();
        if let Some(link_at) = link_at
            && self.activate_terminal_link(
                &block,
                link_at,
                grid.stamp.map(|stamp| Projection { stamp, advanced: false }),
                ev.position,
                window,
                cx,
            )
        {
            self.redraw_entered_stage(cx);
            return;
        }
        let at_time = self.clock.elapsed();
        match press {
            Press::Report { unshifted } => {
                let Some(button) = mouse_button(ev.button) else { return };
                let mods = report_mods(mouse_mods(&ev.modifiers), unshifted);
                let can_capture = self.surface.drag.is_none()
                    || (button != mouse::Button::Left && matches!(self.surface.drag, Some(Drag::Select(_))));
                if can_capture {
                    let file = self
                        .drags_files(ev, &block)
                        .then(|| grid.listed_cell(self.terminals.get(&block)?, ev.position))
                        .flatten()
                        .and_then(|cell| self.file_press(ev.position, &block, cell, window, cx));
                    let bytes = self.encode_mouse_report(
                        &block,
                        mouse::Action::Press,
                        button,
                        mods,
                        true,
                        grid.report_hit(ev.position),
                    );
                    if let Some(press) = self.press_terminal_mouse(&block, bytes, unshifted) {
                        let selection = match self.surface.drag.take() {
                            Some(Drag::Select(selection)) => Some(selection),
                            _ => None,
                        };
                        if let Some((file, delivered)) = file.and_then(|file| Some((file, press.delivered()?))) {
                            self.arm_file_drag(file, delivered, cx);
                        }
                        self.surface.drag =
                            Some(Drag::Report { block, held: HeldReports::new(grid, button, press), selection });
                    }
                }
            }
            Press::Select => {
                if self.surface.drag.is_some() {
                    return;
                }
                let Some(at) = self.terminals.get(&block).and_then(|t| grid.hit_cell(t, ev.position)) else {
                    self.redraw_entered_stage(cx);
                    return;
                };
                let click = links::opens_on_click_release(self.settings.link_handling, ev.modifiers.shift)
                    .then(|| SelectionClick::capture(self.terminals.get(&block)?, grid, at))
                    .flatten();
                self.reset_pane_scroll(&block);
                let Some(mut t) = self.terminals.present(&block) else { return };
                let (at, advance) = grid.selection_point(at, t.frame.rows.len());
                if advance != 0 {
                    t.scroll_rows(advance);
                }
                t.select_press(at, at_time);
                if !main {
                    t.refresh();
                }
                self.surface.drag = Some(Drag::Select(Box::new(SelectionDrag {
                    block: block.clone(),
                    start: ev.position,
                    at: ev.position,
                    click,
                })));
                if !self.surface.autoscrolling {
                    self.autoscroll(block, cx);
                }
            }
            Press::PastePrimary => {
                if let Some(text) = cx.read_from_primary().and_then(|c| c.text()) {
                    self.paste_into(&block, text, cx);
                }
            }
            Press::Menu | Press::Nothing => {}
        }
        self.redraw_entered_stage(cx);
    }

    /// The frontmost pane at `p`, when `p` is on the note it draws. A
    /// floating card in front, gutters included, hides whatever is behind it.
    fn note_under(&self, p: Point<Pixels>) -> Option<String> {
        let block = match float_resize::topmost_at(
            &self.surface.placement,
            &self.surface.painted,
            p,
            &self.surface.float_shelf,
        ) {
            Some((front, _)) => {
                self.surface.painted.iter().rev().find(|(b, r)| front.blocks.contains(b) && r.contains(&p))?.0.clone()
            }
            None => self.pane_at(p)?,
        };
        let block = Some(block).filter(|block| self.pointer_pane_current(block))?;
        let r = self.painted_bounds(&block)?;
        self.note_hit(&block, r).is_some_and(|b| b.contains(&p)).then_some(block)
    }

    pub(crate) fn clear_pointer_selections(&mut self, block: &str) {
        let selecting = self.surface.drag.as_ref().and_then(Drag::selection);
        let other = |b: &str| b != block && !selecting.is_some_and(|s| s.block == b);
        if !self.main_stage_requires_address() {
            for (b, mut term) in self.terminals.present_each() {
                if other(b) {
                    term.clear_selection();
                }
            }
        } else {
            let blocks: Vec<_> = self
                .surface
                .painted
                .iter()
                .map(|(b, _)| b)
                .filter(|b| other(b) && self.pointer_pane_current(b))
                .cloned()
                .collect();
            for b in blocks {
                if let Some(mut term) = self.terminals.present(&b) {
                    term.clear_selection();
                    if !self.surface.key.allows_stage_input() {
                        term.refresh();
                    }
                }
            }
        }
    }

    fn press_held_report(&mut self, ev: &MouseDownEvent) -> bool {
        let Some(Drag::Report { block, held, selection }) = &mut self.surface.drag else { return false };
        let tracking = self.terminals.get(block).is_some_and(|t| t.pane.mouse_tracking());
        if let (Some(button), Press::Report { unshifted }) = (
            mouse_button(ev.button),
            press_action(ev.button, ev.modifiers.shift, tracking, self.settings.right_click_menu),
        ) && (selection.is_none() || button != mouse::Button::Left)
            && held.slot(button).is_none()
        {
            let (block, grid) = (block.clone(), held.grid);
            let mods = report_mods(mouse_mods(&ev.modifiers), unshifted);
            let hit = self.captured_report_hit(&block, grid, ev.position);
            let bytes = self.encode_mouse_report(&block, mouse::Action::Press, button, mods, true, hit);
            if let Some(press) = self.press_terminal_mouse(&block, bytes, unshifted)
                && let Some(Drag::Report { held, .. }) = &mut self.surface.drag
            {
                *held.slot(button) = Some(press);
            }
        }
        true
    }

    fn captured_report_grid(&self, block: &str, fallback: GridView) -> GridView {
        self.surface.painted_grids.get(block).copied().filter(|g| !g.projected).unwrap_or(fallback)
    }

    fn captured_report_hit(&self, block: &str, fallback: GridView, at: Point<Pixels>) -> Option<MouseHit> {
        self.captured_report_grid(block, fallback).report_hit(at)
    }

    fn encode_mouse_report(
        &mut self,
        block: &str,
        action: mouse::Action,
        button: mouse::Button,
        mods: ghostty_vt::key::Mods,
        any_pressed: bool,
        hit: Option<MouseHit>,
    ) -> Vec<u8> {
        let (Some(hit), Some(mut t)) = (hit, self.terminals.present(block)) else { return Vec::new() };
        t.encode_mouse_hit(action, Some(button), mods, any_pressed, hit)
    }

    pub(crate) fn release_mouse_report(&mut self, ev: &MouseUpEvent) -> bool {
        let Some(Drag::Report { block, held, selection }) = &mut self.surface.drag else { return false };
        let Some(button) = mouse_button(ev.button) else { return false };
        let Some(press) = held.slot(button).take() else { return false };
        let (block, grid, any_pressed) = (block.clone(), held.grid, held.first().is_some());
        if !any_pressed {
            self.surface.drag = selection.take().map(Drag::Select);
        }
        let mods = report_mods(mouse_mods(&ev.modifiers), press.unshifted);
        let hit = self.captured_report_hit(&block, grid, ev.position);
        let bytes = self.encode_mouse_report(&block, mouse::Action::Release, button, mods, any_pressed, hit);
        self.release_terminal_mouse(&block, press, bytes);
        true
    }

    fn lent_shelf_hover(&mut self, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let at = at.filter(|_| self.surface.drag.is_none() && self.palette.is_none() && self.surface.menu.is_none());
        if !self.surface.float_shelf.update_lent_hover(at, Instant::now()) {
            return;
        }
        self.redraw_entered_stage(cx);
        if at.is_some_and(|at| self.surface.float_shelf.lent_tooltip(at).is_some()) {
            let key = self.surface.key;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(crate::tooltip::DELAY).await;
                let _ = key.update(&this, cx, |ws, cx| ws.redraw_entered_stage(cx));
            })
            .detach();
        }
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, stage_hovered: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.lent_shelf_hover(stage_hovered.then_some(ev.position), cx);
        if let Some(Drag::Report { block, held, .. }) = &self.surface.drag {
            let (block, grid) = (block.clone(), held.grid);
            if let Some((button, press)) = held.first()
                && let Some(target) = self.mouse_motion_target(&block, press)
            {
                let mods = report_mods(mouse_mods(&ev.modifiers), press.unshifted);
                let hit = self.captured_report_hit(&block, grid, ev.position);
                let bytes = self.encode_mouse_report(&block, mouse::Action::Motion, button, mods, true, hit);
                self.write_pointer_input(target, &bytes);
            }
            self.move_selection(ev.position, cx);
            return;
        }
        if let Some(Drag::MinimizedFloat(press)) = &self.surface.drag {
            if !self.valid_shelf_press(press) {
                self.cancel_shelf_press();
            } else if let Some(Drag::MinimizedFloat(press)) = &mut self.surface.drag {
                press.moved(ev.position, self.surface.stage_area);
            }
            cx.notify();
            return;
        }
        if self.surface.drag.as_ref().and_then(Drag::geometry_capture).is_some() {
            return;
        }
        let over_shelf = stage_hovered && self.surface.float_shelf.covers_point(ev.position);
        if !over_shelf
            && let Some(start) = self.surface.header_press
            && ((ev.position.x - start.x).abs() > px(3.0) || (ev.position.y - start.y).abs() > px(3.0))
        {
            self.surface.header_press = None;
            window.start_window_move();
            return;
        }
        if over_shelf
            || (stage_hovered
                && !matches!(self.surface.drag, Some(Drag::Select(_)))
                && self.surface.float_shelf.morph_covers_point(ev.position))
        {
            self.surface.hover_focus.left();
            self.surface.hovered_divider = None;
            // Keep tracking through the silhouette so hover can recover when it fades.
            let pointer = (!over_shelf).then_some(ev.position);
            self.header_pointer(pointer, cx);
            self.hover_link(pointer, ev.modifiers.control, cx);
            self.redraw_entered_stage(cx);
            return;
        }
        let mods = mouse_mods(&ev.modifiers);
        if self.surface.key.allows_stage_input() {
            if stage_hovered && self.over_tiled_drag_header(ev.position) {
                self.surface.hover_focus.over_chrome();
            } else {
                self.hover_focus_moved(ev.position, ev.pressed_button.is_some(), stage_hovered, cx);
            }
        }
        match &mut self.surface.drag {
            Some(Drag::Float { .. } | Drag::Divider { .. }) => unreachable!("geometry uses capture"),
            Some(Drag::HeaderButton { key, block, btn }) => {
                let (key, block, btn) = (key.clone(), block.clone(), *btn);
                self.surface.pointer = stage_hovered.then_some(ev.position);
                let over = self
                    .surface
                    .pointer
                    .and_then(|p| self.button_at(p))
                    .filter(|h| h.key == key && h.block == block && h.btn == btn)
                    .map(|h| (h.key, h.btn));
                if over != self.surface.hovered_btn {
                    self.surface.hovered_btn = over;
                    self.redraw_entered_stage(cx);
                }
            }
            Some(Drag::Select(_)) => self.move_selection(ev.position, cx),
            Some(Drag::Tiled(_) | Drag::File) => unreachable!("tiled and file drags use capture"),
            Some(Drag::MinimizedFloat(_)) => unreachable!("shelf presses are handled before pane movement"),
            Some(Drag::Report { .. }) => unreachable!("reports are handled before local gestures"),
            None => {
                let pointer = stage_hovered.then_some(ev.position);
                let headers = self.header_pointer(pointer, cx);
                self.hover_link(pointer, ev.modifiers.control, cx);
                if !stage_hovered {
                    if self.surface.hovered_divider.take().is_some() || headers {
                        self.redraw_entered_stage(cx);
                    }
                    return;
                }
                // Track the divider for the resize cursor, and pass motion to a
                // program that tracks it.
                let hovered = self.divider_at(ev.position).map(|d| (d.before.clone(), d.after.clone()));
                if hovered != self.surface.hovered_divider || headers {
                    self.surface.hovered_divider = hovered;
                    self.redraw_entered_stage(cx);
                }
                if self.header_at(ev.position).is_some()
                    || (self.surface.key.allows_stage_input() && self.pending_terminal_link.is_some())
                {
                    return;
                }
                if let Some(block) = self.pane_at(ev.position).filter(|b| self.projected(b))
                    && self.terminals.get(&block).is_some_and(|t| t.pane.mouse_tracking())
                {
                    self.cancel_resize_preview(&block, cx);
                    return;
                }
                if let Some(block) = self.pane_at(ev.position)
                    && let Some(target) = self.pointer_write_target(&block)
                    && let Some(hit) = self.report_hit_at(&block, ev.position)
                    && let Some(mut t) = self.terminals.present(&block)
                    && t.pane.mouse_tracking()
                {
                    let bytes = t.encode_mouse_hit(mouse::Action::Motion, None, mods, false, hit);
                    self.write_pointer_input(target, &bytes);
                }
            }
        }
    }

    fn move_selection(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(selection) = self.surface.drag.as_mut().and_then(Drag::selection_mut) else { return };
        selection.at = at;
        if !within_click(selection.start, at) {
            selection.click = None;
        }
        let block = selection.block.clone();
        if self.pointer_pane_current(&block)
            && let Some(p) = self.aligned_cell_at(&block, at)
            && let Some(mut t) = self.terminals.present(&block)
        {
            t.select_drag(p);
            if !self.surface.key.allows_stage_input() {
                t.refresh();
            }
            self.redraw_entered_stage(cx);
        }
    }

    fn mouse_up(&mut self, ev: &MouseUpEvent, stage_hovered: bool, window: &mut Window, cx: &mut Context<Self>) {
        // All local stage drags start with the left button.
        if ev.button != MouseButton::Left {
            return;
        }
        self.surface.header_press = None;
        let drag = match &mut self.surface.drag {
            Some(Drag::Report { selection, .. }) => selection.take().map(Drag::Select),
            _ => self.surface.drag.take(),
        };
        let was_dragging = drag.is_some();
        match drag {
            Some(Drag::MinimizedFloat(press)) => {
                let current = self.surface.float_shelf.hit(ev.position);
                let valid = stage_hovered && window.is_window_active() && self.valid_shelf_press(&press);
                let tab = press.tab.clone();
                match press.release(ev.position, self.surface.stage_area, current, valid) {
                    ShelfRelease::Activate(ShelfTarget::Layer(id)) => {
                        if self.surface.find.is_none() {
                            self.surface.focus.focus(window, cx);
                        }
                        self.command(Command::RestoreFloat(id), cx);
                    }
                    ShelfRelease::Activate(ShelfTarget::Lent(lent)) => self.restore_lent_float(&tab, lent, cx),
                    ShelfRelease::Activate(ShelfTarget::Overflow) => {
                        self.close_find(window, cx);
                        self.open_palette(crate::palette::Mode::RestoreFloats, window, cx);
                    }
                    ShelfRelease::Move(corner) if corner != self.settings.minimized_float_corner => {
                        self.move_float_shelf(corner, window, cx);
                    }
                    ShelfRelease::Move(_) | ShelfRelease::Cancel => {}
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            Some(Drag::HeaderButton { key, block, btn }) => {
                self.surface.hovered_btn = None;
                if stage_hovered
                    && !self.surface.float_shelf.occludes_point(ev.position)
                    && let Some(hit) = self
                        .painted_button_at(ev.position)
                        .filter(|h| h.key == key && h.block == block && h.btn == btn && h.enabled)
                {
                    self.run_header_button(&hit, window, cx);
                }
            }
            Some(Drag::Select(selection)) => {
                let SelectionDrag { block, start, click, .. } = *selection;
                if self.pointer_pane_current(&block)
                    && let Some(p) = self.aligned_cell_at(&block, ev.position)
                {
                    if let Some(text) = self.terminals.present(&block).and_then(|mut t| t.select_release(p)) {
                        self.copy_released_selection(&block, text, ev.position, cx);
                    } else if stage_hovered
                        && !self.surface.float_shelf.occludes_point(ev.position)
                        && self.pane_at(ev.position).as_deref() == Some(block.as_str())
                        && links::opens_on_click_release(self.settings.link_handling, ev.modifiers.shift)
                        && within_click(start, ev.position)
                        && let Some((target, projection)) = click.and_then(|click| {
                            let grid = *self.surface.painted_grids.get(&block)?;
                            click.release(self.terminals.get(&block)?, grid, ev.position)
                        })
                    {
                        self.activate_terminal_link(&block, target, projection, ev.position, window, cx);
                    }
                }
            }
            Some(Drag::Divider { .. } | Drag::Float { .. } | Drag::Report { .. } | Drag::Tiled(_) | Drag::File)
            | None => {}
        }
        if matches!(self.surface.drag, Some(Drag::Report { .. })) {
            if was_dragging {
                self.redraw_entered_stage(cx);
            }
            return;
        }
        if self.update_release_hover(ev, stage_hovered, cx) || was_dragging {
            self.redraw_entered_stage(cx);
        }
    }

    fn update_release_hover(&mut self, ev: &MouseUpEvent, stage_hovered: bool, cx: &mut Context<Self>) -> bool {
        let pointer = (stage_hovered && !self.surface.float_shelf.covers_point(ev.position)).then_some(ev.position);
        self.hover_link(pointer, ev.modifiers.control, cx);
        self.header_pointer(pointer, cx)
    }

    pub(crate) fn focus_pane(&mut self, block: &str, cx: &mut Context<Self>) {
        if !self.surface.key.allows_stage_input() {
            self.focus_presented_pane(block);
            return;
        }
        if self.should_focus_pane(block) {
            self.reset_cursor_blink_at(Instant::now());
            self.command(Command::FocusBlock(block.to_owned()), cx);
        } else {
            self.choose_switch_target();
        }
    }

    /// While a selection drag holds the pointer past a pane's top or bottom,
    /// the pane scrolls and the selection grows.
    fn autoscroll(&mut self, block: String, cx: &mut Context<Self>) {
        self.surface.autoscrolling = true;
        let key = self.surface.key;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTOSCROLL).await;
                let more = key.update(&this, cx, |ws, cx| {
                    let Some(selection) =
                        ws.surface.drag.as_ref().and_then(Drag::selection).filter(|s| s.block == block)
                    else {
                        return false;
                    };
                    let at = selection.at;
                    if ws.pointer_pane_current(&block)
                        && let Some(p) = ws.aligned_cell_at(&block, at)
                        && let Some(mut t) = ws.terminals.present(&block)
                        && t.select_autoscroll(p)
                    {
                        if !ws.surface.key.allows_stage_input() {
                            t.refresh();
                        }
                        ws.redraw_entered_stage(cx);
                    }
                    true
                });
                match more {
                    Some(true) => {}
                    Some(false) => {
                        let _ = key.update(&this, cx, |ws, _| ws.surface.autoscrolling = false);
                        break;
                    }
                    None => break,
                }
            }
        })
        .detach();
    }

    pub(crate) fn scroll_route_for(&self, block: &str) -> Option<ScrollRoute> {
        let t = self.terminals.get(block)?;
        let primary = self.surface.key.allows_stage_input()
            && self.settings.smooth_scrolling
            && t.precise_ready()
            && t.pane.terminal().is_some_and(|term| term.active_screen().ok() == Some(Screen::Primary));
        let busy = self.surface.find.is_some()
            || self.surface.copy.is_some()
            || self.surface.marked_text.is_some()
            || self.surface.drag.as_ref().and_then(Drag::selection).is_some();
        Some(scroll_route(self.settings.smooth_scrolling, primary, busy, t.pane.wheel()))
    }

    fn scroll(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        // A lift carries no movement and must not retire a resize preview.
        if ev.source == ScrollSource::Pointer
            && matches!(ev.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled)
            && ev.delta.pixel_delta(px(1.0)) == point(Pixels::ZERO, Pixels::ZERO)
        {
            if ev.touch_phase == TouchPhase::Ended
                && gpui_linux::current_scroll_is_finger()
                && self.lift_finger(ev, cx.background_executor().now())
            {
                self.redraw_entered_stage(cx);
            }
            return;
        }
        if self.surface.key.allows_stage_input() && self.pending_terminal_link.is_some() {
            return;
        }
        let Some(line_h) = self.surface.metrics.as_ref().map(|m| m.line_h) else { return };
        let Some(block) = self.pane_at(ev.position) else { return };
        let Some(target) = self.pointer_write_target(&block) else { return };
        if self.projected(&block) {
            self.cancel_resize_preview(&block, cx);
            return;
        }
        if self.surface.key.allows_stage_input()
            && self.settings.smooth_scrolling
            && let Some(mut t) = self.terminals.present(&block)
        {
            t.retry_precise_scroll();
        }
        let Some(route) = self.scroll_route_for(&block) else { return };
        if route == ScrollRoute::Report {
            if let Some(grid) = self.surface.painted_grids.get(&block).copied() {
                self.report_wheel(&block, target, grid, false, ev, cx);
            }
            return;
        }
        let track =
            self.settings.scroll_momentum && crate::kinetic::finger(ev) && self.local_momentum_route(&block, route);
        let Some(mut t) = self.terminals.present(&block) else { return };
        let Some(effect) = scroll_in_pane(&mut t, &mut self.surface.scroll_rows, &block, route, ev, line_h) else {
            return;
        };
        if track
            && matches!(ev.touch_phase, TouchPhase::Started | TouchPhase::Moved)
            && let delta = ev.delta.pixel_delta(line_h)
            && delta.y.abs() > delta.x.abs()
        {
            self.surface.momentum.observe(&block, delta.y, cx.background_executor().now());
        }
        if effect.repaint && !self.surface.key.allows_stage_input() {
            t.refresh();
        }
        if self.clear_scroll_overlays(&block) || effect.repaint {
            self.redraw_entered_stage(cx);
        }
        let rows = effect.program_rows;
        if rows != 0
            && let Some(t) = self.terminals.get(&block)
        {
            let keys = t.pane.arrow(rows > 0).repeat(rows.unsigned_abs());
            self.write_pointer_input(target, keys.as_bytes());
        }
    }

    fn report_wheel(
        &mut self,
        block: &str,
        target: PointerWriteTarget<'_>,
        grid: GridView,
        any_pressed: bool,
        ev: &ScrollEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(hit) = grid.report_hit(ev.position) else { return };
        let units = ReportWheel::units(ev.delta, size(grid.cell_w, grid.line_h), ev.modifiers.shift);
        if [units.0.x, units.0.y].into_iter().all(|n| !n.is_finite() || n == 0.0) {
            return;
        }
        let Some(mut t) = self.terminals.present(block) else { return };
        let repaint = t.align_scroll();
        let (dx, dy) = ScrollRows::with_route(&mut self.surface.scroll_rows, block, ScrollRoute::Report, |acc| {
            acc.wheel.push(units)
        });
        let mods = mouse_mods(&ev.modifiers);
        let mut bytes = Vec::new();
        for (steps, positive, negative) in
            [(dy, mouse::Button::Four, mouse::Button::Five), (dx, mouse::Button::Six, mouse::Button::Seven)]
        {
            let button = if steps > 0 { positive } else { negative };
            for _ in 0..steps.unsigned_abs() {
                bytes.extend(t.encode_mouse_hit(mouse::Action::Press, Some(button), mods, any_pressed, hit));
            }
        }
        self.write_pointer_input(target, &bytes);
        if self.clear_scroll_overlays(block) || repaint {
            self.redraw_entered_stage(cx);
        }
    }
}

fn mouse_mods(m: &Modifiers) -> ghostty_vt::key::Mods {
    let mut mods = ghostty_vt::key::Mods::empty();
    if m.shift {
        mods |= ghostty_vt::key::Mods::SHIFT;
    }
    if m.control {
        mods |= ghostty_vt::key::Mods::CTRL;
    }
    if m.alt {
        mods |= ghostty_vt::key::Mods::ALT;
    }
    mods
}

/// What a press in a pane's text does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    /// The press goes to the program that tracks the mouse.
    Report {
        unshifted: bool,
    },
    Menu,
    Select,
    PastePrimary,
    Nothing,
}

/// A program that tracks the mouse gets every press, and Shift reaches past
/// it to select text or open the menu. Most programs that track the mouse
/// ignore the right button, so with `right_click_menu` a right click opens
/// the menu over them too, and Shift+right-click is what sends the right
/// button. The program sees that click without Shift, since Shift only chose
/// where it went.
fn press_action(button: MouseButton, shift: bool, tracking: bool, right_click_menu: bool) -> Press {
    let right = button == MouseButton::Right;
    if tracking && right && right_click_menu {
        return if shift { Press::Report { unshifted: true } } else { Press::Menu };
    }
    if tracking && !shift {
        return Press::Report { unshifted: false };
    }
    match button {
        MouseButton::Right => Press::Menu,
        MouseButton::Left => Press::Select,
        MouseButton::Middle => Press::PastePrimary,
        MouseButton::Navigate(_) => Press::Nothing,
    }
}

fn report_mods(mut mods: ghostty_vt::key::Mods, unshifted: bool) -> ghostty_vt::key::Mods {
    if unshifted {
        mods.remove(ghostty_vt::key::Mods::SHIFT);
    }
    mods
}

/// The thumb buttons have no terminal encoding, so they report nothing.
fn mouse_button(b: MouseButton) -> Option<mouse::Button> {
    match b {
        MouseButton::Left => Some(mouse::Button::Left),
        MouseButton::Right => Some(mouse::Button::Right),
        MouseButton::Middle => Some(mouse::Button::Middle),
        MouseButton::Navigate(_) => None,
    }
}

#[cfg(test)]
mod tests;

mod geometry_drag;
mod gesture;
mod link_hover;
pub(super) mod menu;

pub use super::terminal_entries;
pub(crate) use link_hover::LinkHoverCell;

pub use link_hover::SelectionClick;
