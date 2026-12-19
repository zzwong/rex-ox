use super::*;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant as StdInstant},
};

use gpui_kit::{TestApp, TestAppWindow, WindowOptions};
use rex_core::session::{DeviceId, PairingLink, PairingRequest, PairingStatus};
use serde_json::Value;

use crate::{
    settings::Settings,
    settings_window::{Modal, PairRequest, Section, SettingsWindow},
    workspace::tests::with_test_clipboard_workspace,
};

const REQUEST_ID: &str = "nodekey:abababababababababababababababababababababababababababababababab";
const DEVICE_ID: &str = "nodekey:cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
const LINK: &str = "rex://pair?a=fixture-lab&n=Lab%20Alpha&t=0123456789abcdef012345";
const LINK_TOKEN: &str = "0123456789abcdef012345";
const CODE: &str = "604219";
const OPEN_UNTIL: &str = "2030-01-01T00:00:00Z";
const PAST_OPEN_UNTIL: &str = "2020-01-01T00:00:00Z";

fn status_reply_with(pairing: Value, instance: &str) -> Value {
    json!({
        "pid": 999999,
        "instance_id": instance,
        "started_at": "2026-12-17T00:00:00Z",
        "session_count": 0,
        "pairing": pairing,
    })
}

fn status_reply(pairing: Value) -> Value {
    status_reply_with(pairing, "lab-alpha")
}

fn on_status() -> Value {
    json!({"state": "on", "open_until": OPEN_UNTIL})
}

fn waiting_pairing() -> Value {
    json!({
        "state": "on",
        "open_until": OPEN_UNTIL,
        "request": {
            "device_id": REQUEST_ID,
            "name": "lab-beta",
            "code": CODE,
            "requested_at": "2026-12-19T23:50:00Z",
        },
    })
}

fn waiting_reply() -> Value {
    status_reply(waiting_pairing())
}

fn request_fixture() -> PairingRequest {
    PairingStatus::parse(&waiting_pairing()).unwrap().request.unwrap()
}

fn ready_info(reply: Value) -> super::super::model::ServerLiveInfo {
    super::super::model::ServerLiveInfo {
        status: ServerStatus::parse(&reply),
        version: None,
        negotiated_revision: Some(41),
        whoami: None,
        installed: None,
        pairing: PairingStatus::parse(&reply["pairing"]),
    }
}

#[derive(Clone)]
enum Behavior {
    Default,
    Reply(Value),
    Delay(Duration),
    Drop,
}

struct ScriptState {
    status_reply: Value,
    link: String,
    behaviors: HashMap<String, Behavior>,
    calls: HashMap<String, usize>,
    log: Vec<(u64, String, StdInstant)>,
    next_connection: u64,
    refuse_connections: bool,
    refuse_fresh_connections: bool,
}

