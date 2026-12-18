//! Exercises target resolution and attachment handoff with scripted control peers.

use std::collections::HashSet;

use super::*;
use crate::control::ProbeError;

#[test]
fn pick_finds_by_label_id_or_suffix() {
    let list = [entry("session:1234"), SessionEntry { id: "session:5678".into(), label: "work".into() }];
    assert_eq!(pick(&list, None).unwrap().unwrap().id, "session:1234");
    assert_eq!(pick(&list, Some("work")).unwrap().unwrap().id, "session:5678");
    assert_eq!(pick(&list, Some("34")).unwrap().unwrap().id, "session:1234");
    assert!(pick(&list, Some("nope")).is_err());
    assert!(pick(&[], None).unwrap().is_none());
}

#[test]
fn desktop_targets_keep_literal_precedence_in_either_order() {
    use LaunchTarget::{Ambiguous, Missing, Session};

    let a = "session:11-cc123";
    let b = "session:22-dd123";
    let c = "session:33-aa456";
    let d = "session:44-bb789";
    let e = "session:55-ee00f";
    let f = "session:66-ffdef";
    let mut rows = [(a, "work"), (b, "work"), (c, "cc123"), (d, a), (e, "Work"), (f, "block:badge")]
        .map(|(id, label)| SessionEntry { id: id.into(), label: label.into() });
    for _ in 0..2 {
        for (query, expected) in [
            ("work", Ambiguous),
            ("123", Ambiguous),
            ("cc123", Session(c)),
            (a, Session(a)),
            ("f-absent", Missing),
            ("Work", Session(e)),
            ("WORK", Missing),
            (" Work ", Missing),
            ("0f", Session(e)),
            ("f", Ambiguous),
            ("-ffdef", Session(f)),
            ("block:badge", Session(f)),
            ("block:unrelated", Missing),
            ("", Missing),
            ("  ", Missing),
        ] {
            assert_eq!(pick_launch_target(&rows, query), expected, "query {query:?}");
        }
        rows.reverse();
    }
}

struct TempSockDir(std::path::PathBuf);

