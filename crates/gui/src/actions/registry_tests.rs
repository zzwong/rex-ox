use super::*;

#[::core::prelude::v1::test]
fn every_declared_name_resolves() {
    let actions = ClientActions::new();
    for e in entries() {
        let Some(name) = e.name else { continue };
        match &e.run {
            Run::Command(cmd) => assert_eq!(actions.command(name, None).as_ref(), Some(cmd), "{name}"),
            Run::ChangeTheme | Run::ImportTheme | Run::SwitchAppearance => {
                assert_eq!(actions.command(name, None), e.command(), "{name}");
            }
            Run::Direction
            | Run::ResizePane
            | Run::SendKey
            | Run::EnterMode
            | Run::SelectSession
            | Run::FoldSession(_)
            | Run::Mode
            | Run::Forward
            | Run::OpenUrl
            | Run::CopyMode(..)
            | Run::Host(_)
            | Run::MuteTab
            | Run::TabUnread
            | Run::GoToTab
            | Run::ScrollLines
            | Run::ScrollPages
            | Run::MoveIntoCurrentTab
            | Run::TabWindow { .. }
            | Run::Setting => assert!(actions.performs(name), "{name}"),
        }
    }
    assert_eq!(actions.command("client.palette.toggle", None), Some(Command::OpenPalette));
}

#[::core::prelude::v1::test]
fn names_and_shortcut_ids_are_unique() {
    let mut names: Vec<&str> = entries().iter().filter_map(|e| e.name).collect();
    let mut ids: Vec<&str> = entries().iter().filter_map(|e| e.shortcut).collect();
    let (n, m) = (names.len(), ids.len());
    names.sort_unstable();
    names.dedup();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!((names.len(), ids.len()), (n, m));
}

#[::core::prelude::v1::test]
fn shortcut_ids_match_settings_one_to_one() {
    let mut ours: Vec<&str> = entries()
        .iter()
        .filter_map(|e| e.shortcut)
        .filter(|id| !crate::setting_actions::find(id).is_some_and(|d| d.requires_text_argument()))
        .collect();
    // A row that names a value for an argument (`client.tab.goto=2`)
    // belongs to the action's own ID, which is the one place it's listed.
    let defaults = crate::settings::default_shortcuts();
    let mut settings: Vec<&str> = defaults.iter().map(|e| e.id.as_str()).filter(|id| !id.contains('=')).collect();
    ours.sort_unstable();
    settings.sort_unstable();
    assert_eq!(ours, settings);
    // A row either runs something on its own or needs an argument, which
    // Settings shows as a note or a list of values rather than a key.
    for e in entries().iter().filter(|e| e.shortcut.is_some()) {
        assert!(
            e.command().is_some()
                || matches!(
                    e.run,
                    Run::Direction
                        | Run::ResizePane
                        | Run::EnterMode
                        | Run::SelectSession
                        | Run::GoToTab
                        | Run::MoveIntoCurrentTab
                ),
            "{:?} runs no command and takes no argument",
            e.shortcut
        );
    }
}

/// A title is only shown: an action keeps its name and command when
/// its row is renamed.
#[::core::prelude::v1::test]
fn renaming_a_row_keeps_its_name() {
    let mut renamed = entries().to_vec();
    for e in &mut renamed {
        e.title = format!("Renamed {}", e.title);
        e.declared_title = None;
    }
    let actions = ClientActions::from_entries(Vec::leak(renamed));
    assert_eq!(actions.command("pane.split.right", None), Some(Command::SplitRight));
    assert_eq!(actions.name_for_shortcut("pane.split_right").as_deref(), Some("pane.split.right"));
    let declared = actions.declared();
    let split = declared.iter().find(|a| a["name"] == "pane.split.right").unwrap();
    assert_eq!(split["title"], "Renamed Split Pane Right");
}

