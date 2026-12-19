use gpui_kit::Modifiers;

use super::*;

/// The keys the entry `id` runs on now.
fn keys_of(entries: &[ShortcutEntry], id: &str) -> Vec<String> {
    entries.iter().find(|e| e.id == id).unwrap().effective_keys().iter().map(|k| (*k).to_owned()).collect()
}

/// The export is what an `init.lua` can load: every line is a call the
/// Lua API documents, and reading the calls back gives the keys and
/// actions it wrote. The repository has no Lua parser to run them
/// through, so the reader here checks the three call shapes it writes.
#[test]
fn the_lua_export_reads_back_as_the_keys_it_wrote() {
    /// `(call, key, action)` for a line this export writes.
    fn read(line: &str) -> Option<(&'static str, String, Option<String>)> {
        let (call, rest) = match line.strip_prefix("rex.unbind(\"") {
            Some(rest) => ("unbind", rest),
            None => ("bind", line.strip_prefix("rex.bind(\"")?),
        };
        let (key, rest) = rest.split_once('"')?;
        if call == "unbind" {
            assert_eq!(rest, ")", "{line} has more than a key");
            return Some((call, key.to_owned(), None));
        }
        let rest = rest.strip_prefix(", \"")?;
        let (action, rest) = rest.split_once('"')?;
        // What follows the action is the argument table or nothing.
        assert!(
            rest == ")" || rest.starts_with(", { ") && rest.ends_with(" })"),
            "{line} has an argument the API doesn't take: {rest}"
        );
        Some((call, key.to_owned(), Some(action.to_owned())))
    }

    let mut entries = default_shortcuts();
    entries.iter_mut().find(|e| e.id == "pane.float").unwrap().custom_keys = Some(vec!["Alt+F".to_owned()]);
    entries.iter_mut().find(|e| e.id == "pane.close").unwrap().custom_keys = Some(Vec::new());
    entries.iter_mut().find(|e| e.id == "client.tab.goto=2").unwrap().custom_keys = Some(vec!["Alt+2".to_owned()]);
    entries.iter_mut().find(|e| e.id == "client.setting.interface.appearance.scheme=dark").unwrap().custom_keys =
        Some(vec!["Alt+D".to_owned()]);
    let text = lua_export(&entries);

    let mut calls: Vec<(&str, String, Option<String>)> = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with("--")) {
        calls.push(read(line).unwrap_or_else(|| panic!("{line} isn't a call this file writes")));
    }
    assert_eq!(
        calls,
        [
            // In page order: Tab, then Pane, then Settings.
            ("bind", "alt+2".to_owned(), Some("client.tab.goto".to_owned())),
            // A key the action lost, and the default of a cleared one.
            ("unbind", "ctrl+shift+2".to_owned(), None),
            ("bind", "alt+f".to_owned(), Some("pane.float".to_owned())),
            ("unbind", "ctrl+alt+enter".to_owned(), None),
            ("unbind", "ctrl+shift+w".to_owned(), None),
            ("bind", "alt+d".to_owned(), Some("client.setting.interface.appearance.scheme".to_owned())),
        ]
    );
    // Every key the file names is one the server reads, and every action
    // is one this client declares.
    for (_, key, action) in &calls {
        assert!(Chord::parse(key).is_some(), "{key} isn't a key");
        if let Some(action) = action {
            assert!(
                crate::commands::entries().iter().any(|e| e.name == Some(action.as_str())),
                "{action} isn't an action"
            );
        }
    }
    assert!(text.contains("rex.bind(\"alt+2\", \"client.tab.goto\", { index = 2 })"), "{text}");
    assert!(
        text.contains("rex.bind(\"alt+d\", \"client.setting.interface.appearance.scheme\", { value = \"dark\" })"),
        "{text}"
    );
    // An action left at its defaults says nothing.
    let defaults = default_shortcuts();
    assert_eq!(lua_export(&defaults), "-- Rex shortcuts recorded in rex-gui\n");
}

/// A filter that names a key finds every action holding it, the one the
/// key runs first; a word stays a search for a name.
#[test]
fn a_key_filter_groups_by_that_key() {
    assert_eq!(parse_filter_chord("ctrl+k").map(|c| c.to_string()), Some("Ctrl+K".to_owned()));
    assert_eq!(parse_filter_chord("cmd+k").map(|c| c.to_string()), Some("Super+K".to_owned()));
    assert_eq!(parse_filter_chord("ctrl shift p").map(|c| c.to_string()), Some("Ctrl+Shift+P".to_owned()));
    assert_eq!(parse_filter_chord("f11").map(|c| c.to_string()), Some("F11".to_owned()));
    assert_eq!(parse_filter_chord("split"), None);
    assert_eq!(parse_filter_chord("k"), None, "a bare key is a name search");
    assert_eq!(parse_filter_chord("key:k"), Chord::parse("k"));
    assert_eq!(parse_filter_chord("Key: Escape"), Chord::parse("Escape"));
    assert_eq!(parse_filter_chord("key:"), None);
    assert_eq!(parse_filter_chord("ctrl"), None);
    assert_eq!(parse_filter_chord("[not-a-key]"), None);
}

