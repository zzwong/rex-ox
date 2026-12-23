use super::*;
use attach_failure::{PendingAttach, RetryTarget, StartupFailure, Unconfirmed};
use session::HostTarget;

mod stage_chip;

fn exact_targets() -> [HostTarget; 3] {
    [
        HostTarget::ExactSession { id: "other".into(), label: "Work".into() },
        HostTarget::ExactTab { id: "fixture".into(), label: "Lab".into(), window: "wanted".into() },
        HostTarget::ExactPane { id: "fixture".into(), label: "Lab".into(), block: "pane".into() },
    ]
}

fn pick(ws: &mut Workspace, target: HostTarget, window: &mut Window, cx: &mut Context<Workspace>) {
    ws.switch_host_to(ws.endpoint().to_owned(), "Lab".into(), target, window, cx);
}

#[::core::prelude::v1::test]
fn disconnected_exact_choice_overrides_suspended_work_and_survives_deferred_reopen() {
    with_test_workspace(
        module_path!(),
        "disconnected_exact_choice_overrides_suspended_work_and_survives_deferred_reopen",
        |template, app| {
            let rt = template.read(app).unwrap().rt.clone();
            let sockets = crate::test_socket::private_tempdir_in(std::path::Path::new("/var/tmp"));
            for (index, target) in exact_targets().into_iter().enumerate() {
                let target_opening = Opening::Exact(ExactOpening::from_target(&target).unwrap());
                for (case, suspended) in [
                    None,
                    Some(Opening::Pick(None)),
                    Some(Opening::NewSession(Box::default())),
                    Some(Opening::Transferred { id: "moved".into(), tab: "tab".into(), name: "work".into() }),
                ]
                .into_iter()
                .enumerate()
                {
                    let endpoint = sockets.path().join(format!("server-{index}-{case}.sock"));
                    let endpoint = endpoint.to_str().unwrap();
                    let workspace = app
                        .open_window_sync(WindowOptions::default(), |window, cx| {
                            cx.new(|cx| test_workspace_root_at(&rt, endpoint, window, cx))
                        })
                        .unwrap();
                    workspace
                        .update(app, |ws, window, cx| {
                            if let Some(opening) = suspended.clone() {
                                ws.first_run = true;
                                ws.start_attach(RetryTarget::Original(opening));
                                ws.pending_attach.as_mut().unwrap().suspend();
                            }
                            assert!(crate::host_link::disconnect(endpoint));
                            ws.control_state.disconnect_here("Lab".into(), Some("held".into()));
                            pick(ws, target.clone(), window, cx);
                            assert!(matches!(ws.status(), Link::Connecting));
                            if suspended.is_some() {
                                assert!(!ws.first_run, "the walkthrough must not replace the explicit destination");
                            }
                            if suspended.is_none() {
                                assert!(ws.pending_attach.is_none(), "replacement has not run yet");
                                let [_, _, latest] = exact_targets();
                                pick(ws, latest, window, cx);
                            }
                        })
                        .unwrap();
                    workspace
                        .update(app, |ws, window, _| {
                            assert_eq!(ws.endpoint(), endpoint);
                            assert!(!crate::host_link::is_disconnected(endpoint));
                            let pending = ws.pending_attach.as_ref().unwrap();
                            assert_eq!(pending.target(), Some(RetryTarget::Original(target_opening.clone())));
                            let attempt = pending.active_id().unwrap();
                            assert!(!pending.transferred);
                            if suspended.is_none() {
                                let [_, _, latest] = exact_targets();
                                assert_eq!(
                                    ws.switches.take_startup_exact(Some(attempt)),
                                    ExactOpening::from_target(&latest)
                                );
                            }
                            window.remove_window();
                        })
                        .unwrap();
                }
            }
        },
    );
}

#[derive(Clone, Copy, Debug)]
enum StartupEnd {
    Accept,
    AlreadyLanded,
    Fail,
    Pause,
    Supersede,
}

fn failed_startup(id: u64) -> Msg {
    Msg::Failed { id, failure: StartupFailure::unconfirmed(Unconfirmed::Create), attach_outcome: None }
}

