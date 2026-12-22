use std::time::Instant;

use gpui_kit::prelude::*;
use rex_core::{
    control,
    session::{self, FocusRequest},
};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::attachments::Socket;

use super::{
    CreatedThing, ExactOpening, ExactPlace, Msg, Workspace,
    connection_receipt::{AttemptKey, AttemptKind},
    creation_error_toast,
    pane_focus::FocusErrors,
    presenter_window,
    switching::{
        SessionTarget, SwitchIntent, TAB_PICK_FAILED, TabAfterSwitch, TabChoice, TabTarget, tab_choice,
        tab_focus_missing, tab_pick_view,
    },
    tiled_drag,
};

pub enum SwitchHandoff {
    Shown(Option<String>),
    ReadAgain,
}

#[derive(Clone)]
pub enum ExactSwitch {
    Pane,
    Tab { id: String, focused: bool },
}

/// The tab `n` selects, counting from one, in the order the window shows.
pub(super) fn tab_number<'a>(ids: &[&'a str], n: usize) -> Option<&'a str> {
    n.checked_sub(1).and_then(|ix| ids.get(ix)).copied()
}

impl Workspace {
    pub fn switch_to(&mut self, id: String) {
        self.switch_to_tab(id, None);
    }

    pub fn switch_to_tab(&mut self, id: String, window_id: Option<String>) {
        self.switch_to_place(id, window_id.map(crate::anything::Aim::Tab));
    }

    /// Switches to session `id`, showing the tab or pane `aim` names.
    pub fn switch_to_place(&mut self, id: String, aim: Option<crate::anything::Aim>) {
        self.choose_switch_target();
        self.request_session_switch(id, aim);
    }

    pub(crate) fn request_session_switch(&mut self, id: String, aim: Option<crate::anything::Aim>) {
        self.show_session(id, SessionTarget::Show(aim));
    }

    pub(crate) fn go_to_anything_tab(&mut self, session: String, tab: String, cx: &mut Context<Self>) {
        if session == self.shown_id() {
            self.leader = None;
        }
        if self.tab_pick_blocked() || (session == self.shown_id() && self.snapshot().window(&tab).is_none()) {
            self.toast(TAB_PICK_FAILED, true);
            cx.notify();
            return;
        }
        self.choose_switch_target();
        self.show_session(session, SessionTarget::ExactTab(tab));
    }

    pub(super) fn switch_to_exact_pane(&mut self, session: String, block: String) {
        self.choose_switch_target();
        self.show_session(session, SessionTarget::ExactPane(block));
    }

    pub(super) fn apply_startup_exact(&mut self, ExactOpening { id, place, .. }: ExactOpening, cx: &mut Context<Self>) {
        let view = self.snapshot();
        let landed = id == self.shown_id()
            && match &place {
                ExactPlace::Session => true,
                ExactPlace::Tab(tab) => view.active_window().and_then(rex_core::view::Window::id) == Some(tab.as_str()),
                ExactPlace::Pane(pane) => view.active_window().is_some_and(|window| {
                    window.focused_block_id() == Some(pane.as_str())
                        && window.blocks().any(|b| b.id() == Some(pane.as_str()))
                }),
            };
        if landed {
            return;
        }
        match place {
            ExactPlace::Session => self.switch_to(id),
            ExactPlace::Tab(tab) => self.go_to_anything_tab(id, tab, cx),
            ExactPlace::Pane(pane) => self.switch_to_exact_pane(id, pane),
        }
    }

    pub(super) fn tab_target_awaits_destination(&self) -> bool {
        let queued_destination = self.switches.next.as_ref().is_some_and(|(id, target)| {
            id != self.shown_id() || self.was_destroyed() || matches!(target, SessionTarget::Restored)
        });
        self.is_switching() && (self.switches.navigation == self.navigation || queued_destination)
    }

