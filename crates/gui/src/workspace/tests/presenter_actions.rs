use super::{
    scoped_keys::{FS, Fixture, scoped, with_fixture_in},
    *,
};

const RENAME: &str = "com.superlogical.fs.rename";
const NEXT: &str = "com.superlogical.fs.select_next";

fn publish_actions(ws: &mut Workspace) {
    let fetch = ws.creators.ensure_fetch(ws.accepted_epoch(), ws.current_control_revision().unwrap()).unwrap();
    let list = json!({"creators":[{"name":FS,"api":{"methods":{
        "rename":{"actions":[{"name":"rename"}]},
        "next":{"actions":[{"name":"select_next"}]}
    }}}]});
    assert!(ws.creators.finish(fetch, Some(1), Ok(list)).applied);
}

fn with_browser(name: &str, run: impl FnOnce(Fixture, &mut App) + 'static) {
    browser_window(name, true, run);
}

fn browser_window(name: &str, separate: bool, run: impl FnOnce(Fixture, &mut App) + 'static) {
    with_fixture_in(module_path!(), name, separate, move |f, app| {
        f.owner
            .update(app, |ws, _, _| {
                publish_actions(ws);
                ws.take_keymap(&json!({
                    "actions":[{"name":RENAME,"kind":"block"},{"name":NEXT,"kind":"block","repeats":true},
                               {"name":"com.superlogical.fs.missing","kind":"block"},{"name":"fixture.script","kind":"script"}],
                    "bindings":[
                        scoped("r", FS),
                        {"keys":["ctrl+b","m"],"action":"com.superlogical.fs.missing"},
                        {"keys":["ctrl+b","f6"],"action":NEXT},
                        {"keys":["f6"],"action":"client.tab.restore_to_this_window"},
                        {"keys":["ctrl+b","u"],"action":"client.tab.restore_to_this_window"},
                        {"keys":["ctrl+b","s"],"action":"fixture.script"},
                        {"keys":["ctrl+b","r"],"action":RENAME},
                        {"keys":["ctrl+b","j"],"action":NEXT},
                        {"keys":["ctrl+b","a"],"action":RENAME,"args":{"name":"example.txt"}}
                    ]
                }));
            })
            .unwrap();
        run(f, app);
    });
}

fn prefix(f: &Fixture, app: &mut App) {
    f.key(app, "ctrl-b", 56, "press", None);
    f.key(app, "ctrl-b", 56, "release", None);
}

