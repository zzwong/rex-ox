use super::*;
use crate::workspace::Command;

fn unnamed_move(name: &str, command: Command) {
    with_lab_at(73, name, move |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, cx| {
                show_two_panes(ws);
                if command == Command::NextTab {
                    change_view(ws, |view| {
                        view["windows"]
                            .as_array_mut()
                            .unwrap()
                            .push(json!({"window_id": "w2", "focused_block_id": "b3"}));
                    });
                }
                ws.command(command, cx);
                assert!(ws.input_pane_unnamed());
            })
            .unwrap();
        expect_refusal(handle, cx, "before the move names a pane");
        while let Some(rpc) = lab.next_within(QUIET) {
            assert_ne!(rpc["method"], "client.action", "{rpc}");
            assert_ne!(rpc["method"], "block.method", "{rpc}");
        }
    });
}

#[test]
fn next_pane_does_not_run_an_action_on_the_old_pane() {
    unnamed_move("focus::next_pane_does_not_run_an_action_on_the_old_pane", Command::CyclePane(true));
}

#[test]
fn directional_focus_does_not_run_an_action_on_the_old_pane() {
    unnamed_move("focus::directional_focus_does_not_run_an_action_on_the_old_pane", Command::Focus("right"));
}

#[test]
fn switching_tabs_does_not_run_an_action_on_the_old_pane() {
    unnamed_move("focus::switching_tabs_does_not_run_an_action_on_the_old_pane", Command::NextTab);
}

#[test]
fn splitting_does_not_run_an_action_on_the_old_pane() {
    unnamed_move("focus::splitting_does_not_run_an_action_on_the_old_pane", Command::SplitRight);
}

#[test]
fn a_confirmed_click_does_not_fall_back_to_the_old_view() {
    with_lab_at(73, "focus::a_confirmed_click_does_not_fall_back_to_the_old_view", |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, _| {
                show_two_panes(ws);
                paint(ws, "b1");
                ws.expect_pane_focus(Some("b2".into()), None).finish_revision(Ok(Some(3)));
                ws.displayed.announce("fixture", 3);
                ws.refresh_announced_view();
                std::thread::sleep(REFRESH_NOTICE_DELAY);
                assert_eq!(ws.target_block().as_deref(), Some("b1"));
            })
            .unwrap();
        run(handle, cx, "ask");
        type_x(handle, cx);
        lab.expect_client_action("ask", "b2");
        let key = lab.next();
        assert_eq!((&key["method"], &key["payload"]["block_id"]), (&json!("client.key"), &json!("b2")));
    });
}

#[test]
fn a_newer_announcement_prevents_falling_back_to_the_old_pane() {
    with_lab_at(73, "focus::a_newer_announcement_prevents_falling_back_to_the_old_pane", |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, _| {
                show_two_panes(ws);
                paint(ws, "b1");
                ws.expect_pane_focus(Some("b2".into()), None).finish_revision(Ok(Some(3)));
                ws.displayed.announce("fixture", 4);
                ws.refresh_announced_view();
            })
            .unwrap();
        expect_refusal(handle, cx, "the click is no longer the latest change");
        lab.quiet();
    });
}

#[test]
fn a_binding_with_arguments_cannot_use_the_previous_pane() {
    with_lab("focus::a_binding_with_arguments_cannot_use_the_previous_pane", |handle, cx, mut lab| {
        handle
            .update(cx, |ws, window, cx| {
                show_two_panes(ws);
                ws.submit_focus(FocusRequest::NextPane { wrap: true });
                ws.run_action(
                    "com.example.lab.ten",
                    Some(json!({"by": 4})),
                    ActionOrigin::Key(None),
                    false,
                    window,
                    cx,
                );
                assert!(ws.toast.take().unwrap().text.starts_with("Input wasn’t sent"));
            })
            .unwrap();
        assert_eq!(lab.next()["method"], "session.focus_next_pane");
        lab.quiet();
    });
}

