use gpui_kit::{Keystroke, Modifiers};
use serde_json::json;

use super::*;
use crate::keys::Physical;

fn key(text: &str) -> Chord {
    parse_key(text).unwrap()
}

fn press(text: &str, physical: Option<&'static str>) -> KeyPress {
    let chord = key(text);
    let k = Keystroke {
        modifiers: Modifiers {
            control: chord.ctrl,
            alt: chord.alt,
            shift: chord.shift,
            platform: chord.sup,
            ..Modifiers::default()
        },
        key: chord.logical_key().unwrap().to_owned(),
        key_char: None,
    };
    let physical = physical.map(|name| crate::keys::test_physical(name, chord.shift, None));
    KeyPress::new(&k, physical).unwrap()
}

fn logical(text: &str) -> KeyPress {
    press(text, None)
}

/// The keymap a server returned for a scratch `init.lua` that binds a
/// script action, a mode, a sequence and a Lua function.
fn sample() -> ServerKeymap {
    ServerKeymap::parse(&json!({
        "bindings": [
            {"keys": ["ctrl+shift+e"], "action": "pane.split.down", "source": "settings"},
            {"keys": ["ctrl+g"], "action": "client.key.forward", "source": "init.lua:10"},
            {"keys": ["ctrl+b", "c"], "action": "client.tab.new", "source": "init.lua:9"},
            {"keys": ["ctrl+b", "f"], "action": "client.key.forward"},
            {"keys": ["ctrl+pagedown"], "action": "client.tab.next"},
            {"keys": ["ctrl+shift+r"], "action": "cycle_layout"},
            {"keys": ["ctrl+shift+b"], "action": "com.example.block.step"},
            {"keys": ["esc"], "action": "client.mode.exit", "mode": "resize"},
            {"keys": ["h"], "action": "pane.split.right", "mode": "resize"},
            {"keys": ["ctrl+shift+m"], "action": "client.mode.enter", "args": {"name": "resize"}},
            {"keys": ["ctrl+shift+y"], "action": "dev_layout"},
            {"keys": ["ctrl+shift+t"], "action": "com.superlogical.terminal.reset"},
            {"keys": ["ctrl+shift+p"], "action": "client.palette.toggle", "source": "default"},
            {"keys": ["ctrl+shift+u"], "action": "pane.unknown"},
            {"keys": ["ctrl+shift+u"], "action": "pane.zoom"}
        ],
        "diagnostics": [{"severity": "warning", "source": "init.lua:3", "message": "unknown action"}],
        "actions": [
            {"name": "dev_layout", "kind": "lua", "title": "Open Dev Layout", "category": "Layouts"},
            {"name": "cycle_layout", "kind": "lua", "repeats": true},
            {"name": "com.example.block.step", "kind": "block", "repeats": true},
            {"name": "com.superlogical.terminal.reset", "kind": "block", "title": "Reset Terminal"}
        ],
        "modes": [{"name": "resize", "exclusive": false}, {"name": "vi", "exclusive": true, "blocked": [["ctrl+shift+p"]]}],
        "config": {"path": "/x/init.lua", "exists": true, "generation": 1, "instance_id": "i", "hash": "abc"}
    }))
}

/// What a client performs: everything here but `pane.unknown`, and
/// never a block's action.
fn performs(name: &str) -> bool {
    name != "pane.unknown" && !name.starts_with("com.")
}

fn run(action: &str) -> Outcome {
    Outcome::Run { action: action.to_owned(), args: None, mode: None }
}

fn run_in(action: &str, entry: &ModeEntry) -> Outcome {
    Outcome::Run { action: action.to_owned(), args: None, mode: Some(entry.id) }
}

fn assert_run(outcome: Outcome, expected_action: &str) -> Option<ModeId> {
    let Outcome::Run { action, mode, .. } = outcome else { panic!("expected Run, got {outcome:?}") };
    assert_eq!(action, expected_action);
    mode
}

fn mode_names(st: &KeyState) -> Vec<&str> {
    st.modes.iter().map(|entry| entry.name.as_str()).collect()
}