impl TempSockDir {
    fn new(name: &str) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::path::PathBuf::from(format!("/var/tmp/rex-session-test-{}-{name}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn sock(&self) -> String {
        self.0.join("secret-remote.sock").to_string_lossy().into_owned()
    }
}

impl Drop for TempSockDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
enum MockOwnership {
    #[default]
    Success,
    ClosedSibling,
    PeerRetakesBeforeDeadline,
    AppliesBeforeDeadline,
    DropsConnection,
}

#[derive(Clone, Copy, Default)]
enum MockCreation {
    #[default]
    Success,
    Refused,
    Forbidden,
    Malformed,
    Unanswered,
    LostReply,
}

#[derive(Default)]
struct MockScript {
    bootstrap_sessions: Vec<(&'static str, &'static str)>,
    bootstrap_pairing: Option<Value>,
    after_list_sessions: Option<Vec<(&'static str, &'static str)>>,
    windows: Vec<&'static str>,
    pane_window: Option<&'static str>,
    terminal_cwd: Option<&'static str>,
    focus_error: Option<&'static str>,
    close_focused_before_view: bool,
    destroy_after_attach: bool,
    drop_view_reply: bool,
    attach_not_found: Option<&'static str>,
    hold_attach: bool,
    drop_attach_reply: bool,
    view_not_found: Option<&'static str>,
    ownership: MockOwnership,
    client_id: Option<&'static str>,
    creation: MockCreation,
    drop_list_reply: bool,
    created_id: &'static str,
    created_label: Option<&'static str>,
}

struct MockLog {
    saw_close: bool,
    calls: Vec<(String, Value)>,
}

impl MockLog {
    fn assert_closed_after(&self, methods: &[&str]) {
        assert!(self.saw_close);
        assert_eq!(self.calls.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(), methods);
    }
}

#[allow(clippy::result_large_err)]
fn spawn_mock_server(
    listener: impl Into<std::sync::Arc<tokio::net::UnixListener>>,
    script: MockScript,
) -> tokio::task::JoinHandle<MockLog> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::{
            Message,
            handshake::server::{Request, Response},
        },
    };

    let listener = listener.into();
    tokio::spawn(async move {
        let client_id = script.client_id.unwrap_or("c-mock");
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
            let proto = req.headers().get("Sec-WebSocket-Protocol").unwrap().clone();
            resp.headers_mut().insert("Sec-WebSocket-Protocol", proto);
            Ok(resp)
        })
        .await
        .unwrap();

        let _hello = ws.next().await.unwrap().unwrap();
        ws.send(Message::text(
            json!({
                "type": "welcome",
                "protocol": control::CONTROL_SUBPROTOCOL,
                "api_revision": control::API_REVISION,
                "api_server_revision": control::API_REVISION,
                "client": {"id": client_id}
            })
            .to_string(),
        ))
        .await
        .unwrap();

        let mut log = MockLog { saw_close: false, calls: Vec::new() };
        let mut current_sessions: Vec<(String, String)> =
            script.bootstrap_sessions.iter().map(|(id, lbl)| ((*id).to_owned(), (*lbl).to_owned())).collect();
        let after_list: Option<Vec<(String, String)>> = script
            .after_list_sessions
            .as_ref()
            .map(|list| list.iter().map(|(id, lbl)| ((*id).to_owned(), (*lbl).to_owned())).collect());

        let mut windows = script.windows;
        let mut active_window = windows.first().copied();
        let mut revision = 1;
        let mut attached_session = None;
        let mut destroyed_session = None;
        let mut owner_after_take = None;
        while let Some(msg) = ws.next().await {
            match msg {
                Ok(Message::Text(t)) => {
                    let req: Value = serde_json::from_str(t.as_str()).unwrap();
                    let method = req["method"].as_str().unwrap_or_default().to_owned();
                    let payload = req["payload"].clone();
                    let id = req["id"].clone();
                    log.calls.push((method.clone(), payload.clone()));

                    if method == "session.attach" {
                        if script.hold_attach {
                            continue;
                        }
                        if script.drop_attach_reply {
                            break;
                        }
                    }

                    let sessions_json = |list: &[(String, String)]| -> Vec<Value> {
                        list.iter().map(|(sid, lbl)| json!({"session_id": sid, "label": lbl})).collect()
                    };

                    if matches!(method.as_str(), "session.create" | "session.new_window") {
                        match script.creation {
                            MockCreation::Refused | MockCreation::Forbidden => {
                                let code = if matches!(script.creation, MockCreation::Forbidden) {
                                    "forbidden"
                                } else {
                                    "refused"
                                };
                                let refusal = json!({"type": "response", "id": id, "seq": 11,
                                    "error": {"code": code, "message": "private argv"}});
                                ws.send(Message::text(refusal.to_string())).await.unwrap();
                                continue;
                            }
                            MockCreation::Malformed => {
                                let reply = json!({"type": "response", "id": id, "seq": 11, "payload": {}});
                                ws.send(Message::text(reply.to_string())).await.unwrap();
                                continue;
                            }
                            MockCreation::Unanswered => continue,
                            MockCreation::LostReply => break,
                            MockCreation::Success => {}
                        }
                    }
                    let reply = match method.as_str() {
                        "session.bootstrap" => {
                            let mut status = json!({"instance_id": "fixture-run"});
                            if let Some(pairing) = &script.bootstrap_pairing {
                                status["pairing"] = pairing.clone();
                            }
                            json!({
                                "type": "response", "id": id, "seq": 10,
                                "payload": {"attach_all": {"sessions": sessions_json(&current_sessions)},
                                            "server_status": status}
                            })
                        }
                        "session.list" if script.drop_list_reply => break,
                        "session.list" => {
                            let list = after_list.as_ref().unwrap_or(&current_sessions);
                            json!({
                                "type": "response",
                                "id": id,
                                "seq": 11,
                                "payload": {"sessions": sessions_json(list)}
                            })
                        }
                        "session.create" => {
                            let lbl = payload["label"]
                                .as_str()
                                .map(str::to_owned)
                                .or_else(|| script.created_label.map(str::to_owned))
                                .unwrap_or_else(|| "calm-harbor".to_owned());
                            current_sessions.push((script.created_id.to_owned(), lbl));
                            json!({
                                "type": "response",
                                "id": id,
                                "seq": 11,
                                "payload": {"session_id": script.created_id}
                            })
                        }
                        "session.new_window" => {
                            assert_eq!(attached_session.as_deref(), payload["session_id"].as_str());
                            windows.push("created");
                            active_window = Some("created");
                            revision += 1;
                            json!({"type": "response", "id": id, "seq": 11, "payload": {"window_id": "created"}})
                        }
                        "com.superlogical.terminal.process" => {
                            assert_eq!(attached_session.as_deref(), payload["session_id"].as_str());
                            assert_eq!(payload["block_id"], "dest-terminal");
                            json!({"type": "response", "id": id, "seq": 11, "payload": {
                                "child": {"name": "sh", "cwd": script.terminal_cwd.unwrap()}
                            }})
                        }
                        "session.focus_window" | "session.focus_block" => {
                            let window = windows.iter().copied().find(|w| {
                                if method == "session.focus_block" {
                                    Some(*w) == script.pane_window && payload["block_id"] == "dest-terminal"
                                } else {
                                    payload["window_id"] == *w
                                }
                            });
                            let error = if attached_session.as_deref() != payload["session_id"].as_str() {
                                Some("conflict")
                            } else {
                                script.focus_error.or_else(|| window.is_none().then_some("not_found"))
                            };
                            if let Some(code) = error {
                                json!({
                                    "type": "response", "id": id, "seq": 11,
                                    "error": {"code": code, "message": "tab or session gone at secret-remote.sock"}
                                })
                            } else {
                                if active_window != window {
                                    active_window = window;
                                    revision += 1;
                                }
                                json!({"type": "response", "id": id, "seq": 11, "payload": {"revision": revision}})
                            }
                        }
                        "session.attach" | "session.view" => {
                            let req_sid = payload["session_id"].as_str().unwrap_or_default();
                            let attaching = method == "session.attach";
                            if !attaching {
                                if script.drop_view_reply {
                                    break;
                                }
                                if script.close_focused_before_view {
                                    windows.retain(|w| Some(*w) != active_window);
                                    active_window = windows.first().copied();
                                    revision += 1;
                                }
                            }
                            if (attaching && script.attach_not_found == Some(req_sid))
                                || (!attaching
                                    && (script.view_not_found == Some(req_sid)
                                        || destroyed_session.as_deref() == Some(req_sid)))
                            {
                                json!({
                                    "type": "response",
                                    "id": id,
                                    "seq": 12,
                                    "error": {"code": "not_found", "message": "gone"}
                                })
                            } else {
                                if attaching {
                                    attached_session = Some(req_sid.to_owned());
                                    if script.destroy_after_attach {
                                        destroyed_session = attached_session.take();
                                        current_sessions.retain(|(id, _)| Some(id) != destroyed_session.as_ref());
                                    }
                                }
                                let windows: Vec<_> = windows.iter().map(|w| {
                                    if Some(*w) == script.pane_window
                                        || (script.terminal_cwd.is_some() && Some(*w) == active_window)
                                    {
                                        let owner = owner_after_take.or_else(||
                                            matches!(script.ownership, MockOwnership::ClosedSibling).then_some("peer")
                                        );
                                        let mut blocks = vec![
                                            json!({"block_id": "dest-terminal", "flavor": SHELL_FLAVOR, "ui": ["terminal"], "owner": owner}),
                                            json!({"block_id": "peer-listener", "flavor": "com.superlogical.tunnel.listen", "owner": "peer"}),
                                        ];
                                        if attaching && matches!(script.ownership, MockOwnership::ClosedSibling) {
                                            blocks.push(json!({"block_id": "closed", "flavor": SHELL_FLAVOR, "ui": ["terminal"], "owner": "peer"}));
                                        }
                                        json!({"window_id": w, "focused_block_id": "dest-terminal", "layers": [{"blocks": blocks}]})
                                    } else {
                                        json!({"window_id": w, "layers": [{"blocks": [
                                            {"block_id": "peer-listener", "flavor": "com.superlogical.tunnel.listen", "owner": "peer"}
                                        ]}]})
                                    }
                                }).collect();
                                let view = json!({
                                    "session_id": req_sid, "revision": revision,
                                    "active_window_id": active_window, "windows": windows
                                });
                                let payload =
                                    if attaching { json!({"client_id": client_id, "view": view}) } else { view };
                                json!({"type": "response", "id": id, "seq": 12, "payload": payload})
                            }
                        }
                        "session.own_block" => match script.ownership {
                            MockOwnership::ClosedSibling
                                if payload["block_ids"].as_array().unwrap().contains(&json!("closed")) =>
                            {
                                json!({"type": "response", "id": id, "seq": 13,
                                    "error": {"code": "block_not_found", "message": "gone"}})
                            }
                            MockOwnership::PeerRetakesBeforeDeadline => {
                                owner_after_take = Some("peer");
                                continue;
                            }
                            MockOwnership::AppliesBeforeDeadline if owner_after_take.is_none() => {
                                owner_after_take = Some(client_id);
                                continue;
                            }
                            MockOwnership::DropsConnection => break,
                            _ => json!({"type": "response", "id": id, "seq": 13, "payload": {"blocks": []}}),
                        },
                        "block.method" if payload["method"] == "resize" => continue,
                        "session.detach" => json!({"type":"response", "id":id, "seq":14, "payload":{}}),
                        _ => panic!("unexpected mock request: {method}"),
                    };
                    if ws.send(Message::text(reply.to_string())).await.is_err() {
                        break;
                    }
                }
                Ok(Message::Close(_)) => {
                    log.saw_close = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        log
    })
}

#[tokio::test]
async fn connect_host_target_exact_session_attaches_requested_id_not_first() {
    let tmp = TempSockDir::new("exact");
    let sock = tmp.sock();
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let srv = spawn_mock_server(
        listener,
        MockScript {
            bootstrap_sessions: vec![("s1", "api"), ("s2", "frontend")],
            windows: vec!["w1"],
            pane_window: Some("w1"),
            ..Default::default()
        },
    );

    let mut outcome = None;
    let attached = connect_host_target_observed(
        &sock,
        "rex-gui",
        None,
        HostTarget::ExactSession { id: "s2".into(), label: "frontend".into() },
        std::time::Duration::from_secs(2),
        Some(&shell_argv()),
        &mut outcome,
    )
    .await
    .unwrap();
    assert_eq!(outcome, Some(AttachOutcome::Replied));
    assert_eq!(attached.session_id, "s2");
    assert_eq!(
        attached.sessions,
        vec![
            SessionEntry { id: "s1".into(), label: "api".into() },
            SessionEntry { id: "s2".into(), label: "frontend".into() },
        ]
    );
    attached.ctl.close();
    let log = srv.await.unwrap();
    log.assert_closed_after(&["session.bootstrap", "session.attach", "session.view"]);
    assert_eq!(log.calls[1].1, json!({"session_id": "s2"}));
    assert_eq!(log.calls[2].1, json!({"session_id": "s2"}));
}

