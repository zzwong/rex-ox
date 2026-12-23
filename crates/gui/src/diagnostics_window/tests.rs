use gpui_kit::{Keystroke, Modifiers};

use super::*;

#[::core::prelude::v1::test]
fn diagnostics_server_row_keeps_the_label_when_the_value_is_long() {
    use crate::{marks::test_scene::SceneProbe, workspace::tests::test_workspace_child};
    use gpui_wgpu::CosmicTextSystem;
    use std::sync::Arc;

    if !test_workspace_child(module_path!(), "diagnostics_server_row_keeps_the_label_when_the_value_is_long", |_, _| {})
    {
        return;
    }
    struct Row(&'static str, String);
    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            server_row(self.0, self.1.clone(), &Theme::kiln())
        }
    }

    let probe = SceneProbe::default();
    let mut app = probe.app_with_text_system(Arc::new(CosmicTextSystem::new("IBM Plex Sans")));
    let theme = Theme::kiln();
    let mut paint = |label, value: String| {
        let handle = app.open_window(size(px(380.0), px(100.0)), |_, cx| cx.new(|_| Row(label, value))).unwrap();
        app.update_window(handle.into(), |_, window, _| {
            let scene = probe.capture(window);
            let ink = |ink| {
                scene
                    .glyphs
                    .iter()
                    .filter(|g| g.color == color(ink))
                    .map(|g| g.bounds)
                    .reduce(|a, b| a.union(&b))
                    .unwrap()
            };
            (ink(theme.text), ink(theme.muted), window.scale_factor())
        })
        .unwrap()
    };
    let long = format!("/run/user/1000/lab-alpha/{}/server.sock", "synthetic-endpoint/".repeat(4));
    for label in ["Endpoint", "Server API revisions"] {
        let (short_label, _, _) = paint(label, "short".into());
        let (long_label, value, scale) = paint(label, long.clone());
        assert_eq!(short_label, long_label, "{label} must keep its width and stay on one line");
        assert!(value.left() > long_label.right() && value.right() <= px(380.0).scale(scale));
        assert!(value.size.height <= px(15.0).scale(scale));
    }
}

#[::core::prelude::v1::test]
fn diagnostics_scrollbar_drags_clear_of_the_frame_and_dismisses_menus() {
    crate::workspace::tests::with_test_native_input_workspace(
        module_path!(),
        "diagnostics_scrollbar_drags_clear_of_the_frame_and_dismisses_menus",
        |_, cx| {
            let handle = cx.update(|_, cx| {
                open_or_raise(None, Some(Page::Api), Theme::kiln(), cx).unwrap();
                cx.windows().into_iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap()
            });
            cx.simulate_window_resize(handle.into(), size(px(860.0), px(460.0)));
            cx.simulate_window_decorations_change(handle.into(), Decorations::Client { tiling: Default::default() });
            let scroll = cx.update(|_, cx| handle.read(cx).unwrap().scroll.clone());
            let mut window = VisualTestContext::from_window(handle.into(), cx);
            let thumb = |window: &mut VisualTestContext| {
                window.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    window
                        .painted_quads()
                        .into_iter()
                        .find(|quad| {
                            quad.bounds.size.width == crate::scrollbar_style::WIDTH.scale(window.scale_factor())
                                && quad.background.as_solid()
                                    == Some(crate::scrollbar_style::thumb_color(&Theme::kiln()))
                        })
                        .map(|quad| quad.bounds.center().map(|p| px(p.0 / window.scale_factor())))
                })
            };
            assert!(thumb(&mut window).is_none(), "the bar hides at rest");
            let edge = |scroll: &ScrollHandle| point(scroll.bounds().right() - px(2.0), scroll.bounds().center().y);
            window.simulate_mouse_move(edge(&scroll), None, Default::default());
            // Off the bar again it holds, in its resting colour.
            window.simulate_mouse_move(scroll.bounds().center(), None, Default::default());
            let grab = thumb(&mut window).expect("overflowing API content needs a thumb");
            assert!(scroll.max_offset().y > px(0.0));
            cx.update(|_, cx| {
                handle.update(cx, |diag, _, _| diag.receipt.subject_menu = true).unwrap();
            });
            window.simulate_mouse_down(grab, MouseButton::Left, Default::default());
            assert!(cx.update(|_, cx| !handle.read(cx).unwrap().receipt.subject_menu));
            let to = grab + point(px(0.0), px(60.0));
            window.simulate_mouse_move(to, MouseButton::Left, Default::default());
            window.simulate_mouse_up(to, MouseButton::Left, Default::default());
            assert!(scroll.offset().y < px(0.0), "the client frame must not consume thumb drags");
            cx.simulate_window_resize(handle.into(), size(px(860.0), px(1200.0)));
            assert!(thumb(&mut window).is_none());
            assert_eq!(scroll.max_offset().y, px(0.0));

            let target_scroll = cx.update(|_, cx| {
                handle
                    .update(cx, |diag, _, cx| {
                        diag.targets = (0..20)
                            .map(|index| Target {
                                id: WorkspaceId { window: index + 100, entity: index + 100 },
                                destination_epoch: 0,
                                label: format!("Lab {index:02}"),
                                endpoint: "example.invalid".into(),
                                link: Link::Disconnected,
                            })
                            .collect();
                        diag.target_menu = true;
                        cx.notify();
                        diag.target_scroll.clone()
                    })
                    .unwrap()
            });
            window.update(|window, cx| window.draw(cx).clear(cx));
            window.simulate_mouse_move(edge(&target_scroll), None, Default::default());
            window.simulate_mouse_move(target_scroll.bounds().center(), None, Default::default());
            let grab = thumb(&mut window).expect("an overflowing target menu needs its own thumb");
            window.update(|window, _| {
                let scale = window.scale_factor();
                let viewport = target_scroll.bounds();
                assert!(
                    window.painted_quads().into_iter().any(|quad| {
                        quad.background.as_solid() == Some(color(Theme::kiln().raised))
                            && quad.bounds.left() < viewport.left().scale(scale)
                            && quad.bounds.right() > viewport.right().scale(scale)
                            && quad.bounds.top() < viewport.top().scale(scale)
                            && quad.bounds.bottom() > viewport.bottom().scale(scale)
                    }),
                    "the card must surround the entire target viewport and scrollbar lane"
                );
            });
            assert!(target_scroll.max_offset().y > px(0.0));
            window.simulate_mouse_down(grab, MouseButton::Left, Default::default());
            let to = grab + point(px(0.0), px(40.0));
            window.simulate_mouse_move(to, MouseButton::Left, Default::default());
            window.simulate_mouse_up(to, MouseButton::Left, Default::default());
            assert!(target_scroll.offset().y < px(0.0));
            assert!(cx.update(|_, cx| handle.read(cx).unwrap().target_menu), "dragging must keep the menu open");
        },
    );
}