fn mode_map() -> ServerKeymap {
    ServerKeymap::parse(&json!({
        "bindings": [
            {"keys": ["p"], "action": "client.palette.toggle"},
            {"keys": ["x"], "action": "client.tab.next"},
            {"keys": ["h"], "action": "pane.split.down", "mode": "nav"},
            {"keys": ["j"], "action": "pane.split.down", "mode": "nav"},
            {"keys": ["h"], "action": "pane.split.right", "mode": "resize"},
            {"keys": ["g", "h"], "action": "pane.zoom", "mode": "resize"},
            {"keys": ["esc", "h"], "action": "pane.unknown", "mode": "resize"},
            {"keys": ["e"], "action": "client.mode.exit", "mode": "resize"},
            {"keys": ["v"], "action": "client.mode.enter", "args": {"name": "vi"}, "mode": "resize"},
            {"keys": ["r"], "action": "client.mode.enter", "args": {"name": "resize", "once": true}, "mode": "resize"},
            {"keys": ["esc"], "action": "pane.zoom", "mode": "pick"},
            {"keys": ["esc", "esc"], "action": "pane.zoom", "mode": "prefix"},
        ],
        "modes": [
            {"name": "resize", "blocked": [["g"]]},
            {"name": "vi", "exclusive": true},
            {"name": "pick"},
            {"name": "nav", "blocked": [["x"], ["esc"]]},
            {"name": "prefix", "exclusive": true, "blocked": [["esc"]]},
        ],
    }))
}

#[::core::prelude::v1::test]
fn reads_the_server_spelling() {
    assert_eq!(key("esc"), Chord::parse("Escape").unwrap());
    assert_eq!(key("cmd+[KeyK]").to_string(), "Super+[KeyK]");
    assert_eq!(key("ctrl+[Digit1]").to_string(), "Ctrl+[Digit1]");
    assert_eq!(key("ctrl+[Semicolon]").to_string(), "Ctrl+[Semicolon]");
    assert_eq!(parse_key("ctrl+[Foo]"), None);
    let map = sample();
    assert_eq!(map.hash, "abc");
    assert_eq!(map.config_path.as_deref(), Some("/x/init.lua"));
    assert_eq!(map.problems, ["init.lua:3: unknown action"]);
    assert_eq!(map.actions.len(), 2, "only init.lua actions go in the palette");
    assert_eq!(map.actions[0].title, "Open Dev Layout");
}

#[::core::prelude::v1::test]
fn single_keys_run_their_action() {
    let (map, mut st) = (sample(), KeyState::default());
    assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+p"), performs), run("client.palette.toggle"));
    assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+y"), performs), run("dev_layout"));
    assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+t"), performs), run("com.superlogical.terminal.reset"));
    assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+z"), performs), Outcome::Pass);
}

#[test]
fn held_replays_only_repeatable_actions() {
    let (map, mut st) = (sample(), KeyState::default());
    let actions = crate::actions::ClientActions::new();
    let repeats = |name: &str| actions.repeats(name);
    assert_eq!(map.held(&st, repeats), Outcome::Swallow);
    for (chord, action, held) in [
        ("ctrl+shift+u", "pane.zoom", Outcome::Swallow),
        ("ctrl+pagedown", "client.tab.next", run("client.tab.next")),
        ("ctrl+shift+y", "dev_layout", Outcome::Swallow),
        ("ctrl+shift+r", "cycle_layout", run("cycle_layout")),
        ("ctrl+shift+b", "com.example.block.step", run("com.example.block.step")),
        ("ctrl+shift+t", "com.superlogical.terminal.reset", Outcome::Swallow),
    ] {
        assert_eq!(map.resolve(&mut st, &logical(chord), performs), run(action));
        assert_eq!(map.held(&st, repeats), held);
        assert_eq!(map.held(&st, repeats), held);
    }
    assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Pass);
    assert_eq!(map.held(&st, repeats), Outcome::Pass);
    st.clear_repeat();
    assert_eq!(map.held(&st, repeats), Outcome::Swallow);
}

#[test]
fn held_does_not_change_the_pending_sequence_or_mode() {
    let (map, mut st) = (sample(), KeyState::default());
    let repeats = |_: &str| false;
    assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
    let waiting = st.clone();
    assert_eq!(map.held(&st, repeats), Outcome::Swallow);
    assert_eq!(st, waiting);
    assert_eq!(map.resolve(&mut st, &logical("c"), performs), run("client.tab.new"));
    assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
    let forwarded = Outcome::Forward { prefix: vec![key("ctrl+b")], key: key("f"), mode: None };
    assert_eq!(map.resolve(&mut st, &logical("f"), performs), forwarded);
    st.enter("vi", false);
    assert_eq!(map.held(&st, repeats), forwarded);
    assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Swallow);
    assert_eq!(map.held(&st, repeats), Outcome::Swallow);
}

