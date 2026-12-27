//! Cross-check the setting-action declarations, wire and apply behavior, and
//! picker views. The test runner exercises them together so the fixtures stay shared.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::{schema::NUMBER_VALUE_DESCRIPTION, *};
use crate::{
    keybind::Keymap,
    palette::{Action, Item},
    settings::{FontStyle, SoundChoice},
    settings_window::model,
    workspace::Command,
};

#[test]
fn every_setting_action_has_an_explicit_remote_scope() {
    let actions = crate::actions::ClientActions::new();
    for decl in DECLS {
        let entry = actions.entry(decl.name).unwrap_or_else(|| panic!("{} is not in the registry", decl.name));
        assert!(matches!(entry.run, Run::Setting), "{} is not registered as a setting", decl.name);
        assert!(
            matches!(entry.scope, Scope::App | Scope::LocalOnly | Scope::Refused(_)),
            "{} has no valid Remote Control policy",
            decl.name
        );
    }
}

/// Settings > Shortcuts gives value-free actions a slot and offers a
/// separate binding for each known fixed choice.
#[test]
fn every_setting_has_a_shortcuts_row() {
    let entries = crate::settings::default_shortcuts();
    for d in DECLS {
        if !d.requires_text_argument() {
            let row = entries.iter().find(|e| e.id == d.name).unwrap_or_else(|| panic!("{} has no row", d.name));
            assert_eq!(row.group, "Settings", "{}", d.name);
            assert!(crate::keybind::command(d.name).is_some(), "{} runs nothing", d.name);
            assert_eq!(
                crate::commands::shortcut_action(d.name).map(|a| a.0),
                Some(d.name),
                "{} isn't declared",
                d.name
            );
        }
        for value in d.bindable_values() {
            let id = format!("{}={value}", d.name);
            assert!(entries.iter().any(|e| e.id == id), "{id} has no row");
            assert_eq!(
                crate::keybind::command(&id),
                Some(crate::workspace::Command::Setting(d.name, Some(serde_json::json!(value)))),
                "{id}"
            );
        }
    }
}

fn mac_choice_enums() -> BTreeMap<String, Vec<String>> {
    serde_json::from_str(include_str!("../../tests/fixtures/mac-setting-enums.json")).expect("the Mac enum fixture")
}

fn expected_local_key<'a>(name: &str, mac: &'a str) -> &'a str {
    match (name.strip_prefix("client.setting.").unwrap(), mac) {
        ("interface.toolbar.auto_hide_toolbar" | "interface.panes.headers", "always_show") => "always",
        ("interface.toolbar.auto_hide_toolbar" | "interface.panes.headers", "on_hover") => "hover",
        ("interface.tabs.shell_icon_theme", "theme_accent") => "accent",
        ("interface.active_panes.active_border_color", "blue") => "light_blue",
        ("interface.active_panes.active_border_color", "yellow") => "amber",
        ("interface.active_panes.active_border_color", "magenta") => "purple",
        ("interface.active_panes.active_border_color", "text") => "terminal_text",
        ("interface.active_panes.active_border_animation", "move") => "fade",
        ("interface.active_panes.fade", "both") => "surface_content",
        ("terminal.advanced_fonts.bold_italic", "bold_only") => "bold",
        ("terminal.advanced_fonts.bold_italic", "italic_only") => "italic",
        ("terminal.links.custom_schemes", "ask") => "ask_first",
        ("terminal.links.custom_schemes", "always") => "always_open",
        ("terminal.links.custom_schemes", "never") => "never_open",
        _ => mac,
    }
}

fn linux_extra_keys(name: &str) -> &'static [&'static str] {
    match name {
        "client.setting.interface.toolbar.layout" => &["below"],
        "client.setting.interface.active_panes.active_border_color" => &["white"],
        _ => &[],
    }
}

#[test]
fn mac_enum_values_and_old_local_keys_decode_to_local_settings() {
    let actions = crate::actions::ClientActions::new();
    let mac = mac_choice_enums();
    assert_eq!(mac.len(), 24);
    for (name, mac_keys) in mac {
        let d = find(&name).unwrap();
        let local_keys = mac_keys.iter().map(|key| expected_local_key(&name, key));
        let aliases = local_keys.clone().filter(|key| !mac_keys.iter().any(|mac| mac == key));
        let schema_keys: Vec<_> =
            mac_keys.iter().map(String::as_str).chain(linux_extra_keys(&name).iter().copied()).chain(aliases).collect();
        assert_eq!(d.schema()["properties"]["value"]["enum"], json!(schema_keys), "{name}");

        for (wire, local) in schema_keys.iter().map(|wire| (*wire, expected_local_key(&name, wire))) {
            let explicit = actions.command(&name, Some(&json!({"value": wire})));
            assert_eq!(explicit, Some(Command::Setting(d.name, Some(json!(local)))), "{name} {wire}");
            if let Kind::Choice(c) = &d.kind
                && c.fixed
            {
                let mut s = Settings::default();
                d.apply(&mut s, Some(&json!(wire))).unwrap();
                assert_eq!((c.get)(&s), local, "{name} {wire}");
            }
        }
        assert_eq!(actions.command(&name, Some(&json!({"value": format!("{}x", mac_keys[0])}))), None, "{name}");
    }
}

#[test]
fn window_width_action_only_controls_showing_and_hiding_the_sidebar() {
    let name = "client.setting.interface.window.window_width";
    let actions = crate::actions::ClientActions::new();
    let entry = actions.entry(name).unwrap();
    assert_eq!(entry.scope, Scope::App);
    assert_eq!(
        actions.args_schema(entry),
        Some(json!({
            "type": "object", "properties": {"value": {"type": "boolean"}}, "additionalProperties": false
        }))
    );
    let decl = find(name).unwrap();
    let mut settings = Settings::parse(r#"{"sidebar_width":301.5,"preserve_sidebar_width":false}"#);
    assert!(settings.preserve_window_width);
    assert!(settings.to_json().get("preserve_window_width").is_none());
    for (args, expected) in [
        (None, false),
        (Some(json!({})), true),
        (Some(json!({"value":true})), true),
        (Some(json!({"value":false})), false),
    ] {
        let Some(Command::Setting(id, value)) = actions.command(name, args.as_ref()) else { panic!("{args:?}") };
        assert_eq!(id, name);
        decl.apply(&mut settings, value.as_ref()).unwrap();
        settings = Settings::parse_json(&settings.to_json());
        assert_eq!(settings.preserve_window_width, expected);
        assert!(!settings.preserve_sidebar_width);
        assert_eq!(settings.sidebar_width, 301.5);
    }
    for args in [json!({"value":"false"}), json!({"value":null}), json!({"reset":true})] {
        assert_eq!(actions.command(name, Some(&args)), None);
    }
}

#[test]
fn sidebar_swipe_action_cycles_in_popup_order_and_keeps_the_master_switch() {
    use crate::settings::SidebarSwipeMode::{Off, OptionSwipe, Swipe};
    let decl = find("client.setting.interface.window.sidebar_swipe").unwrap();
    let mut settings = Settings { trackpad_gestures: false, ..Settings::default() };
    for mode in [OptionSwipe, Off, Swipe] {
        decl.apply(&mut settings, None).unwrap();
        assert_eq!(settings.sidebar_swipe, mode);
        assert!(!settings.trackpad_gestures);
    }
}

#[test]
fn local_shortcut_ids_send_and_export_mac_values() {
    let actions = crate::actions::ClientActions::new();
    let entries = crate::settings::default_shortcuts();
    for (name, mac_keys) in mac_choice_enums() {
        let mut expected = BTreeMap::new();
        for key in &mac_keys {
            expected.entry(expected_local_key(&name, key)).or_insert(key.as_str());
        }
        for &key in linux_extra_keys(&name) {
            expected.insert(key, key);
        }
        let prefix = format!("{name}=");
        let matching: Vec<_> = entries.iter().filter(|e| e.id.starts_with(&prefix)).collect();
        assert_eq!(matching.len(), expected.len(), "{name}");
        for (local, mac) in expected {
            let id = format!("{prefix}{local}");
            let mut entry =
                matching.iter().copied().find(|e| e.id == id).unwrap_or_else(|| panic!("missing {id}")).clone();
            assert_eq!(crate::commands::shortcut_action(&id), Some((name.as_str(), Some(json!({"value": mac})))));
            entry.custom_keys = Some(vec!["Alt+P".to_owned()]);
            assert_eq!(
                crate::actions::keymap_request(&actions, std::slice::from_ref(&entry))["overrides"][0]["bindings"],
                json!([{"keys": ["alt+p"], "action": name, "args": {"value": mac}}])
            );
            assert_eq!(
                crate::keybind::lua_export(&[entry]),
                format!(
                    "-- Rex shortcuts recorded in Rex Ox\nrex.bind(\"alt+p\", \"{name}\", {{ value = \"{mac}\" }})\n"
                )
            );
        }
    }
}

#[test]
fn settings_json_keeps_local_keys_and_shortcut_ids() {
    let saved = r#"{
  "toolbar_layout": "below",
  "pane_headers": "hover",
  "inactive_surface_opacity": 100,
  "highlight_color": "light_blue",
  "highlight_animation": "off",
  "toolbar_behavior": "hover",
  "shell_icon_theme": "accent",
  "render_bold_italic": "italic",
  "custom_schemes": "always_open",
  "shortcuts": {
    "client.setting.interface.panes.headers=hover": "Alt+H",
    "client.setting.interface.active_panes.fade=surface_content": "Alt+F",
    "client.setting.terminal.links.custom_schemes=always_open": "Alt+L"
  },
  "script_questions_version": 1,
  "remote_control_grants_version": 1,
  "inactive_content_opacity": 70
}
"#;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    Settings::parse(saved).save_to_path(&path).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), saved);
}

#[test]
fn empty_arguments_cycle_through_distinct_choices_and_wrap() {
    let actions = crate::actions::ClientActions::new();
    let captured = mac_choice_enums();
    for d in DECLS {
        let mut keys = Vec::new();
        if let Some(mac_keys) = captured.get(d.name).filter(|_| d.name != SSH_AGENT) {
            for mac in mac_keys {
                let local = expected_local_key(d.name, mac);
                if !keys.contains(&local) {
                    keys.push(local);
                }
            }
            keys.extend(linux_extra_keys(d.name));
        } else {
            keys.extend(match d.name {
                "client.setting.interface.appearance.icon_style" => &["glass", "flat", "monochrome"][..],
                "client.setting.interface.panes.progress" => &["off", "percentage", "always"],
                CONFIRM_CLOSE => &["never", "automatic", "always"],
                LAST_TAB_CLOSING_ACTION => &["close_session", "keep_session"],
                MINIMIZED_FLOAT_CORNER_ACTION => &["top_left", "top_right", "bottom_left", "bottom_right"],
                "client.setting.terminal.links.handling" => &["ctrl_click", "click", "off"],
                _ => &[],
            });
        }
        let mut s = Settings::default();
        assert_eq!(d.cycles(), !keys.is_empty(), "{}", d.name);
        let Some(first) = keys.first() else {
            assert_eq!(d.next_choice(&s), None, "{}", d.name);
            if d.asks() {
                assert!(d.apply(&mut s, None).is_err(), "{} still needs a value", d.name);
            }
            continue;
        };
        let Some(Command::Setting(_, value)) = actions.command(d.name, Some(&json!({}))) else {
            panic!("{} should take empty arguments", d.name);
        };
        assert_eq!(value, None, "{}", d.name);
        d.apply(&mut s, Some(&json!(first))).unwrap();
        let start = s.clone();
        for key in keys.iter().skip(1).chain(keys.first()) {
            let next = json!(key);
            assert_eq!(d.next_choice(&s), Some(next.clone()), "{}", d.name);
            let mut expected = s.clone();
            d.apply(&mut expected, Some(&next)).unwrap();
            d.apply(&mut s, value.as_ref()).unwrap();
            assert_eq!(s, expected, "{} should cycle to {key}", d.name);
        }
        assert_eq!(s, start, "{} should wrap to {first}", d.name);
    }
}

#[test]
fn picker_rows_hint_only_shortcuts_that_open_the_picker() {
    let padding = "client.setting.interface.pane_padding.color";
    let size = "client.setting.terminal.typography.size";
    let mut entries = crate::settings::default_shortcuts();
    for (name, chord) in [(padding, "Alt+P"), (size, "Alt+S")] {
        entries.iter_mut().find(|entry| entry.id == name).unwrap().custom_keys = Some(vec![chord.to_owned()]);
    }
    let keys = Keymap::new(&entries);
    assert_eq!(keys.hint(&Command::Setting(padding, None)).as_deref(), Some("Alt+P"));
    let s = Settings::default();
    assert_eq!(find(padding).unwrap().rows(&keys, &s)[0].keys, None);
    assert_eq!(find(size).unwrap().rows(&keys, &s)[0].keys.as_deref(), Some("Alt+S"));
}

#[test]
fn a_custom_highlight_cycles_to_accent() {
    let d = find("client.setting.interface.active_panes.active_border_color").unwrap();
    let mut s = Settings { highlight_color: HighlightColor::Custom(0x123456), ..Settings::default() };
    assert_eq!(d.next_choice(&s), Some(json!("accent")));
    d.apply(&mut s, None).unwrap();
    assert_eq!(s.highlight_color, HighlightColor::Accent);
}