    pub(super) fn go_to_tab(&mut self, tab: TabTarget, intent: SwitchIntent) {
        if self.role == super::WorkspaceRole::Quick {
            return;
        }
        // Positions follow the order the window shows, including a drop
        // the server has not echoed yet, or wait for the destination view.
        let awaiting_destination = self.tab_target_awaits_destination();
        let choice = match (&tab, awaiting_destination) {
            (TabTarget::Number(_) | TabTarget::Last, false) => tab
                .in_shown_order(&self.shown_tab_order())
                .map_or(TabChoice::Ignore, |window| TabChoice::Focus(window.to_owned())),
            (_, switching) => tab_choice(&tab, switching, self.snapshot().raw()),
        };
        match choice {
            TabChoice::Defer => {
                if intent == SwitchIntent::Chosen {
                    let using_current_switch = self.switches.navigation == self.navigation;
                    let onboarding_done = self.onboarding_done.take();
                    self.reset_navigation();
                    // A tab position is relative to the destination the user already picked.
                    if using_current_switch {
                        self.onboarding_done = onboarding_done;
                        self.switches.navigation = self.navigation;
                    }
                }
                self.switches.defer_tab(tab);
            }
            TabChoice::Focus(window) => {
                // A picked tab is an explicit choice, so it replaces any queued
                // switch and the tab held for it.
                if intent == SwitchIntent::Chosen {
                    self.choose_switch_target();
                }
                self.request_session_switch(self.shown_id().to_owned(), Some(crate::anything::Aim::Tab(window)));
            }
            TabChoice::Ignore => {}
        }
    }

    pub(super) fn finish_session_switch_failed(&mut self, error: Option<String>) {
        if self.switches.navigation == self.navigation {
            self.onboarding_done = None;
        }
        self.settle_held_move(false);
        if self.selected_session_destination().is_some() {
            self.retire_session_composition();
        }
        if let Some(error) = error {
            if self.switches.destination.as_deref().is_some_and(|id| id != self.shown_id()) {
                self.report_switch("Session switch failed");
            }
            self.toast(error, true);
        }
        self.continue_session_switch(false);
        self.check_shown();
    }

    pub(super) fn continue_session_switch(&mut self, succeeded: bool) {
        let shown = self.switches.next.as_ref().map(|_| self.shown_id().to_owned());
        let destroyed = self.was_destroyed();
        let step = self.switches.settle(succeeded, shown.as_deref().unwrap_or_default(), destroyed);
        if let Some((id, target)) = step.next {
            self.show_session(id, target);
        }
        match step.tab {
            TabAfterSwitch::Hold(tab) => self.switches.defer_tab(tab),
            TabAfterSwitch::Focus(tab) if step.destination_shown => {
                self.go_to_tab(tab, SwitchIntent::Automatic);
            }
            _ => {}
        }
    }

    pub(super) fn show_session(&mut self, id: String, target: SessionTarget) {
        // Both picker requests and exact jumps pass here before any focus RPC.
        if self.role == super::WorkspaceRole::Quick
            && (id != self.shown_id() || !matches!(target, SessionTarget::Restored))
        {
            return;
        }
        if matches!(target, SessionTarget::ExactTab(_)) && self.tab_pick_blocked() {
            self.toast(TAB_PICK_FAILED, true);
            return;
        }
        if self.is_switching() {
            self.switches.queue(id, target);
            return;
        }
        if id == self.shown_id() && !self.was_destroyed() {
            match target {
                SessionTarget::Show(aim) => {
                    if let Some(aim) = aim {
                        self.submit_selected_focus(&id, aim.focus(), FocusErrors::Report);
                    }
                    return;
                }
                SessionTarget::ExactTab(tab) => {
                    self.submit_selected_focus(&id, FocusRequest::Window(tab.clone()), FocusErrors::AnythingTab(tab));
                    return;
                }
                SessionTarget::ExactPane(block) => {
                    // The server knows where the pane is, even if this window's view is behind.
                    self.submit_selected_focus(&id, FocusRequest::Block(block), FocusErrors::IgnoreMissing);
                    return;
                }
                SessionTarget::Restored | SessionTarget::HandoverTab { .. } => {}
            }
        }
        self.displayed.begin_same_id_attach(&id, self.accepted_epoch());
        let destination = id.clone();
        self.spawn_session_switch_to(target, |_| async move { Ok(id) });
        if self.is_switching() {
            self.switches.destination = Some(destination);
        }
    }