#[test]
fn held_one_shot_binding_keeps_running_after_its_mode_exits() {
    let map = ServerKeymap::parse(&json!({
        "bindings": [
            {"keys": ["x"], "action": "pane.zoom"},
            {"keys": ["x"], "action": "client.tab.next", "mode": "once"}
        ],
        "modes": [{"name": "once"}]
    }));
    let mut state = KeyState::default();
    let repeats = |name: &str| name == "client.tab.next";
    state.enter("once", true);
    let mode = assert_run(map.resolve(&mut state, &logical("x"), performs), "client.tab.next");
    state.finish_binding(mode);
    assert!(state.modes.is_empty());
    assert_eq!(map.held(&state, repeats), run("client.tab.next"));
    state.reload(&map);
    assert_eq!(map.held(&state, repeats), Outcome::Swallow);
    assert_eq!(map.resolve(&mut state, &logical("x"), performs), run("pane.zoom"));
}

#[test]
fn held_escape_exits_only_the_top_mode() {
    let map = sample();
    let mut state = KeyState::default();
    state.enter("resize", false);
    state.enter("vi", false);
    assert_eq!(map.resolve(&mut state, &logical("esc"), performs), Outcome::Swallow);
    assert_eq!(map.held(&state, |_| false), Outcome::Swallow);
    assert_eq!(mode_names(&state), ["resize"]);
}

#[test]
fn physical_and_logical_bindings_match_without_candidate_preference() {
    let physical = json!({"keys": ["ctrl+[KeyA]"], "action": "pane.zoom"});
    let logical = json!({"keys": ["ctrl+a"], "action": "client.tab.next"});
    let on_us = press("ctrl+a", Some("key_a"));
    let on_other = press("ctrl+q", Some("key_a"));
    let elsewhere = press("ctrl+a", Some("key_q"));
    let without_code = press("ctrl+a", None);
    let mut st = KeyState::default();
    for (bindings, expected) in [
        (vec![physical.clone()], run("pane.zoom")),
        (vec![logical.clone()], run("client.tab.next")),
        (vec![physical.clone(), logical.clone()], run("pane.zoom")),
        (vec![logical.clone(), physical.clone()], run("client.tab.next")),
    ] {
        let map = ServerKeymap::parse(&json!({"bindings": bindings}));
        assert_eq!(map.resolve(&mut st, &on_us, performs), expected);
    }
    let map = ServerKeymap::parse(&json!({"bindings": [physical]}));
    assert_eq!(map.resolve(&mut st, &on_other, performs), run("pane.zoom"));
    assert_eq!(map.resolve(&mut st, &elsewhere, performs), Outcome::Pass);
    assert_eq!(map.resolve(&mut st, &without_code, performs), Outcome::Pass);
    let chord = key("ctrl+[KeyA]");
    assert_eq!(map.key_for("pane.zoom", None, performs), Some(&chord));
    assert_eq!(chord.hint(), "Ctrl+A");
    let map = ServerKeymap::parse(&json!({"bindings": [logical]}));
    assert_eq!(map.resolve(&mut st, &on_other, performs), Outcome::Pass);
    assert_eq!(map.resolve(&mut st, &elsewhere, performs), run("client.tab.next"));
}

#[::core::prelude::v1::test]
fn an_action_shows_the_first_single_key_that_runs_it() {
    let map = ServerKeymap::parse(&json!({"bindings": [
        {"keys": ["ctrl+b", "y"], "action": "dev_layout"},
        {"keys": ["ctrl+shift+u"], "action": "pane.zoom"},
        {"keys": ["ctrl+shift+u"], "action": "dev_layout"},
        {"keys": ["y"], "action": "dev_layout", "mode": "resize"},
        {"keys": ["ctrl+alt+y"], "action": "dev_layout"},
        {"keys": ["ctrl+alt+z"], "action": "dev_layout"},
        {"keys": ["ctrl+shift+m"], "action": "client.mode.enter", "args": {"name": "resize"}},
        {"keys": ["ctrl+b"], "action": "build"},
    ]}));
    // Not the sequence, the key another binding has, or the mode's key.
    assert_eq!(map.key_for("dev_layout", None, performs), Some(&key("ctrl+alt+y")));
    let resize = json!({"name": "resize"});
    assert_eq!(map.key_for("client.mode.enter", Some(&resize), performs), Some(&key("ctrl+shift+m")));
    assert_eq!(map.key_for("client.mode.enter", Some(&json!({"name": "vi"})), performs), None);
    assert_eq!(map.key_for("build", None, performs), None, "ctrl+b starts a sequence");
    assert_eq!(sample().key_for("dev_layout", None, performs), Some(&key("ctrl+shift+y")));
}