fn test_attachment(id: u64, ctl: Control, events: mpsc::UnboundedReceiver<control::Event>, landed: bool) -> Msg {
    let view = json!({"session_id":"fixture", "revision":1,
        "active_window_id": if landed { "wanted" } else { "previous" },
        "windows":[{"window_id":"previous"},{"window_id":"wanted", "focused_block_id":"pane",
            "layers":[{"blocks":[{"block_id":"pane", "flavor":"fixture"}]}]}]});
    Msg::Attached {
        id,
        attachment: Attachment {
            quick: None,
            connection: ctl.connection(),
            ctl,
            events,
            session_id: "fixture".into(),
            view,
            sessions: vec![],
            seq: 0,
            list_at: Instant::now(),
            instance_id: None,
        },
        notice: None,
        attach_outcome: None,
    }
}

#[::core::prelude::v1::test]
fn connecting_choice_dispatches_once_only_after_its_current_attach() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    with_test_workspace(
        module_path!(),
        "connecting_choice_dispatches_once_only_after_its_current_attach",
        |template, app| {
            let startup_rt = template.read(app).unwrap().rt.clone();
            let sockets = crate::test_socket::private_tempdir_in(std::path::Path::new("/var/tmp"));
            for (index, (end, target, expected)) in [
                (StartupEnd::Accept, 0, Some(("session.attach", json!({"session_id":"other"})))),
                (
                    StartupEnd::Accept,
                    1,
                    Some(("session.focus_window", json!({"session_id":"fixture", "window_id":"wanted"}))),
                ),
                (
                    StartupEnd::Accept,
                    2,
                    Some(("session.focus_block", json!({"session_id":"fixture", "block_id":"pane"}))),
                ),
                (StartupEnd::AlreadyLanded, 1, None),
                (StartupEnd::AlreadyLanded, 2, None),
                (StartupEnd::Fail, 2, None),
                (StartupEnd::Pause, 2, None),
                (StartupEnd::Supersede, 2, None),
            ]
            .into_iter()
            .enumerate()
            {
                let endpoint = sockets.path().join(format!("server-{index}.sock"));
                let endpoint = endpoint.to_str().unwrap();
                let workspace = app
                    .open_window_sync(WindowOptions::default(), |window, cx| {
                        cx.new(|cx| test_workspace_root_at(&startup_rt, endpoint, window, cx))
                    })
                    .unwrap();
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, events, mut peer) = rt.block_on(test_control_peer());
                let (stale_ctl, stale_events, _stale_peer) = rt.block_on(test_control_peer());
                workspace
                    .update(app, |ws, window, cx| {
                        ws.local_server = endpoint.to_owned();
                        ws.start_attach(RetryTarget::Original(Opening::Pick(None)));
                        ws.rt = rt.handle().clone();
                        let id = ws.pending_attach.as_ref().and_then(PendingAttach::active_id).unwrap();
                        pick(ws, exact_targets()[(target + 1) % 3].clone(), window, cx);
                        pick(ws, exact_targets()[target].clone(), window, cx);
                        assert!(ws.switches.next.is_none());
                        ws.on_msg(failed_startup(0), cx);
                        ws.on_msg(test_attachment(0, stale_ctl, stale_events, false), cx);
                        assert!(ws.installed_control().is_none());
                        assert!(matches!(ws.status(), Link::Connecting));
                        match end {
                            StartupEnd::Fail => ws.on_msg(failed_startup(id), cx),
                            StartupEnd::Pause => ws.pause_active_connection("Lab".into(), window, cx),
                            StartupEnd::Supersede => {
                                ws.choose_switch_target();
                            }
                            _ => {}
                        }
                        let accepted = !matches!(end, StartupEnd::Fail | StartupEnd::Pause);
                        ws.on_msg(test_attachment(id, ctl, events, matches!(end, StartupEnd::AlreadyLanded)), cx);
                        assert_eq!(ws.installed_control().is_some(), accepted);
                        assert!(ws.switches.take_startup_exact(Some(id)).is_none(), "{end:?}");
                    })
                    .unwrap();
                let actual = rt.block_on(async {
                    let mut calls = Vec::new();
                    let _ = tokio::time::timeout(Duration::from_millis(200), async {
                        while let Some(Ok(message)) = peer.next().await {
                            if message.is_close() {
                                break;
                            }
                            let req: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
                            let method = req["method"].as_str().unwrap();
                            if matches!(method, "session.attach" | "session.focus_window" | "session.focus_block") {
                                calls.push((method.to_owned(), req["payload"].clone()));
                            }
                            let reply = json!({"type":"response", "id":req["id"], "seq":0, "result":{}});
                            if peer.send(Message::text(reply.to_string())).await.is_err() {
                                break;
                            }
                        }
                    })
                    .await;
                    calls
                });
                assert_eq!(
                    actual,
                    expected.map(|(method, args)| (method.to_owned(), args)).into_iter().collect::<Vec<_>>(),
                    "{end:?}"
                );
                workspace.update(app, |_, window, _| window.remove_window()).unwrap();
            }
        },
    );
}

