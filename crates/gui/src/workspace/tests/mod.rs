mod close_click;
mod close_empty_session;
mod close_host_switch;
mod connection_epoch;
pub(super) mod drag_resize;
mod link_status;
mod local_shortcuts;
mod lost_close;
mod main_sequences;
mod program_status;
mod quick_toolbar;
mod restart;
mod script_question_routing;
mod settings_actions;
mod stage_scope;
mod tab_transition;
mod terminal_input;

use std::sync::Arc;

use gpui_kit::Modifiers;
use rex_core::control::API_REVISION;
use serde_json::json;

use super::{switching::SessionTarget, *};
use crate::settings::ToolbarLayout;

pub(crate) use super::host_sidebar::tests::seed_reconnecting_host as seed_test_reconnecting_host;

pub(crate) fn seed_test_terminal_follower(ws: &mut Workspace, block: &str) {
    ws.terminals.install_test_follower(block);
}

pub(crate) fn feed_test_terminal(ws: &mut Workspace, block: &str, bytes: &[u8]) {
    let from = if ws.terminals.follows(block) {
        ws.terminals.test_follower(block)
    } else {
        ws.terminals.install_test_follower(block)
    };
    ws.on_data(from.data(DataMsg::Chunk { block: block.to_owned(), bytes: bytes.to_vec() }), std::convert::identity);
    ws.publish_test_parked_frame(block);
}

pub(crate) fn replace_test_terminal_stream(ws: &mut Workspace, block: &str, snapshot: Vec<u8>) {
    let from = ws.terminals.install_test_follower(block);
    ws.on_data(from.data(DataMsg::Open { block: block.to_owned(), nonce: 1 }), std::convert::identity);
    ws.on_data(from.data(DataMsg::Chunk { block: block.to_owned(), bytes: snapshot }), std::convert::identity);
}

/// Shows a local mirror for `block` with no stream behind it, as a mirror
/// kept across a fresh client is. Its follower, if any, is left alone.
pub(crate) fn install_test_mirror(ws: &mut Workspace, block: &str, pane: Pane) {
    ws.terminals.install_fixture(block, pane);
}

/// A ready snapshot of a terminal showing `text`, as a stream's Open sends it.
pub(crate) fn test_terminal_snapshot(cols: u16, rows: u16, text: &[u8]) -> Vec<u8> {
    let options = ghostty_vt::terminal::Options { cols, rows, max_scrollback: 1000 };
    let mut terminal = ghostty_vt::Terminal::new(options).unwrap();
    terminal.vt_write(text);
    ghostty_vt::snapshot::encode(&terminal).unwrap().to_vec()
}

/// The inbox, the number of followers and the block's own follower, so a
/// fixture can check that drawing or selecting left registration alone.
pub(crate) fn test_terminal_registration(
    ws: &Workspace,
    block: &str,
) -> (u64, usize, Option<impl Eq + std::fmt::Debug + use<>>) {
    let follower = ws.terminals.follows(block).then(|| ws.terminals.test_follower(block).install());
    (ws.terminals.inbox_generation(), ws.terminals.installed_count(), follower)
}

pub(crate) fn pin_test_quick_tab(ws: &mut Workspace) {
    ws.role = WorkspaceRole::Quick;
    ws.surface.selected_tab = Some(ws.main_tab_id().unwrap().to_owned());
}

pub(crate) fn focused_pane_view(flavor: &str) -> Value {
    let mut block = json!({"block_id":"b1", "flavor":flavor});
    if flavor == session::SHELL_FLAVOR || flavor.starts_with(session::TERMINAL_CREATOR) {
        block["ui"] = json!(["terminal"]);
    }
    json!({"active_window_id":"w1", "windows":[{
        "window_id":"w1", "focused_block_id":"b1",
        "layers":[{"blocks":[block]}],
    }]})
}

pub(crate) async fn test_control_peer() -> (Control, mpsc::UnboundedReceiver<control::Event>, TestPeer) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    connect_test_peer(&listener).await
}

pub(crate) use super::open_target::tests::{fixture_with_revision as with_terminal_forward_fixture, show_link_prompt};

pub(crate) type TestPeer = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// Install a terminal peer for tests of the transport, without changing the root's endpoint
/// or installing the attachment gate needed to process Back.
pub(crate) fn install_test_terminal_peer(ws: &mut Workspace) -> (tokio::runtime::Runtime, TestPeer) {
    let (rt, _, peer) = install_test_terminal_peer_with_report(ws, |err| panic!("{err}"));
    (rt, peer)
}

pub(crate) fn install_ordered_test_terminal_peer(ws: &mut Workspace) -> (tokio::runtime::Runtime, TestPeer) {
    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
    start_ordered_worker(ws, &rt);
    (rt, peer)
}

pub(crate) struct TestOrderedQueue(super::ordered_queue::OrderedRx);

impl TestOrderedQueue {
    pub(crate) fn take_close(
        &mut self,
    ) -> Option<(&'static str, serde_json::Value, rex_core::session::close::UndoHold)> {
        match self.0.try_recv() {
            Ok(super::ordered_queue::Ordered::Close(close, _)) => {
                let (method, payload) = close.test_request();
                Some((method, payload.clone(), close.test_hold()))
            }
            Ok(_) => panic!("expected a close request"),
            Err(_) => None,
        }
    }

    pub(crate) fn is_empty(&mut self) -> bool {
        self.0.try_recv().is_err()
    }

    fn holds_close(&mut self) -> bool {
        std::iter::from_fn(|| self.0.try_recv().ok())
            .any(|queued| matches!(queued, super::ordered_queue::Ordered::Close(..)))
    }
}

pub(crate) fn install_test_ordered_queue(ws: &mut Workspace) -> TestOrderedQueue {
    let (tx, rx) = super::ordered_queue::channel();
    ws.ordered_tx = Some(tx);
    TestOrderedQueue(rx)
}

pub(super) fn start_ordered_worker(ws: &mut Workspace, rt: &tokio::runtime::Runtime) -> mpsc::UnboundedReceiver<Msg> {
    let (tx, rx) = super::ordered_queue::channel();
    ws.ordered_tx = Some(tx);
    let (reply, replies) = mpsc::unbounded_channel();
    rt.spawn(super::ordered_queue::run_ordered(
        rx,
        ws.installed_control().unwrap().clone(),
        ws.attachments.clone().unwrap(),
        reply,
        ws.incarnation(),
    ));
    replies
}

pub(crate) fn install_test_terminal_peer_with_short_reply_deadline(
    ws: &mut Workspace,
) -> (tokio::runtime::Runtime, TestPeer) {
    let (rt, _, peer) =
        install_test_terminal_peer_using(ws, API_REVISION, Control::with_short_reply_deadline, |err| panic!("{err}"));
    (rt, peer)
}

pub(crate) fn install_test_terminal_peer_with_report(
    ws: &mut Workspace,
    report: impl Fn(String) + Send + Sync + 'static,
) -> (tokio::runtime::Runtime, tokio::net::TcpListener, TestPeer) {
    install_test_terminal_peer_using(ws, API_REVISION, |ctl| ctl, report)
}

