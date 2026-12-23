use super::*;

#[::core::prelude::v1::test]
fn quick_lost_create_reopens_read_only() {
    uncertain_quick_create("quick_lost_create_reopens_read_only", false);
}

#[::core::prelude::v1::test]
fn quick_close_before_create_reply_reopens_read_only() {
    uncertain_quick_create("quick_close_before_create_reply_reopens_read_only", true);
}

#[::core::prelude::v1::test]
fn quick_array_state_is_not_an_empty_profile() {
    quick_storage_failure("quick_array_state_is_not_an_empty_profile", Some("[{}]".into()), None);
}

#[::core::prelude::v1::test]
fn quick_duplicate_endpoint_cannot_hide_a_pending_create() {
    let key = "a".repeat(64);
    let duplicate = format!(
        r#"{{"hosts":{{"{key}":{{"generation":1,"record":{{"state":"pending","session_id":null}}}},"{key}":{{"generation":2,"record":{{"state":"vacant"}}}}}}}}"#
    );
    quick_storage_failure("quick_duplicate_endpoint_cannot_hide_a_pending_create", Some(duplicate), None);
}

#[::core::prelude::v1::test]
fn quick_array_entry_is_not_a_vacant_record() {
    let key = "a".repeat(64);
    let bad = format!(r#"{{"hosts":{{"{key}":[1,{{"state":"vacant"}}]}}}}"#);
    quick_storage_failure("quick_array_entry_is_not_a_vacant_record", Some(bad), None);
}

#[::core::prelude::v1::test]
fn quick_array_record_is_not_vacant() {
    let bad = json!({"hosts": {("a".repeat(64)): {"generation": 1, "record": ["vacant"]}}});
    quick_storage_failure("quick_array_record_is_not_vacant", Some(bad.to_string()), None);
}

#[::core::prelude::v1::test]
fn quick_vacant_record_cannot_hide_a_session_id() {
    let key = "a".repeat(64);
    let bad =
        format!(r#"{{"hosts":{{"{key}":{{"generation":1,"record":{{"state":"vacant","session_id":"made"}}}}}}}}"#);
    quick_storage_failure("quick_vacant_record_cannot_hide_a_session_id", Some(bad), None);
}

#[::core::prelude::v1::test]
fn quick_failed_marker_file_sync_prevents_create() {
    quick_storage_failure("quick_failed_marker_file_sync_prevents_create", None, Some(false));
}

#[::core::prelude::v1::test]
fn quick_failed_marker_directory_sync_prevents_create() {
    quick_storage_failure("quick_failed_marker_directory_sync_prevents_create", None, Some(true));
}

#[::core::prelude::v1::test]
fn quick_refusal_clears_the_marker_but_failed_storage_sends_nothing() {
    with_test_workspace(module_path!(), "quick_refusal_clears_the_marker_but_failed_storage_sends_nothing", |_, _| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            for writable in [true, false] {
                let server = async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    if !writable {
                        let lock = crate::last_session::state_dir().unwrap().join("quick-terminal.lock");
                        std::fs::remove_file(&lock).unwrap();
                        std::fs::create_dir(lock).unwrap();
                    }
                    bootstrap_reply(&mut peer, json!([{"session_id":"other","label":"main"}])).await;
                    if writable {
                        let create = request(&mut peer, "session.create").await;
                        let options = &create["payload"]["initial_windows"][0]["layout"]["block"]["options"];
                        assert!(options.get("command").is_none() && options.get("cwd").is_none());
                        refuse(&mut peer, create, "busy").await;
                    }
                    assert_no_session_request(&mut peer).await;
                };
                let client = async {
                    let progress = Progress::new(RetryTarget::Original(Opening::QuickTerminal));
                    let shell = StartupShell { argv: Some(&["override".into()]), folder: Some("/lab") };
                    assert!(
                        attempt_with_shell(&endpoint, None, progress, WorkspaceRole::Quick, shell, &mut None)
                            .await
                            .is_err()
                    );
                };
                tokio::time::timeout(Duration::from_secs(8), async {
                    tokio::join!(server, client);
                })
                .await
                .unwrap();
                assert!(!quick_session::load_target(&endpoint).unwrap().unresolved());
            }
        });
    });
}