#[::core::prelude::v1::test]
fn a_presenter_sequence_precedes_the_last_keys_scope_and_following_typing() {
    let name = "a_presenter_sequence_precedes_the_last_keys_scope_and_following_typing";
    with_browser(name, |mut f, app| {
        prefix(&f, app);
        f.key(app, "r", 27, "press", None);
        f.key(app, "r", 27, "repeat", None);
        f.key(app, "r", 27, "release", None);
        f.key(app, "x", 53, "press", Some("x"));
        f.key(app, "x", 53, "release", None);
        assert_eq!(
            f.receive("client.action"),
            json!({"session_id":"fixture","block_id":"b1","origin":"key","action":RENAME})
        );
        f.keys(&[("press", "x"), ("release", "")]);
        prefix(&f, app);
        f.key(app, "a", 38, "press", None);
        assert_eq!(f.receive("client.action")["args"], json!({"name":"example.txt"}));
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn a_presenter_repeats_only_the_action_rex_marks_repeatable() {
    let name = "a_presenter_repeats_only_the_action_rex_marks_repeatable";
    with_browser(name, |mut f, app| {
        prefix(&f, app);
        f.key(app, "j", 44, "press", None);
        f.key(app, "j", 44, "repeat", None);
        assert_eq!(f.receive("client.action")["action"], NEXT);
        f.quiet();
        f.key(app, "j", 44, "repeat", None);
        assert_eq!(f.receive("client.action")["action"], NEXT);
        f.key(app, "j", 44, "release", None);
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn a_presenter_does_not_repeat_a_sequence_on_a_second_browser() {
    let name = "a_presenter_does_not_repeat_a_sequence_on_a_second_browser";
    with_browser(name, |mut f, app| {
        f.owner
            .update(app, |ws, _, _| {
                let mut view = ws.snapshot().raw().clone();
                view["windows"][0]["layers"][0]["blocks"][1]["creator_name"] = json!(FS);
                view["revision"] = json!(2);
                ws.on_view(view);
            })
            .unwrap();
        f.focus(app, "b1");
        prefix(&f, app);
        f.focus(app, "b2");
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("client.action")["block_id"], "b2");
        f.key(app, "j", 44, "release", None);
        f.focus(app, "b1");
        prefix(&f, app);
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("client.action")["block_id"], "b1");
        f.focus(app, "b2");
        f.key(app, "j", 44, "repeat", None);
        f.key(app, "j", 44, "release", None);
        f.quiet();
        prefix(&f, app);
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("client.action")["block_id"], "b2");
    });
}

#[::core::prelude::v1::test]
fn a_presenter_never_falls_back_to_a_script_or_another_panes_action() {
    let name = "a_presenter_never_falls_back_to_a_script_or_another_panes_action";
    with_browser(name, |mut f, app| {
        f.focus(app, "b2");
        prefix(&f, app);
        f.key(app, "r", 27, "press", None);
        f.key(app, "r", 27, "release", None);
        f.focus(app, "b1");
        prefix(&f, app);
        f.key(app, "s", 39, "press", None);
        f.key(app, "s", 39, "release", None);
        f.owner.update(app, |ws, _, _| ws.creators = Default::default()).unwrap();
        refused(&mut f, app, "r", 27, "refreshing the session");
        f.owner.update(app, |ws, _, _| publish_actions(ws)).unwrap();
        prefix(&f, app);
        f.key(app, "r", 27, "press", None);
        assert_eq!(f.receive("client.action")["action"], RENAME);
    });
}

fn type_j(f: &mut Fixture, app: &mut App, pane: &str) {
    assert_eq!(f.key(app, "j", 44, "press", Some("j")), (true, false));
    f.key(app, "j", 44, "release", None);
    for key in f.keys(&[("press", "j"), ("release", "")]) {
        assert_eq!(key["block_id"], pane);
    }
    f.quiet();
}

#[::core::prelude::v1::test]
fn a_mouse_press_ends_a_tab_sequence_even_on_the_same_pane() {
    with_browser("a_mouse_press_ends_a_tab_sequence_even_on_the_same_pane", |mut f, app| {
        prefix(&f, app);
        app.update_window(f.input, |_, window, cx| {
            let position = point(px(130.), px(145.));
            window.dispatch_event(drag_resize::down(position), cx);
            window.dispatch_event(drag_resize::up(position), cx);
        })
        .unwrap();
        type_j(&mut f, app, "b1");
        prefix(&f, app);
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("client.action")["block_id"], "b1");
    });
}

#[::core::prelude::v1::test]
fn a_repeat_from_another_window_cannot_start_or_finish_a_sequence() {
    with_browser("a_repeat_from_another_window_cannot_start_or_finish_a_sequence", |mut f, app| {
        f.key(app, "ctrl-b", 56, "repeat", None);
        f.key(app, "ctrl-b", 56, "release", None);
        type_j(&mut f, app, "b1");
        prefix(&f, app);
        f.key(app, "j", 44, "repeat", None);
        f.key(app, "j", 44, "release", None);
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("client.action")["action"], NEXT);
    });
}

#[::core::prelude::v1::test]
fn a_sequence_started_offline_cannot_survive_resume() {
    use crate::workspace::presenter_window::Transition;
    with_browser("a_sequence_started_offline_cannot_survive_resume", |mut f, app| {
        f.owner.update(app, |ws, _, cx| ws.presenters_transition(Transition::Lost, cx)).unwrap();
        prefix(&f, app);
        f.owner
            .update(app, |ws, _, cx| ws.presenters_transition(Transition::AcceptedBack { continuous: true }, cx))
            .unwrap();
        f.focus(app, "b1");
        f.owner
            .update(app, |ws, _, cx| {
                ws.reconcile_presenter_windows(vec![], cx);
                ws.terminals.set_size_presenters(Default::default());
            })
            .unwrap();
        while let Some(request) = f.next_request(Duration::from_millis(80)) {
            assert_eq!(request["method"], "session.own_block");
            f.reply(&request, json!({}));
        }
        type_j(&mut f, app, "b1");
    });
}

#[::core::prelude::v1::test]
fn preedit_ends_the_sequence_before_the_commit() {
    with_browser("preedit_ends_the_sequence_before_the_commit", |mut f, app| {
        prefix(&f, app);
        send_ime_text(f.input, "´", false, app);
        f.key(app, "dead_acute", 48, "press", None);
        f.key(app, "e", 26, "press", Some("é"));
        f.keys(&[("press", "é")]);
        type_j(&mut f, app, "b1");
    });
}

#[::core::prelude::v1::test]
fn a_commit_without_preedit_ends_the_tab_sequence() {
    commit_without_preedit("a_commit_without_preedit_ends_the_tab_sequence", true);
}

#[::core::prelude::v1::test]
fn a_commit_without_preedit_ends_the_main_sequence() {
    commit_without_preedit("a_commit_without_preedit_ends_the_main_sequence", false);
}

fn commit_without_preedit(name: &str, separate: bool) {
    browser_window(name, separate, |mut f, app| {
        prefix(&f, app);
        send_ime_text(f.input, "日", true, app);
        f.keys(&[("press", "日")]);
        assert_eq!(f.key(app, "j", 44, "press", Some("j")), (true, false));
        f.key(app, "j", 44, "release", None);
        f.keys(&[("press", "j"), ("release", "")]);
        prefix(&f, app);
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("client.action")["action"], NEXT);
    });
}

