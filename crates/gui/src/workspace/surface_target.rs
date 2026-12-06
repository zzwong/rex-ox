//! An addressed input event may outlive the view or window that received it.

use gpui_kit::Context;

use rex_core::view::SessionView;
use tokio::sync::{mpsc, oneshot};

use crate::workspace::{
    Msg, SurfaceKey, Workspace,
    presenters::{Presenter, ResolvedScope, layer_contains},
};

pub(crate) type SurfaceSubmission = Box<dyn FnOnce(&Workspace) + Send>;

#[derive(Clone)]
pub(crate) struct SurfaceTarget {
    pub(in crate::workspace) block: String,
    pub(in crate::workspace) session: String,
    pub(in crate::workspace) connection: u64,
    surface: Presenter,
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

    pub(crate) fn is_in_layer_view(&self, ws: &Workspace, view: SessionView<'_>) -> bool {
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
        let (reply, response) = oneshot::channel();
        // Check and submit on the thread that admits the view. A standalone
        // preflight would leave another gap for a move or retirement.
        messages
            .send(Msg::SubmitSurface(Box::new(move |ws| {
                if !reply.is_closed()
                    && self.is_current(ws)
                    && let Some(answer) = request(ws, &self)
                {
                    let _ = reply.send(answer);
                }
            })))
            .ok()?;
        response.await.ok()
    }

    pub(in crate::workspace) fn is_current(&self, ws: &Workspace) -> bool {
        self.is_live(ws) && ws.surface_presents(self.surface, &self.block)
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
        self.same_attachment(ws)
            && self.connection == ws.accepted_epoch()
            && self.direct == ws.last_direct_epoch()
            && self.connection == self.direct
            && ws.current_control(self.connection)
            && !ws.pane_is_closed(&self.block)
            && ws.snapshot().block(&self.block).is_some()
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

    pub(crate) fn main_stage_requires_address(&self) -> bool {
        self.has_presenter_windows() || self.post_restore.is_some()
    }

    pub(in crate::workspace) fn surface_presents(&self, surface: Presenter, block: &str) -> bool {
        let view = self.snapshot();
        let main = match surface {
            Presenter::Main => self.main_tab_id(),
            Presenter::Window(_) => None,
        };
        self.presenters.presents(&self.presenter_identity(), view, main, surface, block)
    }

    pub(in crate::workspace) fn surface_target(&self, surface: Presenter, block: &str) -> Option<SurfaceTarget> {
        self.is_terminal_block(block).then(|| self.presented_block_target(surface, block)).flatten()
    }

    pub(in crate::workspace) fn presented_block_target(
        &self,
        surface: Presenter,
        block: &str,
    ) -> Option<SurfaceTarget> {
        let target = SurfaceTarget {
            block: block.into(),
            session: self.shown_id().into(),
            connection: self.accepted_epoch(),
            surface,
            incarnation: self.incarnation(),
            direct: self.last_direct_epoch(),
        };
        target.is_current(self).then_some(target)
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
