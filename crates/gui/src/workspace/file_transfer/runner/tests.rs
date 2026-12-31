use super::*;

#[::core::prelude::v1::test]
fn download_sends_literal_patterns_for_all_selected_names() {
    use crate::workspace::{
        creation_tests::{answer, request},
        tests::{install_test_terminal_peer, with_test_workspace},
    };
    use tokio::time::timeout;

    with_test_workspace(module_path!(), "download_sends_literal_patterns_for_all_selected_names", |workspace, app| {
        workspace
            .update(app, |ws, _, cx| {
                let (rt, mut peer) = install_test_terminal_peer(ws);
                let ctl = ws.installed_control().unwrap();
                let binding = Binding {
                    connection: ctl.connection(),
                    client: ctl.client_id.clone(),
                    server: ws.endpoint().to_owned(),
                    session: ws.shown_id().to_owned(),
                    block: ws.focused_block().unwrap(),
                    host: "Fixture".into(),
                    home: String::new(),
                };
                let dir = tempfile::tempdir().unwrap();
                let names = ["only*.txt", "ask?.txt", "[literal].txt", r"with\*.txt", "plain.txt"];
                let what = What::Download {
                    names: names.into_iter().map(str::to_owned).collect(),
                    to: dir.path().join("Downloads"),
                };
                ws.run_transfer(Offer { id: 0, binding, dir: "/srv/[set]".into(), what }, cx);
                rt.block_on(async {
                    let wait = Duration::from_secs(4);
                    let preflight = timeout(wait, request(&mut peer)).await.unwrap();
                    assert_eq!(preflight["method"], "block_creator.list");
                    answer(
                        &mut peer,
                        &preflight,
                        json!({"payload":{"creators":[{"flavors":[{"flavor":fs_transfer::FLAVOR}]}]}}),
                    )
                    .await;
                    let create = timeout(wait, request(&mut peer)).await.unwrap();
                    assert_eq!(create["method"], "session.new_block");
                    answer(&mut peer, &create, json!({"payload":{"block_id":"block:download"}})).await;
                    let begin = timeout(wait, request(&mut peer)).await.unwrap();
                    assert_eq!(begin["method"], "com.superlogical.fs.download_begin");
                    assert_eq!(
                        begin["payload"]["args"]["paths"],
                        json!([
                            "/srv/[[]set]/only[*].txt",
                            "/srv/[[]set]/ask[?].txt",
                            "/srv/[[]set]/[[]literal].txt",
                            r"/srv/[[]set]/with\\[*].txt",
                            "/srv/[[]set]/plain.txt"
                        ])
                    );
                    answer(&mut peer, &begin, json!({"error":{"code":"not_found","message":"fixture has no files"}}))
                        .await;
                    let close = timeout(wait, request(&mut peer)).await.unwrap();
                    assert_eq!(close["method"], "block.close");
                    answer(&mut peer, &close, json!({"payload":{}})).await;
                });
            })
            .unwrap();
    });
}

/// A root on the fixture's endpoint, as a host switch builds one, with the template's This Computer.
fn transfer_root(
    app: &mut gpui_kit::TestApp,
    template: &WindowHandle<Workspace>,
    endpoint: &str,
) -> WindowHandle<Workspace> {
    use crate::workspace::tests::test_workspace_root_at;

    let (rt, local) = app.update(|cx| {
        let ws = template.read(cx).unwrap();
        (ws.rt.clone(), ws.local_server.clone())
    });
    let root = app.update(|cx| {
        cx.open_window_sync(Default::default(), |window, cx| {
            cx.new(|cx| {
                let mut ws = test_workspace_root_at(&rt, endpoint, window, cx);
                ws.local_server = local;
                ws
            })
        })
        .unwrap()
    });
    app.update(|cx| root.update(cx, |_, window, _| window.activate_window()).unwrap());
    root
}

#[::core::prelude::v1::test]
fn restart_waits_for_failed_transfer_cleanup() {
    restart_during_cleanup("restart_waits_for_failed_transfer_cleanup", false);
}