/// A second Diagnostics would only repeat the first, so invoking it again
/// brings the open window forward.
#[::core::prelude::v1::test]
fn one_diagnostics_window_at_a_time() {
    assert_eq!(show(0), Show::Open);
    assert_eq!(show(1), Show::Raise);
    assert_eq!(show(2), Show::Raise);
}

#[::core::prelude::v1::test]
fn refresh_keeps_a_leased_workspace_selected_until_it_closes() {
    use crate::workspace::tests::with_test_workspace;

    with_test_workspace(module_path!(), "refresh_keeps_a_leased_workspace_selected_until_it_closes", |ws, cx| {
        let id = ws.window_id().as_u64();
        let diag = ws
            .update(cx, |workspace, window, cx| {
                workspace.command_in(crate::workspace::Command::Diagnostics, window, cx);
                let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
                assert!(workspace_windows(cx).contains(&ws));
                assert!(workspace_target(ws, cx).is_none());
                diag.update(cx, |diag, window, cx| {
                    assert_eq!(diag.selection.target.as_ref().unwrap().id.window, id);
                    diag.sync_targets(window, cx);
                    assert_eq!(diag.selection.target.as_ref().map(|target| target.id.window), Some(id));
                })
                .unwrap();
                diag
            })
            .unwrap();

        assert!(workspace_target(ws, cx).is_some());
        diag.update(cx, |diag, window, cx| {
            diag.sync_targets(window, cx);
            assert_eq!(diag.selection.target.as_ref().unwrap().id.window, id);
        })
        .unwrap();

        ws.update(cx, |_, window, _| window.remove_window()).unwrap();
        diag.update(cx, |diag, window, cx| {
            diag.sync_targets(window, cx);
            assert!(diag.selection.target.is_none());
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn api_send_rejects_private_details_and_an_offline_ticket() {
    check_api_private_details(31, "api_send_rejects_private_details_and_an_offline_ticket");
}

#[::core::prelude::v1::test]
fn api_send_rejects_private_details_at_r30() {
    check_api_private_details(30, "api_send_rejects_private_details_at_r30");
}

fn check_api_private_details(revision: u64, name: &str) {
    use crate::workspace::tests::{
        accept_test_peer_with_revision, install_test_terminal_control, with_test_clipboard_workspace,
    };
    use futures::{SinkExt as _, StreamExt as _};
    use std::sync::{Arc, Mutex};
    use tokio_tungstenite::tungstenite::Message;

    with_test_clipboard_workspace(module_path!(), name, |ws, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (control, mut peer) = rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (control, peer) = tokio::join!(
                rex_core::control::Control::connect(&endpoint),
                accept_test_peer_with_revision(&listener, false, revision),
            );
            (control.unwrap().0, peer)
        });
        app.update(|cx| {
            ws.update(cx, |ws, _, _| {
                install_test_terminal_control(ws, control.clone(), rt.handle().clone(), |err| panic!("{err}"));
            })
            .unwrap()
        });
        assert_eq!(control.connection_info().unwrap().revision, revision);
        const SESSION: &str = "session:00000000-0000-7000-8000-000000000001";
        const BLOCK: &str = "block:00000000-0000-7000-8000-000000000001";
        const CANARIES: [&str; 4] = ["LAB_FAKE_TOKEN", "sk-test-SYNTHETIC-0000", "LAB_ALPHA", "lab=only"];
        let fixture = rex_core::program_resume::stable_r31_fixture();
        for canary in CANARIES {
            assert!(fixture["direct_reply"].to_string().contains(canary), "missing fixture canary");
        }
        let assert_private_absent = |text: &str| {
            for canary in CANARIES {
                assert!(!text.contains(canary), "private canary escaped");
            }
        };
        // Only these deliberate typed requests precede the console transcript.
        // An r30 peer may still return private fields, including in errors.
        for failure in [false, true] {
            let lookup = control.request_program_resume(control.connection(), SESSION, BLOCK).unwrap();
            let details = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    let (details, ()) = tokio::join!(lookup, async {
                        let request: Value =
                            serde_json::from_str(&peer.next().await.unwrap().unwrap().into_text().unwrap()).unwrap();
                        assert_eq!(request["method"], "com.superlogical.terminal.program_resume_records");
                        assert_eq!(
                            request["payload"],
                            json!({
                                "session_id": SESSION, "block_id": BLOCK, "args": {}
                            })
                        );
                        let response = if failure {
                            json!({"type":"response", "seq":2, "id":request["id"], "error": {
                                "code":"internal", "message":
                                    "LAB_FAKE_TOKEN=sk-test-SYNTHETIC-0000 LAB_ALPHA=lab=only"
                            }})
                        } else {
                            json!({"type":"response", "seq":1, "id":request["id"],
                                    "payload":fixture["direct_reply"]})
                        };
                        peer.send(Message::text(response.to_string())).await.unwrap();
                    });
                    details
                })
                .await
                .expect("typed lookup did not finish")
            });
            if failure {
                assert!(details.is_none());
            } else {
                let details = details.expect("typed fixture details");
                assert!(!details.records.is_empty());
                assert!(!details.arguments.is_empty());
                assert_private_absent(&format!("{details:?}"));
                for arguments in details.arguments {
                    assert_private_absent(&arguments.lines.join("\n"));
                }
            }
        }

        let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
        let received = requests.clone();
        let responder = rt.spawn(async move {
            let mut seq = 2;
            while let Some(Ok(message)) = peer.next().await {
                let Ok(request) = serde_json::from_str::<Value>(message.to_text().unwrap_or_default()) else {
                    continue;
                };
                let Some(method) = request["method"].as_str() else { continue };
                received.lock().unwrap().push(request.clone());
                let payload = match method {
                    "help.all" => json!({"methods": [
                        {"name":"com.superlogical.terminal.program_resume_records"},
                        {"name":"program_resume_records"},
                        {"name":" PROGRAM_RESUME_RECORDS "},
                        {"name":"block.method"}, {"name":"client.action"}, {"name":"session.list"}
                    ], "block_types":[{"methods":[
                        {"name":"program_resume_records", "invoke":{
                            "method":" COM.SUPERLOGICAL.TERMINAL.PROGRAM_RESUME_RECORDS "
                        }}
                    ]}]}),
                    "session.list" => json!({"sessions":[]}),
                    "block.method" => json!({"value":"normal-block"}),
                    "client.action" => json!({"client_actions":[], "result":{"value":"normal-action"}}),
                    _ => json!({}),
                };
                seq += 1;
                peer.send(Message::text(
                    json!({
                        "type":"response", "seq":seq, "id":request["id"], "payload":payload
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            }
        });
        let diag = app.update(|cx| {
            ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx)).unwrap();
            let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
            diag.update(cx, |diag, window, cx| diag.navigate(Page::Api, window, cx)).unwrap();
            diag
        });
        let settle = |app: &mut gpui_kit::TestApp| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                app.run_until_parked();
                rt.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
                app.run_until_parked();
                if app.update(|cx| {
                    let diag = diag.read(cx).unwrap();
                    matches!(diag.api.methods, Methods::Ready(_)) && diag.selection.pending_call().is_none()
                }) {
                    break;
                }
                assert!(Instant::now() < deadline, "console did not finish its ordinary calls");
            }
        };
        settle(app);
        let ticket = app.update(|cx| {
            diag.update(cx, |diag, window, cx| {
                let ticket = diag.selection.ticket().expect("live fixture workspace");
                let names = [
                    "program_resume_records",
                    "com.superlogical.terminal.program_resume_records",
                    " PROGRAM_RESUME_RECORDS ",
                    " COM.SUPERLOGICAL.TERMINAL.PROGRAM_RESUME_RECORDS ",
                ];
                let mut rejected = Vec::new();
                for name in names {
                    rejected.push((name, json!({"session_id":SESSION, "block_id":BLOCK, "args":{}}).to_string()));
                    for (wrapper, key) in [
                        ("block.method", "method"),
                        (" BLOCK.METHOD ", "method"),
                        ("client.action", "action"),
                        (" CLIENT.ACTION ", "action"),
                    ] {
                        let mut payload = json!({"session_id":SESSION, "block_id":BLOCK, "args":{}});
                        payload[key] = json!(name);
                        rejected.push((wrapper, payload.to_string()));
                    }
                }
                for (wrapper, key) in [("block.method", "method"), ("client.action", "action")] {
                    let mut payload = json!({"session_id":SESSION, "block_id":BLOCK, "args":{}});
                    payload[key] = json!("program_resume_records");
                    rejected.push((wrapper, payload.to_string().replace("program_resume", r"program_\u0072esume")));
                }
                // Direct names must also get the fixed refusal before parsing invalid input.
                rejected.push((names[0], "not JSON".into()));
                for (method, payload) in &rejected {
                    diag.api.method_input.update(cx, |input, cx| input.set_value(*method, window, cx));
                    diag.api.payload_input.update(cx, |input, cx| input.set_value(payload.clone(), window, cx));
                    diag.send(ticket, window, cx);
                    assert!(diag.selection.pending_call().is_none());
                    let call = &diag.selection.log.calls[0];
                    assert_eq!(call.outcome, Outcome::Error);
                    assert_eq!(call.text, model::PRIVATE_DETAILS_REFUSAL);
                    assert!(call.details.is_none());
                }
                assert_eq!(diag.selection.log.calls.len(), rejected.len());
                diag.api.query = "program_resume".into();
                assert!(diag.api.completions().is_empty());
                diag.api.query = "block.".into();
                assert_eq!(diag.api.completions(), ["block.method"]);
                diag.api.query = "client.".into();
                assert_eq!(diag.api.completions(), ["client.action"]);
                ticket
            })
            .unwrap()
        });
        for (method, payload, expected) in [
            ("session.list", json!({}), json!({"sessions":[]})),
            (
                "block.method",
                json!({"session_id":SESSION, "block_id":BLOCK, "method":"ports", "args":{}}),
                json!({"value":"normal-block"}),
            ),
            (
                "client.action",
                json!({"session_id":SESSION, "block_id":BLOCK, "action":"fixture.benign", "args":{}}),
                json!({"client_actions":[], "result":{"value":"normal-action"}}),
            ),
        ] {
            app.update(|cx| {
                diag.update(cx, |diag, window, cx| {
                    diag.api.method_input.update(cx, |input, cx| input.set_value(method, window, cx));
                    diag.api.payload_input.update(cx, |input, cx| input.set_value(payload.to_string(), window, cx));
                    diag.send(ticket, window, cx);
                    assert!(diag.selection.pending_call().is_some());
                })
                .unwrap();
            });
            settle(app);
            app.update(|cx| {
                let call = &diag.read(cx).unwrap().selection.log.calls[0];
                assert_eq!(call.method, method);
                assert_eq!(call.outcome, Outcome::Reply);
                assert_eq!(serde_json::from_str::<Value>(&call.text).unwrap(), expected);
            });
        }
        app.update(|cx| {
            diag.update(cx, |diag, _, cx| {
                let history = format!("{:?}", diag.selection.log);
                assert_private_absent(&history);
                assert!(!history.contains("fixture.py") && !history.contains("--restored"));
                for call in diag.selection.log.calls.clone() {
                    for text in std::iter::once(call.text).chain(call.details) {
                        assert_private_absent(&model::fenced_code(&text));
                        diag.copy(text.clone(), "fixture reply", cx);
                        let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
                        assert_eq!(copied, text);
                        assert_private_absent(&copied);
                    }
                }
            })
            .unwrap();
        });
        control.close();
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), control.wait_closed()).await }).unwrap();
        app.update(|cx| {
            diag.update(cx, |diag, window, cx| {
                diag.api.method_input.update(cx, |input, cx| input.set_value("fixture.offline", window, cx));
                diag.api.payload_input.update(cx, |input, cx| input.set_value("", window, cx));
                assert!(diag.live_workspace(ticket, cx).is_none());
                diag.send(ticket, window, cx);
                assert!(diag.selection.ticket().is_none());
                assert!(diag.selection.pending_call().is_none());
            })
            .unwrap();
        });
        let transcript = requests.lock().unwrap();
        assert!(transcript.iter().any(|request| request["method"] == "session.list"));
        assert!(transcript.iter().any(|request| request["method"] == "block.method"));
        assert!(transcript.iter().any(|request| request["method"] == "client.action"));
        assert_eq!(
            transcript
                .iter()
                .filter(|request| {
                    rex_core::program_resume::is_details_request(
                        request["method"].as_str().unwrap(),
                        &request["payload"],
                    )
                })
                .count(),
            0,
            "generic console lookup reached the fixture"
        );
        assert!(transcript.iter().all(|request| request["method"] != "fixture.offline"));
        responder.abort();
    });
}

