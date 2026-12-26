use std::time::Duration;

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};
use tokio_tungstenite::tungstenite::Message;

use super::{CloseOthers, ImplicitEnd, UndoableClose, failure_notice};
use crate::{
    attachments::Attachments,
    settings::LastTabClosing,
    workspace::{
        Msg,
        tests::{TestPeer, accept_test_peer, accept_test_peer_with_revision, connect_test_peer},
    },
};

const SESSION: &str = "work";
const TAB: &str = "original";
const PANE: &str = "shell";
const PEER_TAB: &str = "peer-tab";
const PEER_PANE: &str = "peer-pane";

#[derive(Clone, Copy)]
enum CloseTarget {
    Tab,
    Pane,
}

impl CloseTarget {
    fn request(self) -> (&'static str, Value) {
        match self {
            Self::Tab => ("session.close_window", json!({"session_id":SESSION, "window_id":TAB})),
            Self::Pane => ("block.close", json!({"session_id":SESSION, "block_id":PANE})),
        }
    }
}

fn tab(id: &str, block: &str) -> Value {
    json!({"window_id":id, "layers":[{"blocks":[{"block_id":block}]}]})
}

#[derive(Clone, Copy)]
enum BetweenReads {
    Nothing,
    FloatingBlock,
    DetachedBlock,
    BlockInAnotherTab,
    PeerTab,
    NewerRevision,
    Refusal(&'static str),
    UnansweredInventory,
    WrongBlock,
    NoOtherSession,
}

async fn next_request(peer: &mut TestPeer, wait: Duration) -> Value {
    timeout(wait, async {
        loop {
            match peer.next().await.unwrap().unwrap() {
                Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                Message::Ping(_) | Message::Pong(_) => (),
                other => panic!("expected a close request, got {other:?}"),
            }
        }
    })
    .await
    .expect("close transcript did not advance")
}

#[tokio::test]
async fn bulk_close_rechecks_the_keeper_on_the_ordered_worker() {
    for keeper in [None, Some("keeper-pane".to_owned())] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
        let connection = ctl.connection();
        let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
        let (replies, mut results) = mpsc::unbounded_channel();
        let (keep, victim, windows) = if keeper.is_some() {
            // A peer moved the pane to keep. Its prior tab still has the victim.
            (TAB, PANE, vec![tab(TAB, PANE), tab("elsewhere", "keeper-pane")])
        } else {
            ("vanished", TAB, vec![tab(TAB, PANE)])
        };
        let close = UndoableClose::other(
            (CloseOthers { tab: keep.into(), pane: keeper }, SESSION),
            victim,
            connection,
            ImplicitEnd::new(LastTabClosing::CloseSession),
        );
        let worker = tokio::spawn(async move { close.run_close(&replies, &attachments).await });
        let call = next_request(&mut peer, Duration::from_secs(2)).await;
        assert_eq!(call["method"], "session.attach");
        peer.send(Message::text(
            json!({"type":"response", "id":call["id"], "payload":{
                "view":{"session_id":SESSION, "revision":3, "active_window_id":TAB, "windows":windows}
            }})
            .to_string(),
        ))
        .await
        .unwrap();
        timeout(Duration::from_secs(2), worker).await.unwrap().unwrap();
        assert!(matches!(results.try_recv(), Ok(Msg::Status(error)) if error.contains("no longer in place")));
        assert!(timeout(Duration::from_millis(100), peer.next()).await.is_err(), "no close or destroy can be sent");
        ctl.close();
    }
}

#[tokio::test]
async fn a_gated_other_close_that_is_already_gone_lets_the_next_member_close() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let keep = CloseOthers { tab: TAB.into(), pane: None };
    let permit = ImplicitEnd::new(LastTabClosing::KeepSession);
    let gate = Arc::new(AtomicBool::new(false));
    let first =
        UndoableClose::other((keep.clone(), SESSION), "gone", connection, permit.clone()).in_group(gate.clone(), true);
    let first_replies = replies.clone();
    let first_attachments = attachments.clone();
    let worker = tokio::spawn(async move { first.run_close(&first_replies, &first_attachments).await });
    let wait = Duration::from_secs(2);
    let attach = next_request(&mut peer, wait).await;
    assert_eq!(attach["method"], "session.attach");
    respond(&mut peer, &attach, json!({"view":{"session_id":SESSION, "revision":5, "windows":[tab(TAB, PANE)]}})).await;
    let first = timeout(wait, worker).await.unwrap().unwrap();
    assert!(!first.outcome_unknown && !first.completed);
    assert!(gate.load(Ordering::SeqCst), "an already-gone member must open the gate for the next close");
    let next = UndoableClose::other((keep, SESSION), PEER_TAB, connection, permit).in_group(gate, false);
    let worker = tokio::spawn(async move { next.run_close(&replies, &attachments).await });
    let attach = next_request(&mut peer, wait).await;
    assert_eq!(attach["method"], "session.attach");
    respond(
        &mut peer,
        &attach,
        json!({"view":{"session_id":SESSION, "revision":5, "windows":[tab(TAB, PANE), tab(PEER_TAB, PEER_PANE)]}}),
    )
    .await;
    let close = next_request(&mut peer, wait).await;
    assert_eq!(close["method"], "session.close_window");
    assert_eq!(close["payload"], json!({"session_id":SESSION, "window_id":PEER_TAB, "undoable_for_secs":60}));
    respond(&mut peer, &close, json!({"revision":6})).await;
    let next = timeout(wait, worker).await.unwrap().unwrap();
    assert!(!next.outcome_unknown && next.completed);
    assert!(results.try_recv().is_err());
    ctl.close();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PeerChange {
    None,
    LateTab,
    LateDetachedPane,
    OtherTabCloses,
    KeepSessionSelected,
}

