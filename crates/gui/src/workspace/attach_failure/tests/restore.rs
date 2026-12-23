use super::*;

#[::core::prelude::v1::test]
fn lost_remembered_host_create_does_not_fall_back_to_an_empty_local_server() {
    remembered_host_create(
        "lost_remembered_host_create_does_not_fall_back_to_an_empty_local_server",
        CreateReply::Lost { resumed: true },
    );
}

#[::core::prelude::v1::test]
fn lost_remembered_host_create_does_not_reconcile_on_a_fresh_client() {
    remembered_host_create(
        "lost_remembered_host_create_does_not_reconcile_on_a_fresh_client",
        CreateReply::Lost { resumed: false },
    );
}

#[::core::prelude::v1::test]
fn remembered_host_attach_refusal_does_not_fall_back_after_a_confirmed_create() {
    remembered_host_create(
        "remembered_host_attach_refusal_does_not_fall_back_after_a_confirmed_create",
        CreateReply::Confirmed,
    );
}

#[::core::prelude::v1::test]
fn remembered_host_create_refusal_still_falls_back() {
    remembered_host_create("remembered_host_create_refusal_still_falls_back", CreateReply::Refused);
}

#[::core::prelude::v1::test]
fn unsuccessful_restore_fallback_keeps_original_failure_and_host() {
    with_test_workspace(
        module_path!(),
        "unsuccessful_restore_fallback_keeps_original_failure_and_host",
        |workspace, cx| {
            let rt = workspace.read(cx).unwrap().rt.clone();
            let workspace = startup_fixture_at(cx, &rt, "https://remote.invalid");
            let notified = std::rc::Rc::new(std::cell::Cell::new(false));
            let observed = notified.clone();
            let entity = workspace.entity(cx).unwrap();
            let observer = cx.observe(&entity, move |_, _| observed.set(true));
            workspace
                .update(cx, |ws, _, cx| {
                    ws.local_server = std::env::var("HOME").unwrap() + "/absent.sock";
                    ws.falls_back = true;
                    let err = io::Error::from(io::ErrorKind::ConnectionRefused).into();
                    ws.on_initial_failure(StartupFailure::classify(&err, Phase::Connect, original()));
                    assert!(ws.startup_failure().is_none());
                    let seq = ws.switches.restore_fallback.as_ref().unwrap().seq;
                    assert_eq!(ws.switches.host.as_ref().unwrap().address, ws.local_server);
                    ws.on_msg(
                        Msg::HostSwitchFailed {
                            attach_outcome: None,
                            seq,
                            canonical: ws.local_server.clone(),
                            host_name: "This Computer".into(),
                            error: session::HostSwitchError::Connect(ProbeError::TimedOut),
                        },
                        cx,
                    );
                    let ui = ws.startup_failure().unwrap();
                    assert_eq!(ui.title, "Could not connect to remote.invalid.");
                    assert!(ui.detail.contains("The connection was refused."));
                    assert!(ui.detail.contains("This Computer could not connect either."));
                    assert!(!ui.detail.contains("timed out"));
                    assert!(ws.switches.restore_fallback.is_none());
                })
                .unwrap();
            cx.defer(move |_| {
                assert!(notified.get(), "a failed fallback must schedule a redraw");
                drop(observer);
            });
        },
    );
}

