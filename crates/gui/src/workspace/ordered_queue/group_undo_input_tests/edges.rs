use super::*;
use crate::history::Direction;

fn second_undo(lab: &mut Lab) -> Value {
    let first = lab.undo();
    lab.answer(&first, restored(false, "tab-e"));
    lab.undo()
}

#[test]
fn fresh_key_after_return_but_before_return_view() {
    with_test_workspace(module_path!(), "fresh_key_after_return_but_before_return_view", |stage, app| {
        let mut lab = begin(stage, app, false, &TABS[2..], false);
        let second = second_undo(&mut lab);
        apply_intermediate(stage, app, false);
        stage.update(app, |ws, _, _| paint(ws, "pane-e")).unwrap();
        send(stage, app, 'x');
        lab.answer(&second, restored(false, "tab-d"));
        let focus = lab.call("session.focus_window");
        lab.answer(&focus, json!({"revision":15}));
        lab.finished();
        lab.key(Some("keep-pane"), "x", "press");
        stage
            .update(app, |ws, _, _| {
                ws.displayed.announce(SESSION, 15);
                ws.refresh_announced_view();
            })
            .unwrap();
        let read = lab.call("session.view");
        send(stage, app, 'y');
        lab.key(Some("keep-pane"), "y", "press");
        lab.answer(&read, json!({"view": origin_view(15)}));
        stage
            .update(app, |ws, _, _| {
                assert!(ws.apply_view(origin_view(15)));
                assert!(ws.displayed.awaiting_view_paint());
            })
            .unwrap();
        send(stage, app, 'z');
        lab.key(Some("keep-pane"), "z", "press");
        stage.update(app, |ws, _, _| paint(ws, "keep-pane")).unwrap();
        send(stage, app, 'a');
        lab.key(None, "a", "press");
        lab.quiet();
    });
}

#[test]
fn return_without_revision_does_not_keep_typing_paused_after_refresh() {
    with_test_workspace(
        module_path!(),
        "return_without_revision_does_not_keep_typing_paused_after_refresh",
        |stage, app| {
            let mut lab = stage
                .update(app, |ws, _, _| {
                    let lab = Lab::start(ws, false);
                    mirror(ws, "keep-pane");
                    paint(ws, "keep-pane");
                    ws.displayed.announce(SESSION, 11);
                    ws.refresh_announced_view();
                    assert!(ws.displayed.awaiting_view_paint());
                    lab
                })
                .unwrap();
            let read = lab.call("session.view");
            queue_group(stage, app, &mut lab, false, &TABS[2..]);
            let second = second_undo(&mut lab);
            lab.answer(&second, restored(false, "tab-d"));
            let focus = lab.call("session.focus_window");
            assert_eq!(focus["payload"], json!({"session_id":SESSION,"window_id":"tab-a"}));
            lab.answer(&focus, json!({}));
            lab.finished();
            lab.answer(&read, json!({"view": origin_view(15)}));
            stage
                .update(app, |ws, _, _| {
                    assert!(ws.apply_view(origin_view(15)));
                    paint(ws, "keep-pane");
                    assert!(!ws.displayed.awaiting_view_paint());
                })
                .unwrap();
            send(stage, app, 'y');
            lab.key(None, "y", "press");
            lab.quiet();
        },
    );
}

