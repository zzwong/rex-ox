//! Decides whether session and host switch replies can land and what reconnect may restore.
//! Workspace supplies the current control, navigation and view evidence, then carries out
//! the decision. Displayed evidence and attachment leases have separate owners.

use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::{Context, Modifiers, Task, Window};
use rex_core::{
    control,
    input::{InputFailure, PhysicalKey},
    keys::RexKey,
    session,
    view::SessionView,
};
use serde_json::Value;

use super::connection_receipt::AttemptKind;
use super::displayed::{Displayed, REFRESH_NOTICE_DELAY};
use super::{Command, ExactOpening, ExactSwitch, RestoreFallback, SurfaceKey, Workspace};

pub(super) const REFRESHING_INPUT: &str = "Input wasn’t sent while refreshing the session.";

pub(super) struct SwitchReply<'a> {
    pub(super) seq: u64,
    pub(super) connection: u64,
    pub(super) live: bool,
    pub(super) navigation: u64,
    pub(super) session: &'a str,
    pub(super) view: &'a Value,
    pub(super) exact: Option<&'a ExactSwitch>,
}

pub(super) enum SessionCompletion {
    Stale,
    Superseded,
    Refused(Option<&'static str>),
    ReadAgain,
    Install,
}

#[derive(Debug, PartialEq)]
pub(super) enum SessionTarget {
    Show(Option<crate::anything::Aim>),
    ExactPane(String),
    ExactTab(String),
    /// Even the shown session may have been destroyed and lost its attachment.
    Restored,
}

#[derive(Debug, PartialEq)]
pub(super) enum TabTarget {
    Id(String),
    Number(usize),
    Last,
}

impl TabTarget {
    pub(super) fn in_shown_order<'a>(&self, ids: &[&'a str]) -> Option<&'a str> {
        match self {
            Self::Number(n) => super::session_switch::tab_number(ids, *n),
            Self::Last => ids.last().copied(),
            Self::Id(_) => None,
        }
    }

    fn resolve<'a>(&self, view: &'a Value) -> Option<&'a str> {
        let window = match self {
            Self::Id(id) => session::windows(view).find(|w| w["window_id"].as_str() == Some(id.as_str()))?,
            Self::Number(n) => session::windows(view).nth(n.checked_sub(1)?)?,
            Self::Last => session::windows(view).last()?,
        };
        window["window_id"].as_str()
    }
}

/// A queued selection can change without starting another attachment.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SessionChoice {
    attempt: Option<u64>,
    navigation: u64,
}

struct SwitchProgress {
    choice: SessionChoice,
    visible: bool,
    announced: bool,
    _delay: Task<()>,
}

// Orca can discard a result immediately following progress or another result.
const SWITCH_SPEECH_GAP: Duration = Duration::from_millis(150);

