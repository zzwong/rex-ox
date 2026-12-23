use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui_kit::{TestApp, TestAppWindow, WindowOptions};
use rex_core::session::PairingState;
use serde_json::Value;

use super::*;
use crate::{settings::Settings, settings_window::search, workspace::tests::with_test_clipboard_workspace};

const REQUEST_ID: &str = "nodekey:abababababababababababababababababababababababababababababababab";
const DEVICE_ID: &str = "nodekey:cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd";
const SECOND_ID: &str = "nodekey:efefefefefefefefefefefefefefefefefefefefefefefefefefefefefefefef";

fn device(id: &str, name: Option<&str>, paired_at: Option<&str>, connected: bool) -> PairedDevice {
    PairedDevice {
        id: DeviceId::parse(id).unwrap(),
        name: name.map(str::to_owned),
        paired_at: paired_at.map(str::to_owned),
        connected,
    }
}

fn status_reply(pairing: Value) -> Value {
    json!({
        "pid": 999999,
        "instance_id": "lab-alpha",
        "started_at": "2026-12-17T00:00:00Z",
        "session_count": 0,
        "pairing": pairing,
    })
}

fn pairing_fixture() -> Value {
    json!({
        "state": "on",
        "request": {
            "device_id": REQUEST_ID,
            "name": "lab-beta",
            "code": "604219",
            "requested_at": "2026-12-19T23:50:00Z"
        },
        "devices": [{
            "id": DEVICE_ID,
            "name": "lab-gamma",
            "paired_at": "2026-12-17T00:00:00Z",
            "connected": true
        }]
    })
}

fn ready_info(reply: Value) -> ServerLiveInfo {
    ServerLiveInfo {
        status: session::ServerStatus::parse(&reply),
        version: None,
        negotiated_revision: Some(41),
        whoami: None,
        installed: None,
        pairing: PairingStatus::parse(&reply["pairing"]),
    }
}

fn ineligible_copy(local: bool, live: Option<&ServerLiveInfo>) -> Option<&'static str> {
    match paired_section(local, live, None, None) {
        PairedSection::Footnote(copy) => Some(copy),
        PairedSection::Ready { .. } => None,
    }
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

