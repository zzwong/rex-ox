//! The installed control, the handshakes the UI has accepted on it, and the root's endpoint and
//! connection status.
//!
//! Only a Back sampled live on the installed handle can advance the accepted epoch. Client
//! continuity follows every observed handshake, including ones the UI skips, so a missed fresh
//! client still ends it. The endpoint is fixed for the root, even while offline: a change of host
//! replaces the root. The status changes only through the named transitions below.

use std::time::{Duration, Instant};

use rex_core::control::{Control, Disconnect};

use super::attach_failure::{self, StartupFailure};

/// How long the banner shows its check after a reconnect.
pub(crate) const RESTORED: Duration = Duration::from_millis(1800);

#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    Connecting,
    Up,
    /// Reconnecting, with why it dropped.
    Lost(String),
    /// Back after a drop; the indicator shows a check, then leaves.
    Restored(Instant),
    Failed(Disconnect),
    StartupFailed(attach_failure::StartupFailure),
    /// Explicitly paused by the user; holds the last session ID/label so
    /// resuming can reattach to it without restarting any server.
    Paused {
        host_name: String,
        resume_session: Option<String>,
    },
    /// Explicitly disconnected from Settings > Remote Hosts. Unlike a pause
    /// this lasts only as long as the app, and choosing the host connects to
    /// it again.
    Disconnected {
        host_name: String,
        resume_session: Option<String>,
    },
}

impl Link {
    pub(crate) fn can_reconnect_here(&self) -> bool {
        matches!(self, Self::Disconnected { .. } | Self::Failed(Disconnect::DevicePolicy))
    }
}

pub(super) struct ControlState {
    endpoint: String,
    link: Link,
    ctl: Option<Control>,
    /// Distinguishes successive installations, whose handshake epochs start over.
    incarnation: u64,
    /// The socket whose state the UI has accepted, which may no longer be up.
    accepted: u64,
    /// The first socket of the server-side client, in the order its handshakes were observed.
    client_since: u64,
}

/// A bootstrap's epochs, published before its handle is installed.
#[must_use]
pub(super) struct Bootstrap {
    incarnation: u64,
}

impl Bootstrap {
    pub(super) fn incarnation(&self) -> u64 {
        self.incarnation
    }
}

/// A Back on the installed live socket. Accepting it is a separate step because the root
/// retires input bound to the old socket first.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Admitted {
    connection: u64,
    continuous: bool,
}

/// Proof that the admitted Back has been accepted, for display work later in the same turn.
pub(super) struct AcceptedBack {
    continuous: bool,
}

