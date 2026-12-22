use super::*;
use crate::palette::{
    captions::{footer_hints_for, step_chip},
    layout::row_height,
    model::{rank_items, step_selection},
    tests::{asking, footer_labels},
};

#[::core::prelude::v1::test]
fn theme_rows_show_the_label_and_say_which_row_is_the_users() {
    let entries = vec![
        crate::themes::Entry { name: "Ox Night".into(), label: "Ox Night".into(), hint: None },
        crate::themes::Entry { name: "Ghostty: Ox Night".into(), label: "Ox Night".into(), hint: Some("Custom") },
    ];
    let rows = theme_rows(entries, "Ghostty: Ox Night");
    assert_eq!(rows[0].title, "Ox Night");
    assert_eq!(rows[0].detail.as_deref(), Some("Custom"));
    assert!(rows[0].current);
    assert_eq!(rows[0].action, Action::Theme("Ghostty: Ox Night".into()));
    assert_eq!(rows[1].title, "Ox Night");
    assert_eq!(rows[1].detail, None);
    assert!(!rows[1].current);
}

#[::core::prelude::v1::test]
fn the_keybinding_step_names_actions_without_ellipses() {
    assert_eq!(keybinding_placeholder("Next Session"), "Press a shortcut for Next Session");
    assert_eq!(keybinding_placeholder("Move Pane to Tab…"), "Press a shortcut for Move Pane to Tab");
    let mode = Mode::Keybinding { id: "find.open", title: "Find…".into() };
    assert_eq!(step_chip(&mode, None), Some("Find".into()));
}

#[::core::prelude::v1::test]
fn disconnect_and_remove_leave_the_palette_with_no_remote_host() {
    use crate::switcher::Listed;
    let host = |name: &str, listed, remote: bool| ListedHost {
        canonical: name.to_owned(),
        address: format!("ssh://{name}"),
        name: name.to_owned(),
        icon: IconName::Server,
        listed,
        settings_index: 0,
        remote_id: remote.then(|| name.to_owned()),
        paused: false,
    };
    let all = || -> Vec<Item> {
        [
            Action::Run(Command::Host(crate::host_picker::HostVerb::Switch, None)),
            Action::Run(Command::Host(crate::host_picker::HostVerb::Connect, None)),
            Action::Run(Command::Host(crate::host_picker::HostVerb::Disconnect, None)),
            Action::Run(Command::Host(crate::host_picker::HostVerb::Remove, None)),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, action)| Item::new(&format!("row {i}"), action))
        .collect()
    };
    let titles = |hosts: &[ListedHost]| -> Vec<String> {
        let mut items = all();
        leave_out_empty_host_rows(&mut items, hosts);
        items.iter().map(|i| i.title.clone()).collect()
    };

    let local = host("local", Listed::Current, false);
    assert_eq!(titles(std::slice::from_ref(&local)), ["row 0", "row 1"], "Switch Host and Connect Host stay");

    let mut with_remote = vec![local, host("lab", Listed::Remote, true)];
    assert_eq!(titles(&with_remote), ["row 0", "row 1", "row 2", "row 3"]);
    // A paused host still has nothing to disconnect, but it can go.
    with_remote[1].paused = true;
    assert_eq!(titles(&with_remote), ["row 0", "row 1", "row 3"]);
}

#[::core::prelude::v1::test]
fn the_four_status_root_rows_open_status_options_and_show_the_current_master() {
    let mut settings = Settings::default();
    let mut items = commands(&crate::keybind::Keymap::default(), &settings);
    for kind in ActivityKind::ALL {
        let caption = format!("{} Status", kind.label());
        let row = items.iter_mut().find(|row| row.title == format!("Change {caption}")).unwrap();
        let Action::Run(Command::Setting(name, None)) = row.action else { panic!("{} is not a setting", row.title) };
        assert!(opens_list(&Command::Setting(name, None)));
        assert_eq!(row.tail.as_deref(), Some("On"));
        let mode = setting_step(name).unwrap();
        assert_eq!(mode, Mode::StatusOptions(kind));
        assert_eq!(step_chip(&mode, None), Some(caption.into()));
        crate::setting_actions::find(name).unwrap().apply(&mut settings, Some(&json!(false))).unwrap();
    }
    refresh_status_tails(&mut items, &settings);
    for kind in ActivityKind::ALL {
        let row = items.iter().find(|row| row.title == format!("Change {} Status", kind.label())).unwrap();
        assert_eq!(row.tail.as_deref(), Some("Off"));
    }
}

