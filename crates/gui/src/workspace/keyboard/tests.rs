use gpui_kit::Modifiers;
use serde_json::json;

use super::*;

#[::core::prelude::v1::test]
fn a_held_sequence_key_cannot_borrow_the_prefix_press() {
    use crate::server_keymap::{KeyState, Outcome, ServerKeymap};

    let event = |key: &str, control, is_held| KeyDownEvent {
        keystroke: Keystroke {
            key: key.to_owned(),
            key_char: None,
            modifiers: Modifiers { control, ..Modifiers::default() },
        },
        is_held,
        prefer_character_input: false,
    };
    let map = ServerKeymap::parse(&json!({"bindings": [{"keys": ["ctrl+b", "c"], "action": "client.tab.new"}]}));
    let mut state = KeyState::default();
    let prefix = event("b", true, false);
    let last = RepeatKey::new(&prefix.keystroke, None);
    let press = KeyPress::new(&prefix.keystroke, None).unwrap();
    assert_eq!(map.resolve(&mut state, &press, |_| true), Outcome::Wait { mode: None });
    let held = event("c", false, true);
    assert!(!last.matches(&held.keystroke.key, None));
    assert_eq!(map.held(&state, |_| false), Outcome::Swallow);
    assert_eq!(state.pending, [press]);
}

fn press(key: &str, control: bool, shift: bool) -> Option<Command> {
    let k =
        Keystroke { modifiers: Modifiers { control, shift, ..Modifiers::default() }, key: key.into(), key_char: None };
    shortcut(&k, &crate::keybind::Keymap::default())
}

fn forward_from_fixture(sequence: &[&str], key: &str, control: bool, physical: Physical, is_held: bool) -> ServerKey {
    use crate::server_keymap::{KeyState, Outcome, ServerKeymap};

    let map = ServerKeymap::parse(&json!({"bindings": [{"keys": sequence, "action": crate::actions::KEY_FORWARD}]}));
    let event = KeyDownEvent {
        keystroke: Keystroke {
            key: key.into(),
            key_char: (!control).then(|| key.to_owned()),
            modifiers: Modifiers { control, ..Modifiers::default() },
        },
        is_held,
        prefer_character_input: false,
    };
    let first = Keystroke {
        key: sequence[0].strip_prefix("ctrl+").unwrap().into(),
        modifiers: Modifiers { control: true, ..Modifiers::default() },
        key_char: None,
    };
    let mut state = KeyState::default();
    assert_eq!(map.resolve(&mut state, &KeyPress::new(&first, None).unwrap(), |_| true), Outcome::Wait { mode: None });
    let press = KeyPress::new(&event.keystroke, Some(physical)).unwrap();
    let Outcome::Forward { prefix, key, mode: None } = map.resolve(&mut state, &press, |_| true) else {
        panic!("fixture must resolve to a forward");
    };
    assert!(state.pending.is_empty());
    ServerKey::forward(&event, Some(physical), &key, &prefix, false)
}

#[::core::prelude::v1::test]
fn a_printable_sequence_forwards_only_the_committed_key() {
    for (binding, text, position, unshifted, shift) in
        [("c", "c", "key_c", 'c', false), ("shift+5", "%", "digit_5", '5', true)]
    {
        let physical = keys::test_physical(position, shift, Some(unshifted));
        let ServerKey::CommitText(by) = forward_from_fixture(&["ctrl+b", binding], text, false, physical, false) else {
            panic!("printable forwards must wait for the input method");
        };
        let (keys, prefix) = TypedBy::commit(Some(by), text);
        assert_eq!(prefix, ["ctrl+b"]);
        let keys: Vec<_> = keys.map(|key| key.to_json()).collect();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0]["text"], text);
        assert_eq!(keys[0]["key"], position);
        assert_eq!(keys[0]["mods"], if shift { "shift" } else { "" });
    }
}

#[::core::prelude::v1::test]
fn a_modified_sequence_forwards_the_pressed_position_and_repeat_state() {
    let physical = keys::test_physical("key_s", false, Some('s'));
    for (held, action) in [(false, "press"), (true, "repeat")] {
        let ServerKey::Forward(key, prefix) = forward_from_fixture(&["ctrl+x", "ctrl+s"], "s", true, physical, held)
        else {
            panic!("modified forwards must go directly to the terminal");
        };
        assert_eq!(prefix, ["ctrl+x"]);
        assert_eq!(key.to_json()["key"], "key_s");
        assert_eq!(key.to_json()["action"], action);
    }
}