#[derive(Default)]
struct SwitchNotices {
    pending: VecDeque<(u64, &'static str)>,
    shown: Option<(u64, &'static str)>,
    after: Option<Instant>,
    timer: Option<Task<()>>,
}

impl SwitchNotices {
    fn advance(&mut self, now: Instant) -> Duration {
        if let Some(after) = self.after
            && now < after
        {
            return after - now;
        }
        self.shown = self.pending.pop_front();
        self.after = Some(now + SWITCH_SPEECH_GAP);
        if self.pending.is_empty() { Duration::from_secs(3) } else { SWITCH_SPEECH_GAP }
    }
}

/// In-flight session and host switches and the work held for them.
#[derive(Default)]
pub(super) struct SwitchState {
    // A sequence also fences creations that switch to the new session.
    session_seq: u64,
    notices: SwitchNotices,
    pub(super) attempt: Option<u64>,
    // A creation has no destination to fence input on the shown session.
    pub(super) destination: Option<String>,
    retired_attaches: Vec<RetiredAttach>,
    // A late attachment may still need release. It must not start a new
    // focus request once the user has abandoned the selection.
    focus_intent: Option<Arc<()>>,
    progress: Option<SwitchProgress>,
    refreshing: Option<(bool, Task<()>)>,
    pub(super) navigation: u64,
    /// The next target while a switch is in flight. Background requests fill
    /// an empty slot; an explicit selection clears it first.
    pub(super) next: Option<(String, SessionTarget)>,
    /// A tab to show by position once the destination lands.
    pub(super) tab: Option<TabTarget>,
    pub(super) reconnect_input: Option<Vec<ReconnectInput>>,
    handover: Option<Handover>,
    // A keyboard cycle pauses input only for its own pre-flight, never a replacement.
    pub(super) cycle_host: Option<u64>,
    host_seq: u64,
    pub(super) host: Option<PendingHostSwitch>,
    pub(super) pause_fallback: Option<u64>,
    pub(super) restore_fallback: Option<RestoreFallback>,
    pub(super) deferred_reopen: Option<u64>,
    // A choice made before the replacement root exists has no attach ID yet.
    startup_exact: Option<(Option<u64>, ExactOpening)>,
}

struct RetiredAttach {
    id: String,
    // Without a worker to settle it, the result is still unknown until the attachment changes.
    waiting: Option<u64>,
}

pub(super) enum ReconnectInput {
    Key(RexKey, Vec<String>, Option<PhysicalKey>),
    Release(u32, Modifiers),
    Paste(super::image_paste::PasteContent),
}

impl Workspace {
    fn pending_session_destination(&self) -> Option<&str> {
        if !self.is_switching() || self.switch_input_waiting() {
            return None;
        }
        self.selected_session_destination()
    }

    pub(super) fn selected_session_destination(&self) -> Option<&str> {
        let destination = match &self.switches.next {
            Some((id, _)) => id.as_str(),
            None if self.switches.navigation == self.navigation => self.switches.destination.as_deref()?,
            None => return None,
        };
        (destination != self.shown_id()).then_some(destination)
    }

    pub(super) fn session_input_paused(&self) -> bool {
        self.session_input_paused_on(self.surface.key)
    }

    pub(super) fn session_input_paused_on(&self, surface: SurfaceKey) -> bool {
        self.switches.cycling_host()
            || self.pending_session_destination().is_some()
            || self.pending_tab_choice().is_some()
            // A tab or pane window names its pane, so moving Rex's focus can't misdirect its input.
            || (surface == SurfaceKey::Main && self.pane_drop_pauses_input())
    }

    fn pending_tab_choice(&self) -> Option<(SessionChoice, &str)> {
        let focus = self.local_pane_focus.as_ref()?;
        let (navigation, _, tab) = focus.tab_choice.as_ref()?;
        (*navigation == self.navigation
            && !self.was_destroyed()
            && !self.is_switching()
            && self.current_control(self.accepted_epoch())
            && focus.unseen_at(self.view_floor()))
        .then_some((SessionChoice { attempt: None, navigation: *navigation }, tab))
    }

    pub(crate) fn can_cancel_choice(&self, choice: SessionChoice) -> bool {
        if choice.attempt.is_some() {
            return self.cancellable_session().is_some_and(|(current, _)| current == choice);
        }
        self.queued_tab_choice(choice, false)
    }

    fn queued_tab_choice(&self, choice: SessionChoice, cancel: bool) -> bool {
        let Some(focus) = &self.local_pane_focus else { return false };
        let Some((_, source, _)) = &focus.tab_choice else { return false };
        self.pending_tab_choice().is_some_and(|(current, _)| current == choice)
            && self.main_tab_id() == Some(source)
            && self.ordered_tx.as_ref().is_some_and(|tx| tx.queued_tab(&focus.revision, cancel))
    }

    fn cancellable_session(&self) -> Option<(SessionChoice, &str)> {
        // Creation, recovery and replacement of a closed session have no
        // live source the user can choose to keep here.
        if self.switches.destination.is_none()
            || self.was_destroyed()
            || self.shown_id().is_empty()
            || self.last_direct_epoch() != self.accepted_epoch()
            || self.switches.host.is_some()
        {
            return None;
        }
        let id = self.pending_session_destination()?;
        Some((SessionChoice { attempt: Some(self.switches.attempt?), navigation: self.navigation }, id))
    }

    pub(crate) fn session_switch_progress(&mut self, cx: &mut Context<Self>) -> Option<(SessionChoice, String)> {
        // A confirmed tab change can still be waiting for its view. Leave
        // room for Retry once the read budget is exhausted.
        let Some((choice, id)) = self.cancellable_session().or_else(|| {
            self.pending_tab_choice().filter(|(choice, _)| !self.refresh_stalled() || self.can_cancel_choice(*choice))
        }) else {
            self.switches.progress = None;
            return None;
        };
        if let Some(progress) = &self.switches.progress
            && progress.choice == choice
        {
            let notice = progress.visible.then(|| {
                let label = if choice.attempt.is_some() {
                    self.session_name(id)
                } else if matches!(id, "next tab" | "previous tab") {
                    id.to_owned()
                } else {
                    // Never announce a terminal-derived title.
                    self.snapshot()
                        .windows()
                        .enumerate()
                        .find(|(_, tab)| tab.id() == Some(id))
                        .map(|(i, tab)| {
                            let raw = tab.raw();
                            if !session::has_default_label(raw)
                                && let Some(label) = raw["label"].as_str().and_then(crate::activity::clean_title_text)
                            {
                                return label;
                            }
                            format!("Tab {}", i + 1)
                        })
                        .unwrap_or_else(|| "tab".into())
                };
                (choice, label)
            });
            if notice.is_some() && choice.attempt.is_some() && !progress.announced {
                self.switches.progress.as_mut().unwrap().announced = true;
                self.switches.notices.after = Some(cx.background_executor().now() + SWITCH_SPEECH_GAP);
            }
            return notice;
        }
        // The worker can take a queued tab or finish after the view arrives without another paint.
        let delay = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            loop {
                let more = this.update(cx, |ws, cx| {
                    if let Some(progress) = &mut ws.switches.progress
                        && progress.choice == choice
                    {
                        progress.visible = true;
                        cx.notify();
                        return choice.attempt.is_none()
                            && ws.pending_tab_choice().is_some_and(|(current, _)| current == choice);
                    }
                    false
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(100)).await;
            }
        });
        self.switches.progress = Some(SwitchProgress { choice, visible: false, announced: false, _delay: delay });
        None
    }

    pub(crate) fn cancel_session_choice(&mut self, choice: SessionChoice, cx: &mut Context<Self>) -> bool {
        if choice.attempt.is_none() {
            if !self.queued_tab_choice(choice, true) {
                return false;
            }
            self.retire_session_composition();
            self.local_pane_focus = None;
            self.reset_navigation();
            cx.notify();
            return true;
        }
        if self.cancellable_session().map(|(current, _)| current) != Some(choice) {
            return false;
        }
        // Retire the local handoff only. The worker still owns the request
        // and releases an unused attachment when its reply arrives.
        self.choose_switch_target();
        self.switches.cancel_session();
        self.settle_held_move(false);
        self.report_switch("Session switch cancelled");
        self.check_shown();
        cx.notify();
        true
    }

    // A question can hide and reveal the same error toast. Keep the live
    // status independent so restoring a toast never repeats its announcement.
    pub(super) fn report_switch(&mut self, message: &'static str) {
        let notices = &mut self.switches.notices;
        notices.pending.push_back((self.switches.session_seq, message));
        notices.timer = None;
    }

    pub(crate) fn switch_result_notice(&mut self, active: bool, cx: &mut Context<Self>) -> Option<(u64, &'static str)> {
        let notices = &mut self.switches.notices;
        if notices.pending.is_empty() && notices.shown.is_none() {
            return None;
        }
        if !active {
            *notices = SwitchNotices::default();
            return None;
        }
        if notices.timer.is_some() {
            return notices.shown;
        }

        let wait = notices.advance(cx.background_executor().now());
        notices.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |ws, cx| {
                let notices = &mut ws.switches.notices;
                notices.timer = None;
                if notices.pending.is_empty() {
                    notices.shown = None;
                }
                cx.notify();
            });
        }));
        notices.shown
    }

    pub(super) fn escape_session_switch(&mut self, cx: &mut Context<Self>) -> bool {
        if self.switches.cycling_host() {
            self.choose_switch_target();
            self.toast("Session switch cancelled", false);
            cx.notify();
            return true;
        }
        let Some((choice, _)) = self.cancellable_session().or_else(|| self.pending_tab_choice()) else { return false };
        self.cancel_session_choice(choice, cx)
    }

    pub(crate) fn refresh_stalled(&self) -> bool {
        self.displayed.refresh_stalled()
    }

    pub(crate) fn retry_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.overlay_has_keys(window, cx) && !self.question_modal(window) {
            self.surface.focus.focus(window, cx);
        }
        if self.current_control(self.accepted_epoch())
            && self.announced_after(self.shown_id(), self.view_floor())
            && self.displayed.retry_stalled_refresh()
        {
            self.refresh_announced_view();
            cx.notify();
        }
    }

    pub(crate) fn refresh_notice(&mut self, cx: &mut Context<Self>) -> Option<&'static str> {
        if !self.current_control(self.accepted_epoch()) || !self.announced_after(self.shown_id(), self.view_floor()) {
            self.switches.refreshing = None;
            return None;
        }
        if self.displayed.refresh_stalled() {
            return Some("Couldn’t refresh the session.");
        }
        if let Some((visible, _)) = self.switches.refreshing {
            return visible.then_some("Refreshing the session…");
        }
        // A routine update should finish before the notice appears.
        let delay = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH_NOTICE_DELAY).await;
            let _ = this.update(cx, |ws, cx| {
                if let Some((visible, _)) = &mut ws.switches.refreshing {
                    *visible = true;
                    cx.notify();
                }
            });
        });
        self.switches.refreshing = Some((false, delay));
        None
    }

    pub(super) fn reject_pending_tab_move_input(&mut self, cx: &mut Context<Self>) -> bool {
        self.tab_transfers.input.waiting() && self.reject_pending_session_input(cx)
    }

    /// While a live session choice is pending, the old pane is still on
    /// screen. Sending there or buffering for the new session would guess
    /// where the user meant to type. Reconnect has its own input lifetime.
    pub(super) fn reject_pending_session_input(&mut self, cx: &mut Context<Self>) -> bool {
        let moving = self.tab_transfers.input.waiting();
        if !moving && self.displayed.awaiting_view_paint() {
            self.reject_refreshing_input(cx);
            return true;
        }
        if !moving && !self.session_input_paused() {
            return false;
        }
        self.clear_key_repeat();
        let message = if self.pending_tab_choice().is_some() || self.pane_drop_pauses_input() {
            "Input wasn’t sent while switching tabs."
        } else {
            "Input wasn’t sent while switching sessions."
        };
        self.toast_wrapped(message, true);
        cx.notify();
        true
    }

    pub(super) fn reject_refreshing_input(&mut self, cx: &mut Context<Self>) {
        self.clear_key_repeat();
        self.toast_wrapped(REFRESHING_INPUT, true);
        cx.notify();
    }

    pub(super) fn switch_input_waiting(&self) -> bool {
        self.switches.reconnect_input.is_some() || (self.is_switching() && !self.current_control(self.accepted_epoch()))
    }

    pub(super) fn hold_switch_input(&mut self, input: ReconnectInput) {
        #[cfg(feature = "terminal-bench")]
        match &input {
            ReconnectInput::Key(..) => crate::terminal_bench::handoff_input("reconnect", "key"),
            ReconnectInput::Paste(_) => crate::terminal_bench::handoff_input("reconnect", "paste"),
            ReconnectInput::Release(..) => {}
        }
        self.switches.reconnect_input.get_or_insert_with(Vec::new).push(input);
    }

    pub(super) fn recover_switch_input(&mut self, ready: bool, cx: &mut Context<Self>) {
        let Some(input) = self.switches.reconnect_input.take() else { return };
        let Some(target) = ready.then(|| self.pane_paste_target(None)).flatten() else {
            if input.iter().any(|event| !matches!(event, ReconnectInput::Release(..))) {
                self.connection_receipt.input.note_failure(self.accepted_epoch(), InputFailure::WaitingDiscarded);
            }
            self.toast("Couldn't send the input you entered while reconnecting. Check the pane and try again.", true);
            return;
        };
        // Input still here has never entered TerminalInput, so no reply can be outstanding for it.
        for event in input {
            match event {
                ReconnectInput::Key(key, prefix, physical) => self.send_key_with_prefix(key, &prefix, physical, cx),
                ReconnectInput::Release(code, mods) => self.release_terminal_key_code(code, mods),
                ReconnectInput::Paste(paste) => self.queue_pane_paste(Some(target.block.clone()), paste, cx),
            }
        }
    }
}

