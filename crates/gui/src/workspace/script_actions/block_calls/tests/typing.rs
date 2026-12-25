use std::time::Instant;

use gpui_kit::EntityInputHandler;

use super::*;

fn prepare(handle: WindowHandle<Workspace>, cx: &mut App) {
    handle
        .update(cx, |ws, window, cx| {
            show_two_panes(ws);
            ws.local_server = ws.endpoint().to_owned();
            ws.surface.window_active = true;
            ws.surface.focus.focus(window, cx);
        })
        .unwrap();
}

fn question() -> Value {
    json!({"session_id":"fixture", "block_id":"b1", "call_id":"name", "action":"com.example.lab.ask",
        "prompt":{"kind":"input", "value":"file"}})
}

fn ask(handle: WindowHandle<Workspace>, cx: &mut App, payload: Value) {
    handle
        .update(cx, |ws, window, cx| {
            ws.prompt_requested(ws.accepted_epoch(), &payload, Instant::now(), window, cx);
            ws.settle_prompts(window, cx);
        })
        .unwrap();
}

#[test]
fn early_typing_edits_the_actions_own_field() {
    with_lab_at(74, "typing::early_typing_edits_the_actions_own_field", |handle, cx, mut lab| {
        prepare(handle, cx);
        run(handle, cx, "ask");
        lab.expect_client_action("ask", "b1");
        handle
            .update(cx, |ws, _, cx| {
                for key in [RexKey::typed('q'), RexKey::typed('x'), RexKey::named("backspace"), RexKey::typed('é')] {
                    ws.send_key(key, cx);
                }
            })
            .unwrap();
        ask(handle, cx, question());
        handle
            .update(cx, |ws, _, cx| {
                assert!(ws.has_script_question_card());
                assert_eq!(ws.palette.as_ref().unwrap().query(cx), "fileqé");
            })
            .unwrap();
        lab.quiet();
    });
}

fn answer_key(name: &str, key: &'static str, result: Value) {
    with_lab_at(74, name, move |handle, cx, mut lab| {
        prepare(handle, cx);
        run(handle, cx, "ask");
        let action = lab.expect_client_action("ask", "b1");
        handle
            .update(cx, |ws, window, cx| {
                ws.replace_text_in_range(None, "入力", window, cx);
                ws.send_key(RexKey::named(key), cx);
                ws.send_key(RexKey { action: "repeat", ..RexKey::named(key) }, cx);
                ws.send_key(RexKey::typed('z'), cx);
            })
            .unwrap();
        lab.answer(&action, json!({"payload":{}}));
        ask(handle, cx, question());
        let reply = lab.rt.block_on(async { timeout(WAIT, request(&mut lab.peer)).await.unwrap() });
        assert_eq!(reply["method"], "client.reply");
        assert_eq!(reply["payload"], json!({"call_id":"name", "result":result}));
        assert_eq!(lab.next()["payload"]["key"]["text"], "z");
        lab.release(handle, cx);
        lab.quiet();
    });
}

#[test]
fn committed_text_and_early_enter_answer_once() {
    answer_key("typing::committed_text_and_early_enter_answer_once", "enter", json!({"text":"file入力"}));
}

#[test]
fn early_escape_cancels_without_sending_the_draft() {
    answer_key("typing::early_escape_cancels_without_sending_the_draft", "escape", json!({"cancelled":true}));
}

#[test]
fn other_questions_cannot_take_the_keys() {
    with_lab_at(74, "typing::other_questions_cannot_take_the_keys", |handle, cx, mut lab| {
        prepare(handle, cx);
        run(handle, cx, "ask");
        let action = lab.expect_client_action("ask", "b1");
        for (i, field) in ["session_id", "block_id", "action"].into_iter().enumerate() {
            let mut other = question();
            other[field] = json!("other");
            other["call_id"] = json!(i.to_string());
            ask(handle, cx, other);
            if i == 0 {
                type_x(handle, cx);
            }
            handle.update(cx, |ws, _, _| assert!(!ws.has_script_question_card())).unwrap();
        }
        ask(handle, cx, question());
        lab.answer(&action, json!({"payload":{}}));
        lab.release(handle, cx);
        handle
            .update(cx, |ws, window, cx| {
                for i in 0..3 {
                    ws.prompt_ended(ws.accepted_epoch(), &json!({"call_id":i.to_string()}), cx);
                }
                assert!(ws.open_waiting_question(window, cx));
                assert_eq!(ws.palette.as_ref().unwrap().query(cx), "filex");
            })
            .unwrap();
        lab.quiet();
    });
}

#[test]
fn a_second_action_cannot_pass_the_first_actions_typing() {
    with_lab_at(74, "typing::a_second_action_cannot_pass_the_first_actions_typing", |handle, cx, mut lab| {
        prepare(handle, cx);
        run(handle, cx, "ten");
        let first = lab.expect_client_action("ten", "b1");
        type_x(handle, cx);
        press(handle, cx, "ten", true);
        run(handle, cx, "ask");
        handle.update(cx, |ws, _, cx| ws.send_key(RexKey::typed('q'), cx)).unwrap();
        lab.quiet();
        lab.answer(&first, json!({"error":{"code":"conflict", "message":"No"}}));
        lab.release(handle, cx);
        assert_eq!(lab.next()["payload"]["key"]["text"], "x");
        lab.expect_client_action("ask", "b1");
        ask(handle, cx, question());
        handle.update(cx, |ws, _, cx| assert_eq!(ws.palette.as_ref().unwrap().query(cx), "fileq")).unwrap();
        lab.quiet();
    });
}

