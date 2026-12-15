use super::{
    TestPeer, accept_test_stream_as, accept_test_terminal_generation, connect_test_peer, install_test_terminal_control,
    reconnect_test_peer, test_workspace_root_at,
};
use crate::{
    attachments::{Attachments, UndoConsent},
    updates::restart::{self, Blocked},
    workspace::creation_tests::{answer, request},
};
use gpui_kit::TestAppContext;
use rex_core::control::{self, Control};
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
        assert_eq!(lost, Blocked::LostClose);
        let mut tx = gate.begin(ctl.connection()).await.unwrap();
        tx.finish_close("block.close", "fixture", Duration::from_secs(61), (Ok(json!({})), None)).await.unwrap();
        assert!(app.update(|cx| restart::blocked_with(consent, cx)).is_some());
        return;
    }

    // Ten minutes from the disconnect is too soon if Rex applied the
    // close after the reply path broke.
    advance_connected(&ctl, &mut peer, 610).await;
    assert_eq!(app.update(restart::blocked), Some(lost));
    pause();
    advance(Duration::from_secs(7)).await;
    resume();
    assert_eq!(app.update(restart::blocked), None);
    let detach = timeout(wait, request(&mut peer)).await.unwrap();
    assert_eq!(detach["method"], "session.detach");
    assert_eq!(detach["payload"]["session_id"], "other");
    answer(&mut peer, &detach, json!({"payload":{}})).await;
}

async fn advance_connected(ctl: &Control, peer: &mut TestPeer, mut seconds: u64) {
    // Keep the mock inside the silence limit. Each read also checks for a
    // duplicate close or a detach before the last hold expires.
    let wait = Duration::from_secs(5);
    while seconds > 0 {
        let step = seconds.min(40);
        seconds -= step;
        pause();
        advance(Duration::from_secs(step)).await;
        resume();
        let read = ctl.request("session.list", json!({}));
        let next = timeout(wait, request(peer)).await.unwrap();
        assert_eq!(next["method"], "session.list");
        answer(peer, &next, json!({"payload":{}})).await;
        timeout(wait, read).await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn shortened_undo_hold_rearms_cleanup_on_the_resumed_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let first = ctl.connection();
    let gate = Attachments::new(ctl.clone(), first, "fixture".into());
    let mut tx = gate.begin(first).await.unwrap();
    let lease = Duration::from_secs(601);
    let missing = control::Unanswered { waited: Duration::from_secs(15) };
    tx.finish_close("block.close", "other", lease, (Err(missing.into()), None)).await.unwrap_err();
    advance_connected(&ctl, &mut peer, 40).await;
    tx.finish_close("block.close", "other", lease, (Ok(json!({})), None)).await.unwrap();
    drop(tx);
    drop(peer);
    let mut peer = reconnect_test_peer(&listener, &ctl, true).await;
    // Resume schedules only the later confirmed deadline. Empty Undo
    // shortens it to the lost reply's still-live deadline on this socket.
    gate.reconnect(ctl.connection(), first).await.unwrap().clear_history().await;
    advance_connected(&ctl, &mut peer, 560).await;
    pause();
    advance(Duration::from_secs(18)).await;
    resume();
    let detach = timeout(Duration::from_secs(2), request(&mut peer)).await.expect("shorter deadline must detach");
    assert_eq!(detach["method"], "session.detach");
    assert_eq!(detach["payload"]["session_id"], "other");
    answer(&mut peer, &detach, json!({"payload":{}})).await;
}

#[tokio::test]
async fn inconsistent_resume_clears_the_old_clients_pending_close() {
    use crate::workspace::control_state::{Back, ControlState};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctl, _events, mut peer) = connect_test_peer(&listener).await;
    let first = ctl.connection();
    let gate = Attachments::new(ctl.clone(), first, "fixture".into());
    let mut tx = gate.begin(first).await.unwrap();
    let payload = json!({"session_id":"fixture", "window_id":"tab", "undoable_for_secs":60});
    let reply = tx.socket.request_close("session.close_window", payload);
    let wait = Duration::from_secs(5);
    assert_eq!(timeout(wait, request(&mut peer)).await.unwrap()["method"], "session.close_window");
    pause();
    let result = reply.await;
    resume();
    tx.finish_close("session.close_window", "fixture", Duration::from_secs(61), result).await.unwrap_err();
    assert!(gate.undo_block(Default::default()).is_some());
    let mut state = ControlState::opening("/lab/server.sock".into());
    let bootstrap = state.begin_bootstrap(first);
    state.install(bootstrap, ctl.clone());
    // Hold the transaction until the new handshake supersedes the observer.
    drop(peer);
    let (stream, _) = timeout(wait, listener.accept()).await.unwrap().unwrap();
    let _replacement = accept_test_stream_as(stream, true, 1_048_576, "other-client").await;
    timeout(wait, ctl.wait_up()).await.unwrap();
    drop(tx);
    let tx = gate.reconnect(ctl.connection(), first).await.unwrap();
    assert!(gate.undo_block(Default::default()).is_none());
    assert!(!tx.is_showing("fixture"), "a different client needs its own direct attach");
    let Back::Accepted { admitted, client_since } = state.observe_back(ctl.connection(), true) else {
        panic!("expected the current handshake");
    };
    assert_eq!(client_since, ctl.connection());
    assert!(!state.accept_back(admitted).continuous());
}

#[test]
fn lost_close_wait_names_the_command_to_restart_sooner() {
    assert_eq!(
        Blocked::LostClose.reason(),
        "A close reply was lost. Waiting up to 10 minutes and 16 seconds for Undo Close to expire. To restart sooner, choose Install Update and Relaunch in the Command Palette."
    );
}

#[test]
fn undo_wait_describes_automatic_expiry() {
    assert_eq!(Blocked::UndoClose.reason(), "Waiting until Undo Close expires.");
}