struct ScriptedServer {
    path: PathBuf,
    state: Arc<Mutex<ScriptState>>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for ScriptedServer {
    fn drop(&mut self) {
        self.runtime.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

impl ScriptedServer {
    fn calls(&self, method: &str) -> usize {
        self.state.lock().unwrap().calls.get(method).copied().unwrap_or(0)
    }

    fn set_status_reply(&self, reply: Value) {
        self.state.lock().unwrap().status_reply = reply;
    }

    fn set_pairing(&self, pairing: Value) {
        self.state.lock().unwrap().status_reply["pairing"] = pairing;
    }

    fn set_behavior(&self, method: &str, behavior: Behavior) {
        self.state.lock().unwrap().behaviors.insert(method.to_owned(), behavior);
    }

    fn set_refuse_connections(&self, refuse: bool) {
        self.state.lock().unwrap().refuse_connections = refuse;
    }

    fn set_refuse_fresh_connections(&self, refuse: bool) {
        self.state.lock().unwrap().refuse_fresh_connections = refuse;
    }

    fn stop(&mut self) {
        self.runtime.take();
    }

    fn link(&self) -> String {
        self.state.lock().unwrap().link.clone()
    }

    fn log(&self) -> Vec<(u64, String, StdInstant)> {
        self.state.lock().unwrap().log.clone()
    }

    fn status_times_on(&self, connection: u64) -> Vec<StdInstant> {
        self.log()
            .into_iter()
            .filter(|(id, method, _)| *id == connection && method == "server.status")
            .map(|(_, _, at)| at)
            .collect()
    }
}

fn open_until_from(status: &Value) -> Value {
    status["pairing"]["open_until"].as_str().map(|s| json!(s)).unwrap_or_else(|| json!(OPEN_UNTIL))
}

fn default_payload(state: &ScriptState, method: &str) -> Option<Value> {
    match method {
        "server.status" => Some(state.status_reply.clone()),
        "server.version" => Some(json!({"rex_version": "fixture"})),
        "server.whoami" => Some(json!({"principal": {"kind": "local", "transport": "unix"}})),
        "server.pairing.open" => {
            let open_until = open_until_from(&state.status_reply);
            Some(json!({
                "link": state.link,
                "pairing": {"state": "on", "open_until": open_until},
            }))
        }
        "server.pairing.confirm" => Some(json!({
            "pairing": {
                "state": "on",
                "devices": [{
                    "id": DEVICE_ID,
                    "name": "lab-beta",
                    "paired_at": "2026-12-17T00:00:00Z",
                    "connected": true,
                }],
            },
        })),
        "server.pairing.reject" => {
            let open_until = open_until_from(&state.status_reply);
            Some(json!({"pairing": {"state": "on", "open_until": open_until}}))
        }
        "server.pairing.close" => Some(json!({"pairing": {"state": "off"}})),
        _ => None,
    }
}

async fn handle_scripted_connection(stream: tokio::net::UnixStream, state: Arc<Mutex<ScriptState>>) {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
    };
    #[allow(clippy::result_large_err)]
    let mut ws = tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
        response
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", rex_core::control::CONTROL_SUBPROTOCOL.parse().unwrap());
        Ok(response)
    })
    .await
    .unwrap();
    let hello = match ws.next().await {
        Some(Ok(Message::Text(text))) => text,
        _ => return,
    };
    let hello: Value = serde_json::from_str(hello.as_str()).unwrap_or(Value::Null);
    if state.lock().unwrap().refuse_fresh_connections && hello.get("reconnect_token").is_none() {
        return;
    }
    let connection = {
        let mut st = state.lock().unwrap();
        st.next_connection += 1;
        st.next_connection
    };
    let welcome = json!({
        "type": "welcome", "protocol": rex_core::control::CONTROL_SUBPROTOCOL,
        "api_revision": 41, "api_min_revision": 0, "api_server_revision": 41,
        "client": {"id": "fixture", "reconnect_token": "fixture", "resumed": false},
        "limits": {"max_message_bytes": 1_048_576},
    });
    ws.send(Message::text(welcome.to_string())).await.unwrap();
    while let Some(frame) = ws.next().await {
        let Ok(frame) = frame else { break };
        let Message::Text(text) = frame else {
            if matches!(frame, Message::Close(_)) {
                break;
            }
            continue;
        };
        let request: Value = serde_json::from_str(text.as_str()).unwrap();
        let method = request["method"].as_str().unwrap_or_default().to_owned();
        let reply_id = request["id"].clone();
        let (behavior, payload) = {
            let mut st = state.lock().unwrap();
            *st.calls.entry(method.clone()).or_default() += 1;
            st.log.push((connection, method.clone(), StdInstant::now()));
            let behavior = st.behaviors.get(&method).cloned().unwrap_or(Behavior::Default);
            let payload = default_payload(&st, &method);
            (behavior, payload)
        };
        match behavior {
            Behavior::Drop => break,
            Behavior::Reply(sent) => {
                let reply = json!({"type": "response", "id": reply_id, "payload": sent});
                if ws.send(Message::text(reply.to_string())).await.is_err() {
                    break;
                }
            }
            Behavior::Default | Behavior::Delay(_) => {
                if let Behavior::Delay(delay) = behavior {
                    tokio::time::sleep(delay).await;
                }
                let Some(payload) = payload else {
                    let reply = json!({
                        "type": "response", "id": reply_id,
                        "error": {"code": "method_not_found", "message": "fixture"}
                    });
                    if ws.send(Message::text(reply.to_string())).await.is_err() {
                        break;
                    }
                    continue;
                };
                let reply = json!({"type": "response", "id": reply_id, "payload": payload});
                if ws.send(Message::text(reply.to_string())).await.is_err() {
                    break;
                }
            }
        }
    }
}

fn start_scripted_server(path: PathBuf, status_reply: Value) -> ScriptedServer {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let listener = runtime.block_on(async { tokio::net::UnixListener::bind(&path).unwrap() });
    let state = Arc::new(Mutex::new(ScriptState {
        status_reply,
        link: LINK.to_owned(),
        behaviors: HashMap::new(),
        calls: HashMap::new(),
        log: Vec::new(),
        next_connection: 0,
        refuse_connections: false,
        refuse_fresh_connections: false,
    }));
    let server_state = state.clone();
    runtime.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { break };
            if server_state.lock().unwrap().refuse_connections {
                drop(stream);
                continue;
            }
            let state = server_state.clone();
            tokio::spawn(async move { handle_scripted_connection(stream, state).await });
        }
    });
    ScriptedServer { path, state, runtime: Some(runtime) }
}

fn open_settings(app: &mut TestApp, endpoint: &str) -> TestAppWindow<SettingsWindow> {
    app.open_window_with_options(WindowOptions::default(), |window, cx| {
        SettingsWindow::new(
            Page::Section(Section::General),
            false,
            Settings::default(),
            Some(endpoint.to_owned()),
            endpoint.to_owned(),
            Default::default(),
            crate::diagnostics::local(endpoint, false, false),
            None,
            window,
            cx,
        )
    })
}

fn load_ready(window: &mut TestAppWindow<SettingsWindow>, reply: Value) {
    window.update(|sw, window, cx| {
        window.activate_window();
        sw.server_state.load = ServerLiveLoad::Ready(Box::new(ready_info(reply)));
        sw.nav.push(Page::Section(Section::Server));
        cx.notify();
    });
    window.draw();
}