impl AcceptedBack {
    pub(super) fn continuous(&self) -> bool {
        self.continuous
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Back {
    Skipped,
    Duplicate,
    Accepted { admitted: Admitted, client_since: u64 },
}

impl ControlState {
    pub(super) fn opening(endpoint: String) -> Self {
        Self { endpoint, link: Link::Connecting, ctl: None, incarnation: 0, accepted: 0, client_since: 0 }
    }

    pub(super) fn begin_bootstrap(&mut self, connection: u64) -> Bootstrap {
        self.accepted = connection;
        self.client_since = connection;
        self.incarnation += 1;
        Bootstrap { incarnation: self.incarnation }
    }

    pub(super) fn install(&mut self, bootstrap: Bootstrap, ctl: Control) {
        debug_assert_eq!(bootstrap.incarnation, self.incarnation);
        self.ctl = Some(ctl);
    }

    /// The epochs stay so that late replies still compare against this installation.
    pub(super) fn take_for_disconnect(&mut self) -> Option<Control> {
        self.ctl.take()
    }

    pub(super) fn observe_back(&mut self, connection: u64, wire_resumed: bool) -> Back {
        let live = self.ctl.as_ref().filter(|ctl| ctl.is_up()).map(Control::connection);
        self.classify_back(connection, wire_resumed, live)
    }

    fn classify_back(&mut self, connection: u64, wire_resumed: bool, live: Option<u64>) -> Back {
        // A superseded or already closed fresh handshake still changed the client.
        if !wire_resumed {
            self.client_since = connection;
        }
        if self.accepted == connection {
            Back::Duplicate
        } else if live != Some(connection) {
            Back::Skipped
        } else {
            Back::Accepted {
                admitted: Admitted { connection, continuous: (self.client_since..connection).contains(&self.accepted) },
                client_since: self.client_since,
            }
        }
    }

    pub(super) fn accept_back(&mut self, admitted: Admitted) -> AcceptedBack {
        self.accepted = admitted.connection;
        AcceptedBack { continuous: admitted.continuous }
    }

    pub(super) fn attached(&mut self) {
        self.link = Link::Up;
    }

    pub(super) fn lost(&mut self, why: String) {
        self.link = Link::Lost(why);
    }

    pub(super) fn gone(&mut self, why: Disconnect) {
        self.link = Link::Failed(why);
    }

    pub(super) fn restored_at(&mut self, at: Instant) {
        self.link = Link::Restored(at);
    }

    /// Ends the reconnected check once it has been shown for its full time. Drawing calls this,
    /// so a window that isn't drawn keeps the check until it is.
    pub(super) fn expire_restored(&mut self, now: Instant) -> bool {
        let expired = matches!(self.link, Link::Restored(at) if now.duration_since(at) > RESTORED);
        if expired {
            self.link = Link::Up;
        }
        expired
    }

    pub(super) fn startup_failed(&mut self, failure: StartupFailure) {
        self.link = Link::StartupFailed(failure);
    }

    /// Claims a retry or a reopen, before anything it triggers can see the old status.
    pub(super) fn begin_retry(&mut self) {
        self.link = Link::Connecting;
    }

    pub(super) fn pause(&mut self, host_name: String, resume_session: Option<String>) {
        self.link = Link::Paused { host_name, resume_session };
    }

    pub(super) fn disconnect_here(&mut self, host_name: String, resume_session: Option<String>) {
        self.link = Link::Disconnected { host_name, resume_session };
    }

    pub(super) fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub(super) fn status(&self) -> &Link {
        &self.link
    }

    pub(super) fn installed(&self) -> Option<&Control> {
        self.ctl.as_ref()
    }

    pub(super) fn incarnation(&self) -> u64 {
        self.incarnation
    }

    pub(super) fn accepted_epoch(&self) -> u64 {
        self.accepted
    }

    /// The accepted socket is still the installed handle's live one.
    pub(super) fn is_current(&self, connection: u64) -> bool {
        self.accepted == connection
            && self.ctl.as_ref().is_some_and(|ctl| ctl.is_up() && ctl.connection() == connection)
    }

    pub(super) fn current_revision(&self) -> Option<u64> {
        let info = self.ctl.as_ref()?.connection_info()?;
        // The supervisor can publish a new welcome before the GUI sees Back.
        self.is_current(self.accepted).then_some(info.revision)
    }

    /// Replay a successor's Back without a second socket, for fixtures testing the effects of
    /// an accepted handshake independently of transport.
    #[cfg(test)]
    pub(super) fn replay_test_back(&mut self, wire_resumed: bool) -> AcceptedBack {
        let successor = self.accepted + 1;
        let Back::Accepted { admitted, .. } = self.classify_back(successor, wire_resumed, Some(successor)) else {
            panic!("the accepted socket's successor is admitted");
        };
        self.accept_back(admitted)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Back, ControlState, Link, RESTORED};
    use crate::workspace::{
        attach_failure::{StartupFailure, Unconfirmed},
        tests::{accept_test_peer, connect_test_peer},
    };

    const ENDPOINT: &str = "unix:///lab/fixture.sock";

    enum Step {
        Attached,
        Lost,
        Restored,
        /// Draw the banner this long after the reconnect, and whether that ends the check.
        Draw(Duration, bool),
        Gone,
        StartupFailed,
        Retry,
        Pause,
        Disconnect,
        Take,
    }

    #[test]
    fn named_transitions_keep_the_endpoint_and_only_a_late_draw_ends_the_check() {
        use Step::*;

        let at = Instant::now();
        let failure = StartupFailure::unconfirmed(Unconfirmed::Create);
        let late = RESTORED + Duration::from_millis(1);
        let lost = Link::Lost("dropped".into());
        let gone = Link::Failed("closed".into());
        let paused = Link::Paused { host_name: "Lab".into(), resume_session: Some("shown".into()) };
        let disconnected = Link::Disconnected { host_name: "Lab".into(), resume_session: None };
        // Each step and the status after it.
        let rows = [
            (Attached, Link::Up),
            (Draw(late, false), Link::Up),
            (Lost, lost.clone()),
            (Draw(late, false), lost),
            (Restored, Link::Restored(at)),
            (Draw(Duration::ZERO, false), Link::Restored(at)),
            (Draw(RESTORED, false), Link::Restored(at)),
            (Draw(late, true), Link::Up),
            (Draw(late, false), Link::Up),
            (Gone, gone.clone()),
            (Draw(late, false), gone),
            (StartupFailed, Link::StartupFailed(failure.clone())),
            (Retry, Link::Connecting),
            (Pause, paused),
            (Retry, Link::Connecting),
            (Disconnect, disconnected.clone()),
            (Take, disconnected),
        ];
        let mut state = ControlState::opening(ENDPOINT.into());
        assert_eq!(state.status(), &Link::Connecting);
        for (row, (step, status)) in rows.into_iter().enumerate() {
            match step {
                Attached => state.attached(),
                Lost => state.lost("dropped".into()),
                Restored => state.restored_at(at),
                Draw(after, expires) => assert_eq!(state.expire_restored(at + after), expires, "row {row}"),
                Gone => state.gone("closed".into()),
                StartupFailed => state.startup_failed(failure.clone()),
                Retry => state.begin_retry(),
                Pause => state.pause("Lab".into(), Some("shown".into())),
                Disconnect => state.disconnect_here("Lab".into(), None),
                Take => assert!(state.take_for_disconnect().is_none()),
            }
            assert_eq!(state.status(), &status, "row {row}");
            assert_eq!(state.endpoint(), ENDPOINT, "row {row}");
        }
    }

    /// One Back as the GUI observes it: epoch, wire `resumed`, live socket sampled, and the result
    /// as `Ok((client_since, continuous))`, `Err("skipped")` or `Err("duplicate")`.
    type Row = (u64, bool, Option<u64>, Result<(u64, bool), &'static str>);

    fn replay(rows: &[Row]) {
        let mut state = ControlState::opening(ENDPOINT.into());
        let _ = state.begin_bootstrap(1);
        for (step, &(connection, resumed, live, expected)) in rows.iter().enumerate() {
            let seen = match state.classify_back(connection, resumed, live) {
                Back::Accepted { admitted, client_since } => {
                    Ok((client_since, state.accept_back(admitted).continuous()))
                }
                Back::Skipped => Err("skipped"),
                Back::Duplicate => Err("duplicate"),
            };
            assert_eq!(seen, expected, "step {step}: Back {connection} resumed={resumed} live={live:?}");
            assert_eq!(state.incarnation(), 1, "step {step}: a Back is not an installation");
        }
    }

    #[test]
    fn handshake_sequences_classify_from_the_installed_socket() {
        let start: [Row; 2] = [(2, true, Some(2), Ok((1, true))), (3, false, Some(3), Ok((3, false)))];
        for middle_resumed in [true, false] {
            let since = if middle_resumed { 3 } else { 4 };
            let rest: [Row; 5] = [
                (4, middle_resumed, Some(5), Err("skipped")),
                (5, true, Some(5), Ok((since, middle_resumed))),
                (5, true, Some(5), Err("duplicate")),
                (6, false, None, Err("skipped")),
                (6, true, Some(6), Ok((6, false))),
            ];
            replay(&[start.as_slice(), &rest].concat());
        }
        // A fresh duplicate still moves the boundary, so a later resumed Back is continuous only from it.
        replay(&[
            (2, true, Some(2), Ok((1, true))),
            (2, false, Some(2), Err("duplicate")),
            (3, true, Some(3), Ok((2, true))),
            (4, true, None, Err("skipped")),
            (4, true, Some(4), Ok((2, true))),
        ]);
    }

    #[test]
    fn skipped_back_does_not_hide_a_client_change() {
        for (wire_resumed, live) in [(false, Some(3)), (true, Some(3)), (false, None)] {
            let mut state = ControlState::opening(ENDPOINT.into());
            let _ = state.begin_bootstrap(1);
            assert_eq!(state.classify_back(2, wire_resumed, live), Back::Skipped);
            let Back::Accepted { admitted, client_since } = state.classify_back(3, true, Some(3)) else {
                panic!("a live resumed Back is admitted");
            };
            assert_eq!(
                (client_since, state.accept_back(admitted).continuous()),
                (if wire_resumed { 1 } else { 2 }, wire_resumed)
            );
            assert_eq!(state.classify_back(3, true, Some(3)), Back::Duplicate);
        }
    }

    #[test]
    fn a_fresh_duplicate_updates_the_boundary_even_when_down() {
        let mut state = ControlState::opening(ENDPOINT.into());
        let _ = state.begin_bootstrap(1);
        state.replay_test_back(true);
        assert_eq!(state.classify_back(2, false, None), Back::Duplicate);
        let Back::Accepted { client_since, admitted } = state.classify_back(3, true, Some(3)) else {
            panic!("a live resumed Back is admitted");
        };
        assert_eq!((client_since, state.accept_back(admitted).continuous()), (2, true));
    }

    #[test]
    fn a_live_socket_is_current_only_once_its_back_is_accepted() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let (ctl, _events, peer) = rt.block_on(connect_test_peer(&listener));
        let mut state = ControlState::opening(ENDPOINT.into());
        let bootstrap = state.begin_bootstrap(ctl.connection());
        assert_eq!((bootstrap.incarnation(), state.accepted_epoch()), (1, 1));
        assert!(state.installed().is_none() && !state.is_current(1), "the epochs come before the handle");
        state.install(bootstrap, ctl.clone());
        assert!(state.is_current(1));
        let welcome = ctl.connection_info().map(|info| info.revision);
        assert!(welcome.is_some() && state.current_revision() == welcome);

        drop(peer);
        let _peer = rt.block_on(async {
            let peer = accept_test_peer(&listener, true).await;
            tokio::time::timeout(Duration::from_secs(5), ctl.wait_up()).await.unwrap();
            peer
        });
        assert!(ctl.is_up() && ctl.connection() == 2);
        assert!(!state.is_current(1) && !state.is_current(2));
        assert_eq!(state.current_revision(), None, "the supervisor's welcome is not yet the UI's");
        let Back::Accepted { admitted, client_since: 1 } = state.observe_back(2, true) else {
            panic!("the installed live socket admits its Back");
        };
        assert_eq!(state.accepted_epoch(), 1, "accepting is the root's separate commit");
        assert!(state.accept_back(admitted).continuous());
        assert!(state.is_current(2) && state.current_revision() == welcome);
        assert_eq!(state.observe_back(2, true), Back::Duplicate);

        let taken = state.take_for_disconnect().expect("the installed handle");
        assert!(state.installed().is_none() && !state.is_current(2));
        assert_eq!((state.incarnation(), state.accepted_epoch()), (1, 2), "late replies still compare");
        // A replacement control numbers its first socket like the one it replaced.
        let bootstrap = state.begin_bootstrap(2);
        state.install(bootstrap, taken);
        assert_eq!((state.incarnation(), state.accepted_epoch()), (2, 2));
        assert!(state.is_current(2));
        ctl.close();
    }
}