impl SwitchState {
    pub(super) fn hold_startup_exact(&mut self, attempt: Option<u64>, target: ExactOpening) {
        self.startup_exact = Some((attempt, target));
    }

    pub(super) fn take_startup_exact(&mut self, attempt: Option<u64>) -> Option<ExactOpening> {
        self.startup_exact.take_if(|(owner, _)| *owner == attempt).map(|(_, target)| target)
    }

    pub(super) fn clear_startup_exact(&mut self) {
        self.startup_exact = None;
    }

    pub(super) fn focus_intent(&mut self) -> impl Fn() -> bool + use<> {
        let intent = Arc::downgrade(self.focus_intent.insert(Arc::new(())));
        move || intent.upgrade().is_some()
    }

    pub(super) fn begin_session(&mut self, navigation: u64) -> Option<u64> {
        if self.session_pending() {
            return None;
        }
        self.destination = None;
        self.session_seq += 1;
        self.navigation = navigation;
        self.attempt = Some(self.session_seq);
        self.attempt
    }

    pub(super) fn complete_session(
        &mut self,
        reply: SwitchReply<'_>,
        sessions: &session::SessionList,
        sidebar: &crate::sidebar::SidebarState,
        displayed: &Displayed,
    ) -> SessionCompletion {
        use SessionCompletion::*;
        if self.attempt != Some(reply.seq) || !reply.live {
            return Stale;
        }
        // A superseded attach must not ask the worker to read the destination again.
        let result = if self.navigation != reply.navigation || !displayed.allows_switch(reply.session, reply.connection)
        {
            Superseded
        } else {
            let lost = sessions.lost(reply.session, false);
            let view = SessionView::of(reply.view);
            if matches!(reply.exact, Some(ExactSwitch::Pane)) && lost {
                Refused(None)
            } else if sidebar.older_than_tab_transfer(reply.session, view.revision())
                || displayed.announcements().newer_than(reply.session, view.revision())
                || (reply.exact.is_some() && lost)
            {
                return ReadAgain;
            } else if let Some(ExactSwitch::Tab { id, focused }) = reply.exact
                && (!focused || view.active_window().and_then(|w| w.id()) != Some(id.as_str()))
            {
                Refused(Some(tab_pick_error(reply.view, id)))
            } else {
                Install
            }
        };
        self.attempt = None;
        result
    }

