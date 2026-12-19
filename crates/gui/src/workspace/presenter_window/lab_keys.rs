//! Lab-only chords that open and restore presenters in `terminal-bench` builds.

use gpui_kit::{prelude::*, *};

use super::PresenterStart;
use crate::workspace::{Workspace, presenters::Scope};

impl Workspace {
    pub(in crate::workspace) fn presenter_lab_key(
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
}
