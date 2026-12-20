//! An addressed input event may outlive the view or window that received it.

use std::sync::Arc;

use gpui_kit::Context;

use rex_core::view::SessionView;
use tokio::sync::{mpsc, oneshot};

use crate::workspace::{
    FocusCompletion, Msg, SurfaceKey, Workspace,
    presenters::{Presenter, ResolvedScope, layer_contains},
};

pub(crate) type SurfaceSubmission = Box<dyn FnOnce(&Workspace) + Send>;

#[derive(Clone)]
pub(crate) struct SurfaceTarget {
    pub(in crate::workspace) block: String,
    pub(in crate::workspace) session: String,
    pub(in crate::workspace) connection: u64,
    surface: Presenter,
    // Main can adopt a different tab without changing attachment or presenter.
    pub(in crate::workspace) quick_tab: Option<Arc<str>>,
    incarnation: u64,
    direct: u64,
}

impl SurfaceTarget {
    pub(in crate::workspace) fn surface_key(&self) -> SurfaceKey {
        match self.surface {
            Presenter::Main => SurfaceKey::Main,
            Presenter::Window(token) => SurfaceKey::Presenter(token),
        }
    }

    pub(crate) fn matches_close_view(&self, ws: &Workspace, view: SessionView<'_>) -> bool {
        if let Some(tab) = &self.quick_tab {
            return view.session_id() == Some(&self.session)
                && view.window_of(&self.block).and_then(|window| window.id()) == Some(tab)
                && ws.presenters.presents(&ws.presenter_identity(), view, Some(tab), self.surface, &self.block);
        }
        let Presenter::Window(token) = self.surface else { return false };
        view.session_id() == Some(&self.session)
            && matches!(ws.presenters.scope(token).and_then(|scope| scope.resolve_in(view)),
                Some(ResolvedScope::Layer { layout, .. }) if layer_contains(layout, &self.block))
    }

    pub(crate) async fn submit<T: Send + 'static>(
        self,
        messages: &mpsc::UnboundedSender<Msg>,
        request: impl FnOnce(&Workspace, &Self) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        self.submit_checked(messages, Self::is_current, request).await
    }

    pub(in crate::workspace) async fn submit_directional_focus<T: Send + 'static>(
        self,
        messages: &mpsc::UnboundedSender<Msg>,
        request: impl FnOnce() -> Option<T> + Send + 'static,
    ) -> Option<T> {
        self.submit_checked(messages, Self::is_directional_target, |_, _| request()).await
    }

    async fn submit_checked<T: Send + 'static>(
        self,
        messages: &mpsc::UnboundedSender<Msg>,
        check: fn(&Self, &Workspace) -> bool,
        request: impl FnOnce(&Workspace, &Self) -> Option<T> + Send + 'static,
    ) -> Option<T> {
        let (reply, response) = oneshot::channel();
        // Check and submit on the thread that admits the view so a move or retirement cannot intervene.
        messages
            .send(Msg::SubmitSurface(Box::new(move |ws| {
                if !reply.is_closed()
                    && check(&self, ws)
                    && let Some(answer) = request(ws, &self)
                {
                    let _ = reply.send(answer);
                }
            })))
            .ok()?;
        response.await.ok()
    }

    pub(in crate::workspace) async fn submit_binding<T: Send + 'static>(
        self,
        messages: &mpsc::UnboundedSender<Msg>,
        focus: &FocusCompletion,
        request: impl FnOnce() -> Option<T> + Send + 'static,
    ) -> Option<T> {
        // This binding owns a pending focus receipt until its effects are observed.
        // Don't mistake that receipt for a competing change of focus.
        let own = focus.reply.subscribe();
        self.submit(messages, move |ws, target| {
            let tab = target.quick_tab.as_deref()?;
            if !ws.server_stage_focus_matches(tab, &target.block)
                || ws.pending_pane_focus().is_some_and(|pending| !pending.revision.same_channel(&own))
                || ws.binding_below_directional_floor(target.surface_key())
            {
                return None;
            }
            request()
        })
        .await
    }

    pub(in crate::workspace) fn is_current(&self, ws: &Workspace) -> bool {
        self.is_on_current_tab(ws) && ws.surface_presents(self.surface, &self.block)
    }

    fn is_directional_target(&self, ws: &Workspace) -> bool {
        self.is_on_current_tab(ws) && ws.directional_blocks().get(self.block.as_str()) == Some(&self.surface)
    }

    fn is_on_current_tab(&self, ws: &Workspace) -> bool {
        self.is_live(ws) && self.quick_tab.as_deref().is_none_or(|tab| ws.main_tab_id() == Some(tab))
    }

    pub(in crate::workspace) fn can_release(&self, ws: &Workspace) -> bool {
        match self.surface {
            Presenter::Main => self.is_current(ws) || (!ws.has_presenter_windows() && self.is_live(ws)),
            // A queued blur release can run just after Restore removes the surface.
            // It pairs with a press already sent to this exact address.
            Presenter::Window(_) => self.is_live(ws),
        }
    }

    pub(in crate::workspace) fn same_attachment(&self, ws: &Workspace) -> bool {
        self.incarnation == ws.incarnation() && self.session == ws.shown_id() && !ws.was_destroyed()
    }

    pub(in crate::workspace) fn can_recover_mouse(&self, ws: &Workspace, connection: u64) -> bool {
        self.same_attachment(ws)
            && ws.installed_control().is_some_and(|ctl| ctl.same_client_on_connection(self.connection, connection))
            && ws.surface_target(self.surface, &self.block).is_some()
    }

    fn is_live(&self, ws: &Workspace) -> bool {
        self.same_connection(ws) && !ws.pane_is_closed(&self.block) && ws.snapshot().block(&self.block).is_some()
    }

    /// The attachment and connection that took this address, whether or not the pane is still there.
    pub(in crate::workspace) fn same_connection(&self, ws: &Workspace) -> bool {
        self.same_attachment(ws)
            && self.connection == ws.accepted_epoch()
            && self.direct == ws.last_direct_epoch()
            && self.connection == self.direct
            && ws.current_control(self.connection)
    }
}

