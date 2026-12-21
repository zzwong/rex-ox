use super::*;

fn with_hold_test(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut TestApp)) {
    with_hold_test_at(module_path!(), name, test);
}

#[::core::prelude::v1::test]
fn tab_window_composition_below_the_floor_commits_nowhere() {
    with_hold_test("tab_window_composition_below_the_floor_commits_nowhere", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        paint(app, presenter);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        age(app, owner, surface);
        drain(app, owner);
        app.update(|cx| {
            presenter
                .update(cx, |this, window, cx| {
                    this.focus.focus(window, cx);
                    this.replace_and_mark_text_in_range(None, "´", None, window, cx);
                })
                .unwrap()
        });
        admit(app, owner, hold_view(2, ALT));
        paint(app, presenter);
        app.update(|cx| {
            presenter.update(cx, |this, window, cx| this.replace_text_in_range(None, "é", window, cx)).unwrap()
        });
        tab_key(app, presenter, "f6", 72, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f6", "press")]));
    });
}

#[::core::prelude::v1::test]
fn discarded_main_press_does_not_repeat_after_last_presenter_restores() {
    with_hold_test("discarded_main_press_does_not_repeat_after_last_presenter_restores", |owner, app| {
        paint_main(app, owner);
        let mut main = main_move(owner, app, false);
        main_key(app, owner, "f5", 71, "press");
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), Some(1));
        main.rt.block_on(refuse_request_with(&mut main.peer, &main.focus, "bad_request"));
        pump_messages(&main.rt, &mut main.messages, owner, app);
        drain(app, owner);
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None);
        assert_main_press_does_not_repeat_after_restore(owner, app, main, 3, "f5", 71);
    });
}

#[::core::prelude::v1::test]
fn floor_refused_main_press_does_not_repeat_after_last_presenter_restores() {
    floor_refused_main_press_does_not_repeat(
        "floor_refused_main_press_does_not_repeat_after_last_presenter_restores",
        "f5",
        71,
        json!({}),
    );
}

#[::core::prelude::v1::test]
fn floor_refused_forwarded_press_does_not_repeat_after_last_presenter_restores() {
    floor_refused_main_press_does_not_repeat(
        "floor_refused_forwarded_press_does_not_repeat_after_last_presenter_restores",
        "alt-f6",
        72,
        json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}),
    );
}

fn floor_refused_main_press_does_not_repeat(name: &str, chord: &'static str, code: u32, keymap: Value) {
    with_hold_test(name, |owner, app| {
        paint_main(app, owner);
        let mut main = main_move(owner, app, false);
        paint_main(app, owner);
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    ws.take_keymap(&keymap);
                    announce_before_expiry(ws, 2);
                })
                .unwrap()
        });
        age(app, owner, SurfaceKey::Main);
        main_key(app, owner, chord, code, "press");
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None);
        assert!(app.update(|cx| owner.read(cx).unwrap().directional_floor_pending(SurfaceKey::Main)));
        assert!(main.rt.block_on(keys_sent(&mut main.peer)).is_empty());
        admit(app, owner, main_view(2, TARGET));
        paint_main(app, owner);
        main.rt.block_on(refuse_request_with(&mut main.peer, &main.focus, "bad_request"));
        pump_messages(&main.rt, &mut main.messages, owner, app);
        assert_main_press_does_not_repeat_after_restore(owner, app, main, 3, chord, code);
    });
}

