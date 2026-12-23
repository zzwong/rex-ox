use super::*;

#[tokio::test]
async fn new_window_uses_the_default_folder_but_startup_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().to_str().unwrap();
    for opening in [Opening::NewSession(Box::default()), Opening::Pick(None)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let expected = matches!(opening, Opening::NewSession(_)).then_some(folder);
        let server = async {
            let mut peer = accept_test_peer(&listener, false).await;
            let req = request(&mut peer, "session.bootstrap").await;
            respond(&mut peer, req, json!({"attach_all":{"sessions":[]}})).await;
            let req = request(&mut peer, "session.create").await;
            assert_eq!(req["payload"]["initial_windows"][0]["layout"]["block"]["options"]["cwd"].as_str(), expected);
            respond(&mut peer, req, json!({"session_id":"new"})).await;
            let req = request(&mut peer, "session.attach").await;
            respond(&mut peer, req, json!({"view":{}})).await;
            peer
        };
        let client = async {
            let target = Progress::new(RetryTarget::Original(opening));
            let shell = StartupShell { folder: Some(folder), ..StartupShell::default() };
            let (attachment, notice) =
                attempt_with_shell(&endpoint, None, target, WorkspaceRole::Normal, shell, &mut None).await.unwrap();
            assert_eq!(attachment.session_id, "new");
            assert!(notice.is_none());
            attachment.ctl.close();
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            tokio::join!(server, client);
        })
        .await
        .unwrap();
    }
}

#[::core::prelude::v1::test]
fn a_launch_sends_its_command_folder_and_title_with_the_first_terminal() {
    use crate::launch_request::Shell;

    let startup = vec!["/bin/zsh".to_owned(), "-l".to_owned()];
    let command = vec!["sh".to_owned(), "-c".to_owned(), "echo ready; exec sleep 600".to_owned()];
    let default_dir = tempfile::tempdir().unwrap();
    let default_folder = default_dir.path().to_str().unwrap();
    let cases = [
        // -e replaces Startup command and starts in the folder it was given.
        (
            Shell {
                command: Some(command.clone()),
                cwd: Some("/lab/alpha".into()),
                launched: true,
                ..Shell::default()
            },
            Some(json!(command)),
            Some("/lab/alpha"),
            None,
        ),
        (
            Shell {
                command: Some(command.clone()),
                hold: true,
                launched: true,
                cwd: Some("/lab/alpha".into()),
                ..Shell::default()
            },
            Some(json!(command)),
            Some("/lab/alpha"),
            None,
        ),
        // --dir alone keeps Startup command, as any new terminal does.
        (Shell { cwd: Some("/lab/beta".into()), ..Shell::default() }, Some(json!(startup)), Some("/lab/beta"), None),
        // Without --dir, Default folder applies as for any new window.
        (
            Shell { label: Some("Lab Gamma".into()), ..Shell::default() },
            Some(json!(startup)),
            Some(default_folder),
            Some("Lab Gamma"),
        ),
    ];
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        for (shell, argv, cwd, label) in cases {
            let exit = shell.hold.then(|| json!({"on_completion": false}));
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = async {
                let mut peer = accept_test_peer(&listener, false).await;
                let req = request(&mut peer, "session.bootstrap").await;
                respond(&mut peer, req, json!({"attach_all":{"sessions":[{"session_id":"old","label":"main"}]}})).await;
                let req = request(&mut peer, "session.create").await;
                let payload = &req["payload"];
                let options = &payload["initial_windows"][0]["layout"]["block"]["options"];
                assert_eq!(options.get("command"), argv.as_ref());
                assert_eq!(options.get("exit"), exit.as_ref());
                assert_eq!(options.get("cwd").and_then(Value::as_str), cwd);
                assert_eq!(payload.get("label").and_then(Value::as_str), label);
                respond(&mut peer, req, json!({"session_id":"new"})).await;
                let req = request(&mut peer, "session.attach").await;
                respond(&mut peer, req, json!({"view":{}})).await;
                peer
            };
            let client = async {
                let target = Progress::new(RetryTarget::Original(Opening::NewSession(Box::new(shell))));
                let shell = StartupShell { argv: Some(&startup), folder: Some(default_folder) };
                let (attachment, notice) =
                    attempt_with_shell(&endpoint, None, target, WorkspaceRole::Normal, shell, &mut None).await.unwrap();
                assert!(notice.is_none());
                assert_eq!(attachment.session_id, "new");
                attachment.ctl.close();
            };
            tokio::time::timeout(Duration::from_secs(8), async {
                tokio::join!(server, client);
            })
            .await
            .unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn create_reply_without_a_usable_id_suppresses_startup_retry() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        for reply in [json!({}), json!({"session_id":"  "})] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = async {
                let mut peer = accept_test_peer(&listener, false).await;
                let req = request(&mut peer, "session.bootstrap").await;
                respond(&mut peer, req, json!({"attach_all":{"sessions":[]}})).await;
                let req = request(&mut peer, "session.create").await;
                respond(&mut peer, req, reply).await;
                let req = request(&mut peer, "session.list").await;
                respond(&mut peer, req, json!({"sessions":[{"session_id":"possible"}]})).await;
                let closed = tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap();
                assert!(matches!(closed, Some(Ok(Message::Close(_)))));
            };
            let client = async {
                let target = Progress::new(RetryTarget::Original(Opening::NewSession(Box::default())));
                let Err(failure) = attempt(&endpoint, None, target, None, &mut None).await else {
                    panic!("create was confirmed")
                };
                assert_eq!(failure.retry, RetryTarget::Unconfirmed(Unconfirmed::Create));
                assert!(!failure.presentation("Lab", &endpoint, false).actions.contains(&Action::Retry));
            };
            tokio::time::timeout(Duration::from_secs(8), async {
                tokio::join!(server, client);
            })
            .await
            .unwrap();
        }
    });
}