    pub(super) fn fail_session(
        &mut self,
        seq: u64,
        live: bool,
        navigation: u64,
        target: Option<String>,
        error: Option<String>,
    ) -> Option<Option<String>> {
        if self.attempt != Some(seq) || !live {
            return None;
        }
        if let Some(target) = target
            && let Some(handover) = &mut self.handover
            && handover.switch == Some(seq)
        {
            handover.attempted.insert(target);
        }
        self.attempt = None;
        Some(error.filter(|_| self.navigation == navigation))
    }

    fn session_pending(&self) -> bool {
        self.attempt.is_some()
    }

    pub(super) fn cancel_session(&mut self) {
        if let (Some(seq), Some(id)) = (self.attempt.take(), self.destination.take()) {
            self.retired_attaches.push(RetiredAttach { id, waiting: Some(seq) });
        }
        self.choose();
    }

    pub(super) fn settle_retired_attach(&mut self, seq: u64, target: Option<&str>, deadline: bool) -> bool {
        if let Some(index) = self.retired_attaches.iter().position(|attach| attach.waiting == Some(seq)) {
            if deadline {
                self.retired_attaches[index].waiting = None;
            } else {
                self.retired_attaches.swap_remove(index);
            }
            return true;
        }
        if deadline
            && self.attempt == Some(seq)
            && let Some(id) = target
        {
            self.retired_attaches.push(RetiredAttach { id: id.to_owned(), waiting: None });
        }
        false
    }