#[::core::prelude::v1::test]
fn deferred_forwarded_press_refused_by_the_floor_does_not_repeat_after_restore() {
    with_hold_test("deferred_forwarded_press_refused_by_the_floor_does_not_repeat_after_restore", |owner, app| {
        paint_main(app, owner);
        let mut main = main_move(owner, app, false);
        paint_main(app, owner);
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}))
                })
                .unwrap()
        });
        age(app, owner, SurfaceKey::Main);
        drain(app, owner);
        main_key(app, owner, "alt-f6", 72, "press");
        assert!(main.rt.block_on(keys_sent(&mut main.peer)).is_empty(), "the binding waits behind the move");
        main.rt.block_on(answer_request(&mut main.peer, &main.focus, json!({"revision": 4})));
        let submission = main.rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(3), main.messages.recv()).await.unwrap().unwrap()
        });
        assert!(matches!(submission, Msg::SubmitSurface(_)));
        app.run_until_parked();
        app.update(|cx| {
            owner
                .update(cx, |ws, _, cx| {
                    assert!(ws.directional_floor_pending(SurfaceKey::Main));
                    ws.on_msg(submission, cx);
                })
                .unwrap()
        });
        assert!(main.rt.block_on(keys_sent(&mut main.peer)).is_empty(), "the floor refuses the deferred press");
        admit(app, owner, main_view(4, TARGET));
        paint_main(app, owner);
        assert_main_press_does_not_repeat_after_restore(owner, app, main, 5, "alt-f6", 72);
    });
}

fn assert_main_press_does_not_repeat_after_restore(
    owner: WindowHandle<Workspace>,
    app: &mut TestApp,
    main: MainMove,
    restored_revision: u64,
    chord: &'static str,
    code: u32,
) {
    let MainMove { rt, mut messages, mut peer, .. } = main;
    app.update(|cx| {
        owner
            .update(cx, |ws, _, cx| {
                ws.restore_presented_tab(ws.presented_tab("peer").unwrap(), cx);
                assert!(ws.post_restore.is_some());
            })
            .unwrap()
    });
    let restore = rt.block_on(next_input(&mut peer));
    assert_eq!(restore["method"], "session.view");
    let mut restored = main_view(restored_revision, TARGET);
    for block in restored["windows"][1]["layers"][0]["blocks"].as_array_mut().unwrap() {
        block["ui"] = json!(["terminal"]);
    }
    rt.block_on(answer_request(&mut peer, &restore, restored));
    pump(&rt, &mut messages, owner, app);
    paint_main(app, owner);
    app.update(|cx| {
        owner
            .update(cx, |ws, window, cx| {
                assert!(ws.post_restore.is_none());
                assert!(!ws.main_stage_requires_address());
                assert_eq!(ws.chosen_pane(), Some(TARGET));
                assert!(ws.is_terminal_block(TARGET));
                assert!(!ws.displayed.awaiting_view_paint());
                ws.surface.focus.focus(window, cx);
            })
            .unwrap()
    });
    main_raw_key(app, owner, chord, code, true);
    assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[]), "the discarded press must not repeat");
    main_raw_key(app, owner, chord, code, false);
    main_raw_key(app, owner, chord, code, true);
    let keys = rt.block_on(keys_sent(&mut peer));
    let name = Keystroke::parse(chord).unwrap().key;
    assert_eq!(keys.len(), 2);
    assert_eq!((&*keys[0].1, &*keys[0].2), (name.as_str(), "press"));
    assert_eq!((&*keys[1].1, &*keys[1].2), (name.as_str(), "repeat"));
}

fn main_raw_key(app: &mut TestApp, owner: WindowHandle<Workspace>, chord: &'static str, code: u32, is_held: bool) {
    app.update(|cx| {
        owner
            .update(cx, |ws, window, cx| {
                terminal_keys::TEST_DOWN.set(Some(code));
                let keystroke = Keystroke::parse(chord).unwrap();
                ws.on_key_down(&KeyDownEvent { keystroke, is_held, prefer_character_input: false }, window, cx);
                terminal_keys::TEST_DOWN.set(None);
            })
            .unwrap()
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_commits_the_first_printable_key_after_expiry() {
    with_hold_test("quick_terminal_commits_the_first_printable_key_after_expiry", |owner, app| {
        let MainMove { rt, mut peer, .. } = main_move(owner, app, true);
        paint_main(app, owner);
        age(app, owner, SurfaceKey::Main);
        app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    ws.surface.focus.focus(window, cx);
                    assert!(window.is_window_active());
                    let mut keystroke = Keystroke::parse("a").unwrap();
                    keystroke.key_char = Some("a".into());
                    terminal_keys::TEST_DOWN.set(Some(38));
                    ws.on_key_down(
                        &KeyDownEvent { keystroke, is_held: false, prefer_character_input: false },
                        window,
                        cx,
                    );
                    ws.replace_text_in_range(None, "a", window, cx);
                    terminal_keys::TEST_DOWN.set(None);
                })
                .unwrap()
        });
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "key_a", "press")]));
    });
}

