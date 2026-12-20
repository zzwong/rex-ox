//! Desktop windows for local presenter assignments, without a second workspace or transport.

use std::collections::BTreeMap;

use gpui_kit::{prelude::*, *};
use rex_core::view::first_leaf;

use super::{
    Msg, SurfaceKey,
    keyboard::EmptyPreedit,
    presenters::{Identity, Presenter, Presenters, ResolvedScope, Scope, Token, layer_contains},
};
use super::{PresenterToken, Workspace};
use crate::chrome;
use surface_target::SurfaceTarget;

mod commands;
#[cfg(feature = "terminal-bench")]
mod lab_keys;
mod native;
mod pane_window;
mod post_restore;
#[path = "surface_target.rs"]
pub(super) mod surface_target;
mod tab_window;
pub(super) use native::PresenterWindow;
use native::{InitialPlacement, PresenterAppearance};
pub(super) use pane_window::DropSizeHold;
pub(super) use post_restore::PostRestore;

#[derive(Default)]
struct PresenterStart<'a> {
    placement: Option<InitialPlacement>,
    initial_pane: Option<&'a str>,
    hold_size: bool,
}

pub(super) struct Windows {
    handles: BTreeMap<Token, WindowHandle<PresenterWindow>>,
    hinted: bool,
    pending_focus: BTreeMap<Token, commands::PendingFocus>,
    close_focus: FocusHandle,
    used_close_focus: bool,
    #[cfg(test)]
    test_open: Option<tests::OpenProbe>,
}