pub(super) fn install_test_terminal_peer_using(
    ws: &mut Workspace,
    max_revision: u64,
    prepare: impl FnOnce(Control) -> Control,
    report: impl Fn(String) + Send + Sync + 'static,
) -> (tokio::runtime::Runtime, tokio::net::TcpListener, TestPeer) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let listener = rt.block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap() });
    let (ctl, _, peer) = rt.block_on(connect_test_peer_with_revision(&listener, max_revision));
    let ctl = prepare(ctl);
    install_test_terminal_control(ws, ctl, rt.handle().clone(), report);
    (rt, listener, peer)
}

/// Seed a control and shown view for terminal tests that don't need an attachment lease.
pub(crate) fn install_test_terminal_control(
    ws: &mut Workspace,
    ctl: Control,
    rt: Handle,
    report: impl Fn(String) + Send + Sync + 'static,
) {
    bootstrap_test_display(ws, "fixture", ctl.connection());
    show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
    mark_test_attached(ws);
    install_test_control(ws, ctl, rt, report);
}

/// Reinstall the installed control on the same root as a new installation at the epoch it
/// already accepted. A new control numbers its first socket like the one it replaced, so only
/// the incarnation tells the two installations apart. The shown session and view are kept,
/// and the socket stays live, so a reply already requested on it still arrives.
pub(crate) fn reinstall_test_control_at_accepted_epoch(ws: &mut Workspace) {
    let ctl = ws.installed_control().expect("a control to reinstall").clone();
    assert_eq!(ctl.connection(), ws.accepted_epoch(), "the reinstall must collide with the accepted epoch");
    let rt = ws.rt.clone();
    install_test_control(ws, ctl, rt, |error| panic!("{error}"));
}

fn install_test_control(ws: &mut Workspace, ctl: Control, rt: Handle, report: impl Fn(String) + Send + Sync + 'static) {
    bootstrap_test_control(ws, ctl.clone(), ctl.connection());
    ws.rt = rt;
    ws.input = Some(TerminalInput::new(ctl, ws.rt.clone(), report));
}

/// Show the root as attached, as a finished bootstrap does, without running one.
pub(crate) fn mark_test_attached(ws: &mut Workspace) {
    ws.control_state.attached();
}

/// Hold the root on a paused or disconnected host with no session to resume.
pub(crate) fn hold_test_root(ws: &mut Workspace, paused: bool, host_name: &str) {
    if paused {
        ws.control_state.pause(host_name.into(), None);
    } else {
        ws.control_state.disconnect_here(host_name.into(), None);
    }
}

/// Install `ctl` as a new installation whose bootstrap accepted `connection`, without the
/// bootstrap's requests, input, lease or view.
pub(crate) fn bootstrap_test_control(ws: &mut Workspace, ctl: Control, connection: u64) {
    let bootstrap = ws.control_state.begin_bootstrap(connection);
    ws.control_state.install(bootstrap, ctl);
}

/// Like [`bootstrap_test_control`], as the `incarnation`th installation, for fixtures that pin
/// control IDs. Installations only move forward, so a fixture that needs another installation
/// passes the next number.
pub(crate) fn bootstrap_test_control_as(ws: &mut Workspace, incarnation: u64, ctl: Control, connection: u64) {
    assert!(ws.incarnation() < incarnation, "the installed control is already the {incarnation}th installation");
    while ws.incarnation() + 1 < incarnation {
        let _ = ws.control_state.begin_bootstrap(connection);
    }
    bootstrap_test_control(ws, ctl, connection);
    assert_eq!(ws.incarnation(), incarnation);
}

/// Accept a resumed Back for the socket after the live one, which keeps answering. Work bound to
/// the live socket then belongs to an earlier accepted epoch of the same installation.
pub(crate) fn accept_test_later_handshake(ws: &mut Workspace) {
    ws.control_state.replay_test_back(true);
}

/// Seed a completed bootstrap so the workspace can process Back without running bootstrap RPCs.
pub(super) fn bootstrap_test_terminal_peer(
    ws: &mut Workspace,
) -> (tokio::runtime::Runtime, tokio::net::TcpListener, TestPeer) {
    bootstrap_test_terminal_peer_with_revision(ws, API_REVISION)
}

pub(super) fn bootstrap_test_terminal_peer_with_revision(
    ws: &mut Workspace,
    max_revision: u64,
) -> (tokio::runtime::Runtime, tokio::net::TcpListener, TestPeer) {
    let peer = install_test_terminal_peer_using(ws, max_revision, |ctl| ctl, |error| panic!("{error}"));
    let ctl = ws.installed_control().unwrap().clone();
    ws.attachments = Some(Attachments::new(ctl, ws.accepted_epoch(), ws.shown_id().to_owned()));
    peer
}

/// Sample either an observed Back alone or Back followed by direct recovery.
/// Fixtures testing Back effects deliver the real event instead.
pub(crate) fn accept_test_terminal_generation(ws: &mut Workspace, attached: bool) {
    let connection = ws.installed_control().unwrap().connection();
    match ws.control_state.observe_back(connection, true) {
        Back::Accepted { admitted, .. } => {
            ws.control_state.accept_back(admitted);
        }
        Back::Duplicate => {}
        Back::Skipped => panic!("the installed socket must be live"),
    }
    if attached {
        assert_eq!(
            ws.displayed.recover_current(connection, false, ShownLease::Confirmed, true),
            Ok(RecoveredDisplay::Attached),
        );
    }
}

/// Seed the displayed half of a bootstrap without launching its work. Pass zero when
/// the fixture is waiting for direct proof on its first socket.
pub(crate) fn bootstrap_test_display(ws: &mut Workspace, session: &str, direct_epoch: u64) {
    let landing = ws.displayed.begin_bootstrap(session.into(), direct_epoch);
    ws.displayed.finish_bootstrap(landing, || {});
}

/// Switch the shown identity for a fixture that only checks the new destination.
pub(crate) fn show_test_session(ws: &mut Workspace, session: &str) {
    let epoch = ws.last_direct_epoch();
    let landing = ws.displayed.begin_switch(session.into(), epoch).unwrap();
    let shown = ws.displayed.show_switch(landing);
    let confirmed = ws.displayed.confirm_switch(shown, epoch);
    ws.displayed.finish_switch(confirmed);
}

