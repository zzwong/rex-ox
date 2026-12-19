//! Desktop windows for local presenter assignments, without a second workspace or transport.

use std::{collections::BTreeMap, ops::Range, time::Instant};

use gpui_kit::{prelude::*, *};
use rex_core::{input::PhysicalKey, view::first_leaf};

use super::{
    CloseTicket, Msg, SurfaceKey,
    drag_geometry::GeometryCapture,
    keyboard::{EmptyPreedit, TypedBy},
    presenters::{Identity, Presenter, Presenters, ResolvedScope, Scope, Token, layer_contains, visit_leaves},
    terminal_keys::{self, HeldKeys},
    window_state::x11::{self, DropSizing},
};
use super::{PresenterToken, Workspace};
use crate::keys::{self, Route};
use crate::{
    chrome,
    float_resize::{DropPane, HeaderDrag, HeaderDrop},
    header,
    split::{Float, Placement, place_stage_layer},
    stage::Metrics,
    term::TerminalSize,
    theme::{Theme, color},
};
use surface_target::SurfaceTarget;

mod commands;
#[path = "surface_target.rs"]
pub(super) mod surface_target;

pub(super) struct PostRestore {
    token: PresenterToken,
    connection: u64,
    session: String,
    // The read is ordered after any presenter work queued before retirement.
    fence: Option<u64>,
    read: RestoreRead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestoreRead {
    Initial,
    Retry,
    NeedsRefresh,
    Refreshing,
}

const MIN_WIDTH: f32 = 460.0;
const MIN_HEIGHT: f32 = chrome::TITLE_H + 60.0;

enum InitialPlacement {
    Size(Size<Pixels>),
    DropSize(Size<Pixels>),
    At(Bounds<Pixels>),
}

#[derive(Default)]
struct PresenterStart<'a> {
    placement: Option<InitialPlacement>,
    initial_pane: Option<&'a str>,
    hold_size: bool,
}

#[derive(Default)]
pub(super) struct DropSizeHold {
    misfit: Option<DropMisfit>,
}

#[derive(Clone, PartialEq)]
struct DropFitSample {
    panes: Vec<PaneFit>,
    cell: (u32, u32),
    scale: f32,
}

#[derive(Clone, PartialEq)]
struct PaneFit {
    block: String,
    available: (u16, u16),
    required: Option<(u16, u16)>,
    extent: (f32, f32),
}

struct DropMisfit {
    sample: DropFitSample,
    since: Instant,
    _wake: Task<()>,
}

struct PaneDrop<'a> {
    capture: &'a GeometryCapture,
    header: &'a HeaderDrag,
    release: Point<Pixels>,
}

impl InitialPlacement {
    fn for_drop(window: &Window, release: Point<Pixels>, size: Size<Pixels>, sizing: DropSizing, cx: &App) -> Self {
        if cx.compositor_name() == "X11" {
            // The new window starts untiled, even when the source has no shadow on its tiled edges.
            let rim = if matches!(window.window_decorations(), Decorations::Client { .. }) {
                chrome::WINDOW_SHADOW + chrome::WINDOW_BORDER
            } else {
                0.
            };
            let title = px(rim + chrome::TITLE_H / 2.);
            if let Some(bounds) = x11::drop_bounds(window, release, size, title, sizing) {
                return Self::At(bounds);
            }
        }
        if cx.compositor_name() == "Wayland" { Self::DropSize(size) } else { Self::Size(size) }
    }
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
    pub(in crate::workspace) fn settle_presenter_undo(
        &mut self,
        session: &str,
        tab: Option<&str>,
        block: Option<&str>,
    ) {
        if !self.presenter_closes.has_pending() {
            return;
        }
        let attachment = Identity::new(self.incarnation(), self.endpoint(), session);
        let endpoint = self.endpoint().to_owned();
        self.presenter_closes.settle_undo(&endpoint, session, &attachment, tab, block);
    }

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
        self.presenter_focus_order.queue(&tx, target.connection, method, payload, Some(completed), false);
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

    fn guard_retired_stage(&mut self, retired: Option<Token>) {
        let Some(token) = retired.filter(|_| !self.has_presenter_windows()) else { return };
        // Fence the attachment that lent the tab, not a replacement socket
        // that has yet to reattach. Its admitted view supersedes this fence.
        let connection = self.last_direct_epoch();
        let session = self.shown_id().to_owned();
        self.post_restore = Some(PostRestore { token, connection, session, fence: None, read: RestoreRead::Initial });
        self.reset_main_key_capture();
        self.retain_addressed_main_keys();
        self.read_post_restore(RestoreRead::Initial);
    }

    fn read_post_restore(&mut self, attempt: RestoreRead) {
        let Some(guard) = &self.post_restore else { return };
        let (token, connection, session) = (guard.token, guard.connection, guard.session.clone());
        let queued = session == self.shown_id()
            && self.current_control(connection)
            && self
                .ordered_tx
                .as_ref()
                .is_some_and(|tx| tx.send(super::Ordered::PostRestoreView { token, connection, session }).is_ok());
        self.post_restore.as_mut().unwrap().read = if queued { attempt } else { RestoreRead::NeedsRefresh };
    }

    fn refresh_post_restore(&mut self, token: Token, cx: &mut Context<Self>) {
        if self
            .post_restore
            .as_ref()
            .is_some_and(|guard| guard.token == token && guard.read == RestoreRead::NeedsRefresh)
        {
            self.read_post_restore(RestoreRead::Refreshing);
            cx.notify();
        }
    }

