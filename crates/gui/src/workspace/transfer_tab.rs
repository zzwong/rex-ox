//! A tab drop onto another session on the shown connection, or a keyboard
//! move to the session before or after the shown one.

use std::sync::Arc;

use super::*;
use crate::{attention::TabTransfer, chrome::tab_drag::Scope, tab_menu::TabMoveUnavailable};

const NOT_CONFIRMED: &str = "Tab move not confirmed; check both sessions";
pub(crate) const NOT_CONNECTED: &str = "Couldn't move the tab: not connected";

/// Why a move of the active tab to a neighboring session sent nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotSent {
    Unavailable(TabMoveUnavailable),
    /// The window is switching, or its session view is older than its last confirmed move.
    NotReady,
    /// The ordered queue is closed.
    Disconnected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub(super) incarnation: u64,
    pub(super) connection: u64,
}

impl Stamp {
    fn current(self, ws: &Workspace) -> bool {
        self.incarnation == ws.incarnation() && ws.current_control(self.connection)
    }
}

#[derive(Default)]
pub(super) struct Transfers {
    pending: Option<Pending>,
    direct_reorders: Arc<()>,
}

enum Pending {
    ToSession {
        stamp: Stamp,
        source: String,
        destination: String,
        attention: Arc<TabTransfer>,
        /// The tab to show in the destination once the move is confirmed, and
        /// the scope the window must still be in for that.
        follow: Option<(String, Scope)>,
    },
    ToNewWindow(Stamp),
}

impl Transfers {
    pub(super) fn connection_lost(&mut self) {
        // A queued transfer can still report a lost reply after Link::Lost or Back.
        if matches!(self.pending, Some(Pending::ToNewWindow(_))) {
            self.pending = None;
        }
        self.direct_reorders = Arc::default();
    }

    pub(super) fn track_direct_reorder(&self) -> Arc<()> {
        self.direct_reorders.clone()
    }

    pub(super) fn start_new_window(&mut self, stamp: Stamp) {
        self.pending = Some(Pending::ToNewWindow(stamp));
    }

    pub(super) fn finish_new_window(&mut self, stamp: Stamp) {
        if matches!(self.pending, Some(Pending::ToNewWindow(pending)) if pending == stamp) {
            self.pending = None;
        }
    }
}

pub(super) struct TransferTab {
    connection: u64,
    source: String,
    tab: String,
    destination: String,
    attention: Arc<TabTransfer>,
}

pub enum Outcome {
    Moved { source_revision: u64, destination_revision: u64 },
    NotConfirmed,
    Refused(String),
}

impl TransferTab {
    pub(super) async fn run(self, ctl: &Control, replies: &mpsc::UnboundedSender<Msg>, incarnation: u64) -> bool {
        let stamp = Stamp { incarnation, connection: self.connection };
        let outcome =
            self.transfer(|connection, method, args| ctl.request_on_connection(connection, method, args)).await;
        if matches!(outcome, Outcome::Moved { .. }) {
            self.attention.commit();
        }
        let unknown = matches!(outcome, Outcome::NotConfirmed);
        let _ = replies.send(Msg::TabTransferred { stamp, outcome });
        unknown
    }

    async fn transfer<F: Future<Output = anyhow::Result<Value>>>(
        &self,
        mut call: impl FnMut(u64, &'static str, Value) -> F,
    ) -> Outcome {
        let source = match call(self.connection, "session.view", json!({"session_id": self.source})).await {
            Ok(view) => view,
            Err(error) => return Outcome::Refused(format!("Couldn't read the source session: {error:#}")),
        };
        if let Err(error) = move_tab::check_source(source, &self.source, &self.tab) {
            return failure(error);
        }
        let result = call(
            self.connection,
            "session.transfer_window",
            json!({"session_id": self.source, "window_id": self.tab, "to_session_id": self.destination, "focus": false}),
        )
        .await;
        match result {
            Ok(reply) => match (reply["revision"].as_u64(), reply["to_revision"].as_u64()) {
                (Some(source_revision), Some(destination_revision)) => {
                    Outcome::Moved { source_revision, destination_revision }
                }
                _ => Outcome::NotConfirmed,
            },
            Err(error) => failure(error),
        }
    }
}

fn failure(error: anyhow::Error) -> Outcome {
    if control::is_outcome_unknown(&error) {
        Outcome::NotConfirmed
    } else {
        Outcome::Refused(format!("Couldn't move the tab: {error:#}"))
    }
}

impl Workspace {
    pub(crate) fn tab_transfer_scope(&self) -> Option<Scope> {
        if self.is_switching()
            || self.switches.host.is_some()
            || self.was_destroyed()
            || self.shown_id().is_empty()
            || !self.current_control(self.accepted_epoch())
        {
            return None;
        }
        Some(Scope {
            host: rex_core::server::canonical_address(self.endpoint()),
            connection: self.accepted_epoch(),
            session: self.shown_id().to_owned(),
            incarnation: self.incarnation(),
            navigation: self.navigation,
        })
    }

    pub(super) fn current_tab_scope(&self, scope: &Scope) -> bool {
        self.tab_transfer_scope().as_ref() == Some(scope)
    }

