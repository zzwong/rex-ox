//! An installed subscription owns the right to deliver output for a block.
//! A transport resume (or an ended stream) does not change that identity.
//! An ended stream stays installed until a view drops the block or the
//! closed-stream repair replaces it, so a restored block isn't connected twice.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rex_core::{
    pane::Pane,
    stream::{DataMsg, QueuedData},
};
use tokio::sync::watch;

use super::pane_surface::PaneSurface;

#[derive(Default)]
pub(super) struct Terminals {
    streams: HashMap<String, TerminalStream>,
    mirrors: HashMap<String, Pane>,
    // Queued data can outlive a session, but not its host's inbox.
    next_stream: u64,
    // Attempts are per connection and terminal, not per stream or server
    // acknowledgments: a resize sent on a lost connection may never have arrived.
    requested_size: HashMap<String, SizeAttempt>,
    themed: HashSet<String>,
}

#[derive(PartialEq, Eq)]
struct SizeAttempt {
    connection: u64,
    grid: (u16, u16),
}

struct TerminalStream {
    id: u64,
    // Dropping the sole sender cancels even a backpressured subscription.
    _cancel: watch::Sender<()>,
}

impl Terminals {
    pub(super) fn pane(&self, block: &str) -> Option<&Pane> {
        self.mirrors.get(block)
    }