#[::core::prelude::v1::test]
fn an_action_the_client_cant_perform_gives_way_to_the_next() {
    let (map, mut st) = (sample(), KeyState::default());
    assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+u"), performs), run("pane.zoom"));
    assert_eq!(map.key_for("pane.zoom", None, performs), Some(&key("ctrl+shift+u")));
    assert_eq!(map.key_for("pane.unknown", None, performs), None);
    let keys = crate::keybind::Keymap::from_server(&map, &crate::actions::ClientActions::new());
    assert_eq!(keys.hint(&crate::workspace::Command::Zoom).as_deref(), Some("Ctrl+Shift+U"));
}

#[::core::prelude::v1::test]
fn unsupported_sequence_does_not_hide_a_single_key() {
    let map = ServerKeymap::parse(&json!({"bindings": [
        {"keys": ["ctrl+b", "c"], "action": "pane.unknown"},
        {"keys": ["ctrl+b"], "action": "pane.zoom"}
    ]}));
    assert_eq!(map.resolve(&mut KeyState::default(), &logical("ctrl+b"), performs), run("pane.zoom"));
    assert_eq!(map.key_for("pane.zoom", None, performs), Some(&key("ctrl+b")));
}

#[::core::prelude::v1::test]
fn sequences_wait_for_their_next_key() {
    let (map, mut st) = (sample(), KeyState::default());
    assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
    assert_eq!(map.resolve(&mut st, &logical("c"), performs), run("client.tab.new"));
    assert!(st.pending.is_empty());
    assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
    assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Pass);
    assert!(st.pending.is_empty());
}

