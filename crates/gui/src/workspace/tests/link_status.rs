use super::*;
use attach_failure::RetryTarget;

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
            })
            .unwrap();
            drop(peer.take());
            peer = Some(rt.block_on(reconnect_test_peer(&listener, &ctl, true)));
            ws.update(app, |ws, window, cx| {
                let before = Instant::now();
                ws.on_event(control::Event::Back { connection, resumed: true }, window, cx);
                let at = restored_at(ws);
                assert!(before <= at && at <= Instant::now());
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
                seen.push(trace(ws));
                assert!(ws.link_indicator(&theme, at, &mut animating).is_none(), "expiry is not undone");
                seen.push(trace(ws));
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
            "up",
            "up",
            "failed closed",
            "failed closed",
        ];
        let expected: Vec<_> = expected.iter().map(|status| format!("{status} at {endpoint}")).collect();
        assert_eq!(seen, expected);
        ctl.close();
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
            let holds = [Hold::PausedAtOpen, Hold::DisconnectedAtOpen, Hold::PausedLive, Hold::DisconnectedLive];
            for (index, hold) in holds.into_iter().enumerate() {
                let held = sockets.path().join(format!("server-{index}.sock")).to_str().unwrap().to_owned();
                std::fs::write(
                &path,
                json!({"remote_hosts": [{"id": "held", "name": "Held Host", "address": held, "paused": index == 0}]})
                    .to_string(),
            )
            .unwrap();
                let workspace = app
                    .open_window(WindowOptions::default(), |window, cx| {
                        cx.new(|cx| {
                            let mut ws = test_workspace_root_at(&rt, &held, window, cx);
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
                        Hold::PausedLive | Hold::DisconnectedLive => {
                            let peer = install_test_terminal_peer(ws);
                            let endpoint = ws.endpoint().to_owned();
                            // Pausing a window that isn't on This Computer would also preflight a fallback.
                            ws.local_server = endpoint.clone();
                            if matches!(hold, Hold::PausedLive) {
                                ws.pause_active_connection("Held Host".into(), window, cx);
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
                        };
                        assert_eq!(trace(ws), format!("{expected} at {endpoint}"), "{hold:?}");
                        (ws.navigation, pending(ws))
                    })
                    .unwrap();
                let expected_before = match hold {
                    Hold::PausedAtOpen => Some((Some(RetryTarget::Original(transferred.clone())), true)),
                    Hold::DisconnectedAtOpen => Some((Some(RetryTarget::Original(Opening::Pick(None))), false)),
                    Hold::PausedLive | Hold::DisconnectedLive => None,
                };
                assert_eq!(before, expected_before, "{hold:?}");
                workspace
                    .update(app, |ws, window, cx| {
                        match hold {
                            Hold::PausedAtOpen => ws.resume_paused_host(window, cx),
                            Hold::PausedLive => ws.reopen_host(Opening::Restore("fixture".into()), window, cx),
                            Hold::DisconnectedAtOpen | Hold::DisconnectedLive => ws.reconnect_host(window, cx),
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
