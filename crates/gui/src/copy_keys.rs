//! Copy mode's keys, read from the code that answers a key in copy mode:
//! `rex_core::copy_mode::default_act` for what a key runs, and the registry
//! for what each thing is called. The Settings page lists them; nothing here
//! is a second table of keys that could drift from the handler.

use std::borrow::Cow;

use gpui_kit::Keystroke;

use crate::{
    actions::ClientActions,
    commands::{self, Run},
    copymode::{Act, CopyMode, default_act},
    keybind::{KeyPress, Keymap},
    keys::Physical,
    server_keymap::{KeyState, ModeId, Outcome as KeyOutcome, ServerKeymap},
    workspace::{Command, shortcut_with_physical},
};

pub enum Route {
    Character,
    Binding(Command, Option<ModeId>, bool),
    Default(Act),
    Outside,
}

#[allow(clippy::too_many_arguments)]
pub fn route(
    copy: &CopyMode,
    key: &Keystroke,
    physical: Option<Physical>,
    leader: bool,
    state: &KeyState,
    map: Option<&ServerKeymap>,
    actions: &ClientActions,
    keys: &Keymap,
) -> Route {
    let m = key.modifiers;
    if copy.wants_text() {
        if copy.awaiting_find_char() && shortcut_with_physical(key, physical, keys) == Some(Command::Paste) {
            return Route::Outside;
        }
        return Route::Character;
    }
    if leader || !state.pending.is_empty() {
        return Route::Outside;
    }
    if let Some(binding) = copy_mode_binding(KeyPress::new(key, physical), state, map, actions) {
        return binding;
    }
    if m.alt || m.platform || m.function || physical.is_some_and(|p| p.altgr.is_some()) {
        return Route::Outside;
    }
    // Raw Shift on an unnamed key can belong to the input to Compose, not its result.
    let shift = m.shift || physical.is_some_and(|p| p.name.is_some() && p.shift);
    let name = key_name(key);
    exact_default(&name, m.control, shift, |ctrl| copy.default_key(&name, ctrl)).map_or(Route::Outside, Route::Default)
}

fn copy_mode_binding(
    press: Option<KeyPress>,
    state: &KeyState,
    map: Option<&ServerKeymap>,
    actions: &ClientActions,
) -> Option<Route> {
    let (press, map) = (press?, map?);
    // Leave sequence, mode and repeat state to the ordinary key handler
    // whenever it owns the press.
    match map.resolve(&mut state.clone(), &press, |action| actions.performs(action)) {
        KeyOutcome::Run { action, args, mode } => match actions.command(&action, args.as_ref()) {
            Some(cmd @ Command::InCopyMode(..)) => Some(Route::Binding(cmd, mode, actions.repeats(&action))),
            _ => mode.map(|_| Route::Outside),
        },
        KeyOutcome::Wait { mode } | KeyOutcome::Forward { mode, .. } => mode.map(|_| Route::Outside),
        KeyOutcome::Swallow | KeyOutcome::Blocked => Some(Route::Outside),
        KeyOutcome::Pass | KeyOutcome::Scoped => None,
    }
}

pub fn key_name(key: &Keystroke) -> Cow<'_, str> {
    // GPUI keeps letters lowercase but delivers the shifted form of symbols.
    if key.modifiers.shift && key.key.len() == 1 && key.key.as_bytes()[0].is_ascii_lowercase() {
        Cow::Owned(key.key.to_ascii_uppercase())
    } else {
        Cow::Borrowed(&key.key)
    }
}

fn shifted_key(key: &str) -> bool {
    key.len() == 1 && (key.as_bytes()[0].is_ascii_uppercase() || matches!(key, "?" | "^" | "$" | "%" | "{" | "}"))
}