pub(crate) fn install_title_card_test_peer(
    ws: &mut Workspace,
    rt: &tokio::runtime::Runtime,
    snapshot: Value,
    pane_drag: bool,
    cx: &mut Context<Workspace>,
) -> impl FnMut() -> bool + use<> {
    let (ctl, _, mut peer) = rt.block_on(test_control_peer());
    let connection = ctl.connection();
    bootstrap_test_display(ws, "s", connection);
    mark_test_attached(ws);
    bootstrap_test_control(ws, ctl, connection);
    if pane_drag {
        ws.pane_drop_methods =
            Some(super::tiled_drag::protocol::MethodCache::test_methods(ws.incarnation(), connection));
    }
    let (tx, mut ordered) = super::ordered_queue::channel();
    ws.ordered_tx = Some(tx);
    show_test_snapshot(ws, snapshot);

    let (tx, mut msgs) = mpsc::unbounded_channel();
    let original = std::mem::replace(&mut ws.msg_tx, tx);
    if !pane_drag {
        ws.fetch_pane_drop_methods();
        let msg = rt.block_on(async {
            let req = drag_resize::request_method(&mut peer, "help.all").await;
            drag_resize::reply(&mut peer, req["id"].clone(), json!({"methods":[{"name":"session.view"}]})).await;
            tokio::time::timeout(Duration::from_secs(5), msgs.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(msg, Msg::PaneDrop(_)));
        ws.on_msg(msg, cx);
    }
    ws.reset_pane_hosts(Some(connection));
    ws.observe_pane_hosts();
    let msg = rt.block_on(async {
        let req = drag_resize::request_method(&mut peer, "hosts.list").await;
        drag_resize::reply(&mut peer, req["id"].clone(), json!({"hosts":[{"id":"lab-remote","label":"Lab Beta"}]}))
            .await;
        tokio::time::timeout(Duration::from_secs(5), msgs.recv()).await.unwrap().unwrap()
    });
    ws.msg_tx = original;
    assert!(matches!(msg, Msg::PaneHosts(_)));
    ws.on_msg(msg, cx);
    move || {
        let _keep_connected = &peer;
        while let Ok(job) = ordered.try_recv() {
            if matches!(job, super::Ordered::PaneDrop(_)) {
                return true;
            }
        }
        false
    }
}

/// Delivers text as an input method does, with no key press before it.
pub(crate) fn send_ime_text(window: AnyWindowHandle, text: &str, commit: bool, cx: &mut App) {
    fn send<V: EntityInputHandler + Render>(window: WindowHandle<V>, text: &str, commit: bool, cx: &mut App) {
        let sent = window.update(cx, |view, window, cx| match commit {
            true => view.replace_text_in_range(None, text, window, cx),
            false => view.replace_and_mark_text_in_range(None, text, None, window, cx),
        });
        sent.unwrap();
    }
    match window.downcast::<Workspace>() {
        Some(main) => send(main, text, commit, cx),
        None => send(window.downcast::<super::presenter_window::PresenterWindow>().unwrap(), text, commit, cx),
    }
}

/// Admit a synthetic snapshot without launching followers or other view effects.
pub(crate) fn show_test_snapshot(ws: &mut Workspace, snapshot: Value) {
    let admitted = ws.displayed.admit(snapshot, &ws.sidebar_state).expect("fixture view must be admissible");
    ws.displayed.install(admitted, |_| {});
    ws.reconcile_size_presenters();
}

/// Land a test switch (or a same-ID restore) without running a switch RPC transaction.
pub(crate) fn install_test_switch(ws: &mut Workspace, id: &str, snapshot: Value, cx: &mut Context<Workspace>) -> bool {
    ws.install_switched_view(id.into(), snapshot, cx).unwrap().1
}

/// Deliver destruction without replacing the last shown snapshot.
pub(crate) fn destroy_test_shown(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    ws.on_event(
        control::Event::Server {
            connection: ws.accepted_epoch(),
            seq: 1,
            event: json!({"type":"session_destroyed", "payload":{"session_id":ws.shown_id()}}),
            received_at: Instant::now(),
        },
        window,
        cx,
    );
}

pub(super) async fn reconnect_test_peer(listener: &tokio::net::TcpListener, ctl: &Control, resumed: bool) -> TestPeer {
    let peer = accept_test_peer(listener, resumed).await;
    tokio::time::timeout(Duration::from_secs(5), ctl.wait_up()).await.unwrap();
    peer
}

pub(crate) fn deliver_test_event(
    ws: &mut Workspace,
    event: control::Event,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    ws.on_event(event, window, cx);
}

pub(crate) async fn connect_test_peer(
    listener: &tokio::net::TcpListener,
) -> (Control, mpsc::UnboundedReceiver<control::Event>, TestPeer) {
    connect_test_peer_with_revision(listener, API_REVISION).await
}

async fn connect_test_peer_with_revision(
    listener: &tokio::net::TcpListener,
    max_revision: u64,
) -> (Control, mpsc::UnboundedReceiver<control::Event>, TestPeer) {
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (control, peer) =
        tokio::join!(Control::connect(&endpoint), accept_test_peer_with_revision(listener, false, max_revision));
    let (ctl, events) = control.unwrap();
    (ctl, events, peer)
}

pub(crate) async fn accept_test_peer(listener: &tokio::net::TcpListener, resumed: bool) -> TestPeer {
    accept_test_peer_with_revision(listener, resumed, API_REVISION).await
}

pub(crate) async fn accept_test_peer_with_revision(
    listener: &tokio::net::TcpListener,
    resumed: bool,
    max_revision: u64,
) -> TestPeer {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (stream, _) = listener.accept().await.unwrap();
        accept_test_stream_with_revision(stream, resumed, 1_048_576, "fixture", max_revision).await
    })
    .await
    .expect("test control handshake")
}

pub(crate) async fn accept_test_stream<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    resumed: bool,
) -> tokio_tungstenite::WebSocketStream<S> {
    accept_test_stream_with_limit(stream, resumed, 1_048_576).await
}

pub(super) async fn accept_test_stream_with_limit<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    resumed: bool,
    max_message_bytes: usize,
) -> tokio_tungstenite::WebSocketStream<S> {
    accept_test_stream_as(stream, resumed, max_message_bytes, "fixture").await
}

pub(super) async fn accept_test_stream_as<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    resumed: bool,
    max_message_bytes: usize,
    client: &str,
) -> tokio_tungstenite::WebSocketStream<S> {
    accept_test_stream_with_revision(stream, resumed, max_message_bytes, client, API_REVISION).await
}

pub(super) async fn accept_test_stream_with_revision<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    resumed: bool,
    max_message_bytes: usize,
    client: &str,
    max_revision: u64,
) -> tokio_tungstenite::WebSocketStream<S> {
    use futures::{SinkExt, StreamExt};
    use rex_core::control::CONTROL_SUBPROTOCOL;
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
    };

    #[allow(clippy::result_large_err)]
    let mut socket = tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
        response.headers_mut().insert("Sec-WebSocket-Protocol", CONTROL_SUBPROTOCOL.parse().unwrap());
        Ok(response)
    })
    .await
    .unwrap();
    let hello = socket.next().await.unwrap().unwrap().into_text().unwrap();
    let hello: Value = serde_json::from_str(&hello).unwrap();
    let revision = hello["api_revision"].as_u64().unwrap().min(max_revision);
    let welcome = json!({
        "type": "welcome", "protocol": CONTROL_SUBPROTOCOL,
        "api_revision": revision, "api_min_revision": revision, "api_server_revision": revision,
        "client": {"id": client, "reconnect_token": "fixture", "resumed": resumed},
        "limits": {"max_message_bytes": max_message_bytes},
    });
    socket.send(Message::text(welcome.to_string())).await.unwrap();
    socket
}

mod key_release;
mod presenter_actions;
mod scoped_keys;
pub(crate) mod script_question_keys;
mod settings_button;

