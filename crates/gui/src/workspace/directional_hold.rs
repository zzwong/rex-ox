//! Keys typed after a directional pane choice wait until Rex confirms that exact pane.

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use gpui_kit::{Context, Modifiers};
use rex_core::{input::PhysicalKey, keys::RexKey, session, view::SessionView};
use tokio::sync::watch;

use super::{
    FocusView, Msg, SurfaceKey, Workspace,
    pane_focus::{FocusCompletion, FocusReply},
    presenter_window::surface_target::SurfaceTarget,
    presenters::Presenter,
    terminal_keys::{HeldKey, HeldKeys},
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
pub(super) const TEXT_NOT_SENT: &str =
    "Text not sent. Rex has not confirmed the pane you moved to, so the keys around it were not sent either.";

enum Held {
    Key {
        key: RexKey,
        prefix: Vec<String>,
        physical: Option<PhysicalKey>,
        typed_at: u64,
    },
    Release {
        code: u32,
        mods: Modifiers,
    },
    /// A repeat of a press sent before the move, which keeps that press's pane.
    EarlierRepeat {
        code: u32,
        key: RexKey,
        prefix: Vec<String>,
    },
    /// A release of a press sent before the move; the press is in `DirectionalHold::earlier`.
    EarlierRelease {
        code: u32,
        mods: Modifiers,
    },
}

/// The mutation's own reply, kept apart from reads that only observe the session.
pub(super) struct HoldLink {
    reply: watch::Sender<Option<FocusView>>,
    typed: Arc<AtomicBool>,
}

impl HoldLink {
    pub(super) fn replied(&self, revision: u64) {
        let _ = self.reply.send(Some(FocusView::Confirmed(revision)));
    }

    /// The hold shows its own notice, which a failure toast would replace.
    pub(super) fn quiet(&self) -> Arc<AtomicBool> {
        self.typed.clone()
    }
}

struct SeenView {
    revision: u64,
    focused: bool,
}

enum Proof {
    Wait,
    At(u64),
    Other,
    Missing,
}

enum Outcome {
    Wait,
    Deliver(u64, SurfaceTarget),
    /// Discards held input and refuses more until the request settles.
    Refuse(&'static str),
    End(&'static str),
}

pub(super) struct DirectionalHold {
    target: SurfaceTarget,
    tab: String,
    // Main must also show the tab; a tab or pane window shows it regardless of Rex's active tab.
    require_active: bool,
    reply: FocusReply,
    typed: Arc<AtomicBool>,
    started: Instant,
    events: VecDeque<Held>,
    /// Held events other than earlier repeats, which a key held down for the whole wait can fill.
    counted: usize,
    bytes: usize,
    /// Held presses, with the size their release counts.
    down: HashMap<u32, usize>,
    earlier: HashMap<u32, HeldKey>,
    views: Vec<SeenView>,
    gone: bool,
    refused: Option<&'static str>,
}

impl DirectionalHold {
    fn note_view(&mut self, view: SessionView<'_>, usable: bool) {
        let block = self.target.block.as_str();
        let in_tab = view.window_of(block).and_then(|tab| tab.id()) == Some(self.tab.as_str());
        if !usable
            || !in_tab
            || view.block(block).is_none_or(|b| !session::is_terminal(b.raw()))
            || self.views.len() >= MAX_VIEWS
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

    fn admit(&mut self, bytes: usize, counted: bool) -> bool {
        if (counted && self.counted >= MAX_EVENTS) || bytes > MAX_BYTES - self.bytes {
            return false;
        }
        self.bytes += bytes;
        self.counted += usize::from(counted);
        true
    }

    fn holds_keys(&self) -> bool {
        self.events.iter().any(|held| matches!(held, Held::Key { .. }))
    }
}

fn key_size(key: &RexKey, prefix: &[String]) -> usize {
    key.key.len() + key.text.len() + prefix.iter().map(String::len).sum::<usize>()
}

impl Workspace {
    pub(super) fn start_directional_hold(
        &mut self,
        target: SurfaceTarget,
        completed: &mut FocusCompletion,
        require_active: bool,
    ) {
        let view = self.snapshot();
        let Some(tab) = view.window_of(&target.block).and_then(|tab| tab.id()).map(str::to_owned) else { return };
        let key = target.surface_key();
        let (sender, reply) = watch::channel(None);
        let typed = Arc::new(AtomicBool::new(false));
        completed.hold = Some(HoldLink { reply: sender, typed: typed.clone() });
        let started = Instant::now();
        let mut hold = DirectionalHold {
            target,
            tab,
            require_active,
            reply: reply.clone(),
            typed,
            started,
            events: VecDeque::new(),
            counted: 0,
            bytes: 0,
            down: HashMap::new(),
            earlier: HashMap::new(),
            views: Vec::new(),
            gone: false,
            refused: None,
        };
        // The shown view can already be the matching one for a choice Rex has made before.
        if view.supersedes(&hold.target.session, 0) {
            hold.note_view(view, self.hold_target_usable(&hold.target));
        }
        self.discard_directional_hold(key, KEYS_NOT_SENT);
        self.directional_holds.insert(key, hold);
        let (tx, mut reply) = (self.msg_tx.clone(), reply);
        self.rt.spawn(async move {
            let _ = tokio::time::timeout(HOLD_LIMIT, reply.changed()).await;
            let _ = tx.send(Msg::DirectionalHold);
            tokio::time::sleep_until((started + HOLD_LIMIT).into()).await;
            let _ = tx.send(Msg::DirectionalHold);
        });
    }

    /// An unavailable pane, or one its window no longer shows, can't take keys held before, even if it returns.
    fn hold_target_usable(&self, target: &SurfaceTarget) -> bool {
        let surface = match target.surface_key() {
            SurfaceKey::Main => Presenter::Main,
            SurfaceKey::Presenter(token) => Presenter::Window(token),
        };
        self.surface_presents(surface, &target.block) && self.pane_availability(&target.block).is_none()
    }

    pub(super) fn note_directional_hold_view(&mut self) {
        if self.directional_holds.is_empty() {
            return;
        }
        let usable: Vec<(SurfaceKey, bool)> = self
            .directional_holds
            .iter()
            .map(|(&surface, hold)| (surface, self.hold_target_usable(&hold.target)))
            .collect();
        let view = self.displayed.snapshot();
        for (surface, usable) in usable {
            let hold = self.directional_holds.get_mut(&surface).unwrap();
            if view.session_id().is_none_or(|id| id == hold.target.session) {
                hold.note_view(view, usable);
            }
        }
        let _ = self.msg_tx.send(Msg::DirectionalHold);
    }

    pub(super) fn note_directional_hold_availability(&mut self) {
        let lost: Vec<SurfaceKey> = self
            .directional_holds
            .iter()
            .filter(|(_, hold)| self.pane_availability(&hold.target.block).is_some())
            .map(|(&surface, _)| surface)
            .collect();
        for surface in lost {
            self.directional_holds.get_mut(&surface).unwrap().gone = true;
        }
        self.wake_directional_holds();
    }

    pub(super) fn wake_directional_holds(&self) {
        if !self.directional_holds.is_empty() {
            let _ = self.msg_tx.send(Msg::DirectionalHold);
        }
    }

    /// Whether an earlier move on this surface still holds or refuses input.
    pub(super) fn directional_hold_pending(&self, surface: SurfaceKey) -> bool {
        self.directional_holds.contains_key(&surface)
    }

    /// Returns whether the hold took or refused the key.
    pub(super) fn hold_directional_key(
        &mut self,
        surface: SurfaceKey,
        held: &mut HeldKeys,
        key: &RexKey,
        prefix: &[String],
        physical: Option<PhysicalKey>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.settle_directional_hold(surface, held, cx) {
            return false;
        }
        let typed_at = self.view_floor();
        let hold = self.directional_holds.get_mut(&surface).unwrap();
        if let Some(notice) = hold.refused {
            let connection = hold.target.connection;
            self.directional_hold_notice(surface, connection, notice);
            return true;
        }
        let code = physical.map(|physical| physical.code);
        if key.action == "repeat" && !code.is_some_and(|code| hold.down.contains_key(&code)) {
            let Some(code) = code.filter(|code| held.contains_key(code) || hold.earlier.contains_key(code)) else {
                return false;
            };
            if hold.events.is_empty() {
                if let Some(prior) = held.get(&code) {
                    self.repeat_earlier_key(prior, key, prefix, cx);
                }
                return true;
            }
            // Earlier repeats count toward the byte limit only.
            if !hold.admit(key_size(key, prefix), false) {
                self.refuse_directional_input(surface, TOO_MANY, true);
                return true;
            }
            hold.events.push_back(Held::EarlierRepeat { code, key: key.clone(), prefix: prefix.to_vec() });
            return true;
        }
        let size = key_size(key, prefix);
        if !hold.admit(size, true) {
            self.refuse_directional_input(surface, TOO_MANY, true);
            return true;
        }
        if key.action == "press"
            && let Some(code) = code
        {
            hold.down.insert(code, key.key.len());
        }
        hold.typed.store(true, Ordering::Relaxed);
        hold.events.push_back(Held::Key { key: key.clone(), prefix: prefix.to_vec(), physical, typed_at });
        self.note_pane_key();
        true
    }

    /// Returns whether the hold took the release, or dropped it with the press it pairs with.
    pub(super) fn hold_directional_release(
        &mut self,
        surface: SurfaceKey,
        held: &mut HeldKeys,
        code: u32,
        mods: Modifiers,
    ) -> bool {
        let Some(hold) = self.directional_holds.get_mut(&surface) else { return false };
        if let Some(size) = hold.down.remove(&code) {
            if !hold.admit(size, true) {
                self.refuse_directional_input(surface, TOO_MANY, true);
            } else {
                hold.events.push_back(Held::Release { code, mods });
            }
            return true;
        }
        // An earlier press's release waits behind held keys so Rex sees them in typing order.
        if hold.events.is_empty() || hold.refused.is_some() {
            return false;
        }
        let Some(prior) = held.remove(&code) else { return false };
        if !hold.admit(prior.name().len(), true) {
            self.refuse_directional_input(surface, TOO_MANY, true);
            prior.release_surface(self, mods);
            return true;
        }
        hold.earlier.insert(code, prior);
        hold.events.push_back(Held::EarlierRelease { code, mods });
        true
    }

    /// Discards held keys and refuses more until the move settles, so later typing can't reach the old route.
    pub(super) fn end_directional_hold(&mut self, surface: SurfaceKey) {
        self.refuse_directional_input(surface, KEYS_NOT_SENT, false);
    }

    /// Returns whether a hold refused the input.
    pub(super) fn refuse_during_directional_hold(&mut self, surface: SurfaceKey, notice: &'static str) -> bool {
        if !self.directional_holds.contains_key(&surface) {
            return false;
        }
        self.refuse_directional_input(surface, notice, true);
        true
    }

    fn refuse_directional_input(&mut self, surface: SurfaceKey, notice: &'static str, always: bool) {
        let Some(mut hold) = self.directional_holds.remove(&surface) else { return };
        let shown = always || hold.holds_keys();
        self.release_earlier(&mut hold);
        hold.refused.get_or_insert(notice);
        if shown {
            hold.typed.store(true, Ordering::Relaxed);
            self.directional_hold_notice(surface, hold.target.connection, notice);
        }
        self.directional_holds.insert(surface, hold);
    }

    /// Discards the hold outright, for a surface or attachment that has gone.
    pub(super) fn discard_directional_hold(&mut self, surface: SurfaceKey, notice: &'static str) {
        let Some(mut hold) = self.directional_holds.remove(&surface) else { return };
        if hold.holds_keys() {
            self.directional_hold_notice(surface, hold.target.connection, notice);
        }
        self.release_earlier(&mut hold);
    }

    pub(super) fn end_directional_holds(&mut self) {
        let surfaces: Vec<SurfaceKey> = self.directional_holds.keys().copied().collect();
        for surface in surfaces {
            self.end_directional_hold(surface);
        }
    }

    // Earlier presses already reached their pane, so their releases go even when held keys don't.
    fn release_earlier(&self, hold: &mut DirectionalHold) {
        for held in hold.events.drain(..) {
            if let Held::EarlierRelease { code, mods } = held
                && let Some(prior) = hold.earlier.remove(&code)
            {
                prior.release_surface(self, mods);
            }
        }
        hold.down.clear();
        hold.counted = 0;
        hold.bytes = 0;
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

    fn hold_live(&self, hold: &DirectionalHold, surface: SurfaceKey) -> bool {
        let main_route = surface != SurfaceKey::Main || self.main_stage_requires_address();
        main_route
            && self.has_surface(surface)
            && hold.target.is_live(self)
            && !self.is_switching()
            && !self.has_chosen_host_switch()
    }

    fn hold_outcome(&self, surface: SurfaceKey) -> Outcome {
        let hold = &self.directional_holds[&surface];
        if !self.hold_live(hold, surface) {
            return Outcome::End(KEYS_NOT_SENT);
        }
        if hold.refused.is_some() {
            return if self.refusal_over(hold, surface) { Outcome::End(KEYS_NOT_SENT) } else { Outcome::Wait };
        }
        if hold.gone || hold.started.elapsed() >= HOLD_LIMIT {
            return Outcome::Refuse(KEYS_NOT_SENT);
        }
        match hold.proof() {
            Proof::Wait => Outcome::Wait,
            Proof::Missing => Outcome::Refuse(KEYS_NOT_SENT),
            Proof::Other => Outcome::Refuse(OTHER_PANE),
            Proof::At(revision) => match self.hold_route(surface) {
                None => Outcome::Wait,
                Some(route) if route.block == hold.target.block => Outcome::Deliver(revision, route),
                // Never redirect held keys to a pane the user didn't choose.
                Some(_) => Outcome::Refuse(OTHER_PANE),
            },
        }
    }

    // Until the reply's view is painted, the screen may show a pane Rex no longer focuses.
    fn refusal_over(&self, hold: &DirectionalHold, surface: SurfaceKey) -> bool {
        match *hold.reply.borrow() {
            Some(FocusView::Confirmed(revision)) => {
                self.view_floor() >= revision
                    && match surface {
                        SurfaceKey::Main => !self.displayed.awaiting_view_paint(),
                        SurfaceKey::Presenter(token) => !self.presenter_awaits_focus_paint(token),
                    }
            }
            Some(FocusView::Unanswered(_)) => true,
            None => hold.reply.has_changed().is_err() || hold.started.elapsed() >= HOLD_LIMIT,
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

    /// Settles what can be settled now; returns whether a hold still waits or refuses on the surface.
    pub(super) fn settle_directional_hold(
        &mut self,
        surface: SurfaceKey,
        held: &mut HeldKeys,
        cx: &mut Context<Self>,
    ) -> bool {
        while self.directional_holds.contains_key(&surface) {
            match self.hold_outcome(surface) {
                Outcome::Wait => return true,
                Outcome::Refuse(notice) => self.refuse_directional_input(surface, notice, false),
                Outcome::End(notice) => self.discard_directional_hold(surface, notice),
                Outcome::Deliver(confirmed, target) => {
                    let hold = self.directional_holds.remove(&surface).unwrap();
                    self.deliver_directional_hold(surface, hold, held, confirmed, target, cx);
                }
            }
            cx.notify();
        }
        false
    }

    pub(super) fn drain_directional_holds(&mut self, cx: &mut Context<Self>) {
        let surfaces: Vec<SurfaceKey> = self.directional_holds.keys().copied().collect();
        for surface in surfaces {
            match surface {
                SurfaceKey::Main => {
                    let Some(mut held) =
                        self.with_surface(surface, |ws| std::mem::take(&mut ws.surface.held_terminal_keys))
                    else {
                        self.discard_directional_hold(surface, KEYS_NOT_SENT);
                        continue;
                    };
                    self.settle_directional_hold(surface, &mut held, cx);
                    self.with_surface(surface, |ws| ws.surface.held_terminal_keys.extend(held));
                }
                SurfaceKey::Presenter(token) => {
                    // Only delivery needs the window's pressed keys.
                    while self.directional_holds.contains_key(&surface) {
                        match self.hold_outcome(surface) {
                            Outcome::Wait => break,
                            Outcome::Refuse(notice) => self.refuse_directional_input(surface, notice, false),
                            Outcome::End(notice) => self.discard_directional_hold(surface, notice),
                            Outcome::Deliver(..) => {
                                self.deliver_presenter_hold(token, cx);
                                break;
                            }
                        }
                        cx.notify();
                    }
                }
            }
        }
    }

    fn deliver_directional_hold(
        &mut self,
        surface: SurfaceKey,
        mut hold: DirectionalHold,
        held: &mut HeldKeys,
        confirmed: u64,
        target: SurfaceTarget,
        cx: &mut Context<Self>,
    ) {
        let mut dropped = false;
        for event in std::mem::take(&mut hold.events) {
            match event {
                Held::Key { key, prefix, physical, typed_at } => {
                    if hold.moved_away(confirmed, typed_at) {
                        dropped = true;
                        continue;
                    }
                    self.send_surface_key(held, Some(target.clone()), key, &prefix, physical, cx);
                }
                Held::Release { code, mods } => {
                    if let Some(key) = held.remove(&code) {
                        key.release_surface(self, mods);
                    }
                }
                Held::EarlierRepeat { code, key, prefix } => {
                    if let Some(prior) = hold.earlier.get(&code).or_else(|| held.get(&code)) {
                        self.repeat_earlier_key(prior, &key, &prefix, cx);
                    }
                }
                Held::EarlierRelease { code, mods } => {
                    if let Some(prior) = hold.earlier.remove(&code) {
                        prior.release_surface(self, mods);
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
    pub(super) fn directional_hold_refusing(&self, surface: SurfaceKey) -> bool {
        self.directional_holds.get(&surface).is_some_and(|hold| hold.refused.is_some())
    }

    #[cfg(test)]
    pub(super) fn directional_hold_reply(&self, surface: SurfaceKey) -> FocusReply {
        self.directional_holds[&surface].reply.clone()
    }
}