#[::core::prelude::v1::test]
fn status_options_keep_their_child_controls_when_the_master_is_off() {
    let availability = CommandAvailability { connected: true, ..Default::default() };
    let titles =
        ["Enable status", "Show activity in tabs", "Show system notifications", "Badge Dock icon", "Play sound"];
    for kind in ActivityKind::ALL {
        let mut rule = ActivityRule::default_for(kind);
        let rows = status_rows(kind, &rule);
        assert_eq!(rows[..5].iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), titles);
        assert_eq!(rows[0].tail.as_deref(), Some("On"));
        assert_eq!(rows[3].tail.as_deref(), Some(if kind == ActivityKind::Working { "Off" } else { "On" }));
        assert_eq!(rows.len(), if kind == ActivityKind::Working { 5 } else { 6 });
        let Action::EditStatus(target, edit) = rows[0].action else { panic!("the master must toggle") };
        assert_eq!((target, edit), (kind, StatusEdit::Enabled));
        edit.apply(&mut rule);
        let off = status_rows(kind, &rule);
        assert_eq!(off[0].tail.as_deref(), Some("Off"));
        assert!(off[1..].iter().zip(&rows[1..]).all(|(after, before)| after.tail == before.tail));

        for (row, leaf) in off[1..5].iter().zip([
            StatusEdit::Tabs,
            StatusEdit::Notifications,
            StatusEdit::DockBadge,
            StatusEdit::PlaySound,
        ]) {
            assert_eq!(row.action, Action::EditStatus(kind, leaf));
            assert_eq!(availability.why(&row.action), None);
        }
        let Action::EditStatus(_, badge) = off[3].action else { panic!("the badge must toggle") };
        let mut expected = rule.clone();
        expected.dock_badge = !expected.dock_badge;
        badge.apply(&mut rule);
        assert_eq!(rule, expected, "the badge changes only its own leaf");
        assert_ne!(status_rows(kind, &rule)[3].tail, off[3].tail);

        let sound = rule.sound;
        StatusEdit::PlaySound.apply(&mut rule);
        let toggled = status_rows(kind, &rule);
        assert_eq!(toggled.len(), if kind == ActivityKind::Working { 6 } else { 5 });
        assert!(!rule.enabled);
        assert_eq!(rule.sound, sound);
    }
}

#[::core::prelude::v1::test]
fn a_status_sound_step_lists_the_settings_choices_and_ticks_the_saved_sound() {
    let kind = ActivityKind::Blocked;
    let mut rule = ActivityRule::default_for(kind);
    let option = status_rows(kind, &rule).pop().unwrap();
    assert_eq!((option.title.as_str(), option.tail.as_deref()), ("Sound", Some("Attention")));
    assert_eq!(option.action, Action::OpenStatusSound(kind));
    let mode = Mode::StatusSound(kind);
    assert_eq!(step_chip(&mode, None), Some("Sound".into()));
    assert_eq!(
        footer_labels(&footer_hints_for(&Mode::StatusOptions(kind), Some(&option.action), true, None, false)),
        [("Back".to_owned(), "Esc"), ("Open".to_owned(), "↩")],
    );
    let rows = status_sound_rows(kind, rule.sound);
    assert_eq!(
        rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
        ["Attention", "Warning", "Error", "Success", "Ready", "Tap"]
    );
    assert!(rows[0].current);
    let chosen = &rows[2].action;
    assert_eq!(
        footer_labels(&footer_hints_for(&mode, Some(chosen), true, None, false)),
        [("Back".to_owned(), "Esc"), ("Choose".to_owned(), "↩")],
    );
    let Action::EditStatus(target, edit @ StatusEdit::Sound(_)) = *chosen else {
        panic!("a sound row must choose a sound")
    };
    assert_eq!(target, kind);
    let mut expected = rule.clone();
    expected.sound = SoundChoice::Error;
    edit.apply(&mut rule);
    assert_eq!(rule, expected);
    let rows = status_sound_rows(kind, rule.sound);
    assert_eq!(step_selection(&rows, rows.len(), "", false), 2);
    let refreshed = status_rows(kind, &rule);
    assert_eq!(refreshed.last().unwrap().tail.as_deref(), Some("Error"));
}

