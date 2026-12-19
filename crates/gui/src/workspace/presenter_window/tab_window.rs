//! **Show Tab in Its Own Window** and **Restore to This Window** for a whole tab.

use gpui_kit::{prelude::*, *};

use super::{InitialPlacement, PresenterStart};
use crate::workspace::{PresenterToken, Workspace, presenters::Scope, window_state::x11::DropSizing};

impl Workspace {
    pub(crate) fn tab_to_show_in_window(&self, tab: Option<&str>) -> Result<&str, &'static str> {
        if !self.allows_quick_command(&crate::workspace::Command::ShowTabWindow(None)) {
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

    pub(in crate::workspace) fn show_tab_window(
        &mut self,
        tab: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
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

    pub(in crate::workspace) fn restore_tab_window(
        &mut self,
        tab: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let token = self.tab_window_to_restore(tab).ok_or("No tab is in its own window.")?;
        self.restore_presented_tab(token, cx);
        Ok(())
    }
}
