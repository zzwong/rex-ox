use gpui_kit::{Keystroke, Modifiers};
use serde_json::json;

use super::*;
use crate::{actions::ClientActions, keybind::Keymap, keys::Physical, workspace::Command};

const FS: &str = "com.superlogical.fs";
const RENAME: &str = "com.superlogical.fs.rename";

#[test]
fn scope_vs_split() {
    let actions = ClientActions::new();
    let map = ServerKeymap::parse(&json!({
        "bindings": [
            {"keys":["n"],"action":RENAME,"block_type":FS},
            {"keys":["ctrl+pagedown"],"action":RENAME,"block_type":FS},
            {"keys":["ctrl+pagedown"],"action":"client.tab.next"}
        ],
        "actions":[{"name":RENAME,"kind":"block","keys":[{"key":"n"}]}]
    }));
    let performs = |name: &str| actions.performs(name);
    let mut state = KeyState::default();
    let press = |key| KeyPress::exact(parse_key(key).unwrap());
    assert_eq!(map.resolve(&mut state, &press("n"), performs), Outcome::Pass);
    assert!(
        matches!(map.resolve(&mut state, &press("ctrl+pagedown"), performs), Outcome::Run { action, .. } if action == "client.tab.next")
    );
    assert_eq!(map.first_keys(performs).map(|b| b.action.as_str()).collect::<Vec<_>>(), ["client.tab.next"]);
    assert_eq!(map.single_keys(performs).count(), 1);
    assert_eq!(map.key_for(RENAME, None, performs), None);
    assert_eq!(map.next_keys(&state, performs).len(), 1);
    assert_eq!(Keymap::from_server(&map, &actions).hint_chord(&Command::NextTab), parse_key("ctrl+pagedown").as_ref());
}

#[test]
fn a_block_action_brings_its_title_and_repeat_from_r72() {
    let step = "com.superlogical.fs.select_next";
    let parse = |actions: serde_json::Value| {
        ServerKeymap::parse(&json!({
            "bindings": [
                {"keys":["n"],"action":RENAME,"block_type":FS},
                {"keys":["G"],"action":step,"block_type":FS},
                {"keys":["ctrl+k","j"],"action":step}
            ],
            "actions": actions
        }))
    };
    let r69 = parse(json!([
        {"name":RENAME,"kind":"block","keys":[{"key":"r","title":"Rename"}]},
        {"name":step,"kind":"block","keys":[{"key":"j","title":"Select Next Item"}]}
    ]));
    let r72 = parse(json!([
        {"name":RENAME,"kind":"block","title":"Rename","keys":[{"key":"r"}]},
        {"name":step,"kind":"block","title":"Select Next Item","repeats":true,"no_palette":true,"keys":[{"key":"j"}]}
    ]));
    let run = Outcome::Run { action: step.into(), args: None, mode: None };
    for (map, titles, held) in
        [(&r69, [None, None], Outcome::Swallow), (&r72, [Some("Rename"), Some("Select Next Item")], run.clone())]
    {
        assert_eq!(map.block_bindings().map(|(_, row)| row.title.as_deref()).collect::<Vec<_>>(), titles);
        assert!(map.actions.is_empty(), "the palette lists only the actions init.lua adds");
        let mut state = KeyState::default();
        let mut press = |key| map.resolve(&mut state, &KeyPress::exact(parse_key(key).unwrap()), |_| false);
        assert_eq!(press("ctrl+k"), Outcome::Wait { mode: None });
        assert_eq!(press("j"), run);
        assert_eq!(map.held(&state, |_| false), held);
    }
}