#[test]
fn a_click_does_not_redirect_held_keys_or_delay_another_pane() {
    with_lab_at(74, "typing::a_click_does_not_redirect_held_keys_or_delay_another_pane", |handle, cx, mut lab| {
        prepare(handle, cx);
        run(handle, cx, "ten");
        let first = lab.expect_client_action("ten", "b1");
        type_x(handle, cx);
        handle
            .update(cx, |ws, _, cx| {
                ws.expect_pane_focus(Some("b2".into()), None).finish_revision(Ok(Some(3)));
                ws.send_key(RexKey::typed('y'), cx);
            })
            .unwrap();
        assert_eq!(lab.next()["payload"]["key"]["text"], "y");
        lab.answer(&first, json!({"payload":{}}));
        lab.release(handle, cx);
        let key = lab.next();
        assert_eq!(key["payload"]["block_id"], "b1");
        assert_eq!(key["payload"]["key"]["text"], "x");
        lab.quiet();
    });
}

#[test]
fn only_a_fresh_enter_accepts_the_matched_card_immediately() {
    with_lab_at(74, "typing::only_a_fresh_enter_accepts_the_matched_card_immediately", |handle, cx, mut lab| {
        prepare(handle, cx);
        run(handle, cx, "ask");
        lab.expect_client_action("ask", "b1");
        handle
            .update(cx, |ws, _, cx| {
                let mut select = RexKey::typed('a');
                select.ctrl = true;
                let mut repeat = RexKey::typed('q');
                repeat.action = "repeat";
                let mut held = RexKey::named("enter");
                held.action = "repeat";
                for key in [select, RexKey::typed('q'), repeat, held, RexKey::named("arrow_left"), RexKey::typed('z')] {
                    ws.send_key(key, cx);
                }
            })
            .unwrap();
        ask(handle, cx, question());
        handle
            .update(cx, |ws, window, cx| {
                assert_eq!(ws.palette.as_ref().unwrap().query(cx), "qzq");
                let now = Instant::now();
                ws.palette_enter_at(false, true, now, window, cx);
                assert!(ws.pending_action.is_none());
                ws.palette_enter_at(false, false, now, window, cx);
                assert!(ws.pending_action.is_some());
            })
            .unwrap();
        lab.quiet();
    });
}

#[test]
fn a_paste_stays_between_the_pane_keys_that_surround_it() {
    with_lab_at(74, "typing::a_paste_stays_between_the_pane_keys_that_surround_it", |handle, cx, mut lab| {
        prepare(handle, cx);
        run(handle, cx, "ten");
        let first = lab.expect_client_action("ten", "b1");
        type_x(handle, cx);
        handle
            .update(cx, |ws, _, cx| {
                ws.input.as_ref().unwrap().paste("fixture", "b1", "test", false);
                ws.send_key(RexKey::typed('y'), cx);
            })
            .unwrap();
        lab.quiet();
        lab.answer(&first, json!({"payload":{}}));
        lab.release(handle, cx);
        let key = lab.next();
        assert_eq!(key["payload"]["key"]["text"], "x");
        lab.answer(&key, json!({"payload":{}}));
        let paste = lab.expect_call("write");
        lab.answer(&paste, json!({"payload":{}}));
        assert_eq!(lab.next()["payload"]["key"]["text"], "y");
        lab.quiet();
    });
}

#[test]
fn losing_the_connection_discards_the_wait() {
    with_lab_at(74, "typing::losing_the_connection_discards_the_wait", |handle, cx, mut lab| {
        prepare(handle, cx);
        run(handle, cx, "ask");
        let first = lab.expect_client_action("ask", "b1");
        type_x(handle, cx);
        handle
            .update(cx, |ws, window, cx| {
                ws.on_event(rex_core::control::Event::Lost("fixture".into()), window, cx);
                assert!(ws.block_calls.typing_idle());
                assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), rex_core::input::CONNECTION_LOST);
                assert!(!ws.input.as_ref().unwrap().has_pending_input());
            })
            .unwrap();
        lab.answer(&first, json!({"payload":{}}));
        lab.release(handle, cx);
        lab.quiet();
    });
}

#[test]
fn typing_waits_for_an_action_but_not_for_ordinary_keys() {
    with_lab_at(74, "typing::typing_waits_for_an_action_but_not_for_ordinary_keys", |handle, cx, mut lab| {
        prepare(handle, cx);
        type_x(handle, cx);
        assert_eq!(lab.next()["method"], "client.key");
        run(handle, cx, "ten");
        let action = lab.expect_client_action("ten", "b1");
        type_x(handle, cx);
        lab.quiet();
        lab.answer(&action, json!({"payload":{}}));
        lab.release(handle, cx);
        let key = lab.next();
        assert_eq!(key["payload"]["block_id"], "b1");
        assert_eq!(key["payload"]["key"]["text"], "x");
        lab.quiet();
    });
}