    pub(crate) fn post_restore_notice(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let guard = self.post_restore.as_ref().filter(|guard| guard.session == self.shown_id())?;
        let label = match guard.read {
            RestoreRead::NeedsRefresh => "Input is paused. Select Refresh to check which tab is active.",
            RestoreRead::Refreshing => "Input is paused while Rex checks the active tab.",
            _ => return None,
        };
        let token = guard.token;
        let enabled = guard.read == RestoreRead::NeedsRefresh && self.current_control(guard.connection);
        let refresh = crate::settings_window::kit::button(
            "post-restore-refresh",
            "Refresh",
            crate::settings_window::kit::ButtonStyle::Accent,
            enabled,
            theme,
            cx.listener(move |ws, _, _, cx| ws.refresh_post_restore(token, cx)),
        );
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(12.))
                .py(px(6.))
                .bg(color(theme.raised))
                .child(div().flex_1().child(label))
                .child(crate::bounds::watching(div().flex_none().child(refresh), "post-restore-refresh")),
        )
    }

    fn reset_main_key_capture(&mut self) {
        self.surface.typed_by = None;
        self.surface.marked_text = None;
        self.surface.empty_preedit = EmptyPreedit::Idle;
    }

    pub(super) fn post_restore_view(
        &mut self,
        token: Token,
        control_id: u64,
        connection: u64,
        session: String,
        view: Option<serde_json::Value>,
        cx: &mut Context<Self>,
    ) {
        if self.incarnation() != control_id || self.shown_id() != session {
            return;
        }
        let current = self.current_control(connection);
        let Some(guard) = self.post_restore.as_mut().filter(|guard| {
            guard.token == token
                && guard.connection == connection
                && guard.session == session
                && guard.read != RestoreRead::NeedsRefresh
        }) else {
            return;
        };
        // Only an ordered answer can prove the stage is past work queued before Restore.
        if let Some(view) = view.filter(|_| current) {
            guard.fence = Some(rex_core::view::SessionView::of(&view).revision());
            guard.read = RestoreRead::NeedsRefresh;
            self.apply_view(view);
            self.reconcile_post_restore();
        } else if current && guard.read == RestoreRead::Initial {
            self.read_post_restore(RestoreRead::Retry);
        } else {
            guard.read = RestoreRead::NeedsRefresh;
        }
        self.badge_front_changed(cx);
        cx.notify();
    }

    pub(super) fn reconcile_post_restore(&mut self) {
        if self.post_restore.as_ref().is_some_and(|guard| {
            let revision = self.view_floor();
            let changed_stage = guard.connection != self.last_direct_epoch() || guard.session != self.shown_id();
            (changed_stage || guard.fence.is_some_and(|fence| revision >= fence))
                && self.last_direct_epoch() == self.accepted_epoch()
                && !self.announced_after(self.shown_id(), revision)
                && matches!(
                    self.snapshot().raw().get("windows"),
                    Some(serde_json::Value::Array(_) | serde_json::Value::Null)
                )
        }) {
            self.post_restore = None;
            #[cfg(feature = "terminal-bench")]
            crate::terminal_bench::post_restore_admitted(self.main_surface().window_handle.window_id());
        }
    }

    fn reconcile_presenter_scope(&mut self) {
        if !self.keeps_main_tab() {
            self.surface.selected_tab = None;
            self.surface.main_tab_creation = None;
            self.clear_presenter_focus();
        }
    }

    pub(crate) fn presented_tab_close_pending(&self, token: PresenterToken) -> bool {
        matches!(self.presenters.scope(token), Some(Scope::Tab(tab))
            if self.presenter_closes.tab_pending(self.endpoint(), self.shown_id(), tab))
    }

    pub(crate) fn presented_tab_close_enabled(&self, token: PresenterToken) -> bool {
        matches!(self.presenters.scope(token), Some(Scope::Tab(tab))
            if !self.presented_tab_close_pending(token) && self.presented_close_connection(token, tab).is_some())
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

    pub(crate) fn presented_close_settled(&mut self, ticket: CloseTicket, cx: &mut Context<Self>) {
        if self.presenter_closes.settle(ticket) {
            cx.notify();
        }
    }

    pub(crate) fn close_presented_tab(&mut self, tab: &str, token: PresenterToken, cx: &mut Context<Self>) {
        // A close click painted for an old assignment must not close a restored tab.
        if self.main_tab_id() == Some(tab)
            && self.presented_tab(tab) == Some(token)
            && self.presented_tab_close_enabled(token)
        {
            self.close_ordered(
                "session.close_window",
                serde_json::json!({"session_id": self.shown_id(), "window_id": tab}),
            );
            cx.notify();
        }
    }

    fn presented_close_connection(&self, token: Token, tab: &str) -> Option<u64> {
        let connection = self.close_connection()?;
        let view = self.snapshot();
        (self.presenters.is_active()
            && self.last_direct_epoch() == connection
            && !self.was_destroyed()
            && self.presenter_identity().matches_view(view)
            && view.window(tab).is_some()
            && self.presented_tab(tab) == Some(token))
        .then_some(connection)
    }

    pub(super) fn queue_presented_tab_close(&mut self, session: &str, tab: &str, connection: u64) -> bool {
        if self.presenter_closes.tab_pending(self.endpoint(), session, tab) {
            return true;
        }
        let Some(token) = (session == self.shown_id()).then(|| self.presented_tab(tab)).flatten() else { return false };
        if self.presented_close_connection(token, tab) != Some(connection) {
            return true;
        }
        let ticket = self.presenter_closes.next_ticket();
        let close = crate::closing::UndoableClose::new(
            "session.close_window",
            serde_json::json!({"session_id": session, "window_id": tab}),
            connection,
            self.implicit_end.clone(),
        )
        .for_presenter(ticket);
        if self.queue_close(close) {
            let endpoint = self.endpoint().to_owned();
            self.presenter_closes.track_tab(ticket, &endpoint, session.into(), tab.into());
        }
        true
    }

    fn queue_pane_window_close(&mut self, target: SurfaceTarget) {
        let close = crate::closing::UndoableClose::new(
            "block.close",
            serde_json::json!({"session_id": target.session, "block_id": target.block}),
            target.connection,
            self.implicit_end.clone(),
        )
        .for_surface(target);
        self.queue_close(close);
    }

    fn queue_presenter_pane_close(&mut self, connection: u64, block: &str) {
        self.queue_close(crate::closing::UndoableClose::new(
            "block.close",
            serde_json::json!({"session_id": self.shown_id(), "block_id": block}),
            connection,
            self.implicit_end.clone(),
        ));
    }

    pub(crate) fn queue_close(&mut self, close: crate::closing::UndoableClose) -> bool {
        self.queue_close_batch(vec![close])
    }

    pub(crate) fn queue_bulk_close(
        &mut self,
        closes: Vec<crate::closing::UndoableClose>,
        kind: crate::closing::BulkKind,
    ) -> bool {
        if closes.is_empty() || self.ordered_tx.is_none() {
            return false;
        }
        let batch = self.bulk_batch;
        self.bulk_batch = self.bulk_batch.wrapping_add(1);
        let closes = closes.into_iter().map(|close| close.in_bulk(batch, kind)).collect();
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

    fn reconcile_presenter_closes(&mut self) {
        if self.presenter_closes.has_pending() && self.last_direct_epoch() == self.accepted_epoch() {
            let attachment = self.presenter_identity();
            let endpoint = self.endpoint().to_owned();
            self.presenter_closes.admit(&endpoint, &attachment, self.displayed.snapshot());
        }
    }

    pub(super) fn presented_pane_closed(&mut self, ticket: CloseTicket) {
        self.presenter_closes.pane_closed(ticket);
        self.reconcile_presenter_closes();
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
    pub(crate) fn tab_to_show_in_window(&self, tab: Option<&str>) -> Result<&str, &'static str> {
        if !self.allows_quick_command(&super::Command::ShowTabWindow(None)) {
            return Err("Quick Terminal keeps its tab in this window.");
        }
        let tab = tab.or_else(|| self.main_tab_id()).ok_or("Select a tab to show in its own window.")?;
        let view = self.snapshot();
        let tab = view.window(tab).and_then(|tab| tab.id()).ok_or("This tab is no longer open.")?;
        if self.presented_tab(tab).is_some() {
            return Ok(tab);
        }
        if self.presenters.tab_window(&self.presenter_identity()).is_some() {
            return Err("Restore the other tab to this window first.");
        }
        if self.presenters.lent_layer_windows(&self.presenter_identity(), view, tab).next().is_some() {
            return Err("Restore the pane to this tab first.");
        }
        if !self.presenter_open_connected() {
            return Err("Reconnect to Rex to show this tab in its own window.");
        }
        if self.presenter_open_busy() {
            return Err("Wait for the workspace to finish changing, then try again.");
        }
        Ok(tab)
    }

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

    pub(super) fn show_tab_window(&mut self, tab: Option<&str>, cx: &mut Context<Self>) -> Result<(), &'static str> {
        self.show_tab_window_at(tab, None, cx)
    }

    pub(crate) fn show_dragged_tab_window(
        &mut self,
        scope: &crate::chrome::tab_drag::Scope,
        tab: &str,
        release: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // The pressed tab, not the current selection, owns the drop. A stale
        // gesture has no effect even if a tab with the same id is visible again.
        if self.current_tab_scope(scope)
            && self.snapshot().window(tab).is_some()
            && let Err(error) = self.show_tab_window_at(Some(tab), Some((window, release)), cx)
        {
            self.toast(error, true);
        }
    }

    fn show_tab_window_at(
        &mut self,
        tab: Option<&str>,
        drop: Option<(&Window, Point<Pixels>)>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let tab = self.tab_to_show_in_window(tab)?.to_owned();
        let drop = drop.filter(|_| self.presented_tab(&tab).is_none());
        let title = format!("{} — Tab Window", self.tab_title_by_id(&tab));
        let (scope, identity) = (Scope::Tab(tab), self.presenter_identity());
        let placement = drop.map(|(window, release)| {
            let placement = InitialPlacement::for_drop(window, release, window.viewport_size(), DropSizing::Fit, cx);
            #[cfg(feature = "terminal-bench")]
            crate::terminal_bench::tab_drop_placement(match &placement {
                InitialPlacement::At(bounds) => Some(*bounds),
                InitialPlacement::Size(_) | InitialPlacement::DropSize(_) => None,
            });
            placement
        });
        self.open_presenter(scope, identity, title.into(), PresenterStart { placement, ..Default::default() }, cx)
            .map(|_| ())
            .ok_or("Couldn’t open the tab window. Try again.")
    }

    pub(crate) fn tab_window_to_restore(&self, tab: Option<&str>) -> Option<PresenterToken> {
        match tab {
            Some(tab) => self.presented_tab(tab),
            None if self.presenters.keeps_main_tab() => self.presenters.tab_window(&self.presenter_identity()),
            None => None,
        }
    }

    pub(super) fn restore_tab_window(&mut self, tab: Option<&str>, cx: &mut Context<Self>) -> Result<(), &'static str> {
        let token = self.tab_window_to_restore(tab).ok_or("No tab is in its own window.")?;
        self.restore_presented_tab(token, cx);
        Ok(())
    }

    fn presenter_window_closed(&mut self, token: Token, cx: &mut Context<Self>) -> bool {
        // The hold ends with this window, not with Main's post-Restore input
        // check. Once Main presents the pane it can size it like any inline pane.
        self.remove_surface(SurfaceKey::Presenter(token), cx);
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
    fn presenter_awaits_focus_paint(&self, token: Token) -> bool {
        let Some(Scope::Tab(tab)) = self.presenters.scope(token) else { return false };
        let Some(surface) = self.surface_for(SurfaceKey::Presenter(token)) else { return false };
        surface.presenter_pane_focus.is_none()
            && surface.stage_window.is_some()
            && !surface
                .presenter_painted_focus
                .is_visible(self.snapshot().window(tab).and_then(|w| w.focused_block_id()))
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

    #[cfg(feature = "terminal-bench")]
    pub(super) fn presenter_lab_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::terminal_bench::PresenterKey;
        let key = PresenterKey::from_event(event);
        if matches!(key, Some(PresenterKey::OpenInactive)) {
            if self.was_destroyed()
                || !self.current_control(self.accepted_epoch())
                || !self.presenters.is_active()
                || self.is_switching()
            {
                return false;
            }
            let Some(main) = self.main_tab_id() else { return false };
            let view = self.snapshot();
            let identity = self.presenter_identity();
            if !identity.matches_view(view) {
                return false;
            }
            let tab = {
                let mut others = view.windows().filter_map(|w| w.id()).filter(|tab| *tab != main);
                others.next().filter(|_| others.next().is_none()).map(str::to_owned)
            };
            let Some(tab) = tab else { return false };
            if event.is_held {
                if self.presented_tab(&tab).is_none() {
                    return false;
                }
            } else {
                let title = format!("Presenter — {}", self.tab_title_by_id(&tab));
                if self.open_presenter(Scope::Tab(tab), identity, title.into(), PresenterStart::default(), cx).is_none()
                {
                    return false;
                }
            }
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        let layer = event.keystroke.key == "f10" && {
            // Both chords use the same opt-in as the lab's whole-tab control.
            let mut open = event.clone();
            open.keystroke.key = "f8".into();
            matches!(PresenterKey::from_event(&open), Some(PresenterKey::Open))
        };
        if key.is_none() && !layer {
            return false;
        }
        window.prevent_default();
        cx.stop_propagation();
        if event.is_held {
            return true;
        }
        if let Some(tab) = self.main_tab_id().map(str::to_owned) {
            let scope = Scope::Tab(tab.clone());
            let identity = self.presenter_identity();
            match key {
                Some(PresenterKey::Open) | None
                    if !self.was_destroyed() && self.current_control(self.accepted_epoch()) =>
                {
                    if layer {
                        let block =
                            self.snapshot().window(&tab).and_then(|tab| tab.focused_block_id()).map(str::to_owned);
                        self.show_pane_window(block.as_deref(), window, cx);
                    } else {
                        let title = format!("Presenter — {}", self.tab_title_by_id(&tab));
                        self.open_presenter(scope, identity, title.into(), PresenterStart::default(), cx);
                    }
                }
                Some(PresenterKey::Restore) => {
                    if let Some(token) = self.presented_tab(&tab) {
                        self.restore_presented_tab(token, cx);
                    }
                }
                _ => {}
            }
        }
        cx.notify();
        true
    }

    pub(crate) fn pane_window_command_block(&self) -> Option<String> {
        // Other main-window commands must not target a lent pane. This command
        // can name one so an existing window can be raised from the palette.
        self.target_block()
            .or_else(|| self.snapshot().window(self.main_tab_id()?)?.focused_block_id().map(str::to_owned))
    }

    pub(crate) fn pane_window_scope(&self, block: Option<&str>) -> Result<Scope, &'static str> {
        if !self.allows_quick_command(&super::Command::ShowPaneWindow) {
            return Err("Quick Terminal keeps its panes in this window.");
        }
        let block = block.ok_or("Choose a floating pane")?;
        let view = self.snapshot();
        let tab = view.window_of(block).and_then(|tab| tab.id()).ok_or("This pane is no longer open")?;
        let scope = self.presenters.pane_loan(&self.presenter_identity(), view, tab, block)?;
        if !self.presenter_open_connected() {
            return Err("Not connected to Rex");
        }
        // Only revisions covered by the addressed-key probe may send keys to an inactive tab.
        if !pane_window_revision(self.current_control_revision()) {
            return Err("Requires addressed keys");
        }
        if self.presenter_open_busy()
            || self.main_window_input_pending()
            || self.announced_after(self.shown_id(), self.view_floor())
        {
            return Err("Wait for Rex to update");
        }
        if self.terminals.is_suppressed(block) || !self.is_terminal_block(block) {
            return Err("Not a terminal pane");
        }
        let Scope::Layer { layer, .. } = &scope else { unreachable!("a pane loan is a layer") };
        if self.presenters.assigned(&self.presenter_identity(), &scope).is_none()
            && (self.main_tab_id() != Some(tab)
                || self.surface.placement.float_of(block).is_none_or(|float| &float.layer != layer)
                || self.painted_bounds(block).is_none_or(|bounds| bounds.is_empty()))
        {
            return Err("Show the floating pane first");
        }
        Ok(scope)
    }

    pub(crate) fn show_pane_window(&mut self, block: Option<&str>, window: &Window, cx: &mut Context<Self>) {
        if self.stage_input_in(window)
            && let Err(why) = self.open_pane_window(block, window, cx)
        {
            self.toast(why, false);
            cx.notify();
        }
    }

    pub(crate) fn show_dragged_pane_window(
        &mut self,
        capture: &GeometryCapture,
        header: &HeaderDrag,
        release: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let drop = PaneDrop { capture, header, release };
        if let Err(why) = self.open_pane_window_at(Some(&header.block), Some(drop), window, cx) {
            self.toast(why, false);
            cx.notify();
        }
    }

    pub(super) fn open_pane_window(
        &mut self,
        block: Option<&str>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        self.open_pane_window_at(block, None, window, cx)
    }

    fn open_pane_window_at(
        &mut self,
        block: Option<&str>,
        drop: Option<PaneDrop<'_>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if !self.stage_input_in(window) {
            return Err("Show the floating pane in the main window first");
        }
        let scope = self.pane_window_scope(block)?;
        let block = block.ok_or("Choose a floating pane")?;
        let identity = self.presenter_identity();
        let Some(ResolvedScope::Layer { layout, layer, .. }) = scope.resolve_in(self.snapshot()) else {
            return Err("Show the floating pane first");
        };
        let title = self.block_presentation(first_leaf(layout).unwrap_or(block)).title;
        let start = if self.presenters.assigned(&identity, &scope).is_some() {
            PresenterStart::default()
        } else if let Some(PaneDrop { capture, header, release }) = drop {
            if capture.layer() != Some(layer) {
                return Err("Show the floating pane first");
            }
            // The painted card can still be the held preview, whose drag minimum may be larger.
            let settled = header.drop.as_ref().ok_or("Wait for the floating pane to settle")?;
            let card = self.current_header_float(capture, block).ok_or("Show the floating pane first")?;
            if self.settled_float_drop(&card, block, window).as_ref() != Some(settled) {
                return Err("Wait for the floating pane to settle");
            }
            let metrics = self.surface.metrics.as_ref().expect("settled size has metrics");
            let sizing = PaneDropSizing {
                scale: window.scale_factor(),
                x11: cx.compositor_name() == "X11",
                client_frame: matches!(window.window_decorations(), Decorations::Client { .. }),
                insets: crate::stage::pane_area_insets(self.settings.toolbar_layout, self.settings.pane_style),
                header: crate::header::tiled_inset(self.settings.pane_headers),
            };
            let size = if let [pane] = settled.panes.as_slice() {
                sizing.outer_size(settled.drawn, metrics, pane.size.grid)
            } else {
                let grids = settled
                    .panes
                    .iter()
                    .map(|pane| {
                        let mirror = self.terminal_grid(&pane.block)?;
                        Some((pane.size.grid.0.max(mirror.0), pane.size.grid.1.max(mirror.1)))
                    })
                    .collect::<Option<Vec<_>>>()
                    .ok_or(DROP_SIZE_MISMATCH)?;
                sizing.split_outer_size(settled.drawn, window.viewport_size(), |area| {
                    let placed = place_stage_layer(layer, layout, area, self.gap(), &Default::default());
                    if placed.panes.len() != grids.len() {
                        return (false, false);
                    }
                    placed.panes.iter().zip(&grids).fold((true, true), |(cols, rows), ((_, rect), required)| {
                        let available = metrics.grid_for(*rect, sizing.header);
                        (cols && available.0 >= required.0, rows && available.1 >= required.1)
                    })
                })
            }
            .ok_or(DROP_SIZE_MISMATCH)?;
            PresenterStart {
                placement: Some(InitialPlacement::for_drop(window, release, size, DropSizing::Preserve, cx)),
                initial_pane: Some(block),
                hold_size: true,
            }
        } else {
            let size = self.float_presenter_size(block, window).ok_or("Show the floating pane first")?;
            PresenterStart {
                placement: Some(InitialPlacement::Size(size)),
                initial_pane: Some(block),
                hold_size: false,
            }
        };
        self.open_presenter(scope, identity, title.into(), start, cx)
            .map(|_| ())
            .ok_or("Couldn’t open a window for this pane.")
    }

    pub(crate) fn settled_float_drop(&self, card: &Float, block: &str, window: &Window) -> Option<HeaderDrop> {
        let scope = self.pane_window_scope(Some(block)).ok()?;
        let ResolvedScope::Layer { layer, layout, .. } = scope.resolve_in(self.snapshot())? else { return None };
        if layer != card.layer
            || self.geometry_previews().keys().any(|target| match target {
                crate::drag_resize::Target::Layer(id) | crate::drag_resize::Target::Split { layer: id, .. } => {
                    id == layer
                }
            })
        {
            return None;
        }
        let metrics = self.surface.metrics.as_ref()?;
        let family = self.settings.font_family.as_deref().unwrap_or(crate::stage::FONT_FAMILY);
        // A held preview stops the source's offers, so its last requests alone cannot prove stability.
        if !self.font_size.settled()
            || metrics.needs_measure(family, self.font_size.target(), &self.settings)
            || (metrics.pad_x, metrics.pad_y) != (self.settings.padding_x.into(), self.settings.padding_y.into())
        {
            return None;
        }
        let cell = metrics.device_cell(window.scale_factor());
        let mut placement = place_stage_layer(layer, layout, card.bounds, self.gap(), &Default::default());
        placement.floats.push(card.clone());
        let mut panes = Vec::new();
        let mut count = 0;
        visit_leaves(layout, &mut |block| {
            count += 1;
            if let Some(bounds) = placement.bounds_of(block) {
                let inset = header::pane_inset(&placement, block, bounds, self.settings.pane_headers);
                let size = TerminalSize { grid: metrics.grid_for(bounds, inset), cell };
                if self.terminals.has_ready_sized_mirror(block)
                    && self.terminals.size_is_settled(block, self.surface.key, size)
                {
                    panes.push(DropPane { block: block.to_owned(), bounds, size });
                }
            }
        });
        (panes.len() == count).then_some(HeaderDrop { wire: card.wire_bounds, drawn: card.bounds, panes })
    }

    fn terminal_grid(&self, block: &str) -> Option<(u16, u16)> {
        let terminal = self.terminals.get(block)?.pane.terminal()?;
        Some((terminal.cols().ok()?, terminal.rows().ok()?))
    }

    pub(crate) fn holds_drop_size(&self) -> bool {
        self.surface.drop_size_hold.is_some()
    }

    pub(crate) fn check_drop_grid_fit(
        &mut self,
        placement: &Placement,
        metrics: &Metrics,
        scale: f32,
        cx: &mut Context<Self>,
    ) {
        use super::terminal_streams::RESIZE_SETTLE;

        let key = self.surface.key;
        let sample = self.drop_misfit_sample(placement, metrics, scale);
        let Some(hold) = &mut self.surface.drop_size_hold else { return };
        let Some(sample) = sample else {
            hold.misfit = None;
            return;
        };
        let SurfaceKey::Presenter(token) = key else { unreachable!("drop size hold on Main") };
        let now = cx.background_executor().now();
        if let Some(misfit) = &hold.misfit
            && misfit.sample == sample
        {
            let since = misfit.since;
            if now.duration_since(since) >= RESIZE_SETTLE {
                let owner = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = owner.update(cx, |ws, cx| {
                        if ws.live_drop_misfit(token, &sample, since) {
                            ws.restore_presenter(token, cx);
                            ws.toast(DROP_SIZE_MISMATCH, false);
                        }
                    });
                });
            }
            return;
        }

        // A changed configure or mirror grid gets its own grace period. The
        // wake can only ask the live presenter for another layout, not restore
        // the pane based on geometry that may have changed since its last draw.
        let timer = cx.background_executor().timer(RESIZE_SETTLE);
        let expected = sample.clone();
        let wake = cx.spawn(async move |owner, cx| {
            timer.await;
            key.update(&owner, cx, |ws, cx| {
                if ws.live_drop_misfit(token, &expected, now) {
                    ws.redraw_entered_stage(cx);
                }
            });
        });
        hold.misfit = Some(DropMisfit { sample, since: now, _wake: wake });
    }

    fn drop_misfit_sample(&self, placement: &Placement, metrics: &Metrics, scale: f32) -> Option<DropFitSample> {
        if !self.presenter_open_connected() || !self.geometry_previews().is_empty() {
            return None;
        }
        let (_, layout) = self.stage_layer()?;
        let mut panes = Vec::new();
        // The actual grid can differ from the local offer. Include every leaf so a resize,
        // a peer layout change or a newly ready mirror restarts the fit grace period.
        visit_leaves(layout, &mut |block| {
            let (available, extent) = placement.bounds_of(block).map_or(((0, 0), (0., 0.)), |rect| {
                let inset = header::pane_inset(placement, block, rect, self.settings.pane_headers);
                (
                    metrics.grid_for(rect, inset),
                    ((rect.size.width.as_f32() * scale).round(), (rect.size.height.as_f32() * scale).round()),
                )
            });
            panes.push(PaneFit { block: block.to_owned(), available, required: self.terminal_grid(block), extent });
        });
        panes
            .iter()
            .any(|p| p.required.is_some_and(|grid| p.available.0 < grid.0 || p.available.1 < grid.1))
            .then(|| DropFitSample { panes, cell: metrics.device_cell(scale), scale })
    }

    fn live_drop_misfit(&self, token: Token, sample: &DropFitSample, since: Instant) -> bool {
        self.presenter_open_connected()
            && self.presenters.scope(token).and_then(|scope| scope.resolve_in(self.snapshot())).is_some()
            && self
                .surface_for(SurfaceKey::Presenter(token))
                .and_then(|surface| surface.drop_size_hold.as_ref())
                .and_then(|hold| hold.misfit.as_ref())
                .is_some_and(|misfit| &misfit.sample == sample && misfit.since == since)
    }

    pub(super) fn release_drop_size_hold(&mut self) -> bool {
        if self.surface.drop_size_hold.take().is_none() {
            return false;
        }
        // The first offer now belongs to ordinary sizing, not to the window handoff.
        if let SurfaceKey::Presenter(token) = self.surface.key
            && let Some(ResolvedScope::Layer { layout, .. }) =
                self.presenters.scope(token).and_then(|scope| scope.resolve_in(self.displayed.snapshot()))
        {
            visit_leaves(layout, &mut |block| self.terminals.finish_size_handoff(block));
        }
        true
    }

    fn float_presenter_size(&self, block: &str, window: &Window) -> Option<Size<Pixels>> {
        let float = self.surface.placement.float_of(block)?;
        let card = if self.snapshot().window_of(block)?.raw()["layers"]
            .as_array()?
            .iter()
            .any(|layer| layer["layer_id"] == float.layer && !layer["layout"]["split"].is_null())
        {
            crate::float_resize::float_drawn_bounds(float, &self.surface.painted, Point::default())
        } else {
            self.painted_bounds(block)?
        };
        if card.is_empty() {
            return None;
        }
        let insets = crate::stage::pane_area_insets(self.settings.toolbar_layout, self.settings.pane_style);
        let tiled_inset = crate::header::tiled_inset(self.settings.pane_headers);
        // The new floating window uses the same decoration mode as Main, but
        // it starts untiled even if Main is tiled. Preserve the terminal area
        // when the card header gives way to the title strip.
        let rim = if matches!(window.window_decorations(), Decorations::Client { .. }) {
            2.0 * (chrome::WINDOW_SHADOW + chrome::WINDOW_BORDER)
        } else {
            0.0
        };
        Some(size(
            px(card.size.width.as_f32().floor() + insets.left + insets.right + rim),
            px(card.size.height.as_f32().floor() - crate::header::HEADER
                + tiled_inset
                + insets.top
                + insets.bottom
                + chrome::TITLE_H
                + rim),
        ))
    }
}

