use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

use super::frame::content_frame;
use crate::{
    motion::{Feel, Spring, Style},
    theme::Theme,
    tooltip::{HoverCallbacks, SidebarOverlay},
    workspace::{Command, Workspace},
};

impl Workspace {
    /// Picks up the control the pointer is on and starts its tooltip's rest,
    /// or lets a tooltip go when the pointer or the control has gone.
    pub(super) fn sync_hover_tip(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.hover_tips.begin_frame(window);
        if self.surface.find.as_ref().is_none_or(|find| find.total == 0) {
            self.hover_tips.forget("find-up");
            self.hover_tips.forget("find-down");
        }
        let dragging = self.surface.drag.is_some() || self.tab_reorder.carrying();
        if dragging || cx.has_active_drag() {
            self.hover_tips.clear_sidebar_close_hold();
        }
        if dragging || self.host_filter_menu {
            self.hover_tips.reset();
            return;
        }
        let sidebar_tabs =
            self.sidebar_open && !self.activity_fills_sidebar() && self.settings.toolbar_layout.has_sidebar();
        if self.hover_tips.sync(window, sidebar_tabs) {
            wake_for_tooltip(cx);
        }
    }

    pub(super) fn sidebar_tab_tip(
        &mut self,
        element: impl IntoElement + 'static,
        key: &str,
        tab: crate::tab_card::Tab,
        theme: &Theme,
    ) -> Stateful<Div> {
        let side = crate::toolbar::sidebar_card_side(self.settings.toolbar_layout);
        let measured = self.hover_tips.measure_sidebar_tab(key, &tab, side);
        crate::tooltip::anchor_sidebar_tab(element, key.to_owned(), tab, side, theme, measured)
    }

    /// Takes a card down without the pointer moving, as a press on the tab or
    /// a key does. Its control stays quiet until the pointer leaves it.
    pub(crate) fn dismiss_card(&mut self) -> bool {
        self.hover_tips.dismiss_card()
    }

    /// Draws the due tooltip over everything else, anchored to its control.
    pub(super) fn tooltip_overlay(
        &mut self,
        theme: &Theme,
        now: Instant,
        animating: &mut bool,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let shown = self.hover_tips.shown()?;
        let rest = now.duration_since(shown.at).as_secs_f32() - crate::tooltip::DELAY.as_secs_f32();
        let show = crate::tooltip::show_for(rest, self.motion)?;
        *animating |= show < 1.0;
        let hover = shown.hover.clone();
        let key = hover.key.clone();
        let stage = content_frame(window);
        let theme = theme.clone();
        let card = match hover.body.clone() {
            crate::tooltip::Body::Text { label, hint } => text_tooltip(label, hint, hover, stage, show, theme),
            crate::tooltip::Body::ToolbarTab { title, window: tab_id } => {
                let lines = self.toolbar_tab_lines(&tab_id, &theme);
                crate::tooltip::list_card(title, lines, hover.bounds, hover.side, stage, show, &theme, window)
            }
            crate::tooltip::Body::SidebarTab(tab) => {
                let sidebar_card = self.sidebar_status_card(&tab, &hover, stage, show, &theme, now);
                let card_bounds = sidebar_card.as_ref().map(|(bounds, _)| *bounds);
                let p = window.mouse_position();
                if !hover.bounds.contains(&p)
                    && !card_bounds.is_some_and(|card| crate::tooltip::sidebar_card_contains(hover.bounds, card, p))
                {
                    self.hover_tips.forget(&hover.key);
                    self.hover_tips.clear_shown(&hover.key);
                    return None;
                }
                if card_bounds.is_none() && self.hover_tips.fall_back_to_button_tip() {
                    return self.tooltip_overlay(&theme, now, animating, window, cx);
                }
                let SidebarOverlay { anchor, button_tip } = self.hover_tips.update_sidebar_overlay(card_bounds)?;
                let input = sidebar_card_input(&hover, &anchor, card_bounds, cx);
                let button_tip = button_tip.and_then(|(tip, at)| {
                    let crate::tooltip::Body::Text { label, hint } = tip.body.clone() else { return None };
                    let rest = now.saturating_duration_since(at).as_secs_f32() - crate::tooltip::DELAY.as_secs_f32();
                    let show = crate::tooltip::show_for(rest, self.motion)?;
                    *animating |= show < 1.0;
                    Some(text_tooltip(label, hint, tip, stage, show, theme.clone()))
                });
                let card = sidebar_card.map_or_else(
                    || {
                        let lines = self.tab_panes(&tab.source).iter().map(|pane| pane.line(self, &theme)).collect();
                        crate::tooltip::list_card(
                            tab.title,
                            lines,
                            hover.bounds,
                            hover.side,
                            stage,
                            show,
                            &theme,
                            window,
                        )
                    },
                    |(_, card)| card,
                );
                div().size_full().child(card).child(input).children(button_tip).into_any_element()
            }
            crate::tooltip::Body::Activity(row) => {
                let lines = self.activity_card_lines(&row, &theme);
                crate::tooltip::list_card(
                    row.title.clone(),
                    lines,
                    hover.bounds,
                    hover.side,
                    stage,
                    show,
                    &theme,
                    window,
                )
            }
        };
        let overlay = div().absolute().top_0().left_0().size_full().child(card).into_any_element();
        Some(crate::tooltip::gated(overlay, key))
    }

