use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use gpui_kit::{prelude::*, *};

use super::frame::content_frame;
use crate::{
    motion::{Feel, Spring, Style},
    theme::Theme,
    workspace::{Command, Workspace},
};

impl Workspace {
    /// Picks up the control the pointer is on and starts its tooltip's rest,
    /// or lets a tooltip go when the pointer or the control has gone.
    pub(super) fn sync_hover_tip(&mut self, window: &Window, cx: &mut Context<Self>) {
        let gone = self.hover_tip.as_ref().is_some_and(|shown| !crate::tooltip::laid_out(&shown.hover.key, window));
        if let Some(shown) = self.hover_tip.as_ref().filter(|_| gone) {
            crate::tooltip::forget(&shown.hover.key);
        }
        if gone {
            self.hover_tip = None;
        }
        crate::tooltip::forget_stale_hovered(window);
        crate::tooltip::reset_laid_out(window);
        if self.surface.find.as_ref().is_none_or(|find| find.total == 0) {
            crate::tooltip::forget("find-up");
            crate::tooltip::forget("find-down");
        }
        if self.surface.drag.is_some() || self.tab_reorder.carrying() || self.host_filter_menu {
            self.hover_tip = None;
            self.tip_dismissed = None;
            return;
        }
        let p = window.mouse_position();
        let sidebar_tabs =
            self.sidebar_open && !self.activity_fills_sidebar() && self.settings.toolbar_layout.has_sidebar();
        let mut hover = crate::tooltip::hovered();
        if let Some(shown) = &mut self.hover_tip
            && let Some(sidebar) = &shown.sidebar
        {
            let matching = hover.as_mut().filter(|hover| hover.key == shown.hover.key);
            match sidebar.anchor.get().filter(|_| sidebar_tabs) {
                Some(bounds) => {
                    shown.hover.bounds = bounds;
                    if let Some(hover) = matching {
                        hover.bounds = bounds;
                        shown.hover = hover.clone();
                    }
                }
                None => {
                    crate::tooltip::forget(&shown.hover.key);
                    self.hover_tip = None;
                    hover = crate::tooltip::hovered();
                }
            }
        }
        // Keep the card on the way across the close button without taking away the button's tooltip.
        if sidebar_tabs
            && let Some(shown) = &mut self.hover_tip
            && let Some(sidebar) = &mut shown.sidebar
            && let Some(card) = sidebar.card
            && crate::tooltip::sidebar_card_contains(shown.hover.bounds, card, p)
        {
            let nested = hover.filter(|hover| {
                matches!(hover.body, crate::tooltip::Body::Text { .. })
                    && hover.bounds.contains(&p)
                    && shown.hover.bounds.contains(&hover.bounds.center())
            });
            match (&mut sidebar.button_tip, nested) {
                (Some((tip, _)), Some(hover)) if tip.key == hover.key => *tip = hover,
                (_, Some(hover)) => {
                    sidebar.button_tip = Some((hover, Instant::now()));
                    wake_for_tooltip(cx);
                }
                (_, None) => sidebar.button_tip = None,
            }
            return;
        }
        let Some(hover) = hover else {
            self.hover_tip = None;
            self.tip_dismissed = None;
            return;
        };
        if !hover.bounds.contains(&p) || (!sidebar_tabs && matches!(hover.body, crate::tooltip::Body::SidebarTab(_))) {
            // A control that went without a hover-out leaves nothing behind.
            crate::tooltip::forget(&hover.key);
            self.hover_tip = None;
            return;
        }
        // A card the user clicked or typed away stays away, though the
        // pointer has not left the control it is anchored to.
        if self.tip_dismissed.as_deref() == Some(hover.key.as_str()) {
            self.hover_tip = None;
            return;
        }
        self.tip_dismissed = None;
        match &mut self.hover_tip {
            Some(shown) if shown.hover.key == hover.key => shown.hover = hover,
            _ => {
                let sidebar = matches!(hover.body, crate::tooltip::Body::SidebarTab(_))
                    .then(|| crate::tooltip::SidebarTip { anchor: Default::default(), card: None, button_tip: None });
                self.hover_tip = Some(crate::tooltip::Shown { hover, at: Instant::now(), sidebar });
                wake_for_tooltip(cx);
            }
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
        let measured = self.hover_tip.as_mut().filter(|shown| shown.hover.key == key).and_then(|shown| {
            let sidebar = shown.sidebar.as_ref()?;
            // A title or the live/cache source can change while the pointer is still.
            shown.hover.body = crate::tooltip::Body::SidebarTab(tab.clone());
            shown.hover.side = side;
            Some(sidebar.anchor.clone())
        });
        crate::tooltip::anchor_sidebar_tab(element, key.to_owned(), tab, side, theme, measured)
    }

    /// Takes a card down without the pointer moving, as a press on the tab or
    /// a key does. Its control stays quiet until the pointer leaves it.
    pub(crate) fn dismiss_card(&mut self) -> bool {
        let Some(shown) = self.hover_tip.as_ref().filter(|shown| shown.is_card()) else { return false };
        self.tip_dismissed = Some(shown.hover.key.clone());
        self.hover_tip = None;
        true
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
        let shown = self.hover_tip.as_ref()?;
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
                    crate::tooltip::forget(&hover.key);
                    self.hover_tip = None;
                    return None;
                }
                let sidebar = self.hover_tip.as_mut()?.sidebar.as_mut()?;
                if card_bounds.is_none()
                    && let Some((hover, at)) = sidebar.button_tip.take()
                {
                    // The button still owns the pointer after the last report disappears.
                    self.hover_tip = Some(crate::tooltip::Shown { hover, at, sidebar: None });
                    return self.tooltip_overlay(&theme, now, animating, window, cx);
                }
                sidebar.card = card_bounds;
                let input = sidebar_card_input(&hover, &sidebar.anchor, card_bounds, cx);
                let button_tip = sidebar.button_tip.clone().and_then(|(tip, at)| {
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
        let hovered = HOVERED.with(|h| h.borrow().as_deref() == Some(key));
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
                    crate::tooltip::forget(&key);
                    let _ = entity.update(cx, |ws, cx| {
                        if ws.hover_tip.as_ref().is_some_and(|shown| shown.hover.key == key) {
                            ws.hover_tip = None;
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

thread_local! {
    /// The sidebar row or toolbar item under the pointer. Hover arrives as
    /// an element callback without the workspace in reach, and a frame
    /// reads it back.
    static HOVERED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// An `on_hover` handler that marks `key` as under the pointer, for
/// [`Workspace::hover_amount`].
pub fn hover_tracker(key: String) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    move |hovered, window, _| {
        let changed = HOVERED.with(|h| {
            let mut h = h.borrow_mut();
            if *hovered {
                *h = Some(key.clone());
                true
            } else if h.as_deref() == Some(key.as_str()) {
                *h = None;
                true
            } else {
                false
            }
        });
        // Nothing else redraws for a hover alone: with motion off and the
        // cursor still, the change would wait for the next unrelated frame.
        if changed {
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