const DROP_SIZE_MISMATCH: &str = "Couldn’t keep the pane’s terminal size in its own window.";

struct PaneDropSizing {
    scale: f32,
    x11: bool,
    client_frame: bool,
    insets: Edges<f32>,
    header: f32,
}

impl PaneDropSizing {
    fn snap(&self, logical: f32) -> f32 {
        (logical * self.scale - 0.5).ceil()
    }

    fn request_scale(&self) -> f32 {
        if self.x11 { self.scale } else { 1. }
    }

    fn frame(&self) -> Size<f32> {
        // GPUI snaps the shadows, border strokes and title height separately.
        let rim = if self.client_frame {
            2. * (self.snap(chrome::WINDOW_SHADOW) + self.snap(chrome::WINDOW_BORDER).max(1.))
        } else {
            0.
        };
        size(rim, rim + self.snap(chrome::TITLE_H))
    }

    fn gutters(&self) -> Size<f32> {
        size(self.insets.left + self.insets.right, self.insets.top + self.insets.bottom)
    }

    fn request_extent(&self, stage: f32, frame: f32, gutters: f32) -> f32 {
        // X11 requests device pixels; Wayland configures whole logical pixels.
        (stage + gutters + frame / self.scale) * self.request_scale()
    }

    fn stage_extent(&self, units: f32, frame: f32, gutters: f32) -> Pixels {
        let device = if self.x11 { units } else { self.snap(units) };
        px((device - frame) / self.scale - gutters)
    }