fn exact_default(key: &str, ctrl: bool, shift: bool, lookup: impl Fn(bool) -> Option<Act>) -> Option<Act> {
    // Shift can produce a logical symbol or digit on another layout, such
    // as `/` on Shift+7. Only Control needs the raw Shift bit for those keys.
    let symbol_or_digit =
        key.len() == 1 && key.as_bytes()[0].is_ascii_graphic() && !key.as_bytes()[0].is_ascii_alphabetic();
    if shift && (ctrl || !(shifted_key(key) || symbol_or_digit)) {
        return None;
    }
    let act = lookup(ctrl)?;
    // The shared table accepts Control on some plain chords for rex-tui.
    // Only chords with their own Control action belong to rex-gui copy mode.
    (!ctrl || (!shifted_key(key) && lookup(false) != Some(act))).then_some(act)
}

/// One line of the copy mode group: an action, the argument it takes, and
/// the keys that run it.
pub struct Row {
    pub title: &'static str,
    /// `to: left` for a motion, `digit: 3` for a count.
    pub argument: Option<String>,
    pub keys: Vec<String>,
}

/// A key copy mode may answer, named as the handler names it.
const NAMED: &[&str] = &[
    "escape",
    "enter",
    "home",
    "end",
    "pageup",
    "pagedown",
    "left",
    "right",
    "up",
    "down",
    "space",
    "tab",
    "backspace",
    "delete",
];
const CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789/?;,.-=[]\\'`~!@#$%^&*()_+{}|:\"<>";

/// The keys that run `act`, named keys such as the arrows first and then the
/// characters, with ctrl and without.
pub fn keys_for(act: &Act) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut consider = |key: &str, ctrl: bool| {
        // `0` answers as a count only while one is being typed, so both
        // states are asked.
        for counting in [false, true] {
            if exact_default(key, ctrl, shifted_key(key), |ctrl| default_act(key, ctrl, counting)).as_ref() == Some(act)
            {
                let label = key_label(key, ctrl);
                if !out.contains(&label) {
                    out.push(label);
                }
            }
        }
    };
    for key in NAMED {
        consider(key, false);
        consider(key, true);
    }
    for c in CHARS.chars() {
        let key = c.to_string();
        consider(&key, false);
        consider(&key, true);
    }
    out
}

/// A key as the page shows it: `Q`, `Shift W`, `Ctrl D`, `←`.
fn key_label(key: &str, ctrl: bool) -> String {
    let shown = match key {
        "escape" => "Esc".to_owned(),
        "enter" => "⏎".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        "pageup" => "PgUp".to_owned(),
        "pagedown" => "PgDn".to_owned(),
        "space" => "Space".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "tab" => "Tab".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "delete" => "Delete".to_owned(),
        "?" => "Shift /".to_owned(),
        // A capital means shift is held, as the window delivers it.
        k if k.len() == 1 && k.chars().all(|c| c.is_ascii_uppercase()) => format!("Shift {k}"),
        k => k.to_uppercase(),
    };
    if ctrl { format!("Ctrl {shown}") } else { shown }
}

