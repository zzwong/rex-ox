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
use serde_json::json;
use tokio::sync::{mpsc, watch};

use super::{
    FocusView, Msg, SurfaceKey, Workspace,
    keyboard::KeyRepeat,
    pane_focus::{FocusCompletion, FocusReply},
    presenter_window::surface_target::SurfaceTarget,
    presenters::Presenter,
    terminal_keys::HeldKeys,
};

/// Held keys go or are dropped by this time after the move, whatever else the hold waits on.
pub(super) const DEADLINE: Duration = Duration::from_secs(6);
/// When a view Rex named but never sent is read once, counted from the move.
pub(super) const RECOVERY_AFTER: Duration = Duration::from_secs(3);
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
    Key { key: RexKey, prefix: Vec<String>, physical: Option<PhysicalKey>, typed_at: u64, terminal_repeat: bool },
    Release { code: u32, mods: Modifiers },
}

struct DownPress {
    release_size: usize,
    terminal_repeat: bool,
}

/// The mutation's own reply, kept apart from reads that only observe the session.
pub(super) struct HoldLink {
    reply: watch::Sender<Option<FocusView>>,
    typed: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<Msg>,
    target: SurfaceTarget,
    started: Instant,
}

impl HoldLink {
    pub(super) fn replied(&self, revision: u64) {
        // The floor outlives the hold, so a reply after the deadline or a later move still counts.
        let reply = FloorReply { target: self.target.clone(), revision, started: self.started };
        let _ = self.tx.send(Msg::DirectionalReply(reply));
        let _ = self.reply.send(Some(FocusView::Confirmed(revision)));
    }

    /// The hold shows its own notice, which a failure toast would replace.
    pub(super) fn quiet(&self) -> Arc<AtomicBool> {
        self.typed.clone()
    }
}

/// A revision Rex named for a move on the target's surface.
pub struct FloorReply {
    target: SurfaceTarget,
    revision: u64,
    started: Instant,
}

/// Fresh input on a surface waits until the window paints the last revision a move's reply named.
pub(super) struct DirectionalFloor {
    target: SurfaceTarget,
    revision: u64,
    read_at: Instant,
    read: bool,
    noticed: Vec<&'static str>,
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
    Superseded,
}

enum Outcome {
    Wait,
    Deliver(u64, SurfaceTarget),
    /// Discards held input and refuses more until the move settles.
    Refuse(&'static str),
    End(&'static str),
}

pub(super) struct DirectionalHold {
    target: SurfaceTarget,
    tab: String,
    // Main must also show the tab; a tab or pane window shows it regardless of Rex's active tab.
    require_active: bool,
    reply: FocusReply,
    choice: FocusReply,
    typed: Arc<AtomicBool>,
    started: Instant,
    events: VecDeque<Held>,
    counted: usize,
    bytes: usize,
    down: HashMap<u32, DownPress>,
    views: Vec<SeenView>,
    gone: bool,
    refused: Option<&'static str>,
    noticed: Vec<&'static str>,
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
                None if self.views.iter().any(|seen| seen.revision > at) => Proof::Superseded,
                None => Proof::Wait,
            },
            Some(FocusView::Unanswered(_)) => Proof::Missing,
            None if self.reply.has_changed().is_err() => Proof::Missing,
            None => Proof::Wait,
        }
    }

    fn replied(&self) -> Option<u64> {
        match *self.reply.borrow() {
            Some(FocusView::Confirmed(revision)) => Some(revision),
            _ => None,
        }
    }

    // A key typed after a later view showed another pane was meant for that pane.
    fn moved_away(&self, confirmed: u64, typed_at: u64) -> bool {
        self.views.iter().any(|seen| seen.revision > confirmed && seen.revision <= typed_at && !seen.focused)
    }

    fn admit(&mut self, bytes: usize) -> bool {
        if self.counted >= MAX_EVENTS || bytes > MAX_BYTES - self.bytes {
            return false;
        }
        self.bytes += bytes;
        self.counted += 1;
        true
    }

    fn holds_keys(&self) -> bool {
        self.events.iter().any(|held| matches!(held, Held::Key { .. }))
    }

    fn drop_events(&mut self) {
        self.events.clear();
        self.down.clear();
        self.counted = 0;
        self.bytes = 0;
    }
}