#[::core::prelude::v1::test]
fn a_pane_sequence_offline_cannot_run_its_last_key_but_an_app_sequence_can_restore() {
    use crate::workspace::presenter_window::Transition;
    let name = "a_pane_sequence_offline_cannot_run_its_last_key_but_an_app_sequence_can_restore";
    with_browser(name, |mut f, app| {
        f.owner.update(app, |ws, _, cx| ws.presenters_transition(Transition::Lost, cx)).unwrap();
        refused(&mut f, app, "f6", 72, "refreshing");
        prefix(&f, app);
        f.key(app, "u", 30, "press", None);
        assert!(!f.owner.read(app).unwrap().has_presenter_windows());
    });
}

#[::core::prelude::v1::test]
fn the_final_key_needs_a_painted_target_but_the_prefix_does_not() {
    with_browser("the_final_key_needs_a_painted_target_but_the_prefix_does_not", |mut f, app| {
        f.owner
            .update(app, |ws, _, _| {
                let mut view = ws.snapshot().raw().clone();
                view["windows"][0]["layers"][0]["blocks"][1]["creator_name"] = json!(FS);
                view["windows"][0]["focused_block_id"] = json!("b2");
                view["revision"] = json!(2);
                show_test_snapshot(ws, view);
                ws.presenters_view_installed();
                ws.terminals.set_size_presenters(Default::default());
                let token = ws.presented_tab("w1").unwrap();
                assert!(ws.presenter_awaits_focus_paint(token));
                assert_eq!(ws.presenter_input_block(token), Some("b2"));
            })
            .unwrap();
        refused(&mut f, app, "j", 44, "refreshing the pane");
        prefix(&f, app);
        f.focus(app, "b2");
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("client.action")["block_id"], "b2");
    });
}

#[::core::prelude::v1::test]
fn a_current_list_can_lack_one_action_but_offer_another() {
    with_browser("a_current_list_can_lack_one_action_but_offer_another", |mut f, app| {
        refused(&mut f, app, "m", 58, "That command isn’t available in the tab window.");
        prefix(&f, app);
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("client.action")["action"], NEXT);
    });
}