fn wait_for(
    app: &mut TestApp,
    window: &mut TestAppWindow<SettingsWindow>,
    what: &str,
    done: impl Fn(&SettingsWindow) -> bool,
) {
    for _ in 0..500 {
        app.run_until_parked();
        if window.read(|sw, _| done(sw)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}");
}

fn open_pair_sheet(app: &mut TestApp, window: &mut TestAppWindow<SettingsWindow>) {
    window.update(|sw, window, cx| {
        sw.request_pair(PairRequest::CurrentServer, window, cx);
        cx.notify();
    });
    wait_for(app, window, "the eligible Pair Device sheet", |sw| {
        sw.modal == Some(Modal::Pair)
            && sw
                .pair_sheet
                .as_ref()
                .is_some_and(|sheet| sheet.phase == SheetPhase::Tailscale && sheet.session.is_none())
    });
    window.draw();
}

fn open_link_ready(app: &mut TestApp, window: &mut TestAppWindow<SettingsWindow>) {
    open_pair_sheet(app, window);
    window.update(|sw, _, cx| sw.begin_pairing_link(cx));
    wait_for(app, window, "the pairing link", |sw| {
        sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady && sheet.link.is_some())
    });
    window.draw();
}

fn open_waiting(app: &mut TestApp, window: &mut TestAppWindow<SettingsWindow>, server: &ScriptedServer) {
    open_link_ready(app, window);
    server.set_pairing(waiting_pairing());
    wait_for(app, window, "a device waiting to pair", |sw| {
        sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::Waiting && sheet.request.is_some())
    });
    window.draw();
}

fn service_path(name: &str) -> PathBuf {
    let _ = name;
    Settings::settings_path().unwrap().with_file_name(format!(
        "pair-sheet-{}-{}.sock",
        std::process::id(),
        NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed)
    ))
}

fn with_sheet_test(
    module: &str,
    name: &str,
    initial: Value,
    test: impl FnOnce(&mut TestApp, TestAppWindow<SettingsWindow>, ScriptedServer, String) + 'static,
) {
    with_test_clipboard_workspace(module, name, move |_, app| {
        let path = service_path(name);
        let server = start_scripted_server(path.clone(), initial);
        let endpoint = format!("unix://{}", path.display());
        let mut window = open_settings(app, &endpoint);
        load_ready(&mut window, server.state.lock().unwrap().status_reply.clone());
        test(app, window, server, endpoint);
    });
}

#[::core::prelude::v1::test]
fn sheet_never_opens_a_window_until_asked() {
    with_sheet_test(
        module_path!(),
        "sheet_never_opens_a_window_until_asked",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_pair_sheet(app, &mut window);
            std::thread::sleep(Duration::from_millis(1200));
            app.run_until_parked();
            assert_eq!(server.calls("server.pairing.open"), 0, "opening the sheet never opens a window");
            window.read(|sw, _| {
                let sheet = sw.pair_sheet.as_ref().expect("eligible sheet");
                assert_eq!(sheet.phase, SheetPhase::Tailscale);
                assert_eq!(sheet.endpoint, sw.server.local_endpoint);
            });
            window.update(|sw, _, cx| sw.begin_pairing_link(cx));
            wait_for(app, &mut window, "the requested pairing link", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady)
            });
            assert_eq!(server.calls("server.pairing.open"), 1);
        },
    );
}

#[::core::prelude::v1::test]
fn tailscale_phase_does_not_poll_or_react_to_server_stop() {
    with_sheet_test(
        module_path!(),
        "tailscale_phase_does_not_poll_or_react_to_server_stop",
        status_reply(on_status()),
        |app, mut window, mut server, _| {
            open_pair_sheet(app, &mut window);
            let status_calls = server.calls("server.status");
            let log_len = server.log().len();
            std::thread::sleep(Duration::from_millis(1200));
            app.run_until_parked();
            assert_eq!(server.calls("server.status"), status_calls, "the Tailscale phase makes no status calls");
            assert_eq!(server.log().len(), log_len);
            window.read(|sw, _| {
                let sheet = sw.pair_sheet.as_ref().expect("sheet");
                assert_eq!(sheet.phase, SheetPhase::Tailscale);
                assert!(sheet.session.is_none());
                assert!(sheet.link.is_none());
            });
            server.stop();
            std::thread::sleep(Duration::from_millis(300));
            app.run_until_parked();
            window.read(|sw, _| {
                let sheet = sw.pair_sheet.as_ref().expect("sheet");
                assert_eq!(sheet.phase, SheetPhase::Tailscale);
                assert!(sheet.session.is_none());
                assert!(sheet.link.is_none());
                assert!(sheet.notice.is_none());
            });
        },
    );
}

#[::core::prelude::v1::test]
fn use_tailscale_instead_stops_the_link_session() {
    with_sheet_test(
        module_path!(),
        "use_tailscale_instead_stops_the_link_session",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_link_ready(app, &mut window);
            window.update(|sw, _, cx| sw.use_tailscale_instead(cx));
            wait_for(app, &mut window, "the Tailscale sheet without a session", |sw| {
                sw.pair_sheet
                    .as_ref()
                    .is_some_and(|sheet| sheet.phase == SheetPhase::Tailscale && sheet.session.is_none())
                    && server.calls("server.pairing.close") == 1
            });
            let status_calls = server.calls("server.status");
            std::thread::sleep(Duration::from_millis(1200));
            app.run_until_parked();
            assert_eq!(server.calls("server.status"), status_calls, "the Tailscale sheet stops polling");
            window.read(|sw, _| {
                let sheet = sw.pair_sheet.as_ref().expect("sheet");
                assert!(sheet.link.is_none());
                assert!(sheet.our_open_until.is_none());
            });
        },
    );
}