    pub(super) fn surface(&mut self, block: &str) -> Option<PaneSurface<'_>> {
        self.mirrors.get_mut(block).map(PaneSurface::new)
    }

    pub(super) fn accepts_data(&self, data: &QueuedData) -> bool {
        let block = match &data.message {
            DataMsg::Open { block, .. } | DataMsg::Chunk { block, .. } | DataMsg::Closed { block, .. } => block,
        };
        self.matches(block, data.generation)
    }

    /// Recheck delivery after the root's input invalidations. A chunk returns
    /// its block so the root can recheck the mouse mode after the feed.
    pub(super) fn apply_data(
        &mut self,
        data: QueuedData,
        reopen_clipboard: impl FnOnce(&str),
    ) -> Result<Option<String>> {
        if !self.accepts_data(&data) {
            return Ok(None);
        }
        match data.message {
            DataMsg::Open { block, nonce } => {
                let anchor = self.pane(&block).and_then(Pane::scroll_anchor);
                let pane = Pane::reopen(nonce, anchor)?;
                reopen_clipboard(&block);
                self.mirrors.insert(block, pane);
            }
            DataMsg::Chunk { block, bytes } => {
                if let Some(pane) = self.mirrors.get_mut(&block) {
                    pane.feed(&bytes);
                }
                return Ok(Some(block));
            }
            DataMsg::Closed { block, why } => {
                if let Some(pane) = self.mirrors.get_mut(&block) {
                    pane.error.get_or_insert(why);
                } else if let Ok(mut pane) = Pane::new(0) {
                    // A stream can end before Open; still show its reason.
                    pane.error = Some(why);
                    self.mirrors.insert(block, pane);
                }
            }
        }
        Ok(None)
    }

    pub(super) fn matches(&self, block: &str, id: u64) -> bool {
        self.streams.get(block).is_some_and(|current| current.id == id)
    }

    pub(super) fn ensure_terminal(
        &mut self,
        block: &str,
        terminal_in_view: bool,
        start: impl FnOnce(u64) -> watch::Sender<()>,
    ) {
        if !terminal_in_view || self.streams.contains_key(block) {
            return;
        }
        self.next_stream += 1;
        let id = self.next_stream;
        let cancel = start(id);
        self.streams.insert(block.to_owned(), TerminalStream { id, _cancel: cancel });
    }

    /// Recheck after the repair view was applied: it may have retired the stream.
    pub(super) fn repair_if_still_installed(
        &mut self,
        block: &str,
        id: u64,
        terminal_in_view: bool,
        start: impl FnOnce(u64) -> watch::Sender<()>,
    ) {
        if self.matches(block, id) {
            // A repair can skip the removal view. Keep the last mirror until
            // the replacement stream delivers Open.
            self.streams.remove(block);
            self.ensure_terminal(block, terminal_in_view, start);
        }
    }

    /// Records a nonempty grid for this connection before submission. An
    /// unchanged grid can still need a request when the existing sizing
    /// policy can claim the pane.
    pub(super) fn attempt_size(
        &mut self,
        connection: u64,
        block: &str,
        grid: (u16, u16),
        needs_claim: impl FnOnce() -> bool,
    ) -> bool {
        let attempt = SizeAttempt { connection, grid };
        if grid.0 == 0 || grid.1 == 0 || (self.requested_size.get(block) == Some(&attempt) && !needs_claim()) {
            return false;
        }
        self.requested_size.insert(block.to_owned(), attempt);
        true
    }

    pub(super) fn needs_theme(&self, block: &str) -> bool {
        !self.themed.contains(block)
    }

    pub(super) fn theme_attempted(&mut self, block: String) {
        self.themed.insert(block);
    }

    pub(super) fn theme_changed(&mut self) {
        self.themed.clear();
    }

    pub(super) fn fresh_client_defaults(&mut self) {
        self.requested_size.clear();
        self.theme_changed();
    }

    pub(super) fn forget(&mut self, block: &str) {
        self.mirrors.remove(block);
        self.streams.remove(block);
        self.requested_size.remove(block);
        self.themed.remove(block);
    }

    pub(super) fn retain_terminals(&mut self, terminals: &HashSet<&str>) {
        self.streams.retain(|block, _| terminals.contains(block.as_str()));
        self.mirrors.retain(|block, _| terminals.contains(block.as_str()));
        self.requested_size.retain(|block, _| terminals.contains(block.as_str()));
        self.themed.retain(|block| terminals.contains(block.as_str()));
    }

    pub(super) fn reset_session(&mut self) {
        self.stop_streams();
        self.mirrors.clear();
        self.fresh_client_defaults();
    }

    pub(super) fn stop_streams(&mut self) {
        self.streams.clear();
    }

    #[cfg(test)]
    pub(super) fn cancellation_observer(&self, block: &str) -> watch::Receiver<()> {
        self.streams[block]._cancel.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Factory(Vec<(u64, watch::Receiver<()>)>);

    impl Factory {
        fn start(&mut self) -> impl FnOnce(u64) -> watch::Sender<()> + '_ {
            |id| {
                let (sender, receiver) = watch::channel(());
                self.0.push((id, receiver));
                sender
            }
        }
    }

    #[test]
    fn size_attempt_is_scoped_to_its_connection() {
        let mut terminals = Terminals::default();
        let grid = (80, 24);
        assert!(terminals.attempt_size(1, "a", grid, || false));
        assert!(!terminals.attempt_size(1, "a", grid, || false));
        assert!(terminals.attempt_size(2, "a", grid, || false));
        assert!(!terminals.attempt_size(2, "a", grid, || false));
        assert!(terminals.attempt_size(2, "a", grid, || true));
    }

    #[test]
    fn empty_grid_does_not_replace_the_previous_size_attempt() {
        let mut terminals = Terminals::default();
        let grid = (80, 24);
        assert!(terminals.attempt_size(1, "a", grid, || false));
        for empty in [(0, 24), (80, 0)] {
            assert!(!terminals.attempt_size(1, "a", empty, || panic!("empty grid cannot claim a pane")));
        }
        assert!(!terminals.attempt_size(1, "a", grid, || false));
    }

    #[test]
    fn repair_can_only_replace_the_install_it_names() {
        let mut terminals = Terminals::default();
        let mut factory = Factory::default();
        terminals.ensure_terminal("custom", false, factory.start());
        terminals.ensure_terminal("a", true, factory.start());
        terminals.ensure_terminal("a", true, factory.start());
        terminals.ensure_terminal("b", true, factory.start());
        assert_eq!(factory.0.iter().map(|&(id, _)| id).collect::<Vec<_>>(), [1, 2]);

        terminals.retain_terminals(&HashSet::from(["a", "b"]));
        assert!(!factory.0[0].1.has_changed().unwrap());
        terminals.repair_if_still_installed("a", 1, true, factory.start());
        terminals.repair_if_still_installed("a", 1, true, factory.start());
        assert_eq!(factory.0.len(), 3);
        assert!(terminals.matches("a", 3));
        assert!(factory.0[0].1.has_changed().is_err());
        assert!(!factory.0[1].1.has_changed().unwrap());
        assert!(!factory.0[2].1.has_changed().unwrap());

        terminals.repair_if_still_installed("a", 3, false, factory.start());
        assert_eq!(factory.0.len(), 3);
        assert!(!terminals.matches("a", 3));
        assert!(factory.0[2].1.has_changed().is_err());
        assert!(!factory.0[1].1.has_changed().unwrap());
    }
}