#[test]
fn return_without_revision_does_not_block_a_painted_later_choice() {
    with_test_workspace(
        module_path!(),
        "return_without_revision_does_not_block_a_painted_later_choice",
        |stage, app| {
            let mut lab = begin(stage, app, false, &TABS[2..], false);
            let second = second_undo(&mut lab);
            apply_intermediate(stage, app, false);
            lab.answer(&second, restored(false, "tab-d"));
            let focus = lab.call("session.focus_window");
            stage.update(app, |ws, _, _| ws.submit_focus(FocusRequest::Block("pane-e".into()))).unwrap();
            lab.quiet();
            lab.answer(&focus, json!({}));
            lab.finished();
            let later = lab.call("session.focus_block");
            assert_eq!(later["payload"], json!({"session_id":SESSION,"block_id":"pane-e"}));
            lab.answer(&later, json!({"revision":16}));
            lab.quiet();
            stage
                .update(app, |ws, _, _| {
                    let mut landed = ws.snapshot().raw().clone();
                    landed["revision"] = json!(16);
                    assert!(ws.apply_view(landed));
                    paint(ws, "pane-e");
                    assert!(!ws.displayed.awaiting_view_paint());
                    assert!(ws.pending_pane_focus().is_none());
                })
                .unwrap();
            send(stage, app, 'y');
            lab.key(None, "y", "press");
            lab.quiet();
        },
    );
}

fn navigation_during_undo(name: &str, cancel_tab: bool) {
    with_test_workspace(module_path!(), name, move |stage, app| {
        let mut lab = begin(stage, app, false, &TABS[2..], false);
        let second = second_undo(&mut lab);
        apply_intermediate(stage, app, false);
        stage
            .update(app, |ws, _, cx| {
                paint(ws, "pane-e");
                let navigation = ws.navigation;
                if cancel_tab {
                    ws.submit_focus(FocusRequest::Window("tab-a".into()));
                    assert!(ws.escape_session_switch(cx));
                } else {
                    ws.navigate(Direction::Back);
                }
                assert_ne!(ws.navigation, navigation);
            })
            .unwrap();
        send(stage, app, 'x');
        lab.quiet();
        if cancel_tab {
            lab.answer(&second, restored(false, "tab-d"));
            let focus = lab.call("session.focus_window");
            lab.answer(&focus, json!({"revision":15}));
            lab.finished();
            stage
                .update(app, |ws, _, _| {
                    assert!(ws.apply_view(origin_view(15)));
                    paint(ws, "keep-pane");
                })
                .unwrap();
            send(stage, app, 'y');
            lab.key(None, "y", "press");
            lab.quiet();
        }
    });
}

#[test]
fn navigate_back_cannot_expose_intermediate_focus() {
    navigation_during_undo("navigate_back_cannot_expose_intermediate_focus", false);
}

#[test]
fn cancelling_a_tab_choice_cannot_expose_intermediate_focus() {
    navigation_during_undo("cancelling_a_tab_choice_cannot_expose_intermediate_focus", true);
}

#[test]
fn refused_return_leaves_fresh_input_on_server_focus() {
    with_test_workspace(module_path!(), "refused_return_leaves_fresh_input_on_server_focus", |stage, app| {
        let mut lab = begin(stage, app, false, &TABS[2..], false);
        let second = second_undo(&mut lab);
        apply_intermediate(stage, app, false);
        stage.update(app, |ws, _, _| paint(ws, "pane-e")).unwrap();
        send(stage, app, 'x');
        lab.answer(&second, restored(false, "tab-d"));
        let focus = lab.call("session.focus_window");
        lab.refuse(&focus, "refused");
        lab.finished();
        lab.quiet();
        send(stage, app, 'y');
        lab.key(None, "y", "press");
        lab.quiet();
    });
}

#[test]
fn press_before_group_releases_to_its_pane_without_a_view() {
    with_test_workspace(module_path!(), "press_before_group_releases_to_its_pane_without_a_view", |stage, app| {
        let mut lab = stage
            .update(app, |ws, window, cx| {
                let lab = Lab::start(ws, false);
                mirror(ws, "keep-pane");
                ws.surface.focus.focus(window, cx);
                lab
            })
            .unwrap();
        key_down(stage, app, false);
        lab.key(None, "f5", "press");
        queue_group(stage, app, &mut lab, false, &TABS[2..]);
        let _second = second_undo(&mut lab);
        key_up(stage, app);
        lab.key(Some("keep-pane"), "f5", "release");
        lab.quiet();
    });
}