    pub(crate) fn tab_transfer_pending(&self) -> bool {
        self.tab_transfers.pending.is_some()
    }

    pub(crate) fn tab_move_pending(&self) -> bool {
        self.tab_transfer_pending()
            || Arc::strong_count(&self.tab_transfers.direct_reorders) > 1
            || self.tab_reorder.any_pending()
    }

    pub(crate) fn can_transfer_tab(&self, scope: &Scope, tab: &str) -> bool {
        self.current_tab_scope(scope)
            && !self.tab_move_pending()
            && !self.older_than_tab_transfer(self.shown_id(), self.snapshot().raw())
            && self.tab_for_transfer(Some(tab)).is_ok()
    }

    pub(crate) fn transfer_tab_to_session(
        &mut self,
        scope: Scope,
        tab: String,
        destination: String,
        cx: &mut Context<Self>,
    ) {
        // A closed queue already shows its notice, and a drop has no caller waiting for a reply.
        let _ = self.start_tab_transfer(scope, tab, destination, false, cx);
    }

    /// The active tab and the session it would move to: the next or previous
    /// one in the sidebar order, wrapping like Next Session and Previous Session.
    pub(crate) fn adjacent_tab_transfer(&self, forward: bool) -> Result<(&str, &str), TabMoveUnavailable> {
        let tab = self.tab_for_new_window(None)?;
        let shown = self.shown_id();
        let ids: Vec<&str> = self
            .sessions
            .entries
            .iter()
            .map(|entry| entry.id.as_str())
            .filter(|id| *id == shown || !self.ending.contains(*id))
            .collect();
        let destination = command_dispatch::cycle(&ids, shown, forward).ok_or(TabMoveUnavailable::NoOtherSession)?;
        Ok((tab, destination))
    }

    pub(crate) fn move_active_tab_to_adjacent_session(&mut self, forward: bool, cx: &mut Context<Self>) {
        // A held key repeats while the previous move is in flight or the window follows it, so those
        // skips stay silent. A closed queue has already shown its own notice.
        if let Err(NotSent::Unavailable(why)) = self.send_adjacent_tab_move(forward, cx)
            && why != TabMoveUnavailable::MovePending
        {
            self.toast(why.message(), false);
            cx.notify();
        }
    }

    pub(crate) fn send_adjacent_tab_move(&mut self, forward: bool, cx: &mut Context<Self>) -> Result<(), NotSent> {
        let scope = self.tab_transfer_scope().ok_or(NotSent::NotReady)?;
        let (tab, destination) = self.adjacent_tab_transfer(forward).map_err(NotSent::Unavailable)?;
        let (tab, destination) = (tab.to_owned(), destination.to_owned());
        self.start_tab_transfer(scope, tab, destination, true, cx)
    }

    fn can_start_tab_transfer(&self, scope: &Scope, tab: &str, destination: &str) -> bool {
        self.can_transfer_tab(scope, tab)
            && !destination.is_empty()
            && destination != scope.session
            && self.sessions.position(destination).is_some()
            && !self.ending.contains(destination)
    }

    fn start_tab_transfer(
        &mut self,
        scope: Scope,
        tab: String,
        destination: String,
        follow: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), NotSent> {
        if !self.can_start_tab_transfer(&scope, &tab, &destination) {
            return Err(NotSent::NotReady);
        }
        let attention = self.attention.capture_tab_transfer(&scope.session, &tab, &destination);
        let moves_stage = self.main_tab_id() == Some(&tab);
        let follow = follow.then(|| (tab.clone(), scope.clone()));
        let job = TransferTab {
            connection: scope.connection,
            source: scope.session.clone(),
            tab,
            destination: destination.clone(),
            attention: attention.clone(),
        };
        let focus = moves_stage.then(|| self.expect_compound_focus()).flatten();
        if !self.ordered_tx.as_ref().is_some_and(|tx| tx.send(Ordered::TransferTab(job, focus)).is_ok()) {
            self.toast(NOT_CONNECTED, true);
            cx.notify();
            return Err(NotSent::Disconnected);
        }
        let stamp = Stamp { incarnation: scope.incarnation, connection: scope.connection };
        self.tab_transfers.pending =
            Some(Pending::ToSession { stamp, source: scope.session, destination, attention, follow });
        cx.notify();
        Ok(())
    }

