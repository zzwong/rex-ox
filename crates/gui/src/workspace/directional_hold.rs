//! Keys typed after a directional pane choice wait until Rex confirms that exact pane.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use gpui_kit::{Context, Modifiers};
use rex_core::{input::PhysicalKey, keys::RexKey, session, view::SessionView};
use serde_json::json;
use tokio::sync::watch;

use super::{
    FocusView, Msg, SurfaceKey, Workspace,
    pane_focus::{FocusCompletion, FocusReply},
    presenter_window::surface_target::SurfaceTarget,
    presenters::Presenter,
    terminal_keys::{HeldKey, HeldKeys},
};

pub(super) const HOLD_LIMIT: Duration = Duration::from_secs(3);
/// How long a refusal waits, after the hold's own limit, for one read of a view Rex named but never sent.
const RECOVERY_LIMIT: Duration = Duration::from_secs(3);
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
        size: usize,
    },
    /// A repeat of a press sent before the move, which keeps that press's pane.
    EarlierRepeat {
        code: u32,
        key: RexKey,
        prefix: Vec<String>,
        physical: PhysicalKey,
        origin: SurfaceTarget,
    },
    /// A release of a press sent before the move; the press is in `DirectionalHold::earlier`.
    EarlierRelease {
        code: u32,
        mods: Modifiers,
        size: usize,
        origin: SurfaceTarget,
    },
}

impl Held {
    fn size(&self) -> usize {
        match self {
            Self::Key { key, prefix, .. } | Self::EarlierRepeat { key, prefix, .. } => key_size(key, prefix),
            Self::Release { size, .. } | Self::EarlierRelease { size, .. } => *size,
        }
    }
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
    /// Reads the view Rex named once, since no event brought it.
    Recover,
    End(&'static str),
}

/// A pane and the connection that took input for it, which is one input lane.
type Lane = (u64, String);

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
    /// Panes the window could take input for when the move started.
    known: HashSet<String>,
    /// Known panes that have since left the window or become unavailable, even if they came back.
    lost: HashSet<String>,
    refused: Option<&'static str>,
    noticed: Vec<&'static str>,
    recovery: Option<Arc<AtomicBool>>,
    /// The confirmed revision once delivery has started.
    delivering: Option<u64>,
    /// Where the last delivered event went, so the next one on another lane waits for it.
    lane: Option<Lane>,
    fence: Option<watch::Receiver<bool>>,
    moved_away: bool,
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

    fn recount(&mut self) {
        self.counted = self.events.iter().filter(|held| !matches!(held, Held::EarlierRepeat { .. })).count();
        self.bytes = self.events.iter().map(Held::size).sum();
    }

    fn holds_keys(&self) -> bool {
        self.events.iter().any(|held| matches!(held, Held::Key { .. }))
    }

    fn fence_pending(&self) -> bool {
        self.fence.as_ref().is_some_and(|done| !*done.borrow() && done.has_changed().is_ok())
    }

    fn reaches(&self, origin: &SurfaceTarget) -> bool {
        self.known.contains(&origin.block) && !self.lost.contains(&origin.block)
    }