#[::core::prelude::v1::test]
fn api_log_omits_the_revision_the_connection_adds_to_block_rows() {
    use crate::workspace::tests::{
        accept_test_peer_with_revision, install_test_terminal_control, with_test_clipboard_workspace,
    };
    use futures::{SinkExt as _, StreamExt as _};
    use tokio_tungstenite::tungstenite::Message;

    with_test_clipboard_workspace(
        module_path!(),
        "api_log_omits_the_revision_the_connection_adds_to_block_rows",
        |ws, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (control, mut peer) = rt.block_on(async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let (control, peer) = tokio::join!(
                    rex_core::control::Control::connect(&endpoint),
                    accept_test_peer_with_revision(&listener, false, 47),
                );
                (control.unwrap().0, peer)
            });
            app.update(|cx| {
                ws.update(cx, |ws, _, _| {
                    install_test_terminal_control(ws, control.clone(), rt.handle().clone(), |err| panic!("{err}"));
                })
                .unwrap()
            });
            assert_eq!(control.connection_info().unwrap().revision, 47);
            let reply = json!({
                "session_id": "fixture", "revision": 1, "windows": [{
                    "window_id": "one", "layers": [{"kind": "tiled", "blocks": [{
                        "block_id": "pane", "flavor": "org.example.pane", "ui": ["example-canvas"]
                    }]}]
                }]
            });
            let reply_for_peer = reply.clone();
            let responder = rt.spawn(async move {
                let mut seq = 2;
                while let Some(Ok(message)) = peer.next().await {
                    let Ok(request) = serde_json::from_str::<Value>(message.to_text().unwrap_or_default()) else {
                        continue;
                    };
                    let Some(method) = request["method"].as_str() else { continue };
                    let payload = match method {
                        "help.all" => json!({"methods": [{"name": "session.view"}]}),
                        "session.view" => reply_for_peer.clone(),
                        _ => json!({}),
                    };
                    seq += 1;
                    peer.send(Message::text(
                        json!({
                            "type": "response", "seq": seq, "id": request["id"], "payload": payload
                        })
                        .to_string(),
                    ))
                    .await
                    .unwrap();
                }
            });
            let diag = app.update(|cx| {
                ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx))
                    .unwrap();
                let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
                diag.update(cx, |diag, window, cx| diag.navigate(Page::Api, window, cx)).unwrap();
                diag
            });
            let settle = |app: &mut gpui_kit::TestApp| {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    app.run_until_parked();
                    rt.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
                    app.run_until_parked();
                    if app.update(|cx| {
                        let diag = diag.read(cx).unwrap();
                        matches!(diag.api.methods, Methods::Ready(_)) && diag.selection.pending_call().is_none()
                    }) {
                        break;
                    }
                    assert!(Instant::now() < deadline, "console did not finish its ordinary calls");
                }
            };
            settle(app);
            let ticket = app.update(|cx| {
                diag.update(cx, |diag, window, cx| {
                    let ticket = diag.selection.ticket().expect("live fixture workspace");
                    diag.api.method_input.update(cx, |input, cx| input.set_value("session.view", window, cx));
                    diag.api
                        .payload_input
                        .update(cx, |input, cx| input.set_value(r#"{"session_id":"fixture"}"#, window, cx));
                    diag.send(ticket, window, cx);
                    assert!(diag.selection.pending_call().is_some());
                    ticket
                })
                .unwrap()
            });
            let _ = ticket;
            settle(app);
            app.update(|cx| {
                let call = &diag.read(cx).unwrap().selection.log.calls[0];
                assert_eq!(call.method, "session.view");
                assert_eq!(call.outcome, Outcome::Reply);
                assert_eq!(serde_json::from_str::<Value>(&call.text).unwrap(), reply);
                assert!(!call.text.contains("client_api_revision"), "{}", call.text);
            });
            control.close();
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), control.wait_closed()).await.unwrap() });
            responder.abort();
        },
    );
}