#[::core::prelude::v1::test]
fn failed_first_connection_exits_worker_and_retry_starts_fresh_session() {
    with_sheet_test(
        module_path!(),
        "failed_first_connection_exits_worker_and_retry_starts_fresh_session",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_pair_sheet(app, &mut window);
            server.set_refuse_connections(true);
            window.update(|sw, _, cx| sw.begin_pairing_link(cx));
            wait_for(app, &mut window, "lost contact after a failed connect", |sw| {
                sw.pair_sheet
                    .as_ref()
                    .is_some_and(|sheet| sheet.phase == SheetPhase::LostContact && sheet.session.is_some())
            });
            let stale_id = window.read(|sw, _| sw.pair_sheet.as_ref().unwrap().session.as_ref().unwrap().id);
            server.set_refuse_connections(false);
            window.update(|sw, _, cx| sw.check_pairing_contact(cx));
            wait_for(app, &mut window, "the fresh link session", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady && sheet.link.is_some())
            });
            window.read(|sw, _| {
                let sheet = sw.pair_sheet.as_ref().unwrap();
                assert_ne!(sheet.session.as_ref().unwrap().id, stale_id, "a fresh session replaced the dead worker");
            });
            assert_eq!(server.calls("server.pairing.open"), 1);
        },
    );
}

#[::core::prelude::v1::test]
fn reconnect_reads_status_and_shows_restart_copy() {
    with_sheet_test(
        module_path!(),
        "reconnect_reads_status_and_shows_restart_copy",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_link_ready(app, &mut window);
            server.set_refuse_fresh_connections(true);
            server.set_behavior("server.status", Behavior::Drop);
            wait_for(app, &mut window, "lost contact on the dropped control", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LostContact)
            });
            server.set_status_reply(status_reply_with(on_status(), "lab-beta"));
            server.set_behavior("server.status", Behavior::Default);
            wait_for(app, &mut window, "the restart copy", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::ServerRestarted)
            });
            window.read(|sw, _| {
                let sheet = sw.pair_sheet.as_ref().unwrap();
                assert!(sheet.link.is_none(), "the link is dropped after the restart");
            });
        },
    );
}

#[::core::prelude::v1::test]
fn done_while_opening_closes_the_opened_window() {
    with_sheet_test(
        module_path!(),
        "done_while_opening_closes_the_opened_window",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_pair_sheet(app, &mut window);
            server.set_behavior("server.pairing.open", Behavior::Delay(Duration::from_millis(400)));
            window.update(|sw, _, cx| sw.begin_pairing_link(cx));
            wait_for(app, &mut window, "the in-flight open", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::Opening)
                    && server.calls("server.pairing.open") == 1
            });
            window.update(|sw, _, cx| sw.close_modal(cx));
            wait_for(app, &mut window, "the opened window to close", |sw| {
                sw.modal.is_none() && server.calls("server.pairing.close") == 1
            });
            std::thread::sleep(Duration::from_millis(1200));
            app.run_until_parked();
            assert_eq!(server.calls("server.pairing.open"), 1, "the open is never resent");
            assert_eq!(server.calls("server.pairing.close"), 1, "the window opened after Done is closed");
        },
    );
}

#[::core::prelude::v1::test]
fn pairing_link_button_opens_one_window_and_polls_once_a_second() {
    with_sheet_test(
        module_path!(),
        "pairing_link_button_opens_one_window_and_polls_once_a_second",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_link_ready(app, &mut window);
            assert_eq!(server.calls("server.pairing.open"), 1);
            let open_connection = server
                .log()
                .into_iter()
                .find(|(_, method, _)| method == "server.pairing.open")
                .map(|(id, _, _)| id)
                .expect("the open call");
            let opened_at = server
                .log()
                .into_iter()
                .find(|(_, method, _)| method == "server.pairing.open")
                .map(|(_, _, at)| at)
                .unwrap();
            std::thread::sleep(Duration::from_millis(2600));
            app.run_until_parked();
            let mut times: Vec<StdInstant> = server
                .log()
                .into_iter()
                .filter(|(id, method, at)| {
                    *id == open_connection && method == "server.status" && *at > opened_at + Duration::from_millis(100)
                })
                .map(|(_, _, at)| at)
                .collect();
            times.sort();
            assert!(times.len() >= 2, "expected about two polls: {times:?}");
            for pair in times.windows(2) {
                let gap = pair[1].duration_since(pair[0]);
                assert!(gap >= Duration::from_millis(700), "polls are too close: {gap:?}");
                assert!(gap <= Duration::from_millis(2200), "polls are too far apart: {gap:?}");
            }
            assert_eq!(server.calls("server.pairing.open"), 1);
            window.read(|sw, _| {
                assert_eq!(sw.pair_sheet.as_ref().unwrap().phase, SheetPhase::LinkReady);
            });
        },
    );
}