fn start_main_composition(app: &mut TestApp, owner: WindowHandle<Workspace>) {
    app.update(|cx| {
        owner
            .update(cx, |ws, window, cx| {
                ws.surface.focus.focus(window, cx);
                ws.replace_and_mark_text_in_range(None, "´", None, window, cx);
            })
            .unwrap()
    });
}

fn commit_main_composition(app: &mut TestApp, owner: WindowHandle<Workspace>) {
    app.update(|cx| owner.update(cx, |ws, window, cx| ws.replace_text_in_range(None, "é", window, cx)).unwrap());
}

#[::core::prelude::v1::test]
fn quick_terminal_composition_after_expiry_waits_for_announced_view() {
    with_hold_test("quick_terminal_composition_after_expiry_waits_for_announced_view", |owner, app| {
        let MainMove { rt, mut peer, .. } = main_move_past_alt(owner, app, true);
        app.update(|cx| owner.update(cx, |ws, _, _| announce_before_expiry(ws, 4)).unwrap());
        age(app, owner, SurfaceKey::Main);
        start_main_composition(app, owner);
        drain(app, owner);
        admit(app, owner, main_view(4, ALT));
        paint_main(app, owner);
        drain(app, owner);
        commit_main_composition(app, owner);
        main_key(app, owner, "f6", 72, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f6", "press")]));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_commits_the_first_composition_after_expiry_without_a_newer_view() {
    with_hold_test("quick_terminal_commits_the_first_composition_after_expiry_without_a_newer_view", |owner, app| {
        let MainMove { rt, mut peer, .. } = main_move(owner, app, true);
        paint_main(app, owner);
        age(app, owner, SurfaceKey::Main);
        start_main_composition(app, owner);
        commit_main_composition(app, owner);
        main_key(app, owner, "f6", 72, "press");
        rt.block_on(async {
            let commit = next_input(&mut peer).await;
            assert_eq!(commit["method"], "client.key");
            assert_eq!(commit["payload"]["block_id"], TARGET);
            assert_eq!(commit["payload"]["key"]["text"], "é");
            assert_eq!(commit["payload"]["key"]["action"], "press");
            answer_request(&mut peer, &commit, json!({"handled": false})).await;
            expect_key(&mut peer, TARGET, "f6", "press").await;
        });
    });
}

fn announce_before_expiry(ws: &mut Workspace, revision: u64) {
    ws.displayed.announce("fixture", revision);
    assert!(ws.displayed.begin_refresh().is_some());
}

#[::core::prelude::v1::test]
fn quick_terminal_waits_for_a_view_announced_just_before_expiry() {
    with_hold_test("quick_terminal_waits_for_a_view_announced_just_before_expiry", |owner, app| {
        let MainMove { rt, mut peer, .. } = main_move(owner, app, true);
        paint_main(app, owner);
        app.update(|cx| owner.update(cx, |ws, _, _| announce_before_expiry(ws, 2)).unwrap());
        age(app, owner, SurfaceKey::Main);
        main_key(app, owner, "f6", 72, "press");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "the refresh grace period must not allow stale typing");
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        main_key(app, owner, "f7", 73, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
    });
}

#[::core::prelude::v1::test]
fn tab_window_waits_for_a_view_announced_just_before_expiry() {
    with_hold_test("tab_window_waits_for_a_view_announced_just_before_expiry", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, .. } = tab_window_move(owner, app);
        paint(app, presenter);
        app.update(|cx| owner.update(cx, |ws, _, _| announce_before_expiry(ws, 2)).unwrap());
        age(app, owner, surface);
        tab_key(app, presenter, "f6", 72, false);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "an announced view must fence stale typing");
        admit(app, owner, hold_view(2, ALT));
        paint(app, presenter);
        tab_key(app, presenter, "f7", 73, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
    });
}

#[::core::prelude::v1::test]
fn tab_window_resumes_typing_after_an_unanswered_move() {
    with_hold_test("tab_window_resumes_typing_after_an_unanswered_move", |owner, app| {
        let TabWindow { rt, mut peer, presenter, surface, .. } = tab_window_move(owner, app);
        paint(app, presenter);
        tab_key(app, presenter, "f5", 71, false);
        age(app, owner, surface);
        tab_key(app, presenter, "f6", 72, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "f6", "press")]));
    });
}