#[::core::prelude::v1::test]
fn successful_restore_fallback_opens_this_computer_instead_of_the_panel() {
    with_test_workspace(
        module_path!(),
        "successful_restore_fallback_opens_this_computer_instead_of_the_panel",
        |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, events, _peer) = rt.block_on(async {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let (control, peer) = tokio::join!(Control::connect(&endpoint), accept_test_peer(&listener, false));
                let (ctl, events) = control.unwrap();
                (ctl, events, peer)
            });
            let runtime = workspace.read(cx).unwrap().rt.clone();
            let workspace = startup_fixture_at(cx, &runtime, "https://remote.invalid");
            workspace
                .update(cx, |ws, _, cx| {
                    ws.local_server = std::env::var("HOME").unwrap() + "/absent.sock";
                    ws.falls_back = true;
                    let err = io::Error::from(io::ErrorKind::ConnectionRefused).into();
                    ws.on_initial_failure(StartupFailure::classify(&err, Phase::Connect, original()));
                    let seq = ws.switches.restore_fallback.as_ref().unwrap().seq;
                    let attached = session::AttachedHost {
                        server: ws.local_server.clone(),
                        instance_id: None,
                        connection: ctl.connection(),
                        ctl,
                        events,
                        session_id: "local-session".into(),
                        view: json!({}),
                        sessions: Vec::new(),
                        seq: 0,
                    };
                    ws.on_msg(
                        Msg::HostSwitchReady {
                            folder_notice: None,
                            attach_outcome: None,
                            seq,
                            host_name: "This Computer".into(),
                            attached,
                            list_at: Instant::now(),
                        },
                        cx,
                    );
                })
                .unwrap();
            cx.defer(move |cx| {
                let ws = workspace.read(cx).unwrap();
                assert_eq!(ws.shown_id(), "local-session");
                assert_eq!(ws.endpoint(), ws.local_server);
                assert!(matches!(ws.status(), Link::Up));
                assert!(ws.startup_failure().is_none());
            });
        },
    );
}

#[::core::prelude::v1::test]
fn choosing_a_host_during_the_restore_fallback_shows_the_original_failure() {
    with_test_workspace(
        module_path!(),
        "choosing_a_host_during_the_restore_fallback_shows_the_original_failure",
        |template, cx| {
            let rt = template.read(cx).unwrap().rt.clone();
            let err = io::Error::from(io::ErrorKind::ConnectionRefused).into();
            let failure = StartupFailure::classify(&err, Phase::Connect, original());
            for falls_back in [false, true] {
                let workspace = startup_fixture_at(cx, &rt, "https://remote.invalid");
                workspace
                    .update(cx, |ws, window, _| {
                        ws.local_server = std::env::var("HOME").unwrap() + "/absent.sock";
                        ws.falls_back = falls_back;
                        ws.on_initial_failure(failure.clone());
                        if falls_back {
                            assert_eq!(ws.status(), &Link::Connecting, "the fallback is still preflighting");
                            assert_eq!(ws.switches.host.as_ref().unwrap().address, ws.local_server);
                        } else {
                            assert_eq!(ws.status(), &Link::StartupFailed(failure.clone()));
                        }
                        let navigation = ws.choose_switch_target();
                        assert_eq!(ws.status(), &Link::StartupFailed(failure.clone()), "falls_back={falls_back}");
                        assert!(ws.switches.restore_fallback.is_none() && ws.switches.host.is_none());
                        assert_eq!(ws.endpoint(), "https://remote.invalid");
                        assert_eq!(ws.choose_switch_target(), navigation + 1);
                        assert_eq!(ws.status(), &Link::StartupFailed(failure.clone()), "only the fallback's failure");
                        assert_eq!(ws.claim_startup_retry(), Some(original()));
                        assert_eq!(ws.status(), &Link::Connecting);
                        ws.on_initial_failure(failure.clone());
                        assert_eq!(ws.status(), &Link::StartupFailed(failure.clone()), "no second fallback");
                        window.remove_window();
                    })
                    .unwrap();
            }
        },
    );
}

#[derive(Clone, Copy)]
enum CreateReply {
    Lost { resumed: bool },
    Confirmed,
    Refused,
}