fn with_activity_workspace(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static) {
    with_test_workspace(module_path!(), name, test);
}

/// Runs `test` on a headless workspace with no server, in a child
/// process of the test named `name` in `module` (the caller's
/// `module_path!()`).
pub(crate) fn with_test_workspace(
    module: &str,
    name: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static,
) {
    with_test_workspace_at(module, name, "activity-test", test);
}

pub(crate) fn with_test_workspace_at(
    module: &str,
    name: &str,
    endpoint: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static,
) {
    with_test_workspace_then_at(module, name, endpoint, false, move |workspace, cx| {
        test(workspace, cx);
        |_: &mut App| {}
    });
}

pub(crate) fn with_test_workspace_using(
    module: &str,
    name: &str,
    with_clipboard: bool,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static,
) {
    with_test_workspace_then(module, name, with_clipboard, move |workspace, cx| {
        test(workspace, cx);
        |_: &mut App| {}
    });
}

pub(crate) fn with_test_workspace_then<F: FnOnce(&mut App)>(
    module: &str,
    name: &str,
    with_clipboard: bool,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App) -> F + 'static,
) {
    with_test_workspace_then_at(module, name, "activity-test", with_clipboard, test);
}

fn with_test_workspace_then_at<F: FnOnce(&mut App)>(
    module: &str,
    name: &str,
    endpoint: &str,
    with_clipboard: bool,
    test: impl FnOnce(WindowHandle<Workspace>, &mut App) -> F + 'static,
) {
    if with_clipboard {
        with_test_clipboard_workspace_at(module, name, endpoint, move |workspace, app| {
            let verify = app.update(|cx| test(workspace, cx));
            app.update(verify);
        });
    } else if test_workspace_child(module, name, |_, _| {}) {
        let endpoint = endpoint.to_owned();
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        Application::with_platform(gpui_linux::linux_platform(WindowingModes::HEADLESS))
            .with_assets(crate::icons::AppIcons)
            .with_windowing(WindowingRequest::Headless)
            .run(move |cx| {
                let workspace = open_test_workspace_at(rt.handle(), &endpoint, cx);
                test(workspace, cx)(cx);
                // Quit after the platform enters its event loop.
                cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
            });
    }
}

pub(crate) fn with_test_clipboard_workspace(
    module: &str,
    name: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp),
) {
    with_test_clipboard_workspace_at(module, name, "activity-test", test);
}

pub(crate) fn with_test_clipboard_workspace_at(
    module: &str,
    name: &str,
    endpoint: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp),
) {
    with_test_clipboard_workspace_configured_at(module, name, endpoint, |_, _| {}, test);
}

pub(crate) fn with_test_clipboard_workspace_configured(
    module: &str,
    name: &str,
    configure_child: impl FnOnce(&mut std::process::Command, &std::path::Path),
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp),
) {
    with_test_clipboard_workspace_configured_at(module, name, "activity-test", configure_child, test);
}

pub(crate) fn with_test_clipboard_workspace_configured_at(
    module: &str,
    name: &str,
    endpoint: &str,
    configure_child: impl FnOnce(&mut std::process::Command, &std::path::Path),
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestApp),
) {
    if !test_workspace_child(module, name, configure_child) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    // The Linux headless backend has no clipboard.
    let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
    let mut app =
        gpui_kit::TestApp::with_text_system_and_assets(platform.text_system(), Arc::new(crate::icons::AppIcons));
    let workspace = app.update(|cx| open_test_workspace_at(rt.handle(), endpoint, cx));
    app.update(|cx| workspace.update(cx, |_, window, _| window.activate_window()).unwrap());
    test(workspace, &mut app);
}

pub(crate) fn with_test_native_input_workspace(
    module: &str,
    name: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::VisualTestContext),
) {
    with_test_text_workspace(module, name, |text| text, test);
}

/// `text` gets the native text system and gives the one to use.
pub(crate) fn with_test_text_workspace(
    module: &str,
    name: &str,
    text: impl FnOnce(Arc<dyn gpui_kit::PlatformTextSystem>) -> Arc<dyn gpui_kit::PlatformTextSystem>,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::VisualTestContext),
) {
    if !test_workspace_child(module, name, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let platform = gpui_linux::linux_platform(WindowingModes::HEADLESS);
    let app = gpui_kit::TestAppContext::build_with_text_system(
        gpui_kit::TestDispatcher::new(0),
        None,
        text(platform.text_system()),
    );
    let workspace = app.update(|cx| open_test_workspace(rt.handle(), cx));
    let mut window = gpui_kit::VisualTestContext::from_window(workspace.into(), &app);
    window.update(|window, _| window.activate_window());
    window.run_until_parked();
    test(workspace, &mut window);
}

pub(crate) fn test_workspace_child(
    module: &str,
    name: &str,
    configure_child: impl FnOnce(&mut std::process::Command, &std::path::Path),
) -> bool {
    // The child keeps the workspace's settings and state off the real user's paths.
    const CHILD: &str = "REX_GUI_ACTIVITY_TEST_CHILD";
    let module = module.split_once("::").unwrap().1;
    let name = format!("{module}::{name}");
    if std::env::var(CHILD).as_deref() != Ok(&name) {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::Builder::new()
            .prefix("rex-ox-notice-actions-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", &name, "--nocapture"])
            .env(CHILD, &name)
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("XDG_STATE_HOME", home.path().join("state"))
            .env("XDG_RUNTIME_DIR", home.path())
            .env_remove("REX_GUI_BOUNDS")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("XDG_ACTIVATION_TOKEN");
        configure_child(&mut child, home.path());
        let output = child.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return false;
    }
    true
}

pub(crate) fn open_test_workspace(rt: &Handle, cx: &mut App) -> WindowHandle<Workspace> {
    open_test_workspace_at(rt, "activity-test", cx)
}

pub(crate) fn open_test_workspace_at(rt: &Handle, endpoint: &str, cx: &mut App) -> WindowHandle<Workspace> {
    gpui_kit::init(cx);
    crate::scrollbars::install(cx);
    cx.open_window_sync(WindowOptions::default(), |window, cx| {
        cx.new(|cx| test_workspace_root_at(rt, endpoint, window, cx))
    })
    .unwrap()
}

pub(crate) fn test_workspace_root(rt: &Handle, window: &mut Window, cx: &mut Context<Workspace>) -> Workspace {
    test_workspace_root_at(rt, "activity-test", window, cx)
}