    pub(super) fn reconnect(&mut self) {
        // A switch from the lost socket can no longer change the UI.
        self.cancel_session();
        self.retired_attaches.clear();
        // The refreshed list can supply a successor, but not a second replacement.
        if let Some(handover) = &mut self.handover {
            handover.reset_after_reconnect();
        }
    }

    pub(super) fn finish_attachment(&mut self) {
        self.handover = None;
        self.retired_attaches.retain(|attach| attach.waiting.is_some());
    }

    pub(super) fn is_handover_from(&self, shown: &str) -> bool {
        self.handover.as_ref().is_some_and(|h| h.from == shown)
    }

    /// A restored inventory row can interrupt our own successor, never an explicit switch.
    /// Supersede its receipt before retiring the attempt that owns it.
    pub(super) fn inventory_restore(
        &mut self,
        displayed: &Displayed,
        connection: u64,
        supersede_handover: impl FnOnce(),
    ) -> Option<(String, SessionTarget)> {
        if displayed.blocks_inventory_restore(connection) {
            return None;
        }
        let shown = displayed.shown_id();
        if self.handover.as_ref().is_some_and(|h| h.from == shown && h.switch == self.attempt) {
            supersede_handover();
            self.attempt = None;
        }
        (!self.session_pending())
            .then(|| self.next.take().unwrap_or_else(|| (shown.to_owned(), SessionTarget::Restored)))
    }