#[tokio::test]
async fn connect_host_target_exact_session_requires_a_live_view_after_attach() {
    for (destroy_after_attach, expected) in [
        (true, HostSwitchError::SessionGone { label: "logs".into(), refreshed_sessions: Some(vec![]) }),
        (false, HostSwitchError::AttachFailed),
    ] {
        let tmp = TempSockDir::new("exact-session-claim");
        let sock = tmp.sock();
        let srv = spawn_mock_server(
            tokio::net::UnixListener::bind(&sock).unwrap(),
            MockScript {
                bootstrap_sessions: vec![("s2", "logs")],
                windows: vec!["w1"],
                pane_window: Some("w1"),
                destroy_after_attach,
                drop_view_reply: !destroy_after_attach,
                ..Default::default()
            },
        );
        let target = HostTarget::ExactSession { id: "s2".into(), label: "logs".into() };
        let mut outcome = None;
        let result = connect_host_target_observed(
            &sock,
            "rex-gui",
            None,
            target,
            std::time::Duration::from_secs(2),
            None,
            &mut outcome,
        )
        .await;
        assert_eq!(result.err(), Some(expected));
        assert_eq!(outcome, Some(AttachOutcome::Replied));
        let log = srv.await.unwrap();
        if destroy_after_attach {
            log.assert_closed_after(&["session.bootstrap", "session.attach", "session.view", "session.list"]);
        } else {
            assert_eq!(
                log.calls.iter().map(|(method, _)| method.as_str()).collect::<Vec<_>>(),
                ["session.bootstrap", "session.attach", "session.view"]
            );
        }
    }
}

async fn preflight_exact_tab(sock: &str) -> std::result::Result<AttachedHost, HostSwitchError> {
    let target = HostTarget::ExactTab { id: "s2".into(), label: "logs".into(), window: "w2".into() };
    connect_host_target(sock, "rex-gui", None, target, std::time::Duration::from_secs(2)).await
}

#[tokio::test]
async fn exact_pane_preflight_never_hands_off_a_fallback_tab() {
    for (pane_window, close_focused_before_view) in [(Some("pane-tab"), false), (None, false), (Some("pane-tab"), true)]
    {
        let tmp = TempSockDir::new("exact-pane");
        let sock = tmp.sock();
        let srv = spawn_mock_server(
            tokio::net::UnixListener::bind(&sock).unwrap(),
            MockScript {
                bootstrap_sessions: vec![("s1", "build"), ("s2", "logs")],
                windows: vec!["other-tab", "pane-tab"],
                pane_window,
                close_focused_before_view,
                ..Default::default()
            },
        );
        let result = connect_host_target(
            &sock,
            "rex-gui",
            None,
            HostTarget::ExactPane { id: "s2".into(), label: "logs".into(), block: "dest-terminal".into() },
            std::time::Duration::from_secs(2),
        )
        .await;
        if pane_window.is_some() && !close_focused_before_view {
            let host = result.unwrap();
            assert_eq!(host.session_id, "s2");
            let tab = SessionView::of(&host.view).active_window().unwrap();
            assert_eq!(tab.id(), Some("pane-tab"));
            assert_eq!(tab.focused_block_id(), Some("dest-terminal"));
            host.ctl.close();
        } else {
            assert_eq!(result.err(), Some(HostSwitchError::FocusFailed));
        }
        let log = srv.await.unwrap();
        if pane_window.is_none() {
            log.assert_closed_after(&["session.bootstrap", "session.attach"]);
        } else {
            log.assert_closed_after(&["session.bootstrap", "session.attach", "session.focus_block", "session.view"]);
            assert_eq!(log.calls[2].1, json!({"session_id": "s2", "block_id": "dest-terminal"}));
        }
    }
}

#[tokio::test]
async fn new_tab_preflight_hands_off_only_the_created_tab() {
    let tmp = TempSockDir::new("new-tab");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript {
            bootstrap_sessions: vec![("s", "Work")],
            windows: vec!["unread"],
            terminal_cwd: Some("/dest/child"),
            ..Default::default()
        },
    );
    let target = HostTarget::NewTabIn { id: "s".into(), label: "Work".into() };
    let host = connect_host_target_with_command(
        &sock,
        "rex-gui",
        None,
        target,
        std::time::Duration::from_secs(2),
        Some(&shell_argv()),
    )
    .await
    .unwrap();
    assert_eq!(SessionView::of(&host.view).active_window_id(), Some("created"));
    host.ctl.close();
    let log = srv.await.unwrap();
    log.assert_closed_after(&[
        "session.bootstrap",
        "session.attach",
        "com.superlogical.terminal.process",
        "session.new_window",
        "session.view",
    ]);
    assert_eq!(log.calls[3].1["layout"]["block"]["options"], json!({"cwd": "/dest/child", "command": shell_argv()}));
}

#[tokio::test]
async fn host_preflight_distinguishes_refusal_and_unknown_creation_without_retrying() {
    use HostSwitchError::{CreateFailed, CreateUnconfirmed, NewTabFailed, NewTabUnconfirmed};
    use MockCreation::{LostReply, Malformed, Refused, Unanswered};
    for (target, method, failed, unknown) in [
        (HostTarget::CreateSession(None), "session.create", CreateFailed, CreateUnconfirmed),
        (
            HostTarget::NewTabIn { id: "s".into(), label: "Work".into() },
            "session.new_window",
            NewTabFailed,
            NewTabUnconfirmed,
        ),
    ] {
        for creation in [Refused, Malformed, Unanswered, LostReply] {
            let tmp = TempSockDir::new("creation-failure");
            let sock = tmp.sock();
            let srv = spawn_mock_server(
                tokio::net::UnixListener::bind(&sock).unwrap(),
                MockScript { bootstrap_sessions: vec![("s", "Work")], creation, ..Default::default() },
            );
            let result = connect_host_target_with_command(
                &sock,
                "rex-gui",
                None,
                target.clone(),
                std::time::Duration::from_secs(1),
                Some(&shell_argv()),
            )
            .await;
            let Err(error) = result else { panic!("creation should not have been confirmed") };
            assert_eq!(&error, if matches!(creation, Refused) { &failed } else { &unknown });
            let log = tokio::time::timeout(std::time::Duration::from_secs(2), srv).await.unwrap().unwrap();
            assert_eq!(log.calls.iter().filter(|(called, _)| called == method).count(), 1);
            let after_create = log
                .calls
                .iter()
                .skip_while(|(called, _)| called != method)
                .skip(1)
                .map(|(called, _)| called.as_str())
                .collect::<Vec<_>>();
            let reconcile = match &target {
                HostTarget::CreateSession(_) => "session.list",
                _ => "session.view",
            };
            if matches!(creation, Malformed | Unanswered) {
                assert_eq!(after_create, [reconcile]);
            } else {
                assert!(after_create.is_empty());
            }
        }
    }
}