    fn outer_size(&self, card: Bounds<Pixels>, metrics: &Metrics, grid: (u16, u16)) -> Option<Size<Pixels>> {
        let frame = self.frame();
        let gutters = self.gutters();
        let candidates = |pane, frame, gutters| {
            let desired = self.request_extent(pane, frame, gutters);
            [desired.round(), if desired.round() > desired { desired.floor() } else { desired.ceil() }]
        };
        let widths = candidates(card.size.width.as_f32(), frame.width, gutters.width);
        let heights =
            candidates(card.size.height.as_f32() - header::HEADER + self.header, frame.height, gutters.height);
        for width in widths {
            for height in heights {
                let rect = Bounds::new(
                    Point::default(),
                    size(
                        self.stage_extent(width, frame.width, gutters.width),
                        self.stage_extent(height, frame.height, gutters.height),
                    ),
                );
                if metrics.grid_for(rect, self.header) == grid {
                    return Some(size(px(width / self.request_scale()), px(height / self.request_scale())));
                }
            }
        }
        None
    }

    fn split_outer_size(
        &self,
        card: Bounds<Pixels>,
        viewport: Size<Pixels>,
        fit: impl Fn(Bounds<Pixels>) -> (bool, bool),
    ) -> Option<Size<Pixels>> {
        let frame = self.frame();
        let gutters = self.gutters();
        let scale = self.request_scale();
        let fits = |w, h| fit(Bounds::new(Point::default(), size(w, h)));
        let find = |source: Pixels, frame, gutters, limit: Pixels, fits: &dyn Fn(Pixels) -> bool| {
            let desired = self.request_extent(source.as_f32(), frame, gutters);
            let (lower, upper) = (desired.floor() as u32, desired.ceil() as u32);
            let nearest = desired.round() as u32;
            let adjacent = if nearest == lower { upper } else { lower };
            let limit = (limit.as_f32() * scale).floor() as u32;
            // A rounded divider can move a whole logical pixel while the window grows by
            // less. Check both bracketing requests, then each wider native extent up to Main's size.
            [nearest, adjacent]
                .into_iter()
                .chain(upper.saturating_add(1)..=limit)
                .find(|&units| fits(self.stage_extent(units as f32, frame, gutters)))
        };
        // Splits partition the axes independently. Use the source for the other axis so
        // a missing leaf from a rounded extent on that axis can't hide a fitting width or height.
        let width =
            find(card.size.width, frame.width, gutters.width, viewport.width, &|w| fits(w, card.size.height).0)?;
        let height =
            find(card.size.height, frame.height, gutters.height, viewport.height, &|h| fits(card.size.width, h).1)?;
        (fits(
            self.stage_extent(width as f32, frame.width, gutters.width),
            self.stage_extent(height as f32, frame.height, gutters.height),
        ) == (true, true))
            .then(|| size(px(width as f32 / scale), px(height as f32 / scale)))
    }
}