fn with_settings_a11y(
    module: &str,
    name: &str,
    test: impl FnOnce(gpui_kit::WindowHandle<SettingsWindow>, &mut gpui_kit::VisualTestContext),
) {
    if !crate::workspace::tests::test_workspace_child(module, name, |_, _| {}) {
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
    test(settings, &mut view);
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

fn wait_for(app: &mut TestApp, window: &mut TestAppWindow<SettingsWindow>, done: impl Fn(&SettingsWindow) -> bool) {
    for _ in 0..200 {
        app.run_until_parked();
        if window.read(|sw, _| done(sw)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for pairing state");
}

#[derive(Clone)]
enum RemoveBehavior {
    Reply(Value),
    Error { code: &'static str, status: Option<u16> },
    Drop,
    DelayedReply(Duration, Value),
}

struct ScriptState {
    status_reply: Value,
    remove_behavior: RemoveBehavior,
    remove_calls: usize,
    status_calls: usize,
    remove_completed: usize,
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
    let _hello = ws.next().await.unwrap().unwrap();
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
        let method = request["method"].as_str().unwrap_or_default();
        let reply_id = request["id"].clone();
        match method {
            "server.status" => {
                let payload = {
                    let mut st = state.lock().unwrap();
                    st.status_calls += 1;
                    st.status_reply.clone()
                };
                let reply = json!({"type": "response", "id": reply_id, "payload": payload});
                if ws.send(Message::text(reply.to_string())).await.is_err() {
                    break;
                }
            }
            "server.pairing.remove" => {
                let behavior = {
                    let mut st = state.lock().unwrap();
                    st.remove_calls += 1;
                    st.remove_behavior.clone()
                };
                match behavior {
                    RemoveBehavior::Drop => break,
                    RemoveBehavior::Error { code, status } => {
                        let mut error = json!({"code": code, "message": "fixture detail"});
                        if let Some(status) = status {
                            error["status"] = json!(status);
                        }
                        let reply = json!({"type": "response", "id": reply_id, "error": error});
                        if ws.send(Message::text(reply.to_string())).await.is_err() {
                            break;
                        }
                    }
                    RemoveBehavior::Reply(payload) => {
                        let reply = json!({"type": "response", "id": reply_id, "payload": payload});
                        if ws.send(Message::text(reply.to_string())).await.is_err() {
                            break;
                        }
                        state.lock().unwrap().remove_completed += 1;
                    }
                    RemoveBehavior::DelayedReply(delay, payload) => {
                        tokio::time::sleep(delay).await;
                        let reply = json!({"type": "response", "id": reply_id, "payload": payload});
                        let _ = ws.send(Message::text(reply.to_string())).await;
                        state.lock().unwrap().remove_completed += 1;
                    }
                }
            }
            _ => {
                let reply = json!({
                    "type": "response", "id": reply_id,
                    "error": {"code": "method_not_found", "message": "fixture"}
                });
                if ws.send(Message::text(reply.to_string())).await.is_err() {
                    break;
                }
            }
        }
    }
}

fn start_scripted_server(path: PathBuf, status_reply: Value, behavior: RemoveBehavior) -> ScriptedServer {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let listener = runtime.block_on(async { tokio::net::UnixListener::bind(&path).unwrap() });
    let state = Arc::new(Mutex::new(ScriptState {
        status_reply,
        remove_behavior: behavior,
        remove_calls: 0,
        status_calls: 0,
        remove_completed: 0,
    }));
    let server_state = state.clone();
    runtime.spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { break };
            let state = server_state.clone();
            tokio::spawn(async move { handle_scripted_connection(stream, state).await });
        }
    });
    ScriptedServer { path, state, runtime: Some(runtime) }
}

#[::core::prelude::v1::test]
fn paired_devices_render_rows_with_short_id_and_connected() {
    let now = crate::activity::parse_rfc3339("2026-12-20T00:00:00Z").unwrap();
    let connected = device(DEVICE_ID, Some("lab-gamma"), Some("2026-12-17T00:00:00Z"), true);
    assert_eq!(device_detail(&connected, now), "ID cdcdcdcdcdcd · Paired 3 days ago · Connected");
    assert_eq!(
        device_accessible_label("lab-gamma", &connected, now),
        "lab-gamma, ID cdcdcdcdcdcd, paired 3 days ago, connected"
    );
    let plain = device(SECOND_ID, None, None, false);
    assert_eq!(device_detail(&plain, now), "ID efefefefefef");
    assert_eq!(device_accessible_label("Unnamed device", &plain, now), "Unnamed device, ID efefefefefef");

    with_settings_a11y(module_path!(), "paired_devices_render_rows_with_short_id_and_connected", |handle, view| {
        handle
            .update(view, |sw, window, cx| {
                window.activate_window();
                sw.server_state.load = ServerLiveLoad::Ready(Box::new(ready_info(status_reply(pairing_fixture()))));
                sw.nav.push(Page::Section(Section::Server));
                cx.notify();
            })
            .unwrap();
        view.run_until_parked();
        view.update(|window, cx| {
            window.draw(cx).clear(cx);
            let tree: Value = serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
            let labels: Vec<(String, String)> = tree["nodes"]
                .as_object()
                .unwrap()
                .values()
                .map(|node| {
                    let aria = &node["aria"];
                    (
                        aria["role"].as_str().unwrap_or_default().to_owned(),
                        aria["label"].as_str().unwrap_or_default().to_owned(),
                    )
                })
                .collect();
            assert!(
                labels.iter().any(|(role, label)| role == "List" && label == "Paired devices"),
                "missing paired list: {labels:?}"
            );
            let row = labels
                .iter()
                .find(|(role, label)| role == "ListItem" && label.starts_with("lab-gamma, ID cdcdcdcdcdcd, paired "))
                .unwrap_or_else(|| panic!("missing paired row: {labels:?}"));
            assert!(row.1.ends_with(", connected"), "{}", row.1);
            assert!(
                labels.iter().any(|(role, label)| role == "Button" && label == "Remove lab-gamma"),
                "missing remove button: {labels:?}"
            );
        });
    });
}

#[::core::prelude::v1::test]
fn a_guest_keeps_pairing_on_without_appearing_in_paired_devices() {
    let mut status = pairing_fixture();
    let guest = json!({"id": SECOND_ID, "client_id": "client:lab-beta", "connected": true});
    status["guests"] = json!([guest]);
    let info = ready_info(status_reply(status));
    let PairedSection::Ready { pairing, .. } = paired_section(true, Some(&info), None, None) else {
        panic!("expected a paired devices section");
    };
    assert_eq!(pairing.devices, vec![device(DEVICE_ID, Some("lab-gamma"), Some("2026-12-17T00:00:00Z"), true)]);

    let info = ready_info(status_reply(json!({"state": "on", "guests": [guest]})));
    let PairedSection::Ready { pairing, .. } = paired_section(true, Some(&info), None, None) else {
        panic!("expected an empty paired devices section");
    };
    assert_eq!(pairing.state, PairingState::On);
    assert!(pairing.devices.is_empty());
    assert!(pairing.request.is_none());
}

#[::core::prelude::v1::test]
fn ineligible_cases_show_one_footnote_each() {
    let remote = "https://rex.example.invalid";
    let ssh = "ssh://lab-alpha@build-01.example.invalid";
    for endpoint in [remote, ssh] {
        let server = ServerSnapshot::detect(Some(endpoint));
        let local = server::is_local(endpoint);
        assert!(!local, "{endpoint} must be remote");
        assert_eq!(
            ineligible_copy(local, None),
            Some("Manage paired devices from the computer that runs the server."),
            "{endpoint}"
        );
        assert_eq!(server.local_endpoint, endpoint);
    }
    assert_eq!(ineligible_copy(true, None), Some("Paired devices appear once this app connects to the server."));
    let missing = ready_info(status_reply(json!(null)));
    assert_eq!(missing.pairing, None);
    assert_eq!(ineligible_copy(true, Some(&missing)), Some("This Rex server can't pair devices."));

    let pairing = PairingStatus::parse(&json!({"state": "on"})).unwrap();
    let policy = PairingPolicy { allowed: false, reason: None };
    assert_eq!(ineligible_copy(true, Some(&ready_info(status_reply(json!({"state": "on"}))))), None);
    assert_eq!(
        eligible_pairing_footnotes(&pairing, Some(&policy)),
        vec![("Your device policy turns off pairing.".to_owned(), false)]
    );
    let reason = PairingPolicy { allowed: false, reason: Some("Pairing is turned off by policy.".to_owned()) };
    assert_eq!(
        eligible_pairing_footnotes(&pairing, Some(&reason)),
        vec![("Pairing is turned off by policy.".to_owned(), false)]
    );
    let errored = PairingStatus::parse(&json!({"state": "starting", "error": "fixture pairing error"})).unwrap();
    assert_eq!(eligible_pairing_footnotes(&errored, None), vec![("fixture pairing error".to_owned(), true)]);
    assert_eq!(
        eligible_pairing_footnotes(&errored, Some(&policy)),
        vec![("Your device policy turns off pairing.".to_owned(), false), ("fixture pairing error".to_owned(), true),]
    );
    assert_eq!(
        eligible_pairing_footnotes(&pairing, None),
        vec![("Paired devices can reach this server. Remove one to stop it.".to_owned(), false)]
    );

    let ready = ready_info(status_reply(pairing_fixture()));
    let retained = RetainedPairing { pairing: ready.pairing.clone(), policy: Some(policy.clone()) };
    match paired_section(true, None, Some(&retained), None) {
        PairedSection::Ready { pairing, policy: shown_policy } => {
            assert_eq!(pairing.state, PairingState::On);
            assert_eq!(shown_policy, Some(&policy));
        }
        PairedSection::Footnote(copy) => panic!("refresh dropped the pairing section: {copy}"),
    }
    assert!(matches!(
        paired_section(true, None, None, None),
        PairedSection::Footnote("Paired devices appear once this app connects to the server.")
    ));
}

#[::core::prelude::v1::test]
fn remove_needs_confirmation_and_cancel_has_focus() {
    with_test_clipboard_workspace(module_path!(), "remove_needs_confirmation_and_cancel_has_focus", |_, app| {
        let endpoint = "unix:///fixture/lab-alpha.sock";
        let mut window = open_settings(app, endpoint);
        load_ready(&mut window, status_reply(pairing_fixture()));
        let id = DeviceId::parse(DEVICE_ID).unwrap();
        window.update(|sw, window, cx| {
            sw.request_remove_device(id.clone(), Some("lab-gamma".into()), window, cx);
            assert_eq!(
                sw.modal,
                Some(Modal::ConfirmRemoveDevice {
                    id: id.clone(),
                    name: Some("lab-gamma".into()),
                    endpoint: endpoint.to_owned(),
                })
            );
            cx.notify();
        });
        window.draw();
        window.update(|sw, window, cx| {
            assert!(sw.control_focus("srv-remove-device-cancel", cx).is_focused(window));
        });
        window.simulate_keystrokes("tab");
        window.draw();
        window.update(|sw, window, cx| {
            assert!(sw.control_focus("srv-remove-device-confirm", cx).is_focused(window));
        });
        window.simulate_keystrokes("tab");
        window.draw();
        window.update(|sw, window, cx| {
            assert!(sw.control_focus("srv-remove-device-cancel", cx).is_focused(window));
        });
        window.simulate_keystrokes("escape");
        window.update(|sw, _, _| {
            assert_eq!(sw.modal, None);
        });
    });
}

#[::core::prelude::v1::test]
fn unknown_remove_is_not_resent_and_rereads_status_once() {
    with_test_clipboard_workspace(module_path!(), "unknown_remove_is_not_resent_and_rereads_status_once", |_, app| {
        let socket = Settings::settings_path().unwrap().with_file_name("unknown-remove.sock");
        let server = start_scripted_server(socket.clone(), status_reply(pairing_fixture()), RemoveBehavior::Drop);
        let endpoint = format!("unix://{}", socket.display());
        let mut window = open_settings(app, &endpoint);
        load_ready(&mut window, status_reply(pairing_fixture()));
        let id = DeviceId::parse(DEVICE_ID).unwrap();
        window.update(|sw, window, cx| {
            sw.request_remove_device(id.clone(), Some("lab-gamma".into()), window, cx);
            sw.commit_remove_device(id.clone(), &endpoint, cx);
            assert_eq!(sw.server_state.busy, Some("Removing…"));
        });
        wait_for(app, &mut window, |sw| {
            sw.server_state.busy.is_none() && sw.server_state.unconfirmed_pairing_removals.contains(&id)
        });
        {
            let st = server.state.lock().unwrap();
            assert_eq!(st.remove_calls, 1, "an unknown removal is never resent");
            assert_eq!(st.status_calls, 1, "the status is reread once");
        }
        window.update(|sw, _, cx| {
            assert_eq!(sw.toast.as_ref().map(|(m, _)| m.as_ref()), Some("Rex didn't confirm the removal"));
            let info = sw.server_state.ready_info().unwrap();
            let listing = info.pairing.as_ref().unwrap();
            assert!(listing.devices.iter().any(|device| device.id == id));
            cx.notify();
        });
        window.read(|sw, _| {
            assert!(sw.server_state.unconfirmed_pairing_removals.contains(&id));
        });
        // The next Refresh clears the unconfirmed marker.
        window.update(|sw, _, cx| sw.refresh_server_status(cx));
        window.read(|sw, _| assert!(sw.server_state.unconfirmed_pairing_removals.is_empty()));
        wait_for(app, &mut window, |sw| sw.server_state.busy.is_none());
    });
}

#[::core::prelude::v1::test]
fn not_found_remove_reports_already_removed() {
    with_test_clipboard_workspace(module_path!(), "not_found_remove_reports_already_removed", |_, app| {
        let socket = Settings::settings_path().unwrap().with_file_name("not-found-remove.sock");
        let remaining = json!({
            "state": "on",
            "devices": [{
                "id": SECOND_ID, "name": "lab-delta", "paired_at": "2026-12-17T00:00:00Z"
            }]
        });
        let server = start_scripted_server(
            socket.clone(),
            status_reply(remaining),
            RemoveBehavior::Error { code: "not_found", status: Some(404) },
        );
        let endpoint = format!("unix://{}", socket.display());
        let mut window = open_settings(app, &endpoint);
        let initial = status_reply(json!({
            "state": "on",
            "devices": [
                {"id": DEVICE_ID, "name": "lab-gamma", "paired_at": "2026-12-17T00:00:00Z"},
                {"id": SECOND_ID, "name": "lab-delta", "paired_at": "2026-12-17T00:00:00Z"}
            ]
        }));
        load_ready(&mut window, initial);
        let id = DeviceId::parse(DEVICE_ID).unwrap();
        let second = DeviceId::parse(SECOND_ID).unwrap();
        window.update(|sw, window, cx| {
            sw.request_remove_device(id.clone(), Some("lab-gamma".into()), window, cx);
            sw.commit_remove_device(id.clone(), &endpoint, cx);
        });
        wait_for(app, &mut window, |sw| sw.server_state.busy.is_none());
        {
            let st = server.state.lock().unwrap();
            assert_eq!(st.remove_calls, 1);
            assert_eq!(st.status_calls, 1);
        }
        window.draw();
        window.update(|sw, window, cx| {
            assert_eq!(sw.toast.as_ref().map(|(m, _)| m.as_ref()), Some("That device was already removed"));
            let info = sw.server_state.ready_info().unwrap();
            let listing = info.pairing.as_ref().unwrap();
            assert_eq!(listing.devices.len(), 1);
            assert_eq!(listing.devices[0].id, second);
            assert!(sw.control_focus(remove_device_button_id(&second), cx).is_focused(window));
        });

        // Removing the last row returns focus to the section heading.
        server.state.lock().unwrap().status_reply = status_reply(json!({"state": "off"}));
        window.update(|sw, window, cx| {
            sw.request_remove_device(second.clone(), Some("lab-delta".into()), window, cx);
            sw.commit_remove_device(second.clone(), &endpoint, cx);
        });
        wait_for(app, &mut window, |sw| sw.server_state.busy.is_none());
        window.draw();
        window.update(|sw, window, cx| {
            assert!(sw.server_state.ready_info().unwrap().pairing.as_ref().unwrap().devices.is_empty());
            assert!(sw.control_focus("srv-paired-heading", cx).is_focused(window));
        });
    });
}

#[::core::prelude::v1::test]
fn remove_confirmation_closes_and_refuses_after_server_change() {
    with_test_clipboard_workspace(
        module_path!(),
        "remove_confirmation_closes_and_refuses_after_server_change",
        |_, app| {
            let old_socket = Settings::settings_path().unwrap().with_file_name("switch-old.sock");
            let new_socket = Settings::settings_path().unwrap().with_file_name("switch-new.sock");
            let old_server = start_scripted_server(
                old_socket.clone(),
                status_reply(json!({"state": "off"})),
                RemoveBehavior::Reply(json!({"pairing": {"state": "off"}})),
            );
            let new_server = start_scripted_server(
                new_socket.clone(),
                status_reply(json!({"state": "off"})),
                RemoveBehavior::Reply(json!({"pairing": {"state": "off"}})),
            );
            let old_endpoint = format!("unix://{}", old_socket.display());
            let new_endpoint = format!("unix://{}", new_socket.display());
            let mut window = open_settings(app, &old_endpoint);
            load_ready(&mut window, status_reply(pairing_fixture()));
            let id = DeviceId::parse(DEVICE_ID).unwrap();
            window.update(|sw, window, cx| {
                sw.request_remove_device(id.clone(), Some("lab-gamma".into()), window, cx);
                assert_eq!(
                    sw.modal,
                    Some(Modal::ConfirmRemoveDevice {
                        id: id.clone(),
                        name: Some("lab-gamma".into()),
                        endpoint: old_endpoint.clone(),
                    })
                );
                sw.nav.push(Page::Section(Section::General));
            });
            window.update(|sw, _, cx| {
                sw.set_server_context(&new_endpoint, crate::diagnostics::local(&new_endpoint, false, false), cx);
                assert_eq!(sw.modal, None);
                sw.commit_remove_device(id.clone(), &old_endpoint, cx);
                assert_eq!(sw.server_state.busy, None);
            });
            app.run_until_parked();
            std::thread::sleep(Duration::from_millis(100));
            app.run_until_parked();
            let old = old_server.state.lock().unwrap();
            let new = new_server.state.lock().unwrap();
            assert_eq!(old.remove_calls, 0);
            assert_eq!(new.remove_calls, 0);
            assert_eq!(old.status_calls, 0);
            assert_eq!(new.status_calls, 0);
        },
    );
}

#[::core::prelude::v1::test]
fn definite_remove_failure_returns_focus_to_row() {
    with_test_clipboard_workspace(module_path!(), "definite_remove_failure_returns_focus_to_row", |_, app| {
        let socket = Settings::settings_path().unwrap().with_file_name("failed-remove.sock");
        let server = start_scripted_server(
            socket.clone(),
            status_reply(pairing_fixture()),
            RemoveBehavior::Error { code: "conflict", status: None },
        );
        let endpoint = format!("unix://{}", socket.display());
        let mut window = open_settings(app, &endpoint);
        load_ready(&mut window, status_reply(pairing_fixture()));
        let id = DeviceId::parse(DEVICE_ID).unwrap();
        for (behavior, toast) in [
            (RemoveBehavior::Error { code: "conflict", status: None }, "Rex couldn't save its list of paired devices"),
            (RemoveBehavior::Error { code: "internal", status: Some(500) }, "Rex couldn't remove the device"),
        ] {
            server.state.lock().unwrap().remove_behavior = behavior;
            window.update(|sw, window, cx| {
                sw.request_remove_device(id.clone(), Some("lab-gamma".into()), window, cx);
                sw.commit_remove_device(id.clone(), &endpoint, cx);
            });
            wait_for(app, &mut window, |sw| sw.server_state.busy.is_none());
            window.draw();
            window.update(|sw, window, cx| {
                assert_eq!(sw.toast.as_ref().map(|(m, _)| m.as_ref()), Some(toast));
                assert!(sw.control_focus(remove_device_button_id(&id), cx).is_focused(window));
            });
        }
        assert_eq!(server.state.lock().unwrap().remove_calls, 2);
    });
}

#[::core::prelude::v1::test]
fn remove_result_after_server_change_is_dropped() {
    with_test_clipboard_workspace(module_path!(), "remove_result_after_server_change_is_dropped", |_, app| {
        let socket = Settings::settings_path().unwrap().with_file_name("dropped-remove.sock");
        let server = start_scripted_server(
            socket.clone(),
            status_reply(json!({"state": "off"})),
            RemoveBehavior::DelayedReply(Duration::from_millis(250), json!({"pairing": {"state": "off"}})),
        );
        let endpoint = format!("unix://{}", socket.display());
        let mut window = open_settings(app, &endpoint);
        load_ready(&mut window, status_reply(pairing_fixture()));
        let id = DeviceId::parse(DEVICE_ID).unwrap();
        window.update(|sw, window, cx| {
            sw.request_remove_device(id.clone(), Some("lab-gamma".into()), window, cx);
            sw.commit_remove_device(id.clone(), &endpoint, cx);
        });
        for _ in 0..100 {
            if server.state.lock().unwrap().remove_calls == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        window.update(|sw, _, cx| {
            sw.server = ServerSnapshot::detect(Some("unix:///fixture/new.sock"));
            sw.server_state.op_seq += 1;
            sw.server_state.load = ServerLiveLoad::Unchecked;
            sw.server_state.busy = None;
            cx.notify();
        });
        for _ in 0..200 {
            if server.state.lock().unwrap().remove_completed == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(160));
        for _ in 0..5 {
            window.update(|_, _, _| {});
        }
        window.read(|sw, _| {
            assert!(matches!(sw.server_state.load, ServerLiveLoad::Unchecked));
            assert!(sw.toast.is_none());
            assert!(sw.server_state.pairing_notice.is_none());
        });
    });
}

#[::core::prelude::v1::test]
fn paired_list_strings_stay_out_of_toasts_and_search() {
    with_test_clipboard_workspace(module_path!(), "paired_list_strings_stay_out_of_toasts_and_search", |_, app| {
        let name = "Zyxwv Lab Gamma";
        let socket = Settings::settings_path().unwrap().with_file_name("quiet-remove.sock");
        let initial = status_reply(json!({
            "state": "on",
            "devices": [{
                "id": DEVICE_ID, "name": name, "paired_at": "2026-12-17T00:00:00Z", "connected": true
            }]
        }));
        let server = start_scripted_server(
            socket.clone(),
            status_reply(json!({"state": "off"})),
            RemoveBehavior::Reply(json!({"pairing": {"state": "off"}})),
        );
        let endpoint = format!("unix://{}", socket.display());
        let mut window = open_settings(app, &endpoint);
        load_ready(&mut window, initial);
        let id = DeviceId::parse(DEVICE_ID).unwrap();
        window.update(|sw, window, cx| {
            sw.request_remove_device(id.clone(), Some(name.into()), window, cx);
            sw.commit_remove_device(id.clone(), &endpoint, cx);
        });
        wait_for(app, &mut window, |sw| sw.server_state.busy.is_none());
        {
            let st = server.state.lock().unwrap();
            assert_eq!(st.remove_calls, 1);
        }
        window.update(|sw, _, cx| {
            let toast = sw.toast.as_ref().map(|(m, _)| m.as_ref().to_owned()).unwrap_or_default();
            assert_eq!(toast, "Removed device");
            for secret in [name, "cdcdcdcdcdcd", DEVICE_ID] {
                assert!(!toast.contains(secret), "toast leaked {secret}: {toast}");
                assert!(
                    sw.search_hits().iter().all(|hit| !hit.title.contains(secret)
                        && !hit.detail.contains(secret)
                        && !hit.mark.contains(secret)),
                    "search hit leaked {secret}"
                );
            }
            let hits = search::results(name, &sw.data.shortcuts, None);
            assert!(hits.is_empty(), "search leaks device names: {hits:?}");
            assert!(search::results("cdcdcdcdcdcd", &sw.data.shortcuts, None).is_empty());
            assert!(
                search::results("Paired Devices", &sw.data.shortcuts, Some(Section::Server))
                    .iter()
                    .any(|hit| hit.title == "Paired Devices"
                        && hit.detail == "Review devices waiting to pair and remove paired devices")
            );
            cx.notify();
        });
    });
}