#[::core::prelude::v1::test]
fn sheet_close_closes_only_its_own_window() {
    with_sheet_test(
        module_path!(),
        "sheet_close_closes_only_its_own_window",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_link_ready(app, &mut window);
            let replaced = "2030-02-02T00:00:00Z";
            server.set_pairing(json!({"state": "on", "open_until": replaced}));
            wait_for(app, &mut window, "the replaced window status", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.latest_open_until.as_deref() == Some(replaced))
            });
            window.update(|sw, _, cx| sw.close_modal(cx));
            std::thread::sleep(Duration::from_millis(250));
            app.run_until_parked();
            assert_eq!(server.calls("server.pairing.close"), 0, "another tool's window is not closed");

            server.set_pairing(on_status());
            window.update(|sw, window, cx| {
                sw.request_pair(PairRequest::CurrentServer, window, cx);
                cx.notify();
            });
            wait_for(app, &mut window, "a fresh sheet", |sw| {
                sw.pair_sheet
                    .as_ref()
                    .is_some_and(|sheet| sheet.phase == SheetPhase::Tailscale && sheet.session.is_none())
            });
            window.update(|sw, _, cx| sw.begin_pairing_link(cx));
            wait_for(app, &mut window, "our fresh link", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady)
            });
            window.update(|sw, _, cx| sw.close_modal(cx));
            wait_for(app, &mut window, "our window to close", |sw| {
                sw.modal.is_none() && server.calls("server.pairing.close") == 1
            });
        },
    );
}

#[::core::prelude::v1::test]
fn review_mode_never_opens_or_closes() {
    with_sheet_test(
        module_path!(),
        "review_mode_never_opens_or_closes",
        waiting_reply(),
        |app, mut window, server, _| {
            let request = request_fixture();
            window.update(|sw, window, cx| {
                sw.request_review_pair(request.clone(), window, cx);
                cx.notify();
            });
            window.draw();
            wait_for(app, &mut window, "review mode waiting", |sw| {
                sw.pair_sheet
                    .as_ref()
                    .is_some_and(|sheet| sheet.review && sheet.phase == SheetPhase::Waiting && sheet.session.is_some())
            });
            std::thread::sleep(Duration::from_millis(1100));
            app.run_until_parked();
            assert_eq!(server.calls("server.pairing.open"), 0);
            assert_eq!(server.calls("server.pairing.close"), 0);
            window.update(|sw, _, cx| sw.pairing_choice(ChoiceAction::Reject, cx));
            wait_for(app, &mut window, "the reviewed rejection", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::Rejected)
            });
            assert_eq!(server.calls("server.pairing.reject"), 1);
            window.update(|sw, _, cx| sw.close_modal(cx));
            std::thread::sleep(Duration::from_millis(250));
            app.run_until_parked();
            assert_eq!(server.calls("server.pairing.open"), 0);
            assert_eq!(server.calls("server.pairing.close"), 0);
        },
    );
}

#[::core::prelude::v1::test]
fn approve_and_reject_are_never_default_or_initial_focus() {
    with_sheet_test(
        module_path!(),
        "approve_and_reject_are_never_default_or_initial_focus",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_waiting(app, &mut window, &server);
            window.update(|sw, window, cx| {
                assert!(sw.modal_focus.is_focused(window), "focus starts on the sheet");
                let reject = sw.control_focus("pair-reject", cx);
                let approve = sw.control_focus("pair-approve", cx);
                assert_ne!(window.focused(cx), Some(reject));
                assert_ne!(window.focused(cx), Some(approve));
            });
            window.simulate_keystrokes("enter");
            std::thread::sleep(Duration::from_millis(150));
            app.run_until_parked();
            assert_eq!(server.calls("server.pairing.confirm"), 0);
            assert_eq!(server.calls("server.pairing.reject"), 0);
            window.update(|sw, window, _cx| {
                assert!(sw.modal_focus.is_focused(window), "Enter on the sheet chooses nothing");
            });
            window.simulate_keystrokes("tab");
            window.draw();
            window.update(|sw, window, cx| {
                assert!(sw.control_focus("pair-reject", cx).is_focused(window), "Reject comes first");
            });
            window.simulate_keystrokes("tab");
            window.draw();
            window.update(|sw, window, cx| {
                assert!(sw.control_focus("pair-approve", cx).is_focused(window), "Approve comes second");
            });
            window.simulate_keystrokes("tab");
            window.draw();
            window.update(|sw, window, cx| {
                assert!(sw.control_focus("pair-done", cx).is_focused(window), "Done comes last");
            });
            window.simulate_keystrokes("shift-tab");
            window.draw();
            window.update(|sw, window, cx| {
                assert!(sw.control_focus("pair-approve", cx).is_focused(window), "Shift+Tab reverses");
            });
            window.simulate_keystrokes("shift-tab");
            window.draw();
            window.update(|sw, window, cx| {
                assert!(sw.control_focus("pair-reject", cx).is_focused(window));
            });
            assert_eq!(server.calls("server.pairing.confirm"), 0);
            assert_eq!(server.calls("server.pairing.reject"), 0);
        },
    );
}