#[::core::prelude::v1::test]
fn restart_waits_for_cancelled_transfer_cleanup() {
    restart_during_cleanup("restart_waits_for_cancelled_transfer_cleanup", true);
}

fn restart_during_cleanup(name: &str, cancel: bool) {
    use crate::{
        updates::restart::{Blocked, Restart, blocked},
        workspace::tests::{
            drag_resize::{reply, request, request_method},
            install_test_terminal_peer, with_test_clipboard_workspace_at,
        },
    };
    with_test_clipboard_workspace_at(module_path!(), name, "/lab/server.sock", |handle, app| {
        let files = tempfile::tempdir().unwrap();
        let file = files.path().join("test.bin");
        std::fs::write(&file, b"hello").unwrap();
        app.update(|cx| Restart::default().install(true, cx));
        for (method, what) in [
            ("com.superlogical.fs.upload_begin", What::upload(&[file]).unwrap()),
            (
                "com.superlogical.fs.download_begin",
                What::Download { names: vec!["test.bin".into()], to: files.path().join("downloads") },
            ),
        ] {
            let (rt, mut peer, result, commit) = app.update(|cx| {
                let (rt, peer) = handle.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
                assert_eq!(blocked(cx), None);
                handle
                    .update(cx, |ws, _, cx| {
                        ws.run_transfer(Offer { id: 0, binding: shown_binding(ws), dir: "/fixture".into(), what }, cx);
                        let State::Running { task, commit, .. } = &ws.file_transfer.job.as_ref().unwrap().state else {
                            panic!()
                        };
                        (rt, peer, task.result.clone(), commit.clone())
                    })
                    .unwrap()
            });
            let close = rt.block_on(async {
                let id = request(&mut peer, "block_creator.list", json!({})).await;
                reply(&mut peer, id, json!({"creators":[{"flavors":[{"flavor":fs_transfer::FLAVOR}]}]})).await;
                let create = request_method(&mut peer, "session.new_block").await;
                reply(&mut peer, create["id"].clone(), json!({"block_id":"transfer-block"})).await;
                let begin = request_method(&mut peer, method).await;
                if cancel {
                    app.update(|cx| {
                        handle
                            .update(cx, |ws, _, cx| {
                                ws.cancel_transfer(ws.file_transfer.job.as_ref().unwrap().id, cx);
                                assert!(ws.file_transfer.running().is_none());
                            })
                            .unwrap()
                    });
                    // The card has ended, but Tokio has not dropped the worker yet.
                    assert!(commit.block_cleanup().is_none());
                    assert_eq!(app.update(blocked), Some(Blocked::Transfers));
                } else {
                    // A missing ticket fails the worker after the block exists.
                    reply(&mut peer, begin["id"].clone(), json!({})).await;
                }
                let close = request_method(&mut peer, "block.close").await;
                if cancel {
                    assert_eq!(result.await, None);
                } else {
                    assert!(matches!(result.await, Some(Outcome::Failed(_))));
                }
                close["id"].clone()
            });
            app.run_until_parked();
            let cleanup = commit.block_cleanup().unwrap();
            assert!(!cleanup.is_finished());
            assert_eq!(app.update(blocked), Some(Blocked::Transfers));
            rt.block_on(async {
                reply(&mut peer, close, json!({})).await;
                cleanup.wait().await;
            });
            app.run_until_parked();
            assert_eq!(app.update(blocked), None);
        }
    });
}