struct LiveSession {
    live: bool,
    original: bool,
    peer_tab: bool,
    detached: bool,
    revision: u64,
}

impl LiveSession {
    fn view(&self) -> Value {
        assert!(self.live);
        let mut windows = Vec::new();
        if self.original {
            windows.push(tab(TAB, PANE));
        }
        if self.peer_tab {
            windows.push(tab(PEER_TAB, PEER_PANE));
        }
        json!({"session_id": SESSION, "revision": self.revision, "windows": windows})
    }

    fn inventory(&self) -> Value {
        assert!(self.live);
        let mut blocks = Vec::new();
        if self.original {
            blocks.push(json!({"window_id": TAB, "block_id": PANE}));
        }
        if self.peer_tab {
            blocks.push(json!({"window_id": PEER_TAB, "block_id": PEER_PANE}));
        }
        if self.detached {
            blocks.push(json!({"block_id": PEER_PANE, "placement": "detached"}));
        }
        json!({"blocks": blocks})
    }

    fn change(&mut self, change: PeerChange) {
        match change {
            PeerChange::None | PeerChange::KeepSessionSelected => (),
            PeerChange::LateDetachedPane => self.detached = true,
            PeerChange::LateTab => {
                self.peer_tab = true;
                self.revision = 6;
            }
            PeerChange::OtherTabCloses => {
                self.peer_tab = false;
                self.revision = 6;
            }
        }
    }
}

async fn respond(peer: &mut TestPeer, call: &Value, payload: Value) {
    peer.send(Message::text(json!({"type":"response", "id":call["id"], "payload":payload}).to_string())).await.unwrap();
}

async fn close_across_peer_change(revision: u64, policy: LastTabClosing, target: CloseTarget, change: PeerChange) {
    exercise_close(revision, policy, target, change, false).await;
}

