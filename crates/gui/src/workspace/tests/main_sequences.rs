use super::{
    scoped_keys::{Fixture, with_fixture_in},
    *,
};

fn with_sequence(name: &str, run: impl FnOnce(Fixture, &mut App) + 'static) {
    with_fixture_in(module_path!(), name, false, move |f, app| {
        f.owner
            .update(app, |ws, _, _| {
                ws.take_keymap(&json!({
                    "modes":[{"name":"nav"}],
                    "bindings":[
                        {"keys":["ctrl+b","k"],"action":"client.mode.exit_all"},
                        {"keys":["ctrl+b","i"],"action":crate::hints::SHOW_KEY_HINTS},
                        {"keys":["ctrl+b","c"],"action":"client.tab.new"},
                        {"keys":["ctrl+b","s"],"action":"pane.split.right"},
                        {"keys":["ctrl+b","h"],"action":"pane.focus.left"}
                    ]
                }));
                ws.key_state.enter("nav", true);
            })
            .unwrap();
        run(f, app);
    });
}

fn prefix(f: &Fixture, app: &mut App) {
    f.key(app, "ctrl-b", 56, "press", None);
    f.key(app, "ctrl-b", 56, "release", None);
    assert_eq!(f.owner.read(app).unwrap().key_state.pending.len(), 1);
}

fn pointer(f: &Fixture, app: &mut App, button: Option<MouseButton>, card: bool) {
    app.update_window(f.input, |_, window, cx| {
        window.draw(cx).clear(cx);
        let size = window.viewport_size();
        let position = point(size.width / 2., if card { size.height - px(74.) } else { px(12.) });
        window.dispatch_event(
            match button {
                Some(button) => {
                    PlatformInput::MouseDown(MouseDownEvent { position, button, click_count: 1, ..Default::default() })
                }
                None => PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta: ScrollDelta::Lines(point(0., -1.)),
                    modifiers: Modifiers::default(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                }),
            },
            cx,
        );
    })
    .unwrap();
}

#[::core::prelude::v1::test]
fn a_press_even_on_chrome_cancels_the_sequence_but_not_the_mode() {
    let name = "a_press_even_on_chrome_cancels_the_sequence_but_not_the_mode";
    with_sequence(name, |mut f, app| {
        prefix(&f, app);
        pointer(&f, app, Some(MouseButton::Middle), false);
        assert!(f.owner.read(app).unwrap().key_state.pending.is_empty());
        f.focus(app, "b2");
        assert!(f.key(app, "k", 45, "press", Some("k")).0);
        f.key(app, "k", 45, "release", None);
        assert_eq!(f.owner.read(app).unwrap().key_state.modes.len(), 1);
        f.keys(&[("press", "k"), ("release", "")]);
        prefix(&f, app);
        f.key(app, "k", 45, "press", None);
        assert!(f.owner.read(app).unwrap().key_state.modes.is_empty());
    });
}

#[::core::prelude::v1::test]
fn scrolling_and_pressing_the_hint_card_leave_the_sequence_pending() {
    let name = "scrolling_and_pressing_the_hint_card_leave_the_sequence_pending";
    with_sequence(name, |f, app| {
        prefix(&f, app);
        f.key(app, "i", 31, "press", None);
        assert!(f.owner.read(app).unwrap().key_hints.is_some());
        pointer(&f, app, None, false);
        pointer(&f, app, Some(MouseButton::Left), true);
        f.focus(app, "b2");
        f.key(app, "k", 45, "press", None);
        assert!(f.owner.read(app).unwrap().key_state.modes.is_empty());
    });
}

#[::core::prelude::v1::test]
fn the_leader_survives_focus_and_its_card_but_not_a_new_map_or_a_commit() {
    let name = "the_leader_survives_focus_and_its_card_but_not_a_new_map_or_a_commit";
    with_sequence(name, |f, app| {
        let leader =
            |app: &mut App| f.owner.update(app, |ws, window, cx| ws.command_in(Command::Leader, window, cx)).unwrap();
        leader(app);
        f.focus(app, "b2");
        pointer(&f, app, Some(MouseButton::Left), true);
        assert!(f.owner.read(app).unwrap().leader.is_some());
        pointer(&f, app, Some(MouseButton::Middle), false);
        assert!(f.owner.read(app).unwrap().leader.is_none());
        leader(app);
        f.owner.update(app, |ws, _, _| ws.take_keymap(&json!({}))).unwrap();
        assert!(f.owner.read(app).unwrap().leader.is_none());
        leader(app);
        send_ime_text(f.input, "日", true, app);
        assert!(f.owner.read(app).unwrap().leader.is_none());
    });
}

