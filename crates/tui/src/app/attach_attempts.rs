//! A selection can stop being wanted while its attach can still land on Rex.
//! Track those lifetimes independently so late opens can be reconciled.
//!
//! Sessions this client may still be attached to without showing them have a
//! cleanup record. Only a record whose client is still connected, through a
//! continuous resume, can release its session, and a detach whose reply never
//! came is not sent again. The root performs the inventory reads and detaches
//! that these transitions hand back, after the record already reflects them.

use std::collections::HashMap;

use anyhow::Result;
use rex_core::control::{self, Control};
use serde_json::Value;

use super::attachment::AcceptedAttachment;

#[derive(Debug, Default)]
pub(super) struct AttachAttempts {
    latest: u64,
    target: Option<String>,
    in_flight: bool,
    // Only the switch that was still wanted at disconnect may report failure.
    interrupted: Option<u64>,
    openings: HashMap<u64, Opening>,
    cleanups: HashMap<String, Cleanup>,
}

#[derive(Debug)]
struct Opening {
    connection: u64,
    session_id: String,
    destroyed: bool,
}

/// Evidence that a session may still be attached; Rex has not confirmed it.
#[derive(Debug)]
struct Cleanup {
    /// The client that attached. Only a resume of that client inherits it.
    original: u64,
    /// Fences replies to this record. A new detach replaces the record.
    seq: u64,
    /// Where the latest inventory started after the newest join evidence.
    /// A join clears it, so an older reply only leads to a new read.
    check_started_on: Option<u64>,
    /// Where an inventory read is still outstanding, so none is started twice.
    checking_on: Option<u64>,
    /// An attach whose reply never came can still join after an inventory
    /// reported the session absent.
    awaiting_join: bool,
    detach: DetachState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DetachState {
    Idle,
    Pending,
    /// Rex may still apply the detach, so it is never sent again.
    TimedOut,
}

/// An inventory read or detach that is already recorded as outstanding.
/// The root submits it on `connection` and reports the reply with `seq`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct CleanupRequest {
    connection: u64,
    seq: u64,
    session_id: String,
}

impl CleanupRequest {
    pub(super) fn connection(&self) -> u64 {
        self.connection
    }

    pub(super) fn seq(&self) -> u64 {
        self.seq
    }

