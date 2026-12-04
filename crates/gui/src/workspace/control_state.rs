//! Client continuity follows observed handshakes, not just the handshakes the UI accepts.

#[derive(Default)]
pub(super) struct ControlState {
    client_since: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Back {
    Skipped,
    Duplicate,
    Accepted { client_since: u64, continuous: bool },
}

impl ControlState {
    pub(super) fn install_bootstrap(&mut self, connection: u64) {
        self.client_since = connection;
    }

    pub(super) fn observe_back(
        &mut self,
        connection: u64,
        wire_resumed: bool,
        accepted: u64,
        live_epoch: impl FnOnce() -> Option<u64>,
    ) -> Back {
        // A superseded or already closed fresh handshake still changed the client.
        if !wire_resumed {
            self.client_since = connection;
        }
        let live = live_epoch();
        if accepted == connection {
            Back::Duplicate
        } else if live != Some(connection) {
            Back::Skipped
        } else {
            Back::Accepted {
                client_since: self.client_since,
                continuous: (self.client_since..connection).contains(&accepted),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Back, ControlState};

    #[test]
    fn skipped_back_does_not_hide_a_client_change() {
        for (wire_resumed, live) in [(false, Some(3)), (true, Some(3)), (false, None)] {
            let mut state = ControlState::default();
            state.install_bootstrap(1);
            assert_eq!(state.observe_back(2, wire_resumed, 1, || live), Back::Skipped);
            assert_eq!(
                state.observe_back(3, true, 1, || Some(3)),
                Back::Accepted { client_since: if wire_resumed { 1 } else { 2 }, continuous: wire_resumed }
            );
            assert_eq!(state.observe_back(3, true, 3, || Some(3)), Back::Duplicate);
        }
    }

    #[test]
    fn a_fresh_duplicate_updates_the_boundary_even_when_down() {
        let mut state = ControlState::default();
        state.install_bootstrap(1);
        assert_eq!(state.observe_back(2, false, 2, || None), Back::Duplicate);
        assert_eq!(state.observe_back(3, true, 2, || Some(3)), Back::Accepted { client_since: 2, continuous: true });
    }
}