#[::core::prelude::v1::test]
fn tab_window_resumes_typing_after_bad_request() {
    with_hold_test("tab_window_resumes_typing_after_bad_request", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        rt.block_on(refuse_request_with(&mut peer, &focus, "bad_request"));
        pump_messages(&rt, &mut messages, owner, app);
        app.run_until_parked();
        let notice = pane_notice(app, owner, surface);
        age(app, owner, surface);
        drain(app, owner);
        paint(app, presenter);
        tab_key(app, presenter, "f6", 72, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "f6", "press")]));
        assert_eq!(notice, Some(KEYS_NOT_SENT), "the refusal must wake the hold before its deadline");
    });
}

#[::core::prelude::v1::test]
fn tab_window_resumes_typing_on_a_peers_newer_view() {
    with_hold_test("tab_window_resumes_typing_on_a_peers_newer_view", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        admit(app, owner, hold_view(3, TARGET));
        paint(app, presenter);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        tab_key(app, presenter, "f6", 72, false);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a newer view is not proof of the move");
        age(app, owner, surface);
        drain(app, owner);
        paint(app, presenter);
        tab_key(app, presenter, "f7", 73, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "f7", "press")]));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_resumes_at_expiry_if_no_newer_view_is_known() {
    with_hold_test("quick_terminal_resumes_at_expiry_if_no_newer_view_is_known", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, true);
        paint_main(app, owner);
        main_key(app, owner, "f5", 71, "press");
        age(app, owner, SurfaceKey::Main);
        main_key(app, owner, "f6", 72, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(TARGET, "f6", "press")]));

        rt.block_on(answer_request(&mut peer, &focus, json!({"revision": 2})));
        pump(&rt, &mut messages, owner, app);
        main_key(app, owner, "f7", 73, "press");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a late reply must still raise the floor");
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        main_key(app, owner, "f8", 74, "press");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f8", "press")]));
    });
}

fn main_held_repeats_follow_press(name: &str, quick: bool) {
    with_hold_test(name, move |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, quick);
        main_key(app, owner, "f5", 71, "press");
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        main_key(app, owner, "f5", 71, "repeat");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 2}));
        drain(app, owner);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press"), (ALT, "f5", "repeat")]));
        main_key(app, owner, "f5", 71, "repeat");
        main_key(app, owner, "f5", 71, "release");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "repeat"), (ALT, "f5", "release")]));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_held_repeats_follow_the_press() {
    main_held_repeats_follow_press("quick_terminal_held_repeats_follow_the_press", true);
}

#[::core::prelude::v1::test]
fn main_with_presenters_held_repeats_follow_the_press() {
    main_held_repeats_follow_press("main_with_presenters_held_repeats_follow_the_press", false);
}

