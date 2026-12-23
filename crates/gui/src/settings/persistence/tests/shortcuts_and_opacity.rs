use super::*;

#[test]
fn legacy_pane_fade_migrates_to_opacities_on_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for (key, amount, content, surface) in [
        ("off", Some(30), 100, 100),
        ("surface", Some(30), 100, 70),
        ("content", Some(30), 70, 100),
        ("surface_content", Some(30), 70, 70),
        ("low", None, 85, 85),
        ("medium", None, 70, 70),
    ] {
        let mut legacy = json!({"pane_fade": key});
        if let Some(amount) = amount {
            legacy["pane_fade_amount"] = json!(amount);
        }
        fs::write(&path, legacy.to_string()).unwrap();
        let settings = Settings::load_from_path(&path);
        assert_eq!((settings.inactive_content_opacity, settings.inactive_surface_opacity), (content, surface));
        settings.save_changes_to_path(&settings, &path).unwrap();
        let saved = raw_settings(&path);
        assert_eq!(saved["inactive_content_opacity"], content);
        assert_eq!(saved["inactive_surface_opacity"], surface);
        assert_eq!(Settings::load_from_path(&path), settings);
    }
}

#[test]
fn resetting_one_opacity_during_migration_keeps_the_other_opacity_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"pane_fade":"off","pane_fade_amount":25}"#).unwrap();
    let base = Settings::load_from_path(&path);
    let edit = Settings { inactive_content_opacity: Settings::default().inactive_content_opacity, ..base.clone() };
    fs::write(&path, r#"{"pane_fade":"off","pane_fade_amount":25,"inactive_surface_opacity":55}"#).unwrap();
    let saved = edit.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(
        raw_settings(&path),
        json!({
            "pane_fade": "off", "pane_fade_amount": 25,
            "inactive_content_opacity": 70, "inactive_surface_opacity": 55,
        })
    );
    assert_eq!((saved.inactive_content_opacity, saved.inactive_surface_opacity), (70, 55));
    assert_eq!(Settings::load_from_path(&path), saved);
}

#[test]
fn migrated_opacities_leave_the_legacy_fade_for_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"pane_fade":"content","pane_fade_amount":45}"#).unwrap();
    let saved = Settings::update_committed_at_path(&path, |s| s.font_size = Some(24.0)).unwrap();
    assert_eq!((saved.inactive_content_opacity, saved.inactive_surface_opacity), (55, 100));
    assert_eq!(
        raw_settings(&path),
        json!({
            "pane_fade": "content", "pane_fade_amount": 45,
            "inactive_content_opacity": 55, "inactive_surface_opacity": 100, "font_size": 24.0,
        })
    );
}

#[test]
fn saving_a_shortcut_preserves_existing_opacity_and_fills_in_the_missing_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"pane_fade":"surface","pane_fade_amount":25,"inactive_content_opacity":110}"#).unwrap();
    let base = Settings::load_from_path(&path);
    assert_eq!((base.inactive_content_opacity, base.inactive_surface_opacity), (100, 75));
    let mut edited = base.clone();
    set_shortcut(&mut edited, "pane.float", Some(&["Alt+F"]));
    edited.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(
        raw_settings(&path),
        json!({
            "pane_fade": "surface", "pane_fade_amount": 25,
            "inactive_content_opacity": 110, "inactive_surface_opacity": 75,
            "shortcuts": {"pane.float": "Alt+F"},
        })
    );
}

/// One key is saved the way older builds read it, a string, so a file
/// this build writes with one key per action still loads in v0.1.4; a
/// list only appears for an action with several keys or none.
#[test]
fn a_shortcut_saves_one_key_as_a_string_and_several_as_a_list() {
    let dir = std::env::temp_dir().join(format!("rex-shortcut-keys-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");

    let mut s = Settings::default();
    let mut set = |id: &str, keys: Vec<&str>| {
        let entry = s.shortcuts.iter_mut().find(|e| e.id == id).unwrap();
        entry.custom_keys = Some(keys.into_iter().map(str::to_owned).collect());
    };
    set("pane.float", vec!["Alt+F"]);
    set("tab.next", vec!["Alt+N", "Alt+M"]);
    set("pane.close", vec![]);
    s.save_changes_to_path(&Settings::default(), &path).unwrap();

    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["shortcuts"]["pane.float"], json!("Alt+F"));
    assert_eq!(raw["shortcuts"]["tab.next"], json!(["Alt+N", "Alt+M"]));
    assert_eq!(raw["shortcuts"]["pane.close"], json!([]));

    assert_eq!(Settings::load_from_path(&path).shortcuts, s.shortcuts);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn editing_a_shortcut_preserves_unknown_and_unreadable_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut expected = json!({
        "shortcuts": {"future.action": {"v": 2}, "pane.close": false},
        "future_setting": 42,
    });
    fs::write(&path, expected.to_string()).unwrap();
    let base = Settings::load_from_path(&path);
    let mut edited = base.clone();
    set_shortcut(&mut edited, "pane.float", Some(&["Alt+F"]));
    edited.save_changes_to_path(&base, &path).unwrap();
    expected["shortcuts"]["pane.float"] = json!("Alt+F");
    assert_eq!(raw_settings(&path), with_default_opacities(expected));
    assert_eq!(shortcut_keys(&Settings::load_from_path(&path), "pane.float"), ["Alt+F"]);
}