fn pane_window_revision(revision: Option<u64>) -> bool {
    matches!(revision, Some(20 | 24 | 30..=55))
}

struct PresenterAppearance {
    title: SharedString,
    theme: Theme,
    compact_restore: bool,
    edges: [f32; 2],
}

pub(super) struct PresenterWindow {
    owner: WeakEntity<Workspace>,
    token: Token,
    title: SharedString,
    theme: Theme,
    compact_restore: bool,
    /// Where the title strip's window controls sit, from the owner's pane
    /// style; kept from its last frame while the owner can't be read.
    edges: [f32; 2],
    focus: FocusHandle,
    suspended: bool,
    stage: Option<SurfaceKey>,
    held: HeldKeys,
    typed: Option<(Option<SurfaceTarget>, TypedBy)>,
    composition: Option<Option<SurfaceTarget>>,
    marked: Option<String>,
    empty_preedit: EmptyPreedit,
    shortcuts: commands::Shortcuts,
    _closed: Subscription,
}

impl PresenterWindow {
    fn window_size_intent(window: &mut Window, cx: &mut App) {
        if let Some(presenter) = window.root::<Self>().flatten() {
            let presenter = presenter.read(cx);
            if let Some(key) = presenter.stage {
                key.update(&presenter.owner.clone(), cx, |ws, cx| {
                    if ws.release_drop_size_hold() {
                        ws.redraw_entered_stage(cx);
                    }
                });
            }
        }
    }