    /// Starts a sequenced session switch or creation when none is in flight.
    pub(crate) fn spawn_session_switch<F, Fut>(&mut self, aim: Option<crate::anything::Aim>, target: F)
    where
        F: FnOnce(Socket) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = anyhow::Result<String>> + Send,
    {
        self.spawn_session_switch_to(SessionTarget::Show(aim), target);
    }

    fn spawn_session_switch_to<F, Fut>(&mut self, destination: SessionTarget, target: F)
    where
        F: FnOnce(Socket) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = anyhow::Result<String>> + Send,
    {
        if self.role == super::WorkspaceRole::Quick && !matches!(destination, SessionTarget::Restored) {
            return;
        }
        let Some(attachments) = self.attachments.clone() else { return };
        let Some(seq) = self.switches.begin_session(self.navigation) else { return };
        let (connection, tx) = (self.accepted_epoch(), self.msg_tx.clone());
        self.retire_file_targets_if_moved();
        self.switches.tab = None;
        let focus_wanted = self.switches.focus_intent();
        let sessions_epoch = self.sessions.epoch();
        let control_id = self.incarnation();
        self.connection_receipt.start_attempt(AttemptKey::Session { seq, control_id });
        self.rt.spawn(async move {
            let mut failed_target = None;
            let mut attach_outcome = None;
            let switched = async {
                let mut attach = attachments.begin(connection).await?;
                let id = match target(attach.socket.clone()).await {
                    Ok(id) => id,
                    Err(error) => {
                        if session::create::is_create_unconfirmed(&error) {
                            let (socket, refresh_tx) = (attach.socket.clone(), tx.clone());
                            tokio::spawn(async move {
                                let at = Instant::now();
                                if let Ok((list, seq)) = socket.list_sessions().await {
                                    let _ = refresh_tx.send(Msg::Sessions(list, seq, sessions_epoch, at));
                                }
                            });
                            let text = CreatedThing::Session.unconfirmed(&error);
                            let _ = tx.send(Msg::SessionCreateUnconfirmed { control_id, text });
                            return Ok(false);
                        }
                        return Err(error);
                    }
                };
                failed_target = Some(id.clone());
                let mut exact = None;
                let mut view = match &destination {
                    SessionTarget::ExactTab(tab) => {
                        let result = async {
                            let focus = FocusRequest::Window(tab.clone());
                            let selected =
                                match attach.attach_without_ownership_observed(&id, &mut attach_outcome).await {
                                    Ok(_) if !focus_wanted() => anyhow::bail!(TAB_PICK_FAILED),
                                    Ok(_) => attach.socket.call(focus.method(), focus.payload(&id)).await,
                                    Err(error) => Err(error),
                                };
                            let focused = match selected {
                                Ok(_) => true,
                                Err(e) if tab_focus_missing(&e) => false,
                                Err(_) => anyhow::bail!(TAB_PICK_FAILED),
                            };
                            exact = Some(ExactSwitch::Tab { id: tab.clone(), focused });
                            let fresh = attach.socket.call("session.view", json!({"session_id": id})).await;
                            tab_pick_view(&id, fresh).map_err(anyhow::Error::msg)
                        }
                        .await;
                        match result {
                            Ok(view) => view,
                            Err(error) => {
                                attach.release_idle(&id).await;
                                return Err(error);
                            }
                        }
                    }
                    SessionTarget::ExactPane(block) => {
                        match attach.attach_exact_pane(&id, block, &mut attach_outcome, focus_wanted).await {
                            Ok(Some(view)) => {
                                exact = Some(ExactSwitch::Pane);
                                view
                            }
                            result => {
                                attach.release_idle(&id).await;
                                return result.map(|_| false);
                            }
                        }
                    }
                    SessionTarget::Show(_) | SessionTarget::HandoverTab { .. } => {
                        use crate::anything::Aim;
                        let aim = match &destination {
                            SessionTarget::Show(aim) => aim.clone(),
                            SessionTarget::HandoverTab { tab, .. } => Some(Aim::Tab(tab.clone())),
                            _ => unreachable!(),
                        };
                        // Retry a definite refusal after attaching, never an unknown result.
                        let focus = aim.filter(|_| focus_wanted()).map(Aim::focus);
                        let refused = match &focus {
                            Some(focus) => match attach.socket.call(focus.method(), focus.payload(&id)).await {
                                Ok(_) => false,
                                Err(e) if control::is_unanswered(&e) => {
                                    anyhow::bail!("Could not confirm the selection: {e}")
                                }
                                Err(e) => control::rpc_error_code(&e).is_some(),
                            },
                            None => false,
                        };
                        let view = attach.attach_without_ownership_observed(&id, &mut attach_outcome).await?;
                        if refused
                            && focus_wanted()
                            && let Some(focus) = focus
                            && attach.socket.call(focus.method(), focus.payload(&id)).await.is_ok()
                            && let Ok(updated) = attach.socket.call("session.view", json!({"session_id": id})).await
                        {
                            session::unwrap_view(updated)
                        } else {
                            view
                        }
                    }
                    // Undo already moved focus. Don't replay it against a layout another client could have changed.
                    SessionTarget::Restored => {
                        attach.attach_without_ownership_observed(&id, &mut attach_outcome).await?
                    }
                };
                // The old attachment is still the UI's until it has accepted
                // the switched view. In particular it may reject a stale reply.
                let tab_pick = matches!(destination, SessionTarget::ExactTab(_));
                let attempts = if tab_pick { 3 } else { 2 };
                for attempt in 1..=attempts {
                    if let SessionTarget::HandoverTab { tab, fallback_to_session: false } = &destination
                        && rex_core::view::SessionView::of(&view).active_window().and_then(|w| w.id())
                            != Some(tab.as_str())
                    {
                        attach.release_idle(&id).await;
                        return Ok(false);
                    }
                    let (shown, applied) = oneshot::channel();
                    let session_id = id.clone();
                    let msg = Msg::Switched {
                        connection,
                        seq,
                        session_id,
                        view,
                        exact: exact.clone(),
                        shown,
                        control_id,
                        attach_outcome,
                    };
                    if tx.send(msg).is_err() {
                        break;
                    }
                    match applied.await {
                        Ok(SwitchHandoff::Shown(done)) => {
                            attach.shown(&id).await;
                            if let Some(done) = done {
                                let _ = attach.socket.call("session.destroy", json!({"session_id": done})).await;
                            }
                            return Ok(true);
                        }
                        Ok(SwitchHandoff::ReadAgain) => {
                            if attempt == attempts {
                                attach.release_idle(&id).await;
                                anyhow::ensure!(!tab_pick, TAB_PICK_FAILED);
                                return Ok(false);
                            }
                            if let SessionTarget::ExactPane(block) = &destination {
                                match attach.confirm_exact_pane(&id, block).await {
                                    Ok(Some(fresh)) => view = fresh,
                                    result => {
                                        attach.release_idle(&id).await;
                                        return result.map(|_| false);
                                    }
                                }
                            } else {
                                let fresh = attach.socket.call("session.view", json!({"session_id": id})).await;
                                view = if tab_pick {
                                    match tab_pick_view(&id, fresh) {
                                        Ok(view) => view,
                                        Err(error) => {
                                            attach.release_idle(&id).await;
                                            anyhow::bail!(error);
                                        }
                                    }
                                } else if let Ok(view) = fresh {
                                    session::unwrap_view(view)
                                } else {
                                    break;
                                };
                            }
                        }
                        Err(_) => break,
                    }
                }
                attach.release_idle(&id).await;
                Ok(false)
            };
            let error = match switched.await {
                Ok(true) => return,
                Ok(false) => None,
                Err(_) if matches!(destination, SessionTarget::HandoverTab { .. }) => None,
                Err(e) => Some(creation_error_toast(&e)),
            };
            let _ = tx.send(Msg::SwitchFailed {
                connection,
                seq,
                target: failed_target,
                error,
                control_id,
                attach_outcome,
            });
        });
    }
}

