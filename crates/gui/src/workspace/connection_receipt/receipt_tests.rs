use super::*;
use crate::workspace::{
    Command, Msg, Opening, SwitchIntent,
    switching::PendingHostSwitch,
    tests::{
        accept_test_peer, connect_test_peer, install_test_terminal_control, install_test_terminal_peer,
        test_workspace_root_at, with_test_clipboard_workspace, with_test_workspace_then, with_test_workspace_using,
    },
};
use gpui_kit::{AppContext, WindowOptions};
use rex_core::{control::Event, session};
use serde_json::json;

#[::core::prelude::v1::test]
fn resume_event_and_deliberate_lookup_do_not_enter_copy_receipt_or_saved_state() {
    use futures::{SinkExt, StreamExt};
    use serde_json::Value;
    use tokio_tungstenite::tungstenite::Message;

    crate::workspace::tests::with_test_clipboard_workspace_configured(
        module_path!(),
        "resume_event_and_deliberate_lookup_do_not_enter_copy_receipt_or_saved_state",
        |child, _| {
            child.env("REX_OX_API_REVISION", "30");
        },
        |handle, app| {
            let fixture = rex_core::program_resume::stable_r31_fixture();
            let session_event = &fixture["live_event"]["payload"]["payload"];
            let session_id = session_event["session_id"].as_str().unwrap();
            let block_id = session_event["event"]["payload"]["block_id"].as_str().unwrap();
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, mut events, mut peer) = rt.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let (control, peer) = tokio::join!(
                    rex_core::control::Control::connect_as(&endpoint, "fixture"),
                    accept_test_peer(&listener, false),
                );
                let (ctl, events) = control.unwrap();
                (ctl, events, peer)
            });
            assert_eq!(ctl.connection_info().unwrap().revision, 30);
            app.update(|cx| {
                handle
                    .update(cx, |ws, _, cx| {
                        install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                        ws.start_receipt(ws.receipt_destination(handle.window_id(), cx.entity_id()), cx).unwrap();
                    })
                    .unwrap();
            });
            let scratch = tempfile::tempdir().unwrap();
            let mut capture = |directory: &std::path::Path| {
                app.update(|cx| {
                    handle
                        .update(cx, |ws, window, cx| {
                            let expected = ws.report(window);
                            ws.command_in(Command::CopyVersionInfo, window, cx);
                            let version = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
                            assert_eq!(version, expected.version_info());
                            ws.command_in(Command::CopyDebugInfo, window, cx);
                            let debug = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
                            assert_eq!(debug, expected.debug_info());
                            let receipt = ws.copy_receipt().unwrap();
                            assert_eq!(phases(ws), ["connected C1"]);

                            let settings_path = directory.join("settings.json");
                            ws.settings.save_to_path(&settings_path).unwrap();
                            let settings = std::fs::read_to_string(settings_path).unwrap();
                            let last = crate::last_session::LastSession {
                                server: ws.endpoint().to_owned(),
                                session_id: ws.shown_id().to_owned(),
                            };
                            let state_path = directory.join("last-session.json");
                            crate::last_session::store_at(&state_path, &last).unwrap();
                            let state = std::fs::read_to_string(state_path).unwrap();
                            assert_eq!(
                                serde_json::from_str::<Value>(&state).unwrap(),
                                json!({"server": last.server, "session_id": last.session_id}),
                            );
                            (version, debug, receipt, settings, state, ws.settings.to_json())
                        })
                        .unwrap()
                })
            };
            let before = capture(&scratch.path().join("before"));
            rt.block_on(async {
                assert!(tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err());
            });

            let mut event = fixture["live_event"].clone();
            // A live event must stay private even if a peer adds reply-only fields.
            let live = &mut event["payload"]["payload"]["event"]["payload"]["payload"];
            live["records"][0]["env"] = fixture["direct_reply"]["records"][0]["env"].clone();
            live["records"][0]["future"] = json!("LAB_UNKNOWN_FUTURE_CANARY");
            let lookup = ctl.request_program_resume(ctl.connection(), session_id, block_id).unwrap();
            let (details, ()) = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    tokio::join!(lookup, async {
                        peer.send(Message::text(event.to_string())).await.unwrap();
                        let request = peer.next().await.unwrap().unwrap().into_text().unwrap();
                        let request: Value = serde_json::from_str(&request).unwrap();
                        assert_eq!(request["method"], "com.superlogical.terminal.program_resume_records");
                        assert_eq!(
                            request["payload"],
                            json!({
                                "session_id": session_id, "block_id": block_id, "args": {},
                            })
                        );
                        peer.send(Message::text(
                            json!({
                                "type": "response", "seq": 2, "id": request["id"],
                                "payload": fixture["direct_reply"],
                            })
                            .to_string(),
                        ))
                        .await
                        .unwrap();
                    })
                })
                .await
                .unwrap()
            });
            let details = details.expect("the deliberate typed lookup must succeed");
            assert_eq!(details.records.len(), 1);
            assert_eq!(details.arguments[0].lines, ["-I", "fixture.py", "--restored"]);
            assert!(matches!(
                ctl.program_resume().state(session_id, block_id),
                rex_core::program_resume::State::Present { .. }
            ));
            assert!(matches!(events.try_recv(), Err(tokio::sync::mpsc::error::TryRecvError::Empty)));
            let after = capture(&scratch.path().join("after"));
            assert_eq!(after, before, "only explicit connection and local environment fields may be copied or saved");
            for text in [&after.0, &after.1, &after.2, &after.3, &after.4, &after.5.to_string()] {
                for private in [
                    "LAB_FAKE_TOKEN",
                    "sk-test-SYNTHETIC-0000",
                    "LAB_ALPHA",
                    "lab=only",
                    "LAB_UNKNOWN_FUTURE_CANARY",
                    "resume-demo",
                    "fixture.py",
                    "--restored",
                ] {
                    assert!(!text.contains(private), "{text}");
                }
            }
            rt.block_on(async {
                assert!(
                    tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err(),
                    "copying reports, the receipt and client state must not query Program Resume"
                );
            });
        },
    );
}