/// Every `client.setting.*` action the Rex Mac reference lists, by name
/// and title, in its order.
const MAC: &[(&str, &str)] = &[
    ("client.setting.notifications.overview.position", "Notification Position"),
    ("client.setting.notifications.activity.tab_activity", "Show Activity in Tabs"),
    ("client.setting.notifications.activity.idle_in_activity", "Include Idle Processes in Activity"),
    ("client.setting.notifications.activity.system_notifications", "Show System Notifications"),
    ("client.setting.notifications.activity.dock_badge", "Badge Dock Icon"),
    ("client.setting.notifications.activity.sounds", "Play Activity Sounds"),
    ("client.setting.notifications.activity.sound_volume", "Activity Sound Volume"),
    ("client.setting.notifications.activity.status_working", "Working Status Activity"),
    ("client.setting.notifications.activity.status_blocked", "Blocked Status Activity"),
    ("client.setting.notifications.activity.status_error", "Error Status Activity"),
    ("client.setting.notifications.activity.status_done", "Done Status Activity"),
    ("client.setting.notifications.macos.terminal_notifications", "Terminal Notifications"),
    ("client.setting.interface.appearance.scheme", "Color Scheme"),
    ("client.setting.interface.appearance.style", "Interface Style"),
    ("client.setting.interface.appearance.tint", "Tint with Theme"),
    ("client.setting.interface.appearance.glass", "Use Glass for Panes"),
    ("client.setting.interface.toolbar.layout", "Toolbar Layout"),
    ("client.setting.interface.toolbar.auto_hide_toolbar", "Toolbar Behavior"),
    ("client.setting.interface.tab_behavior.fill", "Tabs Fill Available Space"),
    ("client.setting.interface.undo_close.confirm", "Confirm Before Closing"),
    ("client.setting.interface.tab_closing.last_tab", "Closing Last Tab"),
    ("client.setting.interface.tabs.color", "Use Color for Tab Icons"),
    ("client.setting.interface.tabs.shell_icon_theme", "Shell Icon Theme"),
    ("client.setting.interface.tabs.count", "Tab Icon Count"),
    ("client.setting.interface.panes.density", "Pane Style"),
    ("client.setting.interface.panes.headers", "Pane Header Behavior"),
    ("client.setting.interface.window.sidebar_text_size", "Sidebar Text Size"),
    ("client.setting.interface.window.window_width", "Preserve Width When Resizing Sidebar"),
    ("client.setting.interface.window.sidebar_swipe", "Sidebar Swipe Gesture"),
    ("client.setting.interface.pane_padding.horizontal", "Padding X"),
    ("client.setting.interface.pane_padding.vertical", "Padding Y"),
    ("client.setting.interface.pane_padding.color", "Fill Padding with Program Colors"),
    ("client.setting.interface.pane_padding.program_background", "Include Pane Header in Program Colors"),
    ("client.setting.interface.active_panes.active_border", "Highlight Active Pane Edges"),
    ("client.setting.interface.active_panes.active_border_color", "Active Pane Highlight Color"),
    ("client.setting.interface.active_panes.active_border_opacity", "Active Pane Highlight Opacity"),
    ("client.setting.interface.active_panes.active_border_animation", "Animate Active Pane Highlight"),
    ("client.setting.interface.active_panes.fade", "Fade Inactive Panes"),
    ("client.setting.interface.inactive_panes.content_opacity", "Content Opacity"),
    ("client.setting.interface.inactive_panes.surface_opacity", "Surface Opacity"),
    ("client.setting.interface.active_panes.inactive_window", "Fade Panes for Inactive Windows"),
    ("client.setting.interface.splits_focus.autobalance", "Autobalance Splits"),
    ("client.setting.interface.splits_focus.focus_follows_mouse", "Focus Follows Mouse"),
    ("client.setting.interface.gestures.use_gestures", "Use Trackpad Gestures"),
    ("client.setting.interface.keyboard_trackpad.use_gestures", "Use Trackpad Gestures"),
    ("client.setting.interface.animation.style", "Animation Style"),
    ("client.setting.interface.app_icon.selection", "App Icon"),
    ("client.setting.interface.app_icon.show_app_icon", "Show App Icon"),
    ("client.setting.interface.launch.show_window", "Show Window on Launch"),
    ("client.setting.themes.light.palette", "Light Theme"),
    ("client.setting.themes.light.extended_palette", "Use Extended Light Theme Palette"),
    ("client.setting.themes.dark.palette", "Dark Theme"),
    ("client.setting.themes.dark.extended_palette", "Use Extended Dark Theme Palette"),
    ("client.setting.terminal.typography.font", "Terminal Font"),
    ("client.setting.terminal.typography.size", "Terminal Font Size"),
    ("client.setting.terminal.typography.style", "Terminal Font Style"),
    ("client.setting.terminal.typography.line_height", "Line Height"),
    ("client.setting.terminal.advanced_fonts.character_spacing", "Character Spacing"),
    ("client.setting.terminal.advanced_fonts.ligatures", "Ligatures"),
    ("client.setting.terminal.advanced_fonts.bold_italic", "Render Bold and Italic"),
    ("client.setting.terminal.advanced_fonts.synthesize", "Force Bold and Italic Styles"),
    ("client.setting.terminal.advanced_fonts.smoothing", "Font Smoothing"),
    ("client.setting.terminal.advanced_fonts.fallback_fonts", "Fallback Fonts"),
    ("client.setting.terminal.colors.contrast", "Improve Text Contrast"),
    ("client.setting.terminal.colors.palette", "Force Theme Palette for Text"),
    ("client.setting.terminal.colors.bold_bright", "Bold Text Uses Bright Colors"),
    ("client.setting.terminal.colors.display_p3", "Use Display P3 Color Space"),
    ("client.setting.terminal.cursor.blink", "Cursor Blink Speed"),
    ("client.setting.terminal.cursor.interval", "Cursor Blink Interval"),
    ("client.setting.terminal.cursor.style", "Cursor Style"),
    ("client.setting.terminal.cursor.force", "Force Cursor Style"),
    ("client.setting.terminal.cursor.shaders", "Cursor Shaders"),
    ("client.setting.terminal.cursor.shader", "Cursor Shader"),
    ("client.setting.terminal.keyboard.sequence_hints", "Show Key Sequence Hints"),
    ("client.setting.terminal.keyboard.option", "Option Key"),
    ("client.setting.terminal.scrolling.smooth", "Smooth Scrolling"),
    ("client.setting.terminal.resizing.smooth", "Smooth Terminal Resizing"),
    ("client.setting.terminal.selection.copy_on_select", "Copy on Selection"),
    ("client.setting.terminal.selection.play_animation_on_copy", "Play Animation on Copy"),
    ("client.setting.terminal.selection.foreground", "Selection Foreground"),
    ("client.setting.terminal.selection.background", "Selection Background"),
    ("client.setting.terminal.selection.corners", "Rounded Selection Corners"),
    ("client.setting.terminal.links.custom_schemes", "Links That Open Apps"),
    ("client.setting.terminal.path_browser.recent_paths", "Show Recently Used Paths"),
    ("client.setting.terminal.titles.prefer_generated", "Prefer Generated Titles"),
    ("client.setting.terminal.shell.command", "Startup Command"),
    ("client.setting.terminal.new_sessions.default_folder", "New Session Default Folder"),
    ("client.setting.remote_hosts.ssh.agent", "SSH Agent"),
    ("client.setting.remote_hosts.ssh.custom_path", "SSH Agent Socket"),
    ("client.setting.developer.mode.enabled", "Developer Mode"),
    ("client.setting.developer.experimental.terminal_anchor", "Terminal Anchoring"),
    ("client.setting.developer.experimental.new_quick_switcher", "New Quick Switcher"),
];

/// Settings only this client has, or that the Mac app gives no action,
/// under names of its own in the Mac's scheme.
const OWN: &[&str] = &[
    "client.setting.terminal.scrolling.momentum",
    "client.setting.interface.tabs.numbers",
    "client.setting.terminal.typography.weight",
    "client.setting.terminal.advanced_fonts.bold_weight",
    "client.setting.terminal.advanced_fonts.character_spacing_px",
    "client.setting.notifications.activity.animate_blocked",
    "client.setting.interface.window.back_forward_buttons",
    "client.setting.notifications.activity.each_process",
    "client.setting.interface.panes.shadows",
    "client.setting.interface.panes.progress",
    MINIMIZED_FLOAT_CORNER_ACTION,
    "client.setting.interface.active_panes.glow",
    "client.setting.interface.active_panes.fade_amount",
    "client.setting.interface.window.opacity",
    "client.setting.interface.launch.reopen_last_session",
    "client.setting.terminal.mouse.right_click_menu",
    "client.setting.terminal.links.handling",
    "client.setting.interface.appearance.icon_style",
];

#[::core::prelude::v1::test]
fn every_name_is_the_macs_or_one_of_our_own() {
    for d in DECLS {
        assert!(d.name.starts_with("client.setting."), "{}", d.name);
        match MAC.iter().find(|(n, _)| *n == d.name) {
            Some((_, title)) => {
                assert_eq!(d.title, *title, "{}", d.name);
                assert!(!OWN.contains(&d.name), "{} is the Mac's", d.name);
            }
            None => assert!(OWN.contains(&d.name), "{} is neither the Mac's nor listed as our own", d.name),
        }
    }
    for name in OWN {
        assert!(find(name).is_some(), "{name} isn't declared");
    }
}

/// The Mac's setting actions this client has no setting for, printed
/// for whoever adds settings next.
#[::core::prelude::v1::test]
fn reports_the_mac_settings_not_here() {
    let missing: Vec<&str> = MAC.iter().map(|(n, _)| *n).filter(|n| find(n).is_none()).collect();
    println!("{} of {} Mac setting actions have no setting here:", missing.len(), MAC.len());
    for name in &missing {
        println!("  {name}");
    }
    assert_eq!(missing.len() + DECLS.len() - OWN.len(), MAC.len());
}

/// A live setting with no action fails here, and so does an action for
/// a field that isn't a live setting.
#[::core::prelude::v1::test]
fn every_live_setting_has_an_action_or_a_reason() {
    let live: BTreeSet<&str> = crate::settings::LIVE_SETTINGS_FIELDS.iter().copied().collect();
    let mut fields = std::collections::BTreeMap::new();
    for d in DECLS {
        assert!(live.contains(d.field), "{} changes {}, which isn't a live setting", d.name, d.field);
        if let Some(previous) = fields.insert(d.field, d.name) {
            let agent_pair = (previous == SSH_AGENT && d.name == SSH_AGENT_SOCKET)
                || (previous == SSH_AGENT_SOCKET && d.name == SSH_AGENT);
            let fade_shim = d.field == "inactive_content_opacity" && matches!(previous, PANE_FADE | FADE_AMOUNT);
            let gesture_alias = d.name == "client.setting.interface.keyboard_trackpad.use_gestures"
                && previous == "client.setting.interface.gestures.use_gestures";
            assert!(agent_pair || fade_shim || gesture_alias, "{} has two actions", d.field);
        }
    }
    assert_eq!(find(SSH_AGENT).unwrap().field, "ssh_agent_socket");
    assert_eq!(find(SSH_AGENT_SOCKET).unwrap().field, "ssh_agent_socket");
    for (field, why) in NO_ACTION {
        assert!(live.contains(field), "{field} isn't a live setting");
        assert!(!fields.contains_key(field), "{field} has an action and a reason for none");
        assert!(!why.is_empty());
    }
    let reasons: BTreeSet<&str> = NO_ACTION.iter().map(|(f, _)| *f).collect();
    let without: Vec<&&str> = live.iter().filter(|f| !fields.contains_key(*f) && !reasons.contains(*f)).collect();
    assert!(without.is_empty(), "no action and no reason: {without:?}");
}

/// The values a setting takes, as its tests try them.
fn samples(d: &Decl) -> Vec<Value> {
    if d.name == SSH_AGENT {
        // System is the only key that changes the field by itself; the
        // named presets and Custom go through the workspace.
        return vec![json!("system")];
    }
    if d.name == NEW_SESSION_DEFAULT_FOLDER_ACTION {
        return vec![json!("~/Lab Projects"), json!("")];
    }
    match &d.kind {
        Kind::Toggle { .. } => vec![json!(true), json!(false)],
        Kind::Choice(c) if c.fixed => (c.values)().into_iter().map(|(k, _)| json!(k)).collect(),
        Kind::Choice(_) => Vec::new(),
        Kind::Number(n) if n.whole => vec![json!(n.min as i64), json!(n.max as i64)],
        Kind::Number(n) => vec![json!(n.min), json!(n.max)],
        Kind::Status { .. } => vec![
            json!({"value": false}),
            json!({"tabs": false}),
            json!({"notifications": true}),
            json!({"dock_badge": true}),
            json!({"dock_badge": false}),
            json!({"sound": false}),
            json!({"sound_name": "warning"}),
        ],
        Kind::Text { .. } => vec![json!("/var/tmp/agent.sock"), json!("")],
        Kind::ValidatedText { .. } => vec![json!("printf '%s' 'two words'"), json!("")],
        Kind::TextList(_) => {
            vec![json!(["Noto Sans Mono", "Noto Color Emoji"]), json!("Noto Sans Mono, Noto Color Emoji"), json!([])]
        }
    }
}

/// Actions that also write a companion field or serialize under another key.
const ALSO: &[(&str, &str)] = &[
    (PANE_FADE, "inactive_surface_opacity"),
    (FADE_AMOUNT, "inactive_surface_opacity"),
    ("client.setting.terminal.cursor.interval", "blink_speed"),
    ("client.setting.terminal.advanced_fonts.character_spacing", "character_spacing_unit"),
    ("client.setting.terminal.advanced_fonts.character_spacing_px", "character_spacing_unit"),
    ("client.setting.notifications.activity.status_working", "activity_rules"),
    ("client.setting.notifications.activity.status_blocked", "activity_rules"),
    ("client.setting.notifications.activity.status_error", "activity_rules"),
    ("client.setting.notifications.activity.status_done", "activity_rules"),
];