    fn open(
        owner: WeakEntity<Workspace>,
        owner_window: AnyWindowHandle,
        token: Token,
        appearance: PresenterAppearance,
        placement: Option<InitialPlacement>,
        cx: &mut App,
    ) -> anyhow::Result<WindowHandle<Self>> {
        let PresenterAppearance { title, theme, compact_restore, edges } = appearance;
        let shadow = if cx.compositor_name() == "X11" { px(2.0 * chrome::WINDOW_SHADOW) } else { px(0.0) };
        let bounds =
            match placement.unwrap_or_else(|| InitialPlacement::Size(size(px(530.0) + shadow, px(180.0) + shadow))) {
                InitialPlacement::At(bounds) => bounds,
                // Only the drop path supplies a size without a proposed origin on Wayland.
                InitialPlacement::DropSize(size) => Bounds::new(Point::default(), size),
                InitialPlacement::Size(size) => Bounds::centered(None, size, cx),
            };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(
                bounds.size.width.min(px(MIN_WIDTH) + shadow),
                bounds.size.height.min(px(MIN_HEIGHT) + shadow),
            )),
            kind: WindowKind::Normal,
            app_id: Some(crate::DESKTOP_APP_ID.into()),
            icon: crate::icons::window_icon(cx.compositor_name()),
            window_decorations: Some(WindowDecorations::Client),
            window_background: WindowBackgroundAppearance::Transparent,
            ..gpui_kit::component::TitleBar::window_options()
        };
        cx.open_window_sync(options, |window, cx| {
            window.set_window_title(&title);
            window.set_rem_size(px(14.0));
            chrome::watch_window_buttons(window);
            crate::activation::watch_presenter(window, owner_window, cx);
            let presenter = cx.new(|cx| {
                let id = window.window_handle().window_id();
                let closed_owner = owner.clone();
                let closed = cx.on_window_closed(move |cx, closed| {
                    if id == closed {
                        crate::bounds::close_window(id.as_u64());
                        let owner = closed_owner.clone();
                        // Retirement can close this window from inside an update of the workspace.
                        cx.defer(move |cx| {
                            let _ = owner.update(cx, |ws, cx| ws.presenter_window_closed(token, cx));
                        });
                    }
                });
                cx.on_release(|this: &mut Self, cx| {
                    let held = std::mem::take(&mut this.held);
                    let owner = this.owner.clone();
                    // Retirement may remove the native window while Workspace
                    // is borrowed. Pair its accepted presses after that update.
                    cx.defer(move |cx| {
                        if let Some(owner) = owner.upgrade() {
                            for (_, key) in held {
                                key.release_surface(owner.read(cx), Modifiers::default());
                            }
                        }
                    });
                })
                .detach();
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
                    if let Some(key) = this.stage {
                        key.update(&this.owner, cx, |ws, cx| ws.observe_window_viewport(window, cx));
                    }
                })
                .detach();
                cx.observe_window_visibility(window, |this: &mut Self, _, _, cx| {
                    if let Some(key) = this.stage {
                        let owner = this.owner.clone();
                        cx.defer(move |cx| {
                            key.update(&owner, cx, |ws, _| ws.reset_cursor_blink_at(Instant::now()));
                        });
                        cx.notify();
                    }
                })
                .detach();
                cx.observe_window_activation(window, move |this: &mut Self, window, cx| {
                    crate::activation::focus_changed(window, cx);
                    let active = window.is_window_active();
                    let held = if active {
                        HeldKeys::new()
                    } else {
                        let held = std::mem::take(&mut this.held);
                        this.clear_input();
                        held
                    };
                    let owner = this.owner.clone();
                    cx.defer(move |cx| {
                        let _ = owner.update(cx, |ws, cx| {
                            for (_, key) in held {
                                key.release_surface(ws, Modifiers::default());
                            }
                            if ws
                                .with_surface(SurfaceKey::Presenter(token), |ws| {
                                    ws.surface.window_active = active;
                                    ws.reset_cursor_blink_at(Instant::now());
                                    if !active {
                                        ws.surface.link_ctrl = false;
                                        ws.cancel_geometry_capture();
                                    }
                                })
                                .is_some()
                            {
                                ws.badge_front_changed(cx);
                                ws.redraw_entered_stage(cx);
                            }
                        });
                    });
                    cx.notify();
                })
                .detach();
                Self {
                    owner,
                    token,
                    title,
                    theme,
                    compact_restore,
                    edges,
                    focus,
                    suspended: false,
                    stage: None,
                    held: HeldKeys::new(),
                    typed: None,
                    composition: None,
                    marked: None,
                    empty_preedit: EmptyPreedit::Idle,
                    shortcuts: commands::Shortcuts::default(),
                    _closed: closed,
                }
            });
            let weak = presenter.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(owner) = this.owner.upgrade() {
                        this.release_held_keys(owner.read(cx));
                    }
                });
                true
            });
            presenter
        })
    }

    fn clear_input(&mut self) {
        self.held.clear();
        self.typed = None;
        self.composition = None;
        self.marked = None;
        self.empty_preedit = EmptyPreedit::Idle;
        self.shortcuts = commands::Shortcuts::default();
    }

    pub(super) fn input_target(&self, cx: &App) -> Option<SurfaceTarget> {
        let owner = self.owner.upgrade()?;
        let ws = owner.read(cx);
        if ws.presenter_awaits_focus_paint(self.token) {
            return None;
        }
        ws.presenter_command_target(self.token)
    }

    fn capture_input_target(&self, cx: &mut Context<Self>) -> Option<SurfaceTarget> {
        let target = self.input_target(cx);
        if target.is_none() {
            let _ = self.owner.update(cx, |ws, cx| ws.reject_unpainted_presenter_input(self.token, cx));
        }
        target
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !window.is_window_active() {
            return;
        }
        #[cfg(feature = "terminal-bench")]
        if matches!(
            crate::terminal_bench::PresenterKey::from_event(event),
            Some(crate::terminal_bench::PresenterKey::Restore)
        ) {
            window.prevent_default();
            cx.stop_propagation();
            if !event.is_held {
                self.restore(window, cx);
            }
            return;
        }
        let k = &event.keystroke;
        self.typed = None;
        let composing = self.empty_preedit.owns_key(k, self.marked.is_some());
        if !composing && self.shortcut(event, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if !self.focus.is_focused(window) {
            return;
        }
        let target = self.capture_input_target(cx);
        if composing && self.composition.is_none() {
            self.composition = Some(target.clone());
        } else if !composing {
            self.composition = None;
        }
        let physical = keys::current_physical();
        let position = terminal_keys::down_code().map(|code| PhysicalKey { code, pair_release: !event.is_held });
        match keys::route_key_down(event, physical, None) {
            Route::LiteralText(key) => {
                self.marked = None;
                self.empty_preedit = EmptyPreedit::Idle;
                let target = self.composition.take().unwrap_or(target);
                let _ = self.owner.update(cx, |ws, cx| {
                    ws.send_surface_key(&mut self.held, target, key, &[], None, cx);
                });
                window.prevent_default();
                cx.stop_propagation();
            }
            _ if composing => {}
            Route::Key(key) => {
                let _ = self.owner.update(cx, |ws, cx| {
                    ws.send_surface_key(&mut self.held, target, key, &[], position, cx);
                });
                window.prevent_default();
                cx.stop_propagation();
            }
            Route::Text => {
                let mut by = TypedBy::new(physical, event.is_held);
                by.set_physical_commit(event, position);
                self.typed = Some((target, by));
            }
            Route::Ignore => {}
        }
    }

    fn key_up(&mut self, _: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some((code, mods)) = terminal_keys::up_info()
            && let Some(held) = self.held.remove(&code)
            && let Some(owner) = self.owner.upgrade()
        {
            held.release_surface(owner.read(cx), mods);
        }
    }

    fn label(&self) -> SharedString {
        if self.suspended { format!("{} — Reconnecting…", self.title).into() } else { self.title.clone() }
    }

    fn release_held_keys(&mut self, ws: &Workspace) {
        for (_, held) in std::mem::take(&mut self.held) {
            held.release_surface(ws, Modifiers::default());
        }
    }

    pub(super) fn restore(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(owner) = self.owner.upgrade() {
            let target = owner.update(cx, |ws, cx| {
                self.release_held_keys(ws);
                ws.presenter_window_closed(self.token, cx).then_some(ws.surface.window_handle)
            });
            if let Some(target) = target {
                let _ = target.update(cx, |_, window, cx| super::raise_window(window, None, cx));
            }
        }
        window.remove_window();
    }
}