/// The variant of `status()`, its reason or resume session, and the endpoint, after each step.
fn trace(ws: &Workspace) -> String {
    let status = match ws.status() {
        Link::Connecting => "connecting".to_owned(),
        Link::Up => "up".to_owned(),
        Link::Lost(why) => format!("lost {why}"),
        Link::Restored(_) => "restored".to_owned(),
        Link::Failed(why) => format!("failed {why}"),
        Link::StartupFailed(_) => "startup failed".to_owned(),
        Link::Paused { host_name, resume_session } => format!("paused {host_name} {resume_session:?}"),
        Link::Disconnected { host_name, resume_session } => format!("disconnected {host_name} {resume_session:?}"),
    };
    format!("{status} at {}", ws.endpoint())
}

fn restored_at(ws: &Workspace) -> Instant {
    let Link::Restored(at) = ws.status() else { panic!("expected Restored, got {}", trace(ws)) };
    *at
}

#[::core::prelude::v1::test]
fn the_banner_follows_lost_restored_and_gone_on_one_root() {
    with_test_workspace(module_path!(), "the_banner_follows_lost_restored_and_gone_on_one_root", |ws, app| {
        let (rt, listener, peer, ctl, endpoint) = ws
            .update(app, |ws, _, _| {
                let (rt, listener, peer) = bootstrap_test_terminal_peer(ws);
                let endpoint = ws.endpoint().to_owned();
                (rt, listener, peer, ws.installed_control().unwrap().clone(), endpoint)
            })
            .unwrap();
        let mut seen = Vec::new();
        let mut peer = Some(peer);
        let restored = Duration::from_millis(1800);
        for (connection, lose_before_expiry) in [(2, true), (3, false)] {
            ws.update(app, |ws, window, cx| {
                seen.push(trace(ws));
                ws.on_event(control::Event::Lost("dropped".into()), window, cx);
                seen.push(trace(ws));
                assert!(ws.link_indicator(&ws.interface_theme(), cx.background_executor().now(), &mut false).is_some());
            })
            .unwrap();
            drop(peer.take());
            peer = Some(rt.block_on(reconnect_test_peer(&listener, &ctl, true)));
            ws.update(app, |ws, window, cx| {
                let before = cx.background_executor().now();
                ws.on_event(control::Event::Back { connection, resumed: true }, window, cx);
                let at = restored_at(ws);
                assert!(before <= at && at <= cx.background_executor().now());
                seen.push(trace(ws));
                let theme = ws.interface_theme();
                let mut animating = false;
                assert!(ws.link_indicator(&theme, at + restored, &mut animating).is_some());
                assert!(animating, "the check is still fading out at the limit");
                assert_eq!(restored_at(ws), at);
                if lose_before_expiry {
                    ws.on_event(control::Event::Lost("dropped again".into()), window, cx);
                    seen.push(trace(ws));
                    assert!(ws.link_indicator(&theme, at + restored * 2, &mut animating).is_some());
                    seen.push(trace(ws));
                    return;
                }
                let mut animating = false;
                assert!(ws.link_indicator(&theme, at + restored + Duration::from_millis(1), &mut animating).is_none());
                assert!(!animating);
                assert_eq!(restored_at(ws), at, "drawing no longer expires the link");
            })
            .unwrap();
        }
        ws.update(app, |ws, window, cx| {
            ws.on_event(control::Event::Gone("closed".into()), window, cx);
            seen.push(trace(ws));
            let theme = ws.interface_theme();
            assert!(ws.link_indicator(&theme, Instant::now() + restored * 2, &mut false).is_some());
            seen.push(trace(ws));
        })
        .unwrap();
        let expected = [
            "up",
            "lost dropped",
            "restored",
            "lost dropped again",
            "lost dropped again",
            "lost dropped again",
            "lost dropped",
            "restored",
            "failed closed",
            "failed closed",
        ];
        let expected: Vec<_> = expected.iter().map(|status| format!("{status} at {endpoint}")).collect();
        assert_eq!(seen, expected);
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_contains_the_final_disconnect_chip() {
    use gpui_kit::{px, size};

    with_test_native_input_workspace(
        module_path!(),
        "quick_terminal_contains_the_final_disconnect_chip",
        |workspace, view| {
            let viewport = size(px(400.0), px(320.0));
            view.simulate_resize(viewport);
            view.simulate_accessibility_activation();
            let detail = "Rex server closed the connection: Lab final disconnect with a long reason (1000)";
            let mut right_edge = None;
            for (reason, label) in
                [("closed".into(), "Closed".into()), (format!("the {detail}"), format!("The {detail}"))]
            {
                workspace
                    .update(view, |ws, window, cx| {
                        ws.role = WorkspaceRole::Quick;
                        ws.on_event(control::Event::Gone(reason.into()), window, cx);
                    })
                    .unwrap();
                let tree: Value = view.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap()
                });
                let chip = view.debug_bounds("final-disconnect-chip").expect("final disconnect chip");
                assert!(chip.left() >= px(0.0) && chip.right() <= viewport.width, "{chip:?}");
                assert!(chip.top() >= px(0.0) && chip.bottom() <= viewport.height, "{chip:?}");
                assert_eq!(*right_edge.get_or_insert(chip.right()), chip.right());
                assert!(
                    tree["nodes"].as_object().unwrap().values().any(|node| node["aria"]["label"] == label.as_str())
                );
            }
        },
    );
}

#[::core::prelude::v1::test]
fn device_policy_close_shows_the_final_link_indicator() {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::{
        Message,
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    with_test_workspace(module_path!(), "device_policy_close_shows_the_final_link_indicator", |ws, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, mut events, mut peer) = rt.block_on(test_control_peer());
        ws.update(app, |ws, _, _| {
            install_test_terminal_control(ws, ctl, rt.handle().clone(), |err| panic!("{err}"));
            assert_eq!(ws.status(), &Link::Up);
        })
        .unwrap();
        let ended = rt.block_on(async {
            peer.send(Message::Close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "the device policy no longer allows this connection".into(),
            })))
            .await
            .unwrap();
            tokio::time::timeout(Duration::from_secs(2), events.recv()).await.unwrap().unwrap()
        });
        ws.update(app, |ws, window, cx| {
            assert!(!ws.dispatch_control_event(ended, window, cx));
            assert_eq!(ws.status(), &Link::Failed(control::Disconnect::DevicePolicy));
            let full_width = ws.link_indicator_width(window, 1200.0);
            assert!(full_width > crate::toolbar::LINK_W);
            assert_eq!(ws.link_indicator_width(window, 720.0), full_width);
            use crate::settings::ToolbarBehavior::{AlwaysShow, Hidden, ShowOnHover};
            for (layout, sidebar) in [
                (ToolbarLayout::Above, false),
                (ToolbarLayout::Below, false),
                (ToolbarLayout::Left, true),
                (ToolbarLayout::Right, true),
            ] {
                ws.settings.toolbar_layout = layout;
                for behavior in [AlwaysShow, ShowOnHover, Hidden] {
                    ws.settings.toolbar_behavior = behavior;
                    assert_eq!(ws.final_disconnect_on_stage(), sidebar || behavior != AlwaysShow);
                }
            }
            ws.settings.toolbar_layout = ToolbarLayout::Above;
            ws.settings.toolbar_behavior = AlwaysShow;
            let original_role = ws.role;
            ws.role = WorkspaceRole::Quick;
            assert!(ws.final_disconnect_on_stage());
            ws.role = original_role;
            let mut animating = false;
            assert!(ws.link_indicator(&ws.interface_theme(), Instant::now(), &mut animating).is_some());
            assert!(!animating);
            ws.switch_host_to(ws.endpoint().to_owned(), "Lab Alpha".into(), HostTarget::Default, window, cx);
            assert_eq!(ws.status(), &Link::Connecting);
        })
        .unwrap();
    });
}

