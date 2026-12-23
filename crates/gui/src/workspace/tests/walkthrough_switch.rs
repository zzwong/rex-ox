use super::*;

fn walkthrough() -> Value {
    let mut view = view("source", "walk", &["walk"], 1);
    view["windows"][0]["layers"][0]["blocks"][0]["flavor"] = json!(crate::onboarding::FLAVOR);
    view
}

#[::core::prelude::v1::test]
fn queued_walkthrough_exit_closes_only_after_landing() {
    let name = "queued_walkthrough_exit_closes_only_after_landing";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                for case in ["tab queued", "first attach refused", "last attach refused"] {
                    let _rx = fixture(ws, &rt, &ctl);
                    ws.onboarding_steps.insert("walk".into(), String::new());
                    ws.on_view(walkthrough());
                    if case == "tab queued" {
                        ws.switch_to("refused".into());
                    }
                    ws.onboarding_return = Some("destination".into());
                    ws.finish_onboarding(window, cx);
                    if case == "tab queued" {
                        ws.go_to_tab(TabTarget::Last, SwitchIntent::Chosen);
                    } else if case == "first attach refused" {
                        ws.request_session_switch("unanswered".into(), None);
                    }
                    let fail = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
                        ws.on_msg(
                            Msg::SwitchFailed {
                                control_id: ws.incarnation(),
                                connection: ctl.connection(),
                                seq: ws.switches.attempt.unwrap(),
                                target: ws.switches.destination.clone(),
                                error: Some("refused".into()),
                                attach_outcome: None,
                            },
                            cx,
                        );
                        assert_eq!(ws.shown_id(), "source");
                    };
                    fail(ws, cx);
                    if case == "last attach refused" {
                        assert!(!ws.is_switching());
                        ws.switch_to("destination".into());
                    }
                    let landed = ws.switches.destination.clone().unwrap();
                    let (mut msg, mut handoff) =
                        late_reply(ws.incarnation(), ctl.connection(), ws.switches.attempt.unwrap(), None);
                    if let Msg::Switched { session_id, view, .. } = &mut msg {
                        session_id.clone_from(&landed);
                        view["session_id"] = json!(landed);
                    }
                    ws.on_msg(msg, cx);
                    assert_eq!(ws.shown_id(), landed);
                    if case == "last attach refused" {
                        assert!(matches!(handoff.try_recv(), Ok(SwitchHandoff::Shown(None))));
                    } else {
                        assert!(matches!(handoff.try_recv(), Ok(SwitchHandoff::Shown(Some(_)))), "{case}");
                    }
                    assert!(ws.onboarding_done.is_none());
                }
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn same_session_reopen_does_not_arm_walkthrough_cleanup() {
    let name = "same_session_reopen_does_not_arm_walkthrough_cleanup";
    with_test_workspace(module_path!(), name, |handle, app| {
        let rt = Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _, _peer) = rt.block_on(test_control_peer());
        handle
            .update(app, |ws, window, cx| {
                let _rx = fixture(ws, &rt, &ctl);
                ws.onboarding_steps.insert("walk".into(), String::new());
                ws.on_view(walkthrough());
                ws.sessions.entries.retain(|s| s.id == "source");
                ws.show_session("source".into(), crate::workspace::switching::SessionTarget::Restored);
                assert!(ws.is_switching());
                ws.finish_onboarding(window, cx);
                assert!(ws.onboarding_done.is_none());
            })
            .unwrap();
        ctl.close();
    });
}