/// Each action changes its own field and nothing else, and what it sets
/// is what the file reads back.
#[::core::prelude::v1::test]
fn each_action_sets_only_its_field_and_survives_a_save() {
    let defaults = Settings::default();
    let defaults_json = defaults.to_json();
    for d in DECLS {
        for value in samples(d) {
            let mut s = defaults.clone();
            d.apply(&mut s, Some(&value)).unwrap_or_else(|e| panic!("{e}"));
            let json = s.to_json();
            let saved = Settings::parse(&json.to_string());
            assert_eq!(d.state(&saved), d.state(&s), "{} {value}", d.name);
            let changed: BTreeSet<&str> = json
                .as_object()
                .unwrap()
                .keys()
                .chain(defaults_json.as_object().unwrap().keys())
                .filter(|&key| json.get(key) != defaults_json.get(key))
                .map(String::as_str)
                .collect();
            if let Some(kind) = d.activity_kind() {
                assert_eq!(saved.activity_rule(kind), s.activity_rule(kind), "{} {value}", d.name);
                if let Some(rules) = json["activity_rules"].as_object() {
                    assert_eq!(rules.keys().collect::<Vec<_>>(), [&kind.label().to_ascii_lowercase()]);
                }
            }
            let also = ALSO.iter().find(|(n, _)| *n == d.name).map(|(_, f)| *f);
            assert!(changed.iter().all(|&k| k == d.field || Some(k) == also), "{} {value} changed {changed:?}", d.name);
        }
    }
}

#[test]
fn inactive_opacity_actions_step_clamp_and_reset_independently() {
    for (part, other) in [("content", "surface"), ("surface", "content")] {
        let id = format!("client.setting.interface.inactive_panes.{part}_opacity");
        let other_key = format!("inactive_{other}_opacity");
        let actions = crate::actions::ClientActions::new();
        let mut s = Settings::parse_json(&json!({(other_key.as_str()): 35}));
        for (args, expected) in [
            (json!({"value": 110}), 100),
            (json!({"decrease": 2}), 90),
            (json!({"increase": 1}), 95),
            (json!({"value": -1}), 0),
            (json!({"reset": true}), 70),
        ] {
            let Some(Command::Setting(name, value)) = actions.command(&id, Some(&args)) else { panic!("{id}: {args}") };
            find(name).unwrap().apply(&mut s, value.as_ref()).unwrap();
            let actual = if part == "content" { s.inactive_content_opacity } else { s.inactive_surface_opacity };
            assert_eq!(actual, expected, "{id}: {args}");
            assert_eq!(s.to_json()[&other_key], 35);
        }
    }
}

#[test]
fn legacy_fade_actions_map_to_the_opacities() {
    let fade = find(PANE_FADE).unwrap();
    let amount = find(FADE_AMOUNT).unwrap();
    let mut s = Settings { inactive_content_opacity: 20, inactive_surface_opacity: 60, ..Settings::default() };
    let opacities = |s: &Settings| (s.inactive_content_opacity, s.inactive_surface_opacity);
    fade.apply(&mut s, Some(&json!("surface"))).unwrap();
    assert_eq!(opacities(&s), (100, 20));
    amount.apply(&mut s, Some(&json!(25))).unwrap();
    assert_eq!(opacities(&s), (100, 75));
    fade.apply(&mut s, Some(&json!("both"))).unwrap();
    assert_eq!(opacities(&s), (75, 75));
    amount.apply(&mut s, Some(&json!(40))).unwrap();
    assert_eq!(opacities(&s), (60, 60));
    fade.apply(&mut s, Some(&json!("off"))).unwrap();
    amount.apply(&mut s, Some(&json!(45))).unwrap();
    assert_eq!(opacities(&s), (100, 100));
    fade.apply(&mut s, Some(&json!("content"))).unwrap();
    assert_eq!(opacities(&s), (70, 100));
}

#[test]
fn either_gesture_action_changes_the_same_toggle() {
    let old = find("client.setting.interface.gestures.use_gestures").unwrap();
    let mac = find("client.setting.interface.keyboard_trackpad.use_gestures").unwrap();
    let mut s = Settings::default();
    old.apply(&mut s, Some(&json!(false))).unwrap();
    assert!(!s.trackpad_gestures);
    mac.apply(&mut s, None).unwrap();
    assert!(s.trackpad_gestures);
    mac.apply(&mut s, Some(&json!(false))).unwrap();
    assert!(!s.trackpad_gestures);
}

fn declared_setting_without_search_metadata(name: &str) -> Value {
    let mut action = crate::actions::ClientActions::new().declared().into_iter().find(|a| a["name"] == name).unwrap();
    action.as_object_mut().unwrap().retain(|key, _| key != "keywords" && key != "category");
    action
}

#[::core::prelude::v1::test]
fn startup_command_action_declares_optional_text_and_has_a_shortcut() {
    let actions = crate::actions::ClientActions::new();
    let expected = json!({
        "name": STARTUP_COMMAND_ACTION,
        "kind": "client",
        "title": "Startup Command",
        "args": {"type": "object", "properties": {"value": {"type": "string"}}, "additionalProperties": false}
    });
    assert_eq!(declared_setting_without_search_metadata(STARTUP_COMMAND_ACTION), expected);
    assert_eq!(actions.name_for_shortcut(STARTUP_COMMAND_ACTION).as_deref(), Some(STARTUP_COMMAND_ACTION));
    assert_eq!(actions.command(STARTUP_COMMAND_ACTION, None), Some(Command::Setting(STARTUP_COMMAND_ACTION, None)));
    assert_eq!(actions.command(STARTUP_COMMAND_ACTION, Some(&json!({"value": ["no"]}))), None);
    let decl = find(STARTUP_COMMAND_ACTION).unwrap();
    assert_eq!(decl.row_title(), "Startup command");
    assert!(!decl.has_steps());
    for args in [json!({"increase": 1}), json!({"decrease": 1}), json!({"reset": true})] {
        assert!(decl.arguments(Some(&args)).is_err());
    }
}

#[::core::prelude::v1::test]
fn new_session_default_folder_action_requires_text_in_scripts_and_key_bindings() {
    let name = NEW_SESSION_DEFAULT_FOLDER_ACTION;
    let actions = crate::actions::ClientActions::new();
    let expected = json!({
        "name": name,
        "kind": "client",
        "title": "New Session Default Folder",
        "args": {
            "type": "object", "properties": {"value": {"type": "string"}},
            "additionalProperties": false, "required": ["value"]
        }
    });
    assert_eq!(declared_setting_without_search_metadata(name), expected);
    assert!(!crate::settings::default_shortcuts().iter().any(|entry| entry.id == name));
    assert_eq!(crate::commands::shortcut_action(name), None);
    assert_eq!(crate::commands::shortcut_command(name), None);
    for args in [None, Some(json!({})), Some(json!({"value": null})), Some(json!({"value": {}}))] {
        assert_eq!(actions.command(name, args.as_ref()), None);
    }
    for folder in ["~/Lab Projects", ""] {
        let id = format!("{name}={folder}");
        let (action, args) = crate::commands::shortcut_action(&id).unwrap();
        let command = Some(Command::Setting(name, Some(json!(folder))));
        assert_eq!(action, name);
        assert_eq!(args, Some(json!({"value": folder})));
        assert_eq!(actions.command(action, args.as_ref()), command);
        assert_eq!(crate::commands::shortcut_command(&id), command);
    }
}

#[::core::prelude::v1::test]
fn new_session_default_folder_action_is_refused_by_remote_control() {
    use crate::remote::{Code, Refusal, Shown, check};

    let shown = Shown {
        session_id: "lab",
        blocks: &[],
        block_tabs: &Default::default(),
        focused: None,
        sessions: None,
        tabs: &Default::default(),
    };
    let payload = json!({"action": NEW_SESSION_DEFAULT_FOLDER_ACTION, "args": {"value": "~/Lab Projects"}});
    assert_eq!(
        check(&payload, &shown, &crate::actions::ClientActions::new(), true),
        Err(Refusal::new(Code::Refused, "Change New Session Default Folder from the workspace or Settings."))
    );
}

#[test]
fn show_window_sets_or_toggles_only_the_launch_preference() {
    let name = "client.setting.interface.launch.show_window";
    let actions = crate::actions::ClientActions::new();
    assert_eq!(actions.entry(name).unwrap().scope, Scope::App);
    assert_eq!(actions.command(name, None), Some(Command::Setting(name, None)));
    assert_eq!(actions.command(name, Some(&json!({"value": false}))), Some(Command::Setting(name, Some(json!(false)))));
    assert_eq!(actions.command(name, Some(&json!({"value": "false"}))), None);
    let decl = find(name).unwrap();
    let base = Settings { reopen_last_session: false, ..Settings::default() };
    let mut settings = base.clone();
    decl.apply(&mut settings, None).unwrap();
    assert_eq!(settings, Settings { show_window_on_launch: false, ..base.clone() });
    assert_eq!(decl.rows(&Keymap::default(), &settings)[0].title, "Enable Show Window on Launch");
    decl.apply(&mut settings, Some(&json!(false))).unwrap();
    assert!(!settings.show_window_on_launch);
    decl.apply(&mut settings, Some(&json!(true))).unwrap();
    assert_eq!(settings, base);
}

#[::core::prelude::v1::test]
fn dock_badge_action_declares_an_app_scoped_boolean_switch() {
    let name = "client.setting.notifications.activity.dock_badge";
    let actions = crate::actions::ClientActions::new();
    let entry = actions.entry(name).unwrap();
    assert_eq!(entry.scope, Scope::App);
    assert!(matches!(entry.run, Run::Setting));
    let expected = json!({
        "name": name,
        "kind": "client",
        "title": "Badge Dock Icon",
        "args": {"type": "object", "properties": {"value": {"type": "boolean"}}, "additionalProperties": false}
    });
    assert_eq!(declared_setting_without_search_metadata(name), expected);
    assert_eq!(actions.command(name, None), Some(Command::Setting(name, None)));
    assert_eq!(actions.command(name, Some(&json!({"value": false}))), Some(Command::Setting(name, Some(json!(false)))));
    assert_eq!(actions.command(name, Some(&json!({"value": "false"}))), None);
    assert_eq!(actions.name_for_shortcut(name).as_deref(), Some(name));

    let decl = find(name).unwrap();
    let mut settings = Settings::default();
    decl.apply(&mut settings, None).unwrap();
    assert_eq!(settings, Settings { dock_badge: false, ..Settings::default() });
    decl.apply(&mut settings, None).unwrap();
    assert_eq!(settings, Settings::default());
}

#[::core::prelude::v1::test]
fn status_actions_only_change_their_own_master_even_after_reload() {
    let base = Settings::parse(
        &json!({"activity_rules": {
            "working": {"tabs": false, "notifications": true, "play_sound": true, "sound": "ready"},
            "blocked": {"tabs": false, "notifications": false, "play_sound": false, "sound": "warning"},
            "error": {"tabs": false, "notifications": false, "play_sound": false, "sound": "tap"},
            "done": {"tabs": false, "notifications": false, "play_sound": false, "sound": "attention"},
        }})
        .to_string(),
    );
    for (kind, d) in ActivityKind::ALL.into_iter().zip(DECLS.iter().filter(|d| d.activity_kind().is_some())) {
        assert_eq!(d.activity_kind(), Some(kind));
        assert!(!d.asks());
        assert!(row_asks(d.name));
        let mut s = base.clone();
        d.apply(&mut s, None).unwrap();
        let mut expected = base.to_json();
        expected["activity_rules"][kind.label().to_ascii_lowercase()]["enabled"] = json!(false);
        assert_eq!(s.to_json(), expected, "{} flips without a value", d.name);
        s = Settings::parse(&s.to_json().to_string());
        for other in ActivityKind::ALL {
            let mut rule = base.activity_rule(other).clone();
            rule.enabled = other != kind;
            assert_eq!(s.activity_rule(other), &rule, "{} leaves {other:?} intact", d.name);
        }
        let off = d.arguments(Some(&json!({"value": false}))).unwrap();
        d.apply(&mut s, off.as_ref()).unwrap();
        assert_eq!(s.to_json(), expected, "{} sets rather than flips", d.name);
        let on = d.arguments(Some(&json!({"value": true}))).unwrap();
        d.apply(&mut s, on.as_ref()).unwrap();
        assert_eq!(s.to_json(), base.to_json(), "{} restores only the master", d.name);
    }
}

#[::core::prelude::v1::test]
fn startup_command_action_validates_before_mutating_and_does_not_echo_values() {
    let decl = find(STARTUP_COMMAND_ACTION).unwrap();
    let mut settings = Settings::default();
    let command = "echo 'private argument'";
    decl.apply(&mut settings, Some(&json!(format!(" {command} ")))).unwrap();
    assert_eq!(settings.startup_command, command);
    assert_eq!(decl.state(&settings), "Custom command");
    let typed = decl.typed(command).unwrap();
    assert_eq!(typed[0].title, "Set Command");
    let bad_value = json!("echo 'private argument");
    let error = decl.apply(&mut settings, Some(&bad_value)).unwrap_err();
    assert!(!error.contains("private argument"));
    assert_eq!(settings.startup_command, command);
    assert_eq!(
        decl.apply(&mut settings, Some(&json!(["private argument"]))).unwrap_err(),
        "Startup Command needs a text value"
    );
    assert_eq!(settings.startup_command, command);
    decl.apply(&mut settings, Some(&json!(" \t"))).unwrap();
    assert!(settings.startup_command.is_empty());
    assert_eq!(decl.state(&settings), "Default login shell");
}

#[::core::prelude::v1::test]
fn startup_command_action_rejects_objects_without_clearing_the_command() {
    let decl = find(STARTUP_COMMAND_ACTION).unwrap();
    let before = Settings { startup_command: "echo 'lab alpha'".to_owned(), ..Settings::default() };
    let mut settings = before.clone();
    for object in [json!({}), json!({"command": "echo 'lab beta'"})] {
        assert_eq!(decl.apply(&mut settings, Some(&object)).unwrap_err(), "Startup Command needs a text value");
        assert_eq!(settings, before);
    }
}

