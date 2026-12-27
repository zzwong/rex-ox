use super::*;

#[::core::prelude::v1::test]
fn ambiguous_launch_targets_refuse_before_any_session_request() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        for (query, mut rows) in [
            (
                "work",
                [
                    json!({"session_id":"session:a111", "label":"work"}),
                    json!({"session_id":"session:b222", "label":"work"}),
                ],
            ),
            (
                "1234",
                [
                    json!({"session_id":"session:a1234", "label":"work"}),
                    json!({"session_id":"session:b1234", "label":"logs"}),
                ],
            ),
        ] {
            for _ in 0..2 {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let server = async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    bootstrap_reply(&mut peer, json!(rows)).await;
                    assert_no_session_request(&mut peer).await;
                };
                let client = async {
                    let Err(failure) = attempt(&endpoint, None, named(query), None, &mut None).await else {
                        panic!("opened an ambiguous target")
                    };
                    let ui = failure.presentation("Lab", &endpoint, false);
                    assert!(ui.detail.contains("full session ID"));
                    assert!(ui.detail.len() < 200);
                };
                tokio::join!(server, client);
                rows.reverse();
            }
        }
    });
}

#[::core::prelude::v1::test]
fn quiet_restart_routes_saved_ssh_questions_without_activation() {
    saved_ssh_workspace("quiet_restart_routes_saved_ssh_questions_without_activation", |handle, app, rt| {
        handle.update(app, |ws, w, cx| open_saved_target(ws, w, cx, true)).unwrap();
        wait_for_question(handle, app, rt, true);
        assert!(app.update(|cx| cx.active_window().is_none()));
        handle.update(app, |ws, window, cx| ws.answer_ssh(false, window, cx)).unwrap();
    });
}

#[::core::prelude::v1::test]
fn quiet_restart_withdraws_a_cancelled_attach_question_before_retry() {
    saved_ssh_workspace("quiet_restart_withdraws_a_cancelled_attach_question_before_retry", |handle, app, rt| {
        handle.update(app, |ws, w, cx| open_saved_target(ws, w, cx, true)).unwrap();
        wait_for_question(handle, app, rt, true);
        handle.update(app, |ws, _, _| ws.pending_attach.as_mut().unwrap().suspend()).unwrap();
        wait_for_question(handle, app, rt, false);
        handle
            .update(app, |ws, _, _| {
                let retry = ws.pending_attach.as_ref().unwrap().target().unwrap();
                ws.start_attach(retry);
            })
            .unwrap();
        wait_for_question(handle, app, rt, true);
        assert_eq!(app.update(|cx| cx.active_window()), Some(handle.into()));
        handle.update(app, |ws, w, cx| ws.answer_ssh(false, w, cx)).unwrap();
    });
}

#[::core::prelude::v1::test]
fn quiet_restart_routes_automatic_ssh_reconnects_until_revealed() {
    use crate::workspace::tests::accept_test_stream;
    use rex_core::control::Control;
    saved_ssh_workspace("quiet_restart_routes_automatic_ssh_reconnects_until_revealed", |handle, app, rt| {
        let server = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("server.sock");
        let prompts = handle
            .update(app, |ws, _, _| {
                let (route, prompts) = crate::askpass::RestoredConnection::new(handle.window_id());
                ws.restored_ssh = Some(route);
                prompts
            })
            .unwrap();
        let (control, _events) = rt.block_on(async {
            let listener = tokio::net::UnixListener::bind(&server).unwrap();
            let connect = prompts.scope(Control::connect_as(SSH_HOST, "rex-gui"));
            let accept = async { accept_test_stream(listener.accept().await.unwrap().0, false).await };
            let (connected, peer) =
                tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(connect, accept) }).await.unwrap();
            std::fs::remove_file(server).unwrap();
            drop(peer);
            connected.unwrap()
        });
        wait_for_question(handle, app, rt, true);
        assert!(app.update(|cx| cx.active_window().is_none()));
        app.simulate_window_visibility_change(handle.into(), gpui_kit::WindowVisibility::Visible);
        handle.update(app, |ws, w, cx| ws.answer_ssh(false, w, cx)).unwrap();
        wait_for_question(handle, app, rt, true);
        assert_eq!(app.update(|cx| cx.active_window()), Some(handle.into()));
        control.close();
        wait_for_question(handle, app, rt, false);
    });
}