#[tokio::test]
async fn host_preflight_deadline_during_folder_check_does_not_create_a_session() {
    use crate::session::{HostShell, connect_host_target_with_shell};
    use std::time::Duration;

    for ready_after_deadline in [false, true] {
        let tmp = TempSockDir::new("folder-check");
        let sock = tmp.sock();
        let srv = spawn_mock_server(tokio::net::UnixListener::bind(&sock).unwrap(), MockScript::default());
        let limit = Duration::from_secs(2);
        let shell = HostShell {
            argv: None,
            new_session_cwd: Some(Box::pin(async move {
                // Advance past the deadline without giving the outer timeout a poll.
                tokio::time::pause();
                let advance = tokio::time::advance(limit + Duration::from_millis(1));
                tokio::pin!(advance);
                assert!(futures_util::poll!(advance.as_mut()).is_pending());
                if ready_after_deadline { Some("/lab/projects".into()) } else { std::future::pending().await }
            })),
        };
        let mut attach_outcome = None;
        let result = connect_host_target_with_shell(
            &sock,
            "rex-gui",
            None,
            HostTarget::CreateSession(None),
            limit,
            shell,
            &mut attach_outcome,
        )
        .await;
        assert_eq!(result.err(), Some(HostSwitchError::FolderCheckTimedOut), "ready: {ready_after_deadline}");
        assert_eq!(attach_outcome, None);
        tokio::time::resume();
        tokio::time::timeout(limit, srv).await.unwrap().unwrap().assert_closed_after(&["session.bootstrap"]);
    }
}

#[tokio::test]
async fn host_preflight_classifies_a_forbidden_create_as_auth_required() {
    let tmp = TempSockDir::new("create-forbidden");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript { creation: MockCreation::Forbidden, ..Default::default() },
    );
    let result =
        connect_host_target(&sock, "rex-gui", None, HostTarget::CreateSession(None), std::time::Duration::from_secs(2))
            .await;
    assert!(matches!(result, Err(HostSwitchError::Connect(ProbeError::AuthRequired))), "got {:?}", result.err());
    srv.await.unwrap().assert_closed_after(&["session.bootstrap", "session.create"]);
}

#[tokio::test]
async fn failed_refresh_after_session_creation_keeps_the_confirmed_outcome() {
    let tmp = TempSockDir::new("created-refresh-failed");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript { created_id: "created", drop_list_reply: true, ..Default::default() },
    );
    let result =
        connect_host_target(&sock, "rex-gui", None, HostTarget::Default, std::time::Duration::from_secs(2)).await;
    assert!(matches!(result, Err(HostSwitchError::OpenCreatedSessionFailed)));
    let log = srv.await.unwrap();
    assert_eq!(
        log.calls.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(),
        ["session.bootstrap", "session.create", "session.list"]
    );
}

#[tokio::test]
async fn exact_tab_preflight_reads_view_after_focusing() {
    let tmp = TempSockDir::new("exact-tab");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript {
            bootstrap_sessions: vec![("s1", "build"), ("s2", "logs")],
            windows: vec!["w1", "w2"],
            pane_window: Some("w2"),
            ..Default::default()
        },
    );
    let host = preflight_exact_tab(&sock).await.unwrap();
    assert_eq!(host.session_id, "s2");
    let view = SessionView::of(&host.view);
    assert_eq!(view.active_window_id(), Some("w2"));
    assert_eq!(view.revision(), 2);
    host.ctl.close();
    let log = srv.await.unwrap();
    log.assert_closed_after(&["session.bootstrap", "session.attach", "session.focus_window", "session.view"]);
    assert_eq!(log.calls[1].1, json!({"session_id": "s2"}));
    assert_eq!(log.calls[2].1, json!({"session_id": "s2", "window_id": "w2"}));
    assert_eq!(log.calls[3].1, json!({"session_id": "s2"}));
}

#[tokio::test]
async fn exact_tab_preflight_does_not_focus_when_attach_fails() {
    let tmp = TempSockDir::new("exact-tab-attach-failed");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript {
            bootstrap_sessions: vec![("s2", "logs")],
            after_list_sessions: Some(vec![]),
            attach_not_found: Some("s2"),
            ..Default::default()
        },
    );
    assert_eq!(
        preflight_exact_tab(&sock).await.err(),
        Some(HostSwitchError::SessionGone { label: "logs".into(), refreshed_sessions: Some(vec![]) })
    );
    srv.await.unwrap().assert_closed_after(&["session.bootstrap", "session.attach", "session.list"]);
}

#[tokio::test]
async fn exact_tab_preflight_rejects_tab_closed_after_focus() {
    let tmp = TempSockDir::new("exact-tab-closed-after-focus");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript {
            bootstrap_sessions: vec![("s2", "logs")],
            windows: vec!["w1", "w2"],
            pane_window: Some("w2"),
            close_focused_before_view: true,
            ..Default::default()
        },
    );
    assert_eq!(preflight_exact_tab(&sock).await.err(), Some(HostSwitchError::TabGone { revision: 3 }));
    srv.await.unwrap().assert_closed_after(&[
        "session.bootstrap",
        "session.attach",
        "session.focus_window",
        "session.view",
    ]);
}

#[tokio::test]
async fn exact_tab_preflight_reports_missing_tab_when_session_remains() {
    let tmp = TempSockDir::new("exact-tab-missing");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript { bootstrap_sessions: vec![("s2", "logs")], windows: vec!["w1"], ..Default::default() },
    );
    assert_eq!(preflight_exact_tab(&sock).await.err(), Some(HostSwitchError::TabGone { revision: 1 }));
    srv.await.unwrap().assert_closed_after(&[
        "session.bootstrap",
        "session.attach",
        "session.focus_window",
        "session.view",
    ]);
}

#[tokio::test]
async fn exact_tab_preflight_does_not_report_a_refused_but_present_tab_as_gone() {
    let tmp = TempSockDir::new("exact-tab-present");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript {
            bootstrap_sessions: vec![("s2", "logs")],
            windows: vec!["w1", "w2"],
            focus_error: Some("not_found"),
            ..Default::default()
        },
    );
    assert_eq!(preflight_exact_tab(&sock).await.err(), Some(HostSwitchError::FocusFailed));
    srv.await.unwrap().assert_closed_after(&[
        "session.bootstrap",
        "session.attach",
        "session.focus_window",
        "session.view",
    ]);
}

#[tokio::test]
async fn exact_tab_preflight_refreshes_sessions_when_focus_reports_target_missing() {
    for code in ["not_found", "session_not_found"] {
        let tmp = TempSockDir::new("exact-tab-stale-session");
        let sock = tmp.sock();
        let srv = spawn_mock_server(
            tokio::net::UnixListener::bind(&sock).unwrap(),
            MockScript {
                bootstrap_sessions: vec![("s1", "build"), ("s2", "logs")],
                after_list_sessions: Some(vec![("s1", "build")]),
                view_not_found: Some("s2"),
                focus_error: Some(code),
                ..Default::default()
            },
        );
        assert_eq!(
            preflight_exact_tab(&sock).await.err(),
            Some(HostSwitchError::SessionGone {
                label: "logs".into(),
                refreshed_sessions: Some(vec![SessionEntry { id: "s1".into(), label: "build".into() }]),
            })
        );
        srv.await.unwrap().assert_closed_after(&[
            "session.bootstrap",
            "session.attach",
            "session.focus_window",
            "session.view",
            "session.list",
        ]);
    }
}