#[::core::prelude::v1::test]
fn unknown_approve_is_not_resent_and_disables_the_request() {
    with_sheet_test(
        module_path!(),
        "unknown_approve_is_not_resent_and_disables_the_request",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_waiting(app, &mut window, &server);
            server.set_behavior("server.pairing.confirm", Behavior::Drop);
            window.update(|sw, _, cx| sw.pairing_choice(ChoiceAction::Approve, cx));
            wait_for(app, &mut window, "the unconfirmed choice", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| {
                    let id = DeviceId::parse(REQUEST_ID).unwrap();
                    sheet.phase == SheetPhase::Waiting && sheet.request_disabled(&id) && sheet.unconfirmed_note()
                })
            });
            window.update(|sw, _, cx| sw.pairing_choice(ChoiceAction::Approve, cx));
            std::thread::sleep(Duration::from_millis(1300));
            app.run_until_parked();
            assert_eq!(server.calls("server.pairing.confirm"), 1, "the unknown approve is never resent");
            window.read(|sw, _| {
                let sheet = sw.pair_sheet.as_ref().unwrap();
                let request = &sheet.request.as_ref().unwrap();
                assert!(sheet.request_disabled(&request.device_id));
                assert_eq!(sw.server_state.last_error, None);
            });
        },
    );
}

#[::core::prelude::v1::test]
fn unknown_open_offers_new_link_without_resending() {
    with_sheet_test(
        module_path!(),
        "unknown_open_offers_new_link_without_resending",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_pair_sheet(app, &mut window);
            server.set_behavior("server.pairing.open", Behavior::Drop);
            window.update(|sw, _, cx| sw.begin_pairing_link(cx));
            wait_for(app, &mut window, "the unconfirmed open", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::OpenUnconfirmed)
            });
            std::thread::sleep(Duration::from_millis(1200));
            app.run_until_parked();
            assert_eq!(server.calls("server.pairing.open"), 1, "an unknown open is not resent");
            window.draw();
            window.read(|sw, _| {
                assert!(sw.rendered_control_focus("pair-new-link").is_some());
            });
            server.set_behavior("server.pairing.open", Behavior::Default);
            window.update(|sw, _, cx| sw.new_pairing_link(cx));
            wait_for(app, &mut window, "a new pairing link", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady)
            });
            assert_eq!(server.calls("server.pairing.open"), 2);
        },
    );
}

#[::core::prelude::v1::test]
fn expiry_stops_polling_and_offers_new_link() {
    with_sheet_test(
        module_path!(),
        "expiry_stops_polling_and_offers_new_link",
        status_reply(json!({"state": "on", "open_until": PAST_OPEN_UNTIL})),
        |app, mut window, server, _| {
            open_link_ready(app, &mut window);
            let open_connection = server
                .log()
                .into_iter()
                .find(|(_, method, _)| method == "server.pairing.open")
                .map(|(id, _, _)| id)
                .expect("the open call");
            wait_for(app, &mut window, "the expired link", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::Expired)
            });
            let polls = server.status_times_on(open_connection).len();
            std::thread::sleep(Duration::from_millis(1400));
            app.run_until_parked();
            assert_eq!(server.status_times_on(open_connection).len(), polls, "expired links stop polling");
            window.draw();
            window.read(|sw, _| {
                let sheet = sw.pair_sheet.as_ref().unwrap();
                assert_eq!(sheet.phase, SheetPhase::Expired);
                assert!(sheet.link.is_none());
                assert!(sw.rendered_control_focus("pair-new-link").is_some());
            });
        },
    );
}

#[::core::prelude::v1::test]
fn device_withdrawal_returns_to_the_code() {
    with_sheet_test(
        module_path!(),
        "device_withdrawal_returns_to_the_code",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_waiting(app, &mut window, &server);
            server.set_pairing(on_status());
            wait_for(app, &mut window, "the device to give up", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::DeviceGaveUp)
            });
            window.draw();
            window.read(|sw, _| {
                let sheet = sw.pair_sheet.as_ref().unwrap();
                assert!(sheet.link.is_some(), "the link remains for another device");
                assert_eq!(sheet.phase, SheetPhase::DeviceGaveUp);
            });
        },
    );
}

#[::core::prelude::v1::test]
fn instance_change_ends_the_session() {
    with_sheet_test(
        module_path!(),
        "instance_change_ends_the_session",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_link_ready(app, &mut window);
            server.set_status_reply(status_reply_with(
                json!({"state": "on", "open_until": "2030-01-01T00:00:00Z"}),
                "lab-beta",
            ));
            wait_for(app, &mut window, "the server restart", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::ServerRestarted)
            });
            wait_for(app, &mut window, "our old window to close", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.session.is_none())
                    && server.calls("server.pairing.close") == 1
            });
            window.read(|sw, _| {
                let sheet = sw.pair_sheet.as_ref().unwrap();
                assert!(sheet.link.is_none(), "the link is dropped");
            });
            let log_before = server.log().len();
            std::thread::sleep(Duration::from_millis(1300));
            app.run_until_parked();
            assert_eq!(server.log().len(), log_before, "the restarted sheet stops polling");
            window.update(|sw, _, cx| sw.new_pairing_link(cx));
            wait_for(app, &mut window, "the new session's link", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady)
            });
            assert_eq!(server.calls("server.pairing.open"), 2);
        },
    );
}