#[::core::prelude::v1::test]
fn typing_ahead_across_a_new_tab_keeps_the_second_prefix() {
    type_ahead("typing_ahead_across_a_new_tab_keeps_the_second_prefix", "c", 54, "session.new_window");
}

#[::core::prelude::v1::test]
fn typing_ahead_across_a_split_keeps_the_second_prefix() {
    type_ahead("typing_ahead_across_a_split_keeps_the_second_prefix", "s", 39, "session.new_split");
}

fn type_ahead(name: &str, key: &'static str, code: u32, method: &'static str) {
    with_sequence(name, move |f, app| {
        let mut queue = f.owner.update(app, |ws, _, _| install_test_ordered_queue(ws)).unwrap();
        let mut finish = |app: &mut App| {
            f.key(app, key, code, "press", None);
            f.key(app, key, code, "release", None);
            let job = queue.0.try_recv().unwrap_or_else(|_| panic!("missing {method}"));
            assert!(matches!(&job, Ordered::NewShell { method: actual, .. } if *actual == method));
            job
        };
        prefix(&f, app);
        let first = finish(app);
        prefix(&f, app);
        drop(first);
        if key == "c" {
            f.owner
                .update(app, |ws, _, _| {
                    let mut view = ws.snapshot().raw().clone();
                    view["active_window_id"] = json!("w2");
                    view["windows"][0]["window_id"] = json!("w2");
                    view["revision"] = json!(2);
                    ws.on_view(view);
                })
                .unwrap();
        }
        f.focus(app, "b2");
        drop(finish(app));
        assert!(queue.is_empty());
    });
}

#[::core::prelude::v1::test]
fn typing_ahead_across_a_directional_reply_moves_twice() {
    with_sequence("typing_ahead_across_a_directional_reply_moves_twice", |mut f, app| {
        f.focus(app, "b2");
        let (mut queue, barrier, revision) = f
            .owner
            .update(app, |ws, _, _| {
                (install_test_ordered_queue(ws), ws.focus_order.track(ws.accepted_epoch()), ws.view_floor() + 1)
            })
            .unwrap();
        prefix(&f, app);
        f.key(app, "h", 43, "press", None);
        f.key(app, "h", 43, "release", None);
        prefix(&f, app);
        let Ordered::Focus { call, completed: Some(reply), .. } = queue.0.try_recv().unwrap() else {
            panic!("expected a focus request")
        };
        assert_eq!(call.method(), "session.focus_direction");
        drop(barrier);
        reply.finish_revision(Ok(Some(revision)));
        f.focus(app, "b1");
        assert_eq!(f.owner.read(app).unwrap().typing_pane(), Some("b1"));
        f.key(app, "h", 43, "press", None);
        f.receive("session.focus_direction");
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn an_app_sequence_works_without_a_pane() {
    with_test_workspace(module_path!(), "an_app_sequence_works_without_a_pane", |owner, app| {
        owner
            .update(app, |ws, window, cx| {
                assert!(ws.typing_pane().is_none());
                ws.surface.focus.focus(window, cx);
                ws.take_keymap(&json!({
                    "actions":[{"name":"com.superlogical.terminal.clear","kind":"block"}],
                    "bindings":[
                        {"keys":["ctrl+b","f6"],"action":"com.superlogical.terminal.clear"},
                        {"keys":["f6"],"action":"client.palette.toggle"},
                        {"keys":["ctrl+b","p"],"action":"client.palette.toggle"}
                    ]
                }));
            })
            .unwrap();
        for key in ["ctrl-b", "f6"] {
            script_question_keys::dispatch_key(owner, app, Keystroke::parse(key).unwrap());
        }
        let ws = owner.read(app).unwrap();
        assert!(ws.palette.is_none());
        assert!(ws.toast.as_ref().unwrap().text.contains("refreshing the session"));
        for key in ["ctrl-b", "p"] {
            script_question_keys::dispatch_key(owner, app, Keystroke::parse(key).unwrap());
        }
        assert!(owner.read(app).unwrap().palette.is_some());
    });
}