#[tokio::test]
async fn switch_returns_the_view_and_detaches_old_session_without_taking_panes() {
    let tmp = TempSockDir::new("switch-attach");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript { windows: vec!["w1"], pane_window: Some("w1"), ..Default::default() },
    );
    let (ctl, _events) = Control::connect(&sock).await.unwrap();
    let view = switch(&ctl, "s2", "s1").await.unwrap();
    assert_eq!(SessionView::of(&view).session_id(), Some("s2"));
    ctl.close();
    let log = srv.await.unwrap();
    log.assert_closed_after(&["session.attach", "session.detach"]);
    assert_eq!(log.calls[1].1["session_id"], "s1");
}

#[tokio::test]
async fn attach_leaves_ownership_to_the_client_sizing_the_panes() {
    for pane_window in [Some("w1"), Some("w2"), None] {
        let tmp = TempSockDir::new("scoped-claim");
        let sock = tmp.sock();
        let srv = spawn_mock_server(
            tokio::net::UnixListener::bind(&sock).unwrap(),
            MockScript { windows: vec!["w1", "w2"], pane_window, ..Default::default() },
        );
        let (ctl, _events) = Control::connect(&sock).await.unwrap();
        attach(&ctl, "s2").await.unwrap();
        ctl.close();
        srv.await.unwrap().assert_closed_after(&["session.attach"]);
    }
}

#[tokio::test]
async fn a_stale_attach_neither_attaches_nor_claims_ownership_on_the_live_socket() {
    let tmp = TempSockDir::new("stale-attach");
    let sock = tmp.sock();
    let srv = spawn_mock_server(tokio::net::UnixListener::bind(&sock).unwrap(), MockScript::default());
    let (ctl, _events) = Control::connect(&sock).await.unwrap();
    assert!(attach_on_connection(&ctl, ctl.connection() - 1, "s2").await.is_err());
    ctl.close();
    srv.await.unwrap().assert_closed_after(&[]);
}

#[tokio::test]
async fn a_pane_closed_after_the_attach_snapshot_cannot_block_its_siblings_take() {
    let tmp = TempSockDir::new("stale-split");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript {
            windows: vec!["w1"],
            pane_window: Some("w1"),
            ownership: MockOwnership::ClosedSibling,
            ..Default::default()
        },
    );
    let (ctl, _events) = Control::connect(&sock).await.unwrap();
    let view = attach(&ctl, "s2").await.unwrap();
    let view = SessionView::of(&view);
    assert!(view.block("closed").is_some());
    let mut sizing = PaneSizing::default();
    let size = json!({"columns": 88, "rows": 23});
    let stale = sizing.resize(&ctl, ctl.connection(), view, "s2", "closed", size.clone()).unwrap();
    let survivor = sizing.resize(&ctl, ctl.connection(), view, "s2", "dest-terminal", size).unwrap();
    assert!(survivor.await.is_none());
    assert!(SessionView::of(&stale.await.unwrap()).block("closed").is_none());
    ctl.close();
    let log = srv.await.unwrap();
    log.assert_closed_after(&[
        "session.attach",
        "session.own_block",
        "block.method",
        "session.own_block",
        "block.method",
        "session.view",
    ]);
    assert_eq!(log.calls[1].1["block_ids"], json!(["closed"]));
    assert_eq!(log.calls[3].1["block_ids"], json!(["dest-terminal"]));
    assert_eq!(log.calls[4].1["block_id"], "dest-terminal");
}

#[test]
fn the_ui_list_decides_which_panes_can_be_claimed() {
    let row = |id: &str, flavor: &str, ui: Option<Value>| {
        let mut block = json!({"block_id": id, "flavor": flavor, "owner": Value::Null});
        if let Some(ui) = ui {
            block["ui"] = ui;
        }
        block
    };
    let rows = || {
        json!([
            row("terminal", "org.example.pane", Some(json!(["example-canvas", "terminal"]))),
            row("canvas", "org.example.pane", Some(json!(["example-canvas"]))),
            row("shell", SHELL_FLAVOR, None),
        ])
    };
    let client = Some("c-mock");
    let check = |revision, claimed: [&str; 3]| {
        let mut view = json!({
            "session_id": "s2", "active_window_id": "w1",
            "windows": [{"window_id": "w1", "layers": [{"blocks": rows()}]}]
        });
        crate::block_view::stamp_rows(&mut view, revision);
        let sizing = PaneSizing::default();
        let view = SessionView::of(&view);
        let ids = ["terminal", "canvas", "shell"];
        for (id, claimed) in ids.into_iter().zip(claimed) {
            assert_eq!(sizing.needs_claim(client, view, id), claimed == "yes", "r{revision} {id}");
        }
    };
    check(47, ["yes", "no", "no"]);
    check(41, ["no", "no", "yes"]);
}

#[test]
fn a_pane_restored_into_the_shown_tab_keeps_the_owner_rex_gave_it() {
    let terminal = |id| json!({"block_id": id, "flavor": SHELL_FLAVOR, "owner": "peer"});
    let mut view = json!({
        "session_id": "s2", "active_window_id": "w1",
        "windows": [
            {"window_id": "w1", "layers": [{"blocks": [terminal("existing")]}]},
            {"window_id": "w2", "layers": [{"blocks": []}]}
        ]
    });
    let mut sizing = PaneSizing::default();
    let client = Some("c-mock");
    sizing.observe_view(client, SessionView::of(&view));
    assert!(sizing.needs_claim(client, SessionView::of(&view), "existing"));

    view["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(terminal("restored"));
    view["windows"][1]["layers"][0]["blocks"] = json!([terminal("hidden")]);
    let restored = SessionView::of(&view);
    sizing.observe_view(client, restored);
    assert!(!sizing.needs_claim(client, restored, "restored"));
    assert!(!sizing.needs_claim(client, restored, "hidden"));
    assert!(sizing.needs_claim(client, restored, "existing"));

    view["windows"][0]["layers"][0]["blocks"][1]["owner"] = Value::Null;
    sizing.observe_view(client, SessionView::of(&view));
    assert!(sizing.needs_claim(client, SessionView::of(&view), "restored"));
    view["active_window_id"] = json!("w2");
    sizing.observe_view(client, SessionView::of(&view));
    assert!(sizing.needs_claim(client, SessionView::of(&view), "hidden"));
}

#[tokio::test]
async fn a_sized_pane_only_claims_again_when_rex_reports_it_unowned() {
    let tmp = TempSockDir::new("unowned-sizing");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript { windows: vec!["w1"], pane_window: Some("w1"), ..Default::default() },
    );
    let (ctl, _events) = Control::connect(&sock).await.unwrap();
    let connection = ctl.connection();
    let unowned = attach(&ctl, "s2").await.unwrap();
    let mut owned = unowned.clone();
    owned["windows"][0]["layers"][0]["blocks"][0]["owner"] = json!("peer");
    let owned = SessionView::of(&owned);
    let unowned = SessionView::of(&unowned);
    let pane = "dest-terminal";
    let mut sizing = PaneSizing::default();
    let size = json!({"columns": 88, "rows": 23});
    assert!(sizing.resize(&ctl, connection, owned, "s2", pane, size.clone()).unwrap().await.is_none());
    let client = Some("c-mock");
    assert!(!sizing.needs_claim(client, owned, pane));
    sizing.observe_view(client, SessionView::of(&json!({"windows": []})));
    sizing.observe_view(client, owned);
    assert!(!sizing.needs_claim(client, owned, pane), "Undo Close must not take the restored pane from its owner");
    sizing.observe_view(client, unowned);
    assert!(sizing.needs_claim(client, unowned, pane));
    assert!(sizing.resize(&ctl, connection, unowned, "s2", pane, size).unwrap().await.is_none());
    sizing.observe_view(client, unowned);
    assert!(!sizing.needs_claim(client, unowned, pane), "the same snapshot must not queue another take");
    ctl.close();
    srv.await.unwrap().assert_closed_after(&[
        "session.attach",
        "session.own_block",
        "block.method",
        "session.own_block",
        "block.method",
    ]);
}