#[::core::prelude::v1::test]
fn walkthrough_cleanup_rereads_clients_blocks_and_tabs() {
    let name = "walkthrough_cleanup_rereads_clients_blocks_and_tabs";
    with_test_workspace(module_path!(), name, |handle, app| {
        for case in ["hold", "last", "split", "tab", "detached", "client", "read refused", "walkthrough alone"] {
            let rt = Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _, mut peer) = rt.block_on(test_control_peer());
            let (attachments, mut rx) = handle
                .update(app, |ws, window, cx| {
                    let rx = fixture(ws, &rt, &ctl);
                    ws.onboarding_steps.insert("walk".into(), String::new());
                    ws.on_view(walkthrough());
                    if case == "hold" {
                        rt.block_on(async {
                            ws.attachments
                                .as_ref()
                                .unwrap()
                                .begin(ctl.connection())
                                .await
                                .unwrap()
                                .finish_close("block.close", "source", Duration::from_secs(60), (Ok(json!({})), None))
                                .await
                                .unwrap();
                        });
                    }
                    if case == "last" {
                        ws.sessions.entries.retain(|s| s.id == "source");
                    } else {
                        ws.onboarding_return = Some("destination".into());
                    }
                    ws.finish_onboarding(window, cx);
                    if case == "last" {
                        ws.finish_onboarding(window, cx);
                        assert!(ws.onboarding_done.is_some(), "a second Skip must keep the exit already started");
                    }
                    (ws.attachments.clone().unwrap(), rx)
                })
                .unwrap();
            let switched = rt.block_on(async {
                if case == "last" {
                    let create =
                        tokio::time::timeout(Duration::from_secs(4), peer.next()).await.unwrap().unwrap().unwrap();
                    let create: Value = serde_json::from_str(&create.into_text().unwrap()).unwrap();
                    assert_eq!(create["method"], "session.create");
                    respond(&mut peer, create["id"].clone(), json!({"payload":{"session_id":"destination"}})).await;
                }
                let attach = request(&mut peer, "session.attach", json!({"session_id":"destination"})).await;
                respond(&mut peer, attach, json!({"payload":{"view":destination()}})).await;
                tokio::time::timeout(Duration::from_secs(4), rx.recv()).await.unwrap().unwrap()
            });
            assert!(matches!(switched, Msg::Switched { .. }));
            deliver(handle, app, switched);
            rt.block_on(async {
                let source = json!({"session_id":"source"});
                let leave = if case == "hold" { "session.disown_block" } else { "session.detach" };
                let mut calls = vec![(leave, source.clone(), json!({"payload":{}}))];
                if case != "hold" {
                    // The attach reply can outlive a newly created destination.
                    let mut sessions = vec![json!({"session_id":"source"})];
                    if case != "last" {
                        sessions.push(json!({"session_id":"destination"}));
                    }
                    calls.push(("session.list", json!({}), json!({"payload":{"sessions":sessions}})));
                }
                if !matches!(case, "hold" | "last") {
                    let clients = if case == "client" { json!([{"client_id":"peer"}]) } else { json!([]) };
                    calls.push(("session.list_clients", source.clone(), json!({"payload":{"clients":clients}})));
                }
                if !matches!(case, "hold" | "last" | "client") {
                    let mut blocks = vec![json!({"block_id":"walk"})];
                    if matches!(case, "detached" | "split") {
                        blocks.push(json!({"block_id":"work"}));
                    }
                    let list = if case == "read refused" {
                        json!({"error":{"code":"busy"}})
                    } else {
                        json!({"payload":{"blocks":blocks}})
                    };
                    calls.push(("session.list_blocks", source.clone(), list));
                }
                if matches!(case, "tab" | "walkthrough alone") {
                    let mut fresh = walkthrough();
                    if case == "tab" {
                        fresh["revision"] = json!(2);
                        fresh["windows"].as_array_mut().unwrap().push(json!({"window_id":"other","layers":[]}));
                    }
                    calls.push(("session.view", source.clone(), json!({"payload":fresh})));
                }
                if case == "walkthrough alone" {
                    calls.push(("session.destroy", source, json!({"payload":{}})));
                }
                let run = async {
                    for (method, payload, answer) in calls {
                        let id = request(&mut peer, method, payload).await;
                        respond(&mut peer, id, answer).await;
                    }
                    tokio::select! {
                        biased;
                        frame = peer.next() => panic!("{case}: unexpected cleanup request {frame:?}"),
                        done = attachments.begin(ctl.connection()) => { assert!(done.is_ok()); }
                    }
                };
                tokio::time::timeout(Duration::from_secs(4), run).await.unwrap();
            });
            ctl.close();
        }
    });
}