async fn exercise_close(
    revision: u64,
    policy: LastTabClosing,
    target: CloseTarget,
    change: PeerChange,
    extended: bool,
) {
    use rex_core::{control::Control, session::close};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (control, mut peer) =
        tokio::join!(Control::connect(&endpoint), accept_test_peer_with_revision(&listener, false, revision));
    let (ctl, _events) = control.unwrap();
    assert_eq!(ctl.connection_info().unwrap().revision, revision);
    let connection = ctl.connection();
    let leases = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let (addressed, payload) = target.request();
    let mut policy_permit = ImplicitEnd::new(policy);
    let close = UndoableClose::new(addressed, payload.clone(), connection, policy_permit.clone());
    let close = if extended { close.with_extended_undo() } else { close };
    let mut worker = tokio::spawn({
        let leases = leases.clone();
        async move { close.run_close(&replies, &leases).await }
    });
    let wait = Duration::from_secs(5);
    let mut live = LiveSession {
        live: true,
        original: true,
        peer_tab: change == PeerChange::OtherTabCloses,
        detached: false,
        revision: 5,
    };
    let mut pending = change;
    let mut methods = Vec::new();
    let mut closed = false;
    loop {
        let call = tokio::select! {
            result = &mut worker => {
                assert!(!result.unwrap().outcome_unknown);
                break;
            }
            call = next_request(&mut peer, wait) => call,
        };
        let method = call["method"].as_str().unwrap();
        methods.push(method.to_owned());
        let reply = match method {
            "session.attach" => json!({"view": live.view()}),
            "session.list" => json!({"sessions": [{"session_id": SESSION}, {"session_id": "standby"}]}),
            "session.list_blocks" => {
                let inventory = live.inventory();
                if pending == PeerChange::LateDetachedPane {
                    let view = live.view();
                    live.change(pending);
                    assert_eq!(live.view(), view, "detached work does not change the view revision");
                    pending = PeerChange::None;
                }
                inventory
            }
            "session.view" => {
                let view = live.view();
                if pending == PeerChange::LateTab {
                    live.change(pending);
                    pending = PeerChange::None;
                } else if pending == PeerChange::KeepSessionSelected {
                    policy_permit.update(LastTabClosing::KeepSession);
                    policy_permit.update(LastTabClosing::CloseSession);
                }
                view
            }
            "session.destroy" | "session.close_window" | "block.close" => {
                assert!(!closed, "more than one close was sent: {methods:?}");
                live.change(pending);
                pending = PeerChange::None;
                assert_eq!(live.peer_tab, change == PeerChange::LateTab);
                assert_eq!(live.detached, change == PeerChange::LateDetachedPane);
                let mut expected = payload.clone();
                if method == "session.destroy" {
                    live.live = false;
                    live.peer_tab = false;
                    live.detached = false;
                    expected = json!({"session_id": SESSION});
                } else {
                    assert_eq!(method, addressed);
                }
                if revision < 33 {
                    expected["undoable"] = json!(true);
                } else {
                    expected["undoable_for_secs"] = json!(if extended { 600 } else { 60 });
                }
                assert_eq!(call["payload"], expected);
                live.original = false;
                live.revision += 1;
                closed = true;
                json!({"revision": live.revision})
            }
            _ => panic!("unexpected request: {call}"),
        };
        respond(&mut peer, &call, reply).await;
    }
    assert!(closed && !live.original);
    if policy == LastTabClosing::CloseSession && change != PeerChange::KeepSessionSelected {
        assert_eq!(
            methods,
            ["session.attach", "session.list", "session.list_blocks", "session.view", "session.destroy"]
        );
        assert!(matches!(results.try_recv(), Ok(Msg::SessionEnding { session, .. }) if session == SESSION));
        assert!(!live.live && !live.peer_tab && !live.detached, "destroy removes peer work from live inventory");
        ctl.close();
        return;
    }
    if change == PeerChange::KeepSessionSelected {
        assert_eq!(methods, ["session.attach", "session.list", "session.list_blocks", "session.view", addressed]);
    } else {
        assert_eq!(methods, ["session.attach", addressed]);
    }
    assert!(results.try_recv().is_err(), "addressed close must not mark the session as ending");
    assert!(live.live);
    assert_eq!(live.peer_tab, change == PeerChange::LateTab);
    assert_eq!(live.detached, change == PeerChange::LateDetachedPane);
    assert_eq!(live.view()["windows"].as_array().unwrap().len(), usize::from(live.peer_tab));

    if change == PeerChange::OtherTabCloses {
        // Release through the same path as the expiry timer without waiting out the hold.
        let run = async {
            leases.begin(connection).await.unwrap().clear_history().await;
            ctl.call_on_connection(connection, "session.view", json!({"session_id":SESSION})).await
        };
        let peer_read = async {
            let call = next_request(&mut peer, wait).await;
            assert_eq!(call["method"], "session.view", "releasing the hold must not schedule cleanup");
            respond(&mut peer, &call, live.view()).await;
        };
        let (read, ()) = tokio::join!(run, peer_read);
        assert_eq!(read.unwrap()["windows"], json!([]));
        ctl.close();
        return;
    }

    let undo = tokio::spawn({
        let ctl = ctl.clone();
        async move {
            let mut tx = leases.begin(connection).await.unwrap();
            tx.shown("standby").await;
            ctl.call_on_connection(connection, close::UNDO_METHOD, json!({})).await
        }
    });
    let switch = next_request(&mut peer, wait).await;
    assert_eq!(switch["method"], "session.disown_block", "switching away must preserve the Undo attachment");
    assert_eq!(switch["payload"], json!({"session_id":SESSION}));
    respond(&mut peer, &switch, json!({})).await;
    let call = next_request(&mut peer, wait).await;
    assert_eq!(call["method"], close::UNDO_METHOD);
    live.original = true;
    let mut restored = json!({"session_id": SESSION, "window_id": TAB});
    if matches!(target, CloseTarget::Pane) {
        restored["block_id"] = json!(PANE);
    }
    respond(&mut peer, &call, restored).await;
    let receipt = close::restored(timeout(wait, undo).await.unwrap().unwrap()).unwrap().unwrap();
    assert_eq!(receipt.session, SESSION);
    assert_eq!(receipt.window.as_deref(), Some(TAB));
    assert_eq!(receipt.block.as_deref(), matches!(target, CloseTarget::Pane).then_some(PANE));
    assert_eq!(live.view()["windows"][0]["window_id"], TAB);
    assert_eq!(live.inventory()["blocks"][0]["block_id"], PANE);
    assert_eq!(live.peer_tab, change == PeerChange::LateTab);
    assert_eq!(live.detached, change == PeerChange::LateDetachedPane);
    ctl.close();
}

#[tokio::test]
async fn extended_hold_follows_the_last_tab_into_both_close_paths() {
    for revision in [31, 32, 33, 41, 47, 52, 55, 57, 65, 67, 68, 69, 70, 71, 72, 73, 74, 75] {
        for policy in [LastTabClosing::KeepSession, LastTabClosing::CloseSession] {
            exercise_close(revision, policy, CloseTarget::Tab, PeerChange::None, true).await;
        }
    }
}

#[tokio::test]
async fn keep_session_preserves_late_peer_work_that_close_session_can_remove() {
    for revision in [20, 31, 32, 33, 39, 40, 41, 47, 52, 55, 57, 65, 67, 68, 69, 70, 71, 72, 73, 74, 75] {
        for change in [PeerChange::LateTab, PeerChange::LateDetachedPane] {
            for policy in [LastTabClosing::KeepSession, LastTabClosing::CloseSession] {
                close_across_peer_change(revision, policy, CloseTarget::Tab, change).await;
            }
        }
    }
}

#[tokio::test]
async fn keep_session_leaves_an_empty_session_after_tab_and_pane_closes() {
    for revision in [20, 31, 32, 33, 39, 40, 41, 47, 52, 55, 57, 65, 67, 68, 69, 70, 71, 72, 73, 74, 75] {
        for target in [CloseTarget::Tab, CloseTarget::Pane] {
            close_across_peer_change(revision, LastTabClosing::KeepSession, target, PeerChange::None).await;
        }
        close_across_peer_change(revision, LastTabClosing::KeepSession, CloseTarget::Tab, PeerChange::OtherTabCloses)
            .await;
    }
}