#[test]
fn a_bare_position_query_finds_its_binding() {
    let chord = parse_filter_chord("[KeyK]").expect("an explicit position is a chord query");
    assert_eq!(chord.to_string(), "[KeyK]");
    let keys = workspace_map(serde_json::json!([
        {"keys":["[KeyK]"], "action":"client.tab.new", "source":"init.lua:1"}
    ]));
    assert_eq!(
        lookup_chord(&default_shortcuts(), &chord, Some(&keys)).winner,
        LookupWinner::ReadOnly { title: "New Tab".to_owned(), source: BindingSource::Configuration }
    );
}

fn workspace_map(bindings: serde_json::Value) -> Keymap {
    Keymap::from_server(
        &crate::server_keymap::ServerKeymap::parse(&serde_json::json!({"bindings": bindings})),
        &crate::actions::ClientActions::new(),
    )
}

#[test]
fn a_file_binding_on_a_new_chord_is_read_only() {
    let keys = workspace_map(serde_json::json!([
        {"keys":["alt+shift+j"], "action":"client.tab.new", "source":"init.lua:4"}
    ]));
    let entries = default_shortcuts();
    let found = lookup_chord(&entries, &Chord::parse("alt+shift+j").unwrap(), Some(&keys)).winner;
    assert_eq!(found, LookupWinner::ReadOnly { title: "New Tab".to_owned(), source: BindingSource::Configuration });
}

#[test]
fn a_file_binding_on_a_default_chord_comes_before_the_shadowed_row() {
    let keys = workspace_map(serde_json::json!([
        {"keys":["ctrl+shift+d"], "action":"client.tab.new", "source":"init.lua:6"},
        {"keys":["ctrl+shift+d"], "action":"pane.split.right", "source":"default"}
    ]));
    let entries = default_shortcuts();
    let found = lookup_chord(&entries, &Chord::parse("ctrl+shift+d").unwrap(), Some(&keys));
    assert_eq!(
        found.winner,
        LookupWinner::ReadOnly { title: "New Tab".to_owned(), source: BindingSource::Configuration }
    );
    assert_eq!(found.inactive.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["pane.split_right"]);
}

#[test]
fn both_chords_for_one_action_find_the_editable_row() {
    let keys = workspace_map(serde_json::json!([
        {"keys":["ctrl+pagedown"], "action":"client.tab.next", "source":"default"},
        {"keys":["ctrl+shift+]"], "action":"client.tab.next", "source":"default"}
    ]));
    let entries = default_shortcuts();
    for chord in ["ctrl+pagedown", "ctrl+shift+]"] {
        let found = lookup_chord(&entries, &Chord::parse(chord).unwrap(), Some(&keys));
        assert!(matches!(found.winner, LookupWinner::Editable(e) if e.id == "tab.next"), "{found:?}");
        assert!(found.inactive.is_empty());
    }
}

#[test]
fn a_file_binding_is_read_only_even_when_it_runs_the_same_action_as_the_default() {
    let entries = default_shortcuts();
    let chord = Chord::parse("ctrl+shift+t").unwrap();
    let keys = workspace_map(serde_json::json!([
        {"keys":["ctrl+shift+t"], "action":"client.tab.new", "source":"config/init.lua:6"},
        {"keys":["ctrl+shift+t"], "action":"client.tab.new", "source":"default"}
    ]));
    let found = lookup_chord(&entries, &chord, Some(&keys));
    assert_eq!(
        found.winner,
        LookupWinner::ReadOnly { title: "New Tab".to_owned(), source: BindingSource::Configuration }
    );
    assert_eq!(found.inactive.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["tab.new"]);
}

#[test]
fn a_saved_mode_action_remains_editable_even_without_a_dispatch_command() {
    let mut entries = default_shortcuts();
    let mode = entries.iter_mut().find(|entry| entry.id == "client.mode.exit").unwrap();
    mode.custom_keys = Some(vec!["Alt+Shift+X".to_owned()]);
    let keys = workspace_map(serde_json::json!([
        {"keys":["alt+shift+x"], "action":"client.mode.exit", "source":"settings", "args":{}},
        {"keys":["alt+shift+m"], "action":"client.mode.exit", "source":"init.lua:10"}
    ]));
    let saved = Chord::parse("alt+shift+x").unwrap();
    assert_eq!(keys.chord_command(&saved), None);
    let found = lookup_chord(&entries, &saved, Some(&keys));
    assert!(matches!(found.winner, LookupWinner::Editable(e) if e.id == "client.mode.exit"));
    assert!(found.inactive.is_empty());
    let file = lookup_chord(&entries, &Chord::parse("alt+shift+m").unwrap(), Some(&keys));
    assert_eq!(
        file.winner,
        LookupWinner::ReadOnly { title: "Exit Mode".to_owned(), source: BindingSource::Configuration }
    );
}