#[::core::prelude::v1::test]
fn restart_retry_checks_committed_hosts_before_contacting_the_peer() {
    restart_disk_change("restart_retry_checks_committed_hosts_before_contacting_the_peer", false);
}

#[::core::prelude::v1::test]
fn restart_rejects_an_attachment_after_a_committed_host_change() {
    restart_disk_change("restart_rejects_an_attachment_after_a_committed_host_change", true);
}

#[::core::prelude::v1::test]
fn restart_host_refresh_cannot_fall_back_during_attach_failure_or_retry() {
    if !crate::workspace::tests::test_workspace_child(
        module_path!(),
        "restart_host_refresh_cannot_fall_back_during_attach_failure_or_retry",
        |_, _| {},
    ) {
        return;
    }
    for phase in ["opening", "failed", "retry"] {
        let mut app = gpui_kit::TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let remote = "/lab/absent.sock";
        let handle = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), remote, window, cx));
        let changed = handle
            .update(&mut app, |ws, window, cx| {
                ws.local_server = format!("http://{}", listener.local_addr().unwrap());
                open_saved_restart(ws, window, cx);
                if phase != "opening" {
                    let pending = ws.pending_attach.as_mut().unwrap();
                    pending.suspend();
                    let retry = pending.target().unwrap();
                    ws.on_initial_failure(StartupFailure::exact(HostSwitchError::AttachFailed, retry));
                    if phase == "retry" {
                        ws.startup_failure_action(Action::Retry, window, cx);
                        assert!(ws.pending_attach.as_ref().unwrap().active_id().is_some());
                    }
                }
                let mut next = ws.settings.clone();
                match phase {
                    "opening" => next.remote_hosts.clear(),
                    "failed" => next.remote_hosts[0].script_questions_identity = Some("second".into()),
                    _ => next.remote_hosts[0].paused = true,
                }
                next
            })
            .unwrap();
        app.update(|cx| crate::settings_window::publish_host_settings(changed, None, cx));
        // An empty inventory makes any default fallback request a new shell.
        rt.block_on(async {
            if let Ok(mut peer) =
                tokio::time::timeout(Duration::from_millis(250), accept_test_peer(&listener, false)).await
            {
                bootstrap_reply(&mut peer, json!([])).await;
                assert_no_session_request(&mut peer).await;
            }
        });
        handle
            .update(&mut app, |ws, window, cx| {
                assert!(ws.switches.host.is_none());
                assert_eq!(ws.startup_failure().unwrap().actions, [Action::ChangeHost], "{phase}");
                ws.startup_failure_action(Action::Retry, window, cx);
                assert!(ws.pending_attach.as_ref().and_then(PendingAttach::active_id).is_none());
            })
            .unwrap();
    }
}

#[::core::prelude::v1::test]
fn restart_missing_session_offers_exact_retry_only_in_the_affected_window() {
    use crate::workspace::window_state::Record;
    use gpui_kit::{TestAppContext, VisualTestContext};
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let local = "/lab/server.sock";
    let other = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), local, window, cx));
    let _peer = other.update(&mut app, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
    let window = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), local, window, cx));
    let retry = window
        .update(&mut app, |ws, window, cx| {
            let target = crate::updates::restart::Target::new(
                ws.remote_control.host().unwrap(),
                "missing",
                Record::capture(ws, window, cx),
            );
            ws.start_opening(Opening::Restart(target));
            let pending = ws.pending_attach.as_mut().unwrap();
            pending.suspend();
            pending.target().unwrap()
        })
        .unwrap();
    // An unrelated first row, even one with the old ID as its label, must not win.
    let failure = rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"other", "label":"missing"}])).await;
            assert_no_session_request(&mut peer).await;
        };
        let mut outcome = None;
        let argv = ["lab".into()];
        let (result, ()) =
            tokio::join!(attempt(&endpoint, None, Progress::new(retry.clone()), Some(&argv), &mut outcome), server);
        result.err().unwrap()
    });
    assert_eq!(failure.retry, retry);
    window
        .update(&mut app, |ws, _, cx| {
            ws.on_initial_failure(*failure);
            assert_eq!(ws.startup_failure().unwrap().actions, [Action::Retry, Action::ChangeHost]);
            cx.notify();
        })
        .unwrap();
    for (handle, shown) in [(window, true), (other, false)] {
        let mut view = VisualTestContext::from_window(handle.into(), &app);
        view.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(view.debug_bounds("startup-recovery").is_some(), shown);
    }
}