impl Render for PresenterWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let decorations = window.window_decorations();
        let radii = chrome::frame_corner_radii(decorations);
        let mut stage = div().relative().flex_1().w_full().min_h_0();
        if !self.suspended
            && let Some(key) = self.stage
            && let Some(owner) = self.owner.upgrade()
        {
            let (overlays, edges) = owner.update(cx, |ws, cx| {
                let edges = chrome::stage_edges(ws.settings.pane_style);
                let overlays = ws.with_surface_in(key, window, |ws, window| ws.presenter_overlays(window, cx));
                (overlays.unwrap_or_default(), edges)
            });
            self.edges = edges;
            stage = stage.child(crate::stage::stage_for_surface(owner, key, false)).children(overlays);
        }
        let theme = &self.theme;
        let bar = chrome::presenter_title_strip(
            self.label(),
            theme,
            window,
            cx,
            chrome::PresenterStrip { compact_restore: self.compact_restore, edges: self.edges },
            Self::window_size_intent,
            cx.listener(|this, _, window, cx| this.restore(window, cx)),
        );
        let content = div()
            .id("presenter")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .rounded_tl(radii.top_left)
            .rounded_tr(radii.top_right)
            .rounded_bl(radii.bottom_left)
            .rounded_br(radii.bottom_right)
            .overflow_hidden()
            .bg(color(theme.bg))
            .text_color(color(theme.text))
            .key_context("RawTab")
            .on_key_down(cx.listener(Self::key_down))
            .capture_key_up(cx.listener(Self::key_up))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, _, cx| {
                if let Some(key) = this.stage {
                    key.update(&this.owner, cx, |ws, cx| {
                        ws.hover_link(ws.surface.pointer, ev.modifiers.control, cx);
                    });
                }
            }))
            .child(bar)
            .child(
                stage.child(
                    canvas(|_, _, _| (), {
                        let focus = self.focus.clone();
                        let entity = cx.entity();
                        move |bounds, _, window, cx| {
                            window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                        }
                    })
                    .absolute()
                    .size_full(),
                ),
            );
        #[cfg(feature = "terminal-bench")]
        let content = content.child(
            canvas(|_, _, _| (), {
                let suspended = self.suspended;
                move |_, _, window, _| {
                    crate::terminal_bench::presenter_frame(window.window_handle().window_id(), suspended)
                }
            })
            .absolute()
            .size(px(0.0)),
        );
        chrome::window_frame_on_resize(
            crate::bounds::frames(content),
            theme,
            decorations,
            chrome::client_frame_insets(decorations),
            window,
            Some(Self::window_size_intent),
        )
    }
}