    pub(super) fn next_after_destroy(&mut self, shown: &str, successor: Option<&str>) -> Option<DestroyedSuccessor> {
        if successor.is_some_and(|id| {
            (self.session_pending() && self.destination.as_deref() == Some(id))
                || self.retired_attaches.iter().any(|attach| attach.id == id)
        }) {
            return None;
        }
        if !self.is_handover_from(shown) {
            self.handover = Some(Handover::new(shown));
        }
        self.handover.as_mut().and_then(|h| h.next(successor))
    }

    pub(super) fn record_handover_attempt(&mut self) {
        if let Some(h) = &mut self.handover {
            h.switch = self.attempt;
        }
    }

    pub(super) fn cycling_host(&self) -> bool {
        self.host.as_ref().is_some_and(|pending| Some(pending.seq) == self.cycle_host)
    }

    pub(super) fn next_host_seq(&mut self) -> u64 {
        self.host_seq += 1;
        self.host_seq
    }

    pub(super) fn cancel_host(&mut self) {
        self.host = None;
        self.pause_fallback = None;
    }

    pub(super) fn cancel_host_with_restore_fallback(&mut self) {
        self.host = None;
        self.restore_fallback = None;
    }

    pub(super) fn take_host(&mut self, seq: u64) -> Option<PendingHostSwitch> {
        self.host.take_if(|p| p.seq == seq)
    }

    pub(super) fn exact_host_disconnected(&self, seq: u64, live: impl FnOnce() -> bool) -> bool {
        self.host.as_ref().is_some_and(|p| {
            p.seq == seq
                && matches!(p.target, session::HostTarget::ExactSession { .. } | session::HostTarget::ExactTab { .. })
        }) && !live()
    }

    pub(super) fn finish_host_fallback(
        &mut self,
        matches: impl FnOnce(&mut RestoreFallback) -> bool,
    ) -> Option<RestoreFallback> {
        self.pause_fallback = None;
        self.restore_fallback.take_if(matches)
    }

    /// An explicit choice replaces whatever was queued, including a tab held
    /// for a destination the user has moved past.
    pub(super) fn choose(&mut self) {
        self.next = None;
        self.tab = None;
        self.focus_intent = None;
        self.progress = None;
    }

    /// Queues a destination behind the switch in flight, unless one waits.
    pub(super) fn queue(&mut self, id: String, target: SessionTarget) {
        if self.next.is_none() {
            self.next = Some((id, target));
        }
    }

