//! A tab drop onto another session on the shown connection.

use std::sync::Arc;

use super::*;
use crate::{attention::TabTransfer, chrome::tab_drag::Scope};

const NOT_CONFIRMED: &str = "Tab move not confirmed; check both sessions";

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
    ToSession { stamp: Stamp, source: String, destination: String, attention: Arc<TabTransfer> },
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
        if !self.can_transfer_tab(&scope, &tab)
            || destination.is_empty()
            || destination == scope.session
            || self.sessions.position(&destination).is_none()
            || self.ending.contains(&destination)
        {
            return;
        }
        let attention = self.attention.capture_tab_transfer(&scope.session, &tab, &destination);
        let moves_stage = self.main_tab_id() == Some(&tab);
        let job = TransferTab {
            connection: scope.connection,
            source: scope.session.clone(),
            tab,
            destination: destination.clone(),
            attention: attention.clone(),
        };
        let focus = moves_stage.then(|| self.expect_compound_focus()).flatten();
        if !self.ordered_tx.as_ref().is_some_and(|tx| tx.send(Ordered::TransferTab(job, focus)).is_ok()) {
            self.toast("Couldn't move the tab: not connected", true);
            cx.notify();
            return;
        }
        let stamp = Stamp { incarnation: scope.incarnation, connection: scope.connection };
        self.tab_transfers.pending = Some(Pending::ToSession { stamp, source: scope.session, destination, attention });
        cx.notify();
    }

    pub(super) fn tab_transferred(&mut self, stamp: Stamp, outcome: Outcome, cx: &mut Context<Self>) {
        if stamp.incarnation != self.incarnation()
            || !matches!(self.tab_transfers.pending, Some(Pending::ToSession { stamp: pending, .. }) if pending == stamp)
        {
            return;
        }
        let Some(Pending::ToSession { source, destination, attention, .. }) = self.tab_transfers.pending.take() else {
            return;
        };
        match outcome {
            Outcome::Moved { source_revision, destination_revision } if stamp.current(self) => {
                let revisions = [(source, source_revision), (destination, destination_revision)];
                self.apply_tab_transfer(&attention, &revisions);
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