    pub(super) fn tab_transferred(&mut self, stamp: Stamp, outcome: Outcome, cx: &mut Context<Self>) {
        if stamp.incarnation != self.incarnation()
            || !matches!(self.tab_transfers.pending, Some(Pending::ToSession { stamp: pending, .. }) if pending == stamp)
        {
            return;
        }
        let Some(Pending::ToSession { source, destination, attention, follow, .. }) = self.tab_transfers.pending.take()
        else {
            return;
        };
        match outcome {
            Outcome::Moved { source_revision, destination_revision } if stamp.current(self) => {
                // Don't pull the window away from a session, host or place the user has since chosen.
                let follow = follow.filter(|(_, scope)| self.current_tab_scope(scope)).map(|(tab, _)| tab);
                let revisions = [(source, source_revision), (destination, destination_revision)];
                self.apply_tab_transfer(&attention, &revisions);
                if let Some(tab) = follow {
                    self.switch_to_tab(revisions[1].0.clone(), Some(tab));
                }
                let origin = self.surface.window_handle;
                let server = self.endpoint().to_owned();
                // A peer may already have installed the new view; it won't get
                // another view event just because the local flag record changed.
                cx.defer(move |cx| {
                    for handle in workspace_windows(cx).into_iter().filter(|w| w.window_id() != origin.window_id()) {
                        let _ = handle.update(cx, |ws, _, cx| {
                            if ws.current_control(ws.accepted_epoch())
                                && rex_core::server::same_server(&server, ws.endpoint())
                            {
                                ws.apply_tab_transfer(&attention, &revisions);
                                cx.notify();
                            }
                        });
                    }
                    crate::badge::refresh_badge(cx);
                });
            }
            Outcome::Moved { .. } => {}
            Outcome::NotConfirmed => {
                self.toast(NOT_CONFIRMED, true);
                // Reconnect already refreshes the sessions; never use the old RPC generation.
                if stamp.current(self) {
                    for session in [source, destination] {
                        self.refresh_tab_session(&session, u64::MAX);
                    }
                }
            }
            Outcome::Refused(error) => self.toast(error, true),
        }
    }

    fn apply_tab_transfer(&mut self, attention: &TabTransfer, revisions: &[(String, u64); 2]) {
        self.attention.refresh_tab_transfer(attention);
        for (session, revision) in revisions {
            self.displayed.announce(session, *revision);
            self.sidebar_state.note_tab_transfer(session, *revision);
            if session != self.shown_id() || self.view_floor() < *revision {
                self.refresh_tab_session(session, *revision);
            }
        }
    }

    pub(super) fn older_than_tab_transfer(&self, session: &str, view: &Value) -> bool {
        self.sidebar_state.older_than_tab_transfer(session, SessionView::of(view).revision())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        sidebar::SessionTabsState,
        workspace::tests::{TestPeer, show_test_session, test_control_peer, with_test_workspace},
    };
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    fn job(connection: u64) -> TransferTab {
        let attention = crate::attention::Store::at(None, "fake-transfer").capture_tab_transfer("s", "w", "d");
        TransferTab { connection, source: "s".into(), tab: "w".into(), destination: "d".into(), attention }
    }

    fn view(session: &str, revision: u64, tabs: &[&str]) -> Value {
        let windows: Vec<_> = tabs.iter().map(|tab| json!({"window_id":tab})).collect();
        json!({"session_id":session, "revision":revision, "windows":windows})
    }

    fn mutation() -> Value {
        json!({"session_id":"s", "window_id":"w", "to_session_id":"d", "focus":false})
    }

    async fn request(peer: &mut TestPeer, method: &str, payload: Value) -> Value {
        let frame = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.unwrap().unwrap().unwrap();
        let request: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
        assert_eq!(request["method"], method);
        assert_eq!(request["payload"], payload);
        request["id"].clone()
    }

    async fn send(peer: &mut TestPeer, response: Value) {
        peer.send(Message::text(response.to_string())).await.unwrap();
    }

    #[tokio::test]
    async fn ordered_job_uses_the_captured_generation_and_sends_only_the_transfer() {
        let (ctl, _events, mut peer) = test_control_peer().await;
        let connection = ctl.connection();
        let (queue, rx) = ordered_queue::channel();
        let (tx, mut replies) = mpsc::unbounded_channel();
        let attachments = Attachments::new(ctl.clone(), connection, "s".into());
        queue.send(Ordered::TransferTab(job(connection + 1), None)).ok().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("attention.json");
        let mut store = crate::attention::Store::at(Some(path.clone()), "origin");
        let flags = TabFlags { muted: true, unread: true };
        store.set_tab("s", "w", flags);
        let mut transfer = job(connection);
        transfer.attention = store.capture_tab_transfer("s", "w", "d");
        queue.send(Ordered::TransferTab(transfer, None)).ok().unwrap();
        let observer = store.clone();
        drop(store);
        drop(queue);
        tokio::join!(run_ordered(rx, ctl.clone(), attachments, tx, 32), async {
            let Some(Msg::TabTransferred { stamp, outcome }) = replies.recv().await else { panic!("missing reply") };
            assert_eq!(stamp, Stamp { incarnation: 32, connection: connection + 1 });
            assert!(matches!(outcome, Outcome::Refused(reason) if reason.contains("connection changed")));
            let id = request(&mut peer, "session.view", json!({"session_id":"s"})).await;
            send(
                &mut peer,
                json!({"type":"response", "id":id, "seq":0, "payload":{"view":view("s",4,&["w","other"])}}),
            )
            .await;
            let id = request(&mut peer, "session.transfer_window", mutation()).await;
            send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":{"revision":5,"to_revision":11}}))
                .await;
            let Some(Msg::TabTransferred { stamp, outcome }) = replies.recv().await else { panic!("missing reply") };
            assert_eq!(stamp, Stamp { incarnation: 32, connection });
            assert!(matches!(outcome, Outcome::Moved { source_revision: 5, destination_revision: 11 }));
            observer.wait_saved();
            assert_eq!(crate::attention::Store::persisted_at(&path, "origin").tab("d", "w"), flags);
            assert!(tokio::time::timeout(Duration::from_millis(70), peer.next()).await.is_err());
        });
        ctl.close();
    }

