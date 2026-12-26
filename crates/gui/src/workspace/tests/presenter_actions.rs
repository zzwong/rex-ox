use super::{
    scoped_keys::{FS, Fixture, scoped, with_fixture_in},
    *,
};

const RENAME: &str = "com.superlogical.fs.rename";
const NEXT: &str = "com.superlogical.fs.select_next";

fn with_browser(name: &str, run: impl FnOnce(Fixture, &mut App) + 'static) {
    with_fixture_in(module_path!(), name, true, move |f, app| {
        f.owner
            .update(app, |ws, _, _| {
                let fetch =
                    ws.creators.ensure_fetch(ws.accepted_epoch(), ws.current_control_revision().unwrap()).unwrap();
                let list = json!({"creators":[{"name":FS,"api":{"methods":{
                    "rename":{"actions":[{"name":"rename"}]},
                    "next":{"actions":[{"name":"select_next"}]}
                }}}]});
                assert!(ws.creators.finish(fetch, Some(1), Ok(list)).applied);
                ws.take_keymap(&json!({
                    "actions":[{"name":RENAME,"kind":"block"},{"name":NEXT,"kind":"block","repeats":true}],
                    "bindings":[
                        scoped("r", FS),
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
        f.owner.update(app, |ws, _, _| ws.creators = Default::default()).unwrap();
        prefix(&f, app);
        f.key(app, "r", 27, "press", None);
        f.key(app, "r", 27, "release", None);
        f.quiet();
    });
}