#[test]
fn altgr_text_clears_a_pending_sequence_and_respects_exclusive_modes() {
    let map = ServerKeymap::parse(&json!({
        "modes": [{"name": "probe", "exclusive": true}],
        "bindings": [
            {"keys": ["ctrl+b", "[KeyQ]"], "action": "pane.zoom"},
            {"keys": ["[KeyQ]"], "mode": "probe", "action": "pane.zoom"}
        ]
    }));
    let k = Keystroke { modifiers: Modifiers::default(), key: "@".into(), key_char: Some("@".into()) };
    let p = Physical { altgr: Some(crate::keys::AltGr::Text), ..crate::keys::test_physical("key_q", false, Some('q')) };
    let altgr = KeyPress::new(&k, Some(p)).unwrap();
    let mut state = KeyState::default();
    assert_eq!(map.resolve(&mut state, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
    assert_eq!(map.resolve(&mut state, &altgr, performs), Outcome::Pass);
    assert!(state.pending.is_empty());
    state.enter("probe", false);
    assert_eq!(map.resolve(&mut state, &altgr, performs), Outcome::Swallow);
    assert!(assert_run(map.resolve(&mut state, &press("q", Some("key_q")), performs), "pane.zoom").is_some());
}

#[test]
fn sequences_keep_both_candidates_and_forward_the_winning_prefix() {
    let first = press("ctrl+q", Some("key_b"));
    for action in ["client.tab.new", crate::actions::KEY_FORWARD] {
        let map = ServerKeymap::parse(&json!({"bindings": [
            {"keys": ["ctrl+q", "x"], "action": "pane.zoom"},
            {"keys": ["ctrl+[KeyB]", "c"], "action": action},
        ]}));
        let mut st = KeyState::default();
        assert_eq!(map.resolve(&mut st, &first, performs), Outcome::Wait { mode: None });
        let outcome = map.resolve(&mut st, &logical("c"), performs);
        if action == crate::actions::KEY_FORWARD {
            let Outcome::Forward { prefix, key: final_chord, mode: None } = outcome else {
                panic!("expected Forward, got {outcome:?}");
            };
            let prefix: Vec<_> = prefix.iter().map(Chord::server_spelling).collect();
            assert_eq!(prefix, ["ctrl+[KeyB]"]);
            assert_eq!(final_chord, key("c"));
        } else {
            assert_eq!(outcome, run(action));
        }
        assert!(st.pending.is_empty());
    }
}

#[::core::prelude::v1::test]
fn lua_functions_get_the_key() {
    let (map, mut st) = (sample(), KeyState::default());
    assert_eq!(
        map.resolve(&mut st, &logical("ctrl+g"), performs),
        Outcome::Forward { prefix: Vec::new(), key: key("ctrl+g"), mode: None }
    );
}

#[test]
fn forwarding_tracks_the_winning_final_chord_not_just_the_available_code() {
    let final_press = press("ctrl+pageup", Some("numpad_9"));
    for (first, second, code) in
        [("ctrl+[Numpad9]", "ctrl+pageup", Some("numpad_9")), ("ctrl+pageup", "ctrl+[Numpad9]", None)]
    {
        let map = ServerKeymap::parse(&json!({"bindings": [
            {"keys": [first], "action": crate::actions::KEY_FORWARD},
            {"keys": [second], "action": crate::actions::KEY_FORWARD},
            {"keys": ["ctrl+b", first], "action": crate::actions::KEY_FORWARD},
            {"keys": ["ctrl+b", second], "action": crate::actions::KEY_FORWARD},
        ]}));
        let mut st = KeyState::default();
        let outcome = map.resolve(&mut st, &final_press, performs);
        let Outcome::Forward { prefix, key: final_chord, mode: None } = outcome else {
            panic!("expected Forward, got {outcome:?}");
        };
        assert!(prefix.is_empty());
        assert_eq!(final_chord, key(first));
        assert_eq!(final_chord.physical_key(), code);
        assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
        assert_eq!(
            map.resolve(&mut st, &final_press, performs),
            Outcome::Forward { prefix: vec![key("ctrl+b")], key: key(first), mode: None }
        );
    }
}

#[::core::prelude::v1::test]
fn a_mode_adds_its_keys_and_an_exclusive_one_takes_the_rest() {
    let (map, mut st) = (sample(), KeyState::default());
    assert_eq!(
        map.resolve(&mut st, &logical("ctrl+shift+m"), performs),
        Outcome::Run { action: "client.mode.enter".to_owned(), args: Some(json!({"name": "resize"})), mode: None }
    );
    assert_eq!(map.resolve(&mut st, &logical("h"), performs), Outcome::Pass, "h is a resize key only in resize");
    st.enter("resize", false);
    assert_eq!(map.resolve(&mut st, &logical("h"), performs), run_in("pane.split.right", &st.modes[0]));
    assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+p"), performs), run("client.palette.toggle"));
    assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Pass);
    assert_eq!(map.resolve(&mut st, &logical("esc"), performs), run_in("client.mode.exit", &st.modes[0]));
    st.enter("vi", false);
    assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Swallow);
    assert_eq!(map.resolve(&mut st, &logical("ctrl+shift+p"), performs), Outcome::Swallow);
    st.exit();
    assert_eq!(mode_names(&st), ["resize"]);
    st.exit_all();
    assert!(st.modes.is_empty());
}