#[::core::prelude::v1::test]
fn shortcuts_bind_under_mac_names() {
    let actions = ClientActions::new();
    assert_eq!(actions.name_for_shortcut("app.palette").as_deref(), Some("client.palette.toggle"));
    assert_eq!(actions.name_for_shortcut("tab.new").as_deref(), Some("client.tab.new"));
    assert_eq!(actions.name_for_shortcut("app.leader").as_deref(), Some("app.leader"));
}

#[::core::prelude::v1::test]
fn pane_resize_has_no_default_shortcut() {
    let defaults = crate::settings::default_shortcuts();
    assert!(defaults.iter().find(|e| e.id == "pane.resize").unwrap().default_keys.is_empty());
}

#[::core::prelude::v1::test]
fn the_request_layers_defaults_under_settings() {
    let actions = ClientActions::new();
    let mut entries = crate::settings::default_shortcuts();
    let split = entries.iter_mut().find(|e| e.id == "pane.split_right").unwrap();
    split.custom_keys = Some(vec!["Ctrl+Alt+D".to_owned()]);
    let req = keymap_request(&actions, &entries);
    let defaults = &req["defaults"][0]["bindings"];
    assert!(
        defaults
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["action"] == "client.palette.toggle" && b["keys"] == json!(["ctrl+shift+p"]))
    );
    let settings = &req["overrides"][0];
    assert_eq!(settings["bindings"], json!([{"keys": ["ctrl+alt+d"], "action": "pane.split.right"}]));
    assert_eq!(settings["removals"], json!([{"keys": ["ctrl+shift+d"], "action": "pane.split.right"}]));
}

#[::core::prelude::v1::test]
fn declared_actions_include_search_metadata_only_where_known() {
    let declared = ClientActions::new().declared();
    let action = |name: &str| declared.iter().find(|action| action["name"] == name).unwrap();
    assert_eq!(
        *action("client.debug.copy"),
        json!({
            "name": "client.debug.copy",
            "kind": "client",
            "title": "Copy Debug Info",
            "category": "App",
            "keywords": "debug debugging info report copy clipboard diagnostics troubleshoot support bug commit build environment",
        })
    );
    assert_eq!(
        *action("client.setting.interface.toolbar.layout"),
        json!({
            "name": "client.setting.interface.toolbar.layout",
            "kind": "client",
            "title": "Toolbar Layout",
            "category": "Settings",
            "keywords": "tab style placement horizontal vertical tabs sidebar position above left right side setting preference",
            "args": {"type": "object", "properties": {"value": {"type": "string", "enum": ["above", "left", "right", "below"]}}, "additionalProperties": false},
        })
    );
    let linux_only = action("app.leader");
    assert!(linux_only.get("keywords").is_none());
    assert!(linux_only.get("category").is_none());
}

#[::core::prelude::v1::test]
fn quick_terminal_declares_search_metadata_and_dispatches_locally() {
    let name = crate::commands::QUICK_TERMINAL_ACTION;
    let actions = ClientActions::new();
    let declared = actions.declared();
    let action = declared.iter().find(|action| action["name"] == name).unwrap();
    assert_eq!(
        *action,
        json!({
            "name": name,
            "kind": "client",
            "title": "Toggle Quick Terminal",
            "category": "App",
            "keywords": "quick terminal quake dropdown drop down hotkey window global summon toggle_quick_terminal",
        })
    );
    assert_eq!(actions.command(name, None), Some(Command::ToggleQuickTerminal));
    assert_eq!(actions.name_for_shortcut(name).as_deref(), Some(name));
    assert_eq!(actions.entry(name).unwrap().scope, crate::commands::Scope::LocalOnly);

    let defaults = crate::settings::default_shortcuts();
    let request = keymap_request(&actions, &defaults);
    for layer in request["defaults"].as_array().unwrap() {
        assert!(layer["bindings"].as_array().unwrap().iter().all(|binding| binding["action"] != name));
    }
    let mut shortcuts = defaults;
    shortcuts.iter_mut().find(|shortcut| shortcut.id == name).unwrap().custom_keys =
        Some(vec!["Ctrl+Alt+F12".to_owned()]);
    let request = keymap_request(&actions, &shortcuts);
    assert_eq!(request["overrides"][0]["bindings"], json!([{"keys": ["ctrl+alt+f12"], "action": name}]));
}