fn scoped_map() -> ServerKeymap {
    let mut bindings = ["future-key", "G", "?", "é", "enter", "super+[KeyJ]", "ctrl+n", "+"]
        .map(|key| json!({"keys":[key],"action":RENAME,"block_type":FS}))
        .to_vec();
    bindings.extend([
        json!({"keys":["enter"],"action":"client.tab.next"}),
        json!({"keys":["ctrl+k","enter"],"action":"client.tab.previous"}),
        json!({"keys":["enter"],"mode":"nav","action":"client.tab.new"}),
    ]);
    ServerKeymap::parse(&json!({"bindings":bindings,"modes":[{"name":"nav"},{"name":"quiet","exclusive":true}]}))
}

fn resolve(
    map: &ServerKeymap,
    state: &mut KeyState,
    key: &str,
    typed: Option<&str>,
    modifiers: Modifiers,
    physical: Option<Physical>,
    creator: &str,
) -> Outcome {
    let stroke = Keystroke { key: key.into(), key_char: typed.map(str::to_owned), modifiers };
    let press = KeyPress::new(&stroke, physical).unwrap();
    let scoped = map.matches_block(creator, || crate::keys::block_stroke(&stroke, physical));
    map.resolve_with_scope(state, &press, scoped, |_| true)
}

#[test]
fn block_keys_use_typed_characters_names_and_positions() {
    let map = scoped_map();
    let mut state = KeyState::default();
    let plain = Modifiers::default();
    for (key, text, mods, physical, expected) in [
        ("g", Some("G"), Modifiers::shift(), None, Outcome::Scoped),
        ("g", Some("G"), plain, None, Outcome::Scoped), // Caps Lock
        ("g", Some("g"), plain, None, Outcome::Pass),
        ("?", Some("?"), plain, Some(crate::keys::test_physical("key_m", true, Some(','))), Outcome::Scoped),
        ("2", Some("é"), plain, None, Outcome::Scoped),
        ("enter", None, plain, None, Outcome::Scoped),
        ("n", None, Modifiers::control(), None, Outcome::Scoped),
        ("+", Some("+"), plain, None, Outcome::Scoped),
        ("future-key", None, plain, None, Outcome::Pass),
        (
            "h",
            None,
            Modifiers { platform: true, ..plain },
            Some(crate::keys::test_physical("key_j", false, Some('h'))),
            Outcome::Scoped,
        ),
        (
            "j",
            None,
            Modifiers { platform: true, ..plain },
            Some(crate::keys::test_physical("key_h", false, Some('j'))),
            Outcome::Pass,
        ),
    ] {
        assert_eq!(resolve(&map, &mut state, key, text, mods, physical, FS), expected, "{key} {text:?}");
    }
    assert_eq!(
        resolve(&map, &mut state, "enter", None, plain, None, "com.superlogical.terminal"),
        Outcome::Run { action: "client.tab.next".into(), args: None, mode: None }
    );
    assert_eq!(
        resolve(&map, &mut state, "enter", None, plain, None, "com.superlogical.fs.browser"),
        Outcome::Run { action: "client.tab.next".into(), args: None, mode: None }
    );
}

#[test]
fn a_key_for_a_method_is_scoped_without_an_action_of_that_name() {
    let (creator, method) = ("com.example.lab", "com.example.lab.sort");
    let others = [
        json!({"name":"com.example.lab.sort_any","kind":"block","title":"Sort"}),
        json!({"name":"com.example.lab.sort_by_name","kind":"block","title":"Sort by Name"}),
    ];
    let listed = [json!({"name":method,"kind":"block"}), others[0].clone(), others[1].clone()];
    for actions in [&others[..], &listed[..]] {
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys":["s"],"action":method,"block_type":creator},
                {"keys":["x"],"action":method,"args":{"by":"size"},"block_type":creator}
            ],
            "actions": actions
        }));
        assert_eq!(map.block_bindings().map(|(_, row)| row.title.as_deref()).collect::<Vec<_>>(), [None, None]);
        let mut state = KeyState::default();
        for key in ["s", "x"] {
            let mut press = |pane| resolve(&map, &mut state, key, Some(key), Modifiers::default(), None, pane);
            assert_eq!(press(creator), Outcome::Scoped, "{key}");
            assert_eq!(press("com.superlogical.terminal"), Outcome::Pass, "{key}");
        }
    }
}

