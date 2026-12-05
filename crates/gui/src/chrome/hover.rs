use std::time::Instant;

use gpui_kit::{prelude::*, *};

use super::client_frame_insets;
use crate::{
    motion::{Feel, Spring, Style},
    theme::Theme,
    workspace::{Command, Workspace},
};

impl Workspace {
    /// Picks up the control the pointer is on and starts its tooltip's rest,
    /// or lets a tooltip go when the pointer or the control has gone.
    pub(super) fn sync_hover_tip(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.surface.find.as_ref().is_none_or(|find| find.total == 0) {
            crate::tooltip::forget("find-up");
            crate::tooltip::forget("find-down");
        }
        if self.surface.drag.is_some() || self.tab_reorder.carrying() || self.host_filter_menu {
            self.hover_tip = None;
            self.tip_dismissed = None;
            return;
        }
        let Some(hover) = crate::tooltip::hovered() else {
            self.hover_tip = None;
            self.tip_dismissed = None;
            return;
        };
        let insets = client_frame_insets(window.window_decorations());
        let mouse = window.mouse_position();
        let p = point(mouse.x - insets.left, mouse.y - insets.top);
        if !hover.bounds.contains(&p) {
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
                self.hover_tip = Some(crate::tooltip::Shown { hover, at: Instant::now() });
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(crate::tooltip::DELAY).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
                .detach();
            }
        }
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
        &self,
        theme: &Theme,
        now: Instant,
        viewport: Size<Pixels>,
        animating: &mut bool,
        window: &mut Window,
    ) -> Option<AnyElement> {
        let shown = self.hover_tip.as_ref()?;
        let rest = now.duration_since(shown.at).as_secs_f32() - crate::tooltip::DELAY.as_secs_f32();
        let show = crate::tooltip::show_for(rest, self.motion)?;
        *animating |= show < 1.0;
        let hover = shown.hover.clone();
        let stage = Bounds { origin: point(px(0.0), px(0.0)), size: viewport };
        let theme = theme.clone();
        let card = match hover.body.clone() {
            crate::tooltip::Body::Text { label, hint } => canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    let card = crate::tooltip::Card::new(&label, hint.as_deref(), show, &theme, window);
                    let placed = crate::tooltip::place(hover.bounds, card.size, stage, hover.side);
                    card.paint(placed, show, hover.colors.ground, hover.colors.edge, window, cx);
                },
            )
            .into_any_element(),
            crate::tooltip::Body::Tab(tab) => {
                // A tab's panes are read from what the window knows only while
                // its card is up.
                let lines = self.tab_card_lines(&tab, &theme);
                crate::tooltip::list_card(
                    tab.title.clone(),
                    lines,
                    hover.bounds,
                    hover.side,
                    stage,
                    show,
                    &theme,
                    window,
                )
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
        Some(div().absolute().top_0().left_0().size_full().child(card).into_any_element())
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