#[::core::prelude::v1::test]
fn exact_openings_attach_and_confirm_only_the_selected_destination() {
    use crate::workspace::ExactOpening;
    use session::HostTarget::*;

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        for target in [
            ExactSession { id: "chosen".into(), label: "Work".into() },
            ExactTab { id: "chosen".into(), label: "Work".into(), window: "wanted".into() },
            ExactPane { id: "chosen".into(), label: "Work".into(), block: "pane".into() },
        ] {
            for found in [true, false] {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let retry = RetryTarget::Original(Opening::Exact(ExactOpening::from_target(&target).unwrap()));
                let server = async {
                    let mut peer = accept_test_peer(&listener, false).await;
                    let session_missing = !found && matches!(target, ExactSession { .. });
                    let mut rows = json!([{"session_id":"other", "label":"Other"}]);
                    if !session_missing {
                        rows.as_array_mut().unwrap().push(json!({"session_id":"chosen", "label":"Work"}));
                    } else {
                        // An empty inventory must also never lead to creation of main.
                        rows = json!([]);
                    }
                    bootstrap_reply(&mut peer, rows).await;
                    if !session_missing {
                        let attach = request(&mut peer, "session.attach").await;
                        assert_eq!(attach["payload"], json!({"session_id":"chosen"}));
                        let mut view = json!({"session_id":"chosen", "revision":1, "active_window_id":"previous",
                            "windows":[{"window_id":"previous"}]});
                        if found {
                            view["windows"].as_array_mut().unwrap().push(json!({"window_id":"wanted", "focused_block_id":"pane",
                                "layers":[{"blocks":[{"block_id":"pane", "flavor":"com.superlogical.terminal.shell"}]}]}));
                        }
                        respond(&mut peer, attach, json!({"view":view})).await;
                        match &target {
                            ExactSession { .. } => {}
                            ExactTab { .. } => {
                                let focus = request(&mut peer, "session.focus_window").await;
                                assert_eq!(focus["payload"], json!({"session_id":"chosen", "window_id":"wanted"}));
                                if found {
                                    respond(&mut peer, focus, json!({})).await;
                                } else {
                                    refuse(&mut peer, focus, "window_not_found").await;
                                }
                            }
                            ExactPane { .. } if found => {
                                let focus = request(&mut peer, "session.focus_block").await;
                                assert_eq!(focus["payload"], json!({"session_id":"chosen", "block_id":"pane"}));
                                respond(&mut peer, focus, json!({})).await;
                            }
                            ExactPane { .. } => {}
                            _ => unreachable!(),
                        }
                        if found || matches!(target, ExactTab { .. }) {
                            if found && !matches!(target, ExactSession { .. }) {
                                view["active_window_id"] = json!("wanted");
                            }
                            let confirm = request(&mut peer, "session.view").await;
                            assert_eq!(confirm["payload"], json!({"session_id":"chosen"}));
                            respond(&mut peer, confirm, view).await;
                        }
                    }
                    assert_no_session_request(&mut peer).await;
                };
                let client = async {
                    let mut outcome = None;
                    match attempt(&endpoint, None, Progress::new(retry.clone()), None, &mut outcome).await {
                        Ok((attached, warning)) => {
                            assert!(found, "a missing destination must not fall back");
                            assert!(warning.is_none());
                            assert_eq!(attached.session_id, "chosen");
                            assert_eq!(outcome, Some(AttachOutcome::Replied));
                            if !matches!(target, ExactSession { .. }) {
                                assert_eq!(attached.view["active_window_id"], "wanted");
                            }
                            attached.ctl.close();
                        }
                        Err(failure) => {
                            assert!(!found, "{target:?}: {failure:?}");
                            assert!(failure.detail.contains(match target {
                                ExactSession { .. } => "session no longer exists",
                                ExactTab { .. } => "tab has closed or moved",
                                _ => "Could not confirm selection",
                            }));
                        }
                    }
                };
                tokio::join!(server, client);
            }
        }
    });
}

