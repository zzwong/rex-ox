//! A selection can stop being wanted while its attach can still land on Rex.
//! Track those lifetimes independently so late opens can be reconciled.

use std::collections::HashMap;

use rex_core::control::Control;

#[derive(Debug, Default)]
pub(super) struct AttachAttempts {
    latest: u64,
    target: Option<String>,
    in_flight: bool,
    // Only the switch that was still wanted at disconnect may report failure.
    interrupted: Option<u64>,
    openings: HashMap<u64, Opening>,
}

#[derive(Debug)]
struct Opening {
    connection: u64,
    session_id: String,
    destroyed: bool,
}

pub(super) struct OpenCompletion {
    wanted: bool,
    interrupted: bool,
    destroyed: bool,
}

impl OpenCompletion {
    pub(super) fn wanted(&self) -> bool {
        self.wanted
    }

    pub(super) fn interrupted(&self) -> bool {
        self.interrupted
    }

    pub(super) fn destroyed(&self) -> bool {
        self.destroyed
    }
}

impl AttachAttempts {
    pub(super) fn selection_serial(&self) -> u64 {
        self.latest
    }

    pub(super) fn switch_pending(&self) -> bool {
        self.in_flight
    }

    pub(super) fn target(&self) -> Option<&str> {
        self.target.as_deref().filter(|_| self.in_flight)
    }

    pub(super) fn opening_for(&self, id: &str, ctl: &Control, connection: u64) -> bool {
        self.openings
            .values()
            .any(|open| open.session_id == id && ctl.same_client_on_connection(open.connection, connection))
    }

    pub(super) fn begin(&mut self, target: Option<&str>) -> u64 {
        self.interrupted = None;
        self.start(target)
    }

    // Reopening the displayed session on Back does not supersede the user's
    // last switch notice. Only a new user selection does that.
    pub(super) fn start_recovery(&mut self, shown: &str) -> u64 {
        self.start(Some(shown))
    }

    fn start(&mut self, target: Option<&str>) -> u64 {
        self.latest += 1;
        self.target = target.map(str::to_owned);
        self.in_flight = true;
        self.latest
    }

    pub(super) fn resolve_target(&mut self, seq: u64, target: &str) -> bool {
        if seq != self.latest || !self.in_flight {
            return false;
        }
        self.target = Some(target.to_owned());
        true
    }

    pub(super) fn cancel_selection(&mut self) {
        self.target = None;
        self.in_flight = false;
        self.interrupted = None;
    }

    pub(super) fn interrupt_selection(&mut self) {
        if self.in_flight {
            self.interrupted.get_or_insert(self.latest);
            self.in_flight = false;
            self.target = None;
        }
    }

    fn finish_interrupted(&mut self, seq: u64) -> bool {
        if self.interrupted != Some(seq) {
            return false;
        }
        self.interrupted = None;
        true
    }

    /// Navigation can end the selection before its attach or landing reply arrives.
    pub(super) fn finish_selection(&mut self, seq: u64) -> bool {
        if seq != self.latest || !self.in_flight {
            return false;
        }
        self.target = None;
        self.in_flight = false;
        true
    }

    pub(super) fn finish_failed_selection(&mut self, seq: u64) -> bool {
        self.finish_selection(seq) || self.finish_interrupted(seq)
    }

    pub(super) fn register_open(&mut self, seq: u64, connection: u64, session_id: &str) {
        self.openings.insert(seq, Opening { connection, session_id: session_id.to_owned(), destroyed: false });
    }

    pub(super) fn note_destroyed(&mut self, connection: u64, session_id: &str) {
        for open in self.openings.values_mut() {
            if open.connection == connection && open.session_id == session_id {
                open.destroyed = true;
            }
        }
    }

    pub(super) fn close_shown(&mut self, session_id: &str) {
        for open in self.openings.values_mut() {
            if open.session_id == session_id {
                open.destroyed = true;
            }
        }
    }

    pub(super) fn complete_open(&mut self, seq: u64) -> OpenCompletion {
        let destroyed = self.openings.remove(&seq).is_some_and(|open| open.destroyed);
        let wanted = self.finish_selection(seq);
        let interrupted = self.finish_interrupted(seq);
        OpenCompletion { wanted, interrupted, destroyed }
    }

    pub(super) fn opening_destroyed(&self, seq: u64) -> bool {
        self.openings.get(&seq).is_some_and(|open| open.destroyed)
    }

    /// A confirmed refusal or committed landing leaves no extra attach to release.
    pub(super) fn settle_navigation_open(&mut self, seq: u64) {
        self.openings.remove(&seq);
    }

    pub(super) fn release_navigation_open(&mut self, seq: u64) -> Option<String> {
        self.openings.remove(&seq).filter(|open| !open.destroyed).map(|open| open.session_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_latest_switch_is_shown_whatever_order_replies_come_in() {
        let mut s = AttachAttempts::default();
        let to_a = s.begin(Some("A"));
        let to_b = s.begin(Some("B"));
        assert_eq!(s.target(), Some("B"));
        assert!(s.finish_selection(to_b));
        assert!(!s.finish_selection(to_a), "A's reply, landing after B's, is stale");
        assert_eq!(s.target(), None);
    }

    #[test]
    fn an_older_reply_landing_first_is_dropped_and_the_latest_still_shown() {
        let mut s = AttachAttempts::default();
        let to_a = s.begin(Some("A"));
        let to_b = s.begin(Some("B"));
        assert!(!s.finish_selection(to_a));
        assert_eq!(s.target(), Some("B"), "B is still on its way");
        assert!(s.finish_selection(to_b));
    }

    #[test]
    fn switching_back_cancels_the_switch_in_flight() {
        let mut s = AttachAttempts::default();
        let to_a = s.begin(Some("A"));
        s.cancel_selection();
        assert_eq!(s.target(), None);
        assert!(!s.finish_selection(to_a));
    }

    #[test]
    fn interrupted_switch_notice_survives_recovery_but_not_a_new_user_choice() {
        for recover in [false, true] {
            for new_choice in [false, true] {
                let mut attempts = AttachAttempts::default();
                let old = attempts.begin(Some("old"));
                let wanted = attempts.begin(Some("wanted"));
                attempts.interrupt_selection();
                assert_eq!(attempts.target(), None);
                assert!(!attempts.finish_selection(old));
                assert!(!attempts.finish_interrupted(old));
                assert!(!attempts.finish_selection(wanted));
                if recover {
                    let recovery = attempts.start_recovery("shown");
                    assert_eq!(attempts.target(), Some("shown"));
                    assert!(attempts.finish_selection(recovery));
                    assert!(!attempts.finish_interrupted(recovery));
                }
                if new_choice {
                    attempts.begin(None);
                }
                assert_eq!(attempts.finish_interrupted(wanted), !new_choice);
                assert!(!attempts.finish_interrupted(wanted));
            }
        }
    }

    #[test]
    fn a_new_session_has_no_target_until_it_exists() {
        let mut s = AttachAttempts::default();
        let made = s.begin(None);
        assert_eq!(s.target(), None);
        assert!(s.resolve_target(made, "created"));
        assert_eq!(s.target(), Some("created"));
        assert!(s.finish_selection(made));
    }
}
