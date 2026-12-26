use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

use super::{
    SettingsWindow,
    detail_focus::DetailFocus,
    kit,
    model::{Page, Section, ServerLiveLoad},
    search::{self, Hit},
};
use crate::{
    a11y::Control,
    motion::{self, Style},
    theme::{Theme, alpha},
    themes::mix,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScrollId {
    Page(Page),
    Search,
}

#[derive(Default)]
pub(super) struct SearchLanding {
    generation: u64,
    mark: Option<SearchMark>,
    notice: Option<(String, bool)>,
    handles: RefCell<HashMap<ElementId, FocusHandle>>,
    primary: RefCell<Option<FocusHandle>>,
    summary: RefCell<Option<String>>,
    unavailable: Cell<bool>,
    timer: Option<Task<()>>,
    blur: Option<Subscription>,
    #[cfg(test)]
    use_test_clock: bool,
}

struct SearchMark {
    hit: Hit,
    source_focus: Option<FocusHandle>,
    revealed: bool,
    started: Option<RunningCue>,
    frame: Rc<Cell<Option<RowBounds>>>,
    strength: f32,
}

pub(super) const MAX_ROW_TINT: f32 = 0.14;

impl SearchMark {
    fn static_tint_opacity(&self) -> Option<f32> {
        (self.started.as_ref().is_some_and(|cue| cue.style == Style::Off) && self.strength > 0.0)
            .then_some(MAX_ROW_TINT * self.strength)
    }
}

struct RunningCue {
    at: Instant,
    style: Style,
    max_strength: f32,
}

impl RunningCue {
    fn reduce_motion(&mut self, painted_strength: f32) {
        self.style = Style::Off;
        self.max_strength = painted_strength;
    }
}

#[derive(Clone, Copy)]
struct RowBounds {
    row: Bounds<Pixels>,
    clipped: Bounds<Pixels>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cue {
    Transition(f32),
    Hold(Duration),
    Done,
}

fn cue(elapsed: Duration, style: Style) -> Cue {
    let (enter, hold, exit) = match style {
        Style::Natural => (90, 900, 510),
        Style::Snappy => (60, 700, 160),
        Style::Off => (0, 900, 0),
    };
    let [enter, hold, exit] = [enter, hold, exit].map(Duration::from_millis);
    if elapsed < enter {
        Cue::Transition(motion::ease_out_cubic(elapsed.as_secs_f32() / enter.as_secs_f32()))
    } else if elapsed < enter + hold {
        Cue::Hold(enter + hold - elapsed)
    } else if elapsed < enter + hold + exit {
        let t = (elapsed - enter - hold).as_secs_f32() / exit.as_secs_f32();
        Cue::Transition(1.0 - motion::ease_out_cubic(t))
    } else {
        Cue::Done
    }
}

fn reveal_offset(row: Bounds<Pixels>, viewport: Bounds<Pixels>, offset: Pixels, max: Pixels) -> Pixels {
    let room = px(8.0).min((viewport.size.height - row.size.height).max(px(0.0)));
    let delta = if row.top() >= viewport.top() && row.bottom() <= viewport.bottom() {
        px(0.0)
    } else if row.size.height > viewport.size.height {
        viewport.top() - row.top()
    } else if row.top() < viewport.top() {
        viewport.top() + room - row.top()
    } else {
        viewport.bottom() - room - row.bottom()
    };
    (offset + delta).clamp(-max, px(0.0))
}

fn veil_bands(body: Bounds<Pixels>, hole: Bounds<Pixels>) -> [Bounds<Pixels>; 4] {
    let (l, t, r, b) = (body.left(), body.top(), body.right(), body.bottom());
    let (hl, ht, hr, hb) = (hole.left(), hole.top(), hole.right(), hole.bottom());
    [
        Bounds::from_corners(point(l, t), point(r, ht)),
        Bounds::from_corners(point(l, hb), point(r, b)),
        Bounds::from_corners(point(l, ht), point(hl, hb)),
        Bounds::from_corners(point(hr, ht), point(r, hb)),
    ]
}

impl SettingsWindow {
    pub fn search_hits(&self) -> Vec<Hit> {
        let mut hits = search::results(&self.search_query, &self.data.shortcuts, self.search_filter);
        if self.download_default.is_none() {
            hits.retain(|hit| !matches!(hit.mark.as_str(), search::DOWNLOADS | search::INSTALLS));
        }
        hits
    }

    pub fn searching(&self) -> bool {
        !self.search_query.trim().is_empty()
    }

    pub(super) fn choose_search_result(&mut self, hit: &Hit, window: &mut Window, cx: &mut Context<Self>) {
        self.empty_search(window, cx);
        if hit.page == Page::Section(Section::Shortcuts) && !self.shortcut_filter.is_empty() {
            self.shortcut_filter.clear();
            self.shortcut_filter_input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.navigate(hit.page, cx);
        if window.is_window_active() && self.landing_waits_for_server(hit) {
            self.page_heading.focus(window, cx);
        }
        let source_focus = window.focused(cx);
        self.landing.blur =
            source_focus.as_ref().map(|focus| cx.on_blur(focus, window, |sw, _, cx| sw.dismiss_search_cue(cx)));
        self.landing.mark = Some(SearchMark {
            hit: hit.clone(),
            source_focus,
            revealed: false,
            started: None,
            frame: Rc::default(),
            strength: 0.0,
        });
    }

    pub(super) fn choose_search_index(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let hits = self.search_hits();
        if let Some(hit) = hits.get(index).or_else(|| hits.first()) {
            self.choose_search_result(hit, window, cx);
        }
    }

    pub(super) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_search_landing(cx);
        self.empty_search(window, cx);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn empty_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_query.clear();
        self.search_selected = 0;
        self.search_filter = None;
        self.search_scroll_pending = false;
        self.search_input.update(cx, |s, cx| s.set_value("", window, cx));
    }

    pub(super) fn dismiss_search_cue(&mut self, cx: &mut Context<Self>) {
        if self.landing.mark.take().is_some() {
            self.landing.generation = self.landing.generation.wrapping_add(1);
            self.landing.timer = None;
            self.landing.blur = None;
            cx.notify();
        }
    }

    pub(super) fn cancel_search_landing(&mut self, cx: &mut Context<Self>) {
        self.detail_tab_reveal = None;
        self.dismiss_search_cue(cx);
        if self.landing.notice.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn landing_notice(&self) -> Option<(&str, bool)> {
        if self
            .landing
            .mark
            .as_ref()
            .is_some_and(|mark| mark.started.is_none() && self.landing_waits_for_server(&mark.hit))
        {
            return Some(("Checking the server…", true));
        }
        self.landing.notice.as_ref().map(|(text, inline)| (text.as_str(), *inline))
    }

    pub(super) fn search_motion(&self) -> Style {
        motion::chosen(self.system_motion, std::env::var("REX_GUI_MOTION").ok().as_deref(), self.data.animation_style)
    }

    #[cfg(test)]
    pub(crate) fn use_test_search_cue_clock(&mut self) {
        self.landing.use_test_clock = true;
    }

    pub(super) fn search_input_observer(&self, cx: &Context<Self>) -> impl IntoElement {
        let entity = cx.weak_entity();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                // Observe input even on the old frame, before a new destination first paints.
                let cancel = move |phase: DispatchPhase, cx: &mut App| {
                    if phase.capture() {
                        let _ = entity.update(cx, |sw, cx| {
                            sw.detail_tab_reveal = None;
                            sw.dismiss_search_cue(cx);
                        });
                    }
                };
                let wheel = cancel.clone();
                window.on_mouse_event::<MouseDownEvent>(move |_, phase, _, cx| cancel(phase, cx));
                window.on_mouse_event::<ScrollEvent>(move |_, phase, _, cx| wheel(phase, cx));
            },
        )
        .absolute()
        .size(px(0.0))
    }

    pub(super) fn prepare_search_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.landing.mark.is_none() {
            return;
        }
        let style_now = self.search_motion();
        let Some(mark) = &mut self.landing.mark else { return };
        mark.frame = Rc::default();
        self.landing.primary.get_mut().take();
        self.landing.summary.get_mut().take();
        self.landing.unavailable.set(false);
        let Some(running) = &mut mark.started else { return };
        if running.style != Style::Off && style_now == Style::Off {
            running.reduce_motion(mark.strength);
            self.landing.timer = None;
        }
        let generation = self.landing.generation;
        let elapsed = running.at.elapsed();
        #[cfg(test)]
        let elapsed = if self.landing.use_test_clock {
            cx.background_executor().now().saturating_duration_since(running.at)
        } else {
            elapsed
        };
        match cue(elapsed, running.style) {
            Cue::Transition(strength) => {
                mark.strength = strength;
                let entity = cx.weak_entity();
                window.on_next_frame(move |_, cx| {
                    let _ = entity.update(cx, |sw, cx| {
                        if sw.landing.generation == generation {
                            cx.notify();
                        }
                    });
                });
            }
            Cue::Hold(remaining) => {
                mark.strength = running.max_strength;
                if self.landing.timer.is_none() {
                    self.landing.timer = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(remaining).await;
                        let _ = this.update(cx, |sw, cx| {
                            if sw.landing.generation == generation {
                                cx.notify();
                            }
                        });
                    }));
                }
            }
            Cue::Done => self.dismiss_search_cue(cx),
        }
    }

    fn landing_waits_for_server(&self, hit: &Hit) -> bool {
        hit.page == Page::Section(Section::Server)
            && matches!(self.server_state.load, ServerLiveLoad::Loading)
            && matches!(
                hit.mark.as_str(),
                "Running"
                    | "Tailscale"
                    | "Signed in to Tailscale"
                    | "Serve over Tailscale"
                    | "Limit access to your Tailscale account"
                    | "DNS Name"
                    | "HTTPS"
                    | "Tags"
                    | "Device Name"
            )
    }

    fn landing_waits_for_data(&self, hit: &Hit) -> bool {
        match hit.page {
            Page::Section(Section::Server) => self.landing_waits_for_server(hit),
            Page::Section(Section::Themes) => {
                matches!(hit.mark.as_str(), "Light Mode" | "Dark Mode")
                    && (!self.theme_catalog_loaded || self.theme_catalog_task.is_some())
            }
            _ => false,
        }
    }

    /// Paint above both panes but below menus and sheets, without adding a hitbox or accessible node.
    pub(super) fn search_veil(
        &self,
        scroll: ScrollHandle,
        header_height: Pixels,
        frame_radii: Corners<Pixels>,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let mark = self.landing.mark.as_ref()?;
        if mark.started.is_none() && self.landing_waits_for_data(&mark.hit) {
            return None;
        }
        let frame = mark.frame.clone();
        let generation = self.landing.generation;
        let landed = mark.started.is_some();
        let primary = self.landing.primary.borrow().clone();
        let summary =
            self.landing.summary.borrow().clone().or_else(|| {
                self.landing.unavailable.get().then(|| "This control is unavailable right now.".to_owned())
            });
        let strength = mark.strength;
        let scrim = if theme.dark {
            alpha(mix(theme.chrome, 0x000000, 0.70), 0.20 * strength)
        } else {
            alpha(theme.text, 0.10 * strength)
        };
        let animated = mark.started.as_ref().is_some_and(|cue| cue.style != Style::Off);
        let radii = Corners { top_left: px(0.0), top_right: px(0.0), ..frame_radii };
        let entity = cx.weak_entity();
        Some(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    let viewport = scroll.bounds().intersect(&window.content_mask().bounds);
                    let row = frame.get();
                    let hole = row.map(|row| row.clipped.intersect(&viewport)).filter(|hole| !hole.is_empty());
                    if let Some(hole) = hole
                        && animated
                        && strength > 0.0
                    {
                        // Clip the cutout separately from the window corners, so no band dims the shadow.
                        let veil = fill(bounds, scrim).corner_radii(radii);
                        for band in veil_bands(bounds, hole.intersect(&bounds)).into_iter().filter(|b| !b.is_empty()) {
                            window.with_content_mask(Some(ContentMask { bounds: band }), |window| {
                                window.paint_quad(veil.clone());
                            });
                        }
                    }
                    if !landed || hole.is_none() {
                        let entity = entity.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = entity.update(cx, |sw, cx| {
                                sw.settle_search_frame(
                                    generation, &scroll, viewport, row, primary, summary, window, cx,
                                );
                            });
                        });
                    }
                },
            )
            .absolute()
            .inset_0()
            .top(header_height)
            .into_any_element(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn settle_search_frame(
        &mut self,
        generation: u64,
        scroll: &ScrollHandle,
        viewport: Bounds<Pixels>,
        row: Option<RowBounds>,
        primary: Option<FocusHandle>,
        summary: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.landing.generation != generation {
            return;
        }
        let style = self.search_motion();
        let Some(mark) = &self.landing.mark else { return };
        if mark.started.is_some() || !window.is_window_active() || window.focused(cx) != mark.source_focus {
            self.dismiss_search_cue(cx);
            return;
        }
        if self.landing_waits_for_data(&mark.hit) {
            return;
        }
        let Some(mark) = &mut self.landing.mark else { return };
        if viewport.is_empty() {
            // A layout with no viewport cannot distinguish hidden from clipped.
            return;
        }
        if let Some(row) = row {
            if !std::mem::replace(&mut mark.revealed, true) {
                let offset = scroll.offset();
                let y = reveal_offset(row.row, viewport, offset.y, scroll.max_offset().y);
                if y != offset.y {
                    scroll.set_offset(point(offset.x, y));
                    cx.notify();
                    return;
                }
            }
            if !row.clipped.intersect(&viewport).is_empty() {
                let target = primary.unwrap_or_else(|| {
                    let message = summary
                        .map_or_else(|| mark.hit.title.clone(), |summary| format!("{}: {summary}", mark.hit.title));
                    self.landing.notice = Some((message, false));
                    self.page_heading.clone()
                });
                let at = Instant::now();
                #[cfg(test)]
                let at = if self.landing.use_test_clock { cx.background_executor().now() } else { at };
                mark.started = Some(RunningCue { at, style, max_strength: 1.0 });
                self.landing.blur = Some(cx.on_blur(&target, window, |sw, _, cx| sw.dismiss_search_cue(cx)));
                target.focus(window, cx);
                cx.notify();
                return;
            }
        }
        self.landing.notice = Some((format!("{} is not available in this state.", mark.hit.title), true));
        self.page_heading.focus(window, cx);
        self.dismiss_search_cue(cx);
    }

    /// Register a primary control alongside its actual row, not by looking up
    /// an accessible name (which need not be unique or match the search title).
    pub(super) fn search_primary(&self, mark: &str, focus: FocusHandle) -> FocusHandle {
        if self.is_search_target(mark) {
            self.landing.primary.replace(Some(focus.clone()));
        }
        focus
    }

    /// The veil leaves the card untouched. Only the static cue changes the ring's adjacent surface.
    pub(super) fn row_surface(&self, label: &str, theme: &Theme) -> u32 {
        self.landing
            .mark
            .as_ref()
            .filter(|_| self.is_search_target(label))
            .and_then(SearchMark::static_tint_opacity)
            .map_or(theme.raised, |opacity| mix(theme.raised, theme.accent, opacity))
    }

    fn is_search_target(&self, mark: &str) -> bool {
        self.landing.mark.as_ref().is_some_and(|m| m.hit.mark == mark && m.hit.page == self.nav.current())
    }

    pub(super) fn search_summary(&self, mark: &str, text: &str) {
        if self.is_search_target(mark) {
            self.landing.summary.replace(Some(text.to_owned()));
        }
    }

    pub(super) fn control_focus(&self, id: impl Into<ElementId>, cx: &App) -> FocusHandle {
        self.landing.handles.borrow_mut().entry(id.into()).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
    }

    #[cfg(test)]
    pub(crate) fn rendered_control_focus(&self, id: &'static str) -> Option<FocusHandle> {
        self.landing.handles.borrow().get(&id.into()).cloned()
    }

    pub(super) fn primary_focus(&self, mark: &str, id: impl Into<ElementId>, cx: &App) -> DetailFocus {
        // A button can move here from a secondary slot where it was disabled.
        let handle = self.control_focus(id, cx).tab_stop(true);
        self.detail_focus(self.search_primary(mark, handle))
    }

    pub(super) fn primary_element(&self, mark: &str, control: Stateful<Div>, cx: &App) -> Stateful<Div> {
        self.primary_focus(mark, Element::id(&control).expect("Settings control id"), cx).track(control)
    }

    pub(super) fn primary_control(&self, mark: &str, control: Control, cx: &App) -> Control {
        if control.enabled() {
            let focus = self.primary_focus(mark, control.id().expect("Settings control id"), cx);
            control.map_element(|d| focus.track(d))
        } else {
            if self.is_search_target(mark) {
                self.landing.unavailable.set(true);
            }
            control
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn primary_button(
        &self,
        mark: &str,
        id: impl Into<ElementId>,
        label: &str,
        style: kit::ButtonStyle,
        enabled: bool,
        theme: &Theme,
        cx: &App,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Control {
        let button = kit::button(id, label, style, enabled, theme, on_click);
        let button = if mark == label { button } else { button.description(mark.to_owned()) };
        self.primary_control(mark, button, cx)
    }

    pub(super) fn toggle_switch(
        &self,
        id: &'static str,
        label: &str,
        on: bool,
        theme: &Theme,
        cx: &App,
        on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Control {
        self.primary_control(label, kit::toggle_switch(id, label, on, theme, on_toggle), cx)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn toggle_switch_for(
        &self,
        mark: &str,
        id: &'static str,
        label: &str,
        on: bool,
        theme: &Theme,
        cx: &App,
        on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Control {
        self.primary_control(mark, kit::toggle_switch(id, label, on, theme, on_toggle), cx)
    }

    pub(super) fn popup_trigger(
        &self,
        id: &'static str,
        label: &str,
        value: &str,
        menu_id: &'static str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let trigger = self.control_focus(id, cx);
        self.primary_element(
            label,
            kit::popup_trigger(
                id,
                label,
                value,
                self.menu_is_open(menu_id),
                theme,
                cx.listener(move |sw, _, window, cx| sw.toggle_option_menu(menu_id, trigger.clone(), window, cx)),
            )
            .capture_key_down(|ev, window, cx| {
                if ev.is_held && matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }),
            cx,
        )
    }

    pub(super) fn marked(&self, label: &str, element: Div, theme: &Theme) -> Stateful<Div> {
        self.mark_element(label, element.id(SharedString::from(format!("settings-row:{label}"))), theme)
    }

    fn mark_element(&self, label: &str, element: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
        let Some(mark) = self.landing.mark.as_ref().filter(|_| self.is_search_target(label)) else {
            return element;
        };
        element
            .relative()
            .when_some(mark.static_tint_opacity(), |d, opacity| d.bg(alpha(theme.accent, opacity)))
            .child(row_marker(mark, None))
    }

    pub(crate) fn row(
        &self,
        label: &str,
        subtitle: Option<&str>,
        right: impl IntoElement,
        theme: &Theme,
    ) -> Stateful<Div> {
        self.row_with_search_mark(label, label, subtitle, right, theme)
    }

    pub(crate) fn row_with_search_mark(
        &self,
        mark: &str,
        label: &str,
        subtitle: Option<&str>,
        right: impl IntoElement,
        theme: &Theme,
    ) -> Stateful<Div> {
        if let Some(text) = subtitle
            && self.is_search_target(mark)
            && self.landing.summary.borrow().is_none()
        {
            self.search_summary(mark, text);
        }
        self.marked(mark, kit::row(label, subtitle, right, theme), theme)
    }

    pub(crate) fn row_with_leading(
        &self,
        label: &str,
        leading: impl IntoElement,
        subtitle: Option<&str>,
        right: impl IntoElement,
        theme: &Theme,
    ) -> Stateful<Div> {
        self.marked(label, kit::row_with_leading(leading, label, subtitle, right, theme), theme)
    }

    pub(crate) fn disabled_row(
        &self,
        label: &str,
        subtitle: Option<&str>,
        right: impl IntoElement,
        theme: &Theme,
    ) -> Stateful<Div> {
        if self.is_search_target(label) && self.landing.summary.borrow().is_none() {
            self.search_summary(label, kit::NOT_ON_LINUX);
        }
        self.marked(label, kit::disabled_row(label, subtitle, right, theme), theme)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn disclosure_row(
        &self,
        label: &str,
        id: impl Into<ElementId>,
        leading: Option<AnyElement>,
        subtitle: Option<&str>,
        theme: &Theme,
        cx: &App,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let id = id.into();
        let focus = self.primary_focus(label, id.clone(), cx);
        let underlay = self.landing.mark.as_ref().filter(|_| self.is_search_target(label)).map(|mark| {
            let tint = mark.static_tint_opacity().map(|opacity| alpha(theme.accent, opacity));
            row_marker(mark, tint).into_any_element()
        });
        let row = kit::disclosure_row(id, leading, label, subtitle, theme, underlay, on_click);
        focus.track_row(row)
    }

    pub(crate) fn control_cell(&self, label: &str, theme: &Theme, cell: Div) -> Stateful<Div> {
        self.marked(label, cell, theme)
    }

    pub(super) fn detail_scroll(&mut self, id: ScrollId) -> ScrollHandle {
        if let Some((_, handle)) = self.detail_scrolls.iter().find(|(held, _)| *held == id) {
            return handle.clone();
        }
        let handle = ScrollHandle::new();
        self.detail_scrolls.push((id, handle.clone()));
        handle
    }
}

fn row_marker(mark: &SearchMark, tint: Option<Hsla>) -> impl IntoElement {
    let frame = mark.frame.clone();
    canvas(
        move |row, window, _| {
            frame.set(Some(RowBounds { row, clipped: row.intersect(&window.content_mask().bounds) }));
        },
        move |row, (), window, _| {
            if let Some(tint) = tint {
                window.paint_quad(fill(row, tint));
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Pointer, keyboard and accessibility adjustments share the control's callbacks.
pub(super) fn keyboard_adjustment(
    mut element: Stateful<Div>,
    focus: &DetailFocus,
    can_dec: bool,
    can_inc: bool,
    adjust: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let adjust = Rc::new(adjust);
    for (enabled, increment, action) in
        [(can_dec, false, AccessibleAction::Decrement), (can_inc, true, AccessibleAction::Increment)]
    {
        if enabled {
            let adjust = adjust.clone();
            element = element.on_a11y_action(action, move |_, window, cx| adjust(increment, window, cx));
        }
    }
    focus.track(element).on_key_down(move |event, window, cx| {
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "down" | "left" if can_dec => adjust(false, window, cx),
            "up" | "right" if can_inc => adjust(true, window, cx),
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
    })
}

#[cfg(test)]
mod mark_tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn enter_hold_and_exit_share_the_same_curve() {
        for (style, enter, hold, exit) in [(Style::Natural, 90, 900, 510), (Style::Snappy, 60, 700, 160)] {
            let at = |ms| cue(Duration::from_millis(ms), style);
            assert_eq!(at(0), Cue::Transition(0.0));
            assert!(matches!(at(enter - 1), Cue::Transition(x) if x > 0.0 && x <= 1.0));
            assert_eq!(at(enter), Cue::Hold(Duration::from_millis(hold)));
            assert_eq!(at(enter + hold), Cue::Transition(1.0));
            assert!(matches!(at(enter + hold + exit / 2), Cue::Transition(x) if x > 0.0 && x < 1.0));
            assert_eq!(at(enter + hold + exit), Cue::Done);
        }
    }

    #[::core::prelude::v1::test]
    fn reduced_motion_skips_both_transitions() {
        assert_eq!(cue(Duration::ZERO, Style::Off), Cue::Hold(Duration::from_millis(900)));
        assert_eq!(cue(Duration::from_millis(899), Style::Off), Cue::Hold(Duration::from_millis(1)));
        assert_eq!(cue(Duration::from_millis(900), Style::Off), Cue::Done);
    }

    #[::core::prelude::v1::test]
    fn disabling_motion_never_restarts_or_brightens_the_tint() {
        let start = Instant::now();
        let mut running = RunningCue { at: start, style: Style::Natural, max_strength: 1.0 };
        running.reduce_motion(0.4);
        assert_eq!(running.at, start);
        assert_eq!(running.max_strength, 0.4);
        assert_eq!(cue(Duration::from_millis(850), running.style), Cue::Hold(Duration::from_millis(50)));
        assert_eq!(cue(Duration::from_millis(1000), running.style), Cue::Done);
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[::core::prelude::v1::test]
    fn reveal_does_not_move_visible_rows_and_clamps_at_either_end() {
        let viewport = rect(0., 20., 300., 100.);
        let reveal = |y, h, offset| reveal_offset(rect(8., y, 200., h), viewport, px(offset), px(100.));
        assert_eq!(reveal(20., 100., -10.), px(-10.));
        assert_eq!(reveal(95., 30., -10.), px(-23.));
        assert_eq!(reveal(10., 30., -30.), px(-12.));
        assert_eq!(reveal(10., 30., -10.), px(0.));
        assert_eq!(reveal(160., 30., -80.), px(-100.));
        assert_eq!(reveal(50., 120., -10.), px(-40.));
        assert_eq!(reveal(28., 95., -10.), px(-18.));
    }

    #[::core::prelude::v1::test]
    fn quick_terminal_appearance_search_focuses_and_edits_the_matching_rows() {
        use super::super::scrollbar_tests::{open, sample};
        use crate::settings::{ColorScheme, PaneStyle, Settings};
        crate::workspace::tests::with_test_clipboard_workspace(
            module_path!(),
            "quick_terminal_appearance_search_focuses_and_edits_the_matching_rows",
            |_, app| {
                let base = Settings::update_committed(|s| s.color_scheme = ColorScheme::Light).unwrap();
                let mut view = open(app, Section::General, ColorScheme::Light, 600.);
                view.update(|sw, window, _| {
                    window.activate_window();
                    sw.use_test_search_cue_clock();
                    sw.system_motion = Style::Off;
                });
                sample(app, &view);
                let mut positions = Vec::new();
                for (section, label, control, menu) in [
                    ("Panes", "Pane style", "if-pane-style", None),
                    ("Quick Terminal Window", "Toolbar", "if-quick-toolbar", Some("if-quick-toolbar-menu")),
                    ("Quick Terminal Window", "Width", "if-quick-width", Some("if-quick-width-menu")),
                    ("Quick Terminal Window", "Height", "if-quick-height", Some("if-quick-height-menu")),
                    ("Quick Terminal Window", "Pane style", "if-quick-pane", Some("if-quick-pane-menu")),
                    ("Quick Terminal Window", "Style", "if-quick-style", Some("if-quick-style-menu")),
                    ("Quick Terminal Window", "Transparency", "if-quick-opacity", Some("if-quick-opacity-menu")),
                ] {
                    view.update(|sw, window, cx| {
                        sw.search_input.update(cx, |input, cx| input.focus(window, cx));
                        let hit = search::results(label, &sw.data.shortcuts, Some(Section::Interface))
                            .into_iter()
                            .find(|hit| hit.crumb == Some(section) && hit.title == label)
                            .unwrap();
                        sw.choose_search_result(&hit, window, cx);
                    });
                    for _ in 0..4 {
                        sample(app, &view);
                    }
                    view.update(|sw, window, cx| {
                        let scroll = sw.detail_scroll(ScrollId::Page(Page::Section(Section::Interface)));
                        let mark = sw.landing.mark.as_ref().expect("active spotlight");
                        assert!(mark.started.is_some());
                        let row = mark.frame.get().expect("mounted row").row;
                        assert_eq!(row.intersect(&scroll.bounds()), row);
                        positions.push(row.top() - scroll.offset().y);
                        let trigger = sw.control_focus(control, cx);
                        assert!(trigger.is_focused(window), "{section}: {label}");
                        assert!(sw.landing_notice().is_none());
                        if let Some(menu) = menu {
                            sw.toggle_option_menu(menu, trigger, window, cx);
                        }
                    });
                    if menu.is_some() {
                        sample(app, &view);
                        view.update(|sw, window, cx| {
                            for key in ["up", "enter"] {
                                let event = KeyDownEvent {
                                    keystroke: Keystroke::parse(key).unwrap(),
                                    is_held: false,
                                    prefer_character_input: false,
                                };
                                assert!(sw.option_menu_key(&event, window, cx));
                            }
                            assert!(sw.control_focus(control, cx).is_focused(window));
                        });
                    }
                }
                assert!(positions[1] > positions[0]);
                let saved = Settings::read_committed().unwrap();
                assert_eq!(
                    saved,
                    Settings {
                        quick_terminal_toolbar: crate::settings::ToolbarBehavior::ShowOnHover,
                        quick_terminal_width: 45,
                        quick_terminal_height: 45,
                        quick_terminal_style: Some(ColorScheme::Dark),
                        quick_terminal_pane_style: Some(PaneStyle::Compact),
                        quick_terminal_opacity: Some(0.3),
                        ..base
                    }
                );
            },
        );
    }

    #[::core::prelude::v1::test]
    fn opening_a_shortcut_result_keeps_every_control_inside_the_row() {
        use super::super::detail_focus::TabReveal;
        use crate::{marks::test_scene::SceneProbe, theme::color, workspace::tests::test_workspace_child};

        const KEYS: [&str; 4] = ["Ctrl+Alt+Shift+F10", "Ctrl+Alt+Shift+F11", "Ctrl+Alt+Shift+F12", "Ctrl+Alt+Shift+F9"];
        let name = "opening_a_shortcut_result_keeps_every_control_inside_the_row";
        if !test_workspace_child(module_path!(), name, |_, _| {}) {
            return;
        }
        let probe = SceneProbe::default();
        let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
        let mut app = probe.app_with_text_system(platform.text_system());
        app.update(gpui_kit::init);
        for width in [720., 880., 1100.] {
            let settings = app
                .open_window(size(px(width), px(640.)), |window, cx| {
                    let endpoint = "fixture.invalid";
                    cx.new(|cx| {
                        SettingsWindow::new(
                            Page::Section(Section::General),
                            false,
                            Default::default(),
                            None,
                            endpoint.into(),
                            Default::default(),
                            crate::diagnostics::local(endpoint, false, false),
                            None,
                            window,
                            cx,
                        )
                    })
                })
                .unwrap();
            let draw = |app: &mut HeadlessAppContext| {
                app.update_window(settings.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            };
            settings.update(&mut app, |_, window, _| window.activate_window()).unwrap();
            app.run_until_parked();
            settings
                .update(&mut app, |sw, window, cx| {
                    sw.use_test_search_cue_clock();
                    sw.system_motion = Style::Off;
                    let entry = sw.data.shortcuts.iter_mut().find(|e| e.id == "tab.prev").unwrap();
                    entry.custom_keys = Some(KEYS.map(String::from).into());
                    let mut server = entry.clone();
                    server.custom_keys = Some(vec![KEYS[3].into()]);
                    sw.effective_shortcuts = Some(crate::keybind::Keymap::new(&[server]));
                    sw.search_query = "Show Previous Tab".into();
                    sw.search_input.update(cx, |input, cx| input.focus(window, cx));
                    cx.notify();
                })
                .unwrap();
            draw(&mut app);
            settings
                .update(&mut app, |sw, window, cx| {
                    assert!(window.is_window_active());
                    let hit = sw.search_hits().remove(0);
                    assert_eq!(hit.title, "Show Previous Tab");
                    sw.choose_search_result(&hit, window, cx);
                })
                .unwrap();
            for _ in 0..4 {
                draw(&mut app);
            }
            let (row, muted) = settings
                .update(&mut app, |sw, window, _| {
                    assert_eq!(window.viewport_size().width, px(width));
                    let mark = sw.landing.mark.as_ref().expect("revealed shortcut row");
                    let row = mark.frame.get().unwrap().row;
                    let viewport = sw.detail_scroll(ScrollId::Page(Page::Section(Section::Shortcuts))).bounds();
                    assert_eq!(row.intersect(&viewport), row);
                    (row, color(sw.interface_theme().muted))
                })
                .unwrap();
            // Measure the actual Reset, removal and Add Key targets, not just
            // the visible portion of their paint after the card clips it.
            let ids = [ElementId::from("sc-reset-tab.prev")]
                .into_iter()
                .chain(KEYS.map(|key| ElementId::from((SharedString::from(format!("sc-key-tab.prev:{key}")), 0_usize))))
                .chain([ElementId::from("sc-tab.prev")]);
            let mut controls: Vec<Bounds<Pixels>> = Vec::new();
            for id in ids {
                let reveal = settings
                    .update(&mut app, |sw, _, cx| {
                        let reveal = TabReveal::new(sw.control_focus(id.clone(), cx));
                        sw.detail_tab_reveal = Some(reveal.clone());
                        cx.notify();
                        reveal
                    })
                    .unwrap();
                draw(&mut app);
                let control = reveal.measured_bounds().expect("mounted control").inset(px(3.));
                assert_eq!(control.intersect(&row), control, "{id:?} at {width}px");
                if let Some(last) = controls.last() {
                    assert!(
                        control.top() >= last.bottom()
                            || (control.center().y == last.center().y && control.left() >= last.right()),
                        "{id:?} at {width}px: {last:?} then {control:?}"
                    );
                }
                controls.push(control);
            }
            let add = controls.pop().unwrap();
            assert!(row.bottom() - add.bottom() >= px(crate::keycaps::HEIGHT), "space for the server note");
            let keys = &controls[1..]; // Skip Reset.
            assert!(keys[0].left() > controls[0].right());
            assert!(keys.last().unwrap().top() > keys[0].top(), "expected a wrap at {width}px");
            app.update_window(settings.into(), |_, window, _| {
                // Separators are the only muted glyphs on the control lines.
                let scale = window.scale_factor();
                let dots: Vec<_> = probe
                    .capture(window)
                    .glyphs
                    .into_iter()
                    .filter(|g| g.color == muted)
                    .map(|g| g.bounds.center())
                    .filter(|p| {
                        row.scale(scale).contains(p)
                            && p.y >= keys[0].top().scale(scale)
                            && p.y < add.bottom().scale(scale)
                    })
                    .collect();
                let mut expected = 0;
                for pair in keys.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    if a.top() == b.top() {
                        expected += 1;
                        let gap = Bounds::from_corners(a.top_right(), b.bottom_left()).scale(scale);
                        assert_eq!(
                            dots.iter().filter(|p| gap.contains(p)).count(),
                            1,
                            "missing separator at {width}px"
                        );
                    }
                }
                assert_eq!(dots.len(), expected, "separator at a line edge at {width}px: {dots:?}");
            })
            .unwrap();
            for pair in keys.windows(2) {
                if pair[0].top() != pair[1].top() {
                    assert_eq!(pair[1].left(), keys[0].left(), "wrapped chord at {width}px");
                }
            }
        }
    }

    #[::core::prelude::v1::test]
    fn selection_reveals_once_and_focuses_without_activation_or_stale_work() {
        use super::super::model::{ServerCheckFailure, ServerLiveInfo};
        use crate::workspace::tests::with_test_clipboard_workspace;

        with_test_clipboard_workspace(
            module_path!(),
            "selection_reveals_once_and_focuses_without_activation_or_stale_work",
            |_, app| {
                let settings = app.update(|cx| {
                    let path = crate::settings::Settings::settings_path().unwrap();
                    let local = path.with_file_name("local.sock").to_str().unwrap().to_owned();
                    super::super::open_with(
                        Page::Section(Section::General),
                        false,
                        crate::settings::Settings::default(),
                        None,
                        local.clone(),
                        Default::default(),
                        crate::diagnostics::local(&local, false, true),
                        None,
                        cx,
                    )
                    .unwrap()
                });
                app.update(|cx| settings.update(cx, |_, w, _| w.activate_window()).unwrap());
                let choose = |sw: &mut SettingsWindow, title, window: &mut Window, cx: &mut Context<SettingsWindow>| {
                    sw.search_input.update(cx, |input, cx| input.focus(window, cx));
                    let hit = search::results(title, &sw.data.shortcuts, None).remove(0);
                    assert_eq!(hit.title, title);
                    sw.choose_search_result(&hit, window, cx);
                };
                let draw = |cx: &mut App| {
                    cx.update_window(settings.into(), |_, w, cx| {
                        let _ = w.draw(cx);
                    })
                    .unwrap();
                };
                app.update(draw);
                let (general_scroll, old_offset) = app.update(|cx| {
                    settings
                        .update(cx, |sw, w, cx| {
                            sw.use_test_search_cue_clock();
                            sw.system_motion = Style::Off;
                            let scroll = sw.detail_scroll(ScrollId::Page(Page::Section(Section::General)));
                            let offset = scroll.offset();
                            choose(sw, "Tailscale sign-in", w, cx);
                            (scroll, offset)
                        })
                        .unwrap()
                });
                for _ in 0..4 {
                    app.update(draw);
                }
                let (scroll, offset) = app.update(|cx| {
                    settings
                        .update(cx, |sw, w, cx| {
                            let switch = sw.control_focus("notif-tailscale-sign-in", cx);
                            assert!(switch.is_focused(w));
                            assert!(sw.data.tailscale_sign_in_notifications);
                            let scroll = sw.detail_scroll(ScrollId::Page(Page::Section(Section::Notifications)));
                            let offset = scroll.offset();
                            assert!(offset.y < px(0.0));
                            let mark = sw.landing.mark.as_ref().expect("active spotlight");
                            let row = mark.frame.get().expect("mounted row").row;
                            assert_eq!(row.intersect(&scroll.bounds()), row);
                            assert_eq!(mark.started.as_ref().expect("laid out").style, Style::Off);
                            assert_eq!(general_scroll.offset(), old_offset);
                            (scroll, offset)
                        })
                        .unwrap()
                });
                app.update(draw);
                assert_eq!(scroll.offset(), offset);
                app.update(|cx| {
                    settings.update(cx, |sw, w, cx| choose(sw, "Label", w, cx)).unwrap();
                    draw(cx);
                    settings
                        .update(cx, |sw, w, cx| {
                            choose(sw, "Remote Address", w, cx);
                            // Keep status pending until the test supplies its result.
                            sw.server_state.op_seq += 1;
                        })
                        .unwrap();
                });
                for _ in 0..3 {
                    app.update(draw);
                }
                app.update(|cx| {
                    settings
                        .update(cx, |sw, w, cx| {
                            assert!(matches!(sw.server_state.load, ServerLiveLoad::Loading));
                            assert!(sw.control_focus("srv-pair", cx).is_focused(w));
                            assert!(sw.modal.is_none());
                            choose(sw, "Tailscale", w, cx);
                        })
                        .unwrap();
                });
                app.update(draw);
                app.update(|cx| {
                    settings
                        .update(cx, |sw, w, _| {
                            assert!(matches!(sw.server_state.load, ServerLiveLoad::Loading));
                            assert!(sw.page_heading.is_focused(w));
                            assert_eq!(sw.landing_notice(), Some(("Checking the server…", true)));
                            assert!(sw.landing.mark.as_ref().is_some_and(|mark| mark.started.is_none()));
                            sw.server_state.busy = None;
                            sw.server_state.load = ServerLiveLoad::Ready(Box::new(ServerLiveInfo {
                                status: rex_core::session::ServerStatus::parse(
                                    &serde_json::json!({"tailscale": {"state": "disabled"}}),
                                ),
                                version: None,
                                negotiated_revision: Some(24),
                                whoami: None,
                                installed: None,
                                pairing: None,
                            }));
                        })
                        .unwrap();
                });
                for _ in 0..3 {
                    app.update(draw);
                }
                app.update(|cx| {
                    settings
                        .update(cx, |sw, w, cx| {
                            assert!(sw.control_focus("srv-ts-enable", cx).is_focused(w));
                            assert!(sw.modal.is_none());
                            choose(sw, "Serve over Tailscale", w, cx);
                            sw.server_state.op_seq += 1;
                            sw.server_state.busy = None;
                            sw.server_state.load = ServerLiveLoad::Unavailable {
                                reason: ServerCheckFailure::NoListener,
                                message: "No listener".into(),
                            };
                        })
                        .unwrap();
                });
                for _ in 0..3 {
                    app.update(draw);
                }
                app.update(|cx| {
                    settings
                        .update(cx, |sw, w, cx| {
                            assert!(sw.page_heading.is_focused(w));
                            assert_eq!(
                                sw.landing_notice(),
                                Some(("Serve over Tailscale is not available in this state.", true))
                            );
                            assert!(sw.landing.mark.is_none());
                            assert!(!sw.client_label_input.read(cx).focus_handle(cx).is_focused(w));
                            assert_eq!(general_scroll.offset(), old_offset);
                            choose(sw, "Tailscale", w, cx);
                            assert!(sw.page_heading.is_focused(w));
                            sw.on_capture_key_down(
                                &KeyDownEvent {
                                    keystroke: Keystroke::parse("ctrl-f").unwrap(),
                                    is_held: false,
                                    prefer_character_input: false,
                                },
                                w,
                                cx,
                            );
                            assert!(sw.landing_notice().is_none());
                            sw.server_state.op_seq += 1;
                            sw.server_state.busy = None;
                            sw.server_state.load = ServerLiveLoad::Unavailable {
                                reason: ServerCheckFailure::NoListener,
                                message: "No listener".into(),
                            };
                        })
                        .unwrap()
                });
                app.update(draw);
                app.update(|cx| {
                    settings
                        .update(cx, |sw, w, cx| {
                            assert!(sw.search_input.read(cx).focus_handle(cx).is_focused(w));
                            assert!(sw.landing.mark.is_none());
                        })
                        .unwrap();
                });
            },
        );
    }

    #[::core::prelude::v1::test]
    fn veil_bands_cover_both_panes_below_the_header_except_the_row() {
        let body = rect(0., 48., 880., 592.);
        let hole = rect(244., 530., 580., 60.);
        let bands = veil_bands(body, hole);
        assert_eq!(
            bands,
            [
                rect(0., 48., 880., 482.),
                rect(0., 590., 880., 50.),
                rect(0., 530., 244., 60.),
                rect(824., 530., 56., 60.),
            ]
        );
    }
}