#[::core::prelude::v1::test]
fn tab_window_actions_are_public() {
    let actions = ClientActions::new();
    assert!(actions.performs("client.tab.show_in_own_window"));
    assert!(actions.performs("client.tab.restore_to_this_window"));
}

#[::core::prelude::v1::test]
fn undo_close_keeps_new_tab_on_its_own_key() {
    let req = keymap_request(&ClientActions::new(), &crate::settings::default_shortcuts());
    let bindings = req["defaults"][0]["bindings"].as_array().unwrap();
    for (chord, action) in [
        ("ctrl+shift+t", "client.tab.new"),
        ("ctrl+alt+shift+t", "session.undo_close"),
        ("shift+super+t", "session.undo_close"),
    ] {
        let on_key: Vec<&Value> = bindings.iter().filter(|b| b["keys"] == json!([chord])).collect();
        assert_eq!(on_key, [&json!({"keys": [chord], "action": action})]);
    }
}

#[::core::prelude::v1::test]
fn a_value_binding_declares_its_argument() {
    let actions = ClientActions::new();
    let mut entries = crate::settings::default_shortcuts();
    entries.iter_mut().find(|e| e.id == "client.tab.goto=2").unwrap().custom_keys = Some(vec!["Alt+2".to_owned()]);
    let req = keymap_request(&actions, &entries);
    let bindings = req["defaults"][0]["bindings"].as_array().unwrap();
    let on_key = |key: &str| bindings.iter().find(|b| b["keys"] == json!([key])).cloned().unwrap_or_default();
    assert_eq!(on_key("ctrl+shift+2")["args"], json!({"index": 2}));
    assert_eq!(on_key("ctrl+shift+3")["args"], json!({"index": 3}));
    let overrides = req["overrides"][0]["bindings"].as_array().unwrap();
    assert_eq!(overrides, &vec![json!({"keys": ["alt+2"], "action": "client.tab.goto", "args": {"index": 2}})]);
    let removals = req["overrides"][0]["removals"].as_array().unwrap();
    assert_eq!(removals, &vec![json!({"keys": ["ctrl+shift+2"], "action": "client.tab.goto", "args": {"index": 2}})]);
}

/// The Mac's cmd+1 to 9 are ctrl+shift+1 to 9 here, declared with the
/// tab each shows, so `init.lua` can move or remove them, and listed one
/// per value under Go to Tab so they can be recorded here too.
#[::core::prelude::v1::test]
fn the_tab_keys_are_declared_as_go_to_tab() {
    let req = keymap_request(&ClientActions::new(), &crate::settings::default_shortcuts());
    let tabs: Vec<&Value> = req["defaults"][0]["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["action"] == "client.tab.goto")
        .collect();
    assert_eq!(tabs.len(), 9);
    assert_eq!(tabs[0], &json!({"keys": ["ctrl+shift+1"], "action": "client.tab.goto", "args": {"index": 1}}));
    assert_eq!(tabs[8], &json!({"keys": ["ctrl+shift+9"], "action": "client.tab.goto", "args": {"index": 9}}));
    let actions = ClientActions::new();
    for (i, b) in tabs.iter().enumerate() {
        let keys = b["keys"][0].as_str().unwrap();
        assert_eq!(keybind::Chord::parse(keys).map(|c| c.server_spelling()).as_deref(), Some(keys));
        assert_eq!(actions.command("client.tab.goto", Some(&b["args"])), Some(Command::GoToTabNumber(i + 1)));
    }
}