#[::core::prelude::v1::test]
fn new_session_default_folder_action_validates_before_mutating() {
    let decl = find(NEW_SESSION_DEFAULT_FOLDER_ACTION).unwrap();
    let mut settings = Settings::default();
    let folder = "/var/tmp/Lab Projects";
    let input = format!(" {folder} \t");
    decl.apply(&mut settings, Some(&json!(&input))).unwrap();
    assert_eq!(settings.new_session_default_folder, folder);
    assert_eq!(decl.state(&settings), "Custom folder");
    assert_eq!(decl.typed(&input).unwrap()[0].action, Action::Run(Command::Setting(decl.name, Some(json!(folder)))));

    for bad in [None, Some(json!({})), Some(json!("projects")), Some(json!("/lab\n")), Some(json!("/lab\0"))] {
        assert!(decl.apply(&mut settings, bad.as_ref()).is_err());
        assert_eq!(settings.new_session_default_folder, folder);
    }
    assert!(decl.typed("projects").unwrap().is_empty());
    assert!(decl.typed("/lab\n").unwrap().is_empty());
    decl.apply(&mut settings, Some(&json!(" \t"))).unwrap();
    assert_eq!(settings, Settings::default());
    assert_eq!(decl.state(&settings), "Server default");
}

#[::core::prelude::v1::test]
fn a_switch_flips_without_a_value_and_a_number_still_asks() {
    let d = find("client.setting.terminal.selection.copy_on_select").unwrap();
    let mut s = Settings::default();
    assert!(!s.copy_on_select && !d.asks());
    d.apply(&mut s, None).unwrap();
    assert!(s.copy_on_select);
    assert_eq!(d.state(&s), "On");
    d.apply(&mut s, Some(&json!(false))).unwrap();
    assert!(!s.copy_on_select);
    let size = find("client.setting.terminal.typography.size").unwrap();
    assert!(size.asks() && size.apply(&mut s, None).is_err());
    assert!(asks("client.setting.interface.panes.headers") && !asks("client.setting.nothing"));
}

#[test]
fn terminal_glyph_actions_toggle_and_save_independent_overrides() {
    let actions = crate::actions::ClientActions::new();
    let mut s = Settings::parse(r#"{"synthesize":"yes","smoothing":0}"#);
    assert!(!s.synthesize && s.smoothing);
    for (key, default) in [("synthesize", false), ("smoothing", true)] {
        let name = format!("client.setting.terminal.advanced_fonts.{key}");
        let decl = find(&name).unwrap();
        assert_eq!(crate::commands::by_shortcut(&name).unwrap().scope, Scope::App);
        assert_eq!(decl.schema()["properties"]["value"]["type"], "boolean");
        assert!(s.to_json().get(key).is_none());
        assert!(actions.command(&name, Some(&json!({"value": "false"}))).is_none());
        for args in [None, Some(json!({"value": !default}))] {
            let Some(Command::Setting(id, value)) = actions.command(&name, args.as_ref()) else { panic!("{name}") };
            assert_eq!(id, name);
            decl.apply(&mut s, value.as_ref()).unwrap();
            assert_eq!(s.to_json()[key], !default);
            s = Settings::parse(&s.to_json().to_string());
        }
    }
    assert!(s.synthesize && !s.smoothing);
}

#[::core::prelude::v1::test]
fn tint_with_theme_flips_or_takes_an_explicit_boolean() {
    let name = "client.setting.interface.appearance.tint";
    let d = find(name).unwrap();
    assert_eq!(crate::commands::by_shortcut(name).unwrap().scope, Scope::App);
    assert!(!row_asks(name));
    assert_eq!(d.schema()["properties"]["value"]["type"], "boolean");
    assert!(d.arguments(Some(&json!({"value": "false"}))).is_err());

    let mut s = Settings::default();
    let row = |s: &Settings| {
        let rows = d.rows(&Keymap::default(), s);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Tint with theme");
        assert_eq!(rows[0].action, Action::Run(Command::Setting(name, None)));
    };
    row(&s);
    assert_eq!(d.arguments(None).unwrap(), None);
    d.apply(&mut s, None).unwrap();
    assert!(!s.tint_with_theme);
    row(&s);
    for on in [false, true, false] {
        let value = d.arguments(Some(&json!({"value": on}))).unwrap();
        d.apply(&mut s, value.as_ref()).unwrap();
        assert_eq!(s.tint_with_theme, on);
    }
}

#[::core::prelude::v1::test]
fn extended_palette_actions_toggle_only_the_named_slot() {
    for (name, dark, enable, disable) in [
        (
            "client.setting.themes.light.extended_palette",
            false,
            "Enable Extended Light Theme Palette",
            "Disable Extended Light Theme Palette",
        ),
        (
            "client.setting.themes.dark.extended_palette",
            true,
            "Enable Extended Dark Theme Palette",
            "Disable Extended Dark Theme Palette",
        ),
    ] {
        let decl = find(name).unwrap();
        let entry = crate::commands::by_shortcut(name).unwrap();
        assert_eq!(entry.scope, Scope::App);
        let row = |s: &Settings, title| {
            let rows = decl.rows(&Keymap::default(), s);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].title, title);
            assert_eq!(rows[0].action, Action::Run(Command::Setting(name, None)));
        };
        let mut s = Settings::default();
        row(&s, disable);
        decl.apply(&mut s, None).unwrap();
        assert!(!s.extended_palette_enabled(dark));
        assert!(s.extended_palette_enabled(!dark));
        row(&s, enable);

        assert!(decl.arguments(Some(&json!({"value": "false"}))).is_err());
        let value = decl.arguments(Some(&json!({"value": true}))).unwrap();
        decl.apply(&mut s, value.as_ref()).unwrap();
        assert_eq!(s, Settings::default());
        row(&s, disable);
    }
}

#[::core::prelude::v1::test]
fn named_builtin_theme_actions_persist_only_the_chosen_slot() {
    for (appearance, name, other) in [("dark", "Kiln", "light"), ("light", "Paper", "dark")] {
        let decl = find(&format!("client.setting.themes.{appearance}.palette")).unwrap();
        let field = format!("theme_{appearance}");
        let other = format!("theme_{other}");
        let mut s = Settings::default();
        assert!(s.to_json().get(&field).is_none());
        let value = decl.arguments(Some(&json!({"value": name}))).unwrap();
        decl.apply(&mut s, value.as_ref()).unwrap();
        let saved = s.to_json();
        assert_eq!(saved[&field], name);
        assert!(saved.get(&other).is_none());
        assert_eq!(Settings::parse(&saved.to_string()).to_json()[&field], name);
    }
}

#[::core::prelude::v1::test]
fn padding_fill_has_fixed_values_and_checks_the_current_choice() {
    let fill = find("client.setting.interface.pane_padding.color").unwrap();
    let mut s = Settings::default();
    assert_eq!(
        fill.schema(),
        json!({
            "type": "object",
            "properties": {"value": {"type": "string", "enum": ["off", "automatic", "always"]}},
            "additionalProperties": false,
        })
    );
    assert_eq!(fill.placeholder(), "Select Padding Fill…");
    let rows = fill.values(&s);
    assert_eq!(
        rows.iter().map(|r| (r.title.as_str(), r.current)).collect::<Vec<_>>(),
        [("Off", false), ("Automatic", true), ("Always", false)]
    );
    assert!(fill.arguments(Some(&json!({"value": "never"}))).is_err());
    let value = fill.arguments(Some(&json!({"value": "always"}))).unwrap();
    fill.apply(&mut s, value.as_ref()).unwrap();
    assert_eq!(s.pane_padding_color, crate::settings::PanePaddingColor::Always);
    assert_eq!(fill.values(&s).into_iter().find(|r| r.current).unwrap().title, "Always");
}

#[::core::prelude::v1::test]
fn the_program_header_action_sets_and_flips_even_when_padding_fill_is_off() {
    let header = find("client.setting.interface.pane_padding.program_background").unwrap();
    let mut s = Settings { pane_padding_color: crate::settings::PanePaddingColor::Off, ..Settings::default() };
    assert_eq!(header.schema()["properties"]["value"], json!({"type": "boolean"}));
    assert!(s.pane_padding_program_background && !header.asks());
    let value = header.arguments(Some(&json!({"value": false}))).unwrap();
    header.apply(&mut s, value.as_ref()).unwrap();
    assert!(!s.pane_padding_program_background);
    assert_eq!(header.rows(&Keymap::default(), &s)[0].title, "Include Pane Header in Program Colors");
    header.apply(&mut s, None).unwrap();
    assert!(s.pane_padding_program_background);
    assert_eq!(header.rows(&Keymap::default(), &s)[0].title, "Exclude Pane Header from Program Colors");
    assert_eq!(s.pane_padding_color, crate::settings::PanePaddingColor::Off);
}

#[::core::prelude::v1::test]
fn smooth_scrolling_action_toggles_or_takes_only_a_boolean_value() {
    let name = "client.setting.terminal.scrolling.smooth";
    let decl = find(name).unwrap();
    assert_eq!(decl.field, "smooth_scrolling");
    let actions = crate::actions::ClientActions::new();
    let schema = json!({
        "type": "object",
        "properties": {"value": {"type": "boolean"}},
        "additionalProperties": false,
    });
    assert_eq!(actions.args_schema(actions.entry(name).unwrap()), Some(schema));

    let mut settings = Settings::default();
    for (args, expected_value, on) in [
        (None, None, false),
        (Some(json!({})), None, true),
        (Some(json!({"value": true})), Some(true), true),
        (Some(json!({"value": true})), Some(true), true),
        (Some(json!({"value": false})), Some(false), false),
    ] {
        let command = actions.command(name, args.as_ref());
        assert_eq!(command, Some(Command::Setting(name, expected_value.map(Value::Bool))));
        let Some(Command::Setting(_, value)) = command else { unreachable!() };
        decl.apply(&mut settings, value.as_ref()).unwrap();
        assert_eq!(settings.smooth_scrolling, on);
    }
    let invalid =
        [json!(true), json!({"value": "true"}), json!({"value": null}), json!({"value": true, "reset": true})];
    for args in &invalid {
        assert_eq!(actions.command(name, Some(args)), None, "{args}");
    }
}

#[::core::prelude::v1::test]
fn smooth_terminal_resizing_action_toggles_or_takes_only_a_boolean_value() {
    let name = "client.setting.terminal.resizing.smooth";
    let decl = find(name).unwrap();
    assert_eq!(decl.field, "smooth_terminal_resizing");
    let actions = crate::actions::ClientActions::new();
    let schema = json!({
        "type": "object",
        "properties": {"value": {"type": "boolean"}},
        "additionalProperties": false,
    });
    assert_eq!(actions.args_schema(actions.entry(name).unwrap()), Some(schema));

    let mut settings = Settings::default();
    assert!(settings.smooth_terminal_resizing);
    for (args, expected_value, on) in [
        (None, None, false),
        (Some(json!({})), None, true),
        (Some(json!({"value": false})), Some(false), false),
        (Some(json!({"value": true})), Some(true), true),
    ] {
        let command = actions.command(name, args.as_ref());
        assert_eq!(command, Some(Command::Setting(name, expected_value.map(Value::Bool))));
        let Some(Command::Setting(_, value)) = command else { unreachable!() };
        decl.apply(&mut settings, value.as_ref()).unwrap();
        assert_eq!(settings.smooth_terminal_resizing, on);
    }
    let invalid =
        [json!(false), json!({"value": "false"}), json!({"value": null}), json!({"value": true, "reset": true})];
    for args in &invalid {
        assert_eq!(actions.command(name, Some(args)), None, "{args}");
    }
}

#[::core::prelude::v1::test]
fn values_are_checked_before_they_are_set() {
    let headers = find("client.setting.interface.panes.headers").unwrap();
    let size = find("client.setting.terminal.typography.size").unwrap();
    let icons = find("client.setting.interface.tabs.count").unwrap();
    let mut s = Settings::default();
    for (d, value, ok) in [
        (headers, json!("hover"), true),
        (headers, json!("Show on hover"), false),
        (headers, json!(true), false),
        (size, json!(16), true),
        (size, json!(15.5), true),
        // A stepped number's schema is the Mac's: the range is the
        // setting's, so an out-of-range value moves to the nearest end.
        (size, json!(65), true),
        (size, json!("16"), false),
        (icons, json!(2), true),
        (icons, json!(2.5), true),
        (icons, json!(-1), true),
    ] {
        assert_eq!(d.apply(&mut s, Some(&value)).is_ok(), ok, "{} {value}", d.name);
    }
    assert_eq!(s.pane_headers, crate::settings::HeaderMode::Hover);
    assert_eq!(s.font_size, Some(*FONT_SIZES.end()));
    assert_eq!(s.show_tab_icons, 0, "a count below zero stops at none");
    // The default size is kept as no size at all, as Settings keeps it.
    size.apply(&mut s, Some(&json!(crate::stage::FONT_SIZE))).unwrap();
    assert_eq!(s.font_size, None);
}

