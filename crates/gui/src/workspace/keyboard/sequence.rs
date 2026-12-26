use super::{SurfaceTarget, Workspace};
use crate::workspace::presenters::Presenter;

pub(in crate::workspace) struct SequenceTarget {
    tab: Option<String>,
    pane: Option<SurfaceTarget>,
}

impl Workspace {
    fn shortcut_pane(&self) -> Option<SurfaceTarget> {
        self.presented_block_target(Presenter::Main, self.typing_pane()?)
    }

    pub(in crate::workspace) fn start_shortcut_prefix(&mut self) {
        // App commands can start even when there is no pane to type in.
        self.sequence_target =
            Some(SequenceTarget { tab: self.main_tab_id().map(str::to_owned), pane: self.shortcut_pane() });
    }

    // Check on paint as well as input so returning to a pane cannot revive its prefix.
    pub(crate) fn sync_shortcut_prefix(&mut self) -> bool {
        let Some(target) = &self.sequence_target else { return false };
        if self.key_state.pending.is_empty() && self.leader.is_none() {
            self.sequence_target = None;
            return false;
        }
        let same_pane = match &target.pane {
            Some(pane) => pane.receives_shortcut(self, self.typing_pane()),
            None => self.shortcut_pane().is_none(),
        };
        if same_pane && target.tab.as_deref() == self.main_tab_id() {
            return false;
        }
        self.clear_shortcut_prefix();
        true
    }
}