    #[tokio::test]
    async fn sibling_gone_refusal_and_timeout_never_issue_a_follow_up_mutation() {
        for (tabs, reply, refusal) in [
            (&["w"][..], None, Some("only tab")),
            (&["w", "other"][..], Some(Err(anyhow::anyhow!("destination refused"))), Some("destination refused")),
            (&["w", "other"][..], Some(Err(control::Unanswered { waited: Duration::ZERO }.into())), None),
        ] {
            let mut script = [Some(Ok(view("s", 4, tabs))), reply].into_iter().flatten();
            let mut methods = ["session.view", "session.transfer_window"].into_iter();
            let outcome = job(42)
                .transfer(|connection, method, args| {
                    assert_eq!(connection, 42);
                    assert_eq!(Some(method), methods.next());
                    assert_eq!(args, if method == "session.view" { json!({"session_id":"s"}) } else { mutation() });
                    std::future::ready(script.next().expect("unexpected request"))
                })
                .await;
            assert!(script.next().is_none(), "prewritten response left unread");
            if let Some(reason) = refusal {
                assert!(matches!(outcome, Outcome::Refused(refused) if refused.contains(reason)));
            } else {
                assert!(matches!(outcome, Outcome::NotConfirmed));
            }
        }
    }

    #[tokio::test]
    async fn a_source_read_timeout_does_not_imply_a_move_was_sent() {
        let mut calls = 0;
        let outcome = job(42)
            .transfer(|_, method, _| {
                calls += 1;
                assert_eq!(method, "session.view");
                std::future::ready(Err(control::Unanswered { waited: Duration::ZERO }.into()))
            })
            .await;
        assert_eq!(calls, 1);
        assert!(matches!(outcome, Outcome::Refused(reason) if reason.starts_with("Couldn't read the source session")));
    }

    #[tokio::test]
    async fn disconnect_before_the_mutation_reply_does_not_report_an_acknowledgment() {
        let (ctl, _events, mut peer) = test_control_peer().await;
        let connection = ctl.connection();
        let (tx, mut replies) = mpsc::unbounded_channel();
        tokio::join!(job(connection).run(&ctl, &tx, 1), async {
            let id = request(&mut peer, "session.view", json!({"session_id":"s"})).await;
            send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":view("s",4,&["w","other"])})).await;
            request(&mut peer, "session.transfer_window", mutation()).await;
            drop(peer);
        });
        assert!(matches!(replies.try_recv(), Ok(Msg::TabTransferred { outcome: Outcome::NotConfirmed, .. })));
        assert!(replies.try_recv().is_err());
        ctl.close();
    }