#[::core::prelude::v1::test]
fn quick_terminal_repress_repeats_after_discarding_an_older_press() {
    with_hold_test("quick_terminal_repress_repeats_after_discarding_an_older_press", |owner, app| {
        let MainMove { rt, mut peer, focus, .. } = main_move_past_alt(owner, app, true);
        main_key(app, owner, "f6", 72, "press");
        main_key(app, owner, "f6", 72, "release");
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), Some(2));
        admit(app, owner, main_view(4, ALT));
        paint_main(app, owner);
        app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    let mut reply = ws.directional_hold_reply(SurfaceKey::Main);
                    // Keep the reply and the next press in one UI turn so the wakeup cannot drain the hold first.
                    rt.block_on(async {
                        answer_request(&mut peer, &focus, json!({"revision": 2})).await;
                        tokio::time::timeout(std::time::Duration::from_secs(2), reply.wait_for(Option::is_some))
                            .await
                            .unwrap()
                            .unwrap();
                    });
                    assert_eq!(ws.directional_hold_len(SurfaceKey::Main), Some(2));
                    terminal_keys::TEST_DOWN.set(Some(72));
                    let keystroke = Keystroke::parse("f6").unwrap();
                    ws.on_key_down(
                        &KeyDownEvent { keystroke, is_held: false, prefer_character_input: false },
                        window,
                        cx,
                    );
                    terminal_keys::TEST_DOWN.set(None);
                    assert_eq!(ws.directional_hold_len(SurfaceKey::Main), None);
                })
                .unwrap()
        });
        main_raw_key(app, owner, "f6", 72, true);
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), None);
        assert_eq!(toast(app, owner).as_deref(), Some(OTHER_PANE));
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f6", "press"), (ALT, "f6", "repeat")]));
    });
}

#[::core::prelude::v1::test]
fn quick_terminal_held_send_key_binding_repeats_the_bound_key() {
    with_hold_test("quick_terminal_held_send_key_binding_repeats_the_bound_key", |owner, app| {
        paint_main(app, owner);
        let MainMove { rt, mut messages, mut peer, focus, .. } = main_move(owner, app, true);
        let keymap = json!({"bindings":[{"keys":["f9"],"action":"pane.send_key","args":{"key":"f5"}}]});
        app.update(|cx| owner.update(cx, |ws, _, _| ws.take_keymap(&keymap)).unwrap());
        main_key(app, owner, "f9", 75, "press");
        main_key(app, owner, "f9", 75, "repeat");
        assert_eq!(hold_len(app, owner, SurfaceKey::Main), Some(2));
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
        reply(&rt, &mut peer, &mut messages, owner, app, SurfaceKey::Main, &focus, json!({"revision": 2}));
        admit(app, owner, main_view(2, ALT));
        paint_main(app, owner);
        drain(app, owner);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press"), (ALT, "f5", "repeat")]));
        main_key(app, owner, "f9", 75, "repeat");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "repeat")]));

        app.update(|cx| owner.update(cx, |ws, _, _| ws.take_keymap(&json!({}))).unwrap());
        main_key(app, owner, "f9", 75, "repeat");
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty(), "a retired binding must not repeat the raw key");
        app.update(|cx| owner.update(cx, |ws, _, _| ws.take_keymap(&keymap)).unwrap());
        main_key(app, owner, "f9", 75, "release");
        main_key(app, owner, "f9", 75, "press");
        main_key(app, owner, "f9", 75, "repeat");
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press"), (ALT, "f5", "repeat")]));
    });
}

#[::core::prelude::v1::test]
fn pane_window_held_repeats_follow_the_press() {
    with_hold_test("pane_window_held_repeats_follow_the_press", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = pane_window_move(owner, app);
        tab_key(app, presenter, "f5", 71, false);
        tab_key(app, presenter, "f5", 71, true);
        tab_release(app, presenter, "f5", 71);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        admit(app, owner, split_float_view(2, ALT, true));
        assert_eq!(
            rt.block_on(keys_sent(&mut peer)),
            key_list(&[(ALT, "f5", "press"), (ALT, "f5", "repeat"), (ALT, "f5", "release")])
        );
    });
}