    fn panes_to_check(&self) -> Vec<String> {
        let mut blocks: Vec<String> = self.known.difference(&self.lost).cloned().collect();
        blocks.push(self.target.block.clone());
        blocks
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
        let known: HashSet<String> = self
            .directional_blocks()
            .into_iter()
            .filter(|(block, shown)| *shown == presenter(key) && self.pane_availability(block).is_none())
            .map(|(block, _)| block.to_owned())
            .collect();
        let (sender, reply) = watch::channel(None);
        let typed = Arc::new(AtomicBool::new(false));
        completed.hold = Some(HoldLink { reply: sender, typed: typed.clone() });
        let started = Instant::now();
        let usable = known.contains(&target.block);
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
            known,
            lost: HashSet::new(),
            refused: None,
            noticed: Vec::new(),
            recovery: None,
            delivering: None,
            lane: None,
            fence: None,
            moved_away: false,
        };
        // The shown view can already be the matching one for a choice Rex has made before.
        if view.supersedes(&hold.target.session, 0) {
            hold.note_view(view, usable);
        }
        self.discard_directional_hold(key, KEYS_NOT_SENT);
        self.directional_holds.insert(key, hold);
        let (tx, mut reply) = (self.msg_tx.clone(), reply);
        self.rt.spawn(async move {
            let _ = tokio::time::timeout(HOLD_LIMIT, reply.changed()).await;
            let _ = tx.send(Msg::DirectionalHold);
            for limit in [HOLD_LIMIT, HOLD_LIMIT + RECOVERY_LIMIT] {
                tokio::time::sleep_until((started + limit).into()).await;
                let _ = tx.send(Msg::DirectionalHold);
            }
        });
    }

    /// Marks panes the window lost, even briefly; a zoom-hidden pane still counts, as in directional choice.
    fn note_lost_panes(&mut self) {
        let shown = self.directional_blocks();
        let lost: Vec<(SurfaceKey, String)> = self
            .directional_holds
            .iter()
            .flat_map(|(&surface, hold)| hold.panes_to_check().into_iter().map(move |block| (surface, block)))
            .filter(|(surface, block)| {
                shown.get(block.as_str()) != Some(&presenter(*surface))
                    || self.pane_availability(block).is_some()
                    || self.pane_is_closed(block)
            })
            .collect();
        for (surface, block) in lost {
            let hold = self.directional_holds.get_mut(&surface).unwrap();
            if block == hold.target.block {
                hold.gone = true;
            } else {
                hold.lost.insert(block);
            }
        }
    }

    pub(super) fn note_directional_hold_view(&mut self) {
        if self.directional_holds.is_empty() {
            return;
        }
        self.note_lost_panes();
        let view = self.displayed.snapshot();
        for hold in self.directional_holds.values_mut() {
            if view.session_id().is_none_or(|id| id == hold.target.session) {
                hold.note_view(view, true);
            }
        }
        let _ = self.msg_tx.send(Msg::DirectionalHold);
    }

    pub(super) fn note_directional_hold_availability(&mut self) {
        self.note_lost_panes();
        self.wake_directional_holds();
    }

    pub(super) fn wake_directional_holds(&self) {
        if !self.directional_holds.is_empty() {
            let _ = self.msg_tx.send(Msg::DirectionalHold);
        }
    }

    /// Whether an earlier move on this surface still holds or refuses input, once whatever can settle has.
    pub(super) fn directional_hold_pending(&mut self, surface: SurfaceKey, cx: &mut Context<Self>) -> bool {
        self.settle_directional_hold_now(surface, cx)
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
            self.directional_hold_notice(surface, notice);
            return true;
        }
        if key.action == "repeat"
            && let Some(physical) = physical
            && !hold.down.contains_key(&physical.code)
        {
            let code = physical.code;
            let Some(prior) = held.get(&code).or_else(|| hold.earlier.get(&code)) else { return false };
            if hold.events.is_empty() {
                if let Some(prior) = held.get(&code) {
                    self.repeat_earlier_key(prior, key, prefix, physical, cx);
                }
                return true;
            }
            let Some(origin) = prior.origin().filter(|origin| hold.reaches(origin)).cloned() else { return true };
            // Earlier repeats count toward the byte limit only.
            if !hold.admit(key_size(key, prefix), false) {
                self.refuse_directional_input(surface, TOO_MANY, true);
                return true;
            }
            hold.events.push_back(Held::EarlierRepeat {
                code,
                key: key.clone(),
                prefix: prefix.to_vec(),
                physical,
                origin,
            });
            return true;
        }
        if key.action == "repeat" && physical.is_none() {
            return false;
        }
        let size = key_size(key, prefix);
        if !hold.admit(size, true) {
            self.refuse_directional_input(surface, TOO_MANY, true);
            return true;
        }
        if key.action == "press"
            && let Some(physical) = physical
        {
            hold.down.insert(physical.code, key.key.len());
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
                hold.events.push_back(Held::Release { code, mods, size });
            }
            return true;
        }
        // An earlier press's release waits behind held keys so Rex sees them in typing order.
        if hold.events.is_empty() || hold.refused.is_some() {
            return false;
        }
        let Some(prior) = held.remove(&code) else { return false };
        let Some(origin) = prior.origin().cloned() else { return true };
        let size = prior.name().len();
        if !hold.admit(size, true) {
            self.refuse_directional_input(surface, TOO_MANY, true);
            if self.directional_holds[&surface].reaches(&origin) {
                prior.release_surface(self, mods);
            }
            return true;
        }
        hold.earlier.insert(code, prior);
        hold.events.push_back(Held::EarlierRelease { code, mods, size, origin });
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
            return false;
        }
        // Keys Rex confirmed go first; this input can't pass them, so only it is refused.
        if matches!(self.hold_outcome(surface), Outcome::Deliver(..)) {
            self.directional_hold_notice(surface, notice);
            return true;
        }
        self.refuse_directional_input(surface, notice, true);
        true
    }

    fn refuse_directional_input(&mut self, surface: SurfaceKey, notice: &'static str, always: bool) {
        let Some(mut hold) = self.directional_holds.remove(&surface) else { return };
        let shown = always || hold.holds_keys();
        self.release_earlier(&mut hold);
        hold.refused.get_or_insert(notice);
        hold.delivering = None;
        if shown {
            hold.typed.store(true, Ordering::Relaxed);
        }
        self.directional_holds.insert(surface, hold);
        if shown {
            self.directional_hold_notice(surface, notice);
        }
    }

    /// Discards the hold outright, for a surface or attachment that has gone.
    pub(super) fn discard_directional_hold(&mut self, surface: SurfaceKey, notice: &'static str) {
        if self.directional_holds.get(&surface).is_some_and(DirectionalHold::holds_keys) {
            self.directional_hold_notice(surface, notice);
        }
        let Some(mut hold) = self.directional_holds.remove(&surface) else { return };
        self.release_earlier(&mut hold);
    }

    pub(super) fn end_directional_holds(&mut self) {
        let surfaces: Vec<SurfaceKey> = self.directional_holds.keys().copied().collect();
        for surface in surfaces {
            self.end_directional_hold(surface);
        }
    }

    // Earlier presses already reached their pane, so their releases go even when held keys don't.
    fn release_earlier(&mut self, hold: &mut DirectionalHold) {
        let fence = hold.fence.take().filter(|_| hold.fence_pending());
        for held in std::mem::take(&mut hold.events) {
            if let Held::EarlierRelease { code, mods, origin, .. } = held
                && let Some(prior) = hold.earlier.remove(&code)
                && hold.reaches(&origin)
            {
                match &fence {
                    None => prior.release_surface(self, mods),
                    Some(done) => self.release_after_fence(done.clone(), prior, mods),
                }
            }
        }
        hold.earlier.clear();
        hold.down.clear();
        hold.lane = None;
        hold.counted = 0;
        hold.bytes = 0;
    }

    // Keys already sent to the chosen pane are still ahead of this release on another lane.
    fn release_after_fence(&self, mut done: watch::Receiver<bool>, prior: HeldKey, mods: Modifiers) {
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            let _ = done.wait_for(|done| *done).await;
            let _ = tx.send(Msg::SubmitSurface(Box::new(move |ws| prior.release_surface(ws, mods))));
        });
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
        if hold.refused.is_some() {
            return if self.refusal_over(hold, surface) {
                Outcome::End(KEYS_NOT_SENT)
            } else if self.view_missing(hold) {
                Outcome::Recover
            } else {
                Outcome::Wait
            };
        }
        // A pane that left keeps the reply's revision fence: its keys go, but fresh input still waits.
        let present = !self.pane_is_closed(&hold.target.block) && self.snapshot().block(&hold.target.block).is_some();
        if hold.gone || !present {
            return Outcome::Refuse(KEYS_NOT_SENT);
        }
        if let Some(confirmed) = hold.delivering {
            if hold.fence_pending() {
                return Outcome::Wait;
            }
            return self.hold_route_outcome(hold, surface, confirmed);
        }
        if hold.started.elapsed() >= HOLD_LIMIT {
            return Outcome::Refuse(KEYS_NOT_SENT);
        }
        match hold.proof() {
            Proof::Wait => Outcome::Wait,
            Proof::Missing => Outcome::Refuse(KEYS_NOT_SENT),
            Proof::Other => Outcome::Refuse(OTHER_PANE),
            Proof::At(revision) => self.hold_route_outcome(hold, surface, revision),
        }
    }

    fn hold_route_outcome(&self, hold: &DirectionalHold, surface: SurfaceKey, confirmed: u64) -> Outcome {
        match self.hold_route(surface) {
            None => Outcome::Wait,
            Some(route) if route.block == hold.target.block => Outcome::Deliver(confirmed, route),
            // Never redirect held keys to a pane the user didn't choose.
            Some(_) => Outcome::Refuse(OTHER_PANE),
        }
    }

    // Until the reply's view is painted, the screen may show a pane Rex no longer focuses.
    fn refusal_over(&self, hold: &DirectionalHold, surface: SurfaceKey) -> bool {
        // Nothing can keep a refusal past this, however later choices try to renew it.
        if hold.started.elapsed() >= HOLD_LIMIT + RECOVERY_LIMIT {
            return true;
        }
        match *hold.reply.borrow() {
            Some(FocusView::Confirmed(revision)) => {
                let seen = self.view_floor() >= revision;
                let read = hold.recovery.as_ref().is_some_and(|done| done.load(Ordering::Acquire));
                if seen {
                    match surface {
                        SurfaceKey::Main => !self.displayed.awaiting_view_paint(),
                        SurfaceKey::Presenter(token) => !self.presenter_awaits_focus_paint(token),
                    }
                } else {
                    read
                }
            }
            Some(FocusView::Unanswered(_)) => true,
            None => hold.reply.has_changed().is_err() || hold.started.elapsed() >= HOLD_LIMIT,
        }
    }

    // Rex named a revision whose view no event has brought by the hold's limit.
    fn view_missing(&self, hold: &DirectionalHold) -> bool {
        hold.recovery.is_none()
            && hold.started.elapsed() >= HOLD_LIMIT
            && matches!(*hold.reply.borrow(), Some(FocusView::Confirmed(revision)) if self.view_floor() < revision)
    }

    /// Reads the session once. A read only observes, so it never repeats the move.
    fn recover_directional_view(&mut self, surface: SurfaceKey) {
        let done = Arc::new(AtomicBool::new(false));
        let ctl = self.installed_control().cloned();
        let (tx, control_id) = (self.msg_tx.clone(), self.incarnation());
        let hold = self.directional_holds.get_mut(&surface).unwrap();
        hold.recovery = Some(done.clone());
        let (connection, session) = (hold.target.connection, hold.target.session.clone());
        let Some(ctl) = ctl else {
            done.store(true, Ordering::Release);
            return;
        };
        self.rt.spawn(async move {
            let read = ctl.call_on_connection(connection, "session.view", json!({"session_id": session}));
            if let Ok(Ok(view)) = tokio::time::timeout(RECOVERY_LIMIT, read).await {
                let _ = tx.send(Msg::View { control_id, connection, session, view });
            }
            done.store(true, Ordering::Release);
            let _ = tx.send(Msg::DirectionalHold);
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
                Outcome::Recover => self.recover_directional_view(surface),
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
        loop {
            match self.settle_hold_outcome(surface, cx) {
                None => return false,
                Some(Outcome::Deliver(confirmed, target)) => {
                    let hold = self.directional_holds.remove(&surface).unwrap();
                    self.deliver_directional_hold(surface, hold, held, confirmed, target, cx);
                    cx.notify();
                }
                Some(_) => return true,
            }
        }
    }

    /// Like `settle_directional_hold`, for callers that don't hold the surface's pressed keys.
    fn settle_directional_hold_now(&mut self, surface: SurfaceKey, cx: &mut Context<Self>) -> bool {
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
    }

    // The input lane an event goes to, or None if it will be dropped.
    fn held_lane(&self, hold: &DirectionalHold, event: &Held, held: &HeldKeys, target: &SurfaceTarget) -> Option<Lane> {
        let origin = match event {
            Held::Key { typed_at, .. } => {
                let confirmed = hold.delivering?;
                return (!hold.moved_away(confirmed, *typed_at)).then(|| (target.connection, target.block.clone()));
            }
            Held::Release { code, .. } => held.get(code)?.origin()?,
            Held::EarlierRepeat { origin, .. } | Held::EarlierRelease { origin, .. } => {
                if !hold.reaches(origin) {
                    return None;
                }
                origin
            }
        };
        Some((origin.connection, origin.block.clone()))
    }

    // Lanes send independently, so input for another pane waits until this one has drained.
    fn fence_lane(&self, hold: &mut DirectionalHold, (connection, block): Lane) {
        let (done, wait) = watch::channel(false);
        hold.fence = Some(wait);
        hold.lane = None;
        let receipt = self.input.as_ref().map(|input| input.block_fence(connection, &hold.target.session, &block));
        let tx = self.msg_tx.clone();
        self.rt.spawn(async move {
            if let Some(receipt) = receipt {
                let _ = receipt.await;
            }
            let _ = done.send(true);
            let _ = tx.send(Msg::DirectionalHold);
        });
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
        hold.delivering = Some(confirmed);
        hold.fence = None;
        while let Some(event) = hold.events.front() {
            let lane = self.held_lane(&hold, event, held, &target);
            if let (Some(next), Some(last)) = (&lane, &hold.lane)
                && next != last
            {
                let last = last.clone();
                self.fence_lane(&mut hold, last);
                hold.recount();
                self.directional_holds.insert(surface, hold);
                return;
            }
            match hold.events.pop_front().unwrap() {
                Held::Key { key, prefix, physical, .. } => {
                    if lane.is_none() {
                        hold.moved_away = true;
                        continue;
                    }
                    self.send_surface_key(held, Some(target.clone()), key, &prefix, physical, cx);
                }
                Held::Release { code, mods, .. } => {
                    if let Some(key) = held.remove(&code) {
                        key.release_surface(self, mods);
                    }
                }
                Held::EarlierRepeat { code, key, prefix, physical, .. } => {
                    if lane.is_some()
                        && let Some(prior) = hold.earlier.get(&code).or_else(|| held.get(&code))
                    {
                        self.repeat_earlier_key(prior, &key, &prefix, physical, cx);
                    }
                }
                Held::EarlierRelease { code, mods, .. } => {
                    if let Some(prior) = hold.earlier.remove(&code)
                        && lane.is_some()
                    {
                        prior.release_surface(self, mods);
                    }
                }
            }
            if lane.is_some() {
                hold.lane = lane;
            }
        }
        if hold.moved_away {
            self.show_directional_hold_notice(surface, target.connection, OTHER_PANE);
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