#[::core::prelude::v1::test]
fn server_change_closes_our_window_on_the_old_endpoint() {
    with_test_clipboard_workspace(module_path!(), "server_change_closes_our_window_on_the_old_endpoint", |_, app| {
        let old_path = service_path("old");
        let new_path = service_path("new");
        let old_server = start_scripted_server(old_path.clone(), status_reply(on_status()));
        let new_server = start_scripted_server(new_path.clone(), status_reply(on_status()));
        let old_endpoint = format!("unix://{}", old_path.display());
        let new_endpoint = format!("unix://{}", new_path.display());
        let mut window = open_settings(app, &old_endpoint);
        load_ready(&mut window, status_reply(on_status()));
        open_link_ready(app, &mut window);
        assert_eq!(old_server.calls("server.pairing.open"), 1);
        window.update(|sw, _, cx| {
            sw.set_server_context(&new_endpoint, crate::diagnostics::local(&new_endpoint, false, false), cx);
            cx.notify();
        });
        window.draw();
        wait_for(app, &mut window, "the old window to close", |sw| {
            sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::ServerChanged)
                && old_server.calls("server.pairing.close") == 1
        });
        window.read(|sw, _| {
            let sheet = sw.pair_sheet.as_ref().unwrap();
            assert!(sheet.session.is_none());
            assert!(sheet.link.is_none());
            assert_eq!(sw.modal, Some(Modal::Pair));
        });
        std::thread::sleep(Duration::from_millis(1200));
        app.run_until_parked();
        assert_eq!(old_server.calls("server.pairing.open"), 1);
        assert_eq!(new_server.calls("server.pairing.open"), 0);
    });
}

#[::core::prelude::v1::test]
fn copy_link_clears_clipboard_on_close_if_unchanged() {
    with_sheet_test(
        module_path!(),
        "copy_link_clears_clipboard_on_close_if_unchanged",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_link_ready(app, &mut window);
            window.update(|sw, _, cx| sw.copy_pairing_link(cx));
            let link = server.link();
            let clipboard = app.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
            assert_eq!(clipboard.as_deref(), Some(link.as_str()));
            window.read(|sw, _| {
                assert_eq!(sw.toast.as_ref().map(|(m, _)| m.as_ref()), Some("Copied pairing link"));
            });
            window.update(|sw, _, cx| sw.close_modal(cx));
            let mut cleared = false;
            for _ in 0..100 {
                app.run_until_parked();
                let clip = app.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
                if window.read(|sw, _| sw.modal.is_none()) && clip.as_deref() != Some(link.as_str()) {
                    cleared = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(cleared, "closing the sheet clears an unchanged copied link");

            server.set_pairing(on_status());
            window.update(|sw, window, cx| {
                sw.request_pair(PairRequest::CurrentServer, window, cx);
                cx.notify();
            });
            wait_for(app, &mut window, "a fresh sheet", |sw| {
                sw.pair_sheet
                    .as_ref()
                    .is_some_and(|sheet| sheet.phase == SheetPhase::Tailscale && sheet.session.is_none())
            });
            window.update(|sw, _, cx| sw.begin_pairing_link(cx));
            wait_for(app, &mut window, "a fresh link", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::LinkReady)
            });
            window.update(|sw, _, cx| sw.copy_pairing_link(cx));
            app.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("newer copy".to_owned())));
            window.update(|sw, _, cx| sw.close_modal(cx));
            std::thread::sleep(Duration::from_millis(250));
            app.run_until_parked();
            let clipboard = app.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()));
            assert_eq!(clipboard.as_deref(), Some("newer copy"));
        },
    );
}

#[::core::prelude::v1::test]
fn link_and_code_never_reach_toasts_titles_or_last_error() {
    with_sheet_test(
        module_path!(),
        "link_and_code_never_reach_toasts_titles_or_last_error",
        status_reply(on_status()),
        |app, mut window, server, _| {
            open_waiting(app, &mut window, &server);
            server.set_behavior(
                "server.pairing.confirm",
                Behavior::Reply(json!({
                    "pairing": {
                        "state": "on",
                        "devices": [{
                            "id": DEVICE_ID,
                            "name": "Zyxwv Lab",
                            "paired_at": "2026-12-17T00:00:00Z",
                            "connected": true,
                        }],
                    },
                })),
            );
            window.update(|sw, _, cx| sw.copy_pairing_link(cx));
            window.read(|sw, _| {
                let toast = sw.toast.as_ref().map(|(m, _)| m.as_ref().to_owned()).unwrap_or_default();
                assert_eq!(toast, "Copied pairing link");
                assert!(!toast.contains(LINK_TOKEN));
                assert_eq!(sw.server_state.last_error, None);
            });
            window.update(|sw, _, cx| sw.pairing_choice(ChoiceAction::Approve, cx));
            wait_for(app, &mut window, "the paired state", |sw| {
                sw.pair_sheet.as_ref().is_some_and(|sheet| sheet.phase == SheetPhase::Approved)
            });
            window.draw();
            window.read(|sw, _| {
                let toast = sw.toast.as_ref().map(|(m, _)| m.as_ref().to_owned()).unwrap_or_default();
                assert_eq!(toast, "Device paired");
                for secret in [LINK, LINK_TOKEN, CODE, REQUEST_ID, DEVICE_ID] {
                    assert!(!toast.contains(secret), "toast leaked {secret}: {toast}");
                }
                assert_eq!(sw.server_state.last_error, None);
                let sheet = sw.pair_sheet.as_ref().unwrap();
                assert_eq!(sheet.approved_name.as_deref(), Some("lab-beta"));
            });
            window.read(|sw, _| {
                assert_eq!(sw.server_state.last_error, None);
                assert_eq!(sw.modal, Some(Modal::Pair));
            });
        },
    );
}