#[::core::prelude::v1::test]
fn receipt_expiry_timer_wakes_without_traffic() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let fd = receipt_timer(boot_time(), rt.handle()).unwrap();
    rt.block_on(async {
        let _ready = tokio::time::timeout(Duration::from_secs(2), fd.readable()).await.unwrap().unwrap();
    });
}

#[::core::prelude::v1::test]
fn receipt_erases_on_wake_or_access_and_old_wakes_cannot_clear_a_new_capture() {
    with_test_workspace_using(
        module_path!(),
        "receipt_erases_on_wake_or_access_and_old_wakes_cannot_clear_a_new_capture",
        true,
        |_, cx| {
            let mut receipt = WorkspaceReceipt::default();
            let export =
                |receipt: &WorkspaceReceipt, now| receipt.with_live_at(|| now, |recorder, _| recorder.render());
            assert!(receipt.with_live_at(|| panic!("off should not read the clock"), |_, _| ()).is_none());
            let start = Duration::from_secs(7);
            let arm = || {
                Rc::new(RefCell::new(Some((
                    Rows::new(Recorder::new(start, Baseline::Connected)),
                    cx.background_executor().spawn(std::future::pending()),
                ))))
            };
            receipt.recording = Some(arm());
            assert!(export(&receipt, start + LIFETIME - Duration::from_millis(1)).is_some());
            assert!(export(&receipt, start + LIFETIME + Duration::from_secs(1800)).is_none());
            assert!(receipt.recording.as_ref().unwrap().borrow().is_none());

            receipt.recording = Some(arm());
            let old = Rc::downgrade(receipt.recording.as_ref().unwrap());
            receipt.clear();
            receipt.recording = Some(arm());
            assert!(!erase_recording(&old));
            assert!(export(&receipt, start).is_some());
            let wake = Rc::downgrade(receipt.recording.as_ref().unwrap());
            assert!(erase_recording(&wake));
            assert!(receipt.recording.as_ref().unwrap().borrow().is_none());
            assert!(export(&receipt, start + LIFETIME).is_none());
        },
    );
}