impl Windows {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            handles: BTreeMap::new(),
            hinted: false,
            pending_focus: BTreeMap::new(),
            close_focus: cx.focus_handle(),
            used_close_focus: false,
            #[cfg(test)]
            test_open: None,
        }
    }

    fn open(
        &mut self,
        assignments: &mut Presenters,
        scope: Scope,
        identity: Identity,
        view: rex_core::view::SessionView<'_>,
        cx: &mut App,
        open: impl FnOnce(Token, &mut App) -> Option<WindowHandle<PresenterWindow>>,
    ) -> Option<WindowHandle<PresenterWindow>> {
        if let Some(token) = assignments.assigned(&identity, &scope) {
            let handle = self.handles[&token];
            // Even when the desktop declines activation, reuse the existing assignment.
            let _ = handle.update(cx, |_, window, cx| super::raise_window(window, None, cx));
            return Some(handle);
        }
        let (token, handle) = assignments.assign_after_open(scope, identity, view, |token| {
            #[cfg(test)]
            if let Some(probe) = &mut self.test_open {
                probe.attempts += 1;
                if probe.fail {
                    return None;
                }
            }
            open(token, cx)
        })?;
        self.handles.insert(token, handle);
        Some(handle)
    }

    pub(super) fn reconcile(
        &mut self,
        retire: Vec<Token>,
        assignments: &Presenters,
        pane_titles: BTreeMap<Token, SharedString>,
        cx: &mut App,
    ) {
        for token in retire {
            self.pending_focus.remove(&token);
            if let Some(handle) = self.handles.remove(&token) {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        }
        let suspended = !assignments.is_active();
        for handle in self.handles.values() {
            let _ = handle.update(cx, |presenter, window, cx| {
                let previous = presenter.label();
                if let Some(title) = pane_titles.get(&presenter.token) {
                    presenter.title = title.clone();
                }
                if presenter.suspended != suspended {
                    presenter.suspended = suspended;
                    if suspended {
                        presenter.clear_input();
                    }
                }
                let label = presenter.label();
                if previous != label {
                    window.set_window_title(&label);
                }
                cx.notify();
            });
        }
    }

    pub(super) fn notify(&self, token: Token, cx: &mut App) -> bool {
        self.handles.get(&token).is_some_and(|handle| handle.update(cx, |_, _, cx| cx.notify()).is_ok())
    }

    pub(super) fn retire_all(&mut self, cx: &mut App) {
        // Include windows already retired by the model but awaiting their native close.
        self.pending_focus.clear();
        for (_, handle) in std::mem::take(&mut self.handles) {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn window_closed(&mut self, assignments: &mut Presenters, token: Token) -> bool {
        self.pending_focus.remove(&token);
        self.handles.remove(&token);
        !assignments.on_window_closed_or_restored(token).is_empty()
    }
}

pub(super) enum Transition {
    Bootstrap,
    Switched { different_session: bool },
    Destroyed,
    Lost,
    Gone,
    AcceptedBack { continuous: bool },
}

pub(super) fn retire_closed_workspace(workspace: WeakEntity<Workspace>, cx: &mut App) {
    crate::closing::retire_closed_workspace_presenters(workspace, cx);
}

impl Workspace {
    pub(crate) fn activate_presented_header(&mut self, hit: &crate::header::BtnHit, cx: &mut Context<Self>) {
        use crate::header::HeaderBtn;
        use serde_json::json;
        if self.surface.key.allows_stage_input() || !hit.enabled {
            return;
        }
        let Some(target) = self.presented_block_target(self.entered_presenter(), &hit.block) else { return };
        let Some(tx) = self.ordered_tx.clone() else { return };
        let (session, block) = (&target.session, &target.block);
        let (method, payload) = match hit.btn {
            HeaderBtn::SplitRight | HeaderBtn::SplitDown => {
                let vertical = hit.btn == HeaderBtn::SplitDown;
                if let SurfaceKey::Presenter(token) = self.surface.key
                    && self.is_layer_stage()
                {
                    use rex_core::session::create::Direction;
                    if self.can_split_block(block, vertical) {
                        self.queue_presenter_split(
                            &target,
                            if vertical { Direction::Vertical } else { Direction::Horizontal },
                            token,
                        );
                    }
                } else {
                    self.split_presented_pane(target, vertical, cx);
                }
                return;
            }
            HeaderBtn::Close => {
                if self.is_layer_stage() {
                    self.queue_pane_window_close(target);
                    return;
                }
                let blocks =
                    if hit.float { self.surface.placement.layer_blocks(&hit.key) } else { vec![block.clone()] };
                for pane in blocks.into_iter().filter(|pane| self.pointer_pane_current(pane)).collect::<Vec<_>>() {
                    self.queue_presenter_pane_close(target.connection, &pane);
                }
                return;
            }
            HeaderBtn::Zoom => ("session.zoom_block", json!({"session_id": session, "block_id": block})),
            HeaderBtn::Float => (
                "session.float_block",
                json!({"session_id": session, "block_id": block,
                "bounds": super::float_tab::FLOAT_BOUNDS}),
            ),
            HeaderBtn::Minimize => (
                "session.set_layer_state",
                json!({"session_id": session, "layer_id": hit.key,
                "state": "minimized"}),
            ),
            HeaderBtn::Dock => {
                let Some(anchor) = self.tiled_anchor(block) else { return };
                (
                    "session.move_block",
                    json!({"session_id": session, "block_id": block, "anchor_block_id": anchor,
                    "direction": "horizontal", "side": "after", "ratio": 0.5}),
                )
            }
        };
        let mut completed = self.focus_completion();
        completed.failure_notice = Some("Couldn't change this pane. Check that it is still open.");
        self.presenter_focus_order.queue(
            &tx,
            target.connection,
            super::pane_focus::FocusCall::mutation(method, payload),
            Some(completed),
            false,
        );
    }

    pub(crate) fn presented_tab(&self, tab: &str) -> Option<PresenterToken> {
        if !self.presenters.keeps_main_tab() {
            return None;
        }
        self.presenters.assigned(&self.presenter_identity(), &Scope::Tab(tab.into()))
    }

    pub(crate) fn restore_presented_tab(&mut self, token: PresenterToken, cx: &mut Context<Self>) {
        self.restore_presenter(token, cx);
    }

    pub(super) fn restore_presenter(&mut self, token: PresenterToken, cx: &mut Context<Self>) {
        if let Some(handle) = self.presenter_windows.handles.get(&token) {
            let _ = handle.update(cx, |presenter, _, _| presenter.release_held_keys(self));
        }
        if let Some(tx) = &self.ordered_tx {
            tx.retain_drags(|update| update.gesture.surface != SurfaceKey::Presenter(token));
        }
        let retire = self.presenters.on_window_closed_or_restored(token);
        if !retire.is_empty() {
            self.presenter_closed(token);
            self.reconcile_presenter_windows(retire, cx);
            self.refresh_parked_frames();
            cx.notify();
        }
    }

    fn native_presenter_closed(&mut self, token: Token) -> bool {
        let closed = self.presenter_windows.window_closed(&mut self.presenters, token);
        if closed {
            self.presenter_closed(token);
        }
        closed
    }

    fn presenter_closed(&mut self, token: Token) {
        self.reconcile_presenter_scope();
        self.sync_main_tab_shelf();
        self.guard_retired_stage(Some(token));
    }

    fn reset_main_key_capture(&mut self) {
        self.surface.typed_by = None;
        self.surface.marked_text = None;
        self.surface.empty_preedit = EmptyPreedit::Idle;
    }

    fn reconcile_presenter_scope(&mut self) {
        if !self.keeps_main_tab() {
            self.surface.selected_tab = None;
            self.surface.main_tab_creation = None;
            self.clear_presenter_focus();
        }
    }

    pub(crate) fn presented_close_focus(&self) -> Option<&FocusHandle> {
        // The last loan may have ended while this handle still owns focus in Main.
        (self.presenters.keeps_main_tab() || self.presenter_windows.used_close_focus)
            .then_some(&self.presenter_windows.close_focus)
    }

    pub(super) fn presented_stage_tab_key(&self, window: &mut Window, cx: &mut App) -> bool {
        let Some(focus) = self.presented_close_focus() else { return false };
        if !self.surface.focus.is_focused(window) && !focus.is_focused(window) {
            return false;
        }
        let Some(token) = self.main_tab_id().and_then(|tab| self.presented_tab(tab)) else {
            return false;
        };
        if focus.is_focused(window) {
            self.surface.focus.focus(window, cx);
        } else if self.presented_tab_close_enabled(token) {
            focus.focus(window, cx);
        }
        true
    }

    pub(crate) fn queue_close(&mut self, close: crate::closing::UndoableClose) -> bool {
        self.queue_close_batch(vec![close])
    }

    pub(crate) fn queue_bulk_close(
        &mut self,
        keep: crate::closing::CloseOthers,
        targets: Vec<String>,
        session: &str,
        connection: u64,
    ) -> bool {
        let batch = self.close_batches.issue(session, keep);
        let closes = targets
            .into_iter()
            .map(|target| {
                crate::closing::UndoableClose::other(batch.clone(), &target, connection, self.implicit_end.clone())
            })
            .collect();
        self.queue_close_batch(closes)
    }

    pub(crate) fn queue_close_batch(&mut self, mut closes: Vec<crate::closing::UndoableClose>) -> bool {
        if closes.is_empty() || self.ordered_tx.is_none() {
            return false;
        }
        if closes.iter().all(|close| close.needs_optional_prompt()) {
            if self.settings.close_policy.checks_work() {
                if self.close_policy_pending {
                    return false;
                }
                self.close_policy_pending = true;
                if self.msg_tx.send(super::Msg::ClosePolicyPrompt(closes)).is_err() {
                    self.close_policy_pending = false;
                    return false;
                }
                return true;
            }
            if self.settings.close_policy == crate::settings::ClosePolicy::Extended {
                closes = closes.into_iter().map(|close| close.with_extended_undo()).collect();
            }
        }
        closes.into_iter().all(|close| self.enqueue_close(close))
    }

    pub(crate) fn enqueue_close(&mut self, mut close: crate::closing::UndoableClose) -> bool {
        let Some(tx) = self.ordered_tx.clone() else { return false };
        let mut pending = None;
        if let Some((_, block, connection)) = close.pane_address().filter(|(session, _, _)| *session == self.shown_id())
        {
            let attachment = self.presenter_identity();
            // The receipt outlives Restore; bulk and inline closes must check it too.
            if self.presenter_closes.pane_pending(&attachment, block) {
                return false;
            }
            let presented = self.lent_pane_presenter(block).is_some()
                || self.snapshot().window_of(block).and_then(|w| self.presented_tab(w.id()?)).is_some();
            if presented {
                if !self.presenters.is_active()
                    || self.close_connection() != Some(connection)
                    || self.last_direct_epoch() != connection
                {
                    return false;
                }
                let ticket = self.presenter_closes.next_ticket();
                pending = Some((ticket, attachment, block.to_owned()));
                close = close.for_presenter(ticket);
            }
        }
        let focus = close.may_change_stage_focus(self).then(|| self.expect_compound_focus()).flatten();
        let queued = tx.send(super::Ordered::Close(close, focus)).is_ok();
        if queued && let Some((ticket, attachment, block)) = pending {
            self.presenter_closes.track_pane(ticket, attachment, block);
        }
        queued
    }

    pub(super) fn presenters_view_installed(&mut self) {
        self.reconcile_presenter_closes();
        let active = self.presenters.is_active();
        if active && !self.has_presenter_windows() && self.presenter_windows.handles.is_empty() {
            return;
        }
        let identity = self.presenter_identity();
        // Cancel before revoking the token: the worker can run before the native close.
        let ordered = &self.ordered_tx;
        let retire = self.presenters.on_view_admitted(&identity, &self.displayed, |token| {
            if let Some(tx) = ordered {
                tx.retain_drags(|update| update.gesture.surface != SurfaceKey::Presenter(token));
            }
        });
        let view = self.displayed.snapshot();
        let connection = self.accepted_epoch();
        if self.presenters.is_active() && self.last_direct_epoch() == connection && identity.matches_view(view) {
            for surface in self.parked_surfaces.values_mut().chain(std::iter::once(&mut self.surface)) {
                if let SurfaceKey::Presenter(token) = surface.key {
                    let Some(scope) = self.presenters.scope(token) else { continue };
                    if let Scope::Layer { .. } = scope {
                        let Some(ResolvedScope::Layer { layout, .. }) = scope.resolve_in(view) else { continue };
                        // A pane returning to the layer does not renew the opening choice.
                        surface.initial_layer_pane.take_if(|block| !layer_contains(layout, block));
                        if surface
                            .presenter_pane_focus
                            .as_ref()
                            .is_some_and(|choice| !layer_contains(layout, choice.block()))
                        {
                            continue;
                        }
                    }
                }
                if let Some(choice) = &mut surface.presenter_pane_focus {
                    choice.admit(connection, view);
                }
            }
        }
        // Adopt the fallback once, rather than tracking later peer focus.
        if self.presenters.is_active()
            && identity.matches_view(view)
            && self.presenters.keeps_main_tab()
            && self.surface.selected_tab.as_deref().is_none_or(|id| view.window(id).is_none())
        {
            self.surface.selected_tab = self.main_tab_id().map(str::to_owned);
        }
        let scope_changed = !retire.is_empty() || active != self.presenters.is_active();
        if scope_changed {
            self.reconcile_presenter_scope();
            self.guard_retired_stage(retire.last().copied());
        }
        if scope_changed || !self.presenter_windows.handles.is_empty() {
            // Some view installs have no GPUI context. Keep admission synchronous and hand off native effects.
            let _ = self.msg_tx.send(Msg::ReconcilePresenters(retire));
        }
    }

    pub(super) fn presenters_transition(&mut self, event: Transition, cx: &mut App) {
        let retire = match event {
            Transition::Bootstrap | Transition::AcceptedBack { continuous: false } => {
                // A fresh attachment retires the held window. Main sizes the
                // pane as part of ordinary attachment sizing, not the loan.
                self.presenter_closes.fresh_client();
                self.presenters.on_fresh_client_accepted()
            }
            Transition::Switched { different_session: false } => return,
            Transition::Destroyed => {
                let (endpoint, session, attachment) =
                    (self.endpoint().to_owned(), self.shown_id().to_owned(), self.presenter_identity());
                self.presenter_closes.session_destroyed(&endpoint, &session, &attachment);
                self.presenters.on_shown_session_changed()
            }
            Transition::Switched { different_session: true } | Transition::Gone => {
                self.presenters.on_shown_session_changed()
            }
            Transition::Lost => self.presenters.on_connection_lost(),
            Transition::AcceptedBack { continuous: true } => {
                self.presenter_closes.connection_replaced();
                self.presenters.on_same_client_resumed()
            }
        };
        self.reconcile_presenter_scope();
        self.guard_retired_stage(retire.last().copied());
        self.reconcile_presenter_windows(retire, cx);
    }

    pub(super) fn reconcile_presenter_windows(&mut self, retire: Vec<Token>, cx: &mut App) {
        for &token in &retire {
            self.remove_surface(SurfaceKey::Presenter(token), cx);
        }
        if !self.presenters.is_active() {
            // Nothing is drawn during suspension, so that time cannot count
            // as evidence that a misfit has settled. Keep the size hold itself.
            for surface in self.parked_surfaces.values_mut() {
                surface.cursor_blink_timer = None;
                if let Some(hold) = &mut surface.drop_size_hold {
                    hold.misfit = None;
                }
            }
        }
        // Restore (including misfit recovery) ends the surface's hold. Main
        // uses its ordinary sizing handoff, including claiming a vacant pane.
        self.reconcile_size_presenters();
        let pane_titles = self
            .presenters
            .pane_windows(&self.presenter_identity(), self.snapshot())
            .filter_map(|(token, _, _, layout)| {
                Some((token, self.block_presentation(first_leaf(layout)?).title.into()))
            })
            .collect();
        self.presenter_windows.reconcile(retire, &self.presenters, pane_titles, cx);
    }

    pub(super) fn lent_pane_presenter(&self, block: &str) -> Option<Token> {
        self.presenters.pane_window_for(&self.presenter_identity(), self.snapshot(), block)
    }

    pub(super) fn sync_pane_window_title(&self, block: &str, cx: &mut App) {
        if !self.presenters.has_pane_windows() {
            return;
        }
        let identity = self.presenter_identity();
        let Some(handle) = self
            .presenters
            .pane_windows(&identity, self.snapshot())
            .find(|(_, _, _, layout)| first_leaf(layout) == Some(block))
            .and_then(|(token, _, _, _)| self.presenter_windows.handles.get(&token))
        else {
            return;
        };
        let title = self.block_presentation(block).title;
        if handle.read(cx).is_ok_and(|presenter| presenter.title.as_ref() != title.as_str()) {
            let _ = handle.update(cx, |presenter, window, cx| {
                presenter.title = title.into();
                window.set_window_title(&presenter.label());
                cx.notify();
            });
        }
    }

    pub(super) fn sync_presenter_theme(&self, cx: &mut App) {
        for handle in self.presenter_windows.handles.values() {
            let _ = handle.update(cx, |presenter, _, cx| {
                presenter.theme = self.theme.clone();
                cx.notify();
            });
        }
    }

    pub(crate) fn retire_presenters(&mut self, cx: &mut App) {
        for key in self.parked_surfaces.keys().copied().collect::<Vec<_>>() {
            self.remove_surface(key, cx);
        }
        let retire = self.presenters.on_shown_session_changed();
        self.reconcile_presenter_scope();
        self.guard_retired_stage(retire.last().copied());
        self.reconcile_size_presenters();
        self.presenter_windows.retire_all(cx);
    }

    pub(super) fn presenter_identity(&self) -> Identity {
        Identity::new(self.incarnation(), self.endpoint(), self.shown_id())
    }
}

impl Workspace {
    fn presenter_open_connected(&self) -> bool {
        let connection = self.accepted_epoch();
        self.current_control(connection) && self.last_direct_epoch() == connection && self.presenters.is_active()
    }

    fn presenter_open_busy(&self) -> bool {
        self.was_destroyed()
            || self.is_switching()
            || self.has_chosen_host_switch()
            || self.tab_move_pending()
            || self.float_tab_in_progress()
            || self.post_restore.is_some()
            || !self.presenter_identity().matches_view(self.snapshot())
    }

    fn presenter_window_closed(&mut self, token: Token, cx: &mut Context<Self>) -> bool {
        // The hold ends with this window, not with Main's post-Restore input
        // check. Once Main presents the pane it can size it like any inline pane.
        self.remove_surface(SurfaceKey::Presenter(token), cx);
        self.discard_directional_hold(SurfaceKey::Presenter(token), super::directional_hold::KEYS_NOT_SENT);
        if self.native_presenter_closed(token) {
            self.reconcile_size_presenters();
            self.refresh_parked_frames();
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(super) fn active_presenter_token(&self, cx: &App) -> Option<Token> {
        let active = cx.active_window()?.window_id();
        self.presenter_windows
            .handles
            .iter()
            .find_map(|(&token, handle)| (handle.window_id() == active).then_some(token))
    }

    pub(super) fn pane_window_notice(&mut self, token: Token, text: &'static str, fallback: bool) {
        let key = SurfaceKey::Presenter(token);
        if self.has_surface(key) {
            self.with_surface(key, |ws| ws.surface.pane_window_notice = Some(text));
        } else if fallback {
            // An unanswered mutation can still have changed the layout after Restore.
            self.toast(text, true);
        }
    }

    // Without a local pane choice, a tab window follows Rex focus. Only
    // its own frame can confirm that the user has seen the new destination.
    pub(super) fn presenter_awaits_focus_paint(&self, token: Token) -> bool {
        let Some(Scope::Tab(tab)) = self.presenters.scope(token) else { return false };
        let Some(surface) = self.surface_for(SurfaceKey::Presenter(token)) else { return false };
        surface.presenter_pane_focus.is_none()
            && surface.stage_window.is_some()
            && !surface
                .presenter_painted_focus
                .is_visible(self.snapshot().window(tab).and_then(|w| w.focused_block_id()))
    }

    pub(super) fn deliver_presenter_hold(&mut self, token: Token, cx: &mut Context<Self>) {
        let Some(&handle) = self.presenter_windows.handles.get(&token) else {
            self.discard_directional_hold(SurfaceKey::Presenter(token), super::directional_hold::KEYS_NOT_SENT);
            return;
        };
        // The window owns its pressed keys, so later releases pair with the ones delivered here.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |window, _, cx| {
                let owner = window.owner.clone();
                let held = &mut window.held;
                let _ = owner.update(cx, |ws, cx| ws.settle_directional_hold(SurfaceKey::Presenter(token), held, cx));
            });
        });
    }

    fn reject_unpainted_presenter_input(&mut self, token: Token, cx: &mut Context<Self>) -> bool {
        if !self.presenter_awaits_focus_paint(token) {
            return false;
        }
        self.pane_window_notice(token, "Input wasn’t sent while refreshing the pane.", false);
        cx.notify();
        true
    }

    pub(super) fn presenter_input_block(&self, token: Token) -> Option<&str> {
        if self.presented_tab_close_pending(token)
            || self.presenter_windows.pending_focus.get(&token).is_some_and(|focus| focus.waits_for_view(self))
        {
            return None;
        }
        let surface = self.surface_for(SurfaceKey::Presenter(token))?;
        let view = self.snapshot();
        let block = match self.presenters.scope(token)?.resolve_in(view)? {
            ResolvedScope::Layer { layout, .. } => match &surface.presenter_pane_focus {
                Some(choice) => {
                    choice.input_block(self.accepted_epoch(), view).filter(|block| layer_contains(layout, block))?
                }
                None => surface.layer_default_pane(view, layout)?,
            },
            ResolvedScope::Tab(tab) => match &surface.presenter_pane_focus {
                // Once a click chooses a pane, peer focus cannot stand in for its proof.
                Some(choice) => choice.input_block(self.accepted_epoch(), view)?,
                None => view.window(tab)?.focused_block_id()?,
            },
        };
        self.surface_presents(Presenter::Window(token), block).then_some(block)
    }

    pub(crate) fn raise_presenters(&self, cx: &mut App) {
        for handle in self.presenter_windows.handles.values() {
            let _ = handle.update(cx, |_, window, cx| super::raise_window(window, None, cx));
        }
    }

    fn open_presenter(
        &mut self,
        scope: Scope,
        identity: Identity,
        title: SharedString,
        start: PresenterStart<'_>,
        cx: &mut Context<Self>,
    ) -> Option<WindowHandle<PresenterWindow>> {
        let PresenterStart { placement, initial_pane, hold_size } = start;
        let owner = cx.weak_entity();
        let owner_window = self.surface.window_handle;
        let appearance = PresenterAppearance {
            title,
            theme: self.theme.clone(),
            compact_restore: matches!(scope, Scope::Layer { .. }),
            edges: chrome::stage_edges(self.settings.pane_style),
        };
        let had_presenter = self.has_presenter_windows();
        let already_pinned = self.presenters.keeps_main_tab();
        let (input, ordered) = (&self.input, &self.ordered_tx);
        let handle = self.presenter_windows.open(
            &mut self.presenters,
            scope,
            identity,
            self.displayed.snapshot(),
            cx,
            |token, cx| {
                let handle = PresenterWindow::open(owner, owner_window, token, appearance, placement, cx)
                    .inspect_err(|error| crate::window_open::log_failure("the presenter window", error))
                    .ok()?;
                // Retire the old route before the successful loan becomes visible.
                if !had_presenter {
                    if let Some(input) = input {
                        input.invalidate_unaddressed_keys();
                    }
                    if let Some(tx) = ordered {
                        tx.invalidate_focus_route();
                    }
                }
                Some(handle)
            },
        );
        let handle = handle?;
        if !had_presenter {
            self.reset_main_key_capture();
            self.surface.held_terminal_keys.clear();
            self.recover_switch_input(false, cx);
        }
        if !already_pinned && self.presenters.keeps_main_tab() {
            self.presenter_windows.used_close_focus = true;
            self.surface.selected_tab = self.main_tab_id().map(str::to_owned);
        }
        let _ = handle.update(cx, |presenter, window, cx| {
            if presenter.stage.is_none() {
                // The first native draw runs before the assignment commits and
                // while Workspace is still borrowed by this open.
                presenter.stage = self.park_surface(presenter.token, presenter.focus.clone(), window);
                if let Some(surface) = presenter.stage.and_then(|key| self.parked_surfaces.get_mut(&key)) {
                    surface.drop_size_hold = hold_size.then(DropSizeHold::default);
                    surface.initial_layer_pane = initial_pane.map(str::to_owned);
                }
                cx.notify();
            }
        });
        self.reconcile_size_presenters();
        cx.notify();
        Some(handle)
    }

    #[cfg(test)]
    pub(super) fn probe_presenter_open(&mut self, fail: bool) {
        self.presenter_windows.test_open = Some(tests::OpenProbe { attempts: 0, fail });
    }

    #[cfg(test)]
    pub(super) fn presenter_open_attempts(&self) -> usize {
        self.presenter_windows.test_open.as_ref().unwrap().attempts
    }

    #[cfg(test)]
    pub(crate) fn open_test_presenter(&mut self, tab: &str, cx: &mut Context<Self>) -> AnyWindowHandle {
        self.open_test_presenter_scope(Scope::Tab(tab.into()), cx)
    }

    #[cfg(test)]
    pub(super) fn open_test_presenter_scope(&mut self, scope: Scope, cx: &mut Context<Self>) -> AnyWindowHandle {
        let initial = match scope.resolve_in(self.snapshot()) {
            Some(ResolvedScope::Layer { layout, .. }) => first_leaf(layout).map(str::to_owned),
            _ => None,
        };
        self.open_presenter(
            scope,
            self.presenter_identity(),
            "Presenter — Fixture".into(),
            PresenterStart { initial_pane: initial.as_deref(), ..Default::default() },
            cx,
        )
        .expect("fixture presenter window")
        .into()
    }
}

#[cfg(test)]
mod tests;