fn uncertain_quick_create(name: &str, close: bool) {
    with_test_workspace(module_path!(), name, move |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (workspace, mut rx) = quick_workspace(cx, rt.handle(), &endpoint);
        let mut peer = rt.block_on(async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"other","label":"main"}])).await;
            let create = request(&mut peer, "session.create").await;
            assert_eq!(create["payload"]["label"], "quick-terminal");
            peer
        });
        if close {
            workspace.update(cx, |_, window, _| window.remove_window()).unwrap();
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(4), rx.recv()).await.unwrap() });
        } else {
            drop(peer);
            let failed =
                rt.block_on(async { tokio::time::timeout(Duration::from_secs(4), rx.recv()).await.unwrap().unwrap() });
            workspace
                .update(cx, |ws, window, cx| {
                    ws.on_msg(failed, cx);
                    let ui = ws.startup_failure().unwrap();
                    assert!(!ui.actions.contains(&Action::Retry));
                    assert!(!ui.tooltip().contains("Change Host"));
                    window.remove_window();
                })
                .unwrap();
            peer = rt.block_on(accept_test_peer(&listener, true));
            rt.block_on(async {
                let list = request(&mut peer, "session.list").await;
                respond(&mut peer, list, json!({"sessions":[]})).await;
                assert_no_session_request(&mut peer).await;
            });
        }
        assert!(quick_session::load_target(&endpoint).unwrap().unresolved());
        rt.block_on(async {
            for rows in [
                json!([]),
                json!([{"session_id":"a","label":"quick-terminal"},{"session_id":"b","label":"quick-terminal"}]),
                json!([{"session_id":"other","label":"main"},{"session_id":"a","label":"quick-terminal"}]),
            ] {
                let unique = rows[0]["label"] == "main";
                let server = async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    bootstrap_reply(&mut peer, rows).await;
                    if unique {
                        let attach = request(&mut peer, "session.attach").await;
                        assert_eq!(attach["payload"]["session_id"], "a");
                        respond(&mut peer, attach, json!({"view":{}})).await;
                    } else {
                        assert_no_session_request(&mut peer).await;
                    }
                    peer
                };
                let client = async {
                    let progress = Progress::new(RetryTarget::Original(Opening::QuickTerminal));
                    let result = attempt_with_shell(
                        &endpoint,
                        None,
                        progress,
                        WorkspaceRole::Quick,
                        StartupShell::default(),
                        &mut None,
                    )
                    .await;
                    assert_eq!(result.is_ok(), unique);
                    if let Err(failure) = result {
                        let ui = failure.presentation_for("Lab", &endpoint, false, WorkspaceRole::Quick);
                        assert!(!ui.actions.contains(&Action::Retry));
                        assert!(ui.detail.contains("exactly one"));
                    }
                };
                tokio::time::timeout(Duration::from_secs(8), async {
                    tokio::join!(server, client);
                })
                .await
                .unwrap();
            }
        });
        // A reply still waiting in the window queue is not attachment evidence.
        assert!(quick_session::load_target(&endpoint).unwrap().unresolved());
    });
}

fn quick_storage_failure(name: &str, malformed: Option<String>, fail_directory_sync: Option<bool>) {
    with_test_workspace(module_path!(), name, move |_, _| {
        let path = crate::last_session::state_dir().unwrap().join("quick-terminal.json");
        if let Some(bytes) = &malformed {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
        }
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = async {
                let mut peer = accept_test_peer(&listener, false).await;
                if malformed.is_none() {
                    bootstrap_reply(&mut peer, json!([])).await;
                }
                assert_no_session_request(&mut peer).await;
            };
            let client = async {
                quick_session::FAIL_SYNC_DIRECTORY.set(fail_directory_sync);
                let progress = Progress::new(RetryTarget::Original(Opening::QuickTerminal));
                let result = attempt_with_shell(
                    &endpoint,
                    None,
                    progress,
                    WorkspaceRole::Quick,
                    StartupShell::default(),
                    &mut None,
                )
                .await;
                quick_session::FAIL_SYNC_DIRECTORY.set(None);
                assert!(result.is_err());
            };
            tokio::time::timeout(Duration::from_secs(8), async {
                tokio::join!(server, client);
            })
            .await
            .unwrap();
            if let Some(bytes) = &malformed {
                assert_eq!(&std::fs::read_to_string(&path).unwrap(), bytes);
            } else if fail_directory_sync == Some(true) {
                assert!(quick_session::load_target(&endpoint).unwrap().unresolved());
            } else {
                assert!(!path.exists());
            }
        });
    });
}