impl SurfaceKey {
    fn presenter(self) -> Presenter {
        match self {
            Self::Main => Presenter::Main,
            Self::Presenter(token) => Presenter::Window(token),
        }
    }
}

impl Workspace {
    pub(crate) fn has_presenter_windows(&self) -> bool {
        // Admission retires the loan before GPUI closes the native window.
        self.presenters.has_assignments()
    }

    pub(in crate::workspace) fn keeps_main_tab(&self) -> bool {
        self.role == crate::workspace::WorkspaceRole::Quick || self.presenters.keeps_main_tab()
    }

    pub(crate) fn main_stage_requires_address(&self) -> bool {
        self.keeps_main_tab() || self.post_restore.is_some()
    }

    pub(in crate::workspace) fn surface_presents(&self, surface: Presenter, block: &str) -> bool {
        let view = self.snapshot();
        let main = match surface {
            Presenter::Main => self.main_tab_id(),
            Presenter::Window(_) => None,
        };
        self.presenters.presents(&self.presenter_identity(), view, main, surface, block)
    }

    pub(in crate::workspace) fn directional_blocks(&self) -> std::collections::HashMap<&str, Presenter> {
        self.presenters.directional_blocks(&self.presenter_identity(), self.snapshot(), self.main_tab_id())
    }

    pub(in crate::workspace) fn surface_target(&self, surface: Presenter, block: &str) -> Option<SurfaceTarget> {
        self.is_terminal_block(block).then(|| self.presented_block_target(surface, block)).flatten()
    }

    pub(in crate::workspace) fn quick_pane_target(&self, block: &str) -> Option<SurfaceTarget> {
        debug_assert!(self.is_quick_terminal());
        self.presented_block_target(Presenter::Main, block)
    }

    pub(in crate::workspace) fn presented_block_target(
        &self,
        surface: Presenter,
        block: &str,
    ) -> Option<SurfaceTarget> {
        let target = self.block_target(surface, block)?;
        target.is_current(self).then_some(target)
    }

    pub(in crate::workspace) fn directional_block_target(
        &self,
        surface: Presenter,
        block: &str,
    ) -> Option<SurfaceTarget> {
        let target = self.block_target(surface, block)?;
        target.is_directional_target(self).then_some(target)
    }

    fn block_target(&self, surface: Presenter, block: &str) -> Option<SurfaceTarget> {
        Some(SurfaceTarget {
            block: block.into(),
            session: self.shown_id().into(),
            connection: self.accepted_epoch(),
            surface,
            quick_tab: if self.is_quick_terminal() { Some(self.main_tab_id()?.into()) } else { None },
            incarnation: self.incarnation(),
            direct: self.last_direct_epoch(),
        })
    }

    pub(in crate::workspace) fn entered_presenter(&self) -> Presenter {
        self.surface.key.presenter()
    }

    pub(crate) fn pointer_pane_current(&self, block: &str) -> bool {
        self.pointer_pane_current_on(self.surface.key, block)
    }

    pub(in crate::workspace) fn pointer_pane_current_on(&self, key: SurfaceKey, block: &str) -> bool {
        self.has_surface(key)
            && (key == SurfaceKey::Main && !self.main_stage_requires_address()
                || self.post_restore.is_none() && self.presented_block_target(key.presenter(), block).is_some())
    }

    pub(in crate::workspace) fn main_pane_is_lent(&self, block: &str) -> bool {
        if self.has_presenter_windows() {
            let view = self.snapshot();
            return matches!(
                self.presenters.presented_blocks(&self.presenter_identity(), view, self.main_tab_id()).get(block),
                Some(Presenter::Window(_))
            );
        }
        let _ = block;
        false
    }

    pub(in crate::workspace) fn main_surface_target(&mut self, cx: &mut Context<Self>) -> Option<SurfaceTarget> {
        if self.focused_input_pane().is_some_and(|block| self.main_pane_is_lent(block)) {
            self.hint_lent_pane(cx);
            return None;
        }
        // A relative focus operation has not named a pane yet. Never fall back to server focus.
        if self.main_window_input_pending()
            || self.pending_pane_focus().is_some_and(|focus| focus.block.is_none())
            || self.focus_order.pane_input_pending(self.accepted_epoch())
        {
            return None;
        }
        self.surface_target(Presenter::Main, self.chosen_pane()?)
    }

    pub(in crate::workspace) fn hint_lent_pane(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.presenter_windows.hinted, true) {
            self.toast("This pane is in another window. Switch to that window to type or paste.", false);
            cx.notify();
        }
    }
}