impl Workspace {
    pub(super) fn reset_surface_for_switch(&mut self, different_session: bool) {
        let surface = &mut self.surface;
        if different_session {
            // Tab order only applies within one session.
            surface.stage_window = None;
            surface.tab_shift.snap(0.0);
            surface.tab_fade.snap(1.0);
        }
        surface.find = None;
        surface.copy = None;
        surface.note_bounds.clear();
        surface.held_terminal_keys.clear();
        surface.mouse_reports.forget(|_| true);
        surface.pane_motion.clear();
        surface.tiled_drop_presentation = tiled_drag::Presentation::default();
        surface.dim.clear();
        surface.progress.clear();
        surface.drag = None;
        surface.hovered_divider = None;
        surface.ring.clear();
        surface.last_click = None;
        self.retire_session_composition();
    }

    pub(super) fn install_switched_view(
        &mut self,
        session_id: String,
        view: Value,
        cx: &mut Context<Self>,
    ) -> Option<(Option<String>, bool)> {
        let different_session = self.shown_id() != session_id;
        let landing = self.displayed.begin_switch(session_id, self.accepted_epoch())?;
        self.connection_receipt.supersede(AttemptKind::Recovery);
        self.record_held = false;
        let onboarding_done = self.onboarding_done.take_if(|done| done != landing.destination());
        let shown = self.displayed.shown_id();
        if self.sessions.lost(shown, false) || self.switches.is_handover_from(shown) {
            self.ending.remove(shown);
        }
        self.ends = self.closes_with_session.fresh_ends(landing.destination());
        let outgoing = (!shown.is_empty() && self.sessions.position(shown).is_some()).then(|| shown.to_owned());
        let stale = outgoing.as_ref().is_some_and(|id| self.older_than_tab_transfer(id, self.snapshot().raw()));
        if let Some(id) = &outgoing {
            let current = self.pane_host_resolver().is_some();
            self.sidebar_state.snapshot_view(id, self.displayed.snapshot().raw(), current);
        }
        self.sidebar_state.clear_refresh_needed(landing.destination());
        self.leave_outcomes();
        self.preview_theme(None, cx);
        self.clear_geometry_drags();
        self.switches.finish_attachment();
        if different_session {
            self.pane_sizing.new_attachment();
            self.recover_switch_input(false, cx);
            self.switcher.take_if(|s| s.reveal.closing);
        }
        self.sidebar_swipe.reset();
        let shown = self.displayed.show_switch(landing);
        self.presenters_transition(presenter_window::Transition::Switched { different_session }, cx);
        if let Some(id) = outgoing.filter(|_| stale) {
            self.request_session_view(&id, u64::MAX);
        }
        self.local_pane_focus = None;
        let confirmed = self.displayed.confirm_switch(shown, self.control_state.accepted_epoch());
        self.for_each_surface(|ws| ws.reset_surface_for_switch(different_session));
        self.terminals.retire_for_switch();
        self.theme_delivery.attached();
        // Activity is kept: it covers every session, and the
        // events for this one kept coming while it wasn't shown.
        self.outcomes.clear();
        self.rename = None;
        // A question follows the attachment, not the session being shown.
        if !self.has_script_question_card() {
            self.leave_palette_sessions();
            self.palette = None;
        }
        self.palette_snapshot = None;
        self.tab_menu.take_if(|menu| menu.session.is_some() || menu.reveal.closing);
        self.finish_session_shortcuts();
        self.terminals.clear_size_candidates();
        self.tab_reorder.cancel();
        self.displayed.finish_switch(confirmed);
        // Lifts the closed blocks too, so a same-ID restore can follow them again.
        let (inbox, data_rx) = self.terminals.renew_for_switch();
        Self::pump_data(inbox, data_rx, cx);
        let installed = self.apply_view(view);
        self.settle_held_move(true);
        self.refresh_cached_pane_hosts();
        self.take_outcomes();
        self.remember_shown();
        Some((onboarding_done, installed))
    }
}