#[test]
fn typed_lookup_lists_possible_positions_in_dispatch_order() {
    use crate::{
        actions::ClientActions,
        server_keymap::{KeyState, Outcome, ServerKeymap},
    };
    let actions = ClientActions::new();
    let physical = serde_json::json!({"keys":["alt+shift+[KeyJ]"], "action":"client.tab.new", "source":"init.lua:3"});
    let logical = serde_json::json!({"keys":["alt+shift+j"], "action":"client.tab.next", "source":"init.lua:2"});
    let other = serde_json::json!({"keys":["alt+shift+[KeyK]"], "action":"client.tab.previous", "source":"init.lua:1"});
    let press = KeyPress::new(
        &Keystroke {
            modifiers: Modifiers { alt: true, shift: true, ..Modifiers::default() },
            key: "j".into(),
            key_char: None,
        },
        Some(keys::test_physical("key_j", true, Some('j'))),
    )
    .unwrap();
    let entries = default_shortcuts();
    let chord = press.logical().unwrap();
    for (bindings, expected, positions) in [
        (vec![physical.clone(), logical.clone(), other.clone()], "client.tab.new", vec!["key_j"]),
        (vec![other.clone(), physical.clone(), logical.clone()], "client.tab.new", vec!["key_k", "key_j"]),
        (vec![logical, physical, other], "client.tab.next", vec![]),
    ] {
        let map = ServerKeymap::parse(&serde_json::json!({"bindings": bindings}));
        let outcome = map.resolve(&mut KeyState::default(), &press, |name| actions.performs(name));
        assert!(matches!(outcome, Outcome::Run { action, .. } if action == expected));
        let found = lookup_chord(&entries, chord, Some(&Keymap::from_server(&map, &actions)));
        assert_eq!(
            found.winner,
            LookupWinner::ReadOnly { title: "Show Next Tab".to_owned(), source: BindingSource::Configuration }
        );
        assert_eq!(
            found.alternatives.iter().map(|(chord, _)| chord.physical_key().unwrap()).collect::<Vec<_>>(),
            positions
        );
        if let Some((_, binding)) = found.alternatives.iter().find(|(chord, _)| press.matches(chord)) {
            assert_eq!(
                binding,
                &LookupWinner::ReadOnly { title: "New Tab".to_owned(), source: BindingSource::Configuration }
            );
        } else {
            assert_eq!(expected, "client.tab.next");
        }
    }
}

#[test]
fn only_symbols_can_compete_across_shift_states() {
    let cases = [
        ("alt+shift+j", "alt+[KeyJ]", false),
        ("alt+j", "alt+shift+[KeyJ]", false),
        ("alt+shift+j", "alt+shift+[KeyJ]", true),
        ("alt+enter", "alt+shift+[Enter]", false),
        // An unshifted layout key can type a symbol that normalizes to Shift+1.
        ("alt+!", "alt+[Digit1]", true),
        // Shift can select a symbol without a special normalized form.
        ("alt+;", "alt+shift+[Semicolon]", true),
    ];
    let entries = default_shortcuts();
    for (query, physical, competes) in cases {
        let keys = workspace_map(serde_json::json!([
            {"keys":[physical], "action":"client.tab.new", "source":"init.lua:2"},
            {"keys":[query], "action":"client.tab.next", "source":"init.lua:1"}
        ]));
        let chord = parse_filter_chord(query).unwrap();
        let found = lookup_chord(&entries, &chord, Some(&keys));
        assert_eq!(!found.alternatives.is_empty(), competes, "{query} vs {physical}");
    }
}

#[test]
fn a_prefix_and_a_script_key_are_not_unbound() {
    let keys = workspace_map(serde_json::json!([
        {"keys":["ctrl+shift+d", "j"], "action":"client.tab.new"},
        {"keys":["ctrl+shift+d"], "action":"client.tab.new"},
        {"keys":["alt+f9"], "action":"client.key.forward", "args":{"lua":"not displayed"}},
        {"keys":["alt+f10"], "action":"client.tab.new", "mode":"nav"}
    ]));
    let entries = default_shortcuts();
    let lookup = |text| lookup_chord(&entries, &Chord::parse(text).unwrap(), Some(&keys));
    let prefix = lookup("ctrl+shift+d");
    assert_eq!(prefix.winner, LookupWinner::Prefix);
    assert_eq!(prefix.inactive[0].id, "pane.split_right");
    assert_eq!(lookup("alt+f9").winner, LookupWinner::Handled);
    assert_eq!(lookup("alt+f10").winner, LookupWinner::Unbound);
}

#[test]
fn without_a_workspace_map_local_overrides_still_win() {
    let mut entries = default_shortcuts();
    entries.iter_mut().find(|e| e.id == "pane.float").unwrap().custom_keys = Some(vec!["Ctrl+Shift+D".to_owned()]);
    let lookup = |text| lookup_chord(&entries, &Chord::parse(text).unwrap(), None);
    let found = lookup("ctrl+shift+d");
    assert!(matches!(found.winner, LookupWinner::Editable(e) if e.id == "pane.float"));
    assert_eq!(found.inactive[0].id, "pane.split_right");
    assert_eq!(lookup("alt+f12").winner, LookupWinner::Unbound);
    let empty = workspace_map(serde_json::json!([]));
    let found = lookup_chord(&entries, &Chord::parse("ctrl+shift+d").unwrap(), Some(&empty));
    assert_eq!(found.winner, LookupWinner::Unbound);
    assert_eq!(found.inactive.len(), 2);
}

