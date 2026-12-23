use super::*;

#[test]
fn startup_command_round_trips_as_text_and_clear_removes_the_key() {
    let quoted = r#"/bin/sh -c 'printf "[%s]\n" "$1"' sh 'two words'"#;
    let root = json!({"startup_command": format!("  {quoted} \t"), "future_flag": true});
    let mut settings = Settings::parse_json(&root);
    assert_eq!(settings.startup_command, quoted);
    let mut map = root.as_object().unwrap().clone();
    settings.merge_scalar_settings(&mut map);
    assert_eq!(map["startup_command"], quoted);
    assert_eq!(Settings::parse_json(&Value::Object(map.clone())), settings);

    settings.startup_command.clear();
    settings.merge_scalar_settings(&mut map);
    assert!(!map.contains_key("startup_command"));
    assert_eq!(map["future_flag"], true);
}

#[test]
fn new_session_default_folder_round_trips_and_clear_removes_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"future_flag":true}"#).unwrap();
    let base = Settings::load_from_path(&path);
    let selected = Settings::parse_json(&json!({"new_session_default_folder": "  ~/Lab Projects \t"}));
    assert_eq!(selected.new_session_default_folder, "~/Lab Projects");
    let saved = selected.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(saved, selected);
    assert_eq!(Settings::load_from_path(&path), selected);
    assert_eq!(read_root_checked(&path).unwrap()["new_session_default_folder"], "~/Lab Projects");

    base.save_changes_to_path(&selected, &path).unwrap();
    let root = read_root_checked(&path).unwrap();
    assert!(!root.contains_key("new_session_default_folder"));
    assert_eq!(root["future_flag"], true);
}

#[test]
fn saving_the_startup_command_replaces_an_old_readable_file_with_a_private_one() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, "{}").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    let settings = Settings { startup_command: "printf 'private argument'".into(), ..Settings::default() };
    settings.save_to_path(&path).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(Settings::load_from_path(&path).startup_command, settings.startup_command);
    assert!(path.with_extension("lock").is_file());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn unrelated_save_from_stale_settings_does_not_restore_a_cleared_command() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings { startup_command: "/bin/sh".into(), ..Settings::default() };
    base.save_to_path(&path).unwrap();
    let clear = Settings { startup_command: String::new(), ..base.clone() };
    clear.save_changes_to_path(&base, &path).unwrap();

    let cosmetic_edit = Settings { opacity: 0.9, ..base.clone() };
    let saved = cosmetic_edit.save_changes_to_path(&base, &path).unwrap();
    assert!(saved.startup_command.is_empty());
    assert_eq!(saved.opacity, 0.9);
    assert_eq!(Settings::load_from_path(&path), saved);
}