impl EntityInputHandler for PresenterWindow {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.composition = None;
        self.marked = None;
        self.typed = None;
        self.empty_preedit = EmptyPreedit::Idle;
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.typed.take();
        let composition = self.composition.take();
        self.empty_preedit =
            if self.marked.take().is_some() { EmptyPreedit::AfterVisibleCommit } else { EmptyPreedit::Idle };
        if !window.is_window_active() || !self.focus.is_focused(window) {
            return;
        }
        let (target, by) = if let Some(target) = composition {
            (target, None)
        } else if let Some((target, by)) = typed {
            (target, Some(by))
        } else {
            (self.capture_input_target(cx), None)
        };
        let physical = by.as_ref().and_then(|by| by.physical_key(text, terminal_keys::down_code()));
        let (keys, prefix) = TypedBy::commit(by, text);
        let _ = self.owner.update(cx, |ws, cx| {
            for key in keys {
                ws.send_surface_key(&mut self.held, target.clone(), key, &prefix, physical, cx);
            }
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !window.is_window_active() || !self.focus.is_focused(window) {
            return;
        }
        let has_mark = self.marked.is_some();
        self.empty_preedit.mark(has_mark, text.is_empty());
        if self.composition.is_none() && (!text.is_empty() || self.empty_preedit == EmptyPreedit::ComposingKey) {
            self.composition = Some(self.capture_input_target(cx));
        }
        self.typed = None;
        self.marked = (!text.is_empty()).then(|| text.into());
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests;
