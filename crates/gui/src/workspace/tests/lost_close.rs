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
use rex_core::control::Control;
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
async fn lost_close_after_timeout_keeps_the_hidden_attachment_until_a_fresh_client() {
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
    let (mut tx, resumed) = gate.reconnect(ctl.connection(), first).await.unwrap();
    assert!(resumed);
    window.update(&mut app, |ws, _, _| accept_test_terminal_generation(ws, true)).unwrap();
    tx.clear_history().await;
    drop(tx);
    let lost = app.update(restart::blocked).unwrap();
    assert_eq!(app.update(|cx| restart::blocked_with(before, cx)), Some(lost));
    // Even after the longest hold, the server might only now apply the close.
    advance_connected(&ctl, &mut peer, 720).await;
    assert_eq!(app.update(restart::blocked), Some(Blocked::LostClose));
    let consent = UndoConsent::through_now();
    assert_eq!(app.update(|cx| restart::blocked_with(consent, cx)), None);
    let mut tx = gate.begin(ctl.connection()).await.unwrap();
    tx.finish_close("block.close", "fixture", Duration::from_secs(61), (Ok(json!({})), None)).await.unwrap();
    assert!(app.update(|cx| restart::blocked_with(consent, cx)).is_some());
    drop(tx);
    drop(peer);
    let _fresh = reconnect_test_peer(&listener, &ctl, false).await;
    let epoch = ctl.connection();
    let (tx, resumed) = gate.reconnect(epoch, epoch).await.unwrap();
    assert!(!resumed);
    assert!(!tx.is_showing("fixture"));
    assert!(gate.undo_block(Default::default()).is_none());
}

async fn advance_connected(ctl: &Control, peer: &mut TestPeer, mut seconds: u64) {
    // Keep the mock inside the silence limit. The next request must be
    // our read, never a repeated close or a detach.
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
async fn inconsistent_resume_clears_the_old_clients_pending_close() {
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
    // Hold the transaction until the new handshake supersedes the observer.
    drop(peer);
    let (stream, _) = timeout(wait, listener.accept()).await.unwrap().unwrap();
    let _replacement = accept_test_stream_as(stream, true, 1_048_576, "other-client").await;
    timeout(wait, ctl.wait_up()).await.unwrap();
    drop(tx);
    let (tx, resumed) = gate.reconnect(ctl.connection(), first).await.unwrap();
    assert!(!resumed);
    assert!(gate.undo_block(Default::default()).is_none());
    assert!(!tx.is_showing("fixture"), "a different client needs its own direct attach");
}

#[tokio::test]
async fn unix_relay_replacement_preserves_the_resumed_workspace_and_undo() {
    use super::accept_test_stream;
    use crate::workspace::control_state::{Back, ControlState};
    use tokio::{
        net::{TcpStream, UnixListener},
        process::Command,
    };

    // The listener must be created in a separate process for SO_PEERCRED to
    // change. Connect to the mock server only after the Unix socket is ready.
    const SOCKET: &str = "REX_OX_TEST_RELAY_SOCKET";
    const PORT: &str = "REX_OX_TEST_RELAY_PORT";
    if let Some(path) = std::env::var_os(SOCKET) {
        let listener = UnixListener::bind(path).unwrap();
        let port: u16 = std::env::var(PORT).unwrap().parse().unwrap();
        let mut server = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (mut client, _) = listener.accept().await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("relay.sock");
    let endpoint = format!("unix://{}", socket.display());
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay = || async {
        let module = module_path!().split_once("::").unwrap().1;
        let test = format!("{module}::unix_relay_replacement_preserves_the_resumed_workspace_and_undo");
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test])
            .env(SOCKET, &socket)
            .env(PORT, server.local_addr().unwrap().port().to_string())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        (child, server.accept().await.unwrap().0)
    };
    timeout(Duration::from_secs(10), async {
        let (mut old, stream) = relay().await;
        let (control, mut peer) = tokio::join!(Control::connect(&endpoint), accept_test_stream(stream, false));
        let (ctl, _events) = control.unwrap();
        let first = ctl.connection();
        assert_eq!(ctl.local_peer_pid(first), old.id());
        let mut state = ControlState::opening(endpoint);
        let bootstrap = state.begin_bootstrap(first);
        state.install(bootstrap, ctl.clone());
        let gate = Attachments::new(ctl.clone(), first, "fixture".into());
        let mut tx = gate.begin(first).await.unwrap();
        let payload = json!({"session_id":"fixture", "window_id":"tab", "undoable_for_secs":60});
        let (closed, ()) = tokio::join!(tx.close("session.close_window", "fixture", payload), async {
            let close = request(&mut peer).await;
            answer(&mut peer, &close, json!({"payload":{}})).await;
        });
        closed.unwrap();
        drop(tx);
        drop(peer);
        assert!(old.wait().await.unwrap().success());
        std::fs::remove_file(&socket).unwrap();
        let (mut replacement, stream) = relay().await;
        let peer = accept_test_stream(stream, true).await;
        ctl.wait_up().await;
        let second = ctl.connection();
        assert_eq!(ctl.local_peer_pid(second), replacement.id());
        assert!(!ctl.same_client_on_connection(first, second), "process-bound checks must still reject a new PID");
        let Back::Accepted { admitted, client_since } = state.observe_back(second, true) else {
            panic!("expected the resumed handshake");
        };
        assert!(state.accept_back(admitted).continuous());
        let (tx, resumed) = gate.reconnect(second, client_since).await.unwrap();
        assert!(resumed);
        assert!(tx.is_showing("fixture"));
        assert!(gate.undo_block(Default::default()).is_some());
        ctl.close();
        drop(peer);
        assert!(replacement.wait().await.unwrap().success());
    })
    .await
    .expect("relay handoff did not finish");
}

#[test]
fn lost_close_wait_names_the_command_to_restart_sooner() {
    assert_eq!(
        Blocked::LostClose.reason(),
        "A close reply was lost. To protect Undo Close, Rex Ox won't restart automatically. Choose Install Update and Relaunch in the Command Palette to continue."
    );
}

#[test]
fn undo_wait_describes_automatic_expiry() {
    assert_eq!(Blocked::UndoClose.reason(), "Waiting until Undo Close expires.");
}