#[test]
fn stale_shortcut_saves_merge_by_action_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::load_from_path(&path);
    let mut first = base.clone();
    let mut second = base.clone();
    set_shortcut(&mut first, "pane.float", Some(&["Alt+F"]));
    set_shortcut(&mut second, "tab.next", Some(&["Alt+N"]));
    first.save_changes_to_path(&base, &path).unwrap();
    let merged = second.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(
        raw_settings(&path),
        with_default_opacities(
            json!({"script_questions_version": 1, "remote_control_grants_version": 1, "shortcuts": {"pane.float": "Alt+F", "tab.next": "Alt+N"}})
        )
    );
    let reloaded = Settings::load_from_path(&path);
    assert_eq!(reloaded, merged);
    assert_eq!(shortcut_keys(&reloaded, "pane.float"), ["Alt+F"]);
    assert_eq!(shortcut_keys(&reloaded, "tab.next"), ["Alt+N"]);
}

#[test]
fn resetting_and_clearing_shortcuts_preserve_other_ids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let bold = "client.setting.terminal.typography.weight=bold";
    let weight = "client.setting.terminal.typography.weight=700";
    let thin = "client.setting.terminal.typography.weight=thin";
    fs::write(
        &path,
        json!({"shortcuts": {
            "future.action": {"v": 2}, "pane.float": "Alt+F", "tab.next": "Alt+N",
            (bold): "Alt+B", (weight): "Alt+7", (thin): "Alt+1",
        }})
        .to_string(),
    )
    .unwrap();
    let base = Settings::load_from_path(&path);
    let mut edited = base.clone();
    set_shortcut(&mut edited, "pane.float", None);
    set_shortcut(&mut edited, "tab.next", Some(&[]));
    set_shortcut(&mut edited, weight, None);
    let saved = edited.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(
        raw_settings(&path),
        with_default_opacities(json!({"shortcuts": {
            "future.action": {"v": 2}, "tab.next": [], (thin): "Alt+1",
        }}))
    );
    assert!(shortcut_keys(&saved, weight).is_empty());
    assert!(shortcut_keys(&saved, "tab.next").is_empty());
    assert_eq!(shortcut_keys(&saved, "client.setting.terminal.typography.weight=100"), ["Alt+1"]);
    assert_eq!(shortcut_keys(&saved, "pane.float"), shortcut_keys(&Settings::default(), "pane.float"));
}

#[test]
fn stale_shortcut_reset_preserves_a_new_id_and_same_id_edits_use_the_last_writer() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"shortcuts":{"pane.float":"Alt+F"}}"#).unwrap();
    let base = Settings::load_from_path(&path);
    let mut writer = base.clone();
    set_shortcut(&mut writer, "tab.next", Some(&["Alt+N"]));
    set_shortcut(&mut writer, "pane.float", Some(&["Alt+M"]));
    writer.save_changes_to_path(&base, &path).unwrap();

    let mut reset = base.clone();
    set_shortcut(&mut reset, "pane.float", None);
    let merged = reset.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(raw_settings(&path), with_default_opacities(json!({"shortcuts": {"tab.next": "Alt+N"}})));
    set_shortcut(&mut reset, "tab.next", None);
    reset.save_changes_to_path(&merged, &path).unwrap();
    assert_eq!(raw_settings(&path), with_default_opacities(json!({})));
}

#[test]
fn malformed_shortcuts_are_replaced_only_by_shortcut_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for malformed in [json!(null), json!(["Alt+F"])] {
        fs::write(&path, json!({"shortcuts": malformed}).to_string()).unwrap();
        let base = Settings::load_from_path(&path);
        let mut edited = base.clone();
        edited.font_size = Some(24.0);
        let base = edited.save_changes_to_path(&base, &path).unwrap();
        assert_eq!(raw_settings(&path), with_default_opacities(json!({"shortcuts": malformed, "font_size": 24.0})));
        set_shortcut(&mut edited, "pane.float", Some(&["Alt+F"]));
        edited.save_changes_to_path(&base, &path).unwrap();
        assert_eq!(
            raw_settings(&path),
            with_default_opacities(json!({"shortcuts": {"pane.float": "Alt+F"}, "font_size": 24.0}))
        );
    }
}