#[::core::prelude::v1::test]
fn lost_exact_focus_reply_is_not_retried() {
    use crate::workspace::ExactOpening;

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = async {
            let mut peer = accept_test_peer(&listener, false).await;
            bootstrap_reply(&mut peer, json!([{"session_id":"chosen", "label":"Work"}])).await;
            let attach = request(&mut peer, "session.attach").await;
            respond(&mut peer, attach, json!({"view":{"session_id":"chosen", "revision":1}})).await;
            let _ = request(&mut peer, "session.focus_window").await;
            peer.close(None).await.unwrap();
        };
        let client = async {
            let target =
                session::HostTarget::ExactTab { id: "chosen".into(), label: "Work".into(), window: "tab".into() };
            let retry = RetryTarget::Original(Opening::Exact(ExactOpening::from_target(&target).unwrap()));
            let Err(failure) = attempt(&endpoint, None, Progress::new(retry), None, &mut None).await else {
                panic!("selection with no reply must not be installed");
            };
            assert_eq!(failure.retry, RetryTarget::Unconfirmed(Unconfirmed::ExactFocus));
            assert!(!failure.presentation("Lab", &endpoint, false).actions.contains(&Action::Retry));
        };
        tokio::join!(server, client);
        assert!(tokio::time::timeout(Duration::from_millis(100), listener.accept()).await.is_err());
    });
}

fn open_saved_restart(ws: &mut Workspace, window: &mut Window, cx: &mut gpui_kit::Context<Workspace>) {
    open_saved_target(ws, window, cx, false);
}

fn open_saved_target(ws: &mut Workspace, window: &mut Window, cx: &mut gpui_kit::Context<Workspace>, quiet: bool) {
    use crate::{
        settings::{HostIcon, RemoteHost, Settings},
        updates::restart::Target,
        workspace::window_state::Record,
    };
    let remote = ws.endpoint().to_owned();
    ws.settings = Settings::update_committed(|s| {
        s.remote_hosts = vec![RemoteHost {
            id: "alpha".into(),
            name: "Lab Alpha".into(),
            address: remote.clone(),
            icon: HostIcon::Server,
            paused: false,
            home_key: Some("lab".into()),
            allow_script_questions: false,
            script_questions_identity: None,
        }];
    })
    .unwrap();
    let host = ws.settings.remote_control_source(&ws.local_server, &remote).unwrap();
    ws.remote_control.pin_host(Some(host.clone()));
    let mut target = Target::new(&host, "s1", Record::capture(ws, window, cx));
    target.quiet = quiet;
    ws.start_opening(Opening::Restart(target));
    assert!(ws.pending_attach.as_ref().unwrap().active_id().is_some());
}

const SSH_HOST: &str = "ssh://lab@example.invalid/lab/rex.sock";

fn saved_ssh_workspace(
    name: &str,
    test: impl FnOnce(WindowHandle<Workspace>, &mut gpui_kit::TestAppContext, &tokio::runtime::Runtime),
) {
    use gpui_kit::{TestAppContext, VisualTestContext};
    use std::os::unix::fs::PermissionsExt;
    if !crate::workspace::tests::test_workspace_child(module_path!(), name, |child, home| {
        let ssh = home.join("ssh");
        std::fs::write(
            &ssh,
            r#"#!/usr/bin/python3 -I
import json, os, socket, sys
server = os.path.join(os.environ['HOME'], 'server.sock')
if os.path.exists(server):
    local = sys.argv[sys.argv.index('-L') + 1].split(':')[0]
    os.symlink(server, local)
    os.execl('/bin/sleep', 'sleep', '10')
with socket.socket(socket.AF_UNIX) as s:
    s.connect(os.environ['REX_ASKPASS_SOCKET'])
    question = dict(prompt='Lab Alpha', context=os.getenv('REX_ASKPASS_CONTEXT'))
    s.sendall((json.dumps(question) + '\n').encode())
    s.recv(128)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
        child.env("REX_SSH_COMMAND", ssh);
    }) {
        return;
    }
    let mut app = TestAppContext::single();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let questions = crate::askpass::listen(rt.handle()).unwrap();
    app.update(|cx| {
        gpui_kit::init(cx);
        crate::askpass::route(questions, cx);
    });
    let handle = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), SSH_HOST, window, cx));
    VisualTestContext::from_window(handle.into(), &app).deactivate_window();
    app.simulate_window_visibility_change(handle.into(), gpui_kit::WindowVisibility::Hidden);
    handle.update(&mut app, |ws, _, _| ws.local_server = "/lab/local.sock".into()).unwrap();
    test(handle, &mut app, &rt);
}