fn key_size(key: &RexKey, prefix: &[String]) -> usize {
    key.key.len() + key.text.len() + prefix.iter().map(String::len).sum::<usize>()
}

fn presenter(surface: SurfaceKey) -> Presenter {
    match surface {
        SurfaceKey::Main => Presenter::Main,
        SurfaceKey::Presenter(token) => Presenter::Window(token),
    }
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
        // A zoom-hidden pane still counts, as in directional choice.
        let usable = self.directional_blocks().get(target.block.as_str()) == Some(&presenter(key))
            && self.pane_availability(&target.block).is_none();
        let (sender, mut reply) = watch::channel(None);
        let typed = Arc::new(AtomicBool::new(false));
        let started = Instant::now();
        let tx = self.msg_tx.clone();
        completed.hold = Some(HoldLink { reply: sender, typed: typed.clone(), tx, target: target.clone(), started });
        let mut hold = DirectionalHold {
            target,
            tab,
            require_active,
            reply: reply.clone(),
            choice: completed.reply.subscribe(),
            typed,
            started,
            events: VecDeque::new(),
            counted: 0,
            bytes: 0,
            down: HashMap::new(),
            views: Vec::new(),
            gone: false,
            refused: None,
            noticed: Vec::new(),
        };
        // The shown view can already be the matching one for a choice Rex has made before.
        if view.supersedes(&hold.target.session, 0) {
            hold.note_view(view, usable);
        }
        self.discard_directional_hold(key, KEYS_NOT_SENT);
        self.directional_holds.insert(key, hold);
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            let deadline = tokio::time::sleep_until((started + DEADLINE).into());
            tokio::pin!(deadline);
            tokio::select! {
                _ = &mut deadline => {}
                _ = reply.changed() => {
                    // A refusal closes the channel without naming a revision to wake the window.
                    let _ = tx.send(Msg::DirectionalHold);
                    deadline.await;
                }
            }
            let _ = tx.send(Msg::DirectionalHold);
        });
    }

    /// Marks a chosen pane the window lost, even briefly; a zoom-hidden pane still counts.
    fn note_lost_targets(&mut self) {
        let shown = self.directional_blocks();
        let lost: Vec<SurfaceKey> = self
            .directional_holds
            .iter()
            .filter(|&(&surface, hold)| {
                let block = hold.target.block.as_str();
                shown.get(block) != Some(&presenter(surface))
                    || self.pane_availability(block).is_some()
                    || self.pane_is_closed(block)
            })
            .map(|(&surface, _)| surface)
            .collect();
        for surface in lost {
            self.directional_holds.get_mut(&surface).unwrap().gone = true;
        }
    }

    pub(super) fn note_directional_hold_view(&mut self) {
        if self.directional_holds.is_empty() {
            return;
        }
        self.note_lost_targets();
        let view = self.displayed.snapshot();
        for hold in self.directional_holds.values_mut() {
            if view.session_id().is_none_or(|id| id == hold.target.session) {
                hold.note_view(view, true);
            }
        }
        let _ = self.msg_tx.send(Msg::DirectionalHold);
    }

    pub(super) fn note_directional_hold_availability(&mut self) {
        self.note_lost_targets();
        self.wake_directional_holds();
    }

    pub(super) fn wake_directional_holds(&self) {
        if !self.directional_holds.is_empty() || !self.directional_floors.is_empty() {
            let _ = self.msg_tx.send(Msg::DirectionalHold);
        }
    }

    /// Whether an earlier move on this surface still holds or refuses input, once whatever can settle has.
    pub(super) fn directional_hold_pending(&mut self, surface: SurfaceKey, cx: &mut Context<Self>) -> bool {
        self.settle_directional_hold_now(surface, cx) || self.directional_floor_pending(surface)
    }

    pub(super) fn main_directional_terminal_repeat(&self) -> bool {
        let Some(code) = super::terminal_keys::down_code() else { return false };
        self.directional_holds
            .get(&SurfaceKey::Main)
            .and_then(|hold| hold.down.get(&code))
            .is_some_and(|press| press.terminal_repeat)
            || self.surface.held_terminal_keys.get(&code).is_some_and(|press| press.directional_terminal_repeat)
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
        let holding = self.settle_directional_hold(surface, held, cx);
        let floor_refused =
            !holding && key.action != "repeat" && self.refuse_below_directional_floor(surface, KEYS_NOT_SENT);
        if !holding && !floor_refused {
            return false;
        }
        let press = physical.filter(|_| key.action == "press");
        if floor_refused {
            self.clear_discarded_directional_repeat(surface, press);
            return true;
        }
        let typed_at = self.view_floor();
        let hold = self.directional_holds.get_mut(&surface).unwrap();
        // A repeat goes wherever its press went; one the hold took waits with it.
        if key.action == "repeat" && !physical.is_some_and(|physical| hold.down.contains_key(&physical.code)) {
            return false;
        }
        if let Some(notice) = hold.refused {
            self.clear_discarded_directional_repeat(surface, press);
            self.directional_hold_notice(surface, notice);
            return true;
        }
        if !hold.admit(key_size(key, prefix)) {
            self.clear_discarded_directional_repeat(surface, press);
            self.refuse_directional_input(surface, TOO_MANY, true);
            return true;
        }
        let mut terminal_repeat = false;
        if let Some(physical) = press {
            if surface == SurfaceKey::Main
                && let Some((repeat, kind)) =
                    self.key_repeat.as_mut().filter(|(repeat, _)| repeat.code == Some(physical.code))
            {
                repeat.held_directionally = true;
                terminal_repeat = matches!(kind, KeyRepeat::Terminal { .. });
            }
            held.remove(&physical.code);
            hold.down.insert(physical.code, DownPress { release_size: key.key.len(), terminal_repeat });
        }
        hold.typed.store(true, Ordering::Relaxed);
        hold.events.push_back(Held::Key {
            key: key.clone(),
            prefix: prefix.to_vec(),
            physical,
            typed_at,
            terminal_repeat,
        });
        self.note_pane_key();
        true
    }

    /// Returns whether the hold took the release because it holds the press.
    pub(super) fn hold_directional_release(&mut self, surface: SurfaceKey, code: u32, mods: Modifiers) -> bool {
        let Some(hold) = self.directional_holds.get_mut(&surface) else { return false };
        let Some(press) = hold.down.remove(&code) else { return false };
        if hold.admit(press.release_size) {
            hold.events.push_back(Held::Release { code, mods });
        } else {
            self.refuse_directional_input(surface, TOO_MANY, true);
        }
        true
    }

    /// Discards held keys and refuses more until the move settles, so later typing can't reach the old route.
    pub(super) fn end_directional_hold(&mut self, surface: SurfaceKey) {
        self.refuse_directional_input(surface, KEYS_NOT_SENT, false);
    }

    /// Returns whether a hold refused the input, after settling what it could.
    pub(super) fn refuse_during_directional_hold(
        &mut self,
        surface: SurfaceKey,
        notice: &'static str,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.settle_directional_hold_now(surface, cx) {
            return self.refuse_below_directional_floor(surface, notice);
        }
        // Keys Rex confirmed go first; this input can't pass them, so only it is refused.
        if matches!(self.hold_outcome(surface), Outcome::Deliver(..)) {
            self.directional_hold_notice(surface, notice);
            return true;
        }
        self.refuse_directional_input(surface, notice, true);
        true
    }

    pub(super) fn clear_discarded_directional_repeat(&mut self, surface: SurfaceKey, press: Option<PhysicalKey>) {
        // Ordinary Main can repeat without a recorded press when the last presenter closes.
        if surface == SurfaceKey::Main
            && let Some((key, _)) = self.key_repeat.as_ref()
            && let Some(code) = key.code
            && (press.is_some_and(|press| press.code == code)
                || (key.held_directionally
                    && self.directional_holds.get(&surface).is_some_and(|hold| hold.down.contains_key(&code))))
        {
            self.clear_key_repeat();
        }
    }

    fn refuse_directional_input(&mut self, surface: SurfaceKey, notice: &'static str, always: bool) {
        self.clear_discarded_directional_repeat(surface, None);
        let Some(hold) = self.directional_holds.get_mut(&surface) else { return };
        let shown = always || hold.holds_keys();
        hold.drop_events();
        hold.refused.get_or_insert(notice);
        if shown {
            hold.typed.store(true, Ordering::Relaxed);
            self.directional_hold_notice(surface, notice);
        }
    }

    /// Discards the hold outright, for a surface or attachment that has gone.
    pub(super) fn discard_directional_hold(&mut self, surface: SurfaceKey, notice: &'static str) {
        if self.directional_holds.get(&surface).is_some_and(DirectionalHold::holds_keys) {
            self.directional_hold_notice(surface, notice);
        }
        self.clear_discarded_directional_repeat(surface, None);
        let Some(hold) = self.directional_holds.remove(&surface) else { return };
        self.retire_directional_focus_choice(surface, &hold.choice);
        // The normal refresh grace period must not reopen the stale route when the hold expires.
        let announced = (hold.started.elapsed() >= DEADLINE && self.hold_live(&hold, surface))
            .then(|| self.displayed.announcements().latest(&hold.target.session))
            .flatten()
            .filter(|&revision| revision > self.view_floor());
        if let Some(revision) = hold.replied().max(announced) {
            self.raise_directional_floor_at(hold.target, revision, hold.started);
        }
    }

    pub(super) fn end_directional_holds(&mut self) {
        let surfaces: Vec<SurfaceKey> = self.directional_holds.keys().copied().collect();
        for surface in surfaces {
            self.end_directional_hold(surface);
        }
    }

    /// Shows each notice once per hold, so a run of refused keys doesn't repeat it.
    fn directional_hold_notice(&mut self, surface: SurfaceKey, notice: &'static str) {
        let Some(hold) = self.directional_holds.get_mut(&surface) else { return };
        if hold.noticed.contains(&notice) {
            return;
        }
        hold.noticed.push(notice);
        let connection = hold.target.connection;
        self.show_directional_hold_notice(surface, connection, notice);
    }

    fn show_directional_hold_notice(&mut self, surface: SurfaceKey, connection: u64, notice: &'static str) {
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
            && hold.target.same_connection(self)
            && !self.is_switching()
            && !self.has_chosen_host_switch()
    }

    fn hold_outcome(&self, surface: SurfaceKey) -> Outcome {
        let hold = &self.directional_holds[&surface];
        if !self.hold_live(hold, surface) {
            return Outcome::End(KEYS_NOT_SENT);
        }
        let expired = hold.started.elapsed() >= DEADLINE;
        if hold.refused.is_some() {
            // A peer's newer view can supply a route after the deadline, but cannot settle this move.
            let settled = (hold.reply.borrow().is_some() || hold.reply.has_changed().is_err())
                && !matches!(hold.proof(), Proof::Superseded);
            return if settled || expired { Outcome::End(KEYS_NOT_SENT) } else { Outcome::Wait };
        }
        if expired {
            return Outcome::Refuse(KEYS_NOT_SENT);
        }
        let present = !self.pane_is_closed(&hold.target.block) && self.snapshot().block(&hold.target.block).is_some();
        if hold.gone || !present {
            return Outcome::Refuse(KEYS_NOT_SENT);
        }
        match hold.proof() {
            Proof::Wait => Outcome::Wait,
            Proof::Missing | Proof::Superseded => Outcome::Refuse(KEYS_NOT_SENT),
            Proof::Other => Outcome::Refuse(OTHER_PANE),
            Proof::At(_) if self.directional_floor_pending(surface) => Outcome::Wait,
            Proof::At(revision) => match self.hold_route(surface) {
                None => Outcome::Wait,
                Some(route) if route.block == hold.target.block => Outcome::Deliver(revision, route),
                // Never redirect held keys to a pane the user didn't choose.
                Some(_) => Outcome::Refuse(OTHER_PANE),
            },
        }
    }

    pub(super) fn raise_directional_floor(&mut self, reply: FloorReply) {
        self.raise_directional_floor_at(reply.target, reply.revision, reply.started);
    }

    fn raise_directional_floor_at(&mut self, target: SurfaceTarget, revision: u64, started: Instant) {
        let surface = target.surface_key();
        if !target.same_connection(self) || !self.has_surface(surface) {
            return;
        }
        let stale = self.directional_floor_cleared(surface);
        let floor = self.directional_floors.get(&surface);
        if stale || floor.is_none_or(|floor| floor.revision < revision) {
            let read_at = started + RECOVERY_AFTER;
            let floor = DirectionalFloor { target, revision, read_at, read: false, noticed: Vec::new() };
            self.directional_floors.insert(surface, floor);
            let tx = self.msg_tx.clone();
            self.rt.spawn(async move {
                tokio::time::sleep_until(read_at.into()).await;
                let _ = tx.send(Msg::DirectionalHold);
            });
        }
        self.wake_directional_holds();
    }

    // Until a view at the floor is painted, the screen may show a pane Rex no longer focuses.
    fn directional_floor_cleared(&self, surface: SurfaceKey) -> bool {
        let Some(floor) = self.directional_floors.get(&surface) else { return true };
        let painted = self.view_floor() >= floor.revision
            && match surface {
                SurfaceKey::Main => !self.displayed.awaiting_view_paint(),
                SurfaceKey::Presenter(token) => !self.presenter_awaits_focus_paint(token),
            };
        painted || !floor.target.same_connection(self) || !self.has_surface(surface)
    }

    /// Whether fresh input on the surface waits for the view of a revision Rex named.
    pub(super) fn directional_floor_pending(&self, surface: SurfaceKey) -> bool {
        // Ordinary Main sends keys to Rex's own focus, which a stale view can't misdirect.
        let addressed = surface != SurfaceKey::Main || self.main_stage_requires_address();
        addressed && !self.directional_floor_cleared(surface)
    }

    /// Returns whether the floor refused the input, showing each notice once per floor.
    pub(super) fn refuse_below_directional_floor(&mut self, surface: SurfaceKey, notice: &'static str) -> bool {
        if !self.directional_floor_pending(surface) {
            return false;
        }
        let floor = self.directional_floors.get_mut(&surface).unwrap();
        if !floor.noticed.contains(&notice) {
            floor.noticed.push(notice);
            let connection = floor.target.connection;
            self.show_directional_hold_notice(surface, connection, notice);
        }
        true
    }

    /// A composition keeps its target until it commits, which may be after the floor clears.
    pub(super) fn main_composition_target(&mut self, cx: &mut Context<Self>) -> Option<SurfaceTarget> {
        self.settle_directional_hold_now(SurfaceKey::Main, cx);
        if self.refuse_below_directional_floor(SurfaceKey::Main, TEXT_NOT_SENT) {
            return None;
        }
        self.main_surface_target(cx)
    }

    /// A released binding sees only `&Workspace`, so its notice waits for the next message.
    pub(super) fn binding_below_directional_floor(&self, surface: SurfaceKey) -> bool {
        let below = self.directional_floor_pending(surface);
        if below {
            let _ = self.msg_tx.send(Msg::DirectionalFloorNotice(surface));
        }
        below
    }

    fn settle_directional_floors(&mut self) {
        let surfaces: Vec<SurfaceKey> = self.directional_floors.keys().copied().collect();
        for surface in surfaces {
            if self.directional_floor_cleared(surface) {
                self.directional_floors.remove(&surface);
                continue;
            }
            let floor = &self.directional_floors[&surface];
            if !floor.read && Instant::now() >= floor.read_at && self.view_floor() < floor.revision {
                self.recover_directional_view(surface);
            }
        }
    }

    /// Reads the session once. A read only observes, so it never repeats the move or clears the floor.
    fn recover_directional_view(&mut self, surface: SurfaceKey) {
        let ctl = self.installed_control().cloned();
        let (tx, control_id) = (self.msg_tx.clone(), self.incarnation());
        let floor = self.directional_floors.get_mut(&surface).unwrap();
        floor.read = true;
        let (connection, session) = (floor.target.connection, floor.target.session.clone());
        let Some(ctl) = ctl else { return };
        self.rt.spawn(async move {
            let read = ctl.call_on_connection(connection, "session.view", json!({"session_id": session}));
            if let Ok(Ok(view)) = tokio::time::timeout(RECOVERY_AFTER, read).await {
                let _ = tx.send(Msg::View { control_id, connection, session, view });
            }
        });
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

    /// Settles everything but delivery, which needs the surface's pressed keys; returns what is left.
    fn settle_hold_outcome(&mut self, surface: SurfaceKey, cx: &mut Context<Self>) -> Option<Outcome> {
        while self.directional_holds.contains_key(&surface) {
            match self.hold_outcome(surface) {
                Outcome::Refuse(notice) => self.refuse_directional_input(surface, notice, false),
                Outcome::End(notice) => self.discard_directional_hold(surface, notice),
                outcome => return Some(outcome),
            }
            cx.notify();
        }
        None
    }

    /// Settles what can be settled now; returns whether a hold still waits or refuses on the surface.
    pub(super) fn settle_directional_hold(
        &mut self,
        surface: SurfaceKey,
        held: &mut HeldKeys,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.settle_hold_outcome(surface, cx) {
            None => false,
            Some(Outcome::Deliver(confirmed, target)) => {
                let hold = self.directional_holds.remove(&surface).unwrap();
                self.deliver_directional_hold(surface, hold, held, confirmed, target, cx);
                false
            }
            Some(_) => true,
        }
    }

    /// Like `settle_directional_hold`, for callers that don't hold the surface's pressed keys.
    pub(super) fn settle_directional_hold_now(&mut self, surface: SurfaceKey, cx: &mut Context<Self>) -> bool {
        if surface == SurfaceKey::Main && self.surface.key == SurfaceKey::Main {
            let mut held = std::mem::take(&mut self.surface.held_terminal_keys);
            let pending = self.settle_directional_hold(surface, &mut held, cx);
            self.surface.held_terminal_keys.extend(held);
            return pending;
        }
        match self.settle_hold_outcome(surface, cx) {
            None => false,
            Some(Outcome::Deliver(..)) => {
                if let SurfaceKey::Presenter(token) = surface {
                    self.deliver_presenter_hold(token, cx);
                }
                true
            }
            Some(_) => true,
        }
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
                // Only delivery needs the window's pressed keys.
                SurfaceKey::Presenter(token) => {
                    if let Some(Outcome::Deliver(..)) = self.settle_hold_outcome(surface, cx) {
                        self.deliver_presenter_hold(token, cx);
                    }
                }
            }
        }
        self.settle_directional_floors();
    }

    /// Sends the whole queue in one pass, so no hold is ever partly delivered.
    fn deliver_directional_hold(
        &mut self,
        surface: SurfaceKey,
        hold: DirectionalHold,
        held: &mut HeldKeys,
        confirmed: u64,
        target: SurfaceTarget,
        cx: &mut Context<Self>,
    ) {
        let mut moved_away = false;
        for event in &hold.events {
            match event {
                Held::Key { key, physical, typed_at, .. } if hold.moved_away(confirmed, *typed_at) => {
                    if key.action == "press" {
                        self.clear_discarded_directional_repeat(surface, *physical);
                    }
                    moved_away = true;
                }
                Held::Key { key, prefix, physical, terminal_repeat, .. } => {
                    self.send_surface_key(held, Some(target.clone()), key.clone(), prefix, *physical, cx);
                    if *terminal_repeat && let Some(press) = physical.and_then(|physical| held.get_mut(&physical.code))
                    {
                        press.directional_terminal_repeat = true;
                    }
                }
                Held::Release { code, mods } => {
                    if let Some(key) = held.remove(code) {
                        key.release_surface(self, *mods);
                    }
                }
            }
        }
        if moved_away {
            self.show_directional_hold_notice(surface, target.connection, OTHER_PANE);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn age_directional_hold(&mut self, surface: SurfaceKey, by: Duration) {
        if let Some(hold) = self.directional_holds.get_mut(&surface) {
            hold.started -= by;
        }
        if let Some(floor) = self.directional_floors.get_mut(&surface) {
            floor.read_at -= by;
        }
    }

    #[cfg(test)]
    pub(super) fn directional_hold_len(&self, surface: SurfaceKey) -> Option<usize> {
        self.directional_holds.get(&surface).map(|hold| hold.events.len())
    }

    #[cfg(test)]
    pub(super) fn directional_hold_refusing(&self, surface: SurfaceKey) -> bool {
        self.directional_holds.get(&surface).is_some_and(|hold| hold.refused.is_some())
            || self.directional_floor_pending(surface)
    }

    #[cfg(test)]
    pub(super) fn directional_hold_reply(&self, surface: SurfaceKey) -> FocusReply {
        self.directional_holds[&surface].reply.clone()
    }
}