/// Two processes load the file, one turns links to apps off, and the
/// other then saves an unrelated change from its stale copy, which still
/// says Always Open. The stale copy must not turn them back on.
#[test]
fn a_stale_copy_never_restores_always_open() {
    let dir = std::env::temp_dir().join(format!("rex-settings-link-policy-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    fs::write(&path, r#"{"custom_schemes": "always_open"}"#).unwrap();

    let base_a = Settings::load_from_path(&path);
    let base_b = Settings::load_from_path(&path);
    assert_eq!(base_a.custom_schemes, CustomSchemes::AlwaysOpen);

    let b = Settings::update_committed_at_path(&path, |s| s.custom_schemes = CustomSchemes::NeverOpen).unwrap();
    assert_eq!(b.custom_schemes, CustomSchemes::NeverOpen);
    let _ = base_b;

    let mut a = base_a.clone();
    a.font_size = Some(15.0);
    let saved = a.save_changes_to_path(&base_a, &path).unwrap();
    assert_eq!(saved.custom_schemes, CustomSchemes::NeverOpen);
    assert_eq!(saved.font_size, Some(15.0));
    assert_eq!(Settings::load_from_path(&path).custom_schemes, CustomSchemes::NeverOpen);

    // Choosing a policy the stale copy already shows still writes it.
    let chosen = Settings::update_committed_at_path(&path, |s| s.custom_schemes = CustomSchemes::AlwaysOpen).unwrap();
    assert_eq!(chosen.custom_schemes, CustomSchemes::AlwaysOpen);
    assert_eq!(Settings::load_from_path(&path).font_size, Some(15.0));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn two_windows_changing_different_fields_keep_both() {
    let dir = std::env::temp_dir().join(format!("rex-settings-two-windows-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    fs::write(&path, r#"{"future_flag": "keep_me", "font_size": 13}"#).unwrap();

    let base_a = Settings::load_from_path(&path);
    let base_b = Settings::load_from_path(&path);
    let (mut a, mut b) = (base_a.clone(), base_b.clone());

    a.cursor_trail = !a.cursor_trail;
    a.prefer_generated = false;
    a.sidebar_width = 310.5;
    a.link_handling = LinkHandling::Off;
    let saved_a = a.save_changes_to_path(&base_a, &path).unwrap();
    assert_eq!(saved_a.cursor_trail, a.cursor_trail);
    assert_eq!(saved_a.sidebar_width, 310.5);

    // B never heard of A's change, and sets a field back to its default.
    b.opacity = 0.9;
    b.font_size = None;
    let saved_b = b.save_changes_to_path(&base_b, &path).unwrap();

    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["cursor_trail"], json!(a.cursor_trail), "A's change survives B's save");
    assert_eq!(raw["prefer_generated"], false);
    assert_eq!(raw["sidebar_width"], json!(310.5));
    assert_eq!(raw["opacity"], json!(0.9));
    assert!(raw.get("font_size").is_none(), "B's return to the default removes the key");
    assert_eq!(raw["future_flag"], "keep_me");
    assert_eq!(saved_b, Settings::load_from_path(&path));
    assert_eq!(saved_b.cursor_trail, a.cursor_trail);
    assert_eq!(saved_b.link_handling, LinkHandling::Off);

    // Saving with nothing changed leaves the file as it is.
    let before = fs::read_to_string(&path).unwrap();
    saved_b.save_changes_to_path(&saved_b, &path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stale_rule_edits_merge_across_and_within_statuses() {
    let dir = std::env::temp_dir().join(format!("rex-settings-rule-merge-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    fs::write(
        &path,
        r#"{"activity_rules":{"blocked":{"notifications":false,"future_leaf":7},"future_status":{"enabled":false}}}"#,
    )
    .unwrap();
    let base_a = Settings::load_from_path(&path);
    let base_b = Settings::load_from_path(&path);
    let (mut a, mut b) = (base_a.clone(), base_b.clone());

    a.dock_badge = false;
    a.blocked_rule.enabled = false;
    a.blocked_rule.dock_badge = false;
    a.save_changes_to_path(&base_a, &path).unwrap();
    b.blocked_rule.sound = SoundChoice::Chime;
    b.blocked_rule.notifications = true;
    b.done_rule.enabled = false;
    b.working_rule.dock_badge = true;
    b.opacity = 0.9;
    let disabled = b.save_changes_to_path(&base_b, &path).unwrap();
    assert!(!disabled.dock_badge, "a stale save keeps the global switch");
    assert!(!disabled.blocked_rule.enabled);
    assert!(!disabled.blocked_rule.dock_badge, "a stale save keeps the badge leaf in the same rule");
    assert!(disabled.working_rule.dock_badge);
    assert_eq!(disabled.blocked_rule.summary(), "Off");
    assert_eq!(disabled.blocked_rule.sound, SoundChoice::Chime);
    assert!(disabled.blocked_rule.notifications, "resetting a single leaf to its default takes effect");
    assert!(!disabled.done_rule.enabled);
    assert_eq!(disabled.opacity, 0.9);

    let mut restored = disabled.clone();
    restored.dock_badge = true;
    restored.blocked_rule.enabled = true;
    restored.blocked_rule.dock_badge = true;
    let saved = restored.save_changes_to_path(&disabled, &path).unwrap();
    assert_eq!(saved, restored);
    assert_eq!(saved.blocked_rule.summary(), "Tabs, Notifications, Dock Badge, Sound");
    assert_eq!(saved, Settings::load_from_path(&path));

    let mut reset = saved.clone();
    reset.blocked_rule = ActivityRule::default_for(ActivityKind::Blocked);
    reset.done_rule = ActivityRule::default_for(ActivityKind::Done);
    reset.working_rule.dock_badge = false;
    reset.save_changes_to_path(&saved, &path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(raw.get("dock_badge").is_none(), "restoring the default elides the global key");
    assert_eq!(
        raw["activity_rules"],
        json!({"blocked":{"future_leaf":7},"future_status":{"enabled":false}}),
        "default rules are elided without discarding unrecognized data"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn committed_sets_and_toggles_use_disk_instead_of_a_stale_snapshot() {
    let dir = std::env::temp_dir().join(format!("rex-settings-committed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let original = r#"{"activity_rules":{"blocked":{"notifications":false,"future_leaf":7}}}"#;
    fs::write(&path, original).unwrap();
    let stale = Settings::load_from_path(&path);
    let set_on = |s: &mut Settings| s.blocked_rule.enabled = true;

    let unchanged = Settings::update_committed_at_path(&path, set_on).unwrap();
    assert_eq!(unchanged, stale);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    let mut other = stale.clone();
    other.blocked_rule.enabled = false;
    let disabled = other.save_changes_to_path(&stale, &path).unwrap();
    // Setting On looks like a no-op to the stale window, but disk is Off.
    let restored = Settings::update_committed_at_path(&path, set_on).unwrap();
    assert!(restored.blocked_rule.enabled);
    assert_eq!(restored, Settings::load_from_path(&path));

    // A window still showing Off must toggle the committed On value to Off.
    let toggled = Settings::update_committed_at_path(&path, |s| {
        s.blocked_rule.enabled = !s.blocked_rule.enabled;
    })
    .unwrap();
    assert_eq!(toggled, disabled);
    assert_eq!(toggled, Settings::load_from_path(&path));
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["activity_rules"]["blocked"], json!({"enabled": false, "notifications": false, "future_leaf": 7}));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn changing_a_saved_sound_does_not_change_the_play_sound_switch() {
    let dir = std::env::temp_dir().join(format!("rex-settings-rule-sound-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    fs::write(&path, r#"{"activity_rules":{"blocked":{"sound":"none"}}}"#).unwrap();
    let base = Settings::load_from_path(&path);
    let mut edit = base.clone();
    edit.working_rule.sound = SoundChoice::Chime;
    edit.blocked_rule.sound = SoundChoice::Chime;
    let saved = edit.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(saved, edit);
    assert!(!saved.working_rule.play_sound, "a new sound choice doesn't opt in to playback");
    assert!(!saved.blocked_rule.play_sound, "keep the silence requested by the legacy sound value");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn save_from_either_side_preserves_other_sides_and_unknown_keys() {
    let dir = std::env::temp_dir().join(format!("rex-settings-unified-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");

    fs::write(&path, r#"{"future_flag": "keep_me"}"#).unwrap();

    let settings_base = Settings::load_from_path(&path);
    let main_base = Settings::load_from_path(&path);
    // Simulate Settings window editing its own fields and saving.
    let mut settings_win = settings_base.clone();
    settings_win.remote_hosts.push(RemoteHost {
        id: "home".to_owned(),
        name: "Home".to_owned(),
        address: "https://home.ts.net".to_owned(),
        icon: HostIcon::Cloud,
        paused: false,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: None,
    });
    settings_win.working_rule = ActivityRule {
        enabled: true,
        tabs: false,
        notifications: true,
        dock_badge: false,
        play_sound: true,
        sound: SoundChoice::Chime,
    };
    settings_win.shortcuts[0].custom_keys = Some(vec!["Alt+P".to_owned()]);
    settings_win.client_label = "Framework".to_owned();
    settings_win.color_scheme = ColorScheme::Dark;
    settings_win.web_origins.push("https://dev.example.com".to_owned());
    settings_win.save_changes_to_path(&settings_base, &path).unwrap();

    // The workspace hasn't heard about the Settings window's changes yet.
    let mut main_win = main_base.clone();
    main_win.opacity = 0.85;
    main_win.font_size = Some(16.0);
    main_win.toolbar_layout = ToolbarLayout::Left;
    main_win.pane_headers = HeaderMode::Hover;
    main_win.inactive_content_opacity = 100;
    main_win.inactive_surface_opacity = 80;
    main_win.theme_dark = Some("Dracula".to_owned());
    main_win.cursor_trail = true;
    let saved = main_win.save_changes_to_path(&main_base, &path).unwrap();

    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["future_flag"], "keep_me", "unknown keys must survive saves");
    assert_eq!(raw["color_scheme"], "dark");
    assert_eq!(raw["client_label"], "Framework");
    assert_eq!(raw["pane_headers"], "hover");
    assert_eq!(raw["inactive_content_opacity"], 100);
    assert_eq!(raw["inactive_surface_opacity"], 80);
    assert_eq!(raw["toolbar_layout"], "left");
    assert_eq!(raw["theme_dark"], "Dracula");
    assert_eq!(raw["cursor_trail"], true);

    let reloaded = Settings::load_from_path(&path);
    assert_eq!(reloaded, saved);
    assert_eq!(reloaded.remote_hosts.len(), 1);
    assert_eq!(reloaded.working_rule.sound, SoundChoice::Chime);
    assert_eq!(reloaded.shortcuts[0].custom_keys, Some(vec!["Alt+P".to_owned()]));
    assert_eq!(reloaded.web_origins, vec!["https://dev.example.com".to_owned()]);

    // Follow-up save from Settings window keeps all main-window keys + unknown keys.
    let mut settings_win2 = settings_win.clone();
    settings_win2.developer_mode = true;
    settings_win2.notification_position = NotificationPosition::TopRight;
    settings_win2.save_changes_to_path(&settings_win, &path).unwrap();

    let raw2: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw2["future_flag"], "keep_me");
    assert_eq!(raw2["toolbar_layout"], "left");
    assert_eq!(raw2["pane_headers"], "hover");
    assert_eq!(raw2["theme_dark"], "Dracula");
    assert_eq!(raw2["developer_mode"], true);
    assert_eq!(raw2["notification_position"], "top_right");

    let clean_path = dir.join("clean.json");
    let defaults = Settings::default();
    defaults.save_changes_to_path(&defaults, &clean_path).unwrap();
    assert_eq!(
        raw_settings(&clean_path),
        with_default_opacities(json!({"script_questions_version": 1, "remote_control_grants_version": 1}))
    );

    let _ = fs::remove_dir_all(&dir);
}