#[::core::prelude::v1::test]
fn bold_weight_picker_offers_installed_and_saved_weights_as_valid_actions() {
    let d = find("client.setting.terminal.advanced_fonts.bold_weight").unwrap();
    let family = "Lab Static Bold Weight";
    model::remember_weight_axis(family, None);
    model::remember_faces(
        family,
        Some(vec![
            model::FontFaceInfo { style: "Book".into(), weight: 350, italic: false },
            model::FontFaceInfo { style: "Bold".into(), weight: 700, italic: false },
        ]),
    );
    for saved in [None, Some(350), Some(650)] {
        let s = Settings { font_family: Some(family.to_owned()), bold_weight: saved, ..Settings::default() };
        let rows = d.values(&s);
        assert!(rows.iter().any(|r| r.title == "350"));
        let checked: Vec<_> = rows.iter().filter(|r| r.current).map(|r| r.title.clone()).collect();
        assert_eq!(checked, [model::bold_weight_label(saved)]);
        for row in rows {
            let Action::Run(Command::Setting(_, Some(value))) = row.action else { panic!() };
            let mut next = s.clone();
            d.apply(&mut next, Some(&value)).unwrap();
            assert_eq!(model::bold_weight_label(next.bold_weight), row.title);
        }
    }
}

#[::core::prelude::v1::test]
fn bold_weight_action_leaves_the_base_and_color_alone() {
    let d = find("client.setting.terminal.advanced_fonts.bold_weight").unwrap();
    let mut s = Settings::default();
    assert_eq!(d.state(&s), "Automatic");
    for (value, expected) in [(json!(650), 650), (json!("semibold"), 600)] {
        d.apply(&mut s, Some(&value)).unwrap();
        assert_eq!(s, Settings { bold_weight: Some(expected), ..Settings::default() });
    }
    d.apply(&mut s, Some(&json!("auto"))).unwrap();
    assert_eq!(s, Settings::default());
}

/// A weight saved or sent by name keeps working after weight became a
/// numeric choice: the nine names from the old choice and the numbers
/// both set the same value.
#[::core::prelude::v1::test]
fn the_weight_action_takes_a_number_or_a_name() {
    let d = find("client.setting.terminal.typography.weight").unwrap();
    for (value, expected) in [
        (json!(700), 700),
        (json!(350), 350),
        (json!("700"), 700),
        (json!("bold"), 700),
        (json!("Bold"), 700),
        (json!("light"), 300),
        (json!("Extra Light"), 200),
        (json!("900"), 900),
    ] {
        let mut s = Settings::default();
        d.apply(&mut s, Some(&value)).unwrap_or_else(|e| panic!("{value}: {e}"));
        assert_eq!(s.font_weight, expected, "{value}");
    }
    let mut s = Settings::default();
    assert!(d.apply(&mut s, Some(&json!("heavy"))).is_err());
    assert!(d.apply(&mut s, Some(&json!("350"))).is_err());
    assert_eq!(s.font_weight, 400);
    assert_eq!(d.state(&Settings { font_weight: 700, ..Settings::default() }), "700");
    assert_eq!(d.bindable_values(), ["100", "200", "300", "400", "500", "600", "700", "800", "900"]);
}

/// The Font style action takes the four keys, their labels, and a face
/// the terminal font installs, and says which family has no face it was
/// given.
#[::core::prelude::v1::test]
fn the_style_action_takes_a_face_of_the_terminal_font_or_a_font_style() {
    let d = find("client.setting.terminal.typography.style").unwrap();
    let family = "Rex Style Face Test";
    crate::settings_window::model::remember_faces(
        family,
        Some(vec![
            model::FontFaceInfo { style: "Light".to_owned(), weight: 300, italic: false },
            model::FontFaceInfo { style: "Regular".to_owned(), weight: 400, italic: false },
            model::FontFaceInfo { style: "Light Italic".to_owned(), weight: 300, italic: true },
        ]),
    );
    let at = || Settings { font_family: Some(family.to_owned()), ..Settings::default() };

    let mut s = at();
    d.apply(&mut s, Some(&json!("Light"))).unwrap();
    assert_eq!(s.font_style, FontStyle::Regular, "an upright face leaves an upright fallback");
    assert_eq!(s.font_face, Some(crate::settings::FontFace { family: family.to_owned(), style: "Light".to_owned() }));
    assert_eq!(d.state(&s), "Light");

    // A face with a slant of its own leaves that slant as the fallback,
    // so another family's Regular is not drawn italic.
    d.apply(&mut s, Some(&json!("Light Italic"))).unwrap();
    assert_eq!(s.font_face.as_ref().map(|face| face.style.as_str()), Some("Light Italic"));
    assert_eq!(d.state(&s), "Light Italic");
    s.font_face = None;
    assert_eq!(s.font_style, FontStyle::Italic, "the face left its slant behind");
    s.font_style = FontStyle::Regular;

    // The four keys and their labels keep setting Font style, and drop
    // the face they replace.
    for (value, expected) in [
        (json!("bold"), FontStyle::Bold),
        (json!("bold-italic"), FontStyle::BoldItalic),
        (json!("Italic"), FontStyle::Italic),
        (json!("regular"), FontStyle::Regular),
    ] {
        d.apply(&mut s, Some(&value)).unwrap();
        assert_eq!((s.font_style, s.font_face.as_ref()), (expected, None), "{value}");
        assert_eq!(d.state(&s), expected.label(), "{value}");
    }

    // A name the family has no face for is refused, naming the family.
    let err = d.apply(&mut s, Some(&json!("Heavy"))).unwrap_err();
    assert_eq!(err, format!("Terminal Font Style has no face “Heavy” in {family}"));
    assert!(d.takes(&json!("Light")), "a face name is a value the action takes");
    assert_eq!(d.schema()["properties"]["value"], json!({"type": "string", "minLength": 1}));

    // Another family keeps the four: the face was chosen from this one.
    let other = Settings { font_family: Some("Rex Style No Face Test".to_owned()), ..s.clone() };
    crate::settings_window::model::remember_faces("Rex Style No Face Test", None);
    assert_eq!(d.state(&other), s.font_style.label());
}

/// The Font style step lists the terminal font's installed faces in the
/// order Settings lists them, ticking the one the terminal draws, and
/// keeps the four styles where the cache has no face list.
#[::core::prelude::v1::test]
fn the_style_step_lists_the_terminal_fonts_faces() {
    let d = find(FONT_STYLE_ACTION).unwrap();
    let family = "Rex Palette Face Fixture";
    let faces = [
        ("Light", 300, false),
        ("Light Italic", 300, true),
        ("Regular", 400, false),
        ("SemiBold", 600, false),
        ("Bold", 700, false),
    ];
    model::remember_faces(
        family,
        Some(
            faces
                .iter()
                .map(|(style, weight, italic)| model::FontFaceInfo {
                    style: (*style).to_owned(),
                    weight: *weight,
                    italic: *italic,
                })
                .collect(),
        ),
    );
    let at = || Settings { font_family: Some(family.to_owned()), ..Settings::default() };

    // The faces keep the order the cache holds them in, and the chosen
    // one is ticked.
    let mut s = at();
    s.font_face = Some(crate::settings::FontFace { family: family.to_owned(), style: "SemiBold".to_owned() });
    let rows = d.values(&s);
    let titles: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
    assert_eq!(titles, ["Light", "Light Italic", "Regular", "SemiBold", "Bold"]);
    let ticked: Vec<&str> = rows.iter().filter(|row| row.current).map(|row| row.title.as_str()).collect();
    assert_eq!(ticked, ["SemiBold"]);
    assert_eq!(rows[3].action, Action::Run(Command::Setting(FONT_STYLE_ACTION, Some(json!("SemiBold")))));

    // With no face chosen, the face the Font weight and Font style draw
    // is ticked, as the Settings menu marks it.
    let bold = Settings { font_style: FontStyle::Bold, ..at() };
    let ticked: Vec<String> = d.values(&bold).into_iter().filter(|row| row.current).map(|row| row.title).collect();
    assert_eq!(ticked, ["Bold"]);

    // A variable family, and one fontconfig hasn't been asked about yet,
    // keep the four styles.
    let variable = "Rex Palette Variable Face Fixture";
    model::remember_faces(variable, None);
    for name in [variable, "Rex Palette Unread Face Fixture"] {
        let rows = d.values(&Settings { font_family: Some(name.to_owned()), ..Settings::default() });
        let titles: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles, ["Regular", "Italic", "Bold", "Bold Italic"], "{name}");
    }
}

/// The Weight row follows the Settings stepper: it is listed while the
/// family has an axis, or while a saved weight gives something to return
/// from. A family whose axis hasn't been read stays listed.
#[::core::prelude::v1::test]
fn the_weight_row_needs_an_axis_or_a_saved_weight() {
    let d = find("client.setting.terminal.typography.weight").unwrap();
    let family = "Rex Weight Row Static Test";
    crate::settings_window::model::remember_weight_axis(family, None);
    let at = |weight| Settings { font_family: Some(family.to_owned()), font_weight: weight, ..Settings::default() };
    assert!(d.rows(&Keymap::default(), &at(400)).is_empty(), "a static font at 400 has no weight to change");
    assert_eq!(d.rows(&Keymap::default(), &at(300)).len(), 1, "a saved weight can return to 400");
    assert_eq!(d.rows(&Keymap::default(), &at(300))[0].tail.as_deref(), Some("300"));

    let variable = "Rex Weight Row Variable Test";
    crate::settings_window::model::remember_weight_axis(variable, Some((200, 800)));
    let at = |weight| Settings { font_family: Some(variable.to_owned()), font_weight: weight, ..Settings::default() };
    assert_eq!(d.rows(&Keymap::default(), &at(400)).len(), 1, "a variable font keeps the row at 400");
}

/// Every setting's palette rows with the settings `s`.
fn all_rows(s: &Settings) -> Vec<Item> {
    DECLS.iter().flat_map(|d| d.rows(&Keymap::default(), s)).collect()
}

#[::core::prelude::v1::test]
fn change_rows_say_what_each_setting_is_now() {
    let s = Settings { opacity: 0.8, ..Settings::default() };
    let rows = all_rows(&s);
    let tail = |title: &str| rows.iter().find(|i| i.title == title).and_then(|i| i.tail.clone());
    assert_eq!(tail("Change Window Opacity").as_deref(), Some("80%"));
    assert_eq!(tail("Change Terminal Font Size").as_deref(), Some("14 pt"));
    assert_eq!(tail("Change Cursor Shader").as_deref(), Some("Warp"));
    assert_eq!(tail("Change SSH Agent Socket").as_deref(), Some("SSH_AUTH_SOCK"));
    assert_eq!(tail("Change Inactive Pane Fade").as_deref(), Some("Surface & Content"));
    assert_eq!(tail("Selection Foreground").as_deref(), Some("Theme"));
    assert_eq!(tail("Selection Background").as_deref(), Some("Theme"));
    assert_eq!(tail("Set copy on selection").as_deref(), Some("Off"));
    assert_eq!(tail("Change Terminal Font Weight").as_deref(), Some("400"));
    assert_eq!(tail(MINIMIZED_FLOAT_CORNER_TITLE).as_deref(), Some("Bottom Right"));
    for (title, _) in rows.iter().filter_map(|i| Some((&i.title, i.tail.as_ref()?))) {
        assert!(
            title.starts_with("Change ")
                || matches!(
                    title.as_str(),
                    "Set copy on selection"
                        | "Selection Foreground"
                        | "Selection Background"
                        | MINIMIZED_FLOAT_CORNER_TITLE
                ),
            "{title}"
        );
    }
    let mut titles: Vec<&str> = rows.iter().map(|i| i.title.as_str()).collect();
    titles.sort_unstable();
    let n = titles.len();
    titles.dedup();
    assert_eq!(titles.len(), n);
}

#[::core::prelude::v1::test]
fn a_switch_row_says_what_enter_does() {
    let title = |s: &Settings, name: &str| {
        let rows = find(name).unwrap().rows(&Keymap::default(), s);
        assert_eq!(rows.len(), 1, "{name}");
        assert_eq!(rows[0].action, Action::Run(Command::Setting(find(name).unwrap().name, None)));
        assert_eq!(rows[0].tail, None, "{name}");
        rows[0].title.clone()
    };
    let off = Settings { focus_follows_mouse: false, highlight_active_pane: false, ..Settings::default() };
    let on = Settings { focus_follows_mouse: true, highlight_active_pane: true, ..Settings::default() };
    for (name, when_off, when_on) in [
        (
            "client.setting.interface.splits_focus.focus_follows_mouse",
            "Enable Focus Follows Mouse",
            "Disable Focus Follows Mouse",
        ),
        (
            "client.setting.interface.active_panes.active_border",
            "Show Border on Active Pane",
            "Hide Border on Active Pane",
        ),
    ] {
        assert_eq!(title(&off, name), when_off);
        assert_eq!(title(&on, name), when_on);
    }
    let s = Settings::default();
    assert_eq!(title(&s, "client.setting.terminal.keyboard.sequence_hints"), "Hide Key Sequence Hints");
    assert_eq!(title(&s, "client.setting.terminal.cursor.shaders"), "Enable Cursor Shaders");
    assert_eq!(title(&s, "client.setting.notifications.activity.tab_activity"), "Hide Activity in Tabs");
}

#[::core::prelude::v1::test]
fn a_small_choice_is_a_row_per_value_with_the_current_one_ticked() {
    let s = Settings { pane_headers: crate::settings::HeaderMode::Hover, ..Settings::default() };
    let headers = find("client.setting.interface.panes.headers").unwrap();
    let rows: Vec<(String, bool, Action)> =
        headers.rows(&Keymap::default(), &s).into_iter().map(|i| (i.title, i.current, i.action)).collect();
    let set = |v: &str| Action::Run(Command::Setting(headers.name, Some(json!(v))));
    assert_eq!(
        rows,
        [
            ("Always Show Pane Headers".to_owned(), false, set("always")),
            ("Show Pane Headers on Hover".to_owned(), true, set("hover")),
            ("Hide Pane Headers".to_owned(), false, set("hidden")),
        ]
    );
    let layout = find("client.setting.interface.toolbar.layout").unwrap();
    let titles: Vec<String> = layout.rows(&Keymap::default(), &s).into_iter().map(|i| i.title).collect();
    assert_eq!(titles, ["Tabs Above", "Tabs on the Left", "Tabs on the Right", "Tabs Below"]);
    // Each lists every value it takes, once, and nothing else.
    for d in DECLS {
        let (Some(Shown::Options(rows)), Kind::Choice(c)) = (d.shown, &d.kind) else { continue };
        assert!(d.says_its_value() && d.asks(), "{}", d.name);
        let mut keys: Vec<&str> = rows.iter().map(|(k, _)| *k).collect();
        let mut values: Vec<String> = (c.values)().into_iter().map(|(k, _)| k).collect();
        keys.sort_unstable();
        values.sort_unstable();
        assert_eq!(keys, values, "{}", d.name);
        let ticked = d.rows(&Keymap::default(), &Settings::default()).iter().filter(|i| i.current).count();
        assert_eq!(ticked, 1, "{}", d.name);
    }
}