#[tokio::test]
async fn keep_session_does_not_enqueue_cleanup_for_an_empty_view_after_exit() {
    use std::time::Instant;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let leases = Attachments::new(ctl.clone(), connection, SESSION.into());
    let permit = ImplicitEnd::new(LastTabClosing::KeepSession);
    let (replies, mut results) = mpsc::unbounded_channel();
    let since = Instant::now();
    let worker = async {
        let mut ends = super::Ends::default();
        ends.typed(PANE, since);
        let previous = json!({"session_id":SESSION, "revision":5, "windows":[tab(TAB, PANE)]});
        ends.child_exited(PANE);
        let mut tx = leases.begin(connection).await.unwrap();
        let empty = tx.socket.call("session.view", json!({"session_id":SESSION})).await.unwrap();
        assert_eq!(super::empty_revision(&empty, SESSION), Some(6));
        if let Some(revision) = ends.cleanup_revision(&permit, SESSION, &empty, &previous, since) {
            tx.cleanup_after_hold(SESSION, super::EmptyCleanup::new(revision, replies, permit)).await;
            panic!("Keep session must not enqueue exit cleanup");
        }
    };
    let server = async {
        let read = next_request(&mut peer, Duration::from_secs(2)).await;
        assert_eq!(read["method"], "session.view");
        respond(&mut peer, &read, json!({"session_id":SESSION,"revision":6})).await;
    };
    timeout(Duration::from_secs(2), async { tokio::join!(worker, server) }).await.unwrap();
    assert!(results.try_recv().is_err());
    ctl.close();
}

#[tokio::test]
async fn enabling_keep_session_revokes_an_in_flight_check_for_implicit_destroy() {
    close_across_peer_change(31, LastTabClosing::CloseSession, CloseTarget::Tab, PeerChange::KeepSessionSelected).await;
}

#[tokio::test]
async fn enabling_keep_session_revokes_cleanup_waiting_for_the_undo_hold() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let leases = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let mut permit = ImplicitEnd::new(LastTabClosing::CloseSession);
    let wait = Duration::from_secs(2);
    let arm = async {
        let mut tx = leases.begin(connection).await.unwrap();
        tx.finish_close("session.close_window", SESSION, Duration::from_secs(61), (Ok(json!({"revision":5})), None))
            .await
            .unwrap();
        tx.cleanup_after_hold(SESSION, super::EmptyCleanup::new(6, replies, permit.clone())).await;
    };
    let standby = async {
        let call = next_request(&mut peer, wait).await;
        assert_eq!(call["method"], "session.list");
        respond(&mut peer, &call, json!({"sessions":[{"session_id":SESSION},{"session_id":"standby"}]})).await;
    };
    tokio::join!(arm, standby);

    permit.update(LastTabClosing::KeepSession);
    let release = async {
        leases.begin(connection).await.unwrap().clear_history().await;
        ctl.call_on_connection(connection, "session.view", json!({"session_id":SESSION})).await
    };
    let view_read = async {
        let call = next_request(&mut peer, wait).await;
        assert_eq!(call["method"], "session.view", "revoked cleanup must not send another preflight or destroy");
        respond(&mut peer, &call, json!({"session_id":SESSION,"revision":6,"windows":[]})).await;
    };
    let (view, ()) = tokio::join!(release, view_read);
    assert_eq!(view.unwrap()["windows"], json!([]));
    assert!(results.try_recv().is_err());
    ctl.close();
}

#[tokio::test]
async fn keep_session_does_not_retry_an_unanswered_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let ctl = ctl.with_short_reply_deadline();
    let connection = ctl.connection();
    let leases = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let (method, payload) = CloseTarget::Tab.request();
    let close = UndoableClose::new(method, payload, connection, ImplicitEnd::new(LastTabClosing::KeepSession));
    let worker = tokio::spawn(async move { close.run_close(&replies, &leases).await });
    let wait = Duration::from_secs(2);
    let attach = next_request(&mut peer, wait).await;
    assert_eq!(attach["method"], "session.attach");
    respond(&mut peer, &attach, json!({"view":{"session_id":SESSION, "revision":5, "windows":[tab(TAB, PANE)]}})).await;
    let close = next_request(&mut peer, wait).await;
    assert_eq!(close["method"], "session.close_window");
    assert_eq!(close["payload"], json!({"session_id":SESSION,"window_id":TAB,"undoable_for_secs":60}));
    assert!(
        timeout(wait, worker).await.unwrap().unwrap().outcome_unknown,
        "a missing close reply has an unknown outcome"
    );
    assert!(matches!(results.try_recv(), Ok(Msg::Status(notice))
        if notice == "Rex couldn’t confirm the close. Check whether the tab is still open."));
    assert!(results.try_recv().is_err());

    // A read on the same socket follows the timed-out mutation without replaying it.
    let view = ctl.request_on_connection(connection, "session.view", json!({"session_id":SESSION}));
    let call = next_request(&mut peer, wait).await;
    assert_eq!(call["method"], "session.view");
    respond(&mut peer, &call, json!({"session_id":SESSION, "revision":6, "windows":[]})).await;
    assert_eq!(view.await.unwrap()["windows"], json!([]));

    drop(peer);
    let mut replacement = accept_test_peer(&listener, true).await;
    timeout(wait, ctl.wait_up()).await.unwrap();
    let reconnected = ctl.connection();
    assert_ne!(reconnected, connection);
    let view = ctl.request_on_connection(reconnected, "session.view", json!({"session_id":SESSION}));
    let call = next_request(&mut replacement, wait).await;
    assert_eq!(call["method"], "session.view");
    respond(&mut replacement, &call, json!({"session_id":SESSION, "revision":6, "windows":[]})).await;
    assert_eq!(view.await.unwrap()["windows"], json!([]));
    ctl.close();
}