#[::core::prelude::v1::test]
fn a_stale_ticket_cannot_query_the_reconnected_peer() {
    use crate::workspace::tests::{
        accept_test_peer, accept_test_terminal_generation, install_test_terminal_peer_with_report, with_test_workspace,
    };
    use futures::StreamExt as _;

    with_test_workspace(module_path!(), "a_stale_ticket_cannot_query_the_reconnected_peer", |ws, cx| {
        let (rt, listener, peer, ctl) = ws
            .update(cx, |ws, _, _| {
                let (rt, listener, peer) = install_test_terminal_peer_with_report(ws, |error| panic!("{error}"));
                (rt, listener, peer, ws.installed_control().unwrap().clone())
            })
            .unwrap();
        ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx)).unwrap();
        let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
        let stale = diag.read(cx).unwrap().selection.ticket().unwrap();
        assert_eq!(stale.connection.epoch, 1);
        drop(peer);
        let mut replacement = rt.block_on(async {
            let peer = accept_test_peer(&listener, false).await;
            tokio::time::timeout(Duration::from_secs(5), ctl.wait_up()).await.unwrap();
            peer
        });
        assert!(ctl.is_up());
        assert_eq!(ctl.connection(), 2);

        diag.update(cx, |diag, window, cx| {
            diag.api.method_input.update(cx, |input, cx| input.set_value("fixture.stale", window, cx));
            diag.send(stale, window, cx);
            assert!(diag.selection.ticket().is_none(), "WELCOME alone does not make a console target");
            assert!(diag.selection.pending_call().is_none());
        })
        .unwrap();
        ws.update(cx, |ws, _, _| accept_test_terminal_generation(ws, false)).unwrap();
        diag.update(cx, |diag, window, cx| {
            diag.send(stale, window, cx);
            assert!(diag.selection.pending_call().is_none());
            let current = diag.selection.ticket().unwrap();
            assert_eq!(current.workspace, stale.workspace);
            assert_eq!(current.connection.control, stale.connection.control);
            assert_eq!(current.connection.epoch, 2);
            diag.api.method_input.update(cx, |input, cx| input.set_value("fixture.current", window, cx));
            diag.api.payload_input.update(cx, |input, cx| input.set_value(r#"{"session_id":"fixture"}"#, window, cx));
            diag.send(current, window, cx);
            assert!(diag.selection.pending_call().is_some());
        })
        .unwrap();
        let requests = rt.block_on(async {
            let mut requests = Vec::new();
            let result = tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(Ok(message)) = replacement.next().await {
                    if let Ok(text) = message.to_text()
                        && let Ok(request) = serde_json::from_str::<Value>(text)
                        && let Some(method) = request["method"].as_str()
                    {
                        requests.push((method.to_owned(), request["payload"].clone()));
                        if method == "fixture.current" {
                            return;
                        }
                    }
                }
                panic!("replacement disconnected before the current request");
            })
            .await;
            result.expect("replacement did not receive the current request");
            requests
        });
        assert_eq!(requests, vec![("fixture.current".to_owned(), json!({"session_id":"fixture"}))]);
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn server_page_reads_facts_without_retaining_pairing() {
    let status = json!({"api_revision": 31, "started_at": "1970-01-01T00:00:00Z", "session_count": 2});
    let version = json!({"rex_version": "fixture", "commit": "fixture-commit", "platform": "linux"});
    let clients = json!({"clients": [{}, {}, {}]});
    let facts = server_facts(None, Ok(status.clone()), Ok(version.clone()), Ok(clients.clone()));
    let mut with_pairing = status;
    with_pairing["pairing"] = json!({"state": "on", "request": {"code": "987654"}});
    let mut paired_clients = clients;
    paired_clients["clients"][0]["principal"] =
        json!({"kind": "paired_device", "transport": "pairing", "display": "Fixture Tablet"});
    assert_eq!(server_facts(None, Ok(with_pairing), Ok(version), Ok(paired_clients)), facts);
    assert_eq!(facts.version_label(), "fixture");
    assert_eq!(facts.offered(), "r0–r31");
    assert_eq!(facts.sessions, Some(2));
    assert_eq!(facts.clients, Some(3));
}

#[::core::prelude::v1::test]
fn server_page_reads_the_build_range_from_version_alone() {
    let failed = || Err(anyhow::anyhow!("fixture read failed"));
    let version = json!({"api_min_revision": 21, "api_revision": 31});
    let facts = server_facts(None, failed(), Ok(version), failed());
    assert_eq!(facts.offered(), "r21–r31");
}

#[::core::prelude::v1::test]
fn server_page_keeps_the_status_floor_when_version_omits_it() {
    let status = json!({"api_min_revision": 21, "api_revision": 31});
    let version = json!({"api_revision": 31});
    let facts = server_facts(None, Ok(status), Ok(version), Err(anyhow::anyhow!("fixture read failed")));
    assert_eq!(facts.offered(), "r21–r31");
}

#[::core::prelude::v1::test]
fn api_send_never_dispatches_bootstrap_on_the_workspace() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};
    use futures::StreamExt as _;

    with_test_workspace(module_path!(), "api_send_never_dispatches_bootstrap_on_the_workspace", |ws, cx| {
        let (rt, mut peer) = ws.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
        ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx)).unwrap();
        let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
        diag.update(cx, |diag, window, cx| {
            let ticket = diag.selection.ticket().unwrap();
            diag.api.method_input.update(cx, |input, cx| input.set_value("session.bootstrap", window, cx));
            diag.api.payload_input.update(cx, |input, cx| {
                input.set_value(r#"{"event_scope":"all","attach_session_ids":[]}"#, window, cx)
            });
            diag.send(ticket, window, cx);
            diag.load_methods(cx);
        })
        .unwrap();
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(Ok(message)) = peer.next().await {
                    let Ok(request) = serde_json::from_str::<Value>(message.to_text().unwrap_or_default()) else {
                        continue;
                    };
                    assert_ne!(request["method"], "session.bootstrap");
                    if request["method"] == "help.all" {
                        return;
                    }
                }
                panic!("fixture disconnected before the ordinary request");
            })
            .await
            .unwrap();
        });
        diag.update(cx, |diag, _, _| {
            assert_eq!(diag.selection.log.calls.len(), 1);
            assert_eq!(diag.selection.log.calls[0].outcome, Outcome::Error);
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn api_send_refuses_undoable_closes_on_the_workspace_client() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};

    with_test_workspace(module_path!(), "api_send_refuses_undoable_closes_on_the_workspace_client", |ws, cx| {
        let _peer = ws.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
        ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx)).unwrap();
        let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
        diag.update(cx, |diag, window, cx| {
            let ticket = diag.selection.ticket().unwrap();
            for method in ["block.close", "session.close_window", "session.destroy"] {
                diag.api.method_input.update(cx, |input, cx| input.set_value(method, window, cx));
                for payload in [r#"{"undoable_for_secs":600}"#, r#"{"undoable":true}"#] {
                    diag.api.payload_input.update(cx, |input, cx| input.set_value(payload, window, cx));
                    diag.send(ticket, window, cx);
                    assert!(diag.selection.pending_call().is_none());
                    assert!(diag.selection.log.calls[0].text.contains("Close Pane"));
                }
            }
            diag.api.payload_input.update(cx, |input, cx| input.set_value(r#"{"undoable":false}"#, window, cx));
            diag.send(ticket, window, cx);
            assert!(diag.selection.pending_call().is_some());
        })
        .unwrap();
    });
}