#[::core::prelude::v1::test]
fn last_tab_closing_action_offers_both_behaviors() {
    use crate::settings::LastTabClosing::{CloseSession, KeepSession};

    let name = LAST_TAB_CLOSING_ACTION;
    let actions = crate::actions::ClientActions::new();
    assert_eq!(actions.entry(name).unwrap().scope, Scope::App);
    let d = find(name).unwrap();
    assert_eq!(d.schema()["properties"]["value"]["enum"], json!(["close_session", "keep_session"]));
    let mut s = Settings::default();
    for (key, expected) in [("keep_session", KeepSession), ("close_session", CloseSession)] {
        let value = json!(key);
        assert_eq!(
            actions.command(name, Some(&json!({"value": key}))),
            Some(Command::Setting(name, Some(value.clone())))
        );
        d.apply(&mut s, Some(&value)).unwrap();
        assert_eq!(s.last_tab_closing, expected);
        let picks: Vec<_> = d.values(&s).into_iter().map(|i| (i.title, i.current)).collect();
        assert_eq!(
            picks,
            [
                ("Close session".to_owned(), expected == CloseSession),
                ("Keep session".to_owned(), expected == KeepSession)
            ]
        );
    }
    assert_eq!(actions.command(name, Some(&json!({"value": "unknown"}))), None);
    assert_eq!(actions.command(name, None), Some(Command::Setting(name, None)));
    for expected in [KeepSession, CloseSession] {
        d.apply(&mut s, None).unwrap();
        assert_eq!(s.last_tab_closing, expected);
    }
}

#[test]
fn cursor_shader_cycles_in_published_order_without_changing_the_switch() {
    let shader = find("client.setting.terminal.cursor.shader").unwrap();
    let toggle = find("client.setting.terminal.cursor.shaders").unwrap();
    let keys = &mac_choice_enums()[shader.name];
    assert_eq!(shader.bindable_values(), *keys);
    assert!(row_asks(shader.name));
    let mut s = Settings::default();
    for (idx, key) in keys.iter().enumerate() {
        assert_eq!(s.cursor_shader.key(), key);
        assert!(!s.cursor_trail);
        let choices = shader.values(&s);
        assert_eq!(choices.len(), keys.len());
        for (i, item) in choices.iter().enumerate() {
            assert_eq!(item.current, i == idx);
            assert_eq!(item.action, Action::Run(Command::Setting(shader.name, Some(json!(keys[i])))));
        }
        assert_eq!(choices[idx].title, s.cursor_shader.label());
        toggle.apply(&mut s, None).unwrap();
        assert!(s.cursor_trail);
        assert_eq!(s.cursor_shader.key(), key);
        toggle.apply(&mut s, None).unwrap();
        shader.apply(&mut s, None).unwrap();
    }
    assert_eq!(s.cursor_shader.key(), "warp");
    assert!(shader.apply(&mut s, Some(&json!("unknown"))).is_err());
    assert_eq!(s, Settings::default());
}

#[::core::prelude::v1::test]
fn selection_source_actions_offer_fixed_values_and_tick_only_the_current_one() {
    let keys = ["theme", "cell_foreground", "cell_background"];
    let labels = ["Theme", "Cell Foreground", "Cell Background"];
    for (name, title) in [
        ("client.setting.terminal.selection.foreground", "Selection Foreground"),
        ("client.setting.terminal.selection.background", "Selection Background"),
    ] {
        let d = find(name).unwrap();
        assert_eq!(d.title, title);
        assert!(d.asks() && row_asks(name));
        assert_eq!(d.step_name(), title);
        assert_eq!(d.bindable_values(), keys);
        assert_eq!(
            d.schema(),
            json!({
                "type": "object",
                "properties": {"value": {"type": "string", "enum": keys}},
                "additionalProperties": false,
            }),
        );
        let mut s = Settings::default();
        for (current, key) in keys.into_iter().enumerate() {
            let value = d.arguments(Some(&json!({"value": key}))).unwrap();
            d.apply(&mut s, value.as_ref()).unwrap();
            let picks = d.values(&s);
            assert_eq!(picks.len(), keys.len());
            for (idx, item) in picks.iter().enumerate() {
                assert_eq!(item.title, labels[idx]);
                assert_eq!(item.current, idx == current);
                assert_eq!(item.action, Action::Run(Command::Setting(name, Some(json!(keys[idx])))));
            }
        }
        let before = s.clone();
        let invalid = json!("Cell Background");
        assert!(d.arguments(Some(&json!({"value": invalid}))).is_err());
        assert!(d.apply(&mut s, Some(&invalid)).is_err());
        assert_eq!(s, before);
    }
}

#[::core::prelude::v1::test]
fn copy_on_selection_opens_off_and_on_but_a_binding_still_flips_it() {
    let d = find("client.setting.terminal.selection.copy_on_select").unwrap();
    assert!(row_asks(d.name) && !d.asks() && !d.says_its_value());
    let picks: Vec<(String, bool)> = d.values(&Settings::default()).into_iter().map(|i| (i.title, i.current)).collect();
    assert_eq!(picks, [("Off".to_owned(), true), ("On".to_owned(), false)]);
    assert!(!row_asks("client.setting.interface.splits_focus.autobalance"));
    assert!(row_asks("client.setting.terminal.typography.size"));
}

#[::core::prelude::v1::test]
fn the_second_step_offers_values_or_reads_what_is_typed() {
    let s = Settings::default();
    let headers = find("client.setting.interface.panes.headers").unwrap();
    let picks: Vec<(String, bool)> = headers.values(&s).into_iter().map(|i| (i.title, i.current)).collect();
    assert_eq!(
        picks,
        [("Always show".to_owned(), true), ("Show on hover".to_owned(), false), ("Hidden".to_owned(), false)]
    );
    assert!(headers.typed("hov").is_none());

    let opacity = find("client.setting.interface.active_panes.active_border_opacity").unwrap();
    let run = |rows: Vec<Item>| -> Vec<(String, Action)> { rows.into_iter().map(|i| (i.title, i.action)).collect() };
    let set = |v: Value| Action::Run(Command::Setting(opacity.name, Some(v)));
    assert_eq!(run(opacity.typed("").unwrap()), [("Reset to Default".to_owned(), set(json!({"reset": true})))]);
    assert_eq!(run(opacity.typed("75").unwrap()), [("Set to 75%".to_owned(), set(json!(75)))]);
    assert_eq!(run(opacity.typed(" 75 % ").unwrap()), [("Set to 75%".to_owned(), set(json!(75)))]);
    for bad in ["5", "101", "7.5", "lots"] {
        assert!(opacity.typed(bad).unwrap().is_empty(), "{bad}");
    }
    assert_eq!(opacity.placeholder(), "10%–100%");
}

#[::core::prelude::v1::test]
fn character_spacing_takes_the_unit_typed_or_the_one_in_use() {
    let d = find(CHARACTER_SPACING).unwrap();
    let run = |s: &Settings, query: &str| -> Vec<(String, Action)> {
        d.typed_with(s, query).unwrap().into_iter().map(|i| (i.title, i.action)).collect()
    };
    let px = |v: i64| Action::Run(Command::Setting(CHARACTER_SPACING_PX_ACTION, Some(json!(v))));
    let pct = |v: i64| Action::Run(Command::Setting(d.name, Some(json!(v))));
    let mut s = Settings::default();
    assert_eq!(run(&s, "-5 px"), [("Set to -5 px".to_owned(), px(-5))]);
    assert_eq!(run(&s, "-5px"), [("Set to -5 px".to_owned(), px(-5))]);
    assert_eq!(run(&s, " +20 px "), [("Set to 20 px".to_owned(), px(20))]);
    assert_eq!(run(&s, "100%"), [("Set to 100%".to_owned(), pct(100))]);
    assert_eq!(run(&s, "-50 %"), [("Set to -50%".to_owned(), pct(-50))]);
    s.character_spacing_unit = CharacterSpacingUnit::Percent;
    assert_eq!(run(&s, "3"), [("Set to 3%".to_owned(), pct(3))]);
    s.character_spacing_unit = CharacterSpacingUnit::Pixels;
    assert_eq!(run(&s, "3"), [("Set to 3 px".to_owned(), px(3))]);
    for bad in ["21 px", "101%", "2.5 px", "3 em", "NaN", "1e0", "21"] {
        assert!(run(&s, bad).is_empty(), "{bad}");
    }
    d.apply(&mut s, Some(&json!("2 px"))).unwrap();
    assert_eq!(d.rows(&Keymap::default(), &s)[0].tail.as_deref(), Some("2 px"));
    assert_eq!(d.placeholder(), "-5–20 px or -50–100%");
}

#[::core::prelude::v1::test]
fn minimized_float_corner_offers_four_ordered_choices() {
    let id = "client.setting.interface.panes.minimized_float_corner";
    let decl = find(id).unwrap();
    assert_eq!(crate::commands::by_shortcut(id).unwrap().scope, Scope::App);
    assert!(decl.asks());
    assert_eq!(decl.step_name(), "Move Minimized Floating Windows");
    assert_eq!(
        decl.schema(),
        json!({
            "type": "object",
            "properties": {"value": {"type": "string", "enum": ["top_left", "top_right", "bottom_left", "bottom_right"]}},
            "additionalProperties": false,
        })
    );

    let s = Settings::default();
    let mut rows = decl.rows(&Keymap::default(), &s);
    assert_eq!(rows.len(), 1);
    let row = rows.pop().unwrap();
    assert_eq!(row.title, "Move Minimized Floating Windows");
    assert_eq!(row.tail.as_deref(), Some("Bottom Right"));
    assert!(row.keys.is_none());
    assert_eq!(row.action, Action::Run(Command::Setting(id, None)));

    let choices = decl.values(&s);
    let expected = [
        ("Top Left", "top_left"),
        ("Top Right", "top_right"),
        ("Bottom Left", "bottom_left"),
        ("Bottom Right", "bottom_right"),
    ];
    assert_eq!(choices.len(), expected.len());
    for (choice, (label, token)) in choices.iter().zip(expected) {
        assert_eq!(choice.title, label);
        assert_eq!(choice.current, token == "bottom_right");
        assert_eq!(choice.action, Action::Run(Command::Setting(id, Some(json!(token)))));
    }
    let mut changed = s;
    decl.apply(&mut changed, Some(&json!("top_left"))).unwrap();
    assert_eq!(decl.rows(&Keymap::default(), &changed)[0].tail.as_deref(), Some("Top Left"));
}

/// A number with common values lists them above what is typed, the one
/// in use ticked.
#[::core::prelude::v1::test]
fn a_number_with_presets_lists_them_and_ticks_the_one_in_use() {
    let volume = find("client.setting.notifications.activity.sound_volume").unwrap();
    let rows =
        |s: &Settings| -> Vec<(String, bool)> { volume.values(s).into_iter().map(|i| (i.title, i.current)).collect() };
    assert_eq!(
        rows(&Settings { sound_volume: 50, ..Settings::default() }),
        [
            ("12%".to_owned(), false),
            ("18%".to_owned(), false),
            ("25%".to_owned(), false),
            ("35%".to_owned(), false),
            ("50%".to_owned(), true),
            ("71%".to_owned(), false),
            ("100%".to_owned(), false),
            ("141%".to_owned(), false),
            ("200%".to_owned(), false),
            ("Reset to Default".to_owned(), false),
        ]
    );
    // A value that isn't a preset ticks none of them.
    assert_eq!(rows(&Settings::default()).iter().filter(|(_, ticked)| *ticked).count(), 0);
    assert_eq!(volume.placeholder(), "Preset or 0%–200%…");
    assert_eq!(volume.schema()["properties"]["value"]["type"], "number");

    // Each row sets the number its label names.
    let set = |v: i64| Action::Run(Command::Setting(volume.name, Some(json!(v))));
    let picked = volume.values(&Settings::default()).remove(2);
    assert_eq!((picked.title.as_str(), picked.action), ("25%", set(25)));
    let loud = volume.values(&Settings::default()).remove(8);
    assert_eq!((loud.title.as_str(), loud.action), ("200%", set(200)));

    // Typing a number keeps the presets above it, so either can be run.
    let typed: Vec<(String, Action)> = volume.typed("150").unwrap().into_iter().map(|i| (i.title, i.action)).collect();
    assert_eq!(typed.len(), 10);
    assert_eq!(typed[0].0, "12%");
    assert_eq!(typed[9], ("Set to 150%".to_owned(), set(150)));
    // Past the Mac's ceiling is not a value this setting takes.
    assert!(volume.typed("201").unwrap().is_empty());
}

