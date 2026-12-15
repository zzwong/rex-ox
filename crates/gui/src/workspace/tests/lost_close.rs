use super::{
    accept_test_terminal_generation, connect_test_peer, install_test_terminal_control, reconnect_test_peer,
    test_workspace_root_at,
};
use crate::{
    attachments::{Attachments, UndoConsent},
    updates::restart::{self, Blocked},
    workspace::creation_tests::{answer, request},
};
use gpui_kit::TestAppContext;
use serde_json::json;
use std::time::Duration;
use tokio::{
    net::TcpListener,
    runtime::Handle,
    time::{advance, pause, resume, timeout},
};

#[tokio::test]
async fn lost_close_after_disconnect_allows_explicit_restart() {
    lost_close(false).await;
}

#[tokio::test]
async fn lost_close_after_timeout_releases_the_hidden_attachment_on_resume() {
    lost_close(true).await;
}

async fn lost_close(timeout_first: bool) {
    let mut app = TestAppContext::single();
    app.update(|cx| restart::Restart::default().install(true, cx));
    let window = app.add_window(|w, cx| test_workspace_root_at(&Handle::current(), "/lab/server.sock", w, cx));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let first = ctl.connection();
    let gate = Attachments::new(ctl.clone(), first, "fixture".into());
    window
        .update(&mut app, |ws, _, _| {
            install_test_terminal_control(ws, ctl.clone(), Handle::current(), |error| panic!("{error}"));
            ws.attachments = Some(gate.clone());
        })
        .unwrap();
    let before = UndoConsent::through_now();
    let wait = Duration::from_secs(5);
    let mut tx = gate.begin(first).await.unwrap();
    let (attached, ()) = tokio::join!(tx.attach_without_ownership("other"), async {
        let attach = timeout(wait, request(&mut peer)).await.unwrap();
        assert_eq!(attach["method"], "session.attach");
        answer(&mut peer, &attach, json!({"payload":{"view":{}}})).await;
    });
    attached.unwrap();
    let method = "session.close_window";
    let payload = json!({"session_id":"other", "window_id":"tab", "undoable_for_secs":60});
    let close = tx.socket.request_close(method, payload);
    assert_eq!(timeout(wait, request(&mut peer)).await.unwrap()["method"], method);
    let result = if timeout_first {
        pause();
        let result = close.await;
        resume();
        assert!(result.1.is_some());
        drop(peer);
        result
    } else {
        drop(peer);
        timeout(wait, close).await.unwrap()
    };
    tx.finish_close(method, "other", Duration::from_secs(61), result).await.unwrap_err();
    drop(tx);
    let mut peer = reconnect_test_peer(&listener, &ctl, true).await;
    let mut tx = gate.reconnect(ctl.connection(), first).await.unwrap();
    window.update(&mut app, |ws, _, _| accept_test_terminal_generation(ws, true)).unwrap();
    tx.clear_history().await;
    drop(tx);
    let lost = app.update(restart::blocked).unwrap();
    assert_eq!(app.update(|cx| restart::blocked_with(before, cx)), Some(lost));
    if !timeout_first {
        let consent = UndoConsent::through_now();
        assert_eq!(app.update(|cx| restart::blocked_with(consent, cx)), None);
        assert!(lost.reason().contains("reply was lost") && lost.reason().contains("restart now"));
        let mut tx = gate.begin(ctl.connection()).await.unwrap();
        tx.finish_close("block.close", "fixture", Duration::from_secs(61), (Ok(json!({})), None)).await.unwrap();
        assert!(app.update(|cx| restart::blocked_with(consent, cx)).is_some());
        return;
    }

    // Keep the resumed control inside its silence limit. These reads also
    // catch a duplicate close or a detach before the longest hold expires.
    for seconds in [40; 14].into_iter().chain([35]) {
        pause();
        advance(Duration::from_secs(seconds)).await;
        resume();
        let read = ctl.request("session.list", json!({}));
        let next = timeout(wait, request(&mut peer)).await.unwrap();
        assert_eq!(next["method"], "session.list");
        answer(&mut peer, &next, json!({"payload":{}})).await;
        timeout(wait, read).await.unwrap().unwrap();
    }
    assert_eq!(app.update(restart::blocked), Some(lost));
    pause();
    advance(Duration::from_secs(6)).await;
    resume();
    assert_eq!(app.update(restart::blocked), None);
    let detach = timeout(wait, request(&mut peer)).await.unwrap();
    assert_eq!(detach["method"], "session.detach");
    assert_eq!(detach["payload"]["session_id"], "other");
    answer(&mut peer, &detach, json!({"payload":{}})).await;
}

#[test]
fn undo_wait_describes_automatic_expiry() {
    assert_eq!(Blocked::UndoClose.reason(), "Waiting until Undo Close expires.");
}
