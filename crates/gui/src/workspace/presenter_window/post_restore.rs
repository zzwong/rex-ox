//! Main's input pause after the last presenter closes, until an ordered view read shows which tab is active.

use gpui_kit::{prelude::*, *};

use crate::theme::{Theme, color};
use crate::workspace::{PresenterToken, Workspace, presenters::Token};

pub(in crate::workspace) struct PostRestore {
    token: PresenterToken,
    connection: u64,
    session: String,
    // The read is ordered after any presenter work queued before retirement.
    fence: Option<u64>,
    pub(super) read: RestoreRead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RestoreRead {
    Initial,
    Retry,
    NeedsRefresh,
    Refreshing,
}

impl Workspace {
    pub(super) fn guard_retired_stage(&mut self, retired: Option<Token>) {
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
            && self.ordered_tx.as_ref().is_some_and(|tx| {
                tx.send(crate::workspace::Ordered::PostRestoreView { token, connection, session }).is_ok()
            });
        self.post_restore.as_mut().unwrap().read = if queued { attempt } else { RestoreRead::NeedsRefresh };
    }

    pub(super) fn refresh_post_restore(&mut self, token: Token, cx: &mut Context<Self>) {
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

    pub(in crate::workspace) fn post_restore_view(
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

    pub(in crate::workspace) fn reconcile_post_restore(&mut self) {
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
}