/// Every copy-mode action with the keys that run it, in the order the
/// registry lists them.
pub fn rows() -> Vec<Row> {
    let mut out = Vec::new();
    for entry in commands::entries() {
        match &entry.run {
            Run::Command(Command::InCopyMode(act, _)) => {
                out.push(Row { title: &entry.title, argument: None, keys: keys_for(act) });
            }
            Run::CopyMode(action) => {
                out.extend(action.default_choices().into_iter().map(|(label, act)| Row {
                    title: &entry.title,
                    argument: Some(label),
                    keys: keys_for(&act),
                }));
            }
            _ => {}
        }
    }
    out.retain(|row| !row.keys.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use ghostty_vt::{Terminal, terminal::Options};
    use gpui_kit::Modifiers;
    use rex_core::pane::Pane;
    use serde_json::json;

    use super::*;
    use crate::copymode::{Motion, Outcome, Shape};

    fn stroke(name: &str, control: bool, shift: bool) -> Keystroke {
        Keystroke { key: name.into(), key_char: None, modifiers: Modifiers { control, shift, ..Modifiers::default() } }
    }

    fn pane() -> (Pane, CopyMode) {
        let mut t = Terminal::new(Options { cols: 20, rows: 10, max_scrollback: 1000 }).unwrap();
        t.vt_write(b"zero alpha\r\none\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\x1b[1;3H");
        let mut pane = Pane::for_terminal(t).unwrap();
        let copy = CopyMode::enter("fixture", &mut pane).unwrap();
        (pane, copy)
    }

    #[test]
    fn a_single_copy_binding_replaces_the_default_search_and_motions_run_once() {
        let map = ServerKeymap::parse(&json!({"bindings": [{"keys": ["/"], "action": "pane.copy_mode.swap_ends"}]}));
        let actions = ClientActions::new();
        let keys = Keymap::from_server(&map, &actions);
        let search = stroke("/", false, false);
        let (mut pane, mut copy) = pane();
        let resolve = |copy: &CopyMode, key: &Keystroke| {
            route(copy, key, None, false, &KeyState::default(), Some(&map), &actions, &keys)
        };
        assert_eq!(copy.act(Act::Select(Shape::Chars), &mut pane), Outcome::Stay);
        assert_eq!(copy.act(Act::Move(Motion::Right), &mut pane), Outcome::Stay);
        let Route::Binding(Command::InCopyMode(act @ Act::SwapEnds, count), None, false) = resolve(&copy, &search)
        else {
            panic!("the binding must win over Find");
        };
        assert_eq!(copy.act_with_count(act, count, &mut pane), Outcome::Stay);
        assert_eq!((copy.col, copy.anchor), (2, Some((3, 0))));
        assert!(copy.prompt.is_none());
        for (name, ctrl, shift, expected) in [
            ("h", false, false, Act::Move(Motion::Left)),
            ("v", true, false, Act::Select(Shape::Block)),
            ("v", false, true, Act::Select(Shape::Lines)),
            ("5", false, false, Act::Count(5)),
            ("j", false, false, Act::Move(Motion::Down)),
        ] {
            let key = stroke(name, ctrl, shift);
            assert!(matches!(resolve(&copy, &key), Route::Default(act) if act == expected));
            assert_eq!(copy.key_typed(&key_name(&key), ctrl, None, &mut pane), Outcome::Stay);
        }
        assert_eq!((copy.row, copy.col, copy.shape), (5, 1, Shape::Lines));
    }

    #[test]
    fn percent_respects_a_copy_mode_binding_and_leaves_control_shortcuts_alone() {
        let (_, copy) = pane();
        let actions = ClientActions::new();
        let keys = Keymap::default();
        let physical = Some(crate::keys::test_physical("digit_5", true, Some('5')));
        let resolve = |ctrl, map: Option<&ServerKeymap>| {
            route(&copy, &stroke("%", ctrl, false), physical, false, &KeyState::default(), map, &actions, &keys)
        };
        assert!(matches!(resolve(false, None), Route::Default(Act::Move(Motion::MatchingBracket))));
        assert!(matches!(resolve(true, None), Route::Outside));
        let map = ServerKeymap::parse(&json!({"bindings": [{"keys": ["shift+5"], "action": "pane.copy_mode.exit"}]}));
        assert!(matches!(resolve(false, Some(&map)), Route::Binding(Command::InCopyMode(Act::Exit, None), None, _)));
    }

    #[test]
    fn copy_bindings_use_the_top_layer_and_finish_one_shot_modes() {
        let map = ServerKeymap::parse(&json!({"bindings": [
            {"keys": ["/"], "action": "pane.copy_mode.swap_ends"},
            {"keys": ["/"], "action": "pane.copy_mode.exit", "mode": "once"}
        ], "modes": [{"name": "once"}]}));
        let actions = ClientActions::new();
        let keys = Keymap::from_server(&map, &actions);
        let (_, copy) = pane();
        let key = stroke("/", false, false);
        let mut state = KeyState::default();
        state.enter("once", true);
        let Route::Binding(Command::InCopyMode(Act::Exit, None), mode @ Some(_), false) =
            route(&copy, &key, None, false, &state, Some(&map), &actions, &keys)
        else {
            panic!("the active mode must win");
        };
        state.finish_binding(mode);
        assert!(matches!(
            route(&copy, &key, None, false, &state, Some(&map), &actions, &keys),
            Route::Binding(Command::InCopyMode(Act::SwapEnds, None), None, false)
        ));
    }

    #[test]
    fn a_non_copy_mode_binding_shadows_a_global_copy_binding() {
        let map = ServerKeymap::parse(&json!({"bindings": [
            {"keys": ["/"], "action": "pane.copy_mode.swap_ends"},
            {"keys": ["/"], "action": "client.find.open", "mode": "once"}
        ], "modes": [{"name": "once"}]}));
        let actions = ClientActions::new();
        let keys = Keymap::from_server(&map, &actions);
        let (_, copy) = pane();
        let key = stroke("/", false, false);
        let mut state = KeyState::default();
        state.enter("once", true);
        assert!(matches!(route(&copy, &key, None, false, &state, Some(&map), &actions, &keys), Route::Outside));
        let press = KeyPress::new(&key, None).unwrap();
        assert!(matches!(
            map.resolve(&mut state, &press, |name| actions.performs(name)),
            crate::server_keymap::Outcome::Run { action, mode: Some(_), .. } if action == "client.find.open"
        ));
    }

    #[test]
    fn only_a_modes_forward_binding_takes_a_copy_default() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["j"], "action": "client.key.forward", "mode": "script"},
                {"keys": ["j"], "action": "client.key.forward"},
            ],
            "modes": [{"name": "script"}]
        }));
        let actions = ClientActions::new();
        let keys = Keymap::from_server(&map, &actions);
        let (_, copy) = pane();
        let key = stroke("j", false, false);
        let mut state = KeyState::default();
        assert!(matches!(
            route(&copy, &key, None, false, &state, Some(&map), &actions, &keys),
            Route::Default(Act::Move(Motion::Down))
        ));
        state.enter("script", false);
        assert!(matches!(route(&copy, &key, None, false, &state, Some(&map), &actions, &keys), Route::Outside));
    }

    #[test]
    fn only_a_modes_sequence_prefix_takes_a_copy_default() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["ctrl+b", "c"], "action": "client.tab.new", "mode": "sequence"},
                {"keys": ["ctrl+b", "c"], "action": "client.tab.new"},
            ],
            "modes": [{"name": "sequence"}]
        }));
        let actions = ClientActions::new();
        let keys = Keymap::from_server(&map, &actions);
        let (_, copy) = pane();
        let key = stroke("b", true, false);
        let mut state = KeyState::default();
        assert!(matches!(
            route(&copy, &key, None, false, &state, Some(&map), &actions, &keys),
            Route::Default(Act::Move(Motion::PageUp))
        ));
        state.enter("sequence", false);
        assert!(matches!(route(&copy, &key, None, false, &state, Some(&map), &actions, &keys), Route::Outside));
    }

    #[test]
    fn an_exclusive_mode_overrides_copy_bindings_and_defaults() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [{"keys": ["j"], "action": "pane.copy_mode.exit"}],
            "modes": [{"name": "exclusive", "exclusive": true}]
        }));
        let actions = ClientActions::new();
        let keys = Keymap::from_server(&map, &actions);
        let (_, copy) = pane();
        let mut state = KeyState::default();
        state.enter("exclusive", false);
        for name in ["j", "k"] {
            let key = stroke(name, false, false);
            assert!(matches!(route(&copy, &key, None, false, &state, Some(&map), &actions, &keys), Route::Outside));
            let press = KeyPress::new(&key, None).unwrap();
            assert_eq!(map.resolve(&mut state, &press, |name| actions.performs(name)), KeyOutcome::Swallow);
        }
    }

    #[test]
    fn a_blocked_key_skips_copy_bindings_and_defaults() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [{"keys": ["j"], "action": "pane.copy_mode.exit"}],
            "modes": [{"name": "blocked", "blocked": [["j"], ["k"]]}]
        }));
        let actions = ClientActions::new();
        let keys = Keymap::from_server(&map, &actions);
        let (_, copy) = pane();
        let mut state = KeyState::default();
        state.enter("blocked", false);
        for name in ["j", "k"] {
            let key = stroke(name, false, false);
            assert!(matches!(route(&copy, &key, None, false, &state, Some(&map), &actions, &keys), Route::Outside));
            let press = KeyPress::new(&key, None).unwrap();
            assert_eq!(map.resolve(&mut state, &press, |name| actions.performs(name)), KeyOutcome::Blocked);
        }
    }

    #[test]
    fn a_mode_sequence_takes_copy_keys_at_both_positions() {
        let map = ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": ["j", "k"], "action": "client.find.open", "mode": "sequence"},
                {"keys": ["j"], "action": "pane.copy_mode.exit"},
                {"keys": ["k"], "action": "pane.copy_mode.exit"}
            ],
            "modes": [{"name": "sequence"}]
        }));
        let actions = ClientActions::new();
        let keys = Keymap::from_server(&map, &actions);
        let (_, copy) = pane();
        let mut state = KeyState::default();
        state.enter("sequence", false);
        let j = stroke("j", false, false);
        assert!(matches!(route(&copy, &j, None, false, &state, Some(&map), &actions, &keys), Route::Outside));
        assert!(state.pending.is_empty());
        assert_eq!(
            map.resolve(&mut state, &KeyPress::new(&j, None).unwrap(), |name| actions.performs(name)),
            KeyOutcome::Wait { mode: Some(state.modes[0].id) }
        );
        let k = stroke("k", false, false);
        assert!(matches!(route(&copy, &k, None, false, &state, Some(&map), &actions, &keys), Route::Outside));
        assert!(matches!(
            map.resolve(&mut state, &KeyPress::new(&k, None).unwrap(), |name| actions.performs(name)),
            KeyOutcome::Run { action, mode: Some(_), .. } if action == "client.find.open"
        ));
        assert!(state.pending.is_empty());
    }

    #[test]
    fn application_shortcuts_and_pending_sequences_get_their_keys() {
        let map = ServerKeymap::parse(&json!({"bindings": [
            {"keys": ["a", "h"], "action": "client.find.open"},
            {"keys": ["/"], "action": "pane.copy_mode.swap_ends"}
        ]}));
        let actions = ClientActions::new();
        let keys = Keymap::default();
        let mut state = KeyState::default();
        let (_, copy) = pane();
        for (name, command) in [("f", Command::Find), ("space", Command::Leader), ("v", Command::Paste)] {
            let key = stroke(name, true, true);
            assert!(matches!(route(&copy, &key, None, false, &state, Some(&map), &actions, &keys), Route::Outside));
            assert_eq!(shortcut_with_physical(&key, None, &keys), Some(command));
        }
        let hint = stroke("h", false, false);
        assert!(matches!(route(&copy, &hint, None, true, &state, Some(&map), &actions, &keys), Route::Outside));
        assert_eq!(crate::hints::follow(&hint, &json!({})), Some(Command::Focus("left")));
        let press = |key| KeyPress::new(&stroke(key, false, false), None).unwrap();
        assert_eq!(
            map.resolve(&mut state, &press("a"), |name| actions.performs(name)),
            KeyOutcome::Wait { mode: None }
        );
        assert!(matches!(route(&copy, &hint, None, false, &state, Some(&map), &actions, &keys), Route::Outside));
        assert!(matches!(map.resolve(&mut state, &press("h"), |name| actions.performs(name)),
            crate::server_keymap::Outcome::Run { action, .. } if action == "client.find.open"));
    }

    #[test]
    fn plain_unbound_text_falls_through_except_when_a_character_find_is_pending() {
        let (mut pane, mut copy) = pane();
        let actions = ClientActions::new();
        let keys = Keymap::default();
        let state = KeyState::default();
        for key in [stroke("a", false, false), stroke("space", false, false)] {
            assert!(matches!(route(&copy, &key, None, false, &state, None, &actions, &keys), Route::Outside));
            assert_eq!(crate::keys::route(&key, None), crate::keys::Route::Text);
        }
        assert_eq!(copy.key_typed("f", false, None, &mut pane), Outcome::Stay);
        let a = stroke("a", false, false);
        assert!(matches!(route(&copy, &a, None, true, &state, None, &actions, &keys), Route::Character));
        assert_eq!(copy.key_typed("a", false, None, &mut pane), Outcome::Stay);
        assert_eq!(copy.col, 5);
    }

    #[test]
    fn pending_find_releases_a_rebound_paste_on_its_physical_key() {
        let (mut pane, mut copy) = pane();
        let actions = ClientActions::new();
        let state = KeyState::default();
        let mut shortcuts = crate::settings::default_shortcuts();
        shortcuts.iter_mut().find(|entry| entry.id == "view.paste").unwrap().custom_keys =
            Some(vec!["Ctrl+Shift+[KeyB]".into()]);
        let keys = Keymap::new(&shortcuts);
        assert_eq!(copy.key_typed("f", false, None, &mut pane), Outcome::Stay);

        let physical = crate::keys::test_physical("key_b", true, Some('и'));
        let key = stroke("и", true, true);
        assert!(matches!(route(&copy, &key, Some(physical), false, &state, None, &actions, &keys), Route::Outside));
        assert_eq!(shortcut_with_physical(&key, Some(physical), &keys), Some(Command::Paste));
        assert!(matches!(route(&copy, &key, None, false, &state, None, &actions, &keys), Route::Character));
        let old_paste = stroke("v", true, true);
        assert!(matches!(route(&copy, &old_paste, None, false, &state, None, &actions, &keys), Route::Character));
    }

    #[test]
    fn copy_defaults_use_exact_modifiers_even_when_gpui_strips_shift() {
        let (_, copy) = pane();
        let actions = ClientActions::new();
        let keys = Keymap::default();
        let state = KeyState::default();
        for (key, physical) in [
            (stroke("escape", true, false), None),
            (stroke("pageup", true, false), None),
            (stroke("down", false, true), None),
            (stroke("^", true, false), Some(crate::keys::test_physical("digit_6", true, Some('6')))),
            (
                Keystroke { modifiers: Modifiers { alt: true, ..Modifiers::default() }, ..stroke("/", false, false) },
                None,
            ),
        ] {
            assert!(matches!(route(&copy, &key, physical, false, &state, None, &actions, &keys), Route::Outside));
        }
        assert!(matches!(
            route(
                &copy,
                &stroke("?", false, false),
                Some(crate::keys::test_physical("slash", true, Some('/'))),
                false,
                &state,
                None,
                &actions,
                &keys,
            ),
            Route::Default(Act::Search { back: true })
        ));
    }

    #[test]
    fn composed_motion_ignores_raw_shift_on_an_unnamed_key() {
        let (_, copy) = pane();
        let actions = ClientActions::new();
        let keys = Keymap::default();
        let state = KeyState::default();
        // Compose maps Shift+1 (!) to j after GPUI has cleared logical Shift.
        let key = Keystroke { key_char: Some("j".into()), ..stroke("j", false, false) };
        let physical = Physical { name: None, shift: true, altgr: None, unshifted: Some('1') };
        assert!(matches!(
            route(&copy, &key, Some(physical), false, &state, None, &actions, &keys),
            Route::Default(Act::Move(Motion::Down))
        ));
    }

    #[test]
    fn logical_punctuation_and_digits_can_be_shifted_on_another_layout() {
        let (_, copy) = pane();
        let actions = ClientActions::new();
        let keys = Keymap::default();
        let state = KeyState::default();
        for (key, position, unshifted, expected) in
            [("/", "digit_7", '7', Act::Search { back: false }), ("5", "digit_5", '(', Act::Count(5))]
        {
            let physical = Some(crate::keys::test_physical(position, true, Some(unshifted)));
            assert!(matches!(route(&copy, &stroke(key, false, false), physical, false, &state, None, &actions, &keys),
                Route::Default(act) if act == expected));
        }
    }

    /// Every listed key really runs its action, and every key the handler
    /// answers is listed: the page reads the handler, not a table.
    #[test]
    fn the_listed_keys_are_the_ones_copy_mode_answers() {
        for row in rows() {
            for key in &row.keys {
                assert!(!key.is_empty(), "{} has an empty key", row.title);
            }
        }
        // Asking the handler directly for each of a few keys gives the row
        // the page shows.
        let key = |shown: &str| -> (String, bool) {
            let (ctrl, shown) = match shown.strip_prefix("Ctrl ") {
                Some(rest) => (true, rest),
                None => (false, shown),
            };
            let shifted = shown.strip_prefix("Shift ");
            let named = match shown {
                "Esc" => "escape",
                "⏎" => "enter",
                "←" => "left",
                "→" => "right",
                "↑" => "up",
                "↓" => "down",
                "PgUp" => "pageup",
                "PgDn" => "pagedown",
                "Space" => "space",
                "Home" => "home",
                "End" => "end",
                "Tab" => "tab",
                "Backspace" => "backspace",
                "Delete" => "delete",
                other => other,
            };
            // The page shows a letter as a capital; the handler reads it
            // lowercase unless shift made it a capital of its own.
            let named = match (shifted, named.len()) {
                (Some("/"), _) => "?".to_owned(),
                (Some(capital), _) => capital.to_owned(),
                (None, 1) => named.to_lowercase(),
                _ => named.to_owned(),
            };
            (named, ctrl)
        };
        for row in rows() {
            for shown in &row.keys {
                let (name, ctrl) = key(shown);
                let counting = row.argument.as_deref().is_some_and(|a| a.starts_with("digit:"));
                let act = exact_default(&name, ctrl, shifted_key(&name), |ctrl| default_act(&name, ctrl, counting));
                assert!(act.is_some(), "{} lists {shown}, which copy mode doesn't answer", row.title);
            }
        }
        let rows = rows();
        let keys = |title: &str, argument: Option<&str>| -> Vec<String> {
            rows.iter()
                .find(|r| r.title == title && r.argument.as_deref() == argument)
                .unwrap_or_else(|| panic!("{title} {argument:?} isn't listed"))
                .keys
                .clone()
        };
        assert!(keys("Exit Copy Mode", None).contains(&"Esc".to_owned()));
        assert!(keys("Move Copy Mode Cursor", Some("to: left")).contains(&"H".to_owned()));
        assert!(keys("Move Copy Mode Cursor", Some("to: left")).contains(&"←".to_owned()));
        assert_eq!(keys("Move Copy Mode Cursor", Some("to: word_forward")), ["W"]);
        assert_eq!(keys("Move Copy Mode Cursor", Some("to: matching_bracket")), ["%"]);
        assert_eq!(keys("Select in Copy Mode", Some("mode: char")), ["V"]);
        assert_eq!(keys("Select in Copy Mode", Some("mode: line")), ["Shift V"]);
        assert_eq!(keys("Select in Copy Mode", Some("mode: block")), ["Ctrl V"]);
        assert_eq!(keys("Search in Copy Mode", Some("direction: backward")), ["Shift /"]);
        assert_eq!(keys("Repeat Copy Mode Search", Some("direction: opposite")), ["Shift N"]);
        assert_eq!(keys("Repeat Copy Mode Character Find", Some("direction: opposite")), [","]);
        assert_eq!(keys("Find Character in Copy Mode", Some("direction: forward")), ["F"]);
        assert_eq!(keys("Find Character in Copy Mode", Some("direction: forward, till: true")), ["T"]);
        assert_eq!(keys("Find Character in Copy Mode", Some("direction: backward, till: true")), ["Shift T"]);
        assert_eq!(keys("Type Copy Mode Count", Some("digit: 3")), ["3"]);
        // `0` starts a line and types a count, so it is in two places.
        assert!(keys("Move Copy Mode Cursor", Some("to: line_start")).contains(&"0".to_owned()));
        assert!(keys("Type Copy Mode Count", Some("digit: 0")).contains(&"0".to_owned()));
    }

    /// The rows are the registry's copy-mode actions, so a renamed action
    /// renames its line here.
    #[test]
    fn the_rows_are_the_registrys_actions() {
        let rows = rows();
        for row in &rows {
            let entry = commands::entries()
                .iter()
                .find(|e| e.title == row.title)
                .unwrap_or_else(|| panic!("{} isn't a registry row", row.title));
            assert!(
                matches!(entry.run, Run::Command(Command::InCopyMode(..)) | Run::CopyMode(_)),
                "{} isn't a copy-mode action",
                row.title
            );
        }
        assert_eq!(rows.len(), 54, "every action and default argument must have a key");
    }
}
