//! Keys typed after a directional pane choice wait until Rex confirms that exact pane.

use std::{
    collections::{HashSet, VecDeque},
    time::{Duration, Instant},
};

use gpui_kit::{Context, Modifiers};
use rex_core::{input::PhysicalKey, keys::RexKey, session, view::SessionView};

use super::{
    FocusView, Msg, SurfaceKey, Workspace, pane_focus::FocusReply, presenter_window::surface_target::SurfaceTarget,
    presenters::Presenter, terminal_keys::HeldKeys,
};

pub(super) const HOLD_LIMIT: Duration = Duration::from_secs(3);
const MAX_EVENTS: usize = 256;
const MAX_BYTES: usize = 16 * 1024;
const MAX_VIEWS: usize = 512;

pub(super) const KEYS_NOT_SENT: &str = "Keys not sent. Rex did not confirm the pane you moved to.";
pub(super) const OTHER_PANE: &str = "Keys not sent. Rex focused a different pane than the one you moved to.";
pub(super) const TOO_MANY: &str = "Keys not sent. Too much was typed before Rex confirmed the pane.";
pub(super) const PASTE_NOT_SENT: &str =
    "Paste not sent. Rex has not confirmed the pane you moved to, so the keys around it were not sent either.";
// A failed move reports this instead of its error, since that toast would replace the hold's notice.
pub(super) const MOVE_NOT_CONFIRMED: &str =
    "Couldn't confirm the pane you moved to, so keys typed after the move were not sent.";
pub(super) const TEXT_NOT_SENT: &str =
    "Text not sent. Rex has not confirmed the pane you moved to, so the keys around it were not sent either.";

enum Held {
    Key { key: RexKey, prefix: Vec<String>, physical: Option<PhysicalKey>, typed_at: u64 },
    Release { code: u32, mods: Modifiers },
}

#[derive(Debug)]
struct SeenView {
    revision: u64,
    focused: bool,
}

#[derive(Debug)]
enum Proof {
    Wait,
    At(u64),
    Other,
    Missing,
}

enum Outcome {
    Wait,
    Deliver(u64, SurfaceTarget),
    Discard(&'static str),
}

pub(super) struct DirectionalHold {
    target: SurfaceTarget,
    tab: String,
    // Main must also show the tab; a tab or pane window shows it regardless of Rex's active tab.
    require_active: bool,
    reply: FocusReply,
    started: Instant,
    events: VecDeque<Held>,
    bytes: usize,
    down: HashSet<u32>,
    views: Vec<SeenView>,
    gone: bool,
}

impl DirectionalHold {
    fn note_view(&mut self, view: SessionView<'_>) {
        let block = self.target.block.as_str();
        let in_tab = view.window_of(block).and_then(|tab| tab.id()) == Some(self.tab.as_str());
        if !in_tab || view.block(block).is_none_or(|b| !session::is_terminal(b.raw())) || self.views.len() >= MAX_VIEWS
        {
            self.gone = true;
        }
        let focused = in_tab
            && view.window(&self.tab).and_then(|tab| tab.focused_block_id()) == Some(block)
            && (!self.require_active || view.active_window_id() == Some(self.tab.as_str()));
        let revision = view.revision();
        self.views.retain(|seen| seen.revision != revision);
        self.views.push(SeenView { revision, focused });
    }

    fn proof(&self) -> Proof {
        // A reply revision names no pane. Only the view at exactly that revision shows which one Rex focused.
        let reply = *self.reply.borrow();
        match reply {
            Some(FocusView::Confirmed(at)) => match self.views.iter().find(|seen| seen.revision == at) {
                Some(seen) if seen.focused => Proof::At(at),
                Some(_) => Proof::Other,
                None if self.views.iter().any(|seen| seen.revision > at) => Proof::Missing,
                None => Proof::Wait,
            },
            Some(FocusView::Unanswered(_)) => Proof::Missing,
            None if self.reply.has_changed().is_err() => Proof::Missing,
            None => Proof::Wait,
        }
    }