#[tokio::test]
async fn an_unanswered_take_reads_the_peer_owner_and_is_never_replayed() {
    let tmp = TempSockDir::new("ownership-unanswered");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript {
            windows: vec!["w1"],
            pane_window: Some("w1"),
            ownership: MockOwnership::PeerRetakesBeforeDeadline,
            ..Default::default()
        },
    );
    let (mut ctl, _events) = Control::connect(&sock).await.unwrap();
    ctl.answer_within = std::time::Duration::from_millis(250);
    let view = attach(&ctl, "s2").await.unwrap();
    let stale = SessionView::of(&view);
    assert_eq!(stale.block("dest-terminal").unwrap().owner(), None);
    let mut sizing = PaneSizing::default();
    let size = json!({"columns": 88, "rows": 23});
    let first = sizing.resize(&ctl, ctl.connection(), stale, "s2", "dest-terminal", size.clone()).unwrap();
    let client = Some("c-mock");
    assert!(!sizing.needs_claim(client, stale, "dest-terminal"));
    let fresh = first.await.unwrap();
    assert_eq!(SessionView::of(&fresh).block("dest-terminal").unwrap().owner(), Some("peer"));
    sizing.observe_view(client, SessionView::of(&fresh));
    sizing.new_attachment();
    assert!(!sizing.needs_claim(client, stale, "dest-terminal"));
    assert!(sizing.resize(&ctl, ctl.connection(), stale, "s2", "dest-terminal", size).is_none());
    ctl.close();
    srv.await.unwrap().assert_closed_after(&[
        "session.attach",
        "session.own_block",
        "block.method",
        "session.view",
        "block.method",
    ]);
}

fn sizing_view(other_tab: &[(&str, Option<&str>)]) -> Value {
    let terminal = |id: &str, owner| json!({"block_id": id, "flavor": SHELL_FLAVOR, "owner": owner});
    let other_blocks: Vec<_> = other_tab.iter().map(|&(id, owner)| terminal(id, owner)).collect();
    json!({
        "session_id": "s2", "active_window_id": "w1",
        "windows": [
            {"window_id": "w1", "layers": [{"blocks": [terminal("main", Some("peer"))]}]},
            {"window_id": "w2", "layers": [{"blocks": other_blocks}]}
        ]
    })
}

#[tokio::test]
async fn presented_sizing_uses_block_membership_and_preserves_history() {
    let tmp = TempSockDir::new("presented-sizing");
    let sock = tmp.sock();
    let srv = spawn_mock_server(tokio::net::UnixListener::bind(&sock).unwrap(), MockScript::default());
    let (ctl, _events) = Control::connect(&sock).await.unwrap();
    let mut sizing = PaneSizing::default();
    let client = Some("c-mock");
    let size = json!({"columns": 88, "rows": 23});
    let peer = Some("peer");
    let entry = sizing_view(&[("other", peer)]);
    let arrived_shown = sizing_view(&[("other", peer), ("shown", peer)]);
    let arrived_hidden = sizing_view(&[("other", peer), ("shown", peer), ("sibling", peer)]);
    let vacant = sizing_view(&[("other", peer), ("shown", peer), ("sibling", None)]);
    let both_tabs = ["main", "other"].as_slice();
    let whole_other_tab = ["other", "shown", "sibling"].as_slice();
    let sibling = ["sibling"].as_slice();
    // Each row gives a view, presented IDs, expected takes, and the panes to size.
    let steps = [
        ("entry in two tabs at once", &entry, both_tabs, both_tabs, both_tabs),
        ("arrival already presented", &arrived_shown, &["main", "shown"], &[], &["shown"]),
        ("sibling arrives in partly presented tab", &arrived_hidden, &["shown"], &[], &[]),
        ("show the whole tab", &arrived_hidden, whole_other_tab, sibling, whole_other_tab),
        ("close the sibling", &arrived_shown, &["main", "shown"], &[], &[]),
        ("Undo Close while hidden", &arrived_hidden, &["shown"], &[], &[]),
        ("show the restored sibling", &arrived_hidden, whole_other_tab, &[], sibling),
        ("vacant but hidden", &vacant, &["shown"], &[], sibling),
        ("fill vacancy", &vacant, whole_other_tab, sibling, sibling),
        ("same vacancy after take", &vacant, whole_other_tab, &[], sibling),
    ];
    let mut expected: Vec<(String, Value)> = Vec::new();
    for (case, raw, presented, claims, resizes) in steps {
        let presented = presented.iter().copied().collect();
        let view = SessionView::of(raw);
        sizing.observe_presented(client, view, &presented);
        let resolve = |id| presented.contains(id).then(|| view.block(id)).flatten();
        for block in view.blocks().filter_map(|b| b.id()) {
            assert_eq!(
                sizing.needs_claim_presented(client, view, resolve(block), block),
                claims.contains(&block),
                "{case}: {block}"
            );
        }
        for &block in resizes {
            let take = sizing.resize_presented(&ctl, ctl.connection(), view, resolve(block), "s2", block, size.clone());
            assert_eq!(take.is_some(), claims.contains(&block), "{case}: {block}");
            if let Some(take) = take {
                assert!(take.await.is_none(), "{case}: {block}");
                expected.push((
                    "session.own_block".into(),
                    json!({"session_id": "s2", "block_ids": [block], "mode": "take"}),
                ));
            }
            expected.push((
                "block.method".into(),
                json!({"session_id": "s2", "block_id": block, "method": "resize", "args": size}),
            ));
        }
    }
    ctl.close();
    let log = srv.await.unwrap();
    assert!(log.saw_close);
    assert_eq!(log.calls, expected);
}

#[tokio::test]
async fn an_unanswered_presented_take_is_not_replayed_when_the_pane_is_shown_again() {
    let tmp = TempSockDir::new("presented-unanswered");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript {
            windows: vec!["w1", "w2"],
            pane_window: Some("w2"),
            ownership: MockOwnership::PeerRetakesBeforeDeadline,
            ..Default::default()
        },
    );
    let (mut ctl, _events) = Control::connect(&sock).await.unwrap();
    ctl.answer_within = std::time::Duration::from_millis(250);
    let connection = ctl.connection();
    let vacant = attach(&ctl, "s2").await.unwrap();
    let vacant = SessionView::of(&vacant);
    let pane = "dest-terminal";
    let presented = HashSet::from([pane]);
    let mut sizing = PaneSizing::default();
    let client = Some("c-mock");
    let size = json!({"columns": 88, "rows": 23});
    sizing.observe_presented(client, vacant, &presented);
    let take = sizing.resize_presented(&ctl, connection, vacant, vacant.block(pane), "s2", pane, size.clone()).unwrap();
    let fresh = take.await.unwrap();
    let fresh = SessionView::of(&fresh);
    assert_eq!(fresh.block(pane).unwrap().owner(), Some("peer"));
    sizing.observe_presented(client, fresh, &HashSet::new());
    // Even resetting first-size history for this client does not clear the unanswered take.
    sizing.new_attachment();
    sizing.observe_presented(client, fresh, &presented);
    for view in [fresh, vacant] {
        let block = view.block(pane);
        assert!(!sizing.needs_claim_presented(client, view, block, pane));
        assert!(sizing.resize_presented(&ctl, connection, view, block, "s2", pane, size.clone()).is_none());
    }
    ctl.close();
    let log = srv.await.unwrap();
    log.assert_closed_after(&[
        "session.attach",
        "session.own_block",
        "block.method",
        "session.view",
        "block.method",
        "block.method",
    ]);
    assert_eq!(log.calls[1].1["block_ids"], json!([pane]));
}