#[::core::prelude::v1::test]
fn a_dead_key_does_not_lend_its_sequence_to_a_later_commit() {
    let prefix = [crate::server_keymap::parse_key("ctrl+b").unwrap()];
    for (chord, name, position, composing, text) in [
        ("[Quote]", "'", "quote", false, None),
        ("[Quote]", "'", "quote", true, Some("´")),
        ("[Equal]", "dead_acute", "equal", true, None),
    ] {
        let key = crate::server_keymap::parse_key(chord).unwrap();
        let physical = keys::test_physical(position, false, None);
        let ev = KeyDownEvent {
            keystroke: Keystroke {
                key: name.into(),
                key_char: text.map(str::to_owned),
                modifiers: Modifiers::default(),
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert!(matches!(
            (composing, ServerKey::forward(&ev, Some(physical), &key, &prefix, composing)),
            (_, ServerKey::ForwardAsInput)
        ));
    }
}

#[::core::prelude::v1::test]
fn only_text_matching_a_physical_down_has_a_physical_key() {
    let mut by = TypedBy::new(Some(keys::test_physical("key_a", false, Some('a'))), false);
    let matching_code = |by: &TypedBy, text, code| by.physical_key(text, code).map(|key| key.code);
    assert_eq!(matching_code(&by, "a", Some(38)), None, "an IME-only commit has no terminal down");
    by.physical_commit = Some((PhysicalKey { code: 38, pair_release: true }, 'a'));
    assert_eq!(matching_code(&by, "a", Some(38)), Some(38));
    assert_eq!(matching_code(&by, "a", None), None);
    assert_eq!(matching_code(&by, "a", Some(56)), None);
    assert_eq!(matching_code(&by, "ab", Some(38)), None);
    assert_eq!(matching_code(&by, "á", Some(38)), None);
    by.at -= TYPED_BY_WINDOW;
    assert_eq!(matching_code(&by, "a", Some(38)), None);
}

#[::core::prelude::v1::test]
fn an_unrelated_delayed_or_multi_character_commit_drops_the_sequence() {
    let physical = keys::test_physical("key_c", false, Some('c'));
    for (delay, text) in [(TYPED_BY_WINDOW, "c"), (Duration::ZERO, "あい"), (Duration::ZERO, ""), (Duration::ZERO, "d")]
    {
        let mut by = TypedBy::new(Some(physical), true);
        by.forward = Some(('c', vec!["ctrl+b".into()]));
        by.at -= delay;
        let (keys, prefix) = TypedBy::commit(Some(by), text);
        assert!(prefix.is_empty());
        assert_eq!(keys.collect::<Vec<_>>(), text.chars().map(|c| keys::typed(c, None)).collect::<Vec<_>>());
    }
}

#[::core::prelude::v1::test]
fn dismiss_notice_has_its_own_shortcut() {
    let key = Keystroke {
        modifiers: Modifiers { control: true, alt: true, shift: true, ..Modifiers::default() },
        key: ".".into(),
        key_char: None,
    };
    assert_eq!(shortcut(&key, &crate::keybind::Keymap::default()), Some(Command::DismissNotice));
    let shortcuts = crate::settings::default_shortcuts();
    let owners: Vec<_> = shortcuts.iter().filter(|row| row.default_keys.contains(&"Ctrl+Alt+Shift+.")).collect();
    assert_eq!(owners.len(), 1);
    assert_eq!(owners[0].id, "client.notice.dismiss");
}

// The glob import of gpui_kit brings GPUI's own `test` attribute.
#[::core::prelude::v1::test]
fn shifted_symbol_shortcuts_arrive_without_shift() {
    assert_eq!(press("@", true, false), Some(Command::GoToTabNumber(2)));
    assert_eq!(press("}", true, false), Some(Command::NextTab));
    assert_eq!(press("t", true, true), Some(Command::NewTab));
}

#[::core::prelude::v1::test]
fn go_to_tab_digits_follow_shortcut_settings() {
    let default_keys = Keymap::default();
    let mut entries = crate::settings::default_shortcuts();
    entries.iter_mut().find(|e| e.id == "client.tab.goto=3").unwrap().custom_keys = Some(vec![]);
    let custom_keys = Keymap::new(&entries);
    for n in 1..=9 {
        let k = Keystroke {
            modifiers: Modifiers { control: true, shift: true, ..Modifiers::default() },
            key: n.to_string(),
            key_char: None,
        };
        assert_eq!(shortcut(&k, &default_keys), Some(Command::GoToTabNumber(n)));
        assert_eq!(shortcut(&k, &custom_keys), (n != 3).then_some(Command::GoToTabNumber(n)));
    }
}

#[::core::prelude::v1::test]
fn the_new_actions_have_free_keys() {
    assert_eq!(press("\"", true, false), Some(Command::NavigateBack));
    assert_eq!(press("a", true, true), Some(Command::SelectAll));
    assert_eq!(press("pageup", true, true), Some(Command::PromptJump(true)));
    assert_eq!(press("pagedown", true, true), Some(Command::PromptJump(false)));
    // The unshifted keys keep their jobs.
    assert_eq!(press("pageup", true, false), Some(Command::PrevTab));
    assert_eq!(press("'", true, false), None);
    assert_eq!(press("a", true, false), None);
}

#[::core::prelude::v1::test]
fn the_browser_and_refresh_keys_are_free() {
    assert_eq!(press("g", true, true), Some(Command::GoToDirectory));
    assert_eq!(press("i", true, true), Some(Command::InsertPath));
    assert_eq!(press("r", true, true), Some(Command::RefreshSessions));
    // Plain ctrl with these letters stays with the terminal: ctrl+g is
    // bell or abort, ctrl+i is tab, ctrl+r is history search.
    for k in ["g", "i", "r"] {
        assert_eq!(press(k, true, false), None);
    }
}

#[::core::prelude::v1::test]
fn settings_shortcut_uses_ctrl_shift_comma() {
    assert_eq!(press("<", true, false), Some(Command::OpenSettings));
    assert_eq!(press(",", true, true), Some(Command::OpenSettings));
    assert_eq!(press(",", true, false), None);
}

#[::core::prelude::v1::test]
fn plain_ctrl_keys_stay_with_the_terminal() {
    assert_eq!(press("[", true, false), None);
    assert_eq!(press("t", true, false), None);
    assert_eq!(press("c", true, false), None);
    assert_eq!(press("pagedown", true, false), Some(Command::NextTab));
}