/// Tab Icon Count offers every value it takes, so its step reads as a
/// list of them.
#[::core::prelude::v1::test]
fn tab_icon_count_is_a_list_of_every_count() {
    let icons = find("client.setting.interface.tabs.count").unwrap();
    let s = Settings { show_tab_icons: 3, ..Settings::default() };
    let rows: Vec<(String, bool)> = icons.values(&s).into_iter().map(|i| (i.title, i.current)).collect();
    assert_eq!(
        rows,
        [
            ("0".to_owned(), false),
            ("1".to_owned(), false),
            ("2".to_owned(), false),
            ("3".to_owned(), true),
            ("4".to_owned(), false),
            ("5".to_owned(), false),
            ("Reset to Default".to_owned(), false),
        ]
    );
    assert_eq!(icons.placeholder(), "Select Tab Icon Count…");
    // Typing still sets a count the list already offers.
    let typed = icons.typed("2").unwrap();
    assert_eq!(typed.last().map(|i| i.title.as_str()), Some("Set to 2"));
    assert_eq!(typed.last().map(|i| i.action.clone()), Some(Action::Run(Command::Setting(icons.name, Some(json!(2))))));
}

/// Cursor Blink Interval carries the Mac's presets; Off turns blinking
/// off rather than setting a zero interval, and a speed saved by the
/// Settings window still reads.
#[::core::prelude::v1::test]
fn the_blink_interval_offers_the_macs_presets() {
    let interval = find("client.setting.terminal.cursor.interval").unwrap();
    let rows = |s: &Settings| -> Vec<(String, Option<String>, bool)> {
        interval.values(s).into_iter().map(|i| (i.title, i.tail, i.current)).collect()
    };
    let normal = Settings { blink_speed: BlinkSpeed::Custom, blink_interval_ms: 500, ..Settings::default() };
    assert_eq!(
        rows(&normal)[..4],
        [
            ("Off".to_owned(), Some("0 ms".to_owned()), false),
            ("Fast".to_owned(), Some("250 ms".to_owned()), false),
            ("Normal".to_owned(), Some("500 ms".to_owned()), true),
            ("Slow".to_owned(), Some("750 ms".to_owned()), false),
        ]
    );
    assert_eq!(interval.rows(&Keymap::default(), &normal)[0].tail.as_deref(), Some("500 ms"));
    assert_eq!(interval.placeholder(), "Preset or 100 ms–2000 ms…");

    // Off names no interval at all, in the step and in its row.
    let off = Settings { blink_speed: BlinkSpeed::Off, ..Settings::default() };
    assert_eq!(rows(&off)[0], ("Off".to_owned(), Some("0 ms".to_owned()), true));
    assert_eq!(interval.state(&off), "0 ms");
    assert_eq!(interval.rows(&Keymap::default(), &off)[0].tail.as_deref(), Some("0 ms"));

    // A speed picked in Settings blinks at its own half period, not at
    // the interval field, which only applies at Custom. Fast's 300 ms is
    // no preset, so the step ticks nothing rather than a value it isn't
    // on.
    let fast = Settings { blink_speed: BlinkSpeed::Fast, ..Settings::default() };
    assert_eq!(rows(&fast).iter().filter(|(_, _, ticked)| *ticked).count(), 0);
    assert_eq!(interval.state(&fast), "300 ms");

    // Slow's 750 ms is its preset, so that one is ticked.
    let slow = Settings { blink_speed: BlinkSpeed::Slow, ..Settings::default() };
    let slow_rows = rows(&slow);
    let ticked: Vec<&str> =
        slow_rows.iter().filter(|(_, _, ticked)| *ticked).map(|(title, _, _)| title.as_str()).collect();
    assert_eq!(ticked, ["Slow"]);
    assert_eq!(interval.state(&slow), "750 ms");

    // The default speed is Normal, whose 530 ms half period is not one
    // of the presets (Normal's preset is 500 ms), so nothing is ticked.
    let default = Settings::default();
    assert_eq!(rows(&default).iter().filter(|(_, _, ticked)| *ticked).count(), 0);
    assert_eq!(interval.state(&default), "530 ms");

    // The presets set the interval, and Off runs the blink speed's own
    // action, which saved settings still read.
    let picks = interval.values(&normal);
    assert_eq!(picks[3].action, Action::Run(Command::Setting(interval.name, Some(json!(750)))));
    assert_eq!(
        interval.values(&off)[0].action,
        Action::Run(Command::Setting("client.setting.terminal.cursor.blink", Some(json!("off"))))
    );
}

/// A second step's placeholder names the choice or the range.
#[::core::prelude::v1::test]
fn a_step_placeholder_names_the_choice_or_the_range() {
    let cursor = find("client.setting.terminal.cursor.style").unwrap();
    assert_eq!(cursor.step_name(), "Cursor Style");
    assert_eq!(cursor.placeholder(), "Select Cursor Style…");
    let size = find("client.setting.terminal.typography.size").unwrap();
    assert_eq!(
        size.placeholder(),
        format!("{} pt–{} pt", FONT_SIZES.start(), FONT_SIZES.end()),
        "the range it takes, both ends with their unit"
    );
    let lines = find("client.setting.terminal.typography.line_height").unwrap();
    assert_eq!(lines.placeholder(), "-25%–100%");
    let padding = find("client.setting.interface.pane_padding.horizontal").unwrap();
    assert_eq!(padding.step_name(), "Horizontal Padding");
    assert_eq!(padding.placeholder(), format!("{} px–{} px", PADDING.start(), PADDING.end()));
    let socket = find("client.setting.remote_hosts.ssh.custom_path").unwrap();
    assert_eq!(socket.placeholder(), "Type a value…");
}

/// The fallback list is replaced whole. The Mac sends one comma-separated
/// string; an array is still taken for callers written against this branch.
#[::core::prelude::v1::test]
fn fallback_fonts_are_a_validated_ordered_list() {
    let d = find(FALLBACK_FONTS).unwrap();
    assert_eq!((d.title, d.field), ("Fallback Fonts", "font_fallbacks"));
    assert_eq!(d.schema()["properties"]["value"], json!({"type": "string"}));
    assert!(d.bindable_values().is_empty(), "the list has no fixed values to bind");
    assert_eq!(d.placeholder(), "Noto Sans Mono, Noto Color Emoji");

    let mut s = Settings::default();
    d.apply(&mut s, Some(&json!(" Noto Sans Mono , , Fira Code, Noto Sans Mono "))).unwrap();
    assert_eq!(s.font_fallbacks, ["Noto Sans Mono", "Fira Code"]);
    assert_eq!(d.state(&s), "Noto Sans Mono, Fira Code");
    let saved = Settings::parse(&s.to_json().to_string());
    assert_eq!(saved.font_fallbacks, s.font_fallbacks);

    // An array is still accepted, member by member.
    d.apply(&mut s, Some(&json!(["  Noto Sans Mono ", "Fira Code", "Noto Sans Mono", "Fira Code"]))).unwrap();
    assert_eq!(s.font_fallbacks, ["Noto Sans Mono", "Fira Code"]);
    // A comma inside an array member is part of that family; in a string
    // it separates two families.
    d.apply(&mut s, Some(&json!(["Foo, Bar"]))).unwrap();
    assert_eq!(s.font_fallbacks, ["Foo, Bar"]);
    d.apply(&mut s, Some(&json!("Foo, Bar"))).unwrap();
    assert_eq!(s.font_fallbacks, ["Foo", "Bar"]);
    // Neither installed nor known to this machine is required.
    d.apply(&mut s, Some(&json!("Not Installed Anywhere"))).unwrap();
    assert_eq!(s.font_fallbacks, ["Not Installed Anywhere"]);

    let previous = s.font_fallbacks.clone();
    for bad in [
        json!({"value": ["Noto Sans Mono"]}),
        json!(["Noto Sans Mono", 3]),
        json!(["Noto Sans Mono", "  "]),
        json!(["Noto Sans Mono", "Bad\nName"]),
        json!("Noto Sans Mono, Bad\nName"),
    ] {
        assert!(d.apply(&mut s, Some(&bad)).is_err(), "{bad}");
        assert_eq!(s.font_fallbacks, previous, "{bad} kept part of the list");
    }

    d.apply(&mut s, Some(&json!(""))).unwrap();
    assert!(s.font_fallbacks.is_empty());
    assert_eq!(d.state(&s), "Default");
    assert!(s.to_json().get("font_fallbacks").is_none(), "the default stays out of the file");
    d.apply(&mut s, Some(&json!([]))).unwrap();
    assert!(s.font_fallbacks.is_empty(), "an empty array still resets");
}

/// The fallback step edits in Settings, resets, or takes a typed list in
/// either the Mac's comma-separated form or a JSON array.
#[::core::prelude::v1::test]
fn the_fallback_step_edits_resets_or_takes_a_typed_list() {
    let d = find(FALLBACK_FONTS).unwrap();
    let rows = d.values(&Settings::default());
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].title, "Edit in Advanced Font Settings");
    assert_eq!(rows[0].action, Action::Run(Command::EditFallbackFonts));
    assert_eq!(rows[1].title, "Reset to Default");
    assert_eq!(rows[1].action, Action::Run(Command::Setting(FALLBACK_FONTS, Some(json!([])))));
    assert_eq!(rows[1].tail.as_deref(), Some("Default"));

    let wanted = Action::Run(Command::Setting(FALLBACK_FONTS, Some(json!("Noto Sans Mono, Noto Color Emoji"))));
    for query in [
        r#" [" Noto Sans Mono ", "Noto Color Emoji", "Noto Sans Mono"] "#,
        " Noto Sans Mono , Noto Color Emoji, Noto Sans Mono ",
        "Noto Sans Mono",
    ] {
        let typed = d.typed(query).unwrap();
        assert_eq!(typed.len(), 1, "{query}");
        assert_eq!(typed[0].title, "Use these fonts");
        if query == "Noto Sans Mono" {
            assert_eq!(typed[0].action, Action::Run(Command::Setting(FALLBACK_FONTS, Some(json!("Noto Sans Mono")))));
        } else {
            assert_eq!(typed[0].action, wanted);
        }
    }
    for bad in [r#"["one", 2]"#, r#"["one", ""]"#] {
        assert!(d.typed(bad).unwrap().is_empty(), "{bad}");
    }
}

/// SSH Agent is a choice over the socket path: System clears it, a named
/// preset is rechecked first, and Custom only opens its editor.
#[::core::prelude::v1::test]
fn ssh_agent_is_a_choice_over_the_socket_path() {
    let d = find(SSH_AGENT).unwrap();
    let socket = find(SSH_AGENT_SOCKET).unwrap();
    assert_eq!((d.title, d.field), ("SSH Agent", "ssh_agent_socket"));
    assert_eq!(d.field, socket.field);
    assert_eq!(d.schema()["properties"]["value"], json!({"type": "string", "enum": SSH_AGENT_KEYS}));
    for key in SSH_AGENT_KEYS {
        assert!(d.takes(&json!(key)), "{key}");
    }
    assert!(d.takes(&json!("secretive")), "the Mac's value is accepted and refused with a reason");
    assert!(!d.takes(&json!("")) && !d.takes(&json!(true)));
    assert_eq!(d.bindable_values(), SSH_AGENT_KEYS);

    let mut s = Settings { ssh_agent_socket: "/var/tmp/unlisted.sock".to_owned(), ..Settings::default() };
    assert_eq!(d.state(&s), "Custom");
    assert_eq!(agent_step(&json!("custom")), Some(AgentStep::Custom));
    assert_eq!(agent_step(&json!("1password")), Some(AgentStep::Named("1password")));
    assert_eq!(agent_step(&json!("secretive")), Some(AgentStep::MacOnly));
    assert_eq!(d.apply(&mut s, Some(&json!("secretive"))), Err("Secretive is only on the Mac".to_owned()));
    assert_eq!(s.ssh_agent_socket, "/var/tmp/unlisted.sock");
    assert!(d.apply(&mut s, Some(&json!("custom"))).is_err(), "Custom writes nothing by itself");
    assert_eq!(s.ssh_agent_socket, "/var/tmp/unlisted.sock");
    assert!(d.apply(&mut s, Some(&json!("1password"))).is_err(), "a named preset is checked first");
    assert_eq!(s.ssh_agent_socket, "/var/tmp/unlisted.sock");

    // The ordinary socket action still sets and clears the same field.
    socket.apply(&mut s, Some(&json!("/var/tmp/agent.sock"))).unwrap();
    assert_eq!(s.ssh_agent_socket, "/var/tmp/agent.sock");
    assert_eq!(d.state(&s), "Custom");
    d.apply(&mut s, Some(&json!("system"))).unwrap();
    assert!(s.ssh_agent_socket.is_empty());
    assert_eq!(d.state(&s), "System");

    let rows: Vec<(String, Action)> = d.values(&Settings::default()).into_iter().map(|i| (i.title, i.action)).collect();
    assert_eq!(
        rows.first(),
        Some(&("System".to_owned(), Action::Run(Command::Setting(SSH_AGENT, Some(json!("system"))))))
    );
    assert_eq!(
        rows.last(),
        Some(&("Custom".to_owned(), Action::Run(Command::Setting(SSH_AGENT, Some(json!("custom"))))))
    );
    assert!(!rows.iter().any(|(title, _)| title == "Secretive"), "Secretive is Mac-only");
    assert_eq!(d.placeholder(), "Select SSH Agent…");
}

/// A fallback change saves over an unrelated edit another window made in
/// the meantime, rather than restoring the old value.
#[::core::prelude::v1::test]
fn a_fallback_change_keeps_an_unrelated_edit_made_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::default();
    let mut mine = base.clone();
    find(FALLBACK_FONTS).unwrap().apply(&mut mine, Some(&json!(["Noto Sans Mono", "Fira Code"]))).unwrap();
    let mut other = base.clone();
    other.opacity = 0.8;
    other.save_to_path(&path).unwrap();
    let saved = mine.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(saved.font_fallbacks, ["Noto Sans Mono", "Fira Code"]);
    assert_eq!(saved.opacity, 0.8);
}