#[tokio::test]
async fn bootstrap_projects_inventory_without_pairing_reads_or_replies() {
    for pairing in [
        None,
        Some(json!({"state": "starting", "error": "fixture-only detail"})),
        Some(json!({"state": "future-state", "request": {"code": "123456"}, "devices": [{"id": "fixture-device"}]})),
    ] {
        let tmp = TempSockDir::new("pair");
        let sock = tmp.sock();
        let srv = spawn_mock_server(
            tokio::net::UnixListener::bind(&sock).unwrap(),
            MockScript {
                bootstrap_sessions: vec![("s1", "fixture")],
                bootstrap_pairing: pairing,
                ..Default::default()
            },
        );
        let (ctl, _) = Control::connect(&sock).await.unwrap();
        let (sessions, seq, instance) = bootstrap_inventory(&ctl, ctl.connection(), true).await.unwrap();
        assert_eq!(sessions, [SessionEntry { id: "s1".into(), label: "fixture".into() }]);
        assert_eq!(seq, 10);
        assert_eq!(instance.as_deref(), Some("fixture-run"));
        ctl.close();
        srv.await.unwrap().assert_closed_after(&["session.bootstrap"]);
    }
}

#[tokio::test]
async fn unanswered_take_does_not_block_a_fresh_client_after_reconnect() {
    let tmp = TempSockDir::new("ownership-fresh-client");
    let sock = tmp.sock();
    let listener = std::sync::Arc::new(tokio::net::UnixListener::bind(&sock).unwrap());
    let first_peer = spawn_mock_server(
        listener.clone(),
        MockScript {
            windows: vec!["w1"],
            pane_window: Some("w1"),
            ownership: MockOwnership::DropsConnection,
            ..Default::default()
        },
    );
    let (ctl, mut events) = Control::connect(&sock).await.unwrap();
    let first_connection = ctl.connection();
    let view = attach(&ctl, "s2").await.unwrap();
    let mut sizing = PaneSizing::default();
    let size = json!({"columns": 88, "rows": 23});
    let pane = "dest-terminal";
    let first = sizing.resize(&ctl, first_connection, SessionView::of(&view), "s2", pane, size.clone()).unwrap();
    assert!(first.await.is_none());
    assert!(matches!(events.recv().await, Some(control::Event::Lost(_))));
    let first_log = first_peer.await.unwrap();
    assert_eq!(
        first_log.calls.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(),
        ["session.attach", "session.own_block"]
    );

    let second_peer = spawn_mock_server(
        listener,
        MockScript { windows: vec!["w1"], pane_window: Some("w1"), client_id: Some("c-fresh"), ..Default::default() },
    );
    let Some(control::Event::Back { connection, resumed: false }) =
        tokio::time::timeout(std::time::Duration::from_secs(5), events.recv()).await.unwrap()
    else {
        panic!("expected a fresh client after reconnect");
    };
    assert_ne!(connection, first_connection);
    assert_eq!(ctl.client_on_connection(connection).as_deref(), Some("c-fresh"));
    sizing.new_attachment();
    let view = attach(&ctl, "s2").await.unwrap();
    assert!(
        sizing
            .resize(&ctl, connection, SessionView::of(&view), "s2", pane, size)
            .expect("fresh client can take")
            .await
            .is_none()
    );
    ctl.close();
    let log = second_peer.await.unwrap();
    log.assert_closed_after(&["session.attach", "session.own_block", "block.method"]);
    assert_eq!(log.calls[1].1["block_ids"], json!([pane]));
}

#[tokio::test]
async fn unanswered_take_confirmed_by_a_view_allows_one_later_vacancy_take() {
    let tmp = TempSockDir::new("ownership-late-take");
    let sock = tmp.sock();
    let srv = spawn_mock_server(
        tokio::net::UnixListener::bind(&sock).unwrap(),
        MockScript {
            windows: vec!["w1"],
            pane_window: Some("w1"),
            ownership: MockOwnership::AppliesBeforeDeadline,
            ..Default::default()
        },
    );
    let (mut ctl, _events) = Control::connect(&sock).await.unwrap();
    ctl.answer_within = std::time::Duration::from_millis(250);
    let connection = ctl.connection();
    let view = attach(&ctl, "s2").await.unwrap();
    let pane = "dest-terminal";
    let size = json!({"columns": 88, "rows": 23});
    let mut sizing = PaneSizing::default();
    let owned =
        sizing.resize(&ctl, connection, SessionView::of(&view), "s2", pane, size.clone()).unwrap().await.unwrap();
    let owned = SessionView::of(&owned);
    assert_eq!(owned.block(pane).unwrap().owner(), Some("c-mock"));
    let client = Some("c-mock");
    sizing.observe_view(client, owned);

    let mut vacant = view;
    vacant["revision"] = json!(owned.revision() + 1);
    let vacant = SessionView::of(&vacant);
    sizing.observe_view(client, vacant);
    assert!(
        sizing
            .resize(&ctl, connection, vacant, "s2", pane, size)
            .expect("observed ownership resolved the earlier take")
            .await
            .is_none()
    );
    sizing.observe_view(client, vacant);
    assert!(!sizing.needs_claim(client, vacant, pane));
    ctl.close();
    srv.await.unwrap().assert_closed_after(&[
        "session.attach",
        "session.own_block",
        "block.method",
        "session.view",
        "session.own_block",
        "block.method",
    ]);
}

#[tokio::test]
async fn connect_host_target_stale_exact_session_returns_gone_and_closes() {
    let tmp = TempSockDir::new("stale");
    let sock = tmp.sock();
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let srv = spawn_mock_server(listener, MockScript { bootstrap_sessions: vec![("s1", "api")], ..Default::default() });

    let mut outcome = None;
    let err = match connect_host_target_observed(
        &sock,
        "rex-gui",
        None,
        HostTarget::ExactSession { id: "s2".into(), label: "frontend".into() },
        std::time::Duration::from_secs(2),
        None,
        &mut outcome,
    )
    .await
    {
        Ok(_) => panic!("expected SessionGone"),
        Err(err) => err,
    };
    assert_eq!(outcome, None);
    assert_eq!(
        err,
        HostSwitchError::SessionGone {
            label: "frontend".into(),
            refreshed_sessions: Some(vec![SessionEntry { id: "s1".into(), label: "api".into() }]),
        }
    );
    let log = srv.await.unwrap();
    assert!(log.saw_close);
    assert!(!log.calls.iter().any(|(m, _)| m == "session.attach" || m == "session.create"));
}

