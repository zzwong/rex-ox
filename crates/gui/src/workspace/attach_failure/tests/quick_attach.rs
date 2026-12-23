use super::*;

#[::core::prelude::v1::test]
fn quick_create_denied_attach_retries_only_the_confirmed_id() {
    with_test_workspace(module_path!(), "quick_create_denied_attach_retries_only_the_confirmed_id", |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (workspace, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        let failed = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"other","label":"main"}])).await;
            let create = request(&mut peer, "session.create").await;
            assert_eq!(create["payload"]["label"], "quick-terminal");
            respond(&mut peer, create, json!({"session_id":"made"})).await;
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "made");
            refuse(&mut peer, attach, "busy").await;
            rx.recv().await.unwrap()
        });
        assert!(quick_session::load_target(&endpoint).unwrap().attached().is_none());
        workspace
            .update(cx, |ws, window, cx| {
                ws.on_msg(failed, cx);
                let ui = ws.startup_failure().unwrap();
                assert!(!ui.actions.contains(&Action::ChangeHost));
                assert!(ui.actions.contains(&Action::Retry));
                ws.startup_failure_action(Action::Retry, window, cx);
            })
            .unwrap();
        let denied = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"made","label":"quick-terminal"}])).await;
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "made");
            refuse(&mut peer, attach, "busy").await;
            rx.recv().await.unwrap()
        });
        workspace
            .update(cx, |ws, window, cx| {
                ws.on_msg(denied, cx);
                window.remove_window();
            })
            .unwrap();
        let (workspace, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        let (attached, _peer) = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(
                &mut peer,
                json!([{"session_id":"other","label":"quick-terminal"},{"session_id":"made","label":"renamed"}]),
            )
            .await;
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "made");
            respond(&mut peer, attach, json!({"view":{}})).await;
            (rx.recv().await.unwrap(), peer)
        });
        workspace
            .update(cx, |ws, _, cx| {
                ws.on_msg(attached, cx);
                assert_eq!(ws.shown_id(), "made");
            })
            .unwrap();
        assert_eq!(quick_session::load_target(&endpoint).unwrap().attached(), Some(("made", None)));
    });
}

#[::core::prelude::v1::test]
fn quick_confirmed_id_save_retries_after_file_sync_failure() {
    quick_retry_save("quick_confirmed_id_save_retries_after_file_sync_failure", false);
}

#[::core::prelude::v1::test]
fn quick_confirmed_id_save_retries_after_directory_sync_failure() {
    quick_retry_save("quick_confirmed_id_save_retries_after_directory_sync_failure", true);
}

#[::core::prelude::v1::test]
fn quick_pending_id_retires_on_session_not_found() {
    quick_destroyed_before_attach("quick_pending_id_retires_on_session_not_found", true);
}

#[::core::prelude::v1::test]
fn quick_pending_id_retires_when_missing_from_inventory() {
    quick_destroyed_before_attach("quick_pending_id_retires_when_missing_from_inventory", false);
}

#[::core::prelude::v1::test]
fn quick_old_retry_cannot_replace_another_windows_unanswered_create() {
    with_test_workspace(module_path!(), "quick_old_retry_cannot_replace_another_windows_unanswered_create", |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (a, mut first) = quick_workspace(cx, rt.handle(), &endpoint);
        let failed = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"old","label":"quick-terminal"}])).await;
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "old");
            refuse(&mut peer, attach, "busy").await;
            first.recv().await.unwrap()
        });
        a.update(cx, |ws, _, cx| ws.on_msg(failed, cx)).unwrap();

        let (b, mut second) = quick_workspace(cx, rt.handle(), &endpoint);
        let lost = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"old","label":"renamed"}])).await;
            request(&mut peer, "session.create").await;
            drop(peer);
            let lost = second.recv().await.unwrap();
            let mut resumed = accept_test_peer(&listener, true).await;
            let list = request(&mut resumed, "session.list").await;
            respond(&mut resumed, list, json!({"sessions":[]})).await;
            assert_no_session_request(&mut resumed).await;
            lost
        });
        b.update(cx, |ws, _, cx| ws.on_msg(lost, cx)).unwrap();
        assert!(quick_session::load_target(&endpoint).unwrap().unresolved());
        a.update(cx, |ws, window, cx| ws.startup_failure_action(Action::Retry, window, cx)).unwrap();
        let stale = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"old","label":"renamed"}])).await;
            assert_no_session_request(&mut peer).await;
            first.recv().await.unwrap()
        });
        a.update(cx, |ws, _, cx| {
            ws.on_msg(stale, cx);
            assert!(!ws.startup_failure().unwrap().actions.contains(&Action::Retry));
        })
        .unwrap();
        quick_session::forget_if_current(&endpoint, "old").unwrap();
        assert!(quick_session::load_target(&endpoint).unwrap().choose_target(&[]).is_err());
    });
}

