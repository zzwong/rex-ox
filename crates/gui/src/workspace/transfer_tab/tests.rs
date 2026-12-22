use super::*;
use crate::{
    sidebar::SessionTabsState,
    workspace::tests::{
        TestPeer, connect_test_peer, reconnect_test_peer, show_test_session, test_control_peer, with_test_workspace,
    },
};
use futures::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

#[path = "drop_tests.rs"]
mod drop;
#[path = "held_tests.rs"]
mod held;
#[path = "only_tab_tests.rs"]
mod only_tab;
#[path = "picker_tests.rs"]
mod picker;

fn job(connection: u64) -> TransferTab {
    let attention = crate::attention::Store::at(None, "fake-transfer").capture_tab_transfer("s", "w", "d");
    let [source, tab, destination] = ["s", "w", "d"].map(String::from);
    TransferTab { connection, source, tab, destination, before: None, attention }
}

fn view(session: &str, revision: u64, tabs: &[&str]) -> Value {
    let windows: Vec<_> = tabs.iter().map(|tab| json!({"window_id":tab})).collect();
    if windows.is_empty() {
        json!({"session_id":session, "revision":revision})
    } else {
        json!({"session_id":session, "revision":revision, "windows":windows})
    }
}

fn mutation() -> Value {
    json!({"session_id":"s", "window_id":"w", "to_session_id":"d", "focus":false})
}

async fn next_rpc(peer: &mut TestPeer, expected: &str) -> Value {
    let frame = tokio::time::timeout(Duration::from_secs(2), peer.next()).await.expect(expected).unwrap().unwrap();
    serde_json::from_str(&frame.into_text().unwrap()).unwrap()
}

async fn request(peer: &mut TestPeer, method: &str, payload: Value) -> Value {
    let request = next_rpc(peer, method).await;
    assert_eq!(request["method"], method);
    assert_eq!(request["payload"], payload);
    request["id"].clone()
}

async fn send(peer: &mut TestPeer, response: Value) {
    peer.send(Message::text(response.to_string())).await.unwrap();
}

async fn answer(peer: &mut TestPeer, id: Value, payload: Value) {
    send(peer, json!({"type":"response", "id":id, "seq":0, "payload":payload})).await;
}

async fn next_reply(replies: &mut mpsc::UnboundedReceiver<Msg>) -> Msg {
    tokio::time::timeout(Duration::from_secs(2), replies.recv()).await.unwrap().unwrap()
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
        send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":{"view":view("s",4,&["w","other"])}}))
            .await;
        let id = request(&mut peer, "session.transfer_window", mutation()).await;
        send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":{"revision":5,"to_revision":11}})).await;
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
async fn a_gone_tab_refusal_and_timeout_never_issue_a_follow_up_mutation() {
    for (tabs, reply, refusal) in [
        (&["other"][..], None, Some("no longer")),
        (&["w"][..], Some(Err(anyhow::anyhow!("destination refused"))), Some("destination refused")),
        (&["w"][..], Some(Err(control::Unanswered { waited: Duration::ZERO }.into())), None),
    ] {
        let outcome = job(42)
            .transfer(Ok(view("s", 4, tabs)), |connection, method, args| {
                assert_eq!(connection, 42);
                assert_eq!(method, "session.transfer_window");
                assert_eq!(args, mutation());
                std::future::ready(reply.expect("unexpected request"))
            })
            .await;
        if let Some(reason) = refusal {
            assert!(matches!(outcome, Outcome::Refused(refused) if refused.contains(reason)));
        } else {
            assert!(matches!(outcome, Outcome::NotConfirmed));
        }
    }
}

#[tokio::test]
async fn a_source_read_timeout_does_not_imply_a_move_was_sent() {
    let outcome = job(42)
        .transfer(Err(control::Unanswered { waited: Duration::ZERO }.into()), |_, _, _| -> std::future::Ready<_> {
            panic!("move after a source timeout")
        })
        .await;
    assert!(matches!(outcome, Outcome::Refused(reason) if reason.starts_with("Couldn't read the source session")));
}

#[tokio::test]
async fn disconnect_during_a_hidden_move_releases_its_attachment_on_resume_without_retry() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), connection, "shown".into());
    let (tx, mut replies) = mpsc::unbounded_channel();
    tokio::join!(job(connection).run(&attachments, &tx, 1), async {
        let id = request(&mut peer, "session.attach", json!({"session_id":"s"})).await;
        send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":{"view":view("s",4,&["w","other"])}}))
            .await;
        request(&mut peer, "session.transfer_window", mutation()).await;
        drop(peer);
    });
    assert!(matches!(replies.try_recv(), Ok(Msg::TabTransferred { outcome: Outcome::NotConfirmed, .. })));
    let mut peer = reconnect_test_peer(&listener, &ctl, true).await;
    let (guard, resumed) = attachments.reconnect(ctl.connection(), connection).await.unwrap();
    assert!(resumed);
    drop(guard);
    let id = request(&mut peer, "session.detach", json!({"session_id":"s"})).await;
    send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":{}})).await;
    assert!(tokio::time::timeout(Duration::from_millis(70), peer.next()).await.is_err());
    assert!(replies.try_recv().is_err());
    ctl.close();
}