/// How a window came to be paused or disconnected before it reopens.
#[derive(Clone, Copy, Debug)]
enum Hold {
    /// Opened on a paused host, with a transferred tab waiting to attach.
    PausedAtOpen,
    /// Opened on a disconnected host, with nothing chosen.
    DisconnectedAtOpen,
    /// Paused from a live connection.
    PausedLive,
    /// Disconnected from a live connection by Settings.
    DisconnectedLive,
    /// Closed by the server's device policy.
    Policy,
}

#[::core::prelude::v1::test]
fn quick_reopen_uses_the_saved_tab_on_a_new_attachment() {
    with_test_workspace(module_path!(), "quick_reopen_uses_the_saved_tab_on_a_new_attachment", |workspace, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        workspace
            .update(app, |ws, _, cx| {
                quick_session::load_target(ws.endpoint())
                    .unwrap()
                    .remember_attached("fixture", Some("wanted"))
                    .unwrap();
                ws.start_opening(Opening::QuickTerminal);
                let id = ws.pending_attach.as_ref().and_then(PendingAttach::active_id).unwrap();
                ws.rt = rt.handle().clone();
                let (ctl, events, _peer) = rt.block_on(test_control_peer());
                let mut msg = test_attachment(id, ctl, events, false);
                let Msg::Attached { attachment, .. } = &mut msg else { unreachable!() };
                attachment.quick = Some(quick_session::load_target(ws.endpoint()).unwrap());
                ws.on_msg(msg, cx);
                assert_eq!(ws.snapshot().active_window_id(), Some("previous"));
                assert_eq!(ws.main_tab_id(), Some("wanted"));
                assert_eq!(ws.stage_focused_block(), Some("pane"));
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn quick_late_or_wrong_host_attachment_cannot_commit_identity() {
    with_test_workspace(
        module_path!(),
        "quick_late_or_wrong_host_attachment_cannot_commit_identity",
        |workspace, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            workspace
                .update(app, |ws, _, cx| {
                    ws.start_opening(Opening::QuickTerminal);
                    let id = ws.pending_attach.as_ref().and_then(PendingAttach::active_id).unwrap();
                    ws.rt = rt.handle().clone();
                    for (attempt, host) in [(id + 1, ws.endpoint().to_owned()), (id, "other.invalid".to_owned())] {
                        let (ctl, events, _peer) = rt.block_on(test_control_peer());
                        let mut msg = test_attachment(attempt, ctl, events, false);
                        let Msg::Attached { attachment, .. } = &mut msg else { unreachable!() };
                        attachment.quick = Some(quick_session::load_target(&host).unwrap());
                        ws.on_msg(msg, cx);
                        assert!(ws.installed_control().is_none());
                        assert!(!crate::last_session::state_dir().unwrap().join("quick-terminal.json").exists());
                    }
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn quick_live_pause_disconnect_and_removal_never_preflight_this_computer() {
    use crate::settings::Settings;
    use tokio::net::TcpListener;

    with_test_workspace(
        module_path!(),
        "quick_live_pause_disconnect_and_removal_never_preflight_this_computer",
        |_, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let local = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
            let path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            for action in ["pause", "disconnect", "remove"] {
                let remote = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
                let endpoint = format!("http://{}", remote.local_addr().unwrap());
                let (ctl, _, _peer) = rt.block_on(connect_test_peer(&remote));
                std::fs::write(
                    &path,
                    json!({"remote_hosts":[{"id":"lab", "name":"Lab", "address":endpoint}]}).to_string(),
                )
                .unwrap();
                let workspace = open_test_workspace_at(rt.handle(), &endpoint, app);
                workspace
                    .update(app, |ws, window, cx| {
                        ws.role = WorkspaceRole::Quick;
                        ws.local_server = format!("http://{}", local.local_addr().unwrap());
                        ws.settings = Settings::load();
                        ws.settings_base = ws.settings.clone();
                        install_test_terminal_control(ws, ctl, rt.handle().clone(), |_| {});
                        let last = crate::last_session::path().unwrap();
                        std::fs::create_dir_all(last.parent().unwrap()).unwrap();
                        let bytes = br#"{"server":"/lab/main.sock","session_id":"ordinary"}"#;
                        std::fs::write(&last, bytes).unwrap();
                        ws.remember_shown();
                        assert_eq!(std::fs::read(last).unwrap(), bytes);
                        let mut settings = ws.settings.clone();
                        match action {
                            "disconnect" => {
                                assert!(crate::host_link::disconnect(&endpoint));
                                ws.host_links_changed(cx);
                                return;
                            }
                            "pause" => assert!(settings.set_host_paused(&endpoint, true)),
                            _ => settings.remote_hosts.clear(),
                        }
                        ws.apply_settings_from_window(settings, window, cx);
                        assert!(matches!(ws.status(), Link::Paused { .. }));
                        assert!(ws.switches.host.is_none() && ws.switches.pause_fallback.is_none());
                    })
                    .unwrap();
                assert!(
                    rt.block_on(async { tokio::time::timeout(Duration::from_millis(100), local.accept()).await })
                        .is_err()
                );
                workspace
                    .update(app, |ws, window, cx| {
                        if action == "disconnect" {
                            ws.reconnect_host(window, cx);
                        } else {
                            ws.resume_paused_host(window, cx);
                        }
                    })
                    .unwrap();
                workspace
                    .update(app, |ws, window, _| {
                        assert_eq!(ws.role, WorkspaceRole::Quick);
                        assert_eq!(ws.endpoint(), endpoint);
                        if action == "remove" {
                            assert!(matches!(ws.status(), Link::Paused { .. }));
                        } else {
                            assert_eq!(
                                ws.pending_attach.as_ref().unwrap().target(),
                                Some(RetryTarget::Original(Opening::QuickTerminal))
                            );
                        }
                        window.remove_window();
                    })
                    .unwrap();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn reopening_a_held_host_claims_connecting_on_the_same_endpoint() {
    use crate::settings::Settings;

    with_test_workspace(
        module_path!(),
        "reopening_a_held_host_claims_connecting_on_the_same_endpoint",
        |template, app| {
            let rt = template.read(app).unwrap().rt.clone();
            let sockets = crate::test_socket::private_tempdir_in(std::path::Path::new("/var/tmp"));
            let path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let transferred = Opening::Transferred { id: "moved".into(), tab: "tab".into(), name: "work".into() };
            let holds =
                [Hold::PausedAtOpen, Hold::DisconnectedAtOpen, Hold::PausedLive, Hold::DisconnectedLive, Hold::Policy];
            for (index, hold) in holds.into_iter().enumerate() {
                let held = sockets.path().join(format!("server-{index}.sock")).to_str().unwrap().to_owned();
                let live = matches!(hold, Hold::PausedLive | Hold::DisconnectedLive | Hold::Policy).then(|| {
                    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
                    let endpoint = format!("http://{}", listener.local_addr().unwrap());
                    let (ctl, _, peer) = rt.block_on(connect_test_peer(&listener));
                    (rt, ctl, peer, endpoint)
                });
                let endpoint = live.as_ref().map_or(held.as_str(), |(_, _, _, endpoint)| endpoint);
                std::fs::write(
                &path,
                json!({"remote_hosts": [{"id": "held", "name": "Held Host", "address": held, "paused": index == 0}]})
                    .to_string(),
            )
            .unwrap();
                let workspace = app
                    .open_window_sync(WindowOptions::default(), |window, cx| {
                        cx.new(|cx| {
                            let mut ws = test_workspace_root_at(&rt, endpoint, window, cx);
                            ws.settings = Settings::load();
                            ws.settings_base = ws.settings.clone();
                            ws
                        })
                    })
                    .unwrap();
                let (_peer, endpoint) = workspace
                    .update(app, |ws, window, cx| match hold {
                        Hold::PausedAtOpen => {
                            ws.start_opening(transferred.clone());
                            (None, held.clone())
                        }
                        Hold::DisconnectedAtOpen => {
                            assert!(crate::host_link::disconnect(&held));
                            ws.start_opening(Opening::Pick(None));
                            (None, held.clone())
                        }
                        Hold::PausedLive | Hold::DisconnectedLive | Hold::Policy => {
                            let (rt, ctl, peer, endpoint) = live.unwrap();
                            install_test_terminal_control(ws, ctl, rt.handle().clone(), |why| panic!("{why}"));
                            let peer = (rt, peer);
                            // Pausing a window that isn't on This Computer would also preflight a fallback.
                            ws.local_server = endpoint.clone();
                            if matches!(hold, Hold::PausedLive) {
                                ws.pause_active_connection("Held Host".into(), window, cx);
                            } else if matches!(hold, Hold::Policy) {
                                ws.on_event(control::Event::Gone(control::Disconnect::DevicePolicy), window, cx);
                            } else {
                                assert!(crate::host_link::disconnect(&endpoint));
                                ws.host_links_changed(cx);
                            }
                            (Some(peer), endpoint)
                        }
                    })
                    .unwrap();
                let pending = |ws: &Workspace| ws.pending_attach.as_ref().map(|p| (p.target(), p.transferred));
                let (navigation, before) = workspace
                    .update(app, |ws, _, _| {
                        // A host missing from Settings is named by its address.
                        let address = endpoint.trim_start_matches("http://");
                        let expected = match hold {
                            Hold::PausedAtOpen => "paused Held Host Some(\"moved\")".to_owned(),
                            Hold::DisconnectedAtOpen => "disconnected Held Host None".to_owned(),
                            Hold::PausedLive => "paused Held Host Some(\"fixture\")".to_owned(),
                            Hold::DisconnectedLive => format!("disconnected {address} Some(\"fixture\")"),
                            Hold::Policy => "failed closed by server device policy".to_owned(),
                        };
                        assert_eq!(trace(ws), format!("{expected} at {endpoint}"), "{hold:?}");
                        (ws.navigation, pending(ws))
                    })
                    .unwrap();
                let expected_before = match hold {
                    Hold::PausedAtOpen => Some((Some(RetryTarget::Original(transferred.clone())), true)),
                    Hold::DisconnectedAtOpen => Some((Some(RetryTarget::Original(Opening::Pick(None))), false)),
                    Hold::PausedLive | Hold::DisconnectedLive | Hold::Policy => None,
                };
                assert_eq!(before, expected_before, "{hold:?}");
                workspace
                    .update(app, |ws, window, cx| {
                        match hold {
                            Hold::PausedAtOpen => ws.resume_paused_host(window, cx),
                            Hold::PausedLive => ws.reopen_host(Opening::Restore("fixture".into()), window, cx),
                            Hold::DisconnectedAtOpen | Hold::DisconnectedLive | Hold::Policy => {
                                ws.reconnect_host(window, cx)
                            }
                        }
                        assert_eq!(trace(ws), format!("connecting at {endpoint}"), "{hold:?}");
                        assert_eq!(ws.navigation, navigation + 1, "{hold:?}: one reopen");
                        assert!(!ws.settings.is_host_paused(&endpoint), "{hold:?}");
                        assert!(!crate::host_link::is_disconnected(&endpoint), "{hold:?}");
                        // A pending attempt resumes on this root with the same target.
                        assert_eq!(pending(ws), before.clone(), "{hold:?}");
                    })
                    .unwrap();
                // Without a pending attempt the window reopens on a new root at the same endpoint.
                workspace
                    .update(app, |ws, _, _| {
                        assert_eq!(trace(ws), format!("connecting at {endpoint}"), "{hold:?}: after any replacement");
                        if before.is_none() {
                            let target = pending(ws).and_then(|(target, _)| target);
                            assert_eq!(
                                target,
                                Some(RetryTarget::Original(Opening::Restore("fixture".into()))),
                                "{hold:?}"
                            );
                        }
                    })
                    .unwrap();
                assert!(!Settings::read_committed().unwrap().is_host_paused(&held), "{hold:?}");
                workspace.update(app, |_, window, _| window.remove_window()).unwrap();
            }
        },
    );
}