    pub(super) fn session_id(&self) -> &str {
        &self.session_id
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Checked {
    Done,
    Recheck,
    Detach(CleanupRequest),
    Unconfirmed,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Detached {
    Ignored,
    Settled,
    Recheck,
    /// Unconfirmed. A timed-out detach is remembered so it is never repeated.
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum LeftShown {
    Done,
    Reconcile,
    Detach(CleanupRequest),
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

    /// A new attach would undo or race the cleanup of its session, so it
    /// replaces that record. Callers first rule out a pending or timed-out detach.
    pub(super) fn register_reattach(&mut self, seq: u64, connection: u64, session_id: &str) {
        self.cleanups.remove(session_id);
        self.register_open(seq, connection, session_id);
    }

    pub(super) fn note_destroyed(&mut self, connection: u64, session_id: &str) {
        self.cleanups.remove(session_id);
        for open in self.openings.values_mut() {
            if open.connection == connection && open.session_id == session_id {
                open.destroyed = true;
            }
        }
    }

    pub(super) fn close_shown(&mut self, session_id: &str) {
        self.cleanups.remove(session_id);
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

    pub(super) fn detach_state(&self, session_id: &str) -> Option<DetachState> {
        self.cleanups.get(session_id).map(|cleanup| cleanup.detach)
    }

    fn awaiting_join(&self, session_id: &str) -> bool {
        self.cleanups.get(session_id).is_some_and(|cleanup| cleanup.awaiting_join)
    }

    fn in_use(&self, attachment: &AcceptedAttachment, session_id: &str) -> bool {
        session_id == attachment.session()
            || self.target() == Some(session_id)
            || self.opening_for(session_id, attachment.control(), attachment.generation())
    }

    /// The shown session is in use, not an extra attachment.
    pub(super) fn showing(&mut self, session_id: &str) {
        self.cleanups.remove(session_id);
    }

    /// Records an attach that may have landed without being shown. Returns
    /// whether the records need reconciling now.
    pub(super) fn track_unshown(
        &mut self,
        attachment: &AcceptedAttachment,
        connection: u64,
        seq: u64,
        session_id: String,
        uncertain: bool,
    ) -> bool {
        let current = attachment.generation();
        // Another client's attach is not ours to release. While offline the
        // record waits for the next accepted connection to qualify it.
        if !attachment.control().same_client_on_connection(connection, current) && attachment.accepts(current) {
            return false;
        }
        let in_use = self.in_use(attachment, &session_id);
        if in_use && !uncertain {
            return false;
        }
        let cleanup = self.cleanups.entry(session_id).or_insert(Cleanup {
            original: connection,
            seq,
            check_started_on: None,
            checking_on: None,
            awaiting_join: false,
            detach: DetachState::Idle,
        });
        cleanup.awaiting_join |= uncertain;
        // An attach can complete after an earlier inventory or detach.
        // Wait for any outstanding reply, then check the new evidence.
        cleanup.check_started_on = None;
        !in_use
    }

    /// Records this client joining the session. Returns whether the records
    /// need reconciling now.
    pub(super) fn joined(&mut self, attachment: &AcceptedAttachment, connection: u64, session_id: &str) -> bool {
        if let Some(cleanup) = self.cleanups.get_mut(session_id) {
            cleanup.awaiting_join = false;
            cleanup.check_started_on = None;
            true
        } else {
            // Another open can join even after a later visit to this
            // session finished and its detach was acknowledged.
            self.track_unshown(attachment, connection, self.latest, session_id.to_owned(), false)
        }
    }

    /// Forgets records that a fresh client cannot have inherited and starts an
    /// inventory for each record whose evidence is not already being read.
    pub(super) fn reconcile(&mut self, attachment: &AcceptedAttachment) -> Vec<CleanupRequest> {
        let connection = attachment.generation();
        if !attachment.accepts(connection) {
            return Vec::new();
        }
        let ctl = attachment.control();
        if ctl.client_on_connection(connection).is_none() {
            // Without an identity, no inventory can confirm a late attach.
            return Vec::new();
        }
        let mut checks = Vec::new();
        self.cleanups.retain(|id, cleanup| {
            if !ctl.same_client_on_connection(cleanup.original, connection) {
                // Keep the record if another loss raced this check. A genuinely
                // new client cannot have inherited the attachment.
                return ctl.connection() != connection || !ctl.is_up();
            }
            if cleanup.detach != DetachState::Pending
                && cleanup.check_started_on != Some(connection)
                && cleanup.checking_on != Some(connection)
            {
                cleanup.check_started_on = Some(connection);
                cleanup.checking_on = Some(connection);
                checks.push(CleanupRequest { connection, seq: cleanup.seq, session_id: id.clone() });
            }
            true
        });
        checks
    }

    /// Applies an inventory reply. The caller has checked that `connection`
    /// is the accepted one.
    pub(super) fn checked(
        &mut self,
        attachment: &AcceptedAttachment,
        connection: u64,
        seq: u64,
        session_id: String,
        attached: Option<bool>,
    ) -> Checked {
        let in_use = self.in_use(attachment, &session_id);
        let Some(cleanup) = self.cleanups.get_mut(&session_id).filter(|cleanup| cleanup.seq == seq) else {
            return Checked::Done;
        };
        cleanup.checking_on = None;
        if in_use {
            return Checked::Done;
        }
        if cleanup.check_started_on != Some(connection) {
            return Checked::Recheck;
        }
        match attached {
            Some(false) if !cleanup.awaiting_join => {
                self.cleanups.remove(&session_id);
                Checked::Done
            }
            Some(false) => Checked::Done,
            Some(true) if cleanup.detach == DetachState::Idle => {
                Checked::Detach(self.start_detach(connection, seq, session_id))
            }
            // Keep the record so a later resume can try again.
            Some(true) | None => Checked::Unconfirmed,
        }
    }

    fn start_detach(&mut self, connection: u64, seq: u64, session_id: String) -> CleanupRequest {
        self.cleanups.insert(
            session_id.clone(),
            Cleanup {
                original: connection,
                seq,
                check_started_on: Some(connection),
                checking_on: None,
                awaiting_join: false,
                detach: DetachState::Pending,
            },
        );
        CleanupRequest { connection, seq, session_id }
    }

    /// The record a detach leaves once sent, without sending one.
    #[cfg(test)]
    pub(super) fn seed_pending_detach(&mut self, connection: u64, seq: u64, session_id: &str) {
        self.start_detach(connection, seq, session_id.to_owned());
    }

    #[cfg(test)]
    pub(super) fn has_cleanups(&self) -> bool {
        !self.cleanups.is_empty()
    }

    /// Applies a detach reply.
    pub(super) fn detached(&mut self, seq: u64, session_id: &str, result: &Result<Value>) -> Detached {
        let Some(cleanup) = self.cleanups.get_mut(session_id).filter(|cleanup| cleanup.seq == seq) else {
            return Detached::Ignored;
        };
        match result {
            Ok(_) if cleanup.check_started_on.is_none() => {
                cleanup.detach = DetachState::Idle;
                Detached::Recheck
            }
            Ok(_) => {
                self.cleanups.remove(session_id);
                Detached::Settled
            }
            Err(error) => {
                // A late detach may still take effect. A later inventory can
                // clear this record, but must never cause a retry after a timeout.
                cleanup.detach = if control::is_unanswered(error) { DetachState::TimedOut } else { DetachState::Idle };
                Detached::Failed
            }
        }
    }

    /// Releases the session a successful switch replaced. Rex doesn't cancel
    /// a pending attach when it handles a detach, so the last open reply
    /// reconciles a session that is still opening, and an uncertain join
    /// waits for evidence instead of a detach.
    pub(super) fn leave_shown(
        &mut self,
        attachment: &AcceptedAttachment,
        connection: u64,
        seq: u64,
        previous: String,
        closed: bool,
    ) -> LeftShown {
        if closed || self.opening_for(&previous, attachment.control(), attachment.generation()) {
            LeftShown::Done
        } else if self.awaiting_join(&previous) {
            if self.track_unshown(attachment, connection, seq, previous, true) {
                LeftShown::Reconcile
            } else {
                LeftShown::Done
            }
        } else {
            LeftShown::Detach(self.start_detach(connection, seq, previous))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::app::test_peer::Peer;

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

    async fn shown_s() -> (AcceptedAttachment, Peer) {
        let (listener, endpoint) = Peer::listen().await;
        let (connected, peer) = tokio::join!(Control::connect(&endpoint), Peer::accept(&listener, 27, false));
        let (ctl, _events) = connected.unwrap();
        let view = json!({"session_id":"s", "revision":1, "windows":[]});
        (AcceptedAttachment::from_attached(endpoint, ctl, "s".into(), (1, view)), peer)
    }

    fn request(connection: u64, seq: u64, session_id: &str) -> CleanupRequest {
        CleanupRequest { connection, seq, session_id: session_id.into() }
    }

    fn unanswered() -> Result<Value> {
        Err(control::Unanswered { waited: Duration::from_secs(15) }.into())
    }

    #[tokio::test]
    async fn an_absent_attach_is_rechecked_after_its_late_join_and_detached_once() {
        let (shown, _peer) = shown_s().await;
        let mut ledger = AttachAttempts::default();
        assert!(ledger.track_unshown(&shown, 1, 5, "late".into(), true));
        assert_eq!(ledger.reconcile(&shown), [request(1, 5, "late")]);
        assert_eq!(ledger.reconcile(&shown), [], "the inventory is already outstanding");
        assert_eq!(ledger.checked(&shown, 1, 5, "late".into(), Some(false)), Checked::Done);
        assert_eq!(ledger.detach_state("late"), Some(DetachState::Idle), "the attach may still join");
        assert_eq!(ledger.reconcile(&shown), []);

        assert!(ledger.joined(&shown, 1, "late"));
        assert_eq!(ledger.reconcile(&shown), [request(1, 5, "late")]);
        assert_eq!(ledger.checked(&shown, 1, 5, "late".into(), Some(true)), Checked::Detach(request(1, 5, "late")));
        assert_eq!(ledger.detach_state("late"), Some(DetachState::Pending));
        assert_eq!(ledger.reconcile(&shown), []);
        assert_eq!(ledger.detached(5, "late", &Ok(json!({}))), Detached::Settled);
        assert_eq!(ledger.detach_state("late"), None);
        shown.control().close();
    }

    #[tokio::test]
    async fn replies_for_another_record_change_nothing() {
        let (shown, _peer) = shown_s().await;
        let mut ledger = AttachAttempts::default();
        assert!(ledger.track_unshown(&shown, 1, 5, "extra".into(), false));
        assert_eq!(ledger.reconcile(&shown), [request(1, 5, "extra")]);
        assert_eq!(ledger.checked(&shown, 1, 4, "extra".into(), Some(true)), Checked::Done);
        assert_eq!(ledger.detached(4, "extra", &Ok(json!({}))), Detached::Ignored);
        assert_eq!(ledger.detached(5, "other", &unanswered()), Detached::Ignored);
        assert_eq!(ledger.detach_state("extra"), Some(DetachState::Idle));
        assert_eq!(ledger.reconcile(&shown), [], "the first inventory is still outstanding");
        assert_eq!(ledger.checked(&shown, 1, 5, "extra".into(), Some(true)), Checked::Detach(request(1, 5, "extra")));
        shown.control().close();
    }

    #[tokio::test]
    async fn an_answered_detach_after_a_new_join_rechecks_instead_of_detaching_again() {
        let (shown, _peer) = shown_s().await;
        let mut ledger = AttachAttempts::default();
        ledger.track_unshown(&shown, 1, 5, "extra".into(), false);
        ledger.reconcile(&shown);
        assert_eq!(ledger.checked(&shown, 1, 5, "extra".into(), Some(true)), Checked::Detach(request(1, 5, "extra")));
        assert!(ledger.joined(&shown, 1, "extra"));
        assert_eq!(ledger.reconcile(&shown), [], "no inventory or detach while the detach is outstanding");
        assert_eq!(ledger.detached(5, "extra", &Ok(json!({}))), Detached::Recheck);
        assert_eq!(ledger.detach_state("extra"), Some(DetachState::Idle));
        assert_eq!(ledger.reconcile(&shown), [request(1, 5, "extra")]);
        assert_eq!(ledger.checked(&shown, 1, 5, "extra".into(), Some(true)), Checked::Detach(request(1, 5, "extra")));
        assert_eq!(ledger.detached(5, "extra", &Ok(json!({}))), Detached::Settled);
        shown.control().close();
    }

    #[tokio::test]
    async fn an_inventory_started_before_a_join_is_not_evidence() {
        let (shown, _peer) = shown_s().await;
        let mut ledger = AttachAttempts::default();
        ledger.track_unshown(&shown, 1, 5, "late".into(), true);
        assert_eq!(ledger.reconcile(&shown), [request(1, 5, "late")]);
        assert!(ledger.joined(&shown, 1, "late"));
        assert_eq!(ledger.reconcile(&shown), [], "the earlier read is still outstanding");
        assert_eq!(ledger.checked(&shown, 1, 5, "late".into(), Some(false)), Checked::Recheck);
        assert_eq!(ledger.reconcile(&shown), [request(1, 5, "late")]);
        assert_eq!(ledger.checked(&shown, 1, 5, "late".into(), Some(false)), Checked::Done);
        assert_eq!(ledger.detach_state("late"), None);
        shown.control().close();
    }

    #[tokio::test]
    async fn an_unread_inventory_warns_and_waits_for_new_evidence() {
        let (shown, _peer) = shown_s().await;
        let mut ledger = AttachAttempts::default();
        ledger.track_unshown(&shown, 1, 5, "extra".into(), false);
        ledger.reconcile(&shown);
        assert_eq!(ledger.checked(&shown, 1, 5, "extra".into(), None), Checked::Unconfirmed);
        assert_eq!(ledger.detach_state("extra"), Some(DetachState::Idle));
        assert_eq!(ledger.reconcile(&shown), [], "the same connection is not read again");
        shown.control().close();
    }

    #[tokio::test]
    async fn a_timed_out_detach_is_never_sent_again() {
        let (shown, _peer) = shown_s().await;
        let mut ledger = AttachAttempts::default();
        ledger.track_unshown(&shown, 1, 5, "old".into(), false);
        ledger.reconcile(&shown);
        assert_eq!(ledger.checked(&shown, 1, 5, "old".into(), Some(true)), Checked::Detach(request(1, 5, "old")));
        assert_eq!(ledger.detached(5, "old", &unanswered()), Detached::Failed);
        assert_eq!(ledger.detach_state("old"), Some(DetachState::TimedOut));
        assert_eq!(ledger.reconcile(&shown), []);

        assert!(ledger.joined(&shown, 1, "old"));
        assert_eq!(ledger.reconcile(&shown), [request(1, 5, "old")]);
        assert_eq!(ledger.checked(&shown, 1, 5, "old".into(), Some(true)), Checked::Unconfirmed);
        assert_eq!(ledger.detach_state("old"), Some(DetachState::TimedOut));
        assert!(ledger.joined(&shown, 1, "old"));
        assert_eq!(ledger.reconcile(&shown), [request(1, 5, "old")]);
        assert_eq!(ledger.checked(&shown, 1, 5, "old".into(), Some(false)), Checked::Done);
        assert_eq!(ledger.detach_state("old"), None, "confirmed absent");
        shown.control().close();
    }

    #[tokio::test]
    async fn a_refused_detach_warns_without_blocking_a_later_detach() {
        let (shown, _peer) = shown_s().await;
        let mut ledger = AttachAttempts::default();
        ledger.track_unshown(&shown, 1, 5, "extra".into(), false);
        ledger.reconcile(&shown);
        ledger.checked(&shown, 1, 5, "extra".into(), Some(true));
        let refused = Err(anyhow::anyhow!("session.detach: refused"));
        assert_eq!(ledger.detached(5, "extra", &refused), Detached::Failed);
        assert_eq!(ledger.detach_state("extra"), Some(DetachState::Idle));
        shown.control().close();
    }

    #[tokio::test]
    async fn sessions_in_use_are_recorded_only_when_uncertain_and_never_detached() {
        let (shown, _peer) = shown_s().await;
        let mut ledger = AttachAttempts::default();
        assert!(!ledger.track_unshown(&shown, 1, 1, "s".into(), false));
        assert_eq!(ledger.detach_state("s"), None);
        let wanted = ledger.begin(Some("wanted"));
        assert!(!ledger.track_unshown(&shown, 1, wanted, "wanted".into(), false));
        ledger.register_open(wanted, 1, "wanted");
        ledger.register_open(9, 1, "opening");
        assert!(!ledger.track_unshown(&shown, 1, 9, "opening".into(), false));
        assert_eq!((ledger.detach_state("wanted"), ledger.detach_state("opening")), (None, None));

        assert!(!ledger.track_unshown(&shown, 1, 1, "s".into(), true), "recorded, but not checked yet");
        assert_eq!(ledger.detach_state("s"), Some(DetachState::Idle));
        assert!(ledger.track_unshown(&shown, 1, 2, "other".into(), false));
        let mut checks = ledger.reconcile(&shown);
        checks.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        assert_eq!(checks, [request(1, 2, "other"), request(1, 1, "s")]);
        assert_eq!(ledger.checked(&shown, 1, 1, "s".into(), Some(true)), Checked::Done);
        assert_eq!(ledger.checked(&shown, 1, 2, "other".into(), Some(true)), Checked::Detach(request(1, 2, "other")));
        shown.control().close();
    }

    #[tokio::test]
    async fn leaving_the_shown_session_detaches_it_only_when_nothing_else_may_still_attach_it() {
        let (shown, _peer) = shown_s().await;
        let mut ledger = AttachAttempts::default();
        assert_eq!(ledger.leave_shown(&shown, 1, 3, "closed".into(), true), LeftShown::Done);
        assert_eq!(ledger.detach_state("closed"), None);
        ledger.register_open(2, 1, "opening");
        assert_eq!(ledger.leave_shown(&shown, 1, 3, "opening".into(), false), LeftShown::Done);
        assert_eq!(ledger.detach_state("opening"), None);

        ledger.track_unshown(&shown, 1, 1, "joining".into(), true);
        ledger.reconcile(&shown);
        assert_eq!(ledger.leave_shown(&shown, 1, 3, "joining".into(), false), LeftShown::Reconcile);
        assert_eq!(ledger.detach_state("joining"), Some(DetachState::Idle));
        assert_eq!(ledger.reconcile(&shown), [], "the read still outstanding is from before this switch");

        assert_eq!(
            ledger.leave_shown(&shown, 1, 3, "previous".into(), false),
            LeftShown::Detach(request(1, 3, "previous"))
        );
        assert_eq!(ledger.detach_state("previous"), Some(DetachState::Pending));
        shown.control().close();
    }

    #[tokio::test]
    async fn showing_reattaching_destroying_or_closing_a_session_ends_its_cleanup() {
        let (shown, _peer) = shown_s().await;
        for end in 0..4 {
            let mut ledger = AttachAttempts::default();
            ledger.track_unshown(&shown, 1, 1, "x".into(), false);
            match end {
                0 => ledger.showing("x"),
                1 => ledger.register_reattach(2, 1, "x"),
                2 => ledger.note_destroyed(7, "x"),
                _ => ledger.close_shown("x"),
            }
            assert_eq!(ledger.detach_state("x"), None);
        }
        shown.control().close();
    }
}