#[tokio::test]
async fn keep_session_does_not_close_a_different_tab_when_the_target_is_missing() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let leases = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let (method, payload) = CloseTarget::Tab.request();
    let close = UndoableClose::new(method, payload, connection, ImplicitEnd::new(LastTabClosing::KeepSession));
    let mut worker = tokio::spawn(async move { close.run_close(&replies, &leases).await });
    let wait = Duration::from_secs(2);
    let attach = next_request(&mut peer, wait).await;
    assert_eq!(attach["method"], "session.attach");
    respond(
        &mut peer,
        &attach,
        json!({"view":{"session_id":SESSION, "revision":6, "windows":[tab(PEER_TAB, PEER_PANE)]}}),
    )
    .await;
    tokio::select! {
        result = &mut worker => assert!(!result.unwrap().outcome_unknown),
        call = next_request(&mut peer, wait) => panic!("missing tab should not send a close: {call}"),
    }
    assert!(results.try_recv().is_err());
    ctl.close();
}

#[tokio::test]
async fn keep_session_still_allows_an_explicit_confirmed_close() {
    for confirmed in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
        let connection = ctl.connection();
        let leases = Attachments::new(ctl.clone(), connection, SESSION.into());
        let (replies, mut results) = mpsc::unbounded_channel();
        let close = UndoableClose::session(json!({"session_id":SESSION}), connection, confirmed);
        let mut worker = tokio::spawn(async move { close.run_close(&replies, &leases).await });
        let wait = Duration::from_secs(2);
        let attach = next_request(&mut peer, wait).await;
        assert_eq!(attach["method"], "session.attach");
        respond(&mut peer, &attach, json!({"view":{"session_id":SESSION, "revision":6, "windows":[]}})).await;
        if confirmed {
            let destroy = next_request(&mut peer, wait).await;
            assert_eq!(destroy["method"], "session.destroy");
            assert_eq!(destroy["payload"], json!({"session_id":SESSION,"undoable_for_secs":60}));
            respond(&mut peer, &destroy, json!({})).await;
            assert!(!timeout(wait, worker).await.unwrap().unwrap().outcome_unknown);
            assert!(results.try_recv().is_err());
        } else {
            tokio::select! {
                result = &mut worker => assert!(!result.unwrap().outcome_unknown),
                call = next_request(&mut peer, wait) => panic!("empty session requires confirmation: {call}"),
            }
            assert!(matches!(results.try_recv(), Ok(Msg::Status(error)) if error.contains("again to confirm")));
        }
        ctl.close();
    }
}

async fn last_tab_close(change: BetweenReads) {
    last_close(CloseTarget::Tab, change).await;
}