    /// A tab's position resolves only after the destination view is installed.
    pub(super) fn defer_tab(&mut self, tab: TabTarget) {
        self.tab = Some(tab);
    }

    /// Settles after a switch lands or fails: takes the next destination and
    /// decides where the held tab goes.
    pub(super) fn settle(&mut self, succeeded: bool, current: &str, shown_destroyed: bool) -> SwitchStep {
        let next = self.next.take();
        let tab = self.tab.take();
        let (destination_shown, switching) = match &next {
            Some((id, target)) => {
                // A failed switch can leave us in the queued destination already.
                let shown = !matches!(target, SessionTarget::Restored) && id == current && !shown_destroyed;
                (shown, !shown)
            }
            None => (succeeded, false),
        };
        let tab = match tab {
            Some(tab) if switching => TabAfterSwitch::Hold(tab),
            Some(tab) if destination_shown => TabAfterSwitch::Focus(tab),
            _ => TabAfterSwitch::Drop,
        };
        SwitchStep { next, destination_shown, tab }
    }
}

/// What a settled switch leaves to do.
#[derive(Debug, PartialEq)]
pub(super) struct SwitchStep {
    /// The queued destination to start now, if any.
    pub(super) next: Option<(String, SessionTarget)>,
    /// Whether the destination is on screen after this step.
    pub(super) destination_shown: bool,
    pub(super) tab: TabAfterSwitch,
}

/// Where the tab held for a switch goes once it settles.
#[derive(Debug, PartialEq)]
pub(super) enum TabAfterSwitch {
    /// Hold it for the switch that is starting.
    Hold(TabTarget),
    /// Focus it in the view now on screen.
    Focus(TabTarget),
    /// The destination didn't arrive.
    Drop,
}

/// How a tab choice is handled now that a switch may be in flight.
#[derive(Debug, PartialEq)]
pub(super) enum TabChoice {
    /// Focus this tab in the view on screen; a picked tab is an explicit choice.
    Focus(String),
    /// Resolve by position after the destination lands.
    Defer,
    /// The tab isn't in this view.
    Ignore,
}

pub(super) fn tab_choice(tab: &TabTarget, switching: bool, view: &Value) -> TabChoice {
    if switching && matches!(tab, TabTarget::Number(_) | TabTarget::Last) {
        return TabChoice::Defer;
    }
    match tab.resolve(view) {
        Some(window) => TabChoice::Focus(window.to_owned()),
        None => TabChoice::Ignore,
    }
}

/// Moving off a shown session that's gone, which gives up rather than
/// loop when the server keeps refusing.
struct Handover {
    from: String,
    tries: u8,
    created: bool,
    attempted: HashSet<String>,
    switch: Option<u64>,
}

impl Handover {
    fn new(shown: &str) -> Self {
        Self { from: shown.into(), tries: 0, created: false, attempted: HashSet::new(), switch: None }
    }

    fn next(&mut self, successor: Option<&str>) -> Option<DestroyedSuccessor> {
        const TRIES: u8 = 3;
        if self.tries >= TRIES || (self.created && successor.is_none()) {
            return None;
        }
        let next = if let Some(id) = successor {
            let id = id.to_owned();
            if !self.attempted.insert(id.clone()) {
                return None;
            }
            DestroyedSuccessor::Switch(id)
        } else {
            self.created = true;
            DestroyedSuccessor::Create
        };
        self.tries += 1;
        Some(next)
    }

