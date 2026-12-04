//! The installed control and the handshakes the UI has accepted on it.
//!
//! Only a Back sampled live on the installed handle can advance the accepted epoch. Client
//! continuity follows every observed handshake, including ones the UI skips, so a missed fresh
//! client still ends it.

use rex_core::control::Control;

#[derive(Default)]
pub(super) struct ControlState {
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
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Back {
    Skipped,
    Duplicate,
    Accepted { admitted: Admitted, client_since: u64, continuous: bool },
}

impl ControlState {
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
                admitted: Admitted { connection },
                client_since: self.client_since,
                continuous: (self.client_since..connection).contains(&self.accepted),
            }
        }
    }

    pub(super) fn accept_back(&mut self, admitted: Admitted) {
        self.accepted = admitted.connection;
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

    /// Accept the next socket's resumed Back without its handshake, so a fixture can move the
    /// accepted epoch past a socket that still answers. Only forward, as in production.
    #[cfg(test)]
    pub(super) fn accept_test_successor(&mut self) {
        let successor = self.accepted + 1;
        let Back::Accepted { admitted, .. } = self.classify_back(successor, true, Some(successor)) else {
            panic!("the accepted socket's successor is admitted");
        };
        self.accept_back(admitted);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Back, ControlState};
    use crate::workspace::tests::{accept_test_peer, connect_test_peer};

    /// One Back as the GUI observes it: epoch, wire `resumed`, live socket sampled, and the result
    /// as `Ok((client_since, continuous))`, `Err("skipped")` or `Err("duplicate")`.
    type Row = (u64, bool, Option<u64>, Result<(u64, bool), &'static str>);

    fn replay(rows: &[Row]) {
        let mut state = ControlState::default();
        let _ = state.begin_bootstrap(1);
        for (step, &(connection, resumed, live, expected)) in rows.iter().enumerate() {
            let seen = match state.classify_back(connection, resumed, live) {
                Back::Accepted { admitted, client_since, continuous } => {
                    state.accept_back(admitted);
                    Ok((client_since, continuous))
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
            let mut state = ControlState::default();
            let _ = state.begin_bootstrap(1);
            assert_eq!(state.classify_back(2, wire_resumed, live), Back::Skipped);
            let Back::Accepted { admitted, client_since, continuous } = state.classify_back(3, true, Some(3)) else {
                panic!("a live resumed Back is admitted");
            };
            assert_eq!((client_since, continuous), (if wire_resumed { 1 } else { 2 }, wire_resumed));
            state.accept_back(admitted);
            assert_eq!(state.classify_back(3, true, Some(3)), Back::Duplicate);
        }
    }

    #[test]
    fn a_fresh_duplicate_updates_the_boundary_even_when_down() {
        let mut state = ControlState::default();
        let _ = state.begin_bootstrap(1);
        state.accept_test_successor();
        assert_eq!(state.classify_back(2, false, None), Back::Duplicate);
        let Back::Accepted { client_since, continuous, .. } = state.classify_back(3, true, Some(3)) else {
            panic!("a live resumed Back is admitted");
        };
        assert_eq!((client_since, continuous), (2, true));
    }

    #[test]
    fn a_live_socket_is_current_only_once_its_back_is_accepted() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let (ctl, _events, peer) = rt.block_on(connect_test_peer(&listener));
        let mut state = ControlState::default();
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
        let Back::Accepted { admitted, client_since: 1, continuous: true } = state.observe_back(2, true) else {
            panic!("the installed live socket admits its Back");
        };
        assert_eq!(state.accepted_epoch(), 1, "accepting is the root's separate commit");
        state.accept_back(admitted);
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