#[::core::prelude::v1::test]
fn retry_attaches_exact_created_session_even_when_the_list_disagrees() {
    assert_retry_keeps_exact_target(true);
}

#[::core::prelude::v1::test]
fn retry_attaches_exact_selected_session_even_when_the_list_disagrees() {
    assert_retry_keeps_exact_target(false);
}

#[::core::prelude::v1::test]
fn quick_offline_startup_does_not_fall_back_to_this_computer() {
    with_test_workspace(module_path!(), "quick_offline_startup_does_not_fall_back_to_this_computer", |_, cx| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let local = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let missing = crate::last_session::state_dir().unwrap().join("missing.sock");
        let workspace = startup_fixture_at(cx, rt.handle(), missing.to_str().unwrap());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        workspace
            .update(cx, |ws, _, _| {
                ws.msg_tx = tx;
                ws.local_server = format!("http://{}", local.local_addr().unwrap());
                ws.start_opening(Opening::QuickTerminal);
                ws.falls_back = true;
            })
            .unwrap();
        let failure =
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(4), rx.recv()).await.unwrap().unwrap() });
        workspace
            .update(cx, |ws, _, cx| {
                ws.on_msg(failure, cx);
                let ui = ws.startup_failure().unwrap();
                assert!(ui.actions.contains(&Action::Retry));
                assert!(!ui.actions.contains(&Action::ChangeHost));
                assert!(!ui.detail.contains("Switch Host"));
                assert!(ws.switches.host.is_none());
            })
            .unwrap();
        assert!(rt.block_on(async { tokio::time::timeout(Duration::from_millis(100), local.accept()).await }).is_err());
    });
}

fn assert_retry_keeps_exact_target(create: bool) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = async {
            let mut peer = accept_test_peer(&listener, false).await;
            let req = request(&mut peer, "session.bootstrap").await;
            if create {
                respond(&mut peer, req, json!({"attach_all":{"sessions":[]}})).await;
                let req = request(&mut peer, "session.create").await;
                respond(&mut peer, req, json!({"session_id":"confirmed"})).await;
            } else {
                respond(&mut peer, req, json!({"attach_all":{"sessions":[{"session_id":"confirmed"}]}})).await;
            }
            let req = request(&mut peer, "session.attach").await;
            assert_eq!(req["payload"]["session_id"], "confirmed");
            peer.send(Message::text(json!({"type":"response", "id":req["id"], "seq":0, "error":{"code":"busy", "message":"raw server frame"}}).to_string())).await.unwrap();
            let mut retry = accept_test_peer(&listener, false).await;
            let req = request(&mut retry, "session.bootstrap").await;
            respond(&mut retry, req, json!({"attach_all":{"sessions":[{"session_id":"substitute"}]}})).await;
            let req = request(&mut retry, "session.attach").await;
            assert_eq!(req["payload"]["session_id"], "confirmed");
            respond(&mut retry, req, json!({"view":{}})).await;
            // Keep the socket open until the attempt receives the final reply.
            retry
        };
        let client = async {
            let opening = if create { Opening::NewSession(Box::default()) } else { Opening::Restore("confirmed".into()) };
            let first = Progress::new(RetryTarget::Original(opening));
            let Err(failure) = attempt(&endpoint, None, first, None, &mut None).await else { panic!("first attach did not fail") };
            let expected = if create {
                RetryTarget::CreatedSession("confirmed".into())
            } else {
                RetryTarget::ExactSession("confirmed".into())
            };
            assert_eq!(failure.retry, expected);
            assert!(!failure.detail.contains("raw server frame"));
            let (attached, _) = attempt(&endpoint, None, Progress::new(failure.retry), None, &mut None).await.unwrap();
            assert_eq!(attached.session_id, "confirmed");
            attached.ctl.close();
        };
        tokio::time::timeout(Duration::from_secs(8), async { tokio::join!(server, client); }).await.unwrap();
    });
}