#[test]
fn idle_escape_leaves_only_the_top_mode_unless_it_binds_or_blocks_escape() {
    let (mut map, mut st) = (mode_map(), KeyState::default());
    let escape = logical("esc");
    assert_eq!(map.resolve(&mut st, &escape, performs), Outcome::Pass);
    map.bindings.push(Binding {
        keys: vec![key("esc")],
        action: "client.tab.next".to_owned(),
        args: None,
        mode: None,
        source: BindingSource::Other,
        local: false,
    });

    st.enter("pick", false);
    for name in ["resize", "vi", "missing"] {
        st.enter(name, false);
        assert_eq!(map.resolve(&mut st, &escape, performs), Outcome::Swallow);
        assert_eq!(mode_names(&st), ["pick"]);
    }
    assert_eq!(map.resolve(&mut st, &escape, performs), run_in("pane.zoom", &st.modes[0]));
    assert_eq!(mode_names(&st), ["pick"]);
    st.exit();
    assert_eq!(map.resolve(&mut st, &escape, performs), run("client.tab.next"));

    st.enter("resize", false);
    assert_eq!(map.resolve(&mut st, &logical("shift+esc"), performs), Outcome::Pass);
    assert_eq!(mode_names(&st), ["resize"]);
    st.enter("nav", false);
    assert_eq!(map.resolve(&mut st, &escape, performs), Outcome::Blocked);
    assert_eq!(mode_names(&st), ["resize", "nav"]);

    let listed = |st: &KeyState| {
        let esc = Chord::parse("Escape").unwrap();
        map.next_keys(st, performs)
            .iter()
            .filter(|k| *k.key == esc)
            .map(|k| k.binding.action.clone())
            .collect::<Vec<_>>()
    };
    assert!(listed(&st).is_empty(), "a blocked Escape goes to the terminal");
    st.exit_all();
    assert_eq!(listed(&st), ["client.tab.next"]);
    st.enter("pick", false);
    assert_eq!(listed(&st), ["pane.zoom"]);
    for name in ["resize", "vi", "missing"] {
        st.enter(name, false);
        assert!(listed(&st).is_empty(), "Escape leaves {name} instead of running the binding below");
        st.exit();
    }

    // A press carries Escape by name and by position, so a binding for
    // either spelling loses to leaving the mode.
    st.exit_all();
    map.bindings.retain(|b| b.action != "client.tab.next");
    map.bindings.push(Binding {
        keys: vec![key("[Escape]")],
        action: "client.tab.previous".to_owned(),
        args: None,
        mode: None,
        source: BindingSource::Other,
        local: false,
    });
    let at_escape =
        |st: &KeyState| map.next_keys(st, performs).iter().filter(|k| KeyPress::bare_escape().matches(k.key)).count();
    assert_eq!(at_escape(&st), 1);
    st.enter("resize", false);
    assert_eq!(at_escape(&st), 0, "the physical binding never runs while Escape leaves the mode");
    assert_eq!(map.resolve(&mut st, &KeyPress::bare_escape(), performs), Outcome::Swallow);
    assert!(st.modes.is_empty());
    assert_eq!(map.resolve(&mut st, &KeyPress::bare_escape(), performs), run("client.tab.previous"));

    // nav blocks Escape by name; the press is blocked whichever spelling
    // the binding below uses.
    st.enter("nav", false);
    assert_eq!(at_escape(&st), 0, "a blocked Escape never reaches the physical binding");
    assert_eq!(map.resolve(&mut st, &KeyPress::bare_escape(), performs), Outcome::Blocked);
    assert_eq!(mode_names(&st), ["nav"]);
}

#[test]
fn escape_can_start_or_finish_a_sequence_but_does_not_exit_on_failure() {
    let (map, mut st) = (mode_map(), KeyState::default());
    let escape = logical("esc");
    st.enter("prefix", false);
    assert_eq!(map.resolve(&mut st, &escape, performs), Outcome::Wait { mode: Some(st.modes.last().unwrap().id) });
    assert_eq!(map.resolve(&mut st, &escape, performs), run_in("pane.zoom", &st.modes[0]));
    assert_eq!(mode_names(&st), ["prefix"]);
    st.exit();

    st.enter("resize", false);
    assert_eq!(
        map.resolve(&mut st, &logical("g"), performs),
        Outcome::Wait { mode: Some(st.modes.last().unwrap().id) }
    );
    assert_eq!(map.resolve(&mut st, &escape, performs), Outcome::Pass);
    assert!(st.pending.is_empty());
    assert_eq!(mode_names(&st), ["resize"]);
}

#[test]
fn one_shot_mode_is_used_only_after_its_own_binding_runs() {
    let (map, mut st) = (mode_map(), KeyState::default());
    st.enter("resize", true);
    assert_eq!(map.resolve(&mut st, &logical("u"), performs), Outcome::Pass);
    let owner = assert_run(map.resolve(&mut st, &logical("p"), performs), "client.palette.toggle");
    assert_eq!(owner, None);
    st.finish_binding(owner);
    assert_eq!(
        map.resolve(&mut st, &logical("g"), performs),
        Outcome::Wait { mode: Some(st.modes.last().unwrap().id) }
    );
    assert_eq!(mode_names(&st), ["resize"]);
    let owner = assert_run(map.resolve(&mut st, &logical("h"), performs), "pane.zoom");
    assert_eq!(owner, Some(st.modes[0].id));
    st.finish_binding(owner);
    assert!(st.modes.is_empty());

    st.enter("resize", false);
    for _ in 0..2 {
        let owner = assert_run(map.resolve(&mut st, &logical("h"), performs), "pane.split.right");
        assert_eq!(owner, Some(st.modes[0].id));
        st.finish_binding(owner);
        assert_eq!(mode_names(&st), ["resize"]);
    }
}