async fn last_close(close_target: CloseTarget, change: BetweenReads) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let ctl = if matches!(change, BetweenReads::UnansweredInventory) { ctl.with_short_reply_deadline() } else { ctl };
    let connection = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let (close_method, close_payload) = close_target.request();
    let close = UndoableClose::new(
        close_method,
        close_payload.clone(),
        connection,
        ImplicitEnd::new(LastTabClosing::CloseSession),
    );
    let worker = tokio::spawn(async move { close.run_close(&replies, &attachments).await });
    let mut shown = json!({"session_id":SESSION, "revision":5, "windows":[tab(TAB, PANE)]});
    let mut blocks = vec![json!({"block_id":PANE, "placement":"placed", "window_id":TAB})];
    match change {
        BetweenReads::FloatingBlock => {
            shown["windows"][0]["layers"]
                .as_array_mut()
                .unwrap()
                .push(json!({"kind":"floating", "blocks":[{"block_id":"float"}]}));
            // The window ID identifies the tab even if Rex reports another placement value.
            blocks.push(json!({"block_id":"float", "placement":"floating", "window_id":TAB}));
        }
        BetweenReads::DetachedBlock => blocks.push(json!({"block_id":"helper", "placement":"detached"})),
        BetweenReads::BlockInAnotherTab => {
            blocks.push(json!({"block_id":"peer-shell", "placement":"placed", "window_id":"new"}));
        }
        BetweenReads::WrongBlock => blocks[0]["block_id"] = json!("replacement"),
        _ => (),
    }
    let mut fresh = shown.clone();
    if matches!(change, BetweenReads::PeerTab | BetweenReads::NewerRevision) {
        fresh["revision"] = json!(6);
    }
    if matches!(change, BetweenReads::PeerTab) {
        fresh["windows"].as_array_mut().unwrap().push(tab("new", "peer-shell"));
    }
    let destroy = matches!(change, BetweenReads::Nothing | BetweenReads::FloatingBlock);
    let mut methods = Vec::new();
    let mut wait = Duration::from_secs(5);
    loop {
        let call = next_request(&mut peer, wait).await;
        assert_eq!(call["type"], "request");
        let method = call["method"].as_str().unwrap();
        assert!(!methods.iter().any(|seen| seen == method), "unexpected repeat: {method}");
        methods.push(method.to_owned());
        let target = json!({"session_id":SESSION});
        let payload = match method {
            "session.attach" => {
                assert_eq!(call["payload"], target);
                json!({"view":shown})
            }
            "session.list" => {
                assert_eq!(call["payload"], json!({}));
                if matches!(change, BetweenReads::NoOtherSession) {
                    json!({"sessions":[target]})
                } else {
                    json!({"sessions":[target, {"session_id":"standby"}]})
                }
            }
            "session.list_blocks" => {
                assert_eq!(call["payload"], target);
                if matches!(change, BetweenReads::UnansweredInventory) {
                    wait = Duration::from_secs(3);
                    continue;
                }
                json!({"blocks":blocks})
            }
            "session.view" => {
                assert_eq!(call["payload"], target);
                fresh.clone()
            }
            "session.destroy" | "session.close_window" | "block.close" => {
                if destroy {
                    assert_eq!(method, "session.destroy");
                    assert_eq!(call["payload"], json!({"session_id":SESSION, "undoable_for_secs":60}));
                } else {
                    assert_eq!(method, close_method, "must not destroy the session");
                    let mut expected = close_payload.clone();
                    expected["undoable_for_secs"] = json!(60);
                    assert_eq!(call["payload"], expected);
                }
                // A newer close reply must not schedule a second attempt to destroy the session.
                json!({"revision":7})
            }
            _ => panic!("unexpected request: {call}"),
        };
        let response = if matches!(change, BetweenReads::Refusal(failed) if failed == method) {
            json!({"type":"response", "id":call["id"], "error":{"code":"conflict", "message":"read refused"}})
        } else {
            json!({"type":"response", "id":call["id"], "payload":payload})
        };
        peer.send(Message::text(response.to_string())).await.unwrap();
        if method == "session.destroy" || method == close_method {
            break;
        }
    }
    timeout(Duration::from_secs(1), worker).await.expect("unexpected requests after the close").unwrap();
    if destroy {
        assert!(matches!(results.try_recv().unwrap(), Msg::SessionEnding { session, .. } if session == SESSION));
    }
    assert!(results.try_recv().is_err());
    ctl.close();

    let mut expected = vec!["session.attach", "session.list"];
    if !matches!(change, BetweenReads::NoOtherSession) {
        expected.push("session.list_blocks");
        if !matches!(
            change,
            BetweenReads::DetachedBlock
                | BetweenReads::BlockInAnotherTab
                | BetweenReads::Refusal("session.list_blocks")
                | BetweenReads::UnansweredInventory
                | BetweenReads::WrongBlock
        ) {
            expected.push("session.view");
        }
    }
    expected.push(if destroy { "session.destroy" } else { close_method });
    assert_eq!(methods, expected);
}

#[tokio::test]
async fn last_tab_alone_ends_the_session_undoably() {
    last_tab_close(BetweenReads::Nothing).await;
}

#[tokio::test]
async fn a_float_in_the_last_tab_is_part_of_the_undoable_close() {
    last_tab_close(BetweenReads::FloatingBlock).await;
}

#[tokio::test]
async fn a_block_in_another_tab_keeps_the_session() {
    last_tab_close(BetweenReads::BlockInAnotherTab).await;
}

#[tokio::test]
async fn a_detached_block_keeps_the_session() {
    last_tab_close(BetweenReads::DetachedBlock).await;
}

#[tokio::test]
async fn a_peer_tab_added_before_the_final_view_keeps_the_session() {
    last_tab_close(BetweenReads::PeerTab).await;
}

#[tokio::test]
async fn a_new_revision_keeps_the_session_even_with_the_same_tab() {
    last_tab_close(BetweenReads::NewerRevision).await;
}

#[tokio::test]
async fn a_refused_lookup_only_closes_the_tab() {
    for method in ["session.list_blocks", "session.view"] {
        last_tab_close(BetweenReads::Refusal(method)).await;
    }
}

#[tokio::test]
async fn an_unanswered_inventory_only_closes_the_tab() {
    last_tab_close(BetweenReads::UnansweredInventory).await;
}

#[tokio::test]
async fn last_pane_alone_ends_the_session_undoably() {
    last_close(CloseTarget::Pane, BetweenReads::Nothing).await;
}

#[tokio::test]
async fn a_detached_sibling_only_closes_the_addressed_pane() {
    last_close(CloseTarget::Pane, BetweenReads::DetachedBlock).await;
}

#[tokio::test]
async fn a_detached_target_still_gets_one_undoable_pane_close() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let (method, payload) = CloseTarget::Pane.request();
    let close = UndoableClose::new(method, payload, connection, ImplicitEnd::new(LastTabClosing::CloseSession));
    let mut worker = tokio::spawn(async move { close.run_close(&replies, &attachments).await });

    let attach = next_request(&mut peer, Duration::from_secs(2)).await;
    assert_eq!(attach["method"], "session.attach");
    // A peer detached PANE before Rex read this view. Only its sibling is placed.
    let view = json!({"session_id":SESSION, "revision":6, "windows":[tab(TAB, "sibling")]});
    peer.send(Message::text(json!({"type":"response", "id":attach["id"], "payload":{"view":view}}).to_string()))
        .await
        .unwrap();

    let call = tokio::select! {
        call = next_request(&mut peer, Duration::from_secs(2)) => call,
        _ = &mut worker => panic!("close finished without sending block.close for the detached pane"),
    };
    assert_eq!(call["method"], "block.close");
    assert_eq!(call["payload"], json!({"session_id":SESSION, "block_id":PANE, "undoable_for_secs":60}));
    peer.send(Message::text(json!({"type":"response", "id":call["id"], "payload":{"revision":7}}).to_string()))
        .await
        .unwrap();
    assert!(!timeout(Duration::from_secs(2), worker).await.unwrap().unwrap().outcome_unknown);
    assert!(results.try_recv().is_err());
    assert!(timeout(Duration::from_millis(100), peer.next()).await.is_err(), "no further close can be sent");
    ctl.close();
}