#[::core::prelude::v1::test]
fn renaming_offers_the_typed_name_and_a_tab_its_own_title_back() {
    let tab = Target::Tab("w".into());
    let rows = rename_rows(&tab, "logs", None);
    assert_eq!(rows[0].action, Action::Rename(tab.clone(), "logs".into()));
    assert_eq!(rows[1].action, Action::Rename(tab.clone(), String::new()));
    assert_eq!(rename_rows(&tab, "", None).len(), 1);
}

#[::core::prelude::v1::test]
fn an_init_lua_action_shows_the_key_init_lua_binds() {
    let keymap = |key: &str| {
        crate::server_keymap::ServerKeymap::parse(&json!({
            "bindings": [
                {"keys": [key], "action": "long_rows", "source": "init.lua:20"},
                {"keys": ["ctrl+alt+m"], "action": "client.mode.enter", "args": {"name": "resize"}},
                {"keys": ["esc"], "action": "client.mode.exit", "mode": "resize"},
            ],
            "actions": [
                {"name": "long_rows", "kind": "lua", "title": "Long Rows", "category": "Lab"},
                {"name": "unbound", "kind": "lua", "title": "Unbound"},
            ],
            "modes": [{"name": "resize"}],
        }))
    };
    let keys = |map, in_mode| {
        script_items(&map, in_mode, &crate::actions::ClientActions::new())
            .into_iter()
            .map(|i| (i.title, i.keys.clone()))
            .collect::<Vec<_>>()
    };
    let row = |title: &str, keys: Option<&str>| (title.to_owned(), keys.map(str::to_owned));
    assert_eq!(
        keys(keymap("ctrl+alt+l"), true),
        [
            row("Long Rows", Some("Ctrl+Alt+L")),
            row("Unbound", None),
            row("Enter Mode: resize", Some("Ctrl+Alt+M")),
            row("Exit Mode", None),
            row("Exit All Modes", None),
        ]
    );
    // A reloaded init.lua that binds another key shows that one.
    assert_eq!(keys(keymap("ctrl+shift+F5"), false)[0], row("Long Rows", Some("Ctrl+Shift+F5")));
}

#[::core::prelude::v1::test]
fn an_init_lua_actions_keywords_find_its_description_and_original_action() {
    let map = crate::server_keymap::ServerKeymap::parse(&json!({
        "actions": [
            {"kind": "lua", "name": "dev_layout", "title": "Open Dev Layout", "category": "Layouts",
             "description": "Open the development panes", "keywords": "workspace panes"},
            {"kind": "lua", "name": "reset_layout", "title": "Reset Layout"},
        ],
    }));
    let items = script_items(&map, false, &crate::actions::ClientActions::new());
    let shown = rank_items("workspace", &items, items.len());
    assert_eq!(shown.len(), 1);
    let (i, hit) = &shown[0];
    let row = &items[*i];
    assert!(hit.positions.is_empty());
    assert_eq!(row.title, "Open Dev Layout");
    assert_eq!(row.sub.as_deref(), Some("Open the development panes"));
    assert_eq!(row.detail.as_deref(), Some("Layouts"));
    assert_eq!(row_height(row, None), SUB_ROW_H);
    assert_eq!(row.action, Action::Script("dev_layout".into(), None));

    let reset = rank_items("reset", &items, items.len());
    assert_eq!(reset.len(), 1);
    let row = &items[reset[0].0];
    assert_eq!(row.title, "Reset Layout");
    assert_eq!(row.detail.as_deref(), Some("Actions"));
    assert!(row.sub.is_none());
    assert!(row.keywords.is_empty());
}

#[::core::prelude::v1::test]
fn enter_mode_lists_copy_then_server_modes_in_reported_order() {
    let map = crate::server_keymap::ServerKeymap::parse(&json!({
        "modes": [{"name": "resize"}, {"name": "navigate"}],
    }));
    let rows = mode_items(Some(&map));
    assert_eq!(rows.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["copy", "resize", "navigate"]);
    assert_eq!(rows[0].action, Action::Run(Command::CopyMode));
    let direct = script_items(&map, false, &crate::actions::ClientActions::new());
    assert_eq!(direct.len(), rows.len() - 1);
    for (row, direct) in rows[1..].iter().zip(&direct) {
        assert_eq!(row.action, Action::Script("client.mode.enter".into(), Some(json!({"name": row.title}))));
        assert_eq!(row.action, direct.action);
    }
}

