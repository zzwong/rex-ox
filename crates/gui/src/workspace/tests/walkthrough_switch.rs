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