#[tokio::test]
async fn a_changed_view_only_closes_the_addressed_pane() {
    last_close(CloseTarget::Pane, BetweenReads::NewerRevision).await;
}

#[tokio::test]
async fn an_unanswered_inventory_only_closes_the_addressed_pane() {
    last_close(CloseTarget::Pane, BetweenReads::UnansweredInventory).await;
}

#[tokio::test]
async fn a_different_sole_block_in_inventory_does_not_end_the_session() {
    last_close(CloseTarget::Pane, BetweenReads::WrongBlock).await;
}

#[tokio::test]
async fn closing_the_last_pane_in_the_only_session_keeps_the_session() {
    last_close(CloseTarget::Pane, BetweenReads::NoOtherSession).await;
}

#[tokio::test]
async fn confirmed_session_close_refuses_a_new_detached_pane() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let close = UndoableClose::session(json!({"session_id": SESSION}), connection, false)
        .confirmed_at(3, Some(&json!({"blocks":[{"block_id":PANE}]})));
    let worker = tokio::spawn(async move { close.run_close(&replies, &attachments).await });
    let attach = next_request(&mut peer, Duration::from_secs(2)).await;
    assert_eq!(attach["method"], "session.attach");
    peer.send(Message::text(
        json!({"type":"response", "id":attach["id"], "payload":{
            "view":{"session_id":SESSION, "revision":3, "active_window_id":TAB, "windows":[tab(TAB,PANE)]}
        }})
        .to_string(),
    ))
    .await
    .unwrap();
    let inventory = next_request(&mut peer, Duration::from_secs(2)).await;
    assert_eq!(inventory["method"], "session.list_blocks");
    peer.send(Message::text(
        json!({"type":"response", "id":inventory["id"], "payload":{
            "blocks":[{"block_id":PANE},{"block_id":"new-detached"}]
        }})
        .to_string(),
    ))
    .await
    .unwrap();
    timeout(Duration::from_secs(2), worker).await.unwrap().unwrap();
    assert!(matches!(results.try_recv(), Ok(Msg::Status(error))
        if error == "The session’s panes changed or couldn’t be checked. Choose Close Session again."));
    assert!(timeout(Duration::from_millis(100), peer.next()).await.is_err(), "no destroy can be sent");
    ctl.close();
}

#[tokio::test]
async fn confirmed_close_names_the_command_when_the_view_changes() {
    for (method, label) in
        [("session.close_window", "Close Tab"), ("block.close", "Close Pane"), ("session.destroy", "Close Session")]
    {
        changed_view_close_notice(method, label).await;
    }
}

#[tokio::test]
async fn a_close_the_server_refuses_names_what_stayed_open() {
    for (method, target) in [("session.close_window", "tab"), ("block.close", "pane"), ("session.destroy", "session")] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
        let connection = ctl.connection();
        let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
        let (replies, mut results) = mpsc::unbounded_channel();
        let payload = json!({"session_id":SESSION,"window_id":TAB,"block_id":PANE});
        let mut close = UndoableClose::new(method, payload, connection, ImplicitEnd::new(LastTabClosing::KeepSession));
        // A tab window gets the same notice as the main window.
        close.presenter_tab = Some(TAB.into());
        let worker = tokio::spawn(async move { close.run_close(&replies, &attachments).await });
        let wait = Duration::from_secs(2);
        let attach = next_request(&mut peer, wait).await;
        let view = json!({"session_id":SESSION, "revision":3, "windows":[tab(TAB, PANE)]});
        respond(&mut peer, &attach, json!({"view":view})).await;
        let call = next_request(&mut peer, wait).await;
        assert_eq!(call["method"], method);
        let error = json!({"type":"response", "id":call["id"], "error":{"code":"conflict", "message":"close refused"}});
        peer.send(Message::text(error.to_string())).await.unwrap();
        assert!(!timeout(wait, worker).await.unwrap().unwrap().outcome_unknown);
        let Ok(Msg::Status(notice)) = results.try_recv() else { panic!("expected a close notice") };
        assert!(notice.starts_with(&format!("Couldn’t close the {target}: ")), "{notice}");
        assert!(notice.contains("close refused") && !notice.contains(method), "{notice}");
        ctl.close();
    }
}

#[tokio::test]
async fn a_changed_connection_is_reported_without_an_api_method() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let expected = "Couldn’t close the tab: The Rex connection changed";
    let (request, payload) = CloseTarget::Tab.request();
    let unsent = ctl.call_on_connection(connection + 1, request, payload.clone()).await.unwrap_err();
    assert_eq!(failure_notice(request, &unsent, false), expected);

    let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let close = UndoableClose::new(request, payload, connection, ImplicitEnd::new(LastTabClosing::KeepSession));
    let worker = tokio::spawn(async move { close.run_close(&replies, &attachments).await });
    let wait = Duration::from_secs(2);
    assert_eq!(next_request(&mut peer, wait).await["method"], "session.attach");
    drop(peer);
    assert!(!timeout(wait, worker).await.unwrap().unwrap().outcome_unknown, "the close was never sent");
    assert!(matches!(results.try_recv(), Ok(Msg::Status(notice)) if notice == expected));
    ctl.close();
}