    /// How far a row's hover highlight has faded in, 0 to 1.
    pub fn hover_amount(&mut self, key: &str, now: Instant, animating: &mut bool) -> f32 {
        self.hover_amount_with_style(key, self.motion, now, animating)
    }

    pub(crate) fn hover_amount_with_style(
        &mut self,
        key: &str,
        motion: Style,
        now: Instant,
        animating: &mut bool,
    ) -> f32 {
        let hovered = self.hover_tips.highlights(key);
        if !hovered && !self.row_springs.contains_key(key) {
            return 0.0;
        }
        let s = self.row_spring(key.to_owned(), 0.0, Feel::Quick, now);
        s.set(if hovered { 1.0 } else { 0.0 });
        let v = s.step(motion, now);
        *animating |= !s.settled();
        v.clamp(0.0, 1.0)
    }

    fn row_spring(&mut self, key: String, initial: f32, feel: Feel, now: Instant) -> &mut Spring {
        let (frame, spring) = self.row_springs.entry(key).or_insert_with(|| (now, Spring::new(initial, feel)));
        *frame = now;
        spring
    }
}

fn wake_for_tooltip(cx: &mut Context<Workspace>) {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(crate::tooltip::DELAY).await;
        let _ = this.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

fn text_tooltip(
    label: SharedString,
    hint: Option<SharedString>,
    hover: crate::tooltip::Hover,
    stage: Bounds<Pixels>,
    show: f32,
    theme: Theme,
) -> AnyElement {
    div()
        .id("shortcut-tooltip")
        .role(accesskit::Role::Tooltip)
        .aria_label(label.clone())
        .when_some(hint.clone(), |d, h| d.aria_description(h))
        .child(canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                let card = crate::tooltip::Card::new(&label, hint.as_deref(), show, &theme, window);
                let placed = crate::tooltip::place(hover.bounds, card.size, stage, hover.side);
                card.paint(placed, show, hover.colors.ground, hover.colors.edge, window, cx);
            },
        ))
        .into_any_element()
}

fn sidebar_card_input(
    hover: &crate::tooltip::Hover,
    measured: &crate::tooltip::MeasuredAnchor,
    bounds: Option<Bounds<Pixels>>,
    cx: &Context<Workspace>,
) -> AnyElement {
    let anchor = hover.bounds;
    let measured = measured.clone();
    let key = hover.key.clone();
    let entity = cx.weak_entity();
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            // The row can move or disappear during layout without a pointer event.
            if measured.get() != Some(anchor) {
                window.on_next_frame(|window, _| window.refresh());
            }
            if let Some(bounds) = bounds {
                // The gap has no element to send mouse-out.
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture
                        && !crate::tooltip::sidebar_card_contains(anchor, bounds, ev.position)
                    {
                        window.refresh();
                    }
                });
            }
            let entity = entity.clone();
            let key = key.clone();
            window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    HoverCallbacks::for_app(cx).leave(&key);
                    let _ = entity.update(cx, |ws, cx| {
                        if ws.hover_tips.clear_shown(&key) {
                            cx.notify();
                        }
                    });
                }
            });
        },
    )
    .into_any_element()
}

/// Keeps a press aimed at the title from closing as the button comes out.
pub(crate) const CLOSE_READY: Duration = Duration::from_millis(150);

/// Decides whether a pointer press on a close button closes or goes to its tab.
#[derive(Default)]
pub(crate) struct CloseGuard {
    frame: Option<Instant>,
    /// Each button drawn this frame, with when its wait began and how long it lasts.
    out: HashMap<String, Button>,
    /// The button whose last press counted as a close.
    pressed: Option<String>,
}

struct Button {
    frame: Instant,
    since: Instant,
    wait: Duration,
}

impl CloseGuard {
    /// Stamps the frame that `note` calls belong to.
    pub(crate) fn begin_frame(&mut self, now: Instant) {
        self.frame = Some(now);
    }

    #[cfg(test)]
    pub(super) fn frame_started_at(&self) -> Option<Instant> {
        self.frame
    }

    /// Records how far `key`'s button is out in this frame.
    pub(crate) fn note(&mut self, key: &str, shown: f32) {
        if shown <= 0.0 {
            self.out.remove(key);
            return;
        }
        let Some(now) = self.frame else { return };
        self.out.entry(key.to_owned()).and_modify(|button| button.frame = now).or_insert(Button {
            frame: now,
            since: now,
            wait: CLOSE_READY,
        });
    }