    #[::core::prelude::v1::test]
    fn a_lost_transfer_reply_warns_the_origin_after_the_link_goes_down() {
        with_test_workspace(
            module_path!(),
            "a_lost_transfer_reply_warns_the_origin_after_the_link_goes_down",
            |ws, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, mut events, mut peer) = rt.block_on(test_control_peer());
                let (queue, mut jobs) = ordered_queue::channel();
                ws.update(cx, |ws, _, cx| {
                    setup_source(ws, &ctl, rt.handle(), queue);
                    ws.transfer_tab_to_session(ws.tab_transfer_scope().unwrap(), "w".into(), "d".into(), cx);
                })
                .unwrap();
                let Ok(Ordered::TransferTab(transfer, None)) = jobs.try_recv() else {
                    panic!("drop was not submitted")
                };
                let (tx, mut messages) = mpsc::unbounded_channel();
                rt.block_on(async {
                    tokio::join!(transfer.run(&ctl, &tx, 1), async {
                        let id = request(&mut peer, "session.view", json!({"session_id":"s"})).await;
                        send(
                            &mut peer,
                            json!({"type":"response", "id":id, "seq":0, "payload":view("s",4,&["w","other"])}),
                        )
                        .await;
                        request(&mut peer, "session.transfer_window", mutation()).await;
                        drop(peer);
                    });
                    let lost = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap();
                    assert!(matches!(lost, control::Event::Lost(_)));
                    ws.update(cx, |ws, window, cx| {
                        ws.on_event(lost, window, cx);
                        let result = messages.try_recv().unwrap();
                        ws.on_msg(result, cx);
                        assert_eq!(ws.toast.as_ref().map(|t| t.text.as_ref()), Some(NOT_CONFIRMED));
                        assert!(!ws.tab_transfer_pending());
                        assert!(ws.snapshot().window("w").is_some());
                    })
                    .unwrap();
                });
                ctl.close();
            },
        );
    }

    fn setup_source(ws: &mut Workspace, ctl: &Control, rt: &Handle, queue: OrderedTx) {
        crate::workspace::tests::bootstrap_test_control(ws, ctl.clone(), ctl.connection());
        ws.rt = rt.clone();
        ws.ordered_tx = Some(queue);
        show_test_session(ws, "s");
        ws.on_view(view("s", 4, &["w", "other"]));
        ws.sessions.load(vec![SessionEntry { id: "d".into(), label: "Destination".into() }], 0, ws.sessions.epoch());
    }

    fn active_view(session: &str, revision: u64, tabs: &[&str]) -> Value {
        let mut view = view(session, revision, tabs);
        view["active_window_id"] = json!(tabs[0]);
        view
    }

    fn show_active(ws: &mut Workspace, ctl: &Control, rt: &Handle, queue: OrderedTx) {
        setup_source(ws, ctl, rt, queue);
        ws.on_view(active_view("s", 5, &["w", "other"]));
    }

    fn load_sessions(ws: &mut Workspace, ids: &[&str]) {
        let entries = ids.iter().map(|id| SessionEntry { id: (*id).into(), label: format!("Lab {id}") }).collect();
        ws.sessions.load(entries, 0, ws.sessions.epoch());
    }

    #[::core::prelude::v1::test]
    fn adjacent_moves_pick_the_neighbor_in_sidebar_order_and_wrap() {
        with_test_workspace(module_path!(), "adjacent_moves_pick_the_neighbor_in_sidebar_order_and_wrap", |ws, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, _peer) = rt.block_on(test_control_peer());
            ws.update(cx, |ws, _, _| {
                let (queue, _jobs) = ordered_queue::channel();
                show_active(ws, &ctl, rt.handle(), queue);
                load_sessions(ws, &["a", "s", "d"]);
                assert_eq!(ws.adjacent_tab_transfer(true), Ok(("w", "d")));
                assert_eq!(ws.adjacent_tab_transfer(false), Ok(("w", "a")));
                load_sessions(ws, &["s", "d", "a"]);
                assert_eq!(ws.adjacent_tab_transfer(false), Ok(("w", "a")));
                load_sessions(ws, &["d", "a", "s"]);
                assert_eq!(ws.adjacent_tab_transfer(true), Ok(("w", "d")));
                ws.ending.insert("d".into());
                assert_eq!(ws.adjacent_tab_transfer(true), Ok(("w", "a")));
                ws.ending.insert("a".into());
                assert_eq!(ws.adjacent_tab_transfer(true), Err(TabMoveUnavailable::NoOtherSession));
                ws.ending.clear();
                load_sessions(ws, &["s"]);
                assert_eq!(ws.adjacent_tab_transfer(true), Err(TabMoveUnavailable::NoOtherSession));
                load_sessions(ws, &["s", "d"]);
                ws.on_view(active_view("s", 6, &["w"]));
                assert_eq!(ws.adjacent_tab_transfer(true), Err(TabMoveUnavailable::OnlyTab));
            })
            .unwrap();
            ctl.close();
        });
    }

    #[::core::prelude::v1::test]
    fn a_keyboard_move_shows_the_tab_in_its_new_session_once_confirmed() {
        with_test_workspace(
            module_path!(),
            "a_keyboard_move_shows_the_tab_in_its_new_session_once_confirmed",
            |ws, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
                ws.update(cx, |ws, _, cx| {
                    let (queue, mut jobs) = ordered_queue::channel();
                    show_active(ws, &ctl, rt.handle(), queue);
                    ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), "s".into()));
                    load_sessions(ws, &["s", "d"]);
                    ws.move_active_tab_to_adjacent_session(false, cx);
                    let Ok(Ordered::TransferTab(job, _)) = jobs.try_recv() else { panic!("move was not submitted") };
                    assert_eq!((job.source.as_str(), job.tab.as_str(), job.destination.as_str()), ("s", "w", "d"));

                    // A held key repeats while the move is in flight: nothing is sent and nothing is said.
                    ws.move_active_tab_to_adjacent_session(false, cx);
                    assert!(jobs.try_recv().is_err());
                    assert!(ws.toast.is_none());
                    assert_eq!(ws.adjacent_tab_transfer(true), Err(TabMoveUnavailable::MovePending));

                    let stamp = Stamp { incarnation: 1, connection: ctl.connection() };
                    ws.tab_transferred(stamp, Outcome::Moved { source_revision: 5, destination_revision: 11 }, cx);
                    assert!(!ws.tab_transfer_pending());
                    assert!(ws.is_switching(), "the window did not follow the tab");
                    // The switch selects the moved tab in the destination before attaching;
                    // sidebar refreshes of both sessions may come first.
                    let focus = rt.block_on(async {
                        loop {
                            let frame = tokio::time::timeout(Duration::from_secs(2), peer.next())
                                .await
                                .expect("no focus request")
                                .unwrap()
                                .unwrap();
                            let request: Value = serde_json::from_str(&frame.into_text().unwrap()).unwrap();
                            if request["method"] != "session.view" {
                                break request;
                            }
                        }
                    });
                    assert_eq!(focus["method"], "session.focus_window");
                    assert_eq!(focus["payload"], json!({"session_id": "d", "window_id": "w"}));
                })
                .unwrap();
                ctl.close();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_held_move_follows_the_same_tab_into_a_third_session() {
        with_test_workspace(module_path!(), "a_held_move_follows_the_same_tab_into_a_third_session", |ws, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, _peer) = rt.block_on(test_control_peer());
            ws.update(cx, |ws, window, cx| {
                let (queue, mut jobs) = ordered_queue::channel();
                show_active(ws, &ctl, rt.handle(), queue);
                ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), "s".into()));
                load_sessions(ws, &["s", "d", "third"]);
                ws.take_keymap(&json!({"bindings": [
                    {"keys": ["ctrl+j"], "action": "client.tab.move_to_next_session"}
                ]}));
                let press = |ws: &mut Workspace, is_held, window: &mut Window, cx: &mut Context<Workspace>| {
                    ws.on_key_down(
                        &gpui_kit::KeyDownEvent {
                            keystroke: gpui_kit::Keystroke::parse("ctrl-j").unwrap(),
                            is_held,
                            prefer_character_input: false,
                        },
                        window,
                        cx,
                    );
                };
                press(ws, false, window, cx);
                let Ok(Ordered::TransferTab(first, _)) = jobs.try_recv() else { panic!("missing first move") };
                assert_eq!((first.source.as_str(), first.tab.as_str(), first.destination.as_str()), ("s", "w", "d"));
                let stamp = Stamp { incarnation: ws.incarnation(), connection: ctl.connection() };
                ws.tab_transferred(stamp, Outcome::Moved { source_revision: 6, destination_revision: 11 }, cx);
                press(ws, true, window, cx);
                assert!(jobs.try_recv().is_err(), "cannot repeat until the destination is shown");
                let (shown, mut handoff) = tokio::sync::oneshot::channel();
                ws.on_msg(
                    Msg::Switched {
                        control_id: ws.incarnation(),
                        connection: ctl.connection(),
                        seq: ws.switches.attempt.unwrap(),
                        session_id: "d".into(),
                        view: active_view("d", 11, &["w", "sibling"]),
                        exact: None,
                        shown,
                        attach_outcome: None,
                    },
                    cx,
                );
                assert!(matches!(handoff.try_recv(), Ok(SwitchHandoff::Shown(_))));
                assert_eq!(ws.adjacent_tab_transfer(true), Ok(("w", "third")));
                press(ws, true, window, cx);
                let Ok(Ordered::TransferTab(next, _)) = jobs.try_recv() else { panic!("missing held move") };
                assert_eq!((next.source.as_str(), next.tab.as_str(), next.destination.as_str()), ("d", "w", "third"));
            })
            .unwrap();
            ctl.close();
        });
    }

    #[::core::prelude::v1::test]
    fn a_keyboard_move_does_not_follow_after_the_user_navigates_elsewhere() {
        with_test_workspace(
            module_path!(),
            "a_keyboard_move_does_not_follow_after_the_user_navigates_elsewhere",
            |ws, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _events, _peer) = rt.block_on(test_control_peer());
                ws.update(cx, |ws, _, cx| {
                    let (queue, mut jobs) = ordered_queue::channel();
                    show_active(ws, &ctl, rt.handle(), queue);
                    ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), "s".into()));
                    load_sessions(ws, &["s", "d"]);
                    ws.move_active_tab_to_adjacent_session(true, cx);
                    assert!(jobs.try_recv().is_ok());
                    // Host switches, Back and Forward all advance this navigation generation, and the
                    // source session stays shown until the new place arrives.
                    ws.choose_switch_target();
                    assert_eq!(ws.shown_id(), "s");
                    assert!(!ws.is_switching());

                    let stamp = Stamp { incarnation: 1, connection: ctl.connection() };
                    ws.tab_transferred(stamp, Outcome::Moved { source_revision: 5, destination_revision: 11 }, cx);
                    assert!(!ws.tab_transfer_pending());
                    assert!(!ws.is_switching(), "the window followed the tab after the user navigated");
                    assert_eq!(ws.shown_id(), "s");
                })
                .unwrap();
                ctl.close();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_drop_and_an_unconfirmed_keyboard_move_stay_in_the_source_session() {
        with_test_workspace(
            module_path!(),
            "a_drop_and_an_unconfirmed_keyboard_move_stay_in_the_source_session",
            |ws, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _events, _peer) = rt.block_on(test_control_peer());
                ws.update(cx, |ws, _, cx| {
                    let (queue, mut jobs) = ordered_queue::channel();
                    show_active(ws, &ctl, rt.handle(), queue);
                    ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), "s".into()));
                    load_sessions(ws, &["s", "d"]);
                    let stamp = Stamp { incarnation: 1, connection: ctl.connection() };

                    ws.transfer_tab_to_session(ws.tab_transfer_scope().unwrap(), "w".into(), "d".into(), cx);
                    assert!(jobs.try_recv().is_ok());
                    ws.tab_transferred(stamp, Outcome::Moved { source_revision: 5, destination_revision: 11 }, cx);
                    assert!(!ws.is_switching());
                    assert_eq!(ws.shown_id(), "s");

                    ws.on_view(active_view("s", 6, &["w", "other"]));
                    ws.move_active_tab_to_adjacent_session(true, cx);
                    assert!(jobs.try_recv().is_ok());
                    ws.tab_transferred(stamp, Outcome::NotConfirmed, cx);
                    assert_eq!(ws.toast.as_ref().map(|t| t.text.as_ref()), Some(NOT_CONFIRMED));
                    assert!(!ws.is_switching());
                    assert!(jobs.try_recv().is_err(), "an unconfirmed move was retried");
                })
                .unwrap();
                ctl.close();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_destination_window_takes_the_flags_even_if_it_saw_the_move_before_confirmation() {
        use crate::workspace::tests::{open_test_workspace, with_test_workspace_then};

        with_test_workspace_then(
            module_path!(),
            "a_destination_window_takes_the_flags_even_if_it_saw_the_move_before_confirmation",
            false,
            |source, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _events, _peer) = rt.block_on(test_control_peer());
                let (other_ctl, _other_events, _other_peer) = rt.block_on(test_control_peer());
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("attention.json");
                let flags = TabFlags { muted: true, unread: true };
                let (queue, mut jobs) = ordered_queue::channel();
                source
                    .update(cx, |ws, _, cx| {
                        setup_source(ws, &ctl, rt.handle(), queue);
                        ws.attention = crate::attention::Store::at(Some(path.clone()), ws.endpoint());
                        ws.attention.set_tab("s", "w", flags);
                        ws.transfer_tab_to_session(ws.tab_transfer_scope().unwrap(), "w".into(), "d".into(), cx);
                    })
                    .unwrap();
                let dest = open_test_workspace(rt.handle(), cx);
                dest.update(cx, |ws, _, cx| {
                    crate::workspace::tests::bootstrap_test_control(ws, other_ctl.clone(), other_ctl.connection());
                    show_test_session(ws, "d");
                    ws.attention = crate::attention::Store::at(Some(path.clone()), ws.endpoint());
                    ws.sessions.load(
                        vec![SessionEntry { id: "s".into(), label: "Source".into() }],
                        0,
                        ws.sessions.epoch(),
                    );
                    let epoch = ws.sidebar_state.epoch();
                    let _ = ws.sidebar_state.cache_view("s", &view("s", 4, &["w", "other"]));
                    ws.on_msg(
                        Msg::SessionView {
                            epoch,
                            session: "s".into(),
                            from_refresh: true,
                            result: Ok(view("s", 5, &["other"])),
                        },
                        cx,
                    );
                    ws.on_view(view("d", 11, &["existing", "w"]));
                    assert_eq!(ws.attention.tab("s", "w"), TabFlags::default());
                    assert_eq!(ws.attention.tab("d", "w"), TabFlags::default());
                })
                .unwrap();
                let Ok(Ordered::TransferTab(transfer, None)) = jobs.try_recv() else {
                    panic!("drop was not submitted")
                };
                transfer.attention.commit();
                source
                    .update(cx, |ws, _, cx| {
                        ws.on_msg(
                            Msg::TabTransferred {
                                stamp: Stamp { incarnation: 1, connection: ctl.connection() },
                                outcome: Outcome::Moved { source_revision: 5, destination_revision: 11 },
                            },
                            cx,
                        );
                        assert_eq!(ws.attention.tab("d", "w"), flags);
                    })
                    .unwrap();
                move |cx| {
                    dest.update(cx, |ws, _, _| assert_eq!(ws.attention_tab("d", "w"), flags)).unwrap();
                    ctl.close();
                    other_ctl.close();
                    drop(dir);
                    drop(rt);
                }
            },
        );
    }

    #[::core::prelude::v1::test]
    fn a_failed_reorder_readback_keeps_the_acknowledged_order_until_the_view_arrives() {
        with_test_workspace(
            module_path!(),
            "a_failed_reorder_readback_keeps_the_acknowledged_order_until_the_view_arrives",
            |ws, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _events, _peer) = rt.block_on(test_control_peer());
                ws.update(cx, |ws, _, cx| {
                    let (queue, _jobs) = ordered_queue::channel();
                    setup_source(ws, &ctl, rt.handle(), queue);
                    let token = ws.tab_reorder.submit("s".into(), TabMove { tab: "w".into(), before: None });
                    let connection = ctl.connection();
                    ws.on_msg(
                        Msg::TabReordered { control_id: 1, connection, session: "s".into(), token, result: Ok(5) },
                        cx,
                    );
                    assert_eq!(ws.shown_tab_order(), ["other", "w"]);
                    ws.on_msg(
                        Msg::TabOrderView { control_id: 1, connection, session: "s".into(), token, view: None },
                        cx,
                    );
                    assert_eq!(ws.shown_tab_order(), ["other", "w"]);
                    ws.on_view(view("s", 5, &["other", "w"]));
                    assert!(!ws.tab_reorder.pending("s"));
                    assert_eq!(ws.shown_tab_order(), ["other", "w"]);
                })
                .unwrap();
                ctl.close();
            },
        );
    }

    #[::core::prelude::v1::test]
    fn acknowledgment_carries_pruned_flags_and_rejects_old_shown_cached_and_switch_views() {
        with_test_workspace(
            module_path!(),
            "acknowledgment_carries_pruned_flags_and_rejects_old_shown_cached_and_switch_views",
            |workspace, cx| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _events, _peer) = rt.block_on(test_control_peer());
                workspace
                    .update(cx, |ws, _, cx| {
                        let (tx, mut rx) = ordered_queue::channel();
                        let connection = ctl.connection();
                        crate::workspace::tests::bootstrap_test_control_as(ws, 27, ctl.clone(), connection);
                        ws.rt = rt.handle().clone();
                        ws.ordered_tx = Some(tx);
                        show_test_session(ws, "s");
                        ws.on_view(view("s", 3, &["w", "other"]));
                        ws.sessions.load(
                            ["s", "d"].map(|id| SessionEntry { id: id.into(), label: "Same label".into() }).to_vec(),
                            0,
                            ws.sessions.epoch(),
                        );
                        ws.attention = crate::attention::Store::at(None, ws.endpoint());
                        let flags = TabFlags { muted: true, unread: true };
                        ws.attention.set_tab("s", "w", flags);
                        let stamp = Stamp { incarnation: 27, connection };
                        let scope = ws.tab_transfer_scope().unwrap();
                        ws.tab_transfers.start_new_window(stamp);
                        assert!(!ws.can_transfer_tab(&scope, "w"));
                        ws.tab_transfers.finish_new_window(stamp);
                        let navigated = Scope { navigation: scope.navigation + 1, ..scope.clone() };
                        ws.transfer_tab_to_session(navigated, "w".into(), "d".into(), cx);
                        ws.transfer_tab_to_session(ws.tab_transfer_scope().unwrap(), "w".into(), "missing".into(), cx);
                        assert!(rx.try_recv().is_err());
                        ws.transfer_tab_to_session(scope, "w".into(), "d".into(), cx);
                        assert!(matches!(rx.try_recv(), Ok(Ordered::TransferTab(..))));
                        assert!(ws.tab_for_new_window(Some("w")).is_err());
                        ws.on_view(view("s", 4, &["other"]));
                        assert_eq!(ws.attention.tab("s", "w"), TabFlags::default());

                        let ack = || Outcome::Moved { source_revision: 5, destination_revision: 11 };
                        ws.tab_transferred(Stamp { incarnation: 26, connection }, ack(), cx);
                        ws.tab_transferred(Stamp { incarnation: 27, connection: connection + 1 }, ack(), cx);
                        assert!(ws.tab_transfer_pending());
                        assert_eq!(ws.attention.tab("d", "w"), TabFlags::default());
                        ws.sidebar_state.cache_view("d", &view("d", 9, &["dest-tab"]));
                        assert!(ws.sidebar_state.schedule_refresh("d", 10));
                        ws.tab_transferred(stamp, ack(), cx);
                        assert_eq!(ws.attention.tab("d", "w"), flags);
                        assert!(!ws.tab_transfer_pending());
                        assert_eq!(ws.shown_id(), "s");

                        ws.on_view(view("s", 4, &["w", "other"]));
                        assert!(ws.snapshot().window("w").is_none());
                        let epoch = ws.sidebar_state.epoch();
                        ws.on_msg(
                            Msg::SessionView {
                                epoch,
                                session: "d".into(),
                                from_refresh: true,
                                result: Ok(view("d", 10, &[])),
                            },
                            cx,
                        );
                        assert!(matches!(
                            ws.sidebar_state.tabs_of("d"),
                            Some(SessionTabsState::Loaded { revision: 9, .. })
                        ));
                        assert_eq!(ws.attention.tab("d", "w"), flags);
                        assert!(
                            !ws.sidebar_state.schedule_refresh("d", 11),
                            "old sidebar reply left a refresh in flight"
                        );

                        ws.switches.attempt = Some(1);
                        ws.switches.navigation = ws.navigation;
                        let control_id = ws.incarnation();
                        let switched = |revision, shown| Msg::Switched {
                            control_id,
                            attach_outcome: None,
                            connection,
                            seq: 1,
                            session_id: "d".into(),
                            view: view("d", revision, &["dest-tab", "w"]),
                            exact: None,
                            shown,
                        };
                        let (shown, mut handed_off) = oneshot::channel();
                        ws.on_msg(switched(10, shown), cx);
                        assert!(matches!(handed_off.try_recv(), Ok(SwitchHandoff::ReadAgain)));
                        assert_eq!(ws.shown_id(), "s");
                        let (shown, mut handed_off) = oneshot::channel();
                        ws.on_msg(switched(11, shown), cx);
                        assert!(matches!(handed_off.try_recv(), Ok(SwitchHandoff::Shown(_))));
                        assert_eq!((ws.shown_id(), ws.view_floor()), ("d", 11));
                        assert!(
                            ws.sidebar_state
                                .tabs_of("s")
                                .is_some_and(|state| !matches!(state, SessionTabsState::Loaded { .. }))
                        );
                    })
                    .unwrap();
                ctl.close();
            },
        );
    }
}