#[::core::prelude::v1::test]
fn a_main_window_repeat_cannot_follow_focus_to_another_browser() {
    browser_window("a_main_window_repeat_cannot_follow_focus_to_another_browser", false, |mut f, app| {
        f.owner
            .update(app, |ws, _, _| {
                let mut view = ws.snapshot().raw().clone();
                view["windows"][0]["layers"][0]["blocks"][1]["creator_name"] = json!(FS);
                view["revision"] = json!(2);
                ws.on_view(view);
            })
            .unwrap();
        f.focus(app, "b1");
        prefix(&f, app);
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("client.action")["block_id"], "b1");
        f.focus(app, "b2");
        f.key(app, "j", 44, "repeat", None);
        f.quiet();
    });
}

#[::core::prelude::v1::test]
fn a_new_map_cannot_complete_an_old_prefix() {
    with_browser("a_new_map_cannot_complete_an_old_prefix", |mut f, app| {
        prefix(&f, app);
        f.owner
            .update(app, |ws, _, _| {
                ws.take_keymap(&json!({
                    "actions":[{"name":RENAME,"kind":"block"}], "bindings":[{"keys":["ctrl+b","j"],"action":RENAME}]
                }))
            })
            .unwrap();
        type_j(&mut f, app, "b1");
    });
}

#[::core::prelude::v1::test]
fn a_deleted_binding_cannot_repeat_even_if_the_action_still_can() {
    with_browser("a_deleted_binding_cannot_repeat_even_if_the_action_still_can", |mut f, app| {
        prefix(&f, app);
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("client.action")["action"], NEXT);
        f.quiet();
        f.owner
            .update(app, |ws, _, _| {
                ws.take_keymap(&json!({
                    "actions":[{"name":NEXT,"kind":"block","repeats":true}], "bindings":[]
                }))
            })
            .unwrap();
        f.key(app, "j", 44, "repeat", None);
        f.key(app, "j", 44, "release", None);
        f.quiet();
    });
}

fn refused(f: &mut Fixture, app: &mut App, key: &'static str, code: u32, reason: &str) {
    prefix(f, app);
    assert_eq!(f.key(app, key, code, "press", None), (false, true));
    f.key(app, key, code, "release", None);
    f.quiet();
    f.owner
        .update(app, |ws, _, _| {
            assert!(ws.toast.is_none());
            let notice = ws.parked_surfaces.values_mut().next().unwrap().pane_window_notice.take();
            assert!(notice.is_some_and(|text| text.contains(reason)), "{notice:?}");
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn a_stale_list_refuses_the_action_in_its_own_window() {
    with_browser("a_stale_list_refuses_the_action_in_its_own_window", |mut f, app| {
        f.owner.update(app, |ws, _, _| ws.creators.invalidate_gap(Some(2))).unwrap();
        refused(&mut f, app, "j", 44, "refreshing the session");
    });
}

#[::core::prelude::v1::test]
fn a_remote_browser_explains_refused_shortcuts_in_its_own_window() {
    with_browser("a_remote_browser_explains_refused_shortcuts_in_its_own_window", |mut f, app| {
        f.owner
            .update(app, |ws, _, _| {
                let mut view = ws.snapshot().raw().clone();
                let pane = &mut view["windows"][0]["layers"][0]["blocks"][0];
                pane["host"] = json!("host:lab-beta");
                pane["flavor"] = json!(crate::block_view::FILE_BROWSER);
                view["revision"] = json!(2);
                ws.on_view(view);
            })
            .unwrap();
        f.focus(app, "b1");
        refused(&mut f, app, "a", 38, "another host");
        refused(&mut f, app, "r", 27, "default: r");
        prefix(&f, app);
        f.key(app, "j", 44, "press", None);
        assert_eq!(f.receive("block.method")["method"], "next");
    });
}