    // A key typed after a later view or frame showed another pane was meant for that pane.
    fn moved_away(&self, confirmed: u64, typed_at: u64) -> bool {
        self.views.iter().any(|seen| seen.revision > confirmed && seen.revision <= typed_at && !seen.focused)
    }
}

impl Workspace {
    pub(super) fn start_directional_hold(&mut self, target: SurfaceTarget, reply: FocusReply, require_active: bool) {
        let view = self.snapshot();
        let Some(tab) = view.window_of(&target.block).and_then(|tab| tab.id()).map(str::to_owned) else { return };
        let key = target.surface_key();
        let mut hold = DirectionalHold {
            target,
            tab,
            require_active,
            reply: reply.clone(),
            started: Instant::now(),
            events: VecDeque::new(),
            bytes: 0,
            down: HashSet::new(),
            views: Vec::new(),
            gone: false,
        };
        // The shown view can already be the matching one for a choice Rex has made before.
        if view.supersedes(&hold.target.session, 0) {
            hold.note_view(view);
        }
        self.directional_holds.insert(key, hold);
        let (tx, mut reply) = (self.msg_tx.clone(), reply);
        // A refused or dropped request closes the reply, so this ends without a timer.
        self.rt.spawn(async move {
            let _ = reply.changed().await;
            let _ = tx.send(Msg::DirectionalHold);
        });
    }

    pub(super) fn note_directional_hold_view(&mut self) {
        if self.directional_holds.is_empty() {
            return;
        }
        let view = self.displayed.snapshot();
        for hold in self.directional_holds.values_mut() {
            if view.session_id().is_none_or(|id| id == hold.target.session) {
                hold.note_view(view);
            }
        }
        let _ = self.msg_tx.send(Msg::DirectionalHold);
    }

    pub(super) fn wake_directional_holds(&self) {
        if !self.directional_holds.is_empty() {
            let _ = self.msg_tx.send(Msg::DirectionalHold);
        }
    }