/// The argument's schema takes what `apply` takes.
#[::core::prelude::v1::test]
fn schemas_declare_the_value_each_takes() {
    let schema = |name: &str| find(name).unwrap().schema()["properties"]["value"].clone();
    assert_eq!(schema("client.setting.terminal.cursor.force"), json!({"type": "boolean"}));
    assert_eq!(schema("client.setting.terminal.titles.prefer_generated"), json!({"type": "boolean"}));
    assert_eq!(
        schema("client.setting.interface.panes.headers"),
        json!({"type": "string", "enum": ["always_show", "on_hover", "hidden", "always", "hover"]})
    );
    assert_eq!(
        schema("client.setting.terminal.typography.line_height"),
        json!({"description": NUMBER_VALUE_DESCRIPTION, "type": "number"})
    );
    assert_eq!(
        schema("client.setting.terminal.typography.size"),
        json!({"description": NUMBER_VALUE_DESCRIPTION, "type": "number"})
    );
    assert_eq!(
        schema("client.setting.terminal.advanced_fonts.character_spacing_px"),
        json!({"type": "integer", "minimum": -5, "maximum": 20})
    );
    assert_eq!(schema("client.setting.themes.dark.palette"), json!({"type": "string", "minLength": 1}));
    let weight = schema("client.setting.terminal.typography.weight");
    assert_eq!(weight["oneOf"][0], json!({"type": "integer", "minimum": 100, "maximum": 900}));
    let names: Vec<&str> = weight["oneOf"][1]["enum"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
    assert!(names.contains(&"700") && names.contains(&"bold") && names.contains(&"Extra Light"));
    for d in DECLS {
        let s = d.schema();
        if !d.has_steps() && !matches!(d.kind, Kind::Status { .. }) {
            assert_eq!(s["additionalProperties"], false, "{}", d.name);
        }
        if d.name == NEW_SESSION_DEFAULT_FOLDER_ACTION {
            assert_eq!(s["required"], json!(["value"]));
            continue;
        }
        assert!(s.get("required").is_none(), "{} runs without a value", d.name);
    }
}

#[::core::prelude::v1::test]
fn the_step_and_status_arguments_match_the_mac() {
    // Compare the interface, not the prose each client writes for it.
    fn without_descriptions(mut value: Value) -> Value {
        if let Some(properties) = value["properties"].as_object_mut() {
            for property in properties.values_mut() {
                property.as_object_mut().unwrap().remove("description");
            }
        }
        value
    }

    let mac: BTreeMap<String, Value> = serde_json::from_str(include_str!("../../tests/fixtures/mac-setting-args.json"))
        .expect("the step and status vectors");
    assert_eq!(mac.len(), 13);
    for (name, mut expected) in mac {
        let ours = find(&name).unwrap_or_else(|| panic!("{name} isn't declared")).schema();
        if name == "client.setting.interface.window.sidebar_text_size" {
            // Linux also accepts the keys used in its own settings file.
            assert_eq!(expected["properties"]["value"], json!({"type": "number"}));
            expected["properties"]["value"] = json!({
                "oneOf": [
                    {"enum": ["system", "small", "medium", "14", "large"], "type": "string"},
                    {"type": "number"},
                ]
            });
        }
        assert_eq!(without_descriptions(ours), expected, "{name}");
    }
}

/// Every stepped action moves by its Settings control's step and stops at
/// the same ends, and `reset` puts the setting back to its default.
#[::core::prelude::v1::test]
fn each_step_action_moves_by_the_settings_control_and_clamps() {
    let mut s = Settings::default();
    let size = find("client.setting.terminal.typography.size").unwrap();
    size.apply(&mut s, Some(&json!({"increase": 2}))).unwrap();
    assert_eq!(s.font_size, Some(16.0));
    size.apply(&mut s, Some(&json!({"decrease": 1}))).unwrap();
    assert_eq!(s.font_size, Some(15.0));
    size.apply(&mut s, Some(&json!({"increase": 100}))).unwrap();
    assert_eq!(s.font_size, Some(*FONT_SIZES.end()));
    size.apply(&mut s, Some(&json!({"decrease": 100}))).unwrap();
    assert_eq!(s.font_size, Some(*FONT_SIZES.start()));

    let lines = find("client.setting.terminal.typography.line_height").unwrap();
    lines.apply(&mut s, Some(&json!({"increase": 1}))).unwrap();
    assert_eq!(s.line_height_pct, 5);
    lines.apply(&mut s, Some(&json!({"decrease": 100}))).unwrap();
    assert_eq!(s.line_height_pct, *LINE_HEIGHT_PCT.start());

    let padding = find("client.setting.interface.pane_padding.horizontal").unwrap();
    padding.apply(&mut s, Some(&json!({"increase": 1}))).unwrap();
    assert_eq!(s.padding_x, 12);
    padding.apply(&mut s, Some(&json!({"increase": 100}))).unwrap();
    assert_eq!(s.padding_x, *PADDING.end());

    let opacity = find("client.setting.interface.active_panes.active_border_opacity").unwrap();
    opacity.apply(&mut s, Some(&json!({"decrease": 1}))).unwrap();
    assert_eq!(s.highlight_opacity, 90);
    opacity.apply(&mut s, Some(&json!({"reset": true}))).unwrap();
    assert_eq!(s.highlight_opacity, 100);

    let vertical = find("client.setting.interface.pane_padding.vertical").unwrap();
    vertical.apply(&mut s, Some(&json!({"increase": 1}))).unwrap();
    assert_eq!(s.padding_y, 8);
    vertical.apply(&mut s, Some(&json!({"reset": true}))).unwrap();
    assert_eq!(s.padding_y, 6);

    let volume = find("client.setting.notifications.activity.sound_volume").unwrap();
    volume.apply(&mut s, Some(&json!({"increase": 2}))).unwrap();
    assert_eq!(s.sound_volume, 100);

    let icons = find("client.setting.interface.tabs.count").unwrap();
    icons.apply(&mut s, Some(&json!({"increase": 2}))).unwrap();
    assert_eq!(s.show_tab_icons, TAB_ICON_LIMIT);
    icons.apply(&mut s, Some(&json!({"decrease": 100}))).unwrap();
    assert_eq!(s.show_tab_icons, 0);

    let blink = find("client.setting.terminal.cursor.interval").unwrap();
    blink.apply(&mut s, Some(&json!({"increase": 1}))).unwrap();
    assert_eq!((s.blink_interval_ms, s.blink_speed), (580, BlinkSpeed::Custom));
    blink.apply(&mut s, Some(&json!({"decrease": 100}))).unwrap();
    assert_eq!(s.blink_interval_ms, *BLINK_INTERVAL.start());

    let sidebar = find("client.setting.interface.window.sidebar_text_size").unwrap();
    use crate::settings::SidebarTextSize;
    for (args, expected) in [
        (json!({"increase": 1}), SidebarTextSize::Fourteen),
        (json!({"increase": 100}), SidebarTextSize::Large),
        (json!({"decrease": 1}), SidebarTextSize::Fourteen),
        (json!({"decrease": 100}), SidebarTextSize::System),
        (json!({"value": "medium"}), SidebarTextSize::Medium),
        (json!({"increase": 1}), SidebarTextSize::Fourteen),
        (json!({"reset": false}), SidebarTextSize::Fourteen),
        (json!({"reset": true}), SidebarTextSize::System),
    ] {
        sidebar.apply(&mut s, Some(&args)).unwrap();
        assert_eq!(s.sidebar_text_size, expected, "{args}");
    }
}

#[::core::prelude::v1::test]
fn reset_restores_every_step_actions_default() {
    for name in [
        "client.setting.notifications.activity.sound_volume",
        "client.setting.interface.tabs.count",
        "client.setting.interface.window.sidebar_text_size",
        "client.setting.interface.pane_padding.horizontal",
        "client.setting.interface.pane_padding.vertical",
        "client.setting.interface.active_panes.active_border_opacity",
        "client.setting.terminal.typography.size",
        "client.setting.terminal.typography.line_height",
        "client.setting.terminal.cursor.interval",
    ] {
        let d = find(name).unwrap_or_else(|| panic!("{name} isn't declared"));
        let mut s = Settings::default();
        d.apply(&mut s, Some(&json!({"decrease": 1}))).unwrap();
        d.apply(&mut s, Some(&json!({"reset": true}))).unwrap();
        assert_eq!(s, Settings::default(), "{name}");
    }
}

#[::core::prelude::v1::test]
fn a_non_stepped_number_refuses_an_argument_object() {
    let d = find("client.setting.terminal.advanced_fonts.character_spacing").unwrap();
    let mut s = Settings::default();
    for args in [json!({"reset": true}), json!({"increase": 1}), json!({"value": 2})] {
        assert!(d.apply(&mut s, Some(&args)).is_err(), "{args}");
    }
    assert_eq!(s, Settings::default());
}

#[::core::prelude::v1::test]
fn the_sidebar_text_size_takes_points_or_keys() {
    let d = find("client.setting.interface.window.sidebar_text_size").unwrap();
    let mut s = Settings::default();
    for (value, expected) in [
        (json!(13.0), crate::settings::SidebarTextSize::Medium),
        (json!(15.5), crate::settings::SidebarTextSize::Large),
        (json!(0.0), crate::settings::SidebarTextSize::Small),
        (json!("large"), crate::settings::SidebarTextSize::Large),
        (json!("small"), crate::settings::SidebarTextSize::Small),
        (json!("medium"), crate::settings::SidebarTextSize::Medium),
        (json!("system"), crate::settings::SidebarTextSize::System),
    ] {
        d.apply(&mut s, Some(&value)).unwrap();
        assert_eq!(s.sidebar_text_size, expected, "{value}");
    }
    let value = d.arguments(Some(&json!({"value": 14}))).unwrap();
    d.apply(&mut s, value.as_ref()).unwrap();
    assert_eq!(s.sidebar_text_size.logical_px(17.0), 14.0);
    assert!(d.takes(&json!(14)));
    assert!(d.takes(&json!("large")));
    assert!(!d.takes(&json!(true)));
    assert_eq!(
        d.arguments(Some(&json!({"value": 14}))).unwrap(),
        Some(json!(14)),
        "the command carries the number, which apply maps to the nearest size"
    );
}

#[::core::prelude::v1::test]
fn the_blink_interval_reset_row_restores_the_default_speed() {
    let d = find("client.setting.terminal.cursor.interval").unwrap();
    let mut s = Settings { blink_speed: BlinkSpeed::Custom, blink_interval_ms: 750, ..Settings::default() };
    let row = d.typed("").unwrap().into_iter().find(|i| i.title == "Reset to Default").unwrap();
    assert_eq!(row.action, Action::Run(Command::Setting(d.name, Some(json!({"reset": true})))));
    d.apply(&mut s, Some(&json!({"reset": true}))).unwrap();
    assert_eq!(s, Settings::default(), "both the interval and its speed return to the default");
}

#[::core::prelude::v1::test]
fn a_step_action_takes_exactly_one_of_its_four_arguments() {
    let size = find("client.setting.terminal.typography.size").unwrap();
    for args in [
        json!({"increase": 2}),
        json!({"decrease": 1}),
        json!({"reset": true}),
        json!({"reset": false}),
        json!({"value": 16}),
    ] {
        assert!(size.arguments(Some(&args)).is_ok(), "{args}");
    }
    for args in [
        json!({"increase": 2, "value": 16}),
        json!({"increase": 0}),
        json!({"decrease": -1}),
        json!({"increase": 1.5}),
        json!({"reset": "yes"}),
        json!({"jump": 1}),
    ] {
        assert!(size.arguments(Some(&args)).is_err(), "{args}");
    }
    assert_eq!(size.arguments(Some(&json!({}))).unwrap(), None);
    assert_eq!(size.arguments(Some(&json!({"increase": 2}))).unwrap(), Some(json!({"increase": 2})));
}

#[::core::prelude::v1::test]
fn a_status_action_sets_each_part_and_toggles_without_arguments() {
    let d = find("client.setting.notifications.activity.status_working").unwrap();
    assert!(!d.asks(), "no arguments toggles it, as the Mac's does");
    let mut s = Settings::default();
    d.apply(&mut s, None).unwrap();
    assert!(!s.working_rule.enabled);
    d.apply(&mut s, None).unwrap();
    assert!(s.working_rule.enabled);

    d.apply(&mut s, Some(&json!({"notifications": true, "tabs": false, "sound": true, "sound_name": "warning"})))
        .unwrap();
    assert!(s.working_rule.notifications);
    assert!(!s.working_rule.tabs);
    assert!(s.working_rule.play_sound);
    assert_eq!(s.working_rule.sound, SoundChoice::Warning);

    d.apply(&mut s, Some(&json!({"value": false}))).unwrap();
    assert!(!s.working_rule.enabled);

    let mut expected = s.clone();
    expected.working_rule.dock_badge = true;
    let badge = d.arguments(Some(&json!({"dock_badge": true}))).unwrap();
    d.apply(&mut s, badge.as_ref()).unwrap();
    assert_eq!(s, expected, "the badge argument changes only its leaf, even while the master is off");

    d.apply(&mut s, Some(&json!({"sound": false}))).unwrap();
    let mut expected = s.clone();
    expected.working_rule.enabled = true;
    d.apply(&mut s, Some(&json!({"value": true}))).unwrap();
    assert_eq!(s, expected, "enabling the rule does not turn on sound or change any other option");
    assert!(d.arguments(Some(&json!({"dock_badge": "true"}))).is_err());

    assert!(d.apply(&mut s, Some(&json!({"sound_name": "loading"}))).is_err());
    assert!(d.arguments(Some(&json!({"sound_name": "loading"}))).is_err());
    assert!(d.arguments(Some(&json!({"badge": true}))).is_err());
    assert_eq!(d.arguments(Some(&json!({}))).unwrap(), None);
    assert_eq!(d.state(&Settings::default()), "Tabs");
}