    fn reset_after_reconnect(&mut self) {
        self.tries = 0;
        self.attempted.clear();
        self.switch = None;
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum DestroyedSuccessor {
    Switch(String),
    Create,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SwitchIntent {
    Automatic,
    Chosen,
}

impl SwitchIntent {
    pub(super) fn permits(self, command: &Command) -> bool {
        self == Self::Chosen
            || !matches!(
                command,
                Command::ShowProgramResume | Command::RestartServer | Command::UploadToPane | Command::DownloadFromPane
            )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NotificationRaise {
    OnFinish,
    Requested,
}

pub(super) struct PendingHostSwitch {
    pub(super) seq: u64,
    pub(super) address: String,
    pub(super) remote_control_host: Option<crate::settings::remote_control::HostIdentity>,
    pub(super) target: session::HostTarget,
    pub(super) intent: SwitchIntent,
    pub(super) handle: tokio::task::JoinHandle<()>,
    // Only the winning, explicitly chosen attachment may act on a sidebar button.
    pub(super) sidebar_close: Option<(String, String)>,
    pub(super) notification_raise: Option<NotificationRaise>,
}

impl Drop for PendingHostSwitch {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

pub(super) fn same_exact_target(pending: &session::HostTarget, chosen: &session::HostTarget) -> bool {
    use session::HostTarget::{ExactPane, ExactSession, ExactTab, NewTabIn};
    match (pending, chosen) {
        (ExactSession { id: a, .. }, ExactSession { id: b, .. }) | (NewTabIn { id: a, .. }, NewTabIn { id: b, .. }) => {
            a == b
        }
        (ExactTab { id: a, window: x, .. }, ExactTab { id: b, window: y, .. })
        | (ExactPane { id: a, block: x, .. }, ExactPane { id: b, block: y, .. }) => a == b && x == y,
        _ => false,
    }
}

pub(super) fn same_in_flight_target(pending: &session::HostTarget, chosen: &session::HostTarget) -> bool {
    use session::HostTarget::{CreateSession, Default};
    match (pending, chosen) {
        (Default, Default) => true,
        (CreateSession(a), CreateSession(b)) => a == b,
        _ => same_exact_target(pending, chosen),
    }
}

const TAB_CLOSED_OR_MOVED: &str = "That tab has closed or moved.";
pub(super) const TAB_PICK_FAILED: &str = "Could not select that tab. Try again.";

pub(super) fn tab_focus_missing(error: &anyhow::Error) -> bool {
    matches!(control::rpc_error_code(error), Some("not_found" | "window_not_found" | "session_not_found"))
}

pub(super) fn tab_pick_view(session: &str, result: anyhow::Result<Value>) -> Result<Value, &'static str> {
    let view = session::unwrap_view(result.map_err(|e| match control::rpc_error_code(&e) {
        Some("not_found" | "session_not_found") => TAB_CLOSED_OR_MOVED,
        _ => TAB_PICK_FAILED,
    })?);
    (view["session_id"].as_str() == Some(session)
        && view["revision"].is_u64()
        && matches!(view.get("windows"), Some(Value::Array(_) | Value::Null)))
    .then_some(view)
    .ok_or(TAB_PICK_FAILED)
}

pub(super) fn tab_pick_error(view: &Value, tab: &str) -> &'static str {
    if SessionView::of(view).window(tab).is_none() { TAB_CLOSED_OR_MOVED } else { TAB_PICK_FAILED }
}

impl Workspace {
    pub(crate) fn is_switching(&self) -> bool {
        self.switches.session_pending()
    }

    pub(super) fn has_chosen_host_switch(&self) -> bool {
        self.switches.host.as_ref().is_some_and(|p| p.intent == SwitchIntent::Chosen)
    }

    pub(crate) fn choose_switch_target(&mut self) -> u64 {
        self.end_question_pause();
        if self.session_input_paused()
            || self.ordered_tx.as_ref().is_some_and(|tx| {
                tx.undo_input.admit(|run| run.is_some_and(|run| run.guards_input(self) && run.owns_input(self)))
            })
        {
            self.retire_session_composition();
        }
        self.reset_navigation();
        self.cancel_host_switch();
        // Held keys belong to the session the user is leaving, even if this switch fails.
        self.end_directional_holds();
        self.connection_receipt.supersede(AttemptKind::Session);
        if let Some(fallback) = self.switches.restore_fallback.take() {
            self.control_state.startup_failed(fallback.failure);
        }
        self.switches.choose();
        self.navigation
    }

    pub(super) fn tab_pick_blocked(&self) -> bool {
        self.displayed.blocks_tab_pick()
    }
}

#[cfg(test)]
mod tests;