fn typing_before_action(name: &str, revision: u64) {
    with_lab_at(revision, name, |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, cx| {
                show_two_panes(ws);
                ws.focus_pane("b2", cx);
                ws.send_key(RexKey::typed('j'), cx);
            })
            .unwrap();
        expect_refusal(handle, cx, "j is waiting for the click");
        type_x(handle, cx);
        let click = lab.next();
        assert_eq!(click["method"], "session.focus_block");
        lab.quiet();
        lab.answer(&click, json!({"payload": {"revision": 3}}));
        for letter in ["j", "x"] {
            let key = lab.next();
            assert_eq!(key["method"], "client.key");
            assert_eq!(key["payload"]["block_id"], "b2");
            assert_eq!(key["payload"]["key"]["text"], letter);
            lab.answer(&key, json!({"payload": {}}));
        }
        lab.quiet();
    });
}

#[test]
fn a_direct_call_after_a_click_cannot_wait_behind_another_panes_call() {
    with_lab("focus::a_direct_call_after_a_click_cannot_wait_behind_another_panes_call", |handle, cx, mut lab| {
        handle.update(cx, |ws, _, _| show_two_panes(ws)).unwrap();
        run(handle, cx, "bump");
        lab.expect_call("bump");
        handle.update(cx, |ws, _, cx| ws.focus_pane("b2", cx)).unwrap();
        expect_refusal(handle, cx, "typing would pass the waiting call");
        assert_eq!(waiting(handle, cx), 0);
    });
}

#[test]
fn typing_cannot_pass_a_queued_action_when_the_clicked_pane_is_painted() {
    let name = "focus::typing_cannot_pass_a_queued_action_when_the_clicked_pane_is_painted";
    with_lab(name, |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, _| {
                show_two_panes(ws);
                ws.call_ordered("fixture.hold", json!({}));
                ws.expect_pane_focus(Some("b2".into()), None).finish_revision(Ok(Some(3)));
                ws.creators = Default::default();
            })
            .unwrap();
        let hold = lab.next();
        assert_eq!(hold["method"], "fixture.hold");
        run(handle, cx, "ten");
        handle
            .update(cx, |ws, _, _| {
                change_view(ws, |view| view["windows"][0]["focused_block_id"] = json!("b2"));
                ws.reconcile_ordinary_pane_focus(3);
                paint(ws, "b2");
            })
            .unwrap();
        type_x(handle, cx);
        lab.quiet();
        lab.answer(&hold, json!({"payload": {}}));
        let action = lab.expect_client_action("ten", "b2");
        lab.answer(&action, json!({"payload": {}}));
        assert_eq!(lab.next()["payload"]["key"]["text"], "x");
    });
}

#[test]
fn a_remote_call_cannot_delay_a_local_action_until_after_its_text() {
    with_lab_at(73, "focus::a_remote_call_cannot_delay_a_local_action_until_after_its_text", |handle, cx, mut lab| {
        handle
            .update(cx, |ws, _, _| {
                show_two_panes(ws);
                change_view(ws, |view| view["windows"][0]["layers"][0]["blocks"][0]["host"] = json!("host:lab-beta"));
            })
            .unwrap();
        run(handle, cx, "bump");
        lab.expect_call("bump");
        handle.update(cx, |ws, _, cx| ws.focus_pane("b2", cx)).unwrap();
        let click = lab.next();
        assert_eq!(click["method"], "session.focus_block");
        run(handle, cx, "ask");
        type_x(handle, cx);
        lab.expect_client_action("ask", "b2");
        lab.answer(&click, json!({"payload": {"revision": 4}}));
        assert_eq!(lab.next()["payload"]["key"]["text"], "x");
    });
}

#[test]
fn a_direct_call_cannot_pass_a_waiting_key() {
    typing_before_action("focus::a_direct_call_cannot_pass_a_waiting_key", 69);
}

#[test]
fn a_named_action_cannot_pass_a_waiting_key() {
    typing_before_action("focus::a_named_action_cannot_pass_a_waiting_key", 73);
}