#[test]
fn scope_vs_split_uses_creator_order_without_reserving_the_app_key() {
    let actions = ClientActions::new();
    let map = ServerKeymap::parse(&json!({"bindings":[
        {"keys":["super+[FutureCode]"],"action":RENAME,"block_type":FS},
        {"keys":["super+d"],"action":RENAME,"block_type":FS},
        {"keys":["super+[KeyD]"],"action":"com.superlogical.fs.go_to","block_type":FS},
        {"keys":["super+d"],"action":"example.step","block_type":"example.block"},
        {"keys":["super+d"],"action":"pane.split.down"}
    ]}));
    let mut state = KeyState::default();
    let mods = Modifiers { platform: true, ..Modifiers::default() };
    let place = Some(crate::keys::test_physical("key_d", false, Some('d')));
    assert_eq!(resolve(&map, &mut state, "d", Some("d"), mods, place, FS), Outcome::Scoped);
    assert_eq!(resolve(&map, &mut state, "d", Some("d"), mods, place, "example.block"), Outcome::Scoped);
    assert!(
        matches!(resolve(&map, &mut state, "d", Some("d"), mods, place, "com.superlogical.terminal"), Outcome::Run { action, .. } if action == "pane.split.down")
    );
    assert_eq!(map.block_bindings().count(), 3);
    assert_eq!(Keymap::from_server(&map, &actions).hint_chord(&Command::SplitDown), parse_key("super+d").as_ref());
}

#[test]
fn super_on_a_russian_layout_matches_the_latin_wire_text() {
    let physical = Some(crate::keys::test_physical("key_a", false, Some('ф')));
    let mods = Modifiers { platform: true, ..Modifiers::default() };
    for key in ["super+ф", "super+a", "super+[KeyA]"] {
        let map = ServerKeymap::parse(&json!({"bindings":[
            {"keys":[key],"action":RENAME,"block_type":FS},
            {"keys":["super+a"],"action":"client.tab.new"}
        ]}));
        let outcome = resolve(&map, &mut KeyState::default(), "a", Some("ф"), mods, physical, FS);
        if key == "super+ф" {
            assert!(matches!(outcome, Outcome::Run { action, .. } if action == "client.tab.new"));
        } else {
            assert_eq!(outcome, Outcome::Scoped);
        }
    }
    let map = ServerKeymap::parse(&json!({"bindings":[{"keys":["ф"],"action":RENAME,"block_type":FS}]}));
    assert_eq!(
        resolve(&map, &mut KeyState::default(), "a", Some("ф"), Modifiers::default(), physical, FS),
        Outcome::Scoped
    );
}

#[test]
fn precedence() {
    let map = scoped_map();
    let mut state = KeyState::default();
    let enter = |state: &mut KeyState| resolve(&map, state, "enter", None, Modifiers::default(), None, FS);
    assert_eq!(enter(&mut state), Outcome::Scoped);
    assert_eq!(map.held(&state, |_| true), Outcome::Scoped);
    assert_eq!(resolve(&map, &mut state, "k", None, Modifiers::control(), None, FS), Outcome::Wait { mode: None });
    assert!(matches!(enter(&mut state), Outcome::Run { action, .. } if action == "client.tab.previous"));
    assert!(state.pending.is_empty());
    assert_eq!(resolve(&map, &mut state, "k", None, Modifiers::control(), None, FS), Outcome::Wait { mode: None });
    assert_eq!(resolve(&map, &mut state, "g", Some("G"), Modifiers::shift(), None, FS), Outcome::Scoped);
    assert!(state.pending.is_empty());
    state.enter("nav", true);
    assert!(matches!(enter(&mut state), Outcome::Run { action, mode: Some(_), .. } if action == "client.tab.new"));
    state.enter("quiet", false);
    assert_eq!(enter(&mut state), Outcome::Swallow);
}