#[::core::prelude::v1::test]
fn close_reasons_and_endpoints_do_not_change_the_control_rows() {
    with_test_workspace_using(
        module_path!(),
        "close_reasons_and_endpoints_do_not_change_the_control_rows",
        true,
        |_, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
            let mut phase_lists = Vec::new();
            for (endpoint, reason) in [
                ("ssh://fixture:canary@disallowed.invalid:2222/fixture/a", "token=CANARY-a\n400 gone C555"),
                ("unix:///fixture/b.sock", "ACTUAL PEER REASON B\n5 back C678 handshake resumed"),
            ] {
                let handle = cx
                    .open_window_sync(WindowOptions::default(), |window, cx| {
                        cx.new(|cx| {
                            let mut ws = test_workspace_root_at(rt.handle(), endpoint, window, cx);
                            // Keep the shown root's status while omitting its transport.
                            crate::workspace::tests::mark_test_attached(&mut ws);
                            ws
                        })
                    })
                    .unwrap();
                let phases = handle
                    .update(cx, |ws, window, cx| {
                        let destination = ws.receipt_destination(handle.window_id(), cx.entity_id());
                        ws.start_receipt(destination, cx).unwrap();
                        ws.on_event(Event::Lost(reason.into()), window, cx);
                        ws.on_event(Event::Gone(reason.into()), window, cx);
                        ws.copy_receipt()
                            .unwrap()
                            .lines()
                            .map(|line| match line.split_once(' ') {
                                Some((ticks, phase)) if ticks.parse::<u16>().is_ok() => phase.to_owned(),
                                _ => line.to_owned(),
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap();
                phase_lists.push(phases);
            }
            assert_eq!(phase_lists[0], ["receipt v1", "W1 H1", "disconnected", "control lost C1", "gone C1"]);
            assert_eq!(phase_lists[0], phase_lists[1]);
        },
    );
}

fn phases(ws: &Workspace) -> Vec<String> {
    ws.copy_receipt().unwrap().lines().skip(2).map(|line| line.split_once(' ').unwrap().1.to_owned()).collect()
}

#[::core::prelude::v1::test]
fn receipt_uses_only_the_winning_preflight_sequence_and_fixed_outcomes() {
    with_test_clipboard_workspace(
        module_path!(),
        "receipt_uses_only_the_winning_preflight_sequence_and_fixed_outcomes",
        |handle, app| {
            app.update(|cx| {
                handle
                    .update(cx, |ws, _, cx| {
                        let _peer = install_test_terminal_peer(ws);
                        ws.start_receipt(ws.receipt_destination(handle.window_id(), cx.entity_id()), cx).unwrap();
                        let label = "same display label";
                        let start = |ws: &mut Workspace| {
                            ws.start_pre_flight_switch(
                                "http://127.0.0.1:1".into(),
                                label.into(),
                                session::HostTarget::ExactSession { id: "session:canary".into(), label: label.into() },
                                SwitchIntent::Chosen,
                            )
                        };
                        let failed = |seq, error, attach_outcome| Msg::HostSwitchFailed {
                            seq,
                            canonical: "unix:///private-canary.sock".into(),
                            host_name: label.into(),
                            error,
                            attach_outcome,
                        };
                        let stale = start(ws);
                        ws.choose_switch_target();
                        let current = start(ws);
                        ws.on_msg(
                            failed(stale, session::HostSwitchError::AttachFailed, Some(AttachOutcome::Refused)),
                            cx,
                        );
                        ws.on_msg(
                            failed(
                                current,
                                session::HostSwitchError::AttachFailed,
                                Some(AttachOutcome::ConnectionLost),
                            ),
                            cx,
                        );
                        let current = start(ws);
                        let missing =
                            session::HostSwitchError::SessionGone { label: label.into(), refreshed_sessions: None };
                        ws.on_msg(failed(current, missing, None), cx);
                        let current = start(ws);
                        ws.on_msg(
                            failed(current, session::HostSwitchError::AttachFailed, Some(AttachOutcome::Refused)),
                            cx,
                        );
                        let current = start(ws);
                        ws.on_msg(
                            failed(current, session::HostSwitchError::AttachFailed, Some(AttachOutcome::Replied)),
                            cx,
                        );
                        assert_eq!(
                            phases(ws),
                            [
                                "connected C1",
                                "A1 host preflight start",
                                "A1 superseded locally",
                                "A2 host preflight start",
                                "A2 attach no reply: connection lost",
                                "A3 host preflight start",
                                "A3 target missing",
                                "A4 host preflight start",
                                "A4 attach explicitly refused",
                                "A5 host preflight start",
                                "A5 attach replied",
                                "A5 local attempt failed",
                            ]
                        );
                    })
                    .unwrap();
            });
        },
    );
}

#[::core::prelude::v1::test]
fn receipt_does_not_attribute_a_skipped_connections_final_close_to_the_previous_socket() {
    use futures::SinkExt;
    use tokio_tungstenite::tungstenite::{
        Message,
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    with_test_workspace_using(
        module_path!(),
        "receipt_does_not_attribute_a_skipped_connections_final_close_to_the_previous_socket",
        true,
        |handle, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
            let (ctl, mut events, first) = rt.block_on(connect_test_peer(&listener));
            handle
                .update(cx, |ws, window, cx| {
                    install_test_terminal_control(ws, ctl.clone(), rt.handle().clone(), |_| {});
                    ws.attachments = Some(crate::attachments::Attachments::new(
                        ctl.clone(),
                        ctl.connection(),
                        ws.shown_id().to_owned(),
                    ));
                    let destination = ws.receipt_destination(handle.window_id(), cx.entity_id());
                    ws.start_receipt(destination, cx).unwrap();

                    // Hold the three ordered observations until the second socket has already ended.
                    let queued = rt.block_on(async {
                        tokio::time::timeout(Duration::from_secs(5), async {
                            drop(first);
                            let lost = events.recv().await.unwrap();
                            let mut second = accept_test_peer(&listener, true).await;
                            let back = events.recv().await.unwrap();
                            second
                                .send(Message::Close(Some(CloseFrame {
                                    code: CloseCode::Normal,
                                    reason: "fixture final close".into(),
                                })))
                                .await
                                .unwrap();
                            [lost, back, events.recv().await.unwrap()]
                        })
                        .await
                        .unwrap()
                    });
                    assert!(matches!(queued, [Event::Lost(_), Event::Back { connection: 2, .. }, Event::Gone(_)]));
                    assert!(!ctl.is_up());
                    for event in queued {
                        ws.on_event(event, window, cx);
                    }
                    assert_eq!(ws.accepted_epoch(), 1, "the closed socket must not be installed");
                    assert!(matches!(ws.status(), Link::Failed(_)));
                    assert_eq!(phases(ws), ["connected C1", "control lost C1"]);
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn receipt_records_local_disconnect_and_pause() {
    with_test_clipboard_workspace(module_path!(), "receipt_records_local_disconnect_and_pause", |handle, app| {
        for pause in [false, true] {
            let _peer = app.update(|cx| {
                handle
                    .update(cx, |ws, window, cx| {
                        let peer = install_test_terminal_peer(ws);
                        ws.local_server = ws.endpoint().to_owned(); // No fallback host on pause.
                        let destination = ws.receipt_destination(handle.window_id(), cx.entity_id());
                        ws.start_receipt(destination, cx).unwrap();
                        assert_eq!(phases(ws), ["connected C1"]);
                        if pause {
                            ws.pause_active_connection("Fixture".into(), window, cx);
                        } else {
                            assert!(crate::host_link::disconnect(ws.endpoint()));
                            ws.host_links_changed(cx);
                        }
                        peer
                    })
                    .unwrap()
            });
            app.read(|cx| {
                let ws = handle.read(cx).unwrap();
                assert!(matches!(
                    (ws.status(), pause),
                    (Link::Disconnected { .. }, false) | (Link::Paused { .. }, true)
                ));
                assert_eq!(phases(ws), ["connected C1", "disconnected"]);
            });
        }
    });
}

fn arm_then_close_diagnostics(handle: WindowHandle<Workspace>, cx: &mut App) {
    handle
        .update(cx, |ws, window, cx| {
            ws.command_in(Command::Diagnostics, window, cx);
            ws.start_receipt(ws.receipt_destination(handle.window_id(), cx.entity_id()), cx).unwrap();
        })
        .unwrap();
    let diag =
        cx.windows().into_iter().find_map(|w| w.downcast::<crate::diagnostics_window::DiagnosticsWindow>()).unwrap();
    diag.update(cx, |_, window, _| window.remove_window()).unwrap();
    assert!(handle.read(cx).unwrap().receipt_stamp().armed);
}

#[::core::prelude::v1::test]
fn committed_host_switch_erases_recording_even_with_diagnostics_closed() {
    with_test_workspace_then(
        module_path!(),
        "committed_host_switch_erases_recording_even_with_diagnostics_closed",
        true,
        |handle, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (ctl, events, peer) = rt.block_on(connect_test_peer(&listener));
            let path = crate::settings::Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                json!({"remote_hosts": [
                    {"id": "fixture-b", "name": "Host B", "address": endpoint}
                ]})
                .to_string(),
            )
            .unwrap();
            let old = handle.entity(cx).unwrap();
            handle
                .update(cx, |ws, _, _| {
                    ws.rt = rt.handle().clone();
                    ws.settings = crate::settings::Settings::load_from_path(&path);
                })
                .unwrap();
            arm_then_close_diagnostics(handle, cx);
            handle
                .update(cx, |ws, _, cx| {
                    ws.switches.host = Some(PendingHostSwitch {
                        seq: 1,
                        address: endpoint.clone(),
                        remote_control_host: ws.settings.remote_control_source(&ws.local_server, &endpoint),
                        target: session::HostTarget::Default,
                        intent: SwitchIntent::Chosen,
                        handle: rt.spawn(std::future::pending()),
                        sidebar_close: None,
                        notification_raise: None,
                    });
                    ws.on_msg(
                        Msg::HostSwitchReady {
                            folder_notice: None,
                            attach_outcome: None,
                            seq: 1,
                            host_name: "Host B".into(),
                            attached: session::AttachedHost {
                                server: endpoint.clone(),
                                instance_id: None,
                                connection: ctl.connection(),
                                ctl,
                                events,
                                session_id: "fixture-b".into(),
                                view: json!({}),
                                sessions: Vec::new(),
                                seq: 0,
                            },
                            list_at: std::time::Instant::now(),
                        },
                        cx,
                    );
                })
                .unwrap();
            move |cx| {
                let _fixture = (rt, listener, peer);
                let new = handle.entity(cx).unwrap();
                assert_ne!(new.entity_id(), old.entity_id());
                assert_eq!(new.read(cx).endpoint(), endpoint);
                assert!(old.read(cx).copy_receipt().is_none());
                assert!(new.read(cx).copy_receipt().is_none());
            }
        },
    );
}

#[::core::prelude::v1::test]
fn same_host_root_replacement_erases_recording_even_with_diagnostics_closed() {
    with_test_clipboard_workspace(
        module_path!(),
        "same_host_root_replacement_erases_recording_even_with_diagnostics_closed",
        |_, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
            let endpoint = format!("unix://{}/private-fixture.sock", std::env::var("HOME").unwrap());
            let (handle, old) = app.update(|cx| {
                let handle = cx
                    .open_window_sync(WindowOptions::default(), |window, cx| {
                        cx.new(|cx| test_workspace_root_at(rt.handle(), &endpoint, window, cx))
                    })
                    .unwrap();
                let old = handle.entity(cx).unwrap();
                arm_then_close_diagnostics(handle, cx);
                assert!(crate::host_link::disconnect(&endpoint));
                handle.update(cx, |ws, _, cx| ws.host_links_changed(cx)).unwrap();
                (handle, old)
            });
            app.update(|cx| {
                handle
                    .update(cx, |ws, window, cx| {
                        assert!(matches!(ws.status(), Link::Disconnected { .. }));
                        ws.reopen_host(Opening::Pick(Some("fixture".into())), window, cx);
                    })
                    .unwrap();
            });
            app.read(|cx| {
                let new = handle.entity(cx).unwrap();
                assert_ne!(new.entity_id(), old.entity_id());
                assert_eq!(old.read(cx).endpoint(), new.read(cx).endpoint());
                assert!(old.read(cx).copy_receipt().is_none());
                assert!(new.read(cx).copy_receipt().is_none());
            });
        },
    );
}