#[tokio::test]
async fn connect_host_target_attach_not_found_returns_gone_and_closes() {
    let tmp = TempSockDir::new("notfound");
    let sock = tmp.sock();
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let srv = spawn_mock_server(
        listener,
        MockScript {
            bootstrap_sessions: vec![("s1", "api"), ("s2", "ephemeral")],
            after_list_sessions: Some(vec![("s1", "api")]),
            attach_not_found: Some("s2"),
            ..Default::default()
        },
    );

    let mut outcome = None;
    let err = match connect_host_target_observed(
        &sock,
        "rex-gui",
        None,
        HostTarget::ExactSession { id: "s2".into(), label: "ephemeral".into() },
        std::time::Duration::from_secs(2),
        None,
        &mut outcome,
    )
    .await
    {
        Ok(_) => panic!("expected SessionGone"),
        Err(err) => err,
    };
    assert_eq!(outcome, Some(AttachOutcome::Refused));
    assert_eq!(
        err,
        HostSwitchError::SessionGone {
            label: "ephemeral".into(),
            refreshed_sessions: Some(vec![SessionEntry { id: "s1".into(), label: "api".into() }]),
        }
    );
    let log = srv.await.unwrap();
    assert!(log.saw_close);
    assert!(log.calls.iter().any(|(m, _)| m == "session.list"));
}

#[tokio::test]
async fn host_preflight_preserves_a_missing_attach_reply_without_retrying() {
    for (hold_attach, drop_attach_reply, expected) in
        [(true, false, AttachOutcome::Deadline), (false, true, AttachOutcome::ConnectionLost)]
    {
        let tmp = TempSockDir::new("attach-unanswered");
        let sock = tmp.sock();
        let srv = spawn_mock_server(
            tokio::net::UnixListener::bind(&sock).unwrap(),
            MockScript {
                bootstrap_sessions: vec![("s", "fixture")],
                hold_attach,
                drop_attach_reply,
                ..Default::default()
            },
        );
        let mut outcome = None;
        let result = connect_host_target_observed(
            &sock,
            "rex-gui",
            None,
            HostTarget::Default,
            std::time::Duration::from_millis(450),
            None,
            &mut outcome,
        )
        .await;
        assert!(result.is_err());
        assert_eq!(outcome, Some(expected));
        let log = tokio::time::timeout(std::time::Duration::from_secs(2), srv).await.unwrap().unwrap();
        assert_eq!(
            log.calls.iter().map(|(method, _)| method.as_str()).collect::<Vec<_>>(),
            ["session.bootstrap", "session.attach"]
        );
    }
}

#[tokio::test]
async fn connect_host_target_create_session_named_and_unnamed() {
    let tmp = TempSockDir::new("create-named");
    let sock = tmp.sock();
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let srv = spawn_mock_server(
        listener,
        MockScript { bootstrap_sessions: vec![("s1", "api")], created_id: "s-new", ..Default::default() },
    );

    let attached = connect_host_target_with_command(
        &sock,
        "rex-gui",
        None,
        HostTarget::CreateSession(Some("deploy".into())),
        std::time::Duration::from_secs(2),
        Some(&shell_argv()),
    )
    .await
    .unwrap();
    assert_eq!(attached.session_id, "s-new");
    assert_eq!(attached.instance_id.as_deref(), Some("fixture-run"));
    assert!(attached.sessions.iter().any(|s| s.id == "s-new" && s.label == "deploy"));
    attached.ctl.close();
    let log = srv.await.unwrap();
    let create = &log.calls.iter().find(|(m, _)| m == "session.create").unwrap().1;
    assert_eq!(create["label"], "deploy");
    assert_eq!(create["initial_windows"][0]["layout"]["block"]["options"], json!({"command": shell_argv()}));
    assert!(log.calls.iter().any(|(m, p)| m == "session.attach" && p["session_id"] == "s-new"));

    let tmp2 = TempSockDir::new("create-unnamed");
    let sock2 = tmp2.sock();
    let listener2 = tokio::net::UnixListener::bind(&sock2).unwrap();
    let srv2 = spawn_mock_server(
        listener2,
        MockScript {
            bootstrap_sessions: vec![],
            created_id: "s-auto",
            created_label: Some("crisp-brook"),
            ..Default::default()
        },
    );
    let attached2 = connect_host_target(
        &sock2,
        "rex-gui",
        None,
        HostTarget::CreateSession(None),
        std::time::Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(attached2.session_id, "s-auto");
    assert!(attached2.sessions.iter().any(|s| s.id == "s-auto" && s.label == "crisp-brook"));
    attached2.ctl.close();
    let log2 = srv2.await.unwrap();
    assert!(log2.calls.iter().any(|(m, p)| m == "session.create" && p.get("label").is_none()));
}

#[tokio::test]
async fn cross_host_create_resolves_cwd_only_for_an_explicit_new_session() {
    use std::time::Duration;

    let normal = Duration::from_secs(2);
    for (explicit, limit) in [(false, normal), (true, normal), (true, Duration::MAX)] {
        let dir = TempSockDir::new("create-cwd");
        let sock = dir.sock();
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let server = spawn_mock_server(listener, MockScript { created_id: "s-new", ..Default::default() });
        let target = if explicit { HostTarget::CreateSession(None) } else { HostTarget::Default };
        let mut reads = 0;
        let cwd = async {
            reads += 1;
            Some("/lab/alpha".to_owned())
        };
        let argv = shell_argv();
        let shell = HostShell { argv: Some(&argv), new_session_cwd: Some(Box::pin(cwd)) };
        let attached =
            connect_host_target_with_shell(&sock, "rex-gui", None, target, limit, shell, &mut None).await.unwrap();
        assert_eq!(reads, usize::from(explicit));
        attached.ctl.close();
        let log = server.await.unwrap();
        let create = &log.calls.iter().find(|(method, _)| method == "session.create").unwrap().1;
        let options = &create["initial_windows"][0]["layout"]["block"]["options"];
        assert_eq!(options["command"], json!(argv));
        assert_eq!(options.get("cwd").and_then(Value::as_str), explicit.then_some("/lab/alpha"));
    }
}

#[tokio::test]
async fn connect_host_target_default_picks_first_or_creates_main() {
    let tmp = TempSockDir::new("default-empty");
    let sock = tmp.sock();
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let srv = spawn_mock_server(
        listener,
        MockScript { bootstrap_sessions: vec![], created_id: "s-main", ..Default::default() },
    );

    let attached = connect_host_target_with_command(
        &sock,
        "rex-gui",
        None,
        HostTarget::Default,
        std::time::Duration::from_secs(2),
        Some(&shell_argv()),
    )
    .await
    .unwrap();
    assert_eq!(attached.session_id, "s-main");
    assert_eq!(attached.sessions, vec![SessionEntry { id: "s-main".into(), label: "main".into() }]);
    attached.ctl.close();
    let log = srv.await.unwrap();
    let create = &log.calls.iter().find(|(m, _)| m == "session.create").unwrap().1;
    assert_eq!(create["label"], "main");
    assert_eq!(create["initial_windows"][0]["layout"]["block"]["options"], json!({"command": shell_argv()}));
}

#[tokio::test]
async fn connect_host_target_unreachable_returns_sanitized_connect_error() {
    let tmp = TempSockDir::new("missing");
    let sock = tmp.sock();
    let err = match connect_host_target(&sock, "rex-gui", None, HostTarget::Default, std::time::Duration::from_secs(2))
        .await
    {
        Ok(_) => panic!("expected Connect error"),
        Err(err) => err,
    };
    assert_eq!(err, HostSwitchError::Connect(ProbeError::ConnectionRefused));
}