#[::core::prelude::v1::test]
fn api_send_never_dispatches_device_pairing() {
    use crate::workspace::tests::{install_test_terminal_peer, with_test_workspace};
    use futures::StreamExt as _;

    with_test_workspace(module_path!(), "api_send_never_dispatches_device_pairing", |ws, cx| {
        let (rt, mut peer) = ws.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
        ws.update(cx, |ws, window, cx| ws.command_in(crate::workspace::Command::Diagnostics, window, cx)).unwrap();
        let diag = cx.windows().iter().find_map(|w| w.downcast::<DiagnosticsWindow>()).unwrap();
        let methods = [
            "server.pairing.open",
            "server.pairing.confirm",
            "server.pairing.reject",
            "server.pairing.close",
            "server.pairing.remove",
        ];
        let local_errors = diag
            .update(cx, |diag, window, cx| {
                let ticket = diag.selection.ticket().unwrap();
                for method in methods {
                    let (typed, payload) = if method == "server.pairing.open" {
                        ("  server.pairing.open  ", r#"{"name":"synthetic-payload"}"#)
                    } else {
                        (method, "synthetic-payload is not JSON")
                    };
                    diag.api.method_input.update(cx, |input, cx| input.set_value(typed, window, cx));
                    diag.api.payload_input.update(cx, |input, cx| input.set_value(payload, window, cx));
                    diag.send(ticket, window, cx);
                }
                // The peer must be connected and receiving a known request for zero to mean anything.
                diag.load_methods(cx);
                diag.selection.log.calls.clone()
            })
            .unwrap();
        let requests = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut requests = Vec::new();
                while let Some(Ok(message)) = peer.next().await {
                    if let Ok(text) = message.to_text()
                        && let Ok(request) = serde_json::from_str::<Value>(text)
                        && let Some(method) = request["method"].as_str()
                    {
                        requests.push(method.to_owned());
                        if method == "help.all" {
                            return requests;
                        }
                    }
                }
                panic!("fixture disconnected before the ordinary request");
            })
            .await
            .expect("fixture did not receive the ordinary request")
        });
        assert_eq!(requests.iter().filter(|method| methods.contains(&method.as_str())).count(), 0, "{requests:?}");
        assert_eq!(local_errors.len(), methods.len());
        for (call, method) in local_errors.iter().rev().zip(methods) {
            assert_eq!(call.method, method);
            assert_eq!(call.outcome, Outcome::Error);
            assert!(!call.text.contains("synthetic-payload"));
            assert!(call.text.contains("Device pairing"));
        }
    });
}