#[::core::prelude::v1::test]
fn ineligible_server_keeps_tailnet_sheet() {
    if !crate::workspace::tests::test_workspace_child(
        module_path!(),
        "ineligible_server_keeps_tailnet_sheet",
        |_, _| {},
    ) {
        return;
    }
    let platform = gpui_linux::linux_platform(gpui_kit::WindowingModes::HEADLESS);
    let app = gpui_kit::TestAppContext::build_with_text_system(
        gpui_kit::TestDispatcher::new(0),
        None,
        platform.text_system(),
    );
    let endpoint = "unix:///fixture/lab-alpha.sock";
    let settings = app.update(|cx| {
        gpui_kit::init(cx);
        crate::settings_window::open_window(
            Section::General,
            Settings::default(),
            Some(endpoint.to_owned()),
            endpoint.to_owned(),
            crate::diagnostics::local(endpoint, false, false),
            cx,
        )
        .unwrap()
    });
    let mut view = gpui_kit::VisualTestContext::from_window(settings.into(), &app);
    view.simulate_accessibility_activation();
    settings
        .update(&mut view, |sw, window, cx| {
            window.activate_window();
            let reply = status_reply(json!(null));
            sw.nav.push(Page::Section(Section::Server));
            sw.server_state.busy = None;
            sw.server_state.load = ServerLiveLoad::Ready(Box::new(ready_info(reply)));
            sw.server.pairing = Ok("https://lab-alpha.tailfixture.ts.net".to_owned());
            sw.modal = Some(Modal::Pair);
            sw.modal_focus.focus(window, cx);
            sw.sync_pair_sheet_after_status();
            assert!(sw.pair_sheet.is_none());
            cx.notify();
        })
        .unwrap();
    view.run_until_parked();
    view.update(|window, cx| {
        window.draw(cx).clear(cx);
        let tree: Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
        let labels: Vec<String> = tree["nodes"]
            .as_object()
            .unwrap()
            .values()
            .filter_map(|node| node["aria"]["label"].as_str().map(str::to_owned))
            .collect();
        assert!(labels.iter().any(|label| label == "Copy Address"), "legacy tailnet sheet: {labels:?}");
        assert!(!labels.iter().any(|label| label == "Use a Pairing Link Instead"));
        assert!(!labels.iter().any(|label| label == "Copy Link"));
    });
}

#[::core::prelude::v1::test]
fn qr_view_has_image_role_and_fixed_name() {
    if !crate::workspace::tests::test_workspace_child(
        module_path!(),
        "qr_view_has_image_role_and_fixed_name",
        |_, _| {},
    ) {
        return;
    }
    let platform = gpui_linux::linux_platform(gpui_kit::WindowingModes::HEADLESS);
    let app = gpui_kit::TestAppContext::build_with_text_system(
        gpui_kit::TestDispatcher::new(0),
        None,
        platform.text_system(),
    );
    let endpoint = "unix:///fixture/lab-alpha.sock";
    let settings = app.update(|cx| {
        gpui_kit::init(cx);
        crate::settings_window::open_window(
            Section::General,
            Settings::default(),
            Some(endpoint.to_owned()),
            endpoint.to_owned(),
            crate::diagnostics::local(endpoint, false, false),
            cx,
        )
        .unwrap()
    });
    let mut view = gpui_kit::VisualTestContext::from_window(settings.into(), &app);
    view.simulate_accessibility_activation();
    settings
        .update(&mut view, |sw, window, cx| {
            window.activate_window();
            let reply = status_reply(on_status());
            sw.nav.push(Page::Section(Section::Server));
            sw.server_state.busy = None;
            sw.server_state.load = ServerLiveLoad::Ready(Box::new(ready_info(reply)));
            let mut sheet =
                PairingSheet::new(endpoint.to_owned(), Some("lab-alpha".to_owned()), false, SheetPhase::LinkReady);
            sheet.link = Some(PairingLink::new(LINK));
            sheet.our_open_until = Some(OPEN_UNTIL.to_owned());
            sheet.latest_open_until = Some(OPEN_UNTIL.to_owned());
            sw.pair_sheet = Some(sheet);
            sw.modal = Some(Modal::Pair);
            sw.modal_focus.focus(window, cx);
            cx.notify();
        })
        .unwrap();
    view.run_until_parked();
    view.update(|window, cx| {
        window.draw(cx).clear(cx);
        let raw = window.debug_a11y_tree_json().unwrap();
        let tree: Value = serde_json::from_str(&raw).unwrap();
        let labels: Vec<(String, String)> = tree["nodes"]
            .as_object()
            .unwrap()
            .values()
            .map(|node| {
                (
                    node["aria"]["role"].as_str().unwrap_or_default().to_owned(),
                    node["aria"]["label"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        assert!(
            labels.iter().any(|(role, label)| role == "Image" && label == "Pairing QR code"),
            "missing QR image role: {labels:?}"
        );
        for secret in [LINK, LINK_TOKEN] {
            assert!(!raw.contains(secret), "tree contains the link: {secret}");
        }
    });
}