/// Go to Tab shows a place, so the page lists one row per index under
/// it, each with its own key and its own override.
#[test]
fn go_to_tab_lists_a_row_per_index() {
    let mut entries = default_shortcuts();
    let ids: Vec<&str> =
        entries.iter().map(|e| e.id.as_str()).filter(|id| id.starts_with("client.tab.goto=")).collect();
    assert_eq!(ids.len(), 9);
    assert_eq!(ids.first(), Some(&"client.tab.goto=1"));
    assert_eq!(ids.last(), Some(&"client.tab.goto=9"));
    assert_eq!(command("client.tab.goto=2"), Some(Command::GoToTabNumber(2)));
    assert_eq!(command("client.tab.goto"), None, "the action itself needs its index");
    assert_eq!(
        crate::commands::shortcut_action("client.tab.goto=2"),
        Some(("client.tab.goto", Some(serde_json::json!({"index": 2}))))
    );

    assert_eq!(record(&mut entries, "client.tab.goto=2", &Chord::parse("Alt+2").unwrap()), Ok(()));
    assert_eq!(keys_of(&entries, "client.tab.goto=2"), ["Ctrl+Shift+2", "Alt+2"]);
    assert_eq!(keys_of(&entries, "client.tab.goto=3"), ["Ctrl+Shift+3"], "the next index keeps its key");
}

/// An action with more than one key runs on all of them, its hint shows
/// the first, and a clash on any of them is reported.
#[test]
fn several_keys_run_one_action_and_every_key_is_checked() {
    let mut entries = default_shortcuts();
    let next = entries.iter_mut().find(|e| e.id == "tab.next").unwrap();
    assert_eq!(next.default_keys, ["Ctrl+PgDn", "Ctrl+Shift+]"]);
    let keys = Keymap::new(&entries);
    assert_eq!(keys.lookup(&stroke(true, false, "pagedown")), Some(Command::NextTab));
    // Ctrl+Shift+] arrives as } without shift on some layouts.
    assert_eq!(keys.lookup(&stroke(true, true, "]")), Some(Command::NextTab));
    assert_eq!(keys.hint(&Command::NextTab).as_deref(), Some("Ctrl+PgDn"));

    // A third key joins the two the action has, and the two stay.
    assert_eq!(record(&mut entries, "tab.next", &Chord::parse("Alt+N").unwrap()), Ok(()));
    let next = entries.iter().find(|e| e.id == "tab.next").unwrap();
    assert_eq!(next.effective_keys(), ["Ctrl+PgDn", "Ctrl+Shift+]", "Alt+N"]);
    let keys = Keymap::new(&entries);
    assert_eq!(keys.lookup(&stroke(true, false, "pagedown")), Some(Command::NextTab));
    assert_eq!(
        keys.lookup(&Keystroke {
            modifiers: Modifiers { alt: true, ..Default::default() },
            key: "n".into(),
            key_char: None
        }),
        Some(Command::NextTab)
    );

    // Taking the record back off restores every default, no more and no
    // less.
    remove_key(&mut entries, "tab.next", "Alt+N");
    let next = entries.iter().find(|e| e.id == "tab.next").unwrap();
    assert_eq!(next.custom_keys, None);
}

/// A key an action gained and one it lost are both its own: neither
/// disturbs the other's.
#[test]
fn a_conflict_on_a_second_key_is_reported() {
    let mut entries = default_shortcuts();
    entries.iter_mut().find(|e| e.id == "pane.float").unwrap().custom_keys =
        Some(vec!["Ctrl+Alt+Enter".to_owned(), "Ctrl+Shift+]".to_owned()]);
    let found = conflicts(&entries);
    assert_eq!(found.len(), 1);
    let (a, b, chord) = &found[0];
    assert_eq!([a.as_str(), b.as_str()], ["tab.next", "pane.float"]);
    assert_eq!(chord.to_string(), "Ctrl+Shift+]");
}

/// The page's groups are the Mac app's, in its order, and each action
/// sits in one place under one ID.
#[test]
fn the_page_lists_the_macs_groups_in_order() {
    let entries = default_shortcuts();
    let mut groups: Vec<&'static str> = Vec::new();
    for e in &entries {
        if !groups.contains(&e.group) {
            groups.push(e.group);
        }
    }
    assert_eq!(groups, ["Window", "App", "Session", "Host", "Tab", "Pane", "Keys", "Find", "View", "Settings"]);
    let mut ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
    let total = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), total, "an action is listed twice");
}

/// Every palette action that takes no argument can be bound from
/// Settings > Shortcuts: the page lists them all, not the 47 that
/// happened to carry a shortcut ID.
#[test]
fn every_argument_free_palette_action_is_bindable() {
    // Settings actions change a setting under their own group, which the
    // page lists separately.
    let missing: Vec<&str> = crate::commands::entries()
        .iter()
        .filter(|e| e.row && e.shortcut.is_none() && e.command().is_some())
        .filter(|e| !matches!(e.run, crate::commands::Run::Setting))
        .map(|e| e.title.as_str())
        .collect();
    assert!(missing.is_empty(), "{missing:#?}");
}