#[::core::prelude::v1::test]
fn queued_upload_cancel_preserves_the_receipt_result() {
    use crate::workspace::{
        creation_tests::{answer, drive_until, request},
        tests::{connect_test_peer, install_test_terminal_control, with_test_clipboard_workspace},
    };
    use futures::{SinkExt, StreamExt};
    use tokio::{net::TcpListener, time::timeout};
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    with_test_clipboard_workspace(
        module_path!(),
        "queued_upload_cancel_preserves_the_receipt_result",
        |template, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let notes = dir.path().join("notes.txt");
            std::fs::write(&notes, "fixture").unwrap();
            let wait = Duration::from_secs(4);
            for acknowledged in [true, false] {
                let listener = rt.block_on(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
                let (ctl, _events, mut peer) = rt.block_on(connect_test_peer(&listener));
                let workspace = transfer_root(app, &template, &format!("http://{}", listener.local_addr().unwrap()));
                let page = app.update(|app| {
                    workspace
                        .update(app, |ws, window, cx| {
                            install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                            let binding = Binding {
                                connection: ctl.connection(),
                                client: ctl.client_id.clone(),
                                server: ws.endpoint().to_owned(),
                                session: ws.shown_id().to_owned(),
                                block: ws.focused_block().unwrap(),
                                host: "Fixture".into(),
                                home: String::new(),
                            };
                            let what = What::upload(std::slice::from_ref(&notes)).unwrap();
                            ws.run_transfer(Offer { id: 0, binding, dir: "/srv/fixture".into(), what }, cx);
                            let page = ws.file_transfer.running_page().unwrap();
                            ws.open_palette(Mode::Transfer(page.clone()), window, cx);
                            page
                        })
                        .unwrap()
                });
                let upload_until_end = async {
                    for (method, payload) in [
                        ("block_creator.list", json!({"creators":[{"flavors":[{"flavor":fs_transfer::FLAVOR}]}]})),
                        ("session.new_block", json!({"block_id":"transfer-block","revision":1})),
                        (
                            "com.superlogical.fs.upload_begin",
                            json!({"ticket":"BwcHBwcHBwcHBwcHBwcHBw","path":"/srv/fixture"}),
                        ),
                    ] {
                        let rpc = loop {
                            let rpc = request(&mut peer).await;
                            if rpc["method"] != "session.list" {
                                break rpc;
                            }
                            answer(&mut peer, &rpc, json!({"payload":{"sessions":[]}})).await;
                        };
                        assert_eq!(rpc["method"], method);
                        answer(&mut peer, &rpc, json!({"payload":payload})).await;
                    }
                    let (stream, _) = listener.accept().await.unwrap();
                    #[allow(clippy::result_large_err)]
                    let handshake = |req: &Request, mut resp: Response| {
                        let protocol = &req.headers()["Sec-WebSocket-Protocol"];
                        assert_eq!(protocol, "rex.data.bytes.v1");
                        resp.headers_mut().insert("Sec-WebSocket-Protocol", protocol.clone());
                        Ok(resp)
                    };
                    let mut data = tokio_tungstenite::accept_hdr_async(stream, handshake).await.unwrap();
                    let mut hello = vec![0x01];
                    hello.extend([7; 16]);
                    assert_eq!(data.next().await.unwrap().unwrap(), Message::binary(hello));
                    let mut welcome = vec![0x81];
                    welcome.extend([9; 16]);
                    welcome.extend([0; 7]);
                    welcome.extend(1u64.to_le_bytes());
                    data.send(Message::binary(welcome)).await.unwrap();
                    loop {
                        if matches!(data.next().await.unwrap().unwrap(), Message::Binary(bytes) if bytes.is_empty()) {
                            break data;
                        }
                    }
                };
                let mut data = rt.block_on(async { timeout(wait, upload_until_end).await.unwrap() });
                app.update(|app| {
                    workspace
                        .update(app, |ws, window, cx| {
                            assert_eq!(ws.palette.as_ref().unwrap().mode, Mode::Transfer(page.clone()));
                            ws.sync_upload_palette(window, cx);
                            assert!(matches!(
                                ws.palette.as_ref().unwrap().mode,
                                Mode::Transfer(Page::Running { finishing: true, .. })
                            ));
                            ws.transfer_choice(page, Choice::Stop, window, cx);
                            assert!(ws.file_transfer.job.as_ref().unwrap().finishing_upload());
                        })
                        .unwrap()
                });
                if acknowledged {
                    rt.block_on(
                        data.send(Message::Close(Some(CloseFrame { code: CloseCode::Normal, reason: "".into() }))),
                    )
                    .unwrap();
                    rt.block_on(async { timeout(wait, data.next()).await.unwrap() });
                }
                drop(data);
                let ended = drive_until(app, &rt, |app| {
                    app.update(|app| match &workspace.read(app).unwrap().file_transfer.job.as_ref().unwrap().state {
                        State::Ended { ended, .. } => Some(ended.clone()),
                        _ => None,
                    })
                });
                if acknowledged {
                    assert_eq!(ended.text, "Uploaded notes.txt to Fixture");
                } else {
                    assert_eq!(ended.text, "Upload sent, but its outcome is unknown");
                }
                let close = rt.block_on(async {
                    loop {
                        let rpc = timeout(wait, request(&mut peer)).await.unwrap();
                        match rpc["method"].as_str().unwrap() {
                            "block.close" => break rpc,
                            "session.list" | "session.view" => answer(&mut peer, &rpc, json!({"payload":{}})).await,
                            other => panic!("unexpected request: {other}"),
                        }
                    }
                });
                let blocked = |cx: &App| workspace.read(cx).unwrap().restart_blocked_by_transfer(cx);
                assert!(app.update(|cx| blocked(cx)));
                rt.block_on(answer(&mut peer, &close, json!({"payload":{}})));
                drive_until(app, &rt, |app| app.update(|cx| (!blocked(cx)).then_some(())));
                ctl.close();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn transfer_disconnect_keeps_the_unconfirmed_block_result() {
    use crate::workspace::{
        creation_tests::{answer, drive_until, request},
        tests::{connect_test_peer, install_test_terminal_control, with_test_clipboard_workspace},
    };
    use rex_core::control::Event;
    use tokio::{net::TcpListener, time::timeout};

    with_test_clipboard_workspace(
        module_path!(),
        "transfer_disconnect_keeps_the_unconfirmed_block_result",
        |template, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let notes = dir.path().join("notes.txt");
            std::fs::write(&notes, "fixture").unwrap();
            let wait = Duration::from_secs(4);
            for what in [
                What::upload(&[notes]).unwrap(),
                What::Download { names: vec!["notes.txt".into()], to: dir.path().join("Downloads") },
            ] {
                let listener = rt.block_on(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
                let (ctl, mut events, mut peer) = rt.block_on(connect_test_peer(&listener));
                let workspace = transfer_root(app, &template, &format!("http://{}", listener.local_addr().unwrap()));
                app.update(|app| {
                    workspace
                        .update(app, |ws, _, cx| {
                            install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                            let binding = Binding {
                                connection: ctl.connection(),
                                client: ctl.client_id.clone(),
                                server: ws.endpoint().to_owned(),
                                session: ws.shown_id().to_owned(),
                                block: ws.focused_block().unwrap(),
                                host: "Fixture".into(),
                                home: String::new(),
                            };
                            ws.run_transfer(Offer { id: 0, binding, dir: "/srv/fixture".into(), what }, cx);
                        })
                        .unwrap()
                });
                rt.block_on(async {
                    let preflight = timeout(wait, request(&mut peer)).await.unwrap();
                    assert_eq!(preflight["method"], "block_creator.list");
                    answer(
                        &mut peer,
                        &preflight,
                        json!({"payload":{"creators":[{"flavors":[{"flavor":fs_transfer::FLAVOR}]}]}}),
                    )
                    .await;
                    let create = timeout(wait, request(&mut peer)).await.unwrap();
                    assert_eq!(create["method"], "session.new_block");
                    assert_eq!(create["payload"]["flavor"], fs_transfer::FLAVOR);
                });
                drop(peer);
                assert!(matches!(
                    rt.block_on(async { timeout(wait, events.recv()).await.unwrap() }),
                    Some(Event::Lost(_))
                ));
                app.update(|app| {
                    workspace
                        .update(app, |ws, _, cx| {
                            let id = ws.file_transfer.job.as_ref().unwrap().id;
                            // Handle disconnection before the worker result reaches the UI.
                            assert!(!ws.transfer_tick(id, cx));
                            assert!(matches!(
                                ws.file_transfer.job.as_ref().unwrap().state,
                                State::Running { stopping: Some(Outcome::Disconnected), .. }
                            ));
                        })
                        .unwrap()
                });
                let ended = drive_until(app, &rt, |app| {
                    app.update(|app| match &workspace.read(app).unwrap().file_transfer.job.as_ref().unwrap().state {
                        State::Ended { ended, .. } => Some(ended.clone()),
                        _ => None,
                    })
                });
                assert_eq!(ended.tone, Tone::Failed);
                assert_eq!(
                    ended.detail.as_deref(),
                    Some("Rex didn't confirm the transfer, so nothing was transferred. You can try again.")
                );
                assert!(ended.local_download.is_none());
                assert!(!dir.path().join("Downloads/notes.txt").exists());
                ctl.close();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn finishing_upload_waits_for_its_data_result_after_control_is_lost() {
    use crate::workspace::{
        creation_tests::{answer, drive_until, request},
        tests::{connect_test_peer, install_test_terminal_control, with_test_clipboard_workspace},
    };
    use futures::{SinkExt, StreamExt};
    use rex_core::{control::Event, data::BYTES_SUBPROTOCOL};
    use tokio::{net::TcpListener, time::timeout};
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::{
            Message,
            handshake::server::{Request, Response},
            protocol::{CloseFrame, frame::coding::CloseCode},
        },
    };

    with_test_clipboard_workspace(
        module_path!(),
        "finishing_upload_waits_for_its_data_result_after_control_is_lost",
        |template, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("sample.txt");
            std::fs::write(&file, "fixture").unwrap();
            let wait = Duration::from_secs(4);
            for (code, why, title) in [
                (CloseCode::Normal, "", "Uploaded sample.txt to Fixture"),
                (CloseCode::Library(4006), "data stream broke a rule", "Upload failed while finishing"),
                (CloseCode::Away, "data provider canceled", "Upload sent, but its outcome is unknown"),
            ] {
                let listener = rt.block_on(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
                let (ctl, mut events, mut peer) = rt.block_on(connect_test_peer(&listener));
                let workspace = transfer_root(app, &template, &format!("http://{}", listener.local_addr().unwrap()));
                app.update(|app| {
                    workspace
                        .update(app, |ws, _, cx| {
                            install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                            let binding = Binding {
                                connection: ctl.connection(),
                                client: ctl.client_id.clone(),
                                server: ws.endpoint().to_owned(),
                                session: ws.shown_id().to_owned(),
                                block: ws.focused_block().unwrap(),
                                host: "Fixture".into(),
                                home: String::new(),
                            };
                            let what = What::upload(std::slice::from_ref(&file)).unwrap();
                            ws.run_transfer(Offer { id: 0, binding, dir: "/srv/fixture".into(), what }, cx);
                        })
                        .unwrap()
                });
                let mut data = rt.block_on(async {
                    let exchange = async {
                        for (method, payload) in [
                            ("block_creator.list", json!({"creators":[{"flavors":[{"flavor":fs_transfer::FLAVOR}]}]})),
                            ("session.new_block", json!({"block_id":"transfer-block"})),
                            (
                                "com.superlogical.fs.upload_begin",
                                json!({"ticket":"BwcHBwcHBwcHBwcHBwcHBw","path":"/srv/fixture"}),
                            ),
                        ] {
                            let rpc = request(&mut peer).await;
                            assert_eq!(rpc["method"], method);
                            answer(&mut peer, &rpc, json!({"payload":payload})).await;
                        }
                        let (stream, _) = listener.accept().await.unwrap();
                        #[allow(clippy::result_large_err)]
                        let mut data = accept_hdr_async(stream, |req: &Request, mut res: Response| {
                            assert_eq!(req.headers()["Sec-WebSocket-Protocol"], BYTES_SUBPROTOCOL);
                            res.headers_mut().insert("Sec-WebSocket-Protocol", BYTES_SUBPROTOCOL.parse().unwrap());
                            Ok(res)
                        })
                        .await
                        .unwrap();
                        assert_eq!(data.next().await.unwrap().unwrap().into_data()[0], 0x01);
                        let mut welcome = vec![0; 32];
                        welcome[0] = 0x81;
                        data.send(Message::binary(welcome)).await.unwrap();
                        loop {
                            if matches!(data.next().await.unwrap().unwrap(), Message::Binary(bytes) if bytes.is_empty())
                            {
                                break;
                            }
                        }
                        data
                    };
                    timeout(wait, exchange).await.unwrap()
                });
                drop(peer);
                assert!(matches!(
                    rt.block_on(async { timeout(wait, events.recv()).await.unwrap() }),
                    Some(Event::Lost(_))
                ));
                app.update(|app| {
                    workspace
                        .update(app, |ws, _, cx| {
                            let id = ws.file_transfer.job.as_ref().unwrap().id;
                            assert!(!ws.transfer_tick(id, cx));
                            assert_eq!(ws.file_transfer.running(), Some(Direction::Upload));
                        })
                        .unwrap()
                });
                rt.block_on(data.send(Message::Close(Some(CloseFrame { code, reason: why.into() })))).unwrap();
                let ended = drive_until(app, &rt, |app| {
                    app.update(|app| match &workspace.read(app).unwrap().file_transfer.job.as_ref().unwrap().state {
                        State::Ended { ended, .. } => Some(ended.clone()),
                        _ => None,
                    })
                });
                assert_eq!(ended.text, title);
                ctl.close();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn transfer_failure_card_shows_the_server_creation_refusal() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};
    use futures::{SinkExt, StreamExt};
    use rex_core::session::create::NewBlock;
    use serde_json::{Value, json};
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace(module_path!(), "transfer_failure_card_shows_the_server_creation_refusal", |workspace, app| {
        workspace
            .update(app, |ws, _, _| {
                let (rt, mut peer) = install_test_terminal_peer(ws);
                let ctl = ws.installed_control().unwrap();
                let create = ctl.prepare_creation(ctl.connection()).unwrap().with(NewBlock {
                    session_id: ws.shown_id().to_owned(),
                    flavor: "fixture".into(),
                    options: None,
                    label: None,
                });
                rt.block_on(async {
                    let reply = async {
                        let rpc: Value =
                            serde_json::from_str(&peer.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
                        assert_eq!(rpc["method"], "session.new_block");
                        peer.send(Message::Text(
                            json!({"type":"response", "id":rpc["id"], "seq":1,
                        "error":{"code":"bad_request", "message":"The transfer flavor is not available"}})
                            .to_string()
                            .into(),
                        ))
                        .await
                        .unwrap();
                    };
                    let (result, ()) = tokio::join!(create.send(), reply);
                    let outcome = Outcome::of_error(&result.unwrap_err().context("opening the transfer channel"));
                    let debug_outcome = format!("{outcome:?}");
                    let ended = Label {
                        paths_to_type: 0,
                        direction: Direction::Download,
                        what: "notes".into(),
                        host: "Fixture".into(),
                        dir: "/data".into(),
                        home: "/home/fixture".into(),
                    }
                    .ended(outcome);
                    assert_eq!(
                        ended.detail.as_deref(),
                        Some("Opening the transfer channel: bad_request: The transfer flavor is not available.")
                    );
                    let debug_ended = format!("{ended:#?}");
                    for debug in [debug_outcome, debug_ended] {
                        assert!(!debug.contains("The transfer flavor is not available"), "refusal leaked: {debug}");
                    }
                });
            })
            .unwrap();
    });
}

/// A binding for the shown session's first pane, as a chooser makes one.
fn shown_binding(ws: &Workspace) -> Binding {
    Binding {
        connection: ws.accepted_epoch(),
        client: ws.installed_control().unwrap().client_id.clone(),
        server: ws.endpoint().to_owned(),
        session: ws.shown_id().to_owned(),
        block: "b1".into(),
        host: "Fixture".into(),
        home: String::new(),
    }
}

fn terminal_view() -> serde_json::Value {
    let mut view = crate::workspace::tests::focused_pane_view("com.superlogical.terminal.shell");
    view["windows"][0]["layers"][0]["blocks"][0]["creator_name"] = json!("com.superlogical.terminal");
    view
}

#[::core::prelude::v1::test]
fn transfer_availability_reads_the_shown_connection_session_and_pane() {
    use crate::{
        attachments::Attachments,
        workspace::tests::{
            connect_test_peer, install_test_terminal_control, install_test_terminal_peer, test_workspace_root_at,
            with_test_workspace,
        },
    };

    with_test_workspace(
        module_path!(),
        "transfer_availability_reads_the_shown_connection_session_and_pane",
        |template, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
            let (ctl, _events, _peer) = rt.block_on(connect_test_peer(&listener));
            template
                .update(app, |ws, _, _| {
                    assert_eq!(ws.transfer_unavailable(Some("b1")), Some(Unavailable::Disconnected));
                    // The fixture root's endpoint is also This Computer's.
                    install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |e| panic!("{e}"));
                    let facts = ws.transfer_facts(true);
                    assert!(facts.revision.is_some_and(|r| r >= fs_transfer::MIN_REVISION), "{facts:?}");
                    assert_eq!(
                        (facts.creator, facts.attached, facts.terminal, facts.remote),
                        (None, true, true, false)
                    );
                    // A pane counts as a terminal by its creator, not its flavor.
                    assert_eq!(ws.transfer_unavailable(Some("b1")), Some(Unavailable::NoPane));
                    ws.on_view(terminal_view());
                    assert_eq!(ws.transfer_unavailable(Some("b1")), None);
                    assert_eq!(ws.transfer_unavailable(Some("b2")), Some(Unavailable::NoPane));
                    assert_eq!(ws.transfer_unavailable(None), Some(Unavailable::NoPane));
                    assert_eq!(folder_drop_availability(ws.transfer_facts(true)), Err(Unavailable::LocalPane));

                    // Only an answer on the accepted connection says whether the fs block exists.
                    let epoch = ws.accepted_epoch();
                    ws.file_transfer.creator = Some((epoch + 1, CreatorState::Missing));
                    assert_eq!(ws.transfer_unavailable(Some("b1")), None);
                    ws.file_transfer.creator = Some((epoch, CreatorState::Missing));
                    assert_eq!(ws.transfer_unavailable(Some("b1")), Some(Unavailable::NoCreator));

                    ws.attachments = Some(Attachments::new(ctl.clone(), ctl.connection(), ws.shown_id().to_owned()));
                    ws.switch_to("destination".into());
                    assert!(ws.is_switching());
                    assert_eq!(ws.transfer_unavailable(Some("b1")), Some(Unavailable::NoCreator));
                    ws.file_transfer.creator = Some((epoch, CreatorState::Offered));
                    assert_eq!(ws.transfer_unavailable(Some("b1")), Some(Unavailable::NoSession));
                    assert_eq!(ws.transfer_unavailable(Some("b2")), Some(Unavailable::NoSession));
                })
                .unwrap();

            let template = template.read(app).unwrap();
            let handle = template.rt.clone();
            let local = template.local_server.clone();
            let remote = app
                .open_window_sync(Default::default(), |window, cx| {
                    cx.new(|cx| {
                        let mut ws = test_workspace_root_at(&handle, "http://remote.example.invalid", window, cx);
                        ws.local_server = local;
                        ws
                    })
                })
                .unwrap();
            remote
                .update(app, |ws, _, _| {
                    let (_rt, _peer) = install_test_terminal_peer(ws);
                    ws.on_view(terminal_view());
                    let facts = ws.transfer_facts(true);
                    assert_eq!((facts.attached, facts.terminal, facts.remote), (true, true, true));
                    assert_eq!(ws.transfer_unavailable(Some("b1")), None);
                    assert_eq!(folder_drop_availability(ws.transfer_facts(true)), Ok(()));
                    assert_eq!(folder_drop_availability(ws.transfer_facts(false)), Err(Unavailable::NoPane));
                })
                .unwrap();
            ctl.close();
        },
    );
}

#[::core::prelude::v1::test]
fn a_transfer_binding_refuses_another_host_connection_session_or_pane() {
    use crate::workspace::tests::{
        accept_test_peer, focused_pane_view, install_test_switch, install_test_terminal_peer,
        install_test_terminal_peer_with_report, test_workspace_root_at, with_test_workspace,
    };
    use tokio::time::timeout;

    with_test_workspace(
        module_path!(),
        "a_transfer_binding_refuses_another_host_connection_session_or_pane",
        |template, app| {
            let handle = template.read(app).unwrap().rt.clone();
            let (rt, listener, peer, binding) = template
                .update(app, |ws, _, _| {
                    let (rt, listener, peer) = install_test_terminal_peer_with_report(ws, |e| panic!("{e}"));
                    let binding = shown_binding(ws);
                    assert!(ws.transfer_control(&binding).is_ok());
                    (rt, listener, peer, binding)
                })
                .unwrap();

            // A root for another host can repeat the connection number, client ID, session and pane.
            let other = app
                .open_window_sync(Default::default(), |window, cx| {
                    cx.new(|cx| test_workspace_root_at(&handle, "http://other.example.invalid", window, cx))
                })
                .unwrap();
            other
                .update(app, |ws, _, cx| {
                    let (_rt, _peer) = install_test_terminal_peer(ws);
                    let own = shown_binding(ws);
                    assert_eq!(
                        (own.connection, own.client.as_str(), own.session.as_str()),
                        (binding.connection, binding.client.as_str(), binding.session.as_str())
                    );
                    assert_ne!(own.server, binding.server);
                    assert!(ws.transfer_control(&own).is_ok());
                    assert_eq!(ws.transfer_control(&binding).err(), Some(Stale::Connection));
                    assert!(ws.current_transfer_control(&binding, cx).is_none());
                    assert_eq!(
                        ws.toast.as_ref().unwrap().text.as_ref(),
                        "The connection to Fixture changed. Nothing was sent."
                    );
                })
                .unwrap();

            template
                .update(app, |ws, _, cx| {
                    ws.on_view(
                        json!({"active_window_id":"w1", "windows":[{"window_id":"w1", "layers":[{"blocks":[]}]}]}),
                    );
                    assert_eq!(ws.transfer_control(&binding).err(), Some(Stale::Pane));
                    assert!(install_test_switch(ws, "other", focused_pane_view("com.superlogical.terminal.shell"), cx));
                    assert_eq!(ws.transfer_control(&binding).err(), Some(Stale::Session));
                })
                .unwrap();

            // A live socket the window hasn't accepted is not the binding's connection.
            let ctl = template.read(app).unwrap().installed_control().unwrap().clone();
            drop(peer);
            let _peer = rt.block_on(async {
                let peer = accept_test_peer(&listener, true).await;
                timeout(Duration::from_secs(5), ctl.wait_up()).await.unwrap();
                peer
            });
            template
                .update(app, |ws, _, _| {
                    assert_ne!(ws.installed_control().unwrap().connection(), binding.connection);
                    assert_eq!(ws.accepted_epoch(), binding.connection);
                    assert_eq!(ws.transfer_control(&binding).err(), Some(Stale::Connection));
                })
                .unwrap();
            ctl.close();
        },
    );
}
