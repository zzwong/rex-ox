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
                        {"keys":["ctrl+b","h"],"action":crate::hints::SHOW_KEY_HINTS},
                        {"keys":["ctrl+b","l"],"action":"pane.focus.right"}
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

#[::core::prelude::v1::test]
fn changing_panes_releases_the_next_key_but_keeps_the_mode() {
    let name = "changing_panes_releases_the_next_key_but_keeps_the_mode";
    with_sequence(name, |mut f, app| {
        f.focus(app, "b2");
        prefix(&f, app);
        f.focus(app, "b1");
        assert_eq!(f.owner.read(app).unwrap().typing_pane(), Some("b1"));
        f.key(app, "k", 45, "press", Some("k"));
        f.key(app, "k", 45, "release", None);
        assert_eq!(f.owner.read(app).unwrap().key_state.modes.len(), 1);
        f.keys(&[("press", "k"), ("release", "")]);
        prefix(&f, app);
        f.key(app, "k", 45, "press", None);
        assert!(f.owner.read(app).unwrap().key_state.modes.is_empty());
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn painting_another_pane_dismisses_the_card_and_returning_does_not_rearm_it() {
    let name = "painting_another_pane_dismisses_the_card_and_returning_does_not_rearm_it";
    with_sequence(name, |f, app| {
        prefix(&f, app);
        f.key(app, "h", 43, "press", None);
        assert!(f.owner.read(app).unwrap().key_hints.is_some());
        f.focus(app, "b2");
        assert!(f.owner.read(app).unwrap().key_hints.is_none());
        f.focus(app, "b1");
        f.key(app, "k", 45, "press", None);
        assert_eq!(f.owner.read(app).unwrap().key_state.modes.len(), 1);
    });
}

#[::core::prelude::v1::test]
fn a_local_choice_before_paint_cancels_the_old_sequence() {
    let name = "a_local_choice_before_paint_cancels_the_old_sequence";
    with_sequence(name, |f, app| {
        prefix(&f, app);
        let _pending = f.owner.update(app, |ws, _, _| ws.expect_pane_focus(Some("b2".into()), None)).unwrap();
        f.key(app, "k", 45, "press", None);
        assert_eq!(f.owner.read(app).unwrap().key_state.modes.len(), 1);
    });
}

#[::core::prelude::v1::test]
fn a_session_switch_clears_the_prefix_even_with_the_same_tab_and_pane_ids() {
    let name = "a_session_switch_clears_the_prefix_even_with_the_same_tab_and_pane_ids";
    with_sequence(name, |f, app| {
        prefix(&f, app);
        f.owner
            .update(app, |ws, _, cx| {
                let mut view = ws.snapshot().raw().clone();
                view["session_id"] = json!("other");
                assert!(install_test_switch(ws, "other", view, cx));
                assert!(ws.key_state.pending.is_empty());
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn a_pane_moving_to_another_tab_cannot_take_a_prefix_with_it() {
    let name = "a_pane_moving_to_another_tab_cannot_take_a_prefix_with_it";
    with_sequence(name, |f, app| {
        prefix(&f, app);
        f.owner
            .update(app, |ws, _, _| {
                let mut view = ws.snapshot().raw().clone();
                view["active_window_id"] = json!("w2");
                view["windows"][0]["window_id"] = json!("w2");
                view["revision"] = json!(2);
                ws.on_view(view);
            })
            .unwrap();
        f.focus(app, "b1");
        assert!(f.owner.read(app).unwrap().key_state.pending.is_empty());
    });
}

#[::core::prelude::v1::test]
fn a_peer_selecting_another_tab_leaves_a_pinned_window_alone() {
    let name = "a_peer_selecting_another_tab_leaves_a_pinned_window_alone";
    with_sequence(name, |f, app| {
        f.owner.update(app, |ws, _, _| pin_test_quick_tab(ws)).unwrap();
        prefix(&f, app);
        f.owner
            .update(app, |ws, _, _| {
                let mut view = ws.snapshot().raw().clone();
                view["active_window_id"] = json!("peer");
                view["windows"].as_array_mut().unwrap().push(json!({"window_id":"peer","layers":[]}));
                view["revision"] = json!(2);
                ws.on_view(view);
            })
            .unwrap();
        f.focus(app, "b1");
        let ws = f.owner.read(app).unwrap();
        assert_eq!(ws.main_tab_id(), Some("w1"));
        assert_eq!(ws.key_state.pending.len(), 1);
    });
}

#[::core::prelude::v1::test]
fn changing_panes_cancels_the_leader_too() {
    let name = "changing_panes_cancels_the_leader_too";
    with_sequence(name, |f, app| {
        f.owner.update(app, |ws, window, cx| ws.command_in(Command::Leader, window, cx)).unwrap();
        assert!(f.owner.read(app).unwrap().leader.is_some());
        f.focus(app, "b2");
        assert!(f.owner.read(app).unwrap().leader.is_none());
    });
}

#[::core::prelude::v1::test]
fn an_app_sequence_works_without_a_pane() {
    with_test_workspace(module_path!(), "an_app_sequence_works_without_a_pane", |owner, app| {
        owner
            .update(app, |ws, window, cx| {
                assert!(ws.typing_pane().is_none());
                ws.surface.focus.focus(window, cx);
                ws.take_keymap(&json!({"bindings":[{"keys":["ctrl+b","p"],"action":"client.palette.toggle"}]}));
            })
            .unwrap();
        for key in ["ctrl-b", "p"] {
            script_question_keys::dispatch_key(owner, app, Keystroke::parse(key).unwrap());
        }
        assert!(owner.read(app).unwrap().palette.is_some());
    });
}

#[::core::prelude::v1::test]
fn a_sequence_can_move_focus_after_an_unrelated_refresh() {
    let name = "a_sequence_can_move_focus_after_an_unrelated_refresh";
    with_sequence(name, |mut f, app| {
        prefix(&f, app);
        f.focus(app, "b1");
        f.key(app, "l", 46, "press", None);
        f.receive("session.focus_direction");
        assert!(f.owner.read(app).unwrap().key_state.pending.is_empty());
    });
}
