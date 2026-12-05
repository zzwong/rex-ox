//! An addressed input event may outlive the view or window that received it.

use gpui_kit::Context;

use crate::workspace::{Workspace, presenters::Presenter};

#[derive(Clone)]
pub(in crate::workspace) struct SurfaceTarget {
    pub(in crate::workspace) block: String,
    pub(in crate::workspace) session: String,
    pub(in crate::workspace) connection: u64,
    surface: Presenter,
    incarnation: u64,
    direct: u64,
}

impl SurfaceTarget {
    pub(in crate::workspace) fn is_current(&self, ws: &Workspace) -> bool {
        self.incarnation == ws.incarnation()
            && self.session == ws.shown_id()
            && self.connection == ws.accepted_epoch()
            && self.direct == ws.last_direct_epoch()
            && self.connection == self.direct
            && ws.current_control(self.connection)
            && !ws.was_destroyed()
            && !ws.pane_is_closed(&self.block)
            && ws.surface_presents(self.surface, &self.block)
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
        #[cfg(any(test, feature = "terminal-bench"))]
        {
            let view = self.snapshot();
            self.presenters.presents(&self.presenter_identity(), view, self.main_tab_id(), surface, block)
        }
        #[cfg(not(any(test, feature = "terminal-bench")))]
        {
            let _ = (surface, block);
            false
        }
    }

    pub(in crate::workspace) fn surface_target(&self, surface: Presenter, block: &str) -> Option<SurfaceTarget> {
        let target = SurfaceTarget {
            block: block.into(),
            session: self.shown_id().into(),
            connection: self.accepted_epoch(),
            surface,
            incarnation: self.incarnation(),
            direct: self.last_direct_epoch(),
        };
        (self.is_terminal_block(block) && target.is_current(self)).then_some(target)
    }

    pub(in crate::workspace) fn main_pane_is_lent(&self, block: &str) -> bool {
        #[cfg(any(test, feature = "terminal-bench"))]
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
        #[cfg(any(test, feature = "terminal-bench"))]
        if !std::mem::replace(&mut self.presenter_windows.hinted, true) {
            self.toast("This pane is in another window. Switch to that window to type or paste.", false);
            cx.notify();
        }
        #[cfg(not(any(test, feature = "terminal-bench")))]
        let _ = cx;
    }
}