#[test]
fn one_shot_cleanup_respects_explicit_exit_and_new_entries() {
    let (map, mut st) = (mode_map(), KeyState::default());
    st.enter("nav", false);
    st.enter("resize", true);
    let owner = assert_run(map.resolve(&mut st, &logical("e"), performs), "client.mode.exit");
    st.exit();
    st.finish_binding(owner);
    assert_eq!(mode_names(&st), ["nav"]);
    st.exit_all();

    for (chord, name, once) in [("v", "vi", false), ("r", "resize", true)] {
        st.enter("resize", true);
        let owner = assert_run(map.resolve(&mut st, &logical(chord), performs), "client.mode.enter");
        assert_eq!(owner, Some(st.modes[0].id));
        st.enter(name, once);
        st.finish_binding(owner);
        assert_eq!(mode_names(&st), [name]);
        assert_ne!(owner, Some(st.modes[0].id));
        st.exit_all();
    }
}

#[test]
fn modes_check_newest_first_and_report_the_owner_even_when_it_is_lower() {
    let (map, mut st) = (mode_map(), KeyState::default());
    st.enter("resize", false);
    st.enter("vi", true);
    assert_eq!(map.resolve(&mut st, &logical("h"), performs), Outcome::Swallow);
    assert_eq!(mode_names(&st), ["resize", "vi"]);
    st.exit_all();

    st.enter("nav", true);
    st.enter("resize", false);
    assert_eq!(map.resolve(&mut st, &logical("h"), performs), run_in("pane.split.right", &st.modes[1]));
    assert_eq!(map.resolve(&mut st, &logical("x"), performs), Outcome::Blocked);
    let owner = assert_run(map.resolve(&mut st, &logical("j"), performs), "pane.split.down");
    assert_eq!(owner, Some(st.modes[0].id));
    st.finish_binding(owner);
    assert_eq!(mode_names(&st), ["resize"]);
}

#[test]
fn reload_drops_unknown_modes_and_pending_keys_but_keeps_known_entries() {
    let (map, mut st) = (mode_map(), KeyState::default());
    st.enter("vi", false);
    st.enter("nav", true);
    let retained = st.modes.clone();
    st.enter("resize", true);
    assert_eq!(
        map.resolve(&mut st, &logical("g"), performs),
        Outcome::Wait { mode: Some(st.modes.last().unwrap().id) }
    );

    let new_map = ServerKeymap::parse(&json!({"modes": [{"name": "vi"}, {"name": "nav"}]}));
    st.reload(&new_map);
    assert_eq!(st.modes, retained);
    assert!(st.pending.is_empty());
}

#[test]
fn a_modes_single_key_block_applies_to_fallback_after_a_failed_sequence() {
    let map = ServerKeymap::parse(&json!({
        "bindings": [
            {"keys": ["ctrl+b", "c"], "action": "client.tab.new"},
            {"keys": ["ctrl+b", "ctrl+shift+q"], "action": "pane.unknown"},
            {"keys": ["ctrl+d", "ctrl+shift+q"], "action": "pane.zoom"},
            {"keys": ["ctrl+shift+q"], "action": "client.tab.next"},
        ],
        "modes": [{"name": "nav", "blocked": [["ctrl+shift+[KeyJ]"]]}, {"name": "resize"}],
    }));
    let last = press("ctrl+shift+q", Some("key_j"));
    let mut st = KeyState::default();
    assert_eq!(map.resolve(&mut st, &last, performs), run("client.tab.next"));
    st.enter("nav", false);
    st.enter("resize", false);
    assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
    assert_eq!(map.resolve(&mut st, &last, performs), Outcome::Blocked);
    assert!(st.pending.is_empty());
    assert_eq!(map.resolve(&mut st, &logical("ctrl+d"), performs), Outcome::Wait { mode: None });
    assert_eq!(map.resolve(&mut st, &last, performs), run("pane.zoom"));
}

#[test]
fn a_blocked_sequence_does_not_block_a_separate_single_key() {
    let map = ServerKeymap::parse(&json!({
        "bindings": [{"keys": ["ctrl+b"], "action": "client.tab.next"}],
        "modes": [{"name": "nav", "blocked": [["ctrl+b", "c"]]}],
    }));
    let mut st = KeyState::default();
    st.enter("nav", false);
    assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), run("client.tab.next"));
}