fn remembered_host_create(name: &str, reply: CreateReply) {
    with_test_workspace(module_path!(), name, move |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (remote, local) = rt.block_on(async {
            (TcpListener::bind("127.0.0.1:0").await.unwrap(), TcpListener::bind("127.0.0.1:0").await.unwrap())
        });
        let remote_address = format!("http://{}", remote.local_addr().unwrap());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let workspace = startup_fixture_at(cx, rt.handle(), &remote_address);
        workspace
            .update(cx, |ws, _, _| {
                ws.msg_tx = tx;
                ws.local_server = format!("http://{}", local.local_addr().unwrap());
                ws.falls_back = true;
                ws.start_attach(RetryTarget::Original(Opening::Restore("remembered".into())));
            })
            .unwrap();
        let failed = rt.block_on(async {
            let mut peer = accept_test_peer(&remote, false).await;
            let req = request(&mut peer, "session.bootstrap").await;
            respond(&mut peer, req, json!({"attach_all":{"sessions":[]}})).await;
            let req = request(&mut peer, "session.create").await;
            assert_eq!(req["payload"]["label"], "main");
            match reply {
                CreateReply::Lost { .. } => drop(peer),
                other => {
                    let request_to_refuse = if matches!(other, CreateReply::Confirmed) {
                        respond(&mut peer, req, json!({"session_id":"created"})).await;
                        let attach = request(&mut peer, "session.attach").await;
                        assert_eq!(attach["payload"]["session_id"], "created");
                        attach
                    } else {
                        req
                    };
                    peer.send(Message::text(
                        json!({"type":"response", "id":request_to_refuse["id"],
                            "error":{"code":"busy", "message":"fixture refusal"}})
                        .to_string(),
                    ))
                    .await
                    .unwrap();
                }
            }
            tokio::time::timeout(Duration::from_secs(4), rx.recv()).await.unwrap().unwrap()
        });
        workspace.update(cx, |ws, _, cx| ws.on_msg(failed, cx)).unwrap();
        let local_created = rt.block_on(async {
            let ((), local_created) = tokio::join!(
                async {
                    if let CreateReply::Lost { resumed } = reply {
                        let mut peer = accept_test_peer(&remote, resumed).await;
                        if resumed {
                            let read = request(&mut peer, "session.list").await;
                            respond(&mut peer, read, json!({"sessions":[{"session_id":"possible"}]})).await;
                        }
                        let closed = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap();
                        assert!(matches!(closed, Some(Ok(Message::Close(_)))));
                    }
                },
                async {
                    let Ok(mut peer) =
                        tokio::time::timeout(Duration::from_millis(400), accept_test_peer(&local, false)).await
                    else {
                        return false;
                    };
                    let req = request(&mut peer, "session.bootstrap").await;
                    respond(&mut peer, req, json!({"attach_all":{"sessions":[]}})).await;
                    request(&mut peer, "session.create").await;
                    true
                }
            );
            local_created
        });
        assert_eq!(
            local_created,
            matches!(reply, CreateReply::Refused),
            "fallback may create only after a definite refusal"
        );
        if matches!(reply, CreateReply::Refused) {
            return;
        }
        workspace
            .update(cx, |ws, window, cx| {
                assert_eq!(ws.endpoint(), remote_address);
                assert!(ws.switches.host.is_none());
                let ui = ws.startup_failure().unwrap();
                if matches!(reply, CreateReply::Confirmed) {
                    assert!(ui.detail.contains("Rex created the session."));
                    assert_eq!(ws.claim_startup_retry(), Some(RetryTarget::CreatedSession("created".into())));
                    return;
                }
                assert!(ui.title.ends_with(" did not confirm the new session."));
                assert_eq!(ui.chip, "Not confirmed");
                assert!(ui.detail.starts_with("It may have been created."));
                assert_eq!(ui.actions, [Action::ChangeHost, Action::EditHost]);
                ws.startup_failure_action(Action::ChangeHost, window, cx);
                assert!(matches!(
                    ws.palette.as_ref().unwrap().mode,
                    crate::palette::Mode::Hosts(crate::host_picker::HostVerb::Switch)
                ));
            })
            .unwrap();
    });
}