fn quick_retry_save(name: &str, directory: bool) {
    with_test_workspace(module_path!(), name, move |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (workspace, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        let failed = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([])).await;
            let create = request(&mut peer, "session.create").await;
            quick_session::FAIL_SYNC_DIRECTORY.set(Some(directory));
            respond(&mut peer, create, json!({"session_id":"made"})).await;
            assert_no_session_request(&mut peer).await;
            quick_session::FAIL_SYNC_DIRECTORY.set(None);
            rx.recv().await.unwrap()
        });
        workspace
            .update(cx, |ws, window, cx| {
                ws.on_msg(failed, cx);
                let ui = ws.startup_failure().unwrap();
                assert!(ui.detail.contains("could not save"), "{}", ui.detail);
                assert!(ui.actions.contains(&Action::Retry));
                ws.startup_failure_action(Action::Retry, window, cx);
            })
            .unwrap();
        rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(
                &mut peer,
                json!([{"session_id":"other","label":"quick-terminal"},{"session_id":"made","label":"renamed"}]),
            )
            .await;
            let attach = request(&mut peer, "session.attach").await;
            assert_eq!(attach["payload"]["session_id"], "made");
            refuse(&mut peer, attach, "busy").await;
            rx.recv().await.unwrap();
        });
        let target = quick_session::load_target(&endpoint).unwrap();
        assert!(target.attached().is_none());
        let rows = [SessionEntry { id: "made".into(), label: "renamed".into() }];
        assert_eq!(target.choose_target(&rows).unwrap(), InitialSession::Attach("made"));
    });
}

fn quick_destroyed_before_attach(name: &str, missing_at_attach: bool) {
    with_test_workspace(module_path!(), name, move |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (workspace, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        let failed = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([])).await;
            let create = request(&mut peer, "session.create").await;
            respond(&mut peer, create, json!({"session_id":"made"})).await;
            let attach = request(&mut peer, "session.attach").await;
            refuse(&mut peer, attach, if missing_at_attach { "session_not_found" } else { "busy" }).await;
            rx.recv().await.unwrap()
        });
        workspace
            .update(cx, |ws, window, cx| {
                ws.on_msg(failed, cx);
                if !missing_at_attach {
                    ws.startup_failure_action(Action::Retry, window, cx);
                }
            })
            .unwrap();
        if !missing_at_attach {
            let missing = rt.block_on(async {
                let mut peer = accept_test_peer(&listener, false).await;
                bootstrap_reply(&mut peer, json!([])).await;
                assert_no_session_request(&mut peer).await;
                rx.recv().await.unwrap()
            });
            workspace.update(cx, |ws, _, cx| ws.on_msg(missing, cx)).unwrap();
        }
        workspace
            .update(cx, |ws, window, _| {
                assert!(!ws.startup_failure().unwrap().actions.contains(&Action::Retry));
                window.remove_window();
            })
            .unwrap();
        let (_new, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([])).await;
            let create = request(&mut peer, "session.create").await;
            refuse(&mut peer, create, "busy").await;
            rx.recv().await.unwrap();
        });
    });
}
