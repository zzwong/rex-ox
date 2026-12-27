use super::*;
use crate::{
    keys::{self, AltGr},
    workspace::tests::{open_test_workspace, test_workspace_child},
};
use gpui_kit::TestApp;

#[::core::prelude::v1::test]
fn tab_window_scoped_key_waits_for_the_named_destination() {
    with_hold_test_at(module_path!(), "tab_window_scoped_key_waits_for_the_named_destination", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        let with_creator = |mut view: Value| {
            view["windows"][1]["layers"][0]["blocks"][1]["creator_name"] = json!("example.files");
            view
        };
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    show_test_snapshot(ws, with_creator(ws.snapshot().raw().clone()));
                    ws.take_keymap(&json!({"bindings":[
                        {"keys":["f5"], "block_type":"example.files", "action":"example.files.rename"},
                        {"keys":["f5"], "action":"pane.zoom"},
                    ]}));
                })
                .unwrap()
        });
        tab_key(app, presenter, "f5", 71, false);
        tab_release(app, presenter, "f5", 71);
        assert_eq!(hold_len(app, owner, surface), Some(2));
        rt.block_on(expect_nothing(&mut peer));
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision":2}));
        admit(app, owner, with_creator(hold_view(2, ALT)));
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press"), (ALT, "f5", "release")]));
    });
}

fn fixture(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut TestApp)) {
    if !test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    let mut app = TestApp::with_text_system_and_assets(
        std::sync::Arc::new(gpui_kit::NoopTextSystem::new()),
        std::sync::Arc::new(crate::icons::AppIcons),
    );
    let owner = app.update(|cx| open_test_workspace(rt.handle(), cx));
    app.update(|cx| {
        owner
            .update(cx, |ws, window, cx| {
                window.activate_window();
                ws.surface.focus.focus(window, cx);
                ws.clock = std::time::Instant::now();
            })
            .unwrap()
    });
    test(owner, &mut app);
}

#[::core::prelude::v1::test]
fn a_returning_pane_needs_a_new_selection_in_its_window() {
    with_hold_test_at(module_path!(), "a_returning_pane_needs_a_new_selection_in_its_window", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = pane_window_move(owner, app);
        admit(app, owner, split_float_view(2, ALT, true));
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        drain(app, owner);
        tab_key(app, presenter, "f5", 71, false);
        tab_release(app, presenter, "f5", 71);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f5", "press"), (ALT, "f5", "release")]));

        admit(app, owner, split_float_view(3, TARGET, false));
        admit(app, owner, split_float_view(4, ALT, true));
        tab_key(app, presenter, "f6", 72, false);
        assert!(rt.block_on(keys_sent(&mut peer)).is_empty());
        app.update(|cx| {
            owner
                .update(cx, |ws, _, _| {
                    let (tx, mut jobs) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    ws.with_surface(surface, |ws| {
                        assert!(ws.surface.presenter_pane_focus.as_ref().unwrap().needs_reselection);
                        ws.focus_presented_pane(ALT);
                    })
                    .unwrap();
                    let Ordered::Focus { completed: Some(choice), .. } = jobs.try_recv().unwrap() else {
                        panic!("expected a new pane choice")
                    };
                    choice.finish_revision(Ok(Some(4)));
                })
                .unwrap();
        });
        tab_key(app, presenter, "f6", 72, true);
        tab_release(app, presenter, "f6", 72);
        tab_key(app, presenter, "f7", 73, false);
        assert_eq!(rt.block_on(keys_sent(&mut peer)), key_list(&[(ALT, "f7", "press")]));
    });
}

#[::core::prelude::v1::test]
fn refused_forwarded_press_cannot_repeat() {
    fixture("refused_forwarded_press_cannot_repeat", |owner, app| {
        let (_rt, _peer, mut ordered) = app.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    let (rt, _, peer) = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, main_view(1, TARGET));
                    present(ws, "peer", cx);
                    ws.take_keymap(&json!({"bindings":[{"keys":["alt+f6"],"action":crate::actions::KEY_FORWARD}]}));
                    let (tx, ordered) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    window.activate_window();
                    ws.surface.focus.focus(window, cx);
                    (rt, peer, ordered)
                })
                .unwrap()
        });
        main_key(app, owner, "alt-f6", 72, "press");
        let Ok(first @ Ordered::BindingKey { .. }) = ordered.try_recv() else {
            panic!("the first press must have been queued");
        };
        assert!(app.read(|cx| owner.read(cx).unwrap().main_window_input_pending()));
        main_key(app, owner, "alt-f6", 72, "release");
        main_key(app, owner, "alt-f6", 72, "press");
        assert!(ordered.try_recv().is_err(), "the second press must be refused");
        assert!(app.read(|cx| owner.read(cx).unwrap().repeat_for("f6", None).is_none()), "refused press can repeat");
        drop(first);
    });
}

#[::core::prelude::v1::test]
fn tab_window_holds_literal_altgr_repeats_without_sending_a_release() {
    fixture("tab_window_holds_literal_altgr_repeats_without_sending_a_release", |owner, app| {
        let TabWindow { rt, mut messages, mut peer, presenter, surface, focus } = tab_window_move(owner, app);
        app.update(|cx| {
            presenter
                .update(cx, |this, window, cx| {
                    let mut keystroke = Keystroke::parse("q").unwrap();
                    keystroke.key_char = Some("@".into());
                    terminal_keys::TEST_DOWN.set(Some(24));
                    keys::TEST_PHYSICAL.set(Some(keys::physical(24, u32::from('q'), false, Some(AltGr::Text))));
                    for is_held in [false, true, true] {
                        this.key_down(
                            &KeyDownEvent { keystroke: keystroke.clone(), is_held, prefer_character_input: false },
                            window,
                            cx,
                        );
                    }
                    keys::TEST_PHYSICAL.set(None);
                    terminal_keys::TEST_DOWN.set(None);
                })
                .unwrap()
        });
        tab_release(app, presenter, "q", 24);
        assert_eq!(hold_len(app, owner, surface), Some(4), "three literal keys and their local key-up");
        admit(app, owner, hold_view(2, ALT));
        paint(app, presenter);
        reply(&rt, &mut peer, &mut messages, owner, app, surface, &focus, json!({"revision": 2}));
        drain(app, owner);
        rt.block_on(async {
            for action in ["press", "repeat", "repeat"] {
                let request = next_input(&mut peer).await;
                assert_eq!(request["method"], "client.key", "{request}");
                assert_eq!(request["payload"]["block_id"], ALT, "{request}");
                let key = &request["payload"]["key"];
                assert_eq!(key["key"], "unidentified");
                assert_eq!(key["text"], "@");
                assert_eq!(key["action"], action);
                answer_request(&mut peer, &request, json!({"handled": false})).await;
            }
            expect_nothing(&mut peer).await;
        });
    });
}