#[::core::prelude::v1::test]
fn enter_mode_offers_copy_without_server_modes() {
    let empty = crate::server_keymap::ServerKeymap::default();
    for map in [None, Some(&empty)] {
        let rows = mode_items(map);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "copy");
        assert_eq!(rows[0].action, Action::Run(Command::CopyMode));
    }
    assert_eq!(step_chip(&Mode::Modes, None), Some("Enter Mode".into()));
}

#[::core::prelude::v1::test]
fn enter_mode_distinguishes_builtin_copy_from_a_server_mode_with_the_same_name() {
    let map = crate::server_keymap::ServerKeymap::parse(&json!({"modes": [{"name": "copy"}]}));
    let rows = mode_items(Some(&map));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].title, "copy");
    assert_eq!(rows[0].detail.as_deref(), Some("Built-in"));
    assert_eq!(rows[0].action, Action::Run(Command::CopyMode));
    assert_eq!(rows[1].title, "copy");
    assert_eq!(rows[1].detail, None);
    assert_eq!(rows[1].action, Action::Script("client.mode.enter".into(), Some(json!({"name": "copy"}))));
}

#[::core::prelude::v1::test]
fn uncatalogued_followed_palette_is_read_only_and_first() {
    let theme = crate::theme::Theme::kiln();
    let slot = crate::ghostty_config::source::follow::Slot {
        label: "Local colors".into(),
        theme: theme.clone(),
        direct_colors: true,
        from_config: true,
    };
    let entries = vec![crate::themes::Entry { name: theme.name.clone(), label: "Other".into(), hint: None }];
    let rows = theme_rows_with_followed(entries, &theme.name, Some(&slot));
    assert_eq!(rows[0].action, Action::FollowedTheme);
    assert_eq!(rows[0].sub.as_deref(), Some("Following Ghostty · Read-only"));
    assert!(rows[0].current);
    assert_eq!(rows[0].theme_swatch.unwrap(), theme.ansi[..8]);
    assert!(!rows[1].current);
}

/// A question's footer names Enter after its `confirm` label for every kind
/// of answer row, and keeps the defaults where the question gives none.
#[::core::prelude::v1::test]
fn a_question_footer_names_enter_after_its_confirm_label() {
    let footer = |asking: &crate::palette::Asking, query: &str| -> Vec<(String, &'static str)> {
        let (items, shown) = asking.rows(query);
        let chosen = items[shown[0].0].action.clone();
        footer_labels(&footer_hints_for(&Mode::Prompt("1".into()), Some(&chosen), false, Some(asking), false))
    };
    let project = json!({"kind": "pick", "title": "Choose a project", "confirm": "Open now",
                         "items": [{"id": "/work/rex", "title": "rex"}, {"id": "/work/other", "title": "other"}]});
    assert_eq!(footer(&asking(project.clone()), ""), [("Open now".to_owned(), "↩")]);
    let label_only = json!({"kind": "pick", "title": "Choose a project", "items": ["rex", "other"]});
    assert_eq!(footer(&asking(label_only), ""), [("Choose".to_owned(), "↩")]);

    // A text question and its confirm label.
    assert_eq!(
        footer(&asking(json!({"kind": "input", "title": "Branch", "confirm": "Create branch"})), "x"),
        [("Create branch".to_owned(), "↩")],
    );
    assert_eq!(footer(&asking(json!({"kind": "input", "title": "Branch"})), "x"), [("Use".to_owned(), "↩")],);

    // A pick's typed row says Use on the row itself, whatever the label.
    let typed = json!({"kind": "pick", "title": "Choose a project", "confirm": "Open now", "allow_other": true,
                       "items": ["rex"]});
    assert_eq!(footer(&asking(typed), "elsewhere"), [("Use".to_owned(), "↩")]);

    // A question that takes several keeps its label and ticked count, with
    // Enter ticking a row.
    let files = json!([{"id": "a", "selected": true}, {"id": "b"}]);
    let stage = json!({"kind": "pick", "title": "Stage", "confirm": "Stage", "multiple": true, "items": files});
    assert_eq!(footer(&asking(stage), ""), [("Toggle".to_owned(), "↩"), ("Stage 1".to_owned(), "Ctrl ↩")],);
}