/// The Mac opens Diagnostics with ⇧⌘, which this client gives to Settings.
/// The free chord this app uses is Ctrl+Shift+Alt+D, and it runs the
/// window rather than a Settings page.
#[::core::prelude::v1::test]
fn the_default_key_runs_the_diagnostics_window() {
    let keymap = crate::keybind::Keymap::default();
    let keystroke = Keystroke {
        modifiers: Modifiers { control: true, alt: true, shift: true, ..Modifiers::default() },
        key: "d".to_owned(),
        key_char: None,
    };
    assert_eq!(keymap.lookup(&keystroke), Some(crate::workspace::Command::Diagnostics));
    let entry = crate::commands::by_shortcut("client.diagnostics").expect("the registry names it");
    assert_eq!(entry.scope, crate::commands::Scope::App);
    assert!(entry.row);
}

#[::core::prelude::v1::test]
fn a_failed_call_and_the_focused_receipt_heading_read() {
    use crate::{
        marks::test_tones::{ToneProbe, faint_tones},
        workspace::tests::test_workspace_child,
    };
    if !test_workspace_child(module_path!(), "a_failed_call_and_the_focused_receipt_heading_read", |_, _| {}) {
        return;
    }
    for theme in [false, true].map(faint_tones) {
        let mut probe = ToneProbe::new();
        let shown = theme.clone();
        let window =
            probe.open([860.0, 1400.0], |window, cx| DiagnosticsWindow::new(None, Page::Api, shown, window, cx));
        let rest = probe.check(window, theme.chrome);
        window
            .update(&mut probe.app, |diag, _, cx| {
                let now = std::time::SystemTime::now();
                diag.selection.log.error("session.list", now, Default::default(), "Lab failure");
                cx.notify();
            })
            .unwrap();
        let failed = probe.check(window, theme.chrome);
        assert!(failed > rest, "the outcome's label");
        window
            .update(&mut probe.app, |diag, window, cx| {
                diag.navigate(Page::Server, window, cx);
                diag.receipt.focus.focus(window, cx);
                cx.notify();
            })
            .unwrap();
        probe
            .app
            .update_window(window.into(), |_, window, cx| {
                window.dispatch_keystroke(Keystroke::parse("shift").unwrap(), cx);
            })
            .unwrap();
        assert_eq!(probe.check(window, theme.chrome), 1 + "Localconnectionreceipt".len());
    }
}
