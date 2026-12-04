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
                let ctl = ws.ctl.as_ref().unwrap();
                let binding = Binding {
                    connection: ctl.connection(),
                    client: ctl.client_id.clone(),
                    server: ws.server.clone(),
                    session: ws.session_id.clone(),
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
        |workspace, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let notes = dir.path().join("notes.txt");
            std::fs::write(&notes, "fixture").unwrap();
            let wait = Duration::from_secs(4);
            for acknowledged in [true, false] {
                let listener = rt.block_on(async { TcpListener::bind("127.0.0.1:0").await.unwrap() });
                let (ctl, _events, mut peer) = rt.block_on(connect_test_peer(&listener));
                let page = app.update(|app| {
                    workspace
                        .update(app, |ws, window, cx| {
                            ws.server = format!("http://{}", listener.local_addr().unwrap());
                            install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                            let binding = Binding {
                                connection: ctl.connection(),
                                client: ctl.client_id.clone(),
                                server: ws.server.clone(),
                                session: ws.session_id.clone(),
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
        |workspace, app| {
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
                app.update(|app| {
                    workspace
                        .update(app, |ws, _, cx| {
                            ws.server = format!("http://{}", listener.local_addr().unwrap());
                            install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                            let binding = Binding {
                                connection: ctl.connection(),
                                client: ctl.client_id.clone(),
                                server: ws.server.clone(),
                                session: ws.session_id.clone(),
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
        |workspace, app| {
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
                app.update(|app| {
                    workspace
                        .update(app, |ws, _, cx| {
                            ws.server = format!("http://{}", listener.local_addr().unwrap());
                            install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                            let binding = Binding {
                                connection: ctl.connection(),
                                client: ctl.client_id.clone(),
                                server: ws.server.clone(),
                                session: ws.session_id.clone(),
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
                let ctl = ws.ctl.as_ref().unwrap();
                let create = ctl.prepare_creation(ctl.connection()).unwrap().with(NewBlock {
                    session_id: ws.session_id.clone(),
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
