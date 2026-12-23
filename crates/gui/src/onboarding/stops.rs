//! The walkthrough by keyboard. Tab goes through what the step shown can do, in
//! the order it is drawn. A group of choices is one stop, on the choice
//! picked, and the arrow keys pick the one beside it.

use std::{cell::Cell, rc::Rc};

use gpui_kit::{base::ElementExt as _, prelude::*, *};
use rex_core::session;

use super::{Click, is_onboarding, steps::StepPage};
use crate::{
    theme::{Theme, color},
    workspace::Workspace,
};

/// The stops of one step, as last drawn.
pub(crate) struct Stops {
    session: String,
    block: String,
    step: String,
    order: Vec<(&'static str, FocusHandle)>,
    /// The frame before's, whose handles this frame's take over.
    before: Vec<(&'static str, FocusHandle)>,
    /// The stop to draw a ring around.
    ringed: Option<&'static str>,
    /// The ring has only just come to this stop.
    arrived: bool,
    /// Where the ring came up, until the page has scrolled there.
    pub(super) reveal: Reveal,
}

pub(super) type Reveal = Rc<Cell<Option<Bounds<Pixels>>>>;

/// One stop, for the control that takes it.
#[derive(Clone)]
pub(super) struct Stop {
    id: &'static str,
    pub handle: FocusHandle,
    ringed: bool,
    reveal: Option<Reveal>,
}

impl Stop {
    /// Whether the ring has only just come here.
    pub fn arrived(&self) -> bool {
        self.reveal.is_some()
    }

    /// Makes a control in a card this stop. The ring lies outside the control, so nothing moves for it.
    pub fn on(self, control: Stateful<Div>, theme: &Theme) -> Stateful<Div> {
        let ink = color(Theme::ink_on(theme.bg));
        let ring = self.ringed.then(|| {
            div().absolute().inset(px(-RING)).rounded(px(12.0)).border_2().border_color(ink).on_prepaint(
                move |bounds, window, _| {
                    if let Some(reveal) = &self.reveal {
                        // These are the bounds inside its border.
                        reveal.set(Some(bounds.dilate(px(2.0))));
                        window.request_animation_frame();
                    }
                },
            )
        });
        control.relative().track_focus(&self.handle).children(ring)
    }
}

/// How far a stop's ring reaches past its control.
pub(super) const RING: f32 = 3.0;

type Pick = Rc<dyn Fn(usize, &mut Workspace, &mut Window, &mut Context<Workspace>)>;

/// A group of choices with its one stop.
pub(super) struct Choices {
    stop: Option<Stop>,
    at: usize,
    count: usize,
    pick: Pick,
}

impl Choices {
    /// `picked` is the choice picked among `count`, if one is.
    pub fn new(
        stop: Option<Stop>,
        picked: Option<usize>,
        count: usize,
        pick: impl Fn(usize, &mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) -> Self {
        Self { stop, at: picked.unwrap_or(0), count, pick: Rc::new(pick) }
    }

    pub fn tile(&self, index: usize, tile: Stateful<Div>, theme: &Theme, cx: &mut Context<Workspace>) -> Stateful<Div> {
        let Some(stop) = self.stop.clone().filter(|_| index == self.at) else { return tile };
        let (id, at, count, pick) = (stop.id, self.at, self.count, self.pick.clone());
        stop.on(tile, theme).on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
            let next = match ev.keystroke.key.as_str() {
                _ if ev.keystroke.modifiers.modified() || ws.focused_stop(window) != Some(id) => return,
                "left" | "up" => (at + count - 1) % count,
                "right" | "down" => (at + 1) % count,
                _ => return,
            };
            cx.stop_propagation();
            pick(next, ws, window, cx);
        }))
    }
}

/// Scrolls the page to a ring that has just come up outside `scroll`'s view.
pub(super) fn reveal(ring: &Reveal, scroll: &ScrollHandle) {
    let (Some(ring), view) = (ring.take(), scroll.bounds()) else { return };
    let by = (view.top() - ring.top()).max(px(0.0)) - (ring.bottom() - view.bottom()).max(px(0.0));
    if by != px(0.0) {
        let at = scroll.offset();
        scroll.set_offset(point(at.x, (at.y + by).clamp(-scroll.max_offset().y, px(0.0))));
    }
}