    /// Returns whether the hold took the key, or dropped it when the hold overflowed.
    pub(super) fn hold_directional_key(
        &mut self,
        surface: SurfaceKey,
        key: &RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.directional_holds.contains_key(&surface) {
            return false;
        }
        if let Some(notice) = self.hold_expired(surface) {
            self.discard_directional_hold(surface, notice);
            return false;
        }
        let typed_at = self.view_floor();
        let hold = self.directional_holds.get_mut(&surface).unwrap();
        // Repeats of a key pressed before the move keep that key's own address.
        if key.action == "repeat" && !physical.is_some_and(|p| hold.down.contains(&p.code)) {
            return false;
        }
        let size = key.to_json().to_string().len() + prefix.iter().map(String::len).sum::<usize>();
        if hold.events.len() >= MAX_EVENTS || hold.bytes + size > MAX_BYTES {
            self.discard_directional_hold(surface, TOO_MANY);
            return true;
        }
        if key.action == "press"
            && let Some(physical) = physical
        {
            hold.down.insert(physical.code);
        }
        if hold.events.is_empty() {
            // Only typed keys need the notice when the hold runs out.
            let due = hold.started + HOLD_LIMIT;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(due.saturating_duration_since(Instant::now())).await;
                let _ = this.update(cx, |ws, cx| ws.drain_directional_holds(cx));
            })
            .detach();
        }
        hold.events.push_back(Held::Key { key: key.clone(), prefix: prefix.to_vec(), physical, typed_at });
        hold.bytes += size;
        self.note_pane_key();
        true
    }

    /// Returns whether the release belongs to a press the hold took.
    pub(super) fn hold_directional_release(&mut self, surface: SurfaceKey, code: u32, mods: Modifiers) -> bool {
        let Some(hold) = self.directional_holds.get_mut(&surface) else { return false };
        if !hold.down.remove(&code) {
            return false;
        }
        // Even a full hold takes the one release that pairs with each held press.
        hold.events.push_back(Held::Release { code, mods });
        true
    }

    pub(super) fn end_directional_hold(&mut self, surface: SurfaceKey) {
        self.discard_directional_hold(surface, KEYS_NOT_SENT);
    }

    /// Returns whether a hold refused the input.
    pub(super) fn refuse_during_directional_hold(&mut self, surface: SurfaceKey, notice: &'static str) -> bool {
        let Some(hold) = self.directional_holds.remove(&surface) else { return false };
        self.directional_hold_notice(surface, hold.target.connection, notice);
        true
    }

    fn discard_directional_hold(&mut self, surface: SurfaceKey, notice: &'static str) {
        let Some(hold) = self.directional_holds.remove(&surface) else { return };
        if !hold.events.is_empty() {
            self.directional_hold_notice(surface, hold.target.connection, notice);
        }
    }

    fn directional_hold_notice(&mut self, surface: SurfaceKey, connection: u64, notice: &'static str) {
        match surface {
            SurfaceKey::Presenter(token) if self.has_surface(surface) && self.current_control(connection) => {
                self.pane_window_notice(token, notice, true);
            }
            // A suspended presenter draws no notices; Main's toast shows while offline too.
            _ => self.toast_wrapped(notice, true),
        }
    }

    fn hold_expired(&self, surface: SurfaceKey) -> Option<&'static str> {
        let hold = &self.directional_holds[&surface];
        let main_route = surface != SurfaceKey::Main || self.main_stage_requires_address();
        let live = main_route
            && self.has_surface(surface)
            && hold.target.is_live(self)
            && !self.is_switching()
            && !self.has_chosen_host_switch();
        (hold.started.elapsed() >= HOLD_LIMIT || hold.gone || !live).then_some(KEYS_NOT_SENT)
    }

    fn hold_outcome(&self, surface: SurfaceKey) -> Outcome {
        if let Some(notice) = self.hold_expired(surface) {
            return Outcome::Discard(notice);
        }
        let hold = &self.directional_holds[&surface];
        match hold.proof() {
            Proof::Wait => Outcome::Wait,
            Proof::Missing => Outcome::Discard(KEYS_NOT_SENT),
            Proof::Other => Outcome::Discard(OTHER_PANE),
            Proof::At(revision) => match self.hold_route(surface) {
                None => Outcome::Wait,
                Some(route) if route.block == hold.target.block => Outcome::Deliver(revision, route),
                // Never redirect held keys to a pane the user didn't choose.
                Some(_) => Outcome::Discard(OTHER_PANE),
            },
        }
    }

    // The surface's own input route, including its paint fences, must name the chosen pane too.
    fn hold_route(&self, surface: SurfaceKey) -> Option<SurfaceTarget> {
        match surface {
            SurfaceKey::Main => {
                if self.displayed.awaiting_view_paint()
                    || self.main_window_input_pending()
                    || self.pending_pane_focus().is_some()
                    || self.focus_order.pane_input_pending(self.accepted_epoch())
                {
                    return None;
                }
                let block = self.focused_input_pane()?;
                if self.main_pane_is_lent(block) {
                    return None;
                }
                self.surface_target(Presenter::Main, block)
            }
            SurfaceKey::Presenter(token) => {
                if self.presenter_awaits_focus_paint(token) {
                    return None;
                }
                self.presenter_command_target(token)
            }
        }
    }

    pub(super) fn drain_directional_holds(&mut self, cx: &mut Context<Self>) {
        let surfaces: Vec<SurfaceKey> = self.directional_holds.keys().copied().collect();
        for surface in surfaces {
            match self.hold_outcome(surface) {
                Outcome::Wait => {}
                Outcome::Discard(notice) => {
                    self.discard_directional_hold(surface, notice);
                    cx.notify();
                }
                Outcome::Deliver(..) => match surface {
                    SurfaceKey::Main => {
                        let Some(mut held) =
                            self.with_surface(surface, |ws| std::mem::take(&mut ws.surface.held_terminal_keys))
                        else {
                            continue;
                        };
                        self.deliver_directional_hold(surface, &mut held, cx);
                        self.with_surface(surface, |ws| ws.surface.held_terminal_keys.extend(held));
                    }
                    SurfaceKey::Presenter(token) => self.deliver_presenter_hold(token, cx),
                },
            }
        }
    }

    pub(super) fn deliver_directional_hold(
        &mut self,
        surface: SurfaceKey,
        held: &mut HeldKeys,
        cx: &mut Context<Self>,
    ) {
        if !self.directional_holds.contains_key(&surface) {
            return;
        }
        let (confirmed, target) = match self.hold_outcome(surface) {
            Outcome::Wait => return,
            Outcome::Discard(notice) => {
                self.discard_directional_hold(surface, notice);
                cx.notify();
                return;
            }
            Outcome::Deliver(confirmed, target) => (confirmed, target),
        };
        let hold = self.directional_holds.remove(&surface).unwrap();
        let mut dropped = false;
        for event in &hold.events {
            match event {
                Held::Key { key, prefix, physical, typed_at } => {
                    if hold.moved_away(confirmed, *typed_at) {
                        dropped = true;
                        continue;
                    }
                    self.send_surface_key(held, Some(target.clone()), key.clone(), prefix, *physical, cx);
                }
                Held::Release { code, mods } => {
                    if let Some(key) = held.remove(code) {
                        key.release_surface(self, *mods);
                    }
                }
            }
        }
        if dropped {
            self.directional_hold_notice(surface, target.connection, OTHER_PANE);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn age_directional_hold(&mut self, surface: SurfaceKey, by: Duration) {
        let hold = self.directional_holds.get_mut(&surface).unwrap();
        hold.started -= by;
    }

    #[cfg(test)]
    pub(super) fn directional_hold_len(&self, surface: SurfaceKey) -> Option<usize> {
        self.directional_holds.get(&surface).map(|hold| hold.events.len())
    }

    #[cfg(test)]
    pub(super) fn directional_hold_reply(&self, surface: SurfaceKey) -> FocusReply {
        self.directional_holds[&surface].reply.clone()
    }
}