    /// Forgets buttons this frame did not draw.
    pub(crate) fn retain_drawn(&mut self) {
        let Some(now) = self.frame else { return };
        self.out.retain(|_, button| button.frame >= now);
    }

    /// Says whether a press on `key` closes.
    pub(crate) fn press(&mut self, key: &str, at: Instant) -> bool {
        let ready = self.out.get(key).is_some_and(|b| at.saturating_duration_since(b.since) >= b.wait);
        if !ready && let Some(button) = self.out.get_mut(key) {
            button.since = at;
            // The next press can be the second click of a double-click.
            button.wait = button.wait.max(super::DOUBLE_CLICK);
        }
        self.pressed = ready.then(|| key.to_owned());
        ready
    }

    /// Whether the press behind a pointer click on `key`'s button closes.
    pub(crate) fn take_press(&mut self, key: &str) -> bool {
        self.pressed.take_if(|pressed| pressed == key).is_some()
    }
}

/// An `on_hover` handler that marks `key` as under the pointer, for
/// [`Workspace::hover_amount`].
pub fn hover_tracker(key: String) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    move |hovered, window, cx| {
        // With motion off, nothing else redraws for a hover alone.
        if HoverCallbacks::for_app(cx).track_highlight(&key, *hovered) {
            window.refresh();
        }
    }
}

/// A tooltip for `element`, labelled `label` with the keys that do the same,
/// anchored to the control rather than the pointer.
pub(crate) fn hint_tip(
    element: Stateful<Div>,
    key: impl Into<SharedString>,
    label: impl Into<SharedString>,
    hint: Option<String>,
    above: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let side = if above { crate::tooltip::Side::Above } else { crate::tooltip::Side::Below };
    crate::tooltip::anchor(element, key, label, hint, side, theme)
}

/// The name and key a control's tooltip shows: the action's name, and the
/// key the user's bindings give it, if they give it one.
pub(crate) fn tip_text(label: &str, cmd: &Command, keys: &crate::keybind::Keymap) -> (String, Option<String>) {
    (label.to_owned(), keys.hint(cmd))
}

/// A tooltip for a control that runs `cmd`, after the same rest as a pane
/// header's button.
pub(crate) fn command_tip(
    element: Stateful<Div>,
    key: impl Into<SharedString>,
    label: &str,
    cmd: &Command,
    keys: &crate::keybind::Keymap,
    above: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let (label, hint) = tip_text(label, cmd, keys);
    hint_tip(element, key, label, hint, above, theme)
}

/// A tooltip that only names the control, for one with no action to run.
pub(crate) fn plain_tip(
    element: Stateful<Div>,
    key: impl Into<SharedString>,
    label: &str,
    above: bool,
    theme: &Theme,
) -> Stateful<Div> {
    hint_tip(element, key, label, None, above, theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[::core::prelude::v1::test]
    fn a_close_button_takes_a_press_once_it_has_been_coming_out_long_enough() {
        let start = Instant::now();
        let mut guard = CloseGuard::default();
        guard.begin_frame(start);
        guard.note("early", 0.2);
        assert!(!guard.press("early", start + ms(100)));
        assert!(!guard.take_press("early"));
        guard.begin_frame(start + ms(10));
        guard.note("tab", 0.2);
        guard.begin_frame(start + ms(60));
        guard.note("tab", 0.8);
        guard.begin_frame(start + ms(120));
        guard.note("tab", 1.0);
        assert!(guard.press("tab", start + ms(10) + CLOSE_READY), "the wait counts from the first frame out");
        assert!(guard.take_press("tab"));
        assert!(!guard.take_press("tab"), "a press closes through one click only");
        assert!(!guard.take_press("other"));
    }

    #[::core::prelude::v1::test]
    fn a_close_button_that_goes_in_or_is_not_drawn_waits_again() {
        let start = Instant::now();
        let mut guard = CloseGuard::default();
        guard.begin_frame(start);
        guard.note("tab", 1.0);
        guard.begin_frame(start + ms(200));
        guard.note("tab", 0.0);
        guard.begin_frame(start + ms(210));
        guard.note("tab", 0.3);
        assert!(!guard.press("tab", start + ms(300)));
        guard.begin_frame(start + ms(211));
        guard.retain_drawn();
        guard.begin_frame(start + ms(400));
        guard.note("tab", 0.3);
        assert!(guard.press("tab", start + ms(400) + CLOSE_READY));
    }

    #[::core::prelude::v1::test]
    fn a_press_after_a_guarded_press_stays_on_the_tab() {
        let start = Instant::now();
        let mut guard = CloseGuard::default();
        guard.begin_frame(start);
        guard.note("tab", 1.0);
        assert!(!guard.press("tab", start + ms(10)));
        assert!(!guard.take_press("tab"));
        assert!(!guard.press("tab", start + ms(210)), "the next press is still part of a double-click");
        assert!(!guard.take_press("tab"));
        assert!(guard.press("tab", start + ms(210) + crate::chrome::DOUBLE_CLICK));
        assert!(guard.take_press("tab"));
    }
}
