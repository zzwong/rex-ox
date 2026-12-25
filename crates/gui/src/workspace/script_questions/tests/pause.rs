use super::*;
use crate::workspace::tests::{bootstrap_test_terminal_peer, drag_resize, show_test_snapshot};
use gpui_kit::{Modifiers, ModifiersChangedEvent, PlatformInput, TestApp, WindowHandle};

fn interrupted(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut TestApp)) {
    with_test_clipboard_workspace_at(module_path!(), name, "/lab/question.sock", |owner, app| {
        allow_local_questions();
        let _peer = app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    let peer = bootstrap_test_terminal_peer(ws);
                    show_question(ws, window, cx);
                    peer
                })
                .unwrap()
        });
        type_keys(owner, app, &["d"]);
        app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    assert_eq!(ws.palette.as_ref().unwrap().query(cx), "d");
                    ws.prompt_ended(ws.accepted_epoch(), &json!({"call_id":"question"}), cx);
                    ws.settle_prompts(window, cx);
                    assert!(ws.surface.focus.is_focused(window));
                })
                .unwrap()
        });
        test(owner, app);
    });
}

#[test]
fn a_pane_key_extends_the_pause_until_half_a_second_of_quiet() {
    interrupted("a_pane_key_extends_the_pause_until_half_a_second_of_quiet", |owner, app| {
        let start = app.update(|cx| owner.read(cx).unwrap().surface.question_pause.as_ref().unwrap().last);
        type_keys(owner, app, &["q"]);
        app.update(|cx| {
            owner
                .update(cx, |ws, window, _| {
                    let last = ws.surface.question_pause.as_ref().unwrap().last;
                    assert!(last > start);
                    assert!(ws.paused_pane(window, last + Duration::from_millis(499)).is_some());
                    assert!(ws.paused_pane(window, last + Duration::from_millis(500)).is_none());
                })
                .unwrap()
        });
        expect_pane_key(owner, app);
    });
}

#[test]
fn a_discarded_press_cannot_repeat_after_the_pause() {
    interrupted("a_discarded_press_cannot_repeat_after_the_pause", |owner, app| {
        type_keys(owner, app, &["k"]);
        app.update(|cx| {
            owner
                .update(cx, |ws, window, _| {
                    assert!(ws.paused_pane(window, Instant::now() + QUESTION_PAUSE).is_none());
                })
                .unwrap();
            let repeat = gpui_kit::KeyDownEvent {
                keystroke: gpui_kit::Keystroke::parse("k").unwrap(),
                is_held: true,
                prefer_character_input: false,
            };
            drag_resize::input(owner, cx, [PlatformInput::KeyDown(repeat)]);
            assert!(owner.read(cx).unwrap().script_questions.queue.last_key.is_none());
        });
        expect_pane_key(owner, app);
    });
}

fn follow_up(name: &str, waiting: bool, shortcut: bool) {
    interrupted(name, |owner, app| {
        app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    if waiting {
                        ws.note_pane_key();
                    }
                    let request = json!({"call_id":"second", "prompt":{"kind":"input", "title":"Follow up"}});
                    ws.prompt_requested(ws.accepted_epoch(), &request, Instant::now(), window, cx);
                    ws.settle_prompts(window, cx);
                    assert_eq!(ws.has_waiting_question(), waiting);
                    if waiting && !shortcut {
                        assert!(ws.open_waiting_question(window, cx));
                    }
                })
                .unwrap()
        });
        if shortcut {
            type_keys(owner, app, &["ctrl-shift-p"]);
        }
        type_keys(owner, app, &["o", "r", "a", "n", "g", "e"]);
        app.update(|cx| {
            let ws = owner.read(cx).unwrap();
            let card = ws.palette.as_ref().expect("follow-up question");
            assert_eq!(card.query(cx), "orange");
            assert_eq!(card.chosen(), Some(crate::palette::Action::Answer(Answer::Text("orange".into()))));
        });
    });
}

#[test]
fn an_automatic_follow_up_accepts_typing() {
    follow_up("an_automatic_follow_up_accepts_typing", false, false);
}

#[test]
fn a_waiting_question_accepts_typing() {
    follow_up("a_waiting_question_accepts_typing", true, false);
}

#[test]
fn the_waiting_shortcut_still_opens_the_question() {
    follow_up("the_waiting_shortcut_still_opens_the_question", true, true);
}

#[test]
fn a_new_field_accepts_typing_and_returning_to_the_pane_ends_the_pause() {
    interrupted("a_new_field_accepts_typing_and_returning_to_the_pane_ends_the_pause", |owner, app| {
        type_keys(owner, app, &["ctrl-shift-p", "z"]);
        app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    assert_eq!(ws.palette.as_ref().unwrap().query(cx), "z");
                    ws.dismiss_palette(window, cx);
                })
                .unwrap()
        });
        expect_pane_key(owner, app);
    });
}

fn expect_pane_key(owner: WindowHandle<Workspace>, app: &mut TestApp) {
    type_keys(owner, app, &["z"]);
    app.update(|cx| {
        let ws = owner.read(cx).unwrap();
        assert!(ws.script_questions.queue.last_key.is_some(), "the pane did not receive Z");
    });
}