#[::core::prelude::v1::test]
fn a_lost_transfer_reply_warns_the_origin_after_the_link_goes_down() {
    with_test_workspace(module_path!(), "a_lost_transfer_reply_warns_the_origin_after_the_link_goes_down", |ws, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, mut events, mut peer) = rt.block_on(test_control_peer());
        let (queue, mut jobs) = ordered_queue::channel();
        ws.update(cx, |ws, _, cx| {
            setup_source(ws, &ctl, rt.handle(), queue);
            drop_on_destination(ws, cx);
        })
        .unwrap();
        let Ok(Ordered::TransferTab(transfer, None)) = jobs.try_recv() else { panic!("drop was not submitted") };
        let (tx, mut messages) = mpsc::unbounded_channel();
        let attachments = Attachments::new(ctl.clone(), ctl.connection(), "s".into());
        rt.block_on(async {
            tokio::join!(transfer.run(&attachments, &tx, 1), async {
                let id = request(&mut peer, "session.view", json!({"session_id":"s"})).await;
                send(&mut peer, json!({"type":"response", "id":id, "seq":0, "payload":view("s",4,&["w","other"])}))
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
    });
}

fn drop_on_destination(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let scope = ws.tab_transfer_scope().unwrap();
    let target = Target { host: scope.host.clone(), session: "d".into(), slot: false, before: None };
    ws.drop_tab_on_session(Some(scope), "s", "w".into(), target, cx);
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

fn stale_drop_rereads(name: &str, destination: &'static str) {
    with_test_workspace(module_path!(), name, move |ws, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, mut peer) = rt.block_on(test_control_peer());
        let (queue, mut jobs) = ordered_queue::channel();
        let (tx, mut replies) = mpsc::unbounded_channel();
        let drop_tab = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
            let scope = ws.tab_transfer_scope().unwrap();
            let target = Target { host: scope.host.clone(), session: destination.into(), slot: false, before: None };
            ws.drop_tab_on_session(Some(scope), "birch", "b1".into(), target, cx);
        };
        ws.update(cx, |ws, _, cx| {
            show_active(ws, &ctl, rt.handle(), queue);
            load_sessions(ws, &["s", "birch", "d"]);
            ws.sidebar_state.cache_view("birch", &view("birch", 4, &["b1", "b2"]));
            ws.msg_tx = tx;
            ws.displayed.announce(destination, 9);
            ws.sidebar_state.note_tab_transfer(destination, 9);
            assert!(ws.sidebar_state.tabs_of(destination).is_none());
            drop_tab(ws, cx);
            drop_tab(ws, cx);
            assert!(jobs.try_recv().is_err());
            let read = rt.block_on(async {
                let id = request(&mut peer, "session.view", json!({"session_id":destination})).await;
                answer(&mut peer, id, active_view(destination, 9, &["w", "other"])).await;
                next_reply(&mut replies).await
            });
            ws.on_msg(read, cx);
            drop_tab(ws, cx);
            assert!(matches!(jobs.try_recv(), Ok(Ordered::TransferTab(job, None)) if job.destination == destination));
        })
        .unwrap();
        assert!(rt.block_on(async { tokio::time::timeout(Duration::from_millis(70), peer.next()).await }).is_err());
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_refused_drop_reads_a_missing_hidden_list_once() {
    stale_drop_rereads("a_refused_drop_reads_a_missing_hidden_list_once", "d");
}

#[::core::prelude::v1::test]
fn a_refused_drop_reads_a_stale_shown_view_once() {
    stale_drop_rereads("a_refused_drop_reads_a_stale_shown_view_once", "s");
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
            assert_eq!(ws.adjacent_tab_transfer(true), Ok(("w", "d")), "a session's only tab can move");
        })
        .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn a_keyboard_move_shows_the_tab_in_its_new_session_once_confirmed() {
    with_test_workspace(module_path!(), "a_keyboard_move_shows_the_tab_in_its_new_session_once_confirmed", |ws, cx| {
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
    });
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
            let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
            ws.update(cx, |ws, _, cx| {
                let (queue, mut jobs) = ordered_queue::channel();
                show_active(ws, &ctl, rt.handle(), queue);
                ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), "s".into()));
                load_sessions(ws, &["s", "d"]);
                let stamp = Stamp { incarnation: 1, connection: ctl.connection() };

                drop_on_destination(ws, cx);
                assert!(jobs.try_recv().is_ok());
                ws.displayed.announce("s", 6);
                let read = ws.displayed.begin_refresh().unwrap();
                let errors = async {
                    for _ in 0..3 {
                        let id = request(&mut peer, "session.view", json!({"session_id":"s"})).await;
                        send(&mut peer, json!({"type":"response", "id":id, "seq":0, "error":{"code":"internal"}}))
                            .await;
                    }
                };
                let reply = rt.block_on(async { tokio::join!(read.run(&ctl, ctl.connection(), "s"), errors).0 });
                ws.displayed.finish_refresh(reply);
                assert!(ws.displayed.refresh_stalled());
                ws.tab_transferred(stamp, Outcome::Moved { source_revision: 6, destination_revision: 11 }, cx);
                assert!(!ws.displayed.refresh_stalled(), "confirmation should restart the exhausted refresh");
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
                    drop_on_destination(ws, cx);
                })
                .unwrap();
            let dest = open_test_workspace(rt.handle(), cx);
            dest.update(cx, |ws, _, cx| {
                crate::workspace::tests::bootstrap_test_control(ws, other_ctl.clone(), other_ctl.connection());
                show_test_session(ws, "d");
                ws.attention = crate::attention::Store::at(Some(path.clone()), ws.endpoint());
                ws.sessions.load(vec![SessionEntry { id: "s".into(), label: "Source".into() }], 0, ws.sessions.epoch());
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
            let Ok(Ordered::TransferTab(transfer, None)) = jobs.try_recv() else { panic!("drop was not submitted") };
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
                ws.on_msg(Msg::TabOrderView { control_id: 1, connection, session: "s".into(), token, view: None }, cx);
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
                    assert_eq!(
                        ws.start_tab_transfer(navigated, "w".into(), "d".into(), None, false, cx),
                        Err(NotSent::NotReady)
                    );
                    assert_eq!(
                        ws.start_tab_transfer(scope.clone(), "w".into(), "missing".into(), None, false, cx),
                        Err(NotSent::NotReady)
                    );
                    assert!(rx.try_recv().is_err());
                    ws.start_tab_transfer(scope, "w".into(), "d".into(), None, false, cx).unwrap();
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
                    assert!(!ws.sidebar_state.schedule_refresh("d", 11), "old sidebar reply left a refresh in flight");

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