fn wait_for_question(
    handle: WindowHandle<Workspace>,
    app: &mut gpui_kit::TestAppContext,
    rt: &tokio::runtime::Runtime,
    expected: bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while handle.update(app, |ws, _, _| ws.ssh_ask.is_some()).unwrap() != expected {
        assert!(Instant::now() < deadline, "expected SSH question: {expected}");
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
        app.run_until_parked();
    }
}

fn restart_disk_change(name: &str, in_flight: bool) {
    use crate::settings::Settings;
    if !crate::workspace::tests::test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    for change in ["removed", "replaced", "paused"] {
        let mut app = gpui_kit::TestAppContext::single();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let remote = format!("http://{}", listener.local_addr().unwrap());
        let handle = app.add_window(|window, cx| test_workspace_root_at(rt.handle(), &remote, window, cx));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        handle
            .update(&mut app, |ws, window, cx| {
                ws.local_server = "/lab/unavailable.sock".into();
                ws.msg_tx = tx;
                open_saved_restart(ws, window, cx);
                if !in_flight {
                    let pending = ws.pending_attach.as_mut().unwrap();
                    pending.suspend();
                    let retry = pending.target().unwrap();
                    ws.on_initial_failure(StartupFailure::exact(HostSwitchError::AttachFailed, retry));
                    assert!(ws.startup_failure().unwrap().actions.contains(&Action::Retry));
                }
            })
            .unwrap();
        let commit_change = || {
            // Another process saves the profile without broadcasting to this window.
            if change == "paused" {
                Settings::update_committed(|s| s.remote_hosts[0].paused = true).unwrap();
            } else {
                let original = Settings::load().remote_hosts.remove(0);
                Settings::update_committed(|s| s.remote_hosts.clear()).unwrap();
                if change == "replaced" {
                    let saved = Settings::update_committed(|s| s.remote_hosts.push(original.clone())).unwrap();
                    assert_ne!(saved.remote_hosts[0].script_questions_identity, original.script_questions_identity);
                }
            }
        };
        if in_flight {
            let (msg, _peer) = rt.block_on(async {
                let mut peer = accept_test_peer(&listener, false).await;
                bootstrap_reply(&mut peer, json!([{"session_id":"s1"}])).await;
                let attach = request(&mut peer, "session.attach").await;
                assert_eq!(attach["payload"]["session_id"], "s1");
                commit_change();
                let view =
                    json!({"session_id":"s1", "revision":1,"active_window_id":"w1","windows":[{"window_id":"w1"}]});
                respond(&mut peer, attach, json!({"view":view})).await;
                let confirm = request(&mut peer, "session.view").await;
                respond(&mut peer, confirm, view).await;
                (rx.recv().await.unwrap(), peer)
            });
            assert!(matches!(msg, Msg::Attached { .. }));
            handle.update(&mut app, |ws, _, cx| ws.on_msg(msg, cx)).unwrap();
        } else {
            commit_change();
            handle.update(&mut app, |ws, window, cx| ws.startup_failure_action(Action::Retry, window, cx)).unwrap();
            rt.block_on(async {
                assert!(tokio::time::timeout(Duration::from_millis(150), listener.accept()).await.is_err(), "{change}");
            });
        }
        handle
            .update(&mut app, |ws, _, _| {
                assert!(ws.installed_control().is_none(), "{change}");
                assert_eq!(ws.startup_failure().unwrap().actions, [Action::ChangeHost], "{change}");
                assert!(ws.pending_attach.as_ref().and_then(PendingAttach::active_id).is_none());
            })
            .unwrap();
    }
}