#[test]
fn a_click_in_the_same_pane_ends_the_pause() {
    interrupted("a_click_in_the_same_pane_ends_the_pause", |owner, app| {
        type_keys(owner, app, &[]);
        app.update(|cx| {
            let at = owner
                .update(cx, |_, window, _| {
                    gpui_kit::point(window.viewport_size().width / 2., window.viewport_size().height / 2.)
                })
                .unwrap();
            drag_resize::input(owner, cx, [drag_resize::motion(at, None), drag_resize::down(at), drag_resize::up(at)]);
        });
        expect_pane_key(owner, app);
    });
}

#[test]
fn moving_focus_to_another_pane_ends_the_pause() {
    interrupted("moving_focus_to_another_pane_ends_the_pause", |owner, app| {
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    let mut view = ws.snapshot().raw().clone();
                    view["windows"][0]["layers"][0]["blocks"].as_array_mut().unwrap().push(json!({"block_id":"b2"}));
                    view["windows"][0]["focused_block_id"] = json!("b2");
                    show_test_snapshot(ws, view);
                    assert_eq!(ws.chosen_pane(), Some("b2"));
                })
                .unwrap()
        });
        expect_pane_key(owner, app);
    });
}

#[test]
fn a_late_view_after_pane_closure_protects_the_automatic_fallback() {
    interrupted("a_late_view_after_pane_closure_protects_the_automatic_fallback", |owner, app| {
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    let mut view = ws.snapshot().raw().clone();
                    view["windows"][0]["layers"][0]["blocks"][0]["block_id"] = json!("survivor");
                    view["windows"][0]["focused_block_id"] = json!("survivor");
                    show_test_snapshot(ws, view);
                    ws.take_keymap(
                        &json!({"bindings": [{"keys": ["f9"], "action": "pane.send_key", "args": {"key": "f5"}}]}),
                    );
                })
                .unwrap()
        });
        type_keys(owner, app, &["q", "f9"]);
        app.update(|cx| {
            let ws = owner.read(cx).unwrap();
            assert_eq!(ws.chosen_pane(), Some("survivor"));
            assert!(ws.script_questions.queue.last_key.is_none());
            assert!(ws.toast.as_ref().is_some_and(|t| t.text.contains("question ended")));
        });
    });
}

#[test]
fn switching_tabs_and_back_ends_the_pause() {
    interrupted("switching_tabs_and_back_ends_the_pause", |owner, app| {
        for tab in ["w2", "w1"] {
            app.update(|cx| {
                owner
                    .update(cx, |ws, _, _| {
                        let mut view = crate::workspace::tests::focused_pane_view("com.superlogical.terminal.shell");
                        let second = json!({"window_id":"w2", "focused_block_id":"b2", "layers":[{"blocks":[{"block_id":"b2"}]}]});
                        view["windows"].as_array_mut().unwrap().push(second);
                        view["active_window_id"] = json!(tab);
                        show_test_snapshot(ws, view);
                    })
                    .unwrap()
            });
            type_keys(owner, app, &[]);
        }
        expect_pane_key(owner, app);
    });
}

#[test]
fn selecting_a_session_ends_the_pause_even_with_matching_ids() {
    interrupted("selecting_a_session_ends_the_pause_even_with_matching_ids", |owner, app| {
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    let view = ws.snapshot().raw().clone();
                    crate::workspace::tests::show_test_session(ws, "other");
                    show_test_snapshot(ws, view);
                })
                .unwrap()
        });
        expect_pane_key(owner, app);
    });
}

#[test]
fn leaving_the_window_and_returning_ends_the_pause() {
    interrupted("leaving_the_window_and_returning_ends_the_pause", |owner, app| {
        let other = app.update(|cx| {
            let rt = owner.read(cx).unwrap().rt.clone();
            crate::workspace::tests::open_test_workspace_at(&rt, "/lab/other.sock", cx)
        });
        for window in [other, owner] {
            app.update(|cx| window.update(cx, |_, w, _| w.activate_window()).unwrap());
            app.run_until_parked();
        }
        expect_pane_key(owner, app);
    });
}

#[test]
fn modifiers_alone_do_not_count_as_typing() {
    interrupted("modifiers_alone_do_not_count_as_typing", |owner, app| {
        app.update(|cx| {
            for modifiers in [Modifiers::shift(), Modifiers::control(), Modifiers::alt()] {
                drag_resize::input(
                    owner,
                    cx,
                    [modifiers, Modifiers::default()].map(|modifiers| {
                        PlatformInput::ModifiersChanged(ModifiersChangedEvent {
                            modifiers,
                            capslock: Default::default(),
                        })
                    }),
                );
            }
            assert!(owner.read(cx).unwrap().toast.is_none());
        });
        type_keys(owner, app, &["q"]);
        app.update(|cx| {
            assert!(owner.read(cx).unwrap().toast.as_ref().is_some_and(|t| t.text.contains("question ended")))
        });
    });
}