/// Mark as Unread's chord is a shortcut both ways a key can be taken:
/// the server's keymap, which `client.keymap` is told it in, and this
/// client's own table. Either way the key is the action's, and nothing
/// about the tab decides that, so a tab already unread still takes it.
#[test]
fn mark_as_unread_owns_its_chord() {
    let entries = default_shortcuts();
    let declared = crate::actions::keymap_request(&crate::actions::ClientActions::new(), &entries);
    let names: Vec<&str> = declared["defaults"][0]["bindings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["keys"] == serde_json::json!(["ctrl+alt+shift+u"]))
        .filter_map(|b| b["action"].as_str())
        .collect();
    assert_eq!(names, ["client.tab.unread"], "{declared}");
    let m = Modifiers { control: true, alt: true, shift: true, ..Default::default() };
    for key in ["u", "U"] {
        let k = Keystroke { modifiers: m, key: key.to_owned(), key_char: None };
        assert_eq!(Keymap::default().lookup(&k), Some(Command::MarkTabUnread(None)), "{key}");
    }
}

fn stroke(ctrl: bool, shift: bool, key: &str) -> Keystroke {
    let modifiers = Modifiers { control: ctrl, shift, ..Default::default() };
    Keystroke { modifiers, key: key.to_owned(), key_char: None }
}

#[::core::prelude::v1::test]
fn desktop_grant_is_not_a_focused_key_binding() {
    assert!(default_shortcuts().iter().all(|e| e.id != crate::commands::VISIBILITY_ACTION));
    assert_eq!(Keymap::default().lookup(&stroke(true, true, "f8")), None);
    assert_eq!(Keymap::default().lookup(&stroke(true, true, "b")), Some(Command::ToggleSidebar));
}

#[::core::prelude::v1::test]
fn shifted_symbols_become_their_key_with_shift() {
    let bang = Chord::from_keystroke(&stroke(true, false, "!")).unwrap();
    assert_eq!(bang, Chord::parse("Ctrl+Shift+1").unwrap());
    let quote = Chord::from_keystroke(&stroke(true, true, "\"")).unwrap();
    assert_eq!(quote, Chord::parse("Ctrl+Shift+'").unwrap());
    assert_eq!(Chord::parse("Ctrl++").unwrap(), Chord::parse("Ctrl+Shift+=").unwrap());
    assert_eq!(Chord::from_keystroke(&stroke(true, false, "P")).unwrap(), Chord::parse("ctrl+shift+p").unwrap());
}

#[::core::prelude::v1::test]
fn chords_read_back_what_they_write() {
    for text in ["Ctrl+Shift+P", "Ctrl+PgDn", "Ctrl+Shift+Enter", "Ctrl+Shift+,", "Ctrl+=", "Alt+F5", "F11"] {
        assert_eq!(Chord::parse(text).unwrap().to_string(), text);
    }
    assert_eq!(Chord::parse("ctrl+pagedown").unwrap().to_string(), "Ctrl+PgDn");
    assert_eq!(Chord::parse("Ctrl+Shift+Enter").unwrap().hint(), "Ctrl+Shift+⏎");
    assert_eq!(Chord::parse("Ctrl+Shift+Left").unwrap().hint(), "Ctrl+Shift+←");
    assert_eq!(Chord::parse("Ctrl+PgDn").unwrap().hint(), "Ctrl+PgDn");
    assert_eq!(Chord::parse("Hyper+X"), None);
    assert_eq!(Chord::parse(""), None);
}

#[test]
fn physical_chords_round_trip_with_us_label_hints() {
    for (input, server, display, hint) in [
        ("ctrl+[KeyA]", "ctrl+[KeyA]", "Ctrl+[KeyA]", "Ctrl+A"),
        ("cmd+[Digit1]", "super+[Digit1]", "Super+[Digit1]", "Super+1"),
        ("ctrl+[Slash]", "ctrl+[Slash]", "Ctrl+[Slash]", "Ctrl+/"),
        ("ctrl+[ArrowLeft]", "ctrl+[ArrowLeft]", "Ctrl+[ArrowLeft]", "Ctrl+←"),
        ("shift+ctrl+[BracketLeft]", "ctrl+shift+[BracketLeft]", "Ctrl+Shift+[BracketLeft]", "Ctrl+Shift+["),
        ("ctrl+[IntlBackslash]", "ctrl+[IntlBackslash]", "Ctrl+[IntlBackslash]", "Ctrl+IntlBackslash"),
        ("ctrl+shift+[Slash]", "ctrl+shift+[Slash]", "Ctrl+Shift+[Slash]", "Ctrl+Shift+/"),
    ] {
        let chord = Chord::parse(input).unwrap();
        assert_eq!(chord.server_spelling(), server);
        assert_eq!(chord.to_string(), display);
        assert_eq!(Chord::parse(server).as_ref(), Some(&chord));
        assert_eq!(Chord::parse(display).as_ref(), Some(&chord));
        assert_eq!(chord.hint(), hint);
    }
    assert!(Chord::parse("ctrl+[Foo]").is_none());
    assert_ne!(Chord::parse("ctrl+[KeyA]"), Chord::parse("ctrl+a"));
    for bracket in ["ctrl+[", "ctrl+]"] {
        assert_eq!(Chord::parse(bracket).unwrap().server_spelling(), bracket);
    }
}

#[test]
fn physical_chords_use_pressed_shift_not_symbol_normalization() {
    let shifted = Chord::parse("ctrl+shift+[Slash]").unwrap();
    let unshifted = Chord::parse("ctrl+[Slash]").unwrap();
    let k = stroke(true, false, "?");
    for shift in [false, true] {
        let physical = crate::keys::test_physical("slash", shift, None);
        let press = KeyPress::new(&k, Some(physical)).unwrap();
        assert_eq!(press.matches(&shifted), shift);
        assert_eq!(press.matches(&unshifted), !shift);
        assert!(press.matches(&Chord::parse("ctrl+shift+/").unwrap()));
    }
}

#[test]
fn altgr_text_matches_neither_position_nor_logical_symbol() {
    for (name, key, symbol, ctrl, position, logical) in
        [("key_q", "q", "@", false, "[KeyQ]", "Shift+2"), ("digit_7", "7", "{", true, "Ctrl+[Digit7]", "Ctrl+Shift+[")]
    {
        let mut k = stroke(ctrl, false, symbol);
        k.key_char = Some(symbol.into());
        let physical = Physical { altgr: Some(keys::AltGr::Text), ..crate::keys::test_physical(name, false, None) };
        let position = Chord::parse(position).unwrap();
        let logical = Chord::parse(logical).unwrap();
        assert_eq!(Chord::from_keystroke(&k).as_ref(), Some(&logical));
        let press = KeyPress::new(&k, Some(physical)).unwrap();
        assert!(!press.matches(&position));
        assert!(!press.matches(&logical));
        assert!(press.logical.is_none());

        let ordinary = Physical { altgr: None, ..physical };
        let mut k = stroke(ctrl, false, key);
        assert!(KeyPress::new(&k, Some(ordinary)).unwrap().matches(&position));
        k.modifiers.alt = true;
        let with_alt = Chord { alt: true, ..position.clone() };
        let press = KeyPress::new(&k, Some(ordinary)).unwrap();
        assert!(press.matches(&with_alt));
        assert!(!press.matches(&position));
    }
}

#[test]
fn altgr_non_text_can_match_only_logically() {
    let k = stroke(false, false, "enter");
    let physical = Physical { altgr: Some(keys::AltGr::Held), ..crate::keys::test_physical("enter", false, None) };
    let press = KeyPress::new(&k, Some(physical)).unwrap();
    assert!(press.matches(&Chord::parse("Enter").unwrap()));
    assert!(!press.matches(&Chord::parse("[Enter]").unwrap()));
}

#[test]
fn server_app_shortcuts_keep_physical_hints_and_binding_order() {
    use crate::{actions::ClientActions, server_keymap::ServerKeymap};
    use serde_json::json;

    let actions = ClientActions::new();
    let physical = json!({"keys": ["ctrl+[KeyA]"], "action": "client.tab.next"});
    let logical = json!({"keys": ["ctrl+a"], "action": "pane.zoom"});
    let position = crate::keys::test_physical("key_a", false, None);
    let on_us = stroke(true, false, "a");
    let on_other = stroke(true, false, "q");
    let us_press = KeyPress::new(&on_us, Some(position)).unwrap();
    let other_press = KeyPress::new(&on_other, Some(position)).unwrap();
    for (bindings, expected) in
        [([physical.clone(), logical.clone()], Command::NextTab), ([logical, physical], Command::Zoom)]
    {
        let map = ServerKeymap::parse(&json!({"bindings": bindings}));
        let keys = Keymap::from_server(&map, &actions);
        assert_eq!(keys.hint(&Command::NextTab).as_deref(), Some("Ctrl+A"));
        assert_eq!(keys.lookup_press(&us_press), PressBinding::Command(expected));
        assert_eq!(keys.lookup_press(&other_press), PressBinding::Command(Command::NextTab));
        assert_eq!(keys.lookup(&on_us), Some(Command::Zoom));
        assert_eq!(keys.lookup(&on_other), None);
    }
}

#[test]
fn earlier_non_app_bindings_keep_their_place() {
    use crate::{actions::ClientActions, server_keymap::ServerKeymap};
    use serde_json::json;

    let k = stroke(true, false, "a");
    let physical = crate::keys::test_physical("key_a", false, None);
    let press = KeyPress::new(&k, Some(physical)).unwrap();
    for first in [
        json!({"keys": ["ctrl+[KeyA]", "c"], "action": "client.tab.next"}),
        json!({"keys": ["ctrl+[KeyA]"], "action": "client.key.forward"}),
    ] {
        let map = ServerKeymap::parse(&json!({"bindings": [first, {
            "keys": ["ctrl+a"], "action": "pane.zoom"
        }]}));
        let keys = Keymap::from_server(&map, &ClientActions::new());
        assert_eq!(keys.lookup_press(&press), PressBinding::Reserved);
        assert_eq!(keys.lookup(&k), Some(Command::Zoom));
        assert_eq!(keys.lookup_press(&KeyPress::new(&stroke(true, false, "q"), None).unwrap()), PressBinding::Unbound);
    }
}

#[::core::prelude::v1::test]
fn chords_that_typing_or_terminals_need_are_refused() {
    let refused = |t: &str| refusal(&Chord::parse(t).unwrap()).is_some();
    assert!(refused("Ctrl+C"));
    assert!(refused("Ctrl+["));
    assert!(refused("Ctrl+Space"));
    assert!(refused("Shift+A"));
    assert!(refused("Enter"));
    assert!(refused("Super+T"));
    assert!(!refused("Ctrl+Shift+C"));
    assert!(!refused("Alt+P"));
    assert!(!refused("Ctrl+="));
    assert!(!refused("Ctrl+PgUp"));
    assert!(!refused("F5"));
}

/// The keys rex-gui answered before shortcuts could change, each with
/// what it ran. The defaults must keep every one.
#[::core::prelude::v1::test]
fn the_defaults_keep_the_keys_rex_gui_always_had() {
    let keys = Keymap::default();
    let cases: &[(bool, &str, Command)] = &[
        (false, "pageup", Command::PrevTab),
        (false, "pagedown", Command::NextTab),
        (false, "=", Command::TextSize(Some(1.0))),
        (false, "+", Command::TextSize(Some(1.0))),
        (false, "-", Command::TextSize(Some(-1.0))),
        (false, "0", Command::TextSize(None)),
        (true, "t", Command::NewTab),
        (true, "w", Command::ClosePane),
        (true, "d", Command::SplitRight),
        (true, "e", Command::SplitDown),
        (true, "enter", Command::Zoom),
        (true, "n", Command::NewSession),
        (true, "b", Command::ToggleSidebar),
        (true, ",", Command::OpenSettings),
        (false, "<", Command::OpenSettings),
        (true, "c", Command::Copy),
        (true, "v", Command::Paste),
        (true, "p", Command::OpenPalette),
        (true, "k", Command::OpenSessions),
        (true, "o", Command::OpenAnything),
        (true, "space", Command::Leader),
        (true, "f", Command::Find),
        (true, "a", Command::SelectAll),
        (true, "g", Command::GoToDirectory),
        (true, "i", Command::InsertPath),
        (true, "r", Command::RefreshSessions),
        (false, "\"", Command::NavigateBack),
        (true, "pageup", Command::PromptJump(true)),
        (true, "pagedown", Command::PromptJump(false)),
        (true, "left", Command::Focus("left")),
        (true, "right", Command::Focus("right")),
        (true, "up", Command::Focus("up")),
        (true, "down", Command::Focus("down")),
        (false, "{", Command::PrevTab),
        (false, "}", Command::NextTab),
    ];
    for (shift, key, cmd) in cases {
        assert_eq!(keys.lookup(&stroke(true, *shift, key)).as_ref(), Some(cmd), "ctrl shift={shift} {key}");
    }
    assert_eq!(keys.lookup(&stroke(true, false, "c")), None, "ctrl+c stays with the terminal");
    assert_eq!(keys.lookup(&stroke(false, false, "p")), None);
}

#[::core::prelude::v1::test]
fn every_default_entry_runs_a_command_and_none_collide() {
    let entries = default_shortcuts();
    for e in &entries {
        // An action that needs an argument runs nothing without one, and
        // Settings shows the Mac's note in place of a key for it.
        if command(&e.id).is_none() {
            assert!(e.default_keys.is_empty(), "{} needs an argument but has default keys", e.id);
            assert!(
                crate::commands::by_shortcut(&e.id).is_some_and(|row| row.command().is_none()),
                "{} runs no command but takes no argument either",
                e.id
            );
            continue;
        }
        for keys in e.default_keys {
            let chord = Chord::parse(keys).unwrap_or_else(|| panic!("{} can't parse", e.default_keys.join(" ")));
            // Super belongs to the desktop, so recording it is refused,
            // but Undo Close answers to the Mac's chord when the desktop
            // hands it over.
            if chord.sup {
                assert_eq!(e.id, "session.undo_close", "{} default {keys} needs Super", e.id);
                continue;
            }
            assert_eq!(refusal(&chord), None, "{} default {keys} is refused", e.id);
        }
    }
    assert!(conflicts(&entries).is_empty(), "{:?}", conflicts(&entries));
}

#[::core::prelude::v1::test]
fn no_two_default_shortcuts_use_the_same_chord() {
    let entries = default_shortcuts();
    let mut seen: Vec<(&str, Chord)> = Vec::new();
    for entry in entries.iter().filter(|e| !e.default_keys.is_empty()) {
        for keys in entry.default_keys {
            let chord = Chord::parse(keys).unwrap_or_else(|| panic!("{} can't parse", entry.default_keys.join(" ")));
            if let Some((other, _)) = seen.iter().find(|(_, c)| *c == chord) {
                panic!("{} and {other} both default to {chord}", entry.id);
            }
            seen.push((&entry.id, chord));
        }
    }
    assert!(conflicts(&entries).is_empty(), "{:?}", conflicts(&entries));
}

#[::core::prelude::v1::test]
fn the_new_actions_get_the_chosen_defaults() {
    let keys = Keymap::default();
    let lookup = |modifiers, key: &str| keys.lookup(&Keystroke { modifiers, key: key.to_owned(), key_char: None });
    let ctrl_alt = Modifiers { control: true, alt: true, ..Default::default() };
    let ctrl_shift = Modifiers { control: true, shift: true, ..Default::default() };
    assert_eq!(lookup(Modifiers::default(), "f11"), Some(Command::ToggleFullScreen));
    assert_eq!(lookup(ctrl_shift, "."), Some(Command::ShowActivity));
    assert_eq!(lookup(ctrl_alt, "["), Some(Command::CyclePane(false)));
    assert_eq!(lookup(ctrl_alt, "]"), Some(Command::CyclePane(true)));
    // A split needs a key that Focus Pane Left and Up don't already hold.
    assert_eq!(keys.hint(&Command::SplitLeft), None);
    assert_eq!(keys.hint(&Command::SplitUp), None);
    assert_eq!(keys.hint(&Command::SplitBestFit), None);
    assert_eq!(keys.hint(&Command::NewWindow), None);
    assert_eq!(keys.hint(&Command::CloseWindow), None);
}

#[::core::prelude::v1::test]
fn an_override_replaces_every_default_key() {
    let mut entries = default_shortcuts();
    let zoom_in = entries.iter_mut().find(|e| e.id == "view.zoom_in").unwrap();
    zoom_in.custom_keys = Some(vec!["Alt+=".to_owned()]);
    let keys = Keymap::new(&entries);
    let alt = Keystroke { modifiers: Modifiers { alt: true, ..Default::default() }, key: "=".into(), key_char: None };
    assert_eq!(keys.lookup(&alt), Some(Command::TextSize(Some(1.0))));
    assert_eq!(keys.lookup(&stroke(true, false, "=")), None);
    assert_eq!(keys.lookup(&stroke(true, false, "+")), None);
    assert_eq!(keys.hint(&Command::TextSize(Some(1.0))).as_deref(), Some("Alt+="));
}

#[::core::prelude::v1::test]
fn a_cleared_entry_has_no_key_and_frees_its_chord() {
    let mut entries = default_shortcuts();
    entries.iter_mut().find(|e| e.id == "pane.split_right").unwrap().custom_keys = Some(Vec::new());
    entries.iter_mut().find(|e| e.id == "pane.float").unwrap().custom_keys = Some(vec!["Ctrl+Shift+D".to_owned()]);
    let keys = Keymap::new(&entries);
    assert_eq!(keys.lookup(&stroke(true, true, "d")), Some(Command::FloatPane));
    assert_eq!(keys.hint(&Command::SplitRight), None);
    assert!(conflicts(&entries).is_empty());
}

#[::core::prelude::v1::test]
fn recording_refuses_taken_and_reserved_chords_and_folds_defaults() {
    let mut entries = default_shortcuts();
    let ch = |t: &str| Chord::parse(t).unwrap();
    assert_eq!(
        record(&mut entries, "pane.float", &ch("Ctrl+Shift+D")),
        Err("Ctrl+Shift+D is already Split Pane Right".to_owned())
    );
    assert!(record(&mut entries, "pane.float", &ch("Ctrl+C")).unwrap_err().contains("terminal control key"));
    assert_eq!(record(&mut entries, "pane.float", &ch("Alt+F")), Ok(()));
    let float = |e: &[ShortcutEntry]| e.iter().find(|e| e.id == "pane.float").unwrap().custom_keys.clone();
    // A recorded key joins the action's default rather than replacing it.
    assert_eq!(float(&entries), Some(vec!["Ctrl+Alt+Enter".to_owned(), "Alt+F".to_owned()]));
    // Re-recording an entry's own chord is fine, and its default clears the override.
    assert_eq!(record(&mut entries, "pane.split_right", &ch("Ctrl+Shift+D")), Ok(()));
    let split = entries.iter().find(|e| e.id == "pane.split_right").unwrap();
    assert_eq!(split.custom_keys, None);

    clear(&mut entries, "pane.split_right");
    assert_eq!(Keymap::new(&entries).hint(&Command::SplitRight), None);
    clear(&mut entries, "pane.float");
    assert_eq!(float(&entries), Some(Vec::new()));
    assert_eq!(Keymap::new(&entries).hint(&Command::FloatPane), None);
}

#[::core::prelude::v1::test]
fn conflicts_name_both_entries() {
    let mut entries = default_shortcuts();
    entries.iter_mut().find(|e| e.id == "pane.float").unwrap().custom_keys = Some(vec!["Ctrl+Shift+D".to_owned()]);
    let found = conflicts(&entries);
    assert_eq!(found.len(), 1);
    let (a, b, chord) = &found[0];
    assert_eq!([a.as_str(), b.as_str()], ["pane.split_right", "pane.float"]);
    assert_eq!(chord.to_string(), "Ctrl+Shift+D");
    assert_eq!(Keymap::new(&entries).lookup(&stroke(true, true, "d")), Some(Command::FloatPane));
}

#[::core::prelude::v1::test]
fn a_new_default_does_not_take_a_saved_shortcut() {
    let mut entries = default_shortcuts();
    entries.iter_mut().find(|e| e.id == "find.open").unwrap().custom_keys = Some(vec!["Ctrl+Shift+M".to_owned()]);
    let keys = Keymap::new(&entries);
    assert_eq!(keys.lookup(&stroke(true, true, "m")), Some(Command::Find));
    assert_eq!(keys.hint(&Command::MinimizePane), None);
}