/// Build an empty root at a fixture endpoint without starting a network attachment.
pub(crate) fn test_workspace_root_at(
    rt: &Handle,
    endpoint: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Workspace {
    let mut ws = Workspace::build_base(
        rt.clone(),
        endpoint.into(),
        endpoint.into(),
        Default::default(),
        None,
        false,
        window,
        cx,
    );
    ws.motion = Style::Off;
    ws
}

mod picker_install_tests;

pub(in crate::workspace) fn assert_focus_wire(text: &str, expected: &str) -> Value {
    let request: Value = serde_json::from_str(text).unwrap();
    let id = &request["id"];
    assert!(id.is_string(), "{text}");
    let prefix = format!(r#"{{"type":"request","id":{id},"#);
    assert_eq!(text.strip_prefix(&prefix), Some(expected), "{text}");
    request
}

#[::core::prelude::v1::test]
fn notification_preflight_keeps_old_attention_and_owns_its_connecting_notice() {
    with_activity_workspace("notification_preflight_keeps_old_attention_and_owns_its_connecting_notice", |ws, cx| {
        ws.update(cx, |ws, _, _| {
            ws.surface.window_active = true;
            assert!(ws.front_tab_counts_as_seen());
            ws.switches.host = Some(PendingHostSwitch {
                seq: 7,
                address: "ssh://lab.invalid".into(),
                remote_control_host: None,
                target: session::HostTarget::Default,
                intent: SwitchIntent::Chosen,
                handle: ws.rt.spawn(std::future::pending::<()>()),
                sidebar_close: None,
                notification_raise: Some(NotificationRaise::Requested),
            });
            let connecting = Toast { host_switch_seq: Some(7), ..Toast::message("Connecting", false) };
            let lifetime = Duration::from_secs(10);
            let now = connecting.start + lifetime * 2;
            ws.toast = Some(connecting);
            ws.question_notices.toast = Some(Toast::message("Question", false));
            ws.prune_toast(now, lifetime);
            assert_eq!(ws.toast.as_ref().unwrap().host_switch_seq, Some(7));
            assert!(ws.question_notices.toast.is_none());
            assert!(!ws.front_tab_counts_as_seen());

            let connecting = ws.toast.take().unwrap();
            ws.toast = Some(Toast { host_switch_seq: Some(6), ..Toast::message("Stale", false) });
            ws.prune_toast(ws.toast.as_ref().unwrap().start, lifetime);
            assert!(ws.toast.is_none(), "a stale owner expires even at the start of the entrance");
            ws.toast("New notice", false);
            ws.choose_switch_target();
            ws.prune_toast(Instant::now(), lifetime);
            assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "New notice");
            assert!(ws.front_tab_counts_as_seen());

            ws.toast = Some(connecting);
            ws.prune_toast(now, lifetime);
            assert!(ws.toast.is_none());
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn dismiss_notice_keeps_the_activity_popover_and_its_filter_focus() {
    with_activity_workspace("dismiss_notice_keeps_the_activity_popover_and_its_filter_focus", |workspace, cx| {
        let filter = workspace
            .update(cx, |ws, window, cx| {
                ws.command_in(Command::ViewActivity, window, cx);
                ws.toast("Test notice", false);
                ws.activity_panel.as_ref().unwrap().filter.clone()
            })
            .unwrap();
        cx.update_window(workspace.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let filter_focus = filter.read(cx).focus_handle(cx);
            assert!(filter_focus.is_focused(window));
            let key = Keystroke::parse("ctrl-alt-shift-.").unwrap();
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent { keystroke: key, is_held: false, prefer_character_input: false }),
                cx,
            );
            assert!(filter_focus.is_focused(window));
        })
        .unwrap();
        let ws = workspace.read(cx).unwrap();
        assert!(ws.toast.is_none(), "the Activity popover should dispatch Dismiss Notice");
        assert!(ws.activity_open());
        assert_eq!(ws.activity_panel.as_ref().unwrap().filter, filter);
        cx.update_window(workspace.into(), |_, window, cx| {
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: Keystroke::parse("ctrl-shift-.").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
        })
        .unwrap();
        assert!(!workspace.read(cx).unwrap().activity_open(), "Toggle Activity should close the popover");
    });
}

#[::core::prelude::v1::test]
fn dismiss_notice_works_with_the_palette_focused() {
    with_activity_workspace("dismiss_notice_works_with_the_palette_focused", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                ws.command_in(Command::OpenPalette, window, cx);
                ws.toast("Test notice", false);
            })
            .unwrap();
        cx.update_window(workspace.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            window.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: Keystroke::parse("ctrl-alt-shift-.").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
        })
        .unwrap();
        let ws = workspace.read(cx).unwrap();
        assert!(ws.toast.is_none());
        assert!(ws.palette.is_some());
    });
}