impl Workspace {
    /// Starts a frame's stops for the page that takes input.
    pub(super) fn begin_stops(&mut self, block: &str, step: &str, window: &mut Window, cx: &mut Context<Self>) {
        let same = self.onboarding_stops.as_ref().is_some_and(|stops| {
            stops.session == self.shown_id()
                && stops.block == block
                && stops.step == step
                && self.chosen_pane() == Some(block)
        });
        if !same {
            self.drop_stops(window, cx);
        }
        if self.chosen_pane() != Some(block) {
            return;
        }
        let (before, was_ringed, reveal) = self
            .onboarding_stops
            .take()
            .map_or_else(Default::default, |stops| (stops.order, stops.ringed, stops.reveal));
        let ringed = before.iter().find(|(_, focus)| focus.is_focused(window)).map(|(id, _)| *id);
        let ringed = ringed.filter(|_| window.last_input_was_keyboard());
        self.onboarding_stops = Some(Stops {
            session: self.shown_id().to_owned(),
            block: block.to_owned(),
            step: step.to_owned(),
            order: Vec::new(),
            before,
            ringed,
            arrived: ringed != was_ringed,
            reveal,
        });
    }

    /// The stop `id`, next in order, unless the page is only a picture of one.
    pub(super) fn stop(&mut self, id: &'static str, at: &StepPage, cx: &mut Context<Self>) -> Option<Stop> {
        let stops = self.onboarding_stops.as_mut().filter(|_| at.live)?;
        let handle = match stops.before.iter().find(|(before, _)| *before == id) {
            Some((_, handle)) => handle.clone(),
            None => cx.focus_handle().tab_stop(true),
        };
        stops.order.push((id, handle.clone()));
        let ringed = stops.ringed == Some(id);
        Some(Stop { id, handle, ringed, reveal: (ringed && stops.arrived).then(|| stops.reveal.clone()) })
    }

    /// Gives the keys back to the pane if the control that had them has gone.
    pub(super) fn end_stops(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stops) = &mut self.onboarding_stops else { return };
        let before = std::mem::take(&mut stops.before);
        let gone = |(_, handle): &(_, FocusHandle)| {
            handle.is_focused(window) && !stops.order.iter().any(|(_, kept)| kept == handle)
        };
        if before.iter().any(gone) {
            self.focus_pane_after_draw(window, cx);
        }
    }

    pub(super) fn drop_stops(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stops) = self.onboarding_stops.take() else { return };
        if stops.order.iter().any(|(_, handle)| handle.is_focused(window)) {
            self.focus_pane_after_draw(window, cx);
        }
    }

    fn focus_pane_after_draw(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.defer_in(window, |ws, window, cx| ws.surface.focus.focus(window, cx));
    }

    /// The stops drawn, while they still belong to what the window shows.
    pub(super) fn current_stops(&self) -> Option<&Stops> {
        let stops = self.onboarding_stops.as_ref()?;
        (stops.session == self.shown_id()
            && self.chosen_pane() == Some(stops.block.as_str())
            && self.onboarding_steps.get(&stops.block).map_or("", String::as_str) == stops.step
            && self.painted_bounds(&stops.block).is_some()
            && session::blocks(self.snapshot().raw())
                .any(|block| block["block_id"] == stops.block && is_onboarding(block)))
        .then_some(stops)
    }

    fn focused_stop(&self, window: &Window) -> Option<&'static str> {
        self.current_stops()?.order.iter().find(|(_, handle)| handle.is_focused(window)).map(|(id, _)| *id)
    }

    pub(crate) fn onboarding_has_focus(&self, window: &Window) -> bool {
        self.focused_stop(window).is_some()
    }

    pub(crate) fn onboarding_takes_tab(&self, window: &Window, cx: &App) -> bool {
        !self.overlay_has_keys(window, cx)
            && self.current_stops().is_some_and(|stops| !stops.order.is_empty())
            && (self.surface.focus.is_focused(window) || self.onboarding_has_focus(window))
    }

    pub(crate) fn onboarding_tab(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(stops) = self.current_stops() else { return false };
        let count = stops.order.len();
        let next = match stops.order.iter().position(|(_, handle)| handle.is_focused(window)) {
            Some(at) => (at + if back { count - 1 } else { 1 }) % count,
            None if count > 0 && self.surface.focus.is_focused(window) => {
                if back {
                    count - 1
                } else {
                    0
                }
            }
            None => return false,
        };
        stops.order[next].1.focus(window, cx);
        true
    }

    /// What the control at stop `id` does. A key that went down on another
    /// step doesn't count when it comes up on this one.
    pub(super) fn stop_click(
        id: &'static str,
        act: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Click {
        Box::new(cx.listener(move |ws, event: &ClickEvent, window, cx| {
            let by_key = matches!(event, ClickEvent::Keyboard(_));
            if by_key && ws.focused_stop(window) != Some(id) {
                return;
            }
            act(ws, window, cx);
            if by_key && ws.current_stops().is_none() {
                ws.surface.focus.focus(window, cx);
            }
        }))
    }
}

#[cfg(test)]
impl Stops {
    pub(super) fn handle(&self, id: &str) -> FocusHandle {
        self.order.iter().find(|(stop, _)| *stop == id).unwrap_or_else(|| panic!("no stop {id}")).1.clone()
    }
}

#[cfg(test)]
mod tests;