#[test]
fn a_modes_bindings_and_blocks_apply_to_both_candidates() {
    let map = ServerKeymap::parse(&json!({
        "bindings": [
            {"keys": ["ctrl+[KeyA]"], "action": "pane.zoom"},
            {"keys": ["ctrl+a"], "action": "client.tab.next", "mode": "nav"},
            {"keys": ["ctrl+q", "c"], "action": "client.tab.new"},
            {"keys": ["ctrl+q", "d"], "action": "client.tab.new"},
        ],
        "modes": [{"name": "nav", "blocked": [["ctrl+[KeyB]", "c"]]}],
    }));
    let a = press("ctrl+a", Some("key_a"));
    let b = press("ctrl+q", Some("key_b"));
    let mut st = KeyState::default();
    assert_eq!(map.resolve(&mut st, &a, performs), run("pane.zoom"));
    st.enter("nav", false);
    assert_eq!(map.resolve(&mut st, &a, performs), run_in("client.tab.next", &st.modes[0]));
    assert_eq!(map.resolve(&mut st, &b, performs), Outcome::Wait { mode: None });
    assert_eq!(map.resolve(&mut st, &logical("c"), performs), Outcome::Blocked);
    assert!(st.pending.is_empty());
    assert_eq!(map.resolve(&mut st, &b, performs), Outcome::Wait { mode: None });
    assert_eq!(map.resolve(&mut st, &logical("d"), performs), run("client.tab.new"));
}

fn next(map: &ServerKeymap, st: &KeyState) -> Vec<(String, String, bool)> {
    map.next_keys(st, performs).iter().map(|n| (n.key.hint(), n.binding.action.clone(), n.more)).collect()
}

fn owned(rows: &[(&str, &str, bool)]) -> Vec<(String, String, bool)> {
    rows.iter().map(|(k, a, more)| ((*k).to_owned(), (*a).to_owned(), *more)).collect()
}

#[test]
fn key_hints_list_what_can_follow_the_keys_typed() {
    let map = ServerKeymap::parse(&json!({
        "bindings": [
            {"keys": ["ctrl+b", "c"], "action": "client.tab.new"},
            {"keys": ["ctrl+b", "shift+/"], "action": "client.key_hints.show"},
            {"keys": ["ctrl+b", "c"], "action": "pane.zoom"},
            {"keys": ["ctrl+b", "u"], "action": "pane.unknown"},
            {"keys": ["ctrl+b", "g", "g"], "action": "client.scroll.top"},
            {"keys": ["ctrl+b", "g", "e"], "action": "client.scroll.bottom"},
            {"keys": ["ctrl+a", "x"], "action": "pane.zoom"},
        ],
    }));
    let mut st = KeyState::default();
    assert_eq!(map.resolve(&mut st, &logical("ctrl+b"), performs), Outcome::Wait { mode: None });
    // The first binding for a key wins, as when the key is pressed, and
    // one this client can't perform is skipped.
    assert_eq!(
        next(&map, &st),
        owned(&[
            ("C", "client.tab.new", false),
            ("Shift+/", "client.key_hints.show", false),
            ("G", "client.scroll.top", true),
        ]),
    );
    assert_eq!(map.resolve(&mut st, &logical("g"), performs), Outcome::Wait { mode: None });
    assert_eq!(next(&map, &st), owned(&[("G", "client.scroll.top", false), ("E", "client.scroll.bottom", false)]));
}

#[test]
fn key_hints_follow_the_modes_in_effect() {
    let map = ServerKeymap::parse(&json!({
        "bindings": [
            {"keys": ["h"], "action": "pane.split.right", "mode": "resize"},
            {"keys": ["x"], "action": "client.tab.next"},
            {"keys": ["h"], "action": "client.tab.previous"},
            {"keys": ["n"], "action": "client.tab.new"},
            {"keys": ["j"], "action": "pane.zoom", "mode": "vi"},
        ],
        "modes": [{"name": "resize", "blocked": [["x"]]}, {"name": "vi", "exclusive": true}],
    }));
    let mut st = KeyState::default();
    st.enter("resize", false);
    // The mode's own key hides the global one; a blocked key is not listed.
    assert_eq!(next(&map, &st), owned(&[("H", "pane.split.right", false), ("N", "client.tab.new", false)]));
    st.enter("vi", false);
    assert_eq!(next(&map, &st), owned(&[("J", "pane.zoom", false)]));
}