#[::core::prelude::v1::test]
fn a_setting_step_reads_a_unit_changed_while_it_is_open() {
    const NAME: &str = "client.setting.terminal.advanced_fonts.character_spacing";
    const PX: &str = "client.setting.terminal.advanced_fonts.character_spacing_px";
    with_activity_workspace("a_setting_step_reads_a_unit_changed_while_it_is_open", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                ws.open_palette(crate::palette::Mode::Setting(NAME), window, cx);
                let p = ws.palette.as_mut().unwrap();
                p.input.update(cx, |input, cx| input.set_value("3", window, cx));
                p.refilter(cx);
                assert_eq!(p.chosen(), Some(crate::palette::Action::Run(Command::Setting(NAME, Some(json!(3))))));

                // The Settings window or another client changes the unit while the step stays open.
                ws.settings.character_spacing_unit = crate::settings::CharacterSpacingUnit::Pixels;
                ws.refresh_status_palette(window, cx);
                let p = ws.palette.as_mut().unwrap();
                assert_eq!(p.chosen(), Some(crate::palette::Action::Run(Command::Setting(PX, Some(json!(3))))));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn view_activity_reopens_a_collapsed_sidebar_and_focuses_its_list() {
    with_activity_workspace("view_activity_reopens_a_collapsed_sidebar_and_focuses_its_list", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
                    ws.settings.toolbar_layout = layout;
                    ws.sidebar_open = true;
                    ws.command_in(Command::ToggleSidebar, window, cx);
                    assert!(!ws.sidebar_open && !ws.activity_open());

                    ws.command_in(Command::ViewActivity, window, cx);
                    assert!(ws.sidebar_open, "Activity must open the sidebar in {layout:?}");
                    assert!(ws.activity_sidebar);
                    assert!(ws.activity_focus.is_focused(window));

                    ws.surface.focus.focus(window, cx);
                    ws.command_in(Command::ViewActivity, window, cx);
                    assert!(ws.sidebar_open && ws.activity_sidebar);
                    assert!(ws.activity_focus.is_focused(window));

                    ws.command_in(Command::ToggleSidebar, window, cx);
                    assert!(!ws.sidebar_open && !ws.activity_open());
                    ws.command_in(Command::ViewActivity, window, cx);
                    assert!(ws.sidebar_open && ws.activity_sidebar);
                    assert!(ws.activity_focus.is_focused(window));

                    ws.command_in(Command::ToggleSidebar, window, cx);
                    assert!(!ws.sidebar_open);
                    ws.command_in(Command::ShowActivity, window, cx);
                    assert!(ws.sidebar_open && ws.activity_sidebar);
                    ws.command_in(Command::ShowActivity, window, cx);
                    assert!(ws.sidebar_open && !ws.activity_open());
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn quick_switcher_routes_only_when_both_settings_are_on() {
    use crate::palette::{Action, Mode};

    with_activity_workspace("quick_switcher_routes_only_when_both_settings_are_on", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                let session = ws.shown_id().to_owned();
                let current = Some(Action::Switch(session.clone()));
                let tab = Some(Action::Go(session.clone(), crate::anything::Aim::Tab("w1".into())));
                for (developer_mode, new_quick_switcher) in [(false, false), (false, true), (true, false), (true, true)]
                {
                    ws.settings.developer_mode = developer_mode;
                    ws.settings.new_quick_switcher = new_quick_switcher;
                    let enabled = developer_mode && new_quick_switcher;

                    ws.command_in(Command::OpenSessions, window, cx);
                    assert_eq!(ws.switcher_is_open(), !enabled);
                    assert_eq!(ws.palette.as_ref().map(|p| &p.mode), enabled.then_some(&Mode::Anything));
                    if enabled {
                        assert_eq!(ws.palette.as_ref().unwrap().chosen(), current);
                    }
                    ws.close_switcher(window, cx);
                    ws.dismiss_palette(window, cx);

                    ws.command_in(Command::ViewActivity, window, cx);
                    assert_eq!(ws.activity_open(), !enabled);
                    assert_eq!(ws.palette.as_ref().map(|p| &p.mode), enabled.then_some(&Mode::Anything));
                    if enabled {
                        assert_eq!(ws.palette.as_ref().unwrap().chosen(), current);
                    }
                    ws.close_activity(window, cx);
                    ws.dismiss_palette(window, cx);
                }

                ws.activity.apply(&session, "b1", "program_status_changed", &json!({"record":{"state":"blocked"}}));
                ws.command_in(Command::ViewActivity, window, cx);
                assert_eq!(ws.palette.as_ref().unwrap().chosen(), tab);
                ws.dismiss_palette(window, cx);

                ws.command_in(Command::ShowActivity, window, cx);
                assert!(ws.activity_open());
                ws.close_activity(window, cx);

                ws.command_in(Command::OpenAnything, window, cx);
                assert_eq!(ws.palette.as_ref().unwrap().chosen(), tab);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn quick_switcher_action_toggles_and_sets_boolean_values() {
    with_activity_workspace("quick_switcher_action_toggles_and_sets_boolean_values", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                let name = "client.setting.developer.experimental.new_quick_switcher";
                let actions = crate::actions::ClientActions::new();
                let developer = "client.setting.developer.mode.enabled";
                let enable = actions.command(developer, Some(&json!({"value":true}))).unwrap();
                ws.command_in(enable, window, cx);
                for (args, enabled) in [
                    (None, true),
                    (None, false),
                    (Some(json!({"value":true})), true),
                    (Some(json!({"value":true})), true),
                    (Some(json!({"value":false})), false),
                    (Some(json!({"value":false})), false),
                ] {
                    ws.command_in(actions.command(name, args.as_ref()).unwrap(), window, cx);
                    assert_eq!(ws.settings.new_quick_switcher, enabled);
                    assert_eq!(crate::settings::Settings::load().new_quick_switcher, enabled);
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_failed_tab_state_save_points_at_the_apps_own_folder() {
    with_activity_workspace("a_failed_tab_state_save_points_at_the_apps_own_folder", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                ws.show_attention_save_failure();
                assert!(ws.toast.as_ref().unwrap().text.contains("Rex Ox's data folder"));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn invisible_preedit_owns_its_key_and_the_next_key() {
    with_activity_workspace("invisible_preedit_owns_its_key_and_the_next_key", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                let enter = Keystroke::parse("enter").unwrap();
                ws.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert!(ws.surface.marked_text.is_none());
                assert!(ws.composition_owns_key(&enter));
                assert!(ws.composition_owns_key(&enter));
                assert!(!ws.composition_owns_key(&enter), "a canceled compose sequence must not leave the guard armed");
                ws.replace_and_mark_text_in_range(None, "", None, window, cx);
                ws.replace_text_in_range(None, "é", window, cx);
                assert!(!ws.composition_owns_key(&enter));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn compose_can_continue_invisibly_after_visible_preedit() {
    with_activity_workspace("compose_can_continue_invisibly_after_visible_preedit", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                let enter = Keystroke::parse("enter").unwrap();
                for key in ["multi_key", "f", "dead_greek"] {
                    let stroke = Keystroke { key: key.into(), key_char: None, modifiers: Modifiers::default() };
                    ws.replace_and_mark_text_in_range(None, "´", None, window, cx);
                    ws.replace_and_mark_text_in_range(None, "", None, window, cx);
                    assert!(ws.composition_owns_key(&stroke));
                    assert!(ws.composition_owns_key(&enter), "the next key can cancel without a new mark");
                    assert!(!ws.composition_owns_key(&enter));
                }

                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                let tab = KeyDownEvent {
                    keystroke: Keystroke::parse("tab").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                let compose = Keystroke { key: "multi_key".into(), key_char: None, modifiers: Modifiers::default() };
                ws.replace_and_mark_text_in_range(None, "´", None, window, cx);
                ws.replace_and_mark_text_in_range(None, "", None, window, cx);
                assert!(ws.composition_owns_key(&compose));
                let before = ws.surface.cursor_blink_gen;
                ws.tab_key(false, Some(&tab), window, cx);
                assert_eq!(ws.surface.cursor_blink_gen, before, "Tab cancels Compose without reaching the terminal");
                ws.tab_key(false, Some(&tab), window, cx);
                assert_ne!(ws.surface.cursor_blink_gen, before, "the next Tab reaches the terminal normally");
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn clearing_visible_preedit_leaves_enter_for_the_terminal() {
    with_activity_workspace("clearing_visible_preedit_leaves_enter_for_the_terminal", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                assert!(ws.is_terminal_block("b1"));
                let enter = Keystroke::parse("enter").unwrap();
                for commit_first in [false, true] {
                    ws.replace_and_mark_text_in_range(None, "編", None, window, cx);
                    assert!(ws.composition_owns_key(&enter));
                    if commit_first {
                        ws.replace_text_in_range(None, "編", window, cx);
                    }
                    ws.replace_and_mark_text_in_range(None, "", None, window, cx);

                    let before = ws.surface.cursor_blink_gen;
                    ws.on_key_down(
                        &KeyDownEvent { keystroke: enter.clone(), is_held: false, prefer_character_input: false },
                        window,
                        cx,
                    );
                    assert_ne!(ws.surface.cursor_blink_gen, before, "Enter must reach the terminal key path");
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn remote_send_key_requires_a_focused_terminal_with_or_without_a_target() {
    with_activity_workspace("remote_send_key_requires_a_focused_terminal_with_or_without_a_target", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                show_test_snapshot(ws, focused_pane_view("com.superlogical.onboarding.onboarding"));
                for target in [None, Some("b1")] {
                    assert_eq!(
                        ws.check_remote_send_key(target),
                        Err(Refusal::new(Code::Refused, "pane.send_key needs a terminal pane."))
                    );
                }
                show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
                assert_eq!(ws.check_remote_send_key(None), Ok(()));
                assert_eq!(ws.check_remote_send_key(Some("b1")), Ok(()));
                assert_eq!(
                    ws.check_remote_send_key(Some("b2")),
                    Err(Refusal::new(Code::Refused, "pane.send_key only works on the focused pane."))
                );
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn escape_leaves_a_nonexclusive_mode_before_copy_mode() {
    with_activity_workspace("escape_leaves_a_nonexclusive_mode_before_copy_mode", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                enter_scrolled_copy_mode(ws, window, cx);
                ws.take_keymap(&json!({"modes": [{"name": "nav"}]}));
                ws.key_state.enter("nav", false);

                let key = KeyDownEvent {
                    keystroke: Keystroke::parse("escape").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                ws.on_key_down(&key, window, cx);
                assert!(ws.key_state.modes.is_empty());
                assert!(ws.surface.copy.is_some());

                ws.on_key_down(&key, window, cx);
                assert!(ws.surface.copy.is_none());
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_pane_is_a_terminal_when_its_ui_list_says_so() {
    with_activity_workspace("a_pane_is_a_terminal_when_its_ui_list_says_so", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let cases = [
                    (47, "org.example.pane", Some(json!(["terminal"])), true),
                    (47, "org.example.pane", Some(json!(["example-canvas", "terminal"])), true),
                    (47, "org.example.pane", Some(json!(["example-canvas"])), false),
                    (47, "com.superlogical.terminal.shell", None, false),
                    (47, "com.superlogical.terminal.shell", Some(json!([])), false),
                    (41, "com.superlogical.terminal.shell", None, true),
                    (41, "org.example.pane", Some(json!(["terminal"])), false),
                ];
                for (revision, flavor, ui, terminal) in cases {
                    show_test_snapshot(ws, view_at(revision, flavor, ui.clone()));
                    assert_eq!(ws.is_terminal_block("b1"), terminal, "r{revision} {flavor} {ui:?}");
                    let presentation = ws.block_presentation("b1");
                    assert_eq!(presentation.view == rex_core::block_view::View::Terminal, terminal);
                    assert_eq!(presentation.placeholder.is_none(), terminal);
                    assert_eq!(ws.check_remote_send_key(None).is_ok(), terminal, "r{revision} {flavor} {ui:?}");
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn host_drag_and_drop_members_present_the_same_panes() {
    with_activity_workspace("host_drag_and_drop_members_present_the_same_panes", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                let view = |members: bool| {
                    let mut blocks = json!([
                        {"block_id":"b1", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"]},
                        {"block_id":"far", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"]},
                        {"block_id":"browser", "flavor":"com.superlogical.fs.browser", "ui":["terminal"]},
                        {"block_id":"canvas", "flavor":"org.example.pane", "ui":["example-canvas"]},
                    ]);
                    if members {
                        for row in blocks.as_array_mut().unwrap().iter_mut().take(3) {
                            row["drop"] = json!(["file", "directory"]);
                        }
                        blocks[1]["host"] = json!("host:00000000-0000-4000-8000-000000000001");
                        blocks[2]["drag"] = json!(true);
                    }
                    let mut view = focused_pane_view("com.superlogical.terminal.shell");
                    view["windows"][0]["focused_block_id"] = json!("far");
                    view["windows"][0]["layers"][0]["blocks"] = blocks;
                    rex_core::block_view::stamp_rows(&mut view, 52);
                    view
                };
                let mut shown = Vec::new();
                for members in [false, true] {
                    show_test_snapshot(ws, view(members));
                    let panes: Vec<_> = ["b1", "far", "browser", "canvas"]
                        .into_iter()
                        .map(|id| {
                            let shown = ws.block_presentation(id);
                            (ws.is_terminal_block(id), shown.view, shown.title, shown.placeholder)
                        })
                        .collect();
                    shown.push((panes, ws.check_remote_send_key(None).is_ok()));
                }
                assert_eq!(shown[0], shown[1]);
                let terminals: Vec<_> = shown[1].0.iter().map(|pane| pane.0).collect();
                assert_eq!(terminals, [true, true, true, false]);
                assert!(shown[1].1);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_refreshed_view_changes_what_a_pane_presents() {
    with_activity_workspace("a_refreshed_view_changes_what_a_pane_presents", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                show_test_snapshot(ws, view_at(47, "org.example.pane", Some(json!(["terminal"]))));
                assert!(ws.is_terminal_block("b1"));
                show_test_snapshot(ws, view_at(47, "org.example.pane", Some(json!(["example-canvas"]))));
                assert!(!ws.is_terminal_block("b1"));
                let text = ws.block_presentation("b1").placeholder.unwrap();
                assert_eq!(
                    text,
                    "This client cannot display org.example.pane yet. It offers the interface example-canvas."
                );
                show_test_snapshot(ws, view_at(47, "org.example.pane", Some(json!(["terminal"]))));
                assert!(ws.is_terminal_block("b1"));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn onboarding_is_unchanged_by_the_ui_list() {
    with_activity_workspace("onboarding_is_unchanged_by_the_ui_list", |workspace, cx| {
        workspace
            .update(cx, |ws, _, _| {
                for revision in [41, 47] {
                    show_test_snapshot(ws, view_at(revision, "com.superlogical.onboarding.onboarding", None));
                    assert!(!ws.is_terminal_block("b1"));
                    assert_eq!(ws.block_presentation("b1").view, rex_core::block_view::View::Onboarding);
                    assert!(crate::onboarding::is_onboarding(ws.snapshot().block("b1").unwrap().raw()));
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn new_windows_and_empty_servers_create_but_existing_sessions_only_attach() {
    use InitialSession::{Attach, Create, Resolve, Transfer};

    let existing = [session::SessionEntry { id: "id".into(), label: "work".into() }];
    assert!(Opening::QuickTerminal.initial_session(&existing).is_err());
    assert_eq!(Opening::NewSession(Box::default()).initial_session(&existing).unwrap(), Create(None));
    let titled = Opening::NewSession(Box::new(crate::launch_request::Shell {
        label: Some("Lab Alpha".into()),
        ..Default::default()
    }));
    assert_eq!(titled.initial_session(&existing).unwrap(), Create(Some("Lab Alpha")));
    assert_eq!(Opening::Pick(None).initial_session(&[]).unwrap(), Create(Some("main")));
    assert_eq!(Opening::Restore("gone".into()).initial_session(&[]).unwrap(), Create(Some("main")));
    assert_eq!(Opening::Pick(None).initial_session(&existing).unwrap(), Attach("id"));
    assert_eq!(Opening::Pick(Some("work".into())).initial_session(&existing).unwrap(), Resolve("work"));
    assert_eq!(Opening::Restore("id".into()).initial_session(&existing).unwrap(), Attach("id"));
    assert_eq!(Opening::Restore("gone".into()).initial_session(&existing).unwrap(), Attach("id"));
    assert_eq!(
        Opening::Transferred { id: "id".into(), tab: "w".into(), name: "work".into() }.initial_session(&[]).unwrap(),
        Transfer { id: "id", tab: "w", name: "work" }
    );
}

#[::core::prelude::v1::test]
fn remote_onboarding_disables_agents_and_cannot_submit_a_migration_split() {
    use crate::onboarding::{MigrationChoice, MigrationPage};

    let local = "/lab/local.sock";
    let status = crate::integrations::parse_status_json(r#"{"harnesses":[{"id":"pi","detected":true,"items":[]}]}"#);
    let local_page = MigrationPage::new("unix:///lab/local.sock", local, Some(&status), Some(true));
    assert!(local_page.agent_enabled("pi"));
    assert!(local_page.split("session", "walkthrough", "pi").is_some());
    for destination in ["unix:///lab/remote.sock", "http://127.0.0.1:4321", "ssh://terminal.example"] {
        let page = MigrationPage::new(destination, local, Some(&status), Some(true));
        assert!(!page.agent_enabled("pi"));
        assert!(!page.agent_enabled("agy"));
        assert_eq!(page.agent_note("codex"), None);
        assert_eq!(MigrationPage::new(destination, local, None, None).agent_note("pi"), None);
        assert!(!page.can_continue(Some(MigrationChoice::Agent("pi"))));
        assert!(page.can_continue(Some(MigrationChoice::Skip)));
        assert_eq!(
            page.caption(Some(MigrationChoice::Skip)),
            "Agents start from here only on this computer's server. Copy the prompt to use one anywhere."
        );
        assert!(page.split("session", "walkthrough", "pi").is_none());
    }
}

fn view_at(revision: u64, flavor: &str, ui: Option<serde_json::Value>) -> Value {
    let mut view = focused_pane_view(flavor);
    let block = view["windows"][0]["layers"][0]["blocks"][0].as_object_mut().unwrap();
    match ui {
        Some(ui) => block.insert("ui".into(), ui),
        None => block.remove("ui"),
    };
    rex_core::block_view::stamp_rows(&mut view, revision);
    view
}

#[::core::prelude::v1::test]
fn workspace_restores_its_animation_style_when_desktop_motion_returns() {
    use crate::settings::AnimationStyle;

    with_test_clipboard_workspace_configured(
        module_path!(),
        "workspace_restores_its_animation_style_when_desktop_motion_returns",
        |child, _| {
            child.env_remove("REX_GUI_MOTION");
        },
        |workspace, app| {
            app.update(|cx| {
                workspace.update(cx, |ws, _, _| ws.settings.animation_style = AnimationStyle::Snappy).unwrap();
            });
            let transitions =
                [(Style::Natural, Style::Snappy), (Style::Off, Style::Off), (Style::Natural, Style::Snappy)];
            for (system, expected) in transitions {
                app.update(|cx| {
                    if system == Style::Off {
                        workspace
                            .update(cx, |ws, _, _| {
                                ws.shine =
                                    Some(Shine { block: "pane".into(), rows: vec![(1, 0, 3)], start: Instant::now() });
                            })
                            .unwrap();
                    }
                    cx.set_global(SystemMotion(system));
                });
                app.read(|cx| {
                    let ws = workspace.read(cx).unwrap();
                    assert_eq!(ws.motion, expected, "system motion: {system:?}");
                    assert!(ws.shine.is_none(), "a cancelled copy sweep must not resume");
                });
            }
        },
    );
}

#[::core::prelude::v1::test]
fn session_step_lays_out_the_effective_new_session_hint() {
    use crate::switcher::LAID_OUT_NEW_SESSION_HINT;

    with_test_workspace(module_path!(), "session_step_lays_out_the_effective_new_session_hint", |workspace, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, _peer) = rt.block_on(test_control_peer());
        workspace
            .update(cx, |ws, window, cx| {
                ws.open_palette(crate::palette::Mode::Sessions, window, cx);
                bootstrap_test_control(ws, ctl.clone(), ws.accepted_epoch());
            })
            .unwrap();
        let hint = |cx: &mut App| {
            LAID_OUT_NEW_SESSION_HINT.take();
            cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            LAID_OUT_NEW_SESSION_HINT.take()
        };
        assert_eq!(hint(cx).as_deref(), Some("Ctrl+Shift+N"));

        let id = "session.new";
        let chord = crate::keybind::Chord::parse("Ctrl+Alt+Shift+J").unwrap();
        workspace
            .update(cx, |ws, _, _| {
                crate::keybind::remove_key(&mut ws.settings.shortcuts, id, "Ctrl+Shift+N");
                crate::keybind::record(&mut ws.settings.shortcuts, id, &chord).unwrap();
                ws.keys = crate::keybind::Keymap::new(&ws.settings.shortcuts);
            })
            .unwrap();
        assert_eq!(hint(cx).as_deref(), Some("Ctrl+Alt+Shift+J"));

        workspace
            .update(cx, |ws, _, _| {
                crate::keybind::remove_key(&mut ws.settings.shortcuts, id, "Ctrl+Alt+Shift+J");
                ws.keys = crate::keybind::Keymap::new(&ws.settings.shortcuts);
            })
            .unwrap();
        assert_eq!(hint(cx), None);
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn session_step_shortcut_activates_the_named_footer() {
    use futures::StreamExt;

    with_test_workspace(module_path!(), "session_step_shortcut_activates_the_named_footer", |workspace, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        let label = "palette-named-session";
        workspace
            .update(cx, |ws, window, cx| {
                ws.open_palette(crate::palette::Mode::Sessions, window, cx);
                ws.palette.as_ref().unwrap().input.update(cx, |input, cx| input.set_value(label, window, cx));
                ws.rt = rt.handle().clone();
                bootstrap_test_control(ws, ctl.clone(), ctl.connection());
                ws.attachments = Some(Attachments::new(ctl.clone(), ws.accepted_epoch(), ws.shown_id().to_owned()));
            })
            .unwrap();
        cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        for is_held in [true, false] {
            let event = KeyDownEvent {
                keystroke: Keystroke::parse("ctrl-shift-n").unwrap(),
                is_held,
                prefer_character_input: false,
            };
            let result = cx
                .update_window(workspace.into(), |_, window, cx| {
                    window.dispatch_event(PlatformInput::KeyDown(event), cx)
                })
                .unwrap();
            assert!(!result.propagate);
            assert_eq!(workspace.read(cx).unwrap().palette.is_some(), is_held);
        }
        rt.block_on(async {
            let request = tokio::time::timeout(Duration::from_secs(5), peer.next()).await.unwrap();
            let request: Value = serde_json::from_str(&request.unwrap().unwrap().into_text().unwrap()).unwrap();
            assert_eq!(request["method"], "session.create");
            assert_eq!(request["payload"]["label"], label);
            ctl.close();
        });
    });
}

fn enter_scrolled_copy_mode(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    use ghostty_vt::{Terminal, terminal::Options};

    show_test_snapshot(ws, focused_pane_view("com.superlogical.terminal.shell"));
    let mut terminal = Terminal::new(Options { cols: 20, rows: 3, max_scrollback: 100 }).unwrap();
    terminal.vt_write(b"one\r\ntwo\r\nthree\r\nfour\r\nlive");
    let mut pane = Pane::for_terminal(terminal).unwrap();
    pane.scroll_to_top();
    install_test_mirror(ws, "b1", pane);
    ws.command_in(Command::CopyMode, window, cx);
    assert!(ws.surface.copy.is_some());
    assert!(ws.terminals.get("b1").unwrap().pane.scrolled().is_some());
}