async fn changed_view_close_notice(method: &'static str, label: &str) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let close = UndoableClose::new(
        method,
        json!({"session_id":SESSION,"window_id":TAB,"block_id":PANE}),
        connection,
        ImplicitEnd::new(LastTabClosing::KeepSession),
    )
    .confirmed_at(3, None);
    let worker = tokio::spawn(async move { close.run_close(&replies, &attachments).await });
    let attach = next_request(&mut peer, Duration::from_secs(2)).await;
    peer.send(Message::text(
        json!({"type":"response", "id":attach["id"], "payload":{
            "view":{"session_id":SESSION, "revision":4, "active_window_id":TAB, "windows":[tab(TAB,PANE)]}
        }})
        .to_string(),
    ))
    .await
    .unwrap();
    timeout(Duration::from_secs(2), worker).await.unwrap().unwrap();
    let Ok(Msg::Status(error)) = results.try_recv() else { panic!("expected a close notice") };
    assert_eq!(error, format!("The session changed. Choose {label} again."));
    assert!(timeout(Duration::from_millis(100), peer.next()).await.is_err(), "no close can be sent");
    ctl.close();
}

#[tokio::test]
async fn a_changed_float_group_does_not_submit_later_panes() {
    use std::sync::{Arc, atomic::AtomicBool};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, _results) = mpsc::unbounded_channel();
    let gate = Arc::new(AtomicBool::new(false));
    let first = UndoableClose::new(
        "block.close",
        json!({"session_id":SESSION,"block_id":PANE}),
        connection,
        ImplicitEnd::new(LastTabClosing::KeepSession),
    )
    .in_layer("float")
    .confirmed_at(3, None)
    .in_group(gate.clone(), true);
    let next = UndoableClose::new(
        "block.close",
        json!({"session_id":SESSION,"block_id":PEER_PANE}),
        connection,
        ImplicitEnd::new(LastTabClosing::KeepSession),
    )
    .in_layer("float")
    .in_group(gate, false);
    let worker = tokio::spawn(async move {
        first.run_close(&replies, &attachments).await;
        next.run_close(&replies, &attachments).await;
    });
    let attach = next_request(&mut peer, Duration::from_secs(2)).await;
    peer.send(Message::text(
        json!({"type":"response", "id":attach["id"], "payload":{
            "view":{"session_id":SESSION, "revision":4, "active_window_id":TAB, "windows":[tab(TAB,PANE)]}
        }})
        .to_string(),
    ))
    .await
    .unwrap();
    timeout(Duration::from_secs(2), worker).await.unwrap().unwrap();
    assert!(timeout(Duration::from_millis(100), peer.next()).await.is_err(), "no pane close can be sent");
    ctl.close();
}

#[tokio::test]
async fn a_job_started_while_an_idle_close_waited_prevents_submission() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let connection = ctl.connection();
    let attachments = Attachments::new(ctl.clone(), connection, SESSION.into());
    let (replies, mut results) = mpsc::unbounded_channel();
    let mut close = UndoableClose::new(
        "session.close_window",
        json!({"session_id":SESSION,"window_id":TAB}),
        connection,
        ImplicitEnd::new(LastTabClosing::KeepSession),
    )
    .confirmed_at(3, None);
    close.idle = Some((PANE.to_owned(), 4));
    let worker = tokio::spawn(async move { close.run_close(&replies, &attachments).await });
    let shell =
        json!({"block_id":PANE,"flavor":"com.superlogical.terminal.shell","placement":"placed","window_id":TAB});
    let tab = json!({"window_id":TAB,"layers":[{"kind":"tiled","blocks":[shell]}]});
    for _ in 0..4 {
        let call = next_request(&mut peer, Duration::from_secs(2)).await;
        let payload = match call["method"].as_str().unwrap() {
            "session.attach" => json!({"view":{"session_id":SESSION,"revision":3,"windows":[tab]}}),
            "session.list_blocks" => json!({"blocks":[shell]}),
            "block.method" => match call["payload"]["method"].as_str().unwrap() {
                "program_status" => json!({"records":[]}),
                "process" => {
                    json!({"child":{"pid":4,"name":"bash","path":"/bin/bash","argv0":"-bash"},"foreground":{"pid":5,"name":"sleep"}})
                }
                other => panic!("unexpected read {other}"),
            },
            other => panic!("unexpected request {other}"),
        };
        peer.send(Message::text(json!({"type":"response","id":call["id"],"payload":payload}).to_string()))
            .await
            .unwrap();
    }
    timeout(Duration::from_secs(2), worker).await.unwrap().unwrap();
    let Ok(Msg::Status(error)) = results.try_recv() else { panic!("expected a close notice") };
    assert_eq!(error, "Work changed or couldn’t be checked. Choose Close Tab again.");
    assert!(timeout(Duration::from_millis(100), peer.next()).await.is_err(), "no close can be sent");
    ctl.close();
}
