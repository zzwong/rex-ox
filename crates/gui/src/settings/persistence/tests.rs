//! Regression tests for the settings file transactions and deltas that rex-gui uses to save edits.

use std::fs;

use super::*;
use crate::settings::tests::{OUT_OF_RANGE_CONTROLS, integer_controls};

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

fn set_shortcut(settings: &mut Settings, id: &str, keys: Option<&[&str]>) {
    let entry = settings.shortcuts.iter_mut().find(|entry| entry.id == id).unwrap();
    entry.custom_keys = keys.map(|keys| keys.iter().map(|key| (*key).to_owned()).collect());
}

fn shortcut_keys<'a>(settings: &'a Settings, id: &str) -> Vec<&'a str> {
    settings.shortcuts.iter().find(|entry| entry.id == id).unwrap().effective_keys()
}

fn raw_settings(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn with_default_opacities(mut settings: Value) -> Value {
    settings["inactive_content_opacity"] = json!(70);
    settings["inactive_surface_opacity"] = json!(70);
    settings
}

#[test]
fn refused_saved_hosts_load_without_rewriting_the_profile() {
    use rex_core::server::{AddressRefusal, address_refusal};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let contents = br#"{"remote_hosts":[
        {"id":"credentials","name":"Build","address":"https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid:8443"},
        {"id":"query","name":"Lab","address":"https://fixture.invalid?token=SYNTHETIC_QUERY"}
    ], "remote_control": true, "script_questions_version": 1, "remote_control_grants_version": 1}"#;
    fs::write(&path, contents).unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    assert!(!remote_control::migrate(&path, "/var/tmp/fixture.sock").unwrap());
    let loaded = Settings::load_from_path(&path);
    let refusals: Vec<_> = loaded.remote_hosts.iter().map(|row| address_refusal(&row.address)).collect();
    assert_eq!(refusals, [Some(AddressRefusal::Credentials), Some(AddressRefusal::Query)]);
    assert_eq!(fs::read(&path).unwrap(), contents);
}

#[test]
fn refused_saved_hosts_do_not_block_legacy_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let local = "/var/tmp/fixture.sock";
    let addresses = ["https://fixture.invalid:8443", "https://SYNTHETIC_USER@fixture.invalid"];
    let contents = json!({"remote_control": true, "remote_hosts": [
        {"id":"valid", "name":"Lab", "address": addresses[0]},
        {"id":"refused", "name":"Build", "address": addresses[1], "allow_script_questions": true, "extra": 42}
    ]});
    fs::write(&path, contents.to_string()).unwrap();

    Settings::migrate_script_questions(&path).unwrap();
    let script_migrated = Settings::load_from_path(&path);
    assert!(script_migrated.remote_hosts[0].allow_script_questions);
    assert!(!script_migrated.remote_hosts[1].allow_script_questions);
    assert!(remote_control::migrate(&path, local).unwrap());
    let loaded = Settings::load_from_path(&path);
    let local_grant = loaded.remote_control_host(local, None).unwrap();
    assert!(loaded.remote_control_granted(&local_grant));
    assert!(loaded.remote_control_host(local, Some(&loaded.remote_hosts[1])).is_none());
    let raw = raw_settings(&path);
    for (index, address) in addresses.into_iter().enumerate() {
        assert_eq!(raw["remote_hosts"][index]["address"], address);
        assert_eq!(loaded.remote_hosts[index].address, address);
    }
    assert_eq!(raw["remote_hosts"][1]["extra"], 42);

    let migrated = fs::read(&path).unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    assert!(!remote_control::migrate(&path, local).unwrap());
    assert_eq!(fs::read(&path).unwrap(), migrated);

    let valid = &loaded.remote_hosts[0];
    let edited = Settings::set_script_questions(&path, Some(valid), false).unwrap();
    assert!(!edited.remote_hosts[0].allow_script_questions);
    let remote_grant = edited.remote_control_host(local, Some(&edited.remote_hosts[0])).unwrap();
    assert!(
        Settings::set_remote_control_grant(&path, &remote_grant, true).unwrap().remote_control_granted(&remote_grant)
    );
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

#[test]
fn integer_controls_keep_fallbacks_legacy_weight_and_in_range_values() {
    let defaults = integer_controls(&Settings::default());
    for raw in [
        "{}",
        r#"{"font_weight":true,"line_height_pct":"20","character_spacing_pct":2.5,"character_spacing_px":null,"show_tab_icons":[]}"#,
        r#"{"font_weight":-1,"show_tab_icons":-1}"#,
    ] {
        assert_eq!(integer_controls(&Settings::parse(raw)), defaults);
    }
    assert_eq!(Settings::parse(r#"{"font_weight":"semi-bold"}"#).font_weight, 600);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let settings = Settings::parse(
        r#"{"font_weight":550,"line_height_pct":15,"character_spacing_pct":-15,"character_spacing_px":4,"show_tab_icons":4,"toolbar_layout":"left"}"#,
    );
    settings.save_changes_to_path(&Settings::default(), &path).unwrap();
    let loaded = Settings::load_from_path(&path);
    assert_eq!(integer_controls(&loaded), (550, 15, -15, 4, 4));
    assert_eq!(loaded.tab_icon_count(), VERTICAL_TAB_ICON_LIMIT);
}

#[test]
fn saving_an_unrelated_setting_does_not_rewrite_integer_controls() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, OUT_OF_RANGE_CONTROLS).unwrap();
    let base = Settings::load_from_path(&path);
    let edited = Settings { font_size: Some(24.0), ..base.clone() };
    edited.save_changes_to_path(&base, &path).unwrap();
    let raw: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let mut expected: Value = serde_json::from_str(OUT_OF_RANGE_CONTROLS).unwrap();
    expected["font_size"] = json!(24.0);
    assert_eq!(raw, with_default_opacities(expected));
}

#[test]
fn last_tab_closing_defaults_to_close_and_saves_only_the_edit() {
    use crate::settings::LastTabClosing::{CloseSession, KeepSession};

    assert_eq!(Settings::default().last_tab_closing, CloseSession);
    for raw in [
        "{}",
        r#"{"last_tab_closing":"close_session"}"#,
        r#"{"last_tab_closing":"unknown"}"#,
        r#"{"last_tab_closing":false}"#,
    ] {
        assert_eq!(Settings::parse(raw).last_tab_closing, CloseSession);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"future_flag":true}"#).unwrap();
    let base = Settings::load_from_path(&path);
    let keep = Settings { last_tab_closing: KeepSession, ..base.clone() };
    keep.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(raw_settings(&path)["last_tab_closing"], "keep_session");
    assert_eq!(Settings::load_from_path(&path).last_tab_closing, KeepSession);

    let font = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(font.save_changes_to_path(&base, &path).unwrap().last_tab_closing, KeepSession);
    let restored = base.save_changes_to_path(&keep, &path).unwrap();
    assert_eq!(restored.last_tab_closing, CloseSession);
    assert_eq!(restored.font_size, Some(24.0));
    assert_eq!(raw_settings(&path), with_default_opacities(json!({"future_flag": true, "font_size": 24.0})));
}

#[test]
fn new_quick_switcher_round_trips_separately_from_the_retired_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"quick_switcher":true}"#).unwrap();
    let base = Settings::load_from_path(&path);
    assert!(!base.new_quick_switcher);

    let enabled = Settings { new_quick_switcher: true, ..base.clone() };
    assert_eq!(enabled.save_changes_to_path(&base, &path).unwrap(), enabled);
    assert_eq!(Settings::load_from_path(&path), enabled);
    let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["quick_switcher"], true);
    assert_eq!(saved["new_quick_switcher"], true);

    assert_eq!(base.save_changes_to_path(&enabled, &path).unwrap(), base);
    assert_eq!(Settings::load_from_path(&path), base);
    let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["quick_switcher"], true);
    assert!(saved.get("new_quick_switcher").is_none());
}

#[test]
fn saving_the_corner_preserves_other_edits_and_removes_the_key_at_default() {
    let dir = std::env::temp_dir().join(format!("rex-settings-float-corner-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    fs::write(&path, r#"{"future_flag": true, "opacity": 0.85}"#).unwrap();

    let base = Settings::default();
    let chosen = Settings { minimized_float_corner: MinimizedFloatCorner::TopLeft, ..base.clone() };
    let saved = chosen.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(saved.minimized_float_corner, MinimizedFloatCorner::TopLeft);
    assert_eq!(saved.opacity, 0.85);

    let reset = base.save_changes_to_path(&chosen, &path).unwrap();
    assert_eq!(reset.minimized_float_corner, MinimizedFloatCorner::BottomRight);
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw, with_default_opacities(json!({"future_flag": true, "opacity": 0.85})));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn automatic_update_check_opt_out_persists_without_overwriting_other_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::default();
    fs::write(&path, r#"{"future_flag": true, "opacity": 0.85}"#).unwrap();

    let off = Settings { check_for_updates_automatically: false, ..base.clone() };
    let saved = off.save_changes_to_path(&base, &path).unwrap();
    assert!(!saved.check_for_updates_automatically);
    assert!(!Settings::load_from_path(&path).check_for_updates_automatically);
    assert_eq!(
        raw_settings(&path),
        with_default_opacities(
            json!({"check_for_updates_automatically": false, "download_updates_automatically": false, "install_updates_automatically": false, "future_flag": true, "opacity": 0.85})
        )
    );

    let reset =
        Settings { check_for_updates_automatically: true, download_updates_automatically: None, ..saved.clone() }
            .save_changes_to_path(&saved, &path)
            .unwrap();
    assert!(reset.check_for_updates_automatically);
    assert_eq!(raw_settings(&path), with_default_opacities(json!({"future_flag": true, "opacity": 0.85})));
}

#[test]
fn automatic_install_opt_out_wins_in_either_save_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::default();
    let opt_in = Settings { install_updates_automatically: true, ..base.clone() };
    for checks in [true, false] {
        let off = Settings {
            check_for_updates_automatically: checks,
            download_updates_automatically: Some(false),
            ..base.clone()
        };
        for (first, second) in [(&off, &opt_in), (&opt_in, &off)] {
            fs::write(&path, r#"{"future_flag":true}"#).unwrap();
            let saved = first.save_changes_to_path(&base, &path).unwrap();
            assert_eq!(saved.install_updates_automatically, first.install_updates_automatically);
            let merged = second.save_changes_to_path(&base, &path).unwrap();
            assert!(!merged.install_updates_automatically);
            let enabled = Settings { download_updates_automatically: Some(true), ..base.clone() };
            let saved = enabled.save_changes_to_path(&merged, &path).unwrap();
            assert_eq!(saved.download_updates_automatically, Some(true));
            assert!(!saved.install_updates_automatically);
            assert_eq!(raw_settings(&path)["future_flag"], true);
        }
    }
}

#[test]
fn older_download_writer_cannot_restore_install_consent() {
    for explicit in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        if explicit {
            fs::write(&path, r#"{"download_updates_automatically":true}"#).unwrap();
        }
        let base = Settings::load_from_path(&path);
        let opted_in = Settings { install_updates_automatically: true, ..base.clone() };
        let saved = opted_in.save_changes_to_path(&base, &path).unwrap();
        assert!(saved.install_updates_automatically);
        assert_eq!(saved.download_updates_automatically, base.download_updates_automatically);
        assert!(opted_in.save_changes_to_path(&base, &path).unwrap().install_updates_automatically);
        // The older writer preserves install_updates_automatically verbatim.
        for enabled in [false, true] {
            let mut root = raw_settings(&path);
            assert_eq!(root["install_updates_automatically"], true);
            root["download_updates_automatically"] = json!(enabled);
            fs::write(&path, root.to_string()).unwrap();
        }
        let returned = Settings::load_from_path(&path);
        assert_eq!(returned.download_updates_automatically, Some(true));
        assert!(!returned.install_updates_automatically);
        let again = Settings { install_updates_automatically: true, ..returned.clone() };
        let saved = again.save_changes_to_path(&returned, &path).unwrap();
        assert!(saved.install_updates_automatically);
        let off = returned.save_changes_to_path(&saved, &path).unwrap();
        assert_eq!(off.download_updates_automatically, Some(true));
        assert!(!off.install_updates_automatically);
        assert_eq!(raw_settings(&path)["download_updates_automatically"], true);
    }
}

#[test]
fn download_delta_merges_reset_and_parent_opt_out_under_the_same_lock() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::default();
    let opt_in = Settings { download_updates_automatically: Some(true), ..base.clone() };
    let opt_out = Settings { check_for_updates_automatically: false, ..base.clone() };
    fs::write(&path, r#"{"auto_download_updates":true,"client_label":"Lab Alpha"}"#).unwrap();
    let saved = opt_in.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(saved.download_updates_automatically, Some(true));
    let off = opt_out.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(off.download_updates_automatically, Some(false));
    let stale = opt_in.save_changes_to_path(&base, &path).unwrap();
    assert!(!stale.check_for_updates_automatically);
    assert_eq!(stale.download_updates_automatically, Some(false));
    let reset = Settings { check_for_updates_automatically: true, download_updates_automatically: None, ..off.clone() };
    let saved = reset.save_changes_to_path(&off, &path).unwrap();
    assert_eq!(saved.download_updates_automatically, None);
    assert_eq!(saved.client_label, "Lab Alpha");
    assert_eq!(raw_settings(&path)["auto_download_updates"], true);
}

#[test]
fn fresh_and_sparse_profiles_use_defaults_but_saved_values_win() {
    let fresh = Settings::default();
    let built_in = crate::themes::Choice::default();
    assert_eq!((built_in.light.as_str(), built_in.dark.as_str()), ("Paper", "Kiln"));
    for s in [fresh.clone(), Settings::parse("{}"), Settings::parse(r#"{"font_size": 15}"#)] {
        assert!(!s.highlight_active_pane && !s.cursor_trail && !s.copy_on_select);
        assert!(s.confirm_multiline_paste);
        assert!(s.autobalance_splits && s.ligatures && s.include_idle_processes);
        assert_eq!((s.highlight_opacity, s.padding_x, s.padding_y), (100, 10, 6));
        assert_eq!(s.highlight_animation, HighlightAnimation::Fade);
        assert_eq!((&s.theme_light, &s.theme_dark), (&fresh.theme_light, &fresh.theme_dark));
    }
    let overrides = Settings::parse(
        r#"{
            "highlight_active_pane": true, "highlight_opacity": 50, "highlight_animation": "off",
            "autobalance_splits": false, "padding_y": 8, "ligatures": false,
            "include_idle_processes": false, "cursor_trail": true, "copy_on_select": true,
            "confirm_multiline_paste": false
        }"#,
    );
    assert!(overrides.highlight_active_pane && overrides.cursor_trail && overrides.copy_on_select);
    assert!(!overrides.confirm_multiline_paste);
    assert!(!overrides.autobalance_splits && !overrides.ligatures && !overrides.include_idle_processes);
    assert_eq!((overrides.highlight_opacity, overrides.padding_y), (50, 8));
    assert_eq!(overrides.highlight_animation, HighlightAnimation::Off);
    let mut raw = serde_json::Map::new();
    overrides.merge_scalar_settings(&mut raw);
    assert_eq!(Settings::parse(&Value::Object(raw).to_string()), overrides);
}

#[test]
fn a_saved_move_highlight_loads_as_fade_and_saves_as_the_default() {
    assert_eq!(HighlightAnimation::from_legacy_key("move"), Some(HighlightAnimation::Fade));
    assert_eq!(HighlightAnimation::parse("move"), None);
    assert_eq!(HighlightAnimation::ALL, [HighlightAnimation::Fade, HighlightAnimation::Off]);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let legacy = r#"{"highlight_animation": "move", "future_setting": true}"#;
    fs::write(&path, legacy).unwrap();
    let base = Settings::load_from_path(&path);
    assert_eq!(base.highlight_animation, HighlightAnimation::Fade);
    let edited = Settings { highlight_opacity: 80, ..base.clone() };

    for save_changes in [false, true] {
        fs::write(&path, legacy).unwrap();
        if save_changes {
            edited.save_changes_to_path(&base, &path).unwrap();
        } else {
            Settings::update_committed_at_path(&path, |s| s.highlight_opacity = edited.highlight_opacity).unwrap();
        }
        let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["future_setting"], true);
        assert!(raw.get("highlight_animation").is_none(), "saved {raw}");
        assert_eq!(Settings::load_from_path(&path), edited);
    }

    fs::write(&path, r#"{"highlight_animation": "off"}"#).unwrap();
    let saved = edited.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(saved.highlight_animation, HighlightAnimation::Off);
    assert_eq!(saved.highlight_opacity, 80);
    assert_eq!(Settings::load_from_path(&path), saved);
}

#[test]
fn program_padding_round_trips_without_changing_the_retired_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"pane_fill": "never"}"#).unwrap();

    let mut base = Settings::load_from_path(&path);
    for (color, key, include_header) in [
        (PanePaddingColor::Off, Some(json!("off")), false),
        (PanePaddingColor::Always, Some(json!("always")), false),
        (PanePaddingColor::Automatic, None, true),
    ] {
        let edited =
            Settings { pane_padding_color: color, pane_padding_program_background: include_header, ..base.clone() };
        base = edited.save_changes_to_path(&base, &path).unwrap();
        assert_eq!(base, edited);
        assert_eq!(Settings::load_from_path(&path), edited);
        let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.get("pane_padding_color"), key.as_ref());
        assert_eq!(saved.get("pane_padding_program_background"), (!include_header).then_some(&Value::Bool(false)));
        assert_eq!(saved["pane_fill"], "never");
    }
}

#[test]
fn selection_sources_merge_independently_across_stale_writers() {
    use SelectionColorSource::{CellBackground, CellForeground, Theme};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let defaults = Settings::default();
    let foreground = Settings { selection_foreground: CellBackground, ..defaults.clone() };
    let background = Settings { selection_background: CellForeground, ..defaults.clone() };
    foreground.save_changes_to_path(&defaults, &path).unwrap();
    let saved = background.save_changes_to_path(&defaults, &path).unwrap();
    assert_eq!((saved.selection_foreground, saved.selection_background), (CellBackground, CellForeground));

    let saved = defaults.save_changes_to_path(&foreground, &path).unwrap();
    assert_eq!((saved.selection_foreground, saved.selection_background), (Theme, CellForeground));
    let raw: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(
        raw,
        with_default_opacities(json!({
            "script_questions_version": 1, "remote_control_grants_version": 1,
            "selection_background": "cell_foreground",
        }))
    );
}

#[test]
fn cycling_across_hosts_requires_an_explicit_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::load_from_path(&path);
    assert!(!base.cycle_visible_sessions);
    assert!(!Settings::parse(r#"{"cycle_visible_sessions":"true"}"#).cycle_visible_sessions);
    let enabled = Settings { cycle_visible_sessions: true, ..base.clone() };
    enabled.save_changes_to_path(&base, &path).unwrap();
    assert!(Settings::load_from_path(&path).cycle_visible_sessions);
    base.save_changes_to_path(&enabled, &path).unwrap();
    assert!(!read_root_checked(&path).unwrap().contains_key("cycle_visible_sessions"));
    assert!(!Settings::load_from_path(&path).cycle_visible_sessions);
}

#[test]
fn smooth_scrolling_defaults_off_and_merges_with_other_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::load_from_path(&path);
    assert!(!base.smooth_scrolling);
    assert!(!Settings::parse(r#"{"smooth_scrolling":"true"}"#).smooth_scrolling);

    let enabled = Settings { smooth_scrolling: true, ..base.clone() };
    enabled.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(read_root_checked(&path).unwrap()["smooth_scrolling"], true);
    assert_eq!(Settings::load_from_path(&path), enabled);

    let stale = Settings { font_size: Some(14.0), ..base.clone() };
    let merged = stale.save_changes_to_path(&base, &path).unwrap();
    assert!(merged.smooth_scrolling);
    assert_eq!(merged.font_size, Some(14.0));

    base.save_changes_to_path(&enabled, &path).unwrap();
    assert!(!read_root_checked(&path).unwrap().contains_key("smooth_scrolling"));
    let reloaded = Settings::load_from_path(&path);
    assert!(!reloaded.smooth_scrolling);
    assert_eq!(reloaded.font_size, Some(14.0));
}

#[test]
fn smooth_terminal_resizing_defaults_on_and_merges_with_other_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::load_from_path(&path);
    assert!(base.smooth_terminal_resizing);
    assert!(Settings::default().to_json().get("smooth_terminal_resizing").is_none());
    assert!(Settings::parse(r#"{"smooth_terminal_resizing":"false"}"#).smooth_terminal_resizing);

    let off = Settings { smooth_terminal_resizing: false, ..base.clone() };
    off.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(read_root_checked(&path).unwrap()["smooth_terminal_resizing"], false);
    assert_eq!(Settings::load_from_path(&path), off);

    let stale = Settings { font_size: Some(14.0), ..base.clone() };
    let merged = stale.save_changes_to_path(&base, &path).unwrap();
    assert!(!merged.smooth_terminal_resizing);
    assert_eq!(merged.font_size, Some(14.0));

    base.save_changes_to_path(&off, &path).unwrap();
    assert!(!read_root_checked(&path).unwrap().contains_key("smooth_terminal_resizing"));
    let reloaded = Settings::load_from_path(&path);
    assert!(reloaded.smooth_terminal_resizing);
    assert_eq!(reloaded.font_size, Some(14.0));
}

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

/// Runs a settings transaction that must succeed, waiting while a child forked
/// by another test in this process still holds the writer's lock.
///
/// A fork copies this process's descriptors, and the child keeps its copy of
/// `settings.lock` until it execs. If another thread forked while a save here
/// held the lock, that copy holds it after this test closed every descriptor it
/// took, so the transaction is refused with "try again" while there is no other
/// writer. A refused lock wrote nothing, so the attempt is safe to repeat.
fn save_past_inherited_lock<T>(mut save: impl FnMut() -> Result<T, String>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match save() {
            Ok(value) => return value,
            Err(err) if err.contains("try again") => {
                assert!(Instant::now() < deadline, "a forked child never released the settings lock: {err}");
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("{err}"),
        }
    }
}

#[test]
fn settings_writers_share_a_nonblocking_lock() {
    let dir = std::env::temp_dir().join(format!("rex-settings-lock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let lock_path = dir.join("settings.lock");
    let original = r#"{"activity_rules":{"error":{"enabled":false}},"future":7}"#;
    fs::write(&path, original).unwrap();
    let base = Settings::load_from_path(&path);
    let mut edit = base.clone();
    edit.error_rule.enabled = true;
    let save = || edit.save_changes_to_path(&base, &path);

    let lock = File::create_new(&lock_path).unwrap();
    lock.try_lock().unwrap();
    let start = Instant::now();
    let err = save().unwrap_err();
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(1), "lock contention took {elapsed:?}");
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(err.to_string(), "settings are being saved; try again");
    let err = Settings::update_committed_at_path(&path, |_| panic!("contending transaction ran")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    let err = Settings::update_remote_hosts(&path, |_| panic!("contending host writer ran")).unwrap_err();
    assert!(err.contains("try again"), "{err}");
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    drop(lock);
    save_past_inherited_lock(|| {
        Settings::update_committed_at_path(&path, |_| {
            assert_eq!(save().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        })
        .map_err(|err| err.to_string())
    });

    let host = RemoteHost {
        id: "studio".to_owned(),
        name: "Studio".to_owned(),
        address: "/lab/studio.sock".to_owned(),
        icon: HostIcon::Cloud,
        paused: false,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: None,
    };
    let saved = save_past_inherited_lock(|| {
        Settings::update_remote_hosts(&path, |hosts| {
            assert_eq!(save().unwrap_err().kind(), io::ErrorKind::WouldBlock);
            hosts.push(host.clone());
            Ok(())
        })
    });
    assert!(!saved.error_rule.enabled, "a host-only write must not touch activity policy");
    let merged = save_past_inherited_lock(|| save().map_err(|err| err.to_string()));
    assert!(merged.error_rule.enabled);
    assert_eq!(merged.remote_hosts, saved.remote_hosts, "the stale delta must keep the host added to disk");
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["future"], 7);
    assert!(raw.get("activity_rules").is_none(), "all default rules are omitted");
    assert!(lock_path.is_file(), "never unlink the inode shared by writers");
    fs::remove_dir_all(dir).unwrap();
}

/// A child process can hold the writer's lock for longer than the product waits,
/// so a save that must succeed waits for it instead of reporting contention.
/// Handing the descriptor to a child that outlives the writer holds the lock the
/// same way a fork does until the child execs, and for as long as the child runs.
#[test]
fn a_save_waits_out_a_lock_held_by_a_child_process() {
    use std::{
        os::fd::OwnedFd,
        process::{Command, Stdio},
    };

    let dir = std::env::temp_dir().join(format!("rex-settings-inherited-lock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    fs::write(&path, r#"{"activity_rules":{"error":{"enabled":false}}}"#).unwrap();
    let base = Settings::load_from_path(&path);
    let mut edit = base.clone();
    edit.error_rule.enabled = true;
    let save = || edit.save_changes_to_path(&base, &path);

    let lock = lock_settings(&path).unwrap();
    // The child keeps its copy of the descriptor, and the lock with it, until it exits.
    let mut child = Command::new("sleep").arg("1").stdin(Stdio::from(OwnedFd::from(lock))).spawn().unwrap();
    let err = save().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock, "the writer's lock died with its descriptor");
    let merged = save_past_inherited_lock(|| save().map_err(|err| err.to_string()));
    assert!(merged.error_rule.enabled);
    child.wait().unwrap();
    fs::remove_dir_all(dir).unwrap();
}

mod writer_fixture {
    use std::{
        io::{Read, Write},
        os::{
            fd::{AsFd, OwnedFd},
            unix::net::UnixStream,
        },
        path::Path,
        process::{Child, Command, Stdio},
        time::Duration,
    };

    const ROLE: &str = "REX_GUI_PERSISTENCE_TEST_WRITER";

    fn with_deadline(socket: UnixStream) -> UnixStream {
        let timeout = Some(Duration::from_secs(10));
        socket.set_read_timeout(timeout).unwrap();
        socket.set_write_timeout(timeout).unwrap();
        socket
    }

    pub(super) fn send(socket: &mut UnixStream, message: u8) {
        socket.write_all(&[message]).unwrap_or_else(|err| panic!("sending {}: {err}", char::from(message)));
    }

    pub(super) fn receive(socket: &mut UnixStream, expected: u8) {
        let mut message = [0];
        socket.read_exact(&mut message).unwrap_or_else(|err| panic!("waiting for {}: {err}", char::from(expected)));
        assert_eq!(char::from(message[0]), char::from(expected));
    }

    pub(super) fn worker() -> Option<(String, UnixStream)> {
        let role = std::env::var(ROLE).ok()?;
        // Stdin holds a bidirectional socket; libtest can still report through stdout/stderr.
        let fd = std::io::stdin().as_fd().try_clone_to_owned().unwrap();
        Some((role, with_deadline(UnixStream::from(fd))))
    }

    pub(super) struct Writer {
        child: Child,
        pub(super) socket: UnixStream,
    }

    impl Writer {
        pub(super) fn spawn(profile: &Path, test: &str, role: &str) -> Self {
            let (parent, worker) = UnixStream::pair().unwrap();
            let socket = with_deadline(parent);
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--test-threads=1", "--nocapture"])
                .env(ROLE, role)
                .env("XDG_CONFIG_HOME", profile)
                .stdin(Stdio::from(OwnedFd::from(worker)))
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            Self { child, socket }
        }

        pub(super) fn finish(mut self) {
            // The child keeps the original stdin FD open through exit. Bound the
            // wait for EOF before reaping, including if it stalls after its reply.
            assert_eq!(self.socket.read(&mut [0]).expect("waiting for writer to exit"), 0);
            assert!(self.child.wait().unwrap().success());
        }
    }

    impl Drop for Writer {
        fn drop(&mut self) {
            if !matches!(self.child.try_wait(), Ok(Some(_))) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}

fn pretty_settings(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap() + "\n"
}

#[test]
fn stale_settings_edits_merge_across_processes() {
    use writer_fixture::{Writer, receive, send};

    if let Some((role, mut socket)) = writer_fixture::worker() {
        let profile = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap());
        let path = profile.join("rex-gui/settings.json");
        let base = Settings::load_from_path_checked(&path).unwrap();
        let mut edited = base.clone();
        match role.as_str() {
            "A" => {
                edited.font_size = Some(24.0);
                set_shortcut(&mut edited, "pane.float", Some(&["Alt+A"]));
                set_shortcut(&mut edited, "tab.next", Some(&["Alt+N"]));
                edited.remote_hosts[0].name = "Studio renamed".into();
                edited.remote_hosts.remove(2);
            }
            "B" => {
                edited.opacity = 0.85;
                set_shortcut(&mut edited, "pane.float", Some(&["Alt+B"]));
                set_shortcut(&mut edited, "pane.close", Some(&["Alt+C"]));
                edited.remote_hosts[1].paused = true;
                edited.remote_hosts[2].name = "Stale rename".into();
            }
            _ => panic!("unknown writer role {role}"),
        }
        send(&mut socket, b'R');
        receive(&mut socket, b'W');
        let saved = edited.save_changes_to_path(&base, &path).unwrap();
        assert_eq!(Settings::load_from_path_checked(&path).unwrap(), saved);
        send(&mut socket, b'S');
        return;
    }

    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("rex-gui/settings.json");
    fs::create_dir(path.parent().unwrap()).unwrap();
    // Seed shortcut order and host identities so exact bytes do not depend on the registry or row tokens.
    let original = json!({
        "future": {"v": 7},
        "shortcuts": {"future.action": {"keys": []}, "pane.float": "Alt+1", "tab.next": "Alt+2", "pane.close": "Alt+3"},
        "remote_hosts": [
            {"id": "studio", "name": "Studio", "address": "studio.example.test", "script_questions_identity": "studio-row", "future": 2},
            {"id": "build", "name": "Build", "address": "build.example.test", "script_questions_identity": "build-row"},
            {"id": "spare", "name": "Spare", "address": "spare.example.test", "script_questions_identity": "spare-row"}
        ]
    });
    fs::write(&path, pretty_settings(&original)).unwrap();

    let test = "settings::persistence::tests::stale_settings_edits_merge_across_processes";
    let mut a = Writer::spawn(profile.path(), test, "A");
    let mut b = Writer::spawn(profile.path(), test, "B");
    receive(&mut a.socket, b'R');
    receive(&mut b.socket, b'R');
    send(&mut a.socket, b'W');
    receive(&mut a.socket, b'S');
    a.finish();

    let mut expected = original;
    expected["font_size"] = json!(24.0);
    expected["shortcuts"]["pane.float"] = json!("Alt+A");
    expected["shortcuts"]["tab.next"] = json!("Alt+N");
    expected["remote_hosts"][0]["name"] = json!("Studio renamed");
    expected["remote_hosts"].as_array_mut().unwrap().pop();
    let mut expected = with_default_opacities(expected);
    assert_eq!(fs::read_to_string(&path).unwrap(), pretty_settings(&expected), "after A committed");

    send(&mut b.socket, b'W');
    receive(&mut b.socket, b'S');
    b.finish();
    expected["opacity"] = json!(0.85);
    expected["shortcuts"]["pane.float"] = json!("Alt+B");
    expected["shortcuts"]["pane.close"] = json!("Alt+C");
    expected["remote_hosts"][1]["paused"] = json!(true);
    assert_eq!(fs::read_to_string(&path).unwrap(), pretty_settings(&expected), "after stale B committed");
}

#[test]
fn fifo_settings_do_not_block_load_or_merge() {
    use std::{
        io::Read as _,
        os::unix::fs::{FileTypeExt, MetadataExt, symlink},
    };

    use rustix::fs::{CWD, Mode, mkfifoat};
    use writer_fixture::{Writer, send};

    if let Some((role, mut socket)) = writer_fixture::worker() {
        let path = Settings::settings_path().unwrap();
        let base = Settings::default();
        let edit = Settings { font_size: Some(24.0), ..base.clone() };
        match role.as_str() {
            "load" => assert_eq!(Settings::load(), base),
            "checked load" => {
                assert_eq!(Settings::load_from_path_checked(&path).unwrap_err().kind(), io::ErrorKind::InvalidData)
            }
            "merge" => {
                assert_eq!(edit.save_changes_to_path(&base, &path).unwrap_err().kind(), io::ErrorKind::InvalidData)
            }
            "script questions migration" => {
                assert_eq!(Settings::migrate_script_questions(&path).unwrap_err().kind(), io::ErrorKind::InvalidData)
            }
            "remote control migration" => assert_eq!(
                remote_control::migrate(&path, "/lab/server.sock").unwrap_err().kind(),
                io::ErrorKind::InvalidData
            ),
            _ => panic!("unknown settings operation {role}"),
        }
        send(&mut socket, b'S');
        return;
    }

    let test = "settings::persistence::tests::fifo_settings_do_not_block_load_or_merge";
    // A blocking open in any path must time out even when there's no writer to release it.
    for linked in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join("rex-gui/settings.json");
        fs::create_dir(path.parent().unwrap()).unwrap();
        let fifo = if linked { path.with_extension("fifo") } else { path.clone() };
        mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
        if linked {
            symlink(fifo.file_name().unwrap(), &path).unwrap();
        }
        let entry = fs::symlink_metadata(&path).unwrap();
        let original = fs::metadata(&fifo).unwrap();
        for role in ["load", "checked load", "merge", "script questions migration", "remote control migration"] {
            let mut child = Writer::spawn(profile.path(), test, role);
            child.socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut message = [0];
            child
                .socket
                .read_exact(&mut message)
                .unwrap_or_else(|err| panic!("FIFO (symlink: {linked}), {role}: {err}"));
            assert_eq!(message, [b'S']);
            child.finish();
            assert_eq!(fs::symlink_metadata(&path).unwrap().ino(), entry.ino());
            let target = fs::metadata(&path).unwrap();
            assert!(target.file_type().is_fifo());
            assert_eq!((target.ino(), target.mode()), (original.ino(), original.mode()));
        }
    }
}

#[test]
fn settings_load_and_merge_through_a_symlink_to_a_regular_file() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let target = dir.path().join("target.json");
    let original = br#"{"font_size":17,"future":42}"#;
    fs::write(&target, original).unwrap();
    symlink("target.json", &path).unwrap();

    let base = Settings::load_from_path(&path);
    assert_eq!(base.font_size, Some(17.0));
    assert_eq!(Settings::load_from_path_checked(&path).unwrap(), base);
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap(), edit);
    assert_eq!(raw_settings(&path), with_default_opacities(json!({"font_size":24.0,"future":42})));
    assert_eq!(fs::read(target).unwrap(), original);
}

#[test]
fn settings_accept_the_size_limit_but_leave_a_larger_file_untouched() {
    use std::os::unix::fs::MetadataExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut original = br#"{"font_size":17}"#.to_vec();
    original.resize(MAX_SETTINGS_BYTES as usize, b' ');
    fs::write(&path, &original).unwrap();
    let loaded = Settings::load_from_path_checked(&path).unwrap();
    assert_eq!(loaded.font_size, Some(17.0));
    assert_eq!(Settings::load_from_path(&path), loaded);

    original.push(b' ');
    fs::write(&path, &original).unwrap();
    let meta = fs::metadata(&path).unwrap();
    let base = Settings::load_from_path(&path);
    assert_eq!(base, Settings::default());
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(Settings::load_from_path_checked(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap_err().kind(), io::ErrorKind::InvalidData);
    let after = fs::metadata(&path).unwrap();
    assert_eq!((after.ino(), after.mode()), (meta.ino(), meta.mode()));
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn migration_does_not_replace_readable_settings_with_an_oversize_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let compact_overhead = json!({"font_size": 17, "future": ""}).to_string().len();
    let future = "x".repeat(MAX_SETTINGS_BYTES as usize - compact_overhead);
    let original = json!({"font_size": 17, "future": future}).to_string();
    fs::write(&path, &original).unwrap();

    let err = Settings::migrate_script_questions(&path).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("exceeds the 1 MiB limit"));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(Settings::load_from_path_checked(&path).unwrap().font_size, Some(17.0));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "only the profile and lock remain");
}

#[test]
fn save_checks_the_size_of_the_pretty_json_including_the_final_newline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let saved_overhead = pretty_settings(&with_default_opacities(json!({"font_size": 24.0, "future": ""}))).len();
    let base = Settings { font_size: Some(17.0), ..Settings::default() };
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    for extra_byte in 0..=1 {
        let future = "x".repeat(MAX_SETTINGS_BYTES as usize - saved_overhead + extra_byte);
        let original = json!({"font_size": 17, "future": future}).to_string();
        fs::write(&path, &original).unwrap();
        assert_eq!(Settings::load_from_path_checked(&path).unwrap(), base);
        let result = edit.save_changes_to_path(&base, &path);
        if extra_byte == 0 {
            assert_eq!(result.unwrap(), edit);
            assert_eq!(fs::metadata(&path).unwrap().len(), MAX_SETTINGS_BYTES);
            assert_eq!(Settings::load_from_path_checked(&path).unwrap(), edit);
            assert_eq!(raw_settings(&path)["future"], future);
        } else {
            let err = result.expect_err("refuse a save one byte over the limit");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert!(err.to_string().contains("exceeds the 1 MiB limit"));
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
            assert_eq!(Settings::load_from_path_checked(&path).unwrap(), base);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "only the profile and lock remain");
    }
}

#[test]
fn a_dangling_settings_symlink_is_not_a_new_profile() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let target = Path::new("missing.json");
    symlink(target, &path).unwrap();

    assert!(!settings_missing(&path));
    let base = Settings::load_from_path(&path);
    assert_eq!(base, Settings::default());
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert!(edit.save_changes_to_path(&base, &path).is_err());
    assert_eq!(fs::read_link(&path).unwrap(), target);
    assert!(!dir.path().join(target).exists());
}

#[test]
fn checked_settings_distinguish_missing_malformed_and_unreadable_roots() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    assert!(read_existing_root_checked(&path).unwrap().is_none());
    let base = Settings::load_from_path_checked(&path).unwrap();
    assert_eq!(base, Settings::default());
    assert_eq!(Settings::load_from_path(&path), base);
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap(), edit);
    assert_eq!(Settings::load_from_path_checked(&path).unwrap(), edit);

    use io::ErrorKind::{InvalidData, Other};
    for (original, kind) in [(&b"{"[..], Other), (&b"[]"[..], Other), (&b"\xff"[..], InvalidData)] {
        fs::write(&path, original).unwrap();
        assert_eq!(Settings::load_from_path(&path), base);
        assert_eq!(Settings::load_from_path_checked(&path).unwrap_err().kind(), kind);
        assert_eq!(edit.save_changes_to_path(&base, &path).unwrap_err().kind(), kind);
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[test]
fn a_directory_in_place_of_settings_is_left_untouched() {
    use std::os::unix::fs::MetadataExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::create_dir(&path).unwrap();
    let sentinel = path.join("sentinel");
    fs::write(&sentinel, b"keep").unwrap();
    let meta = fs::metadata(&path).unwrap();
    let base = Settings::load_from_path(&path);
    assert_eq!(base, Settings::default());
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(Settings::load_from_path_checked(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap_err().kind(), io::ErrorKind::InvalidData);
    let after = fs::metadata(&path).unwrap();
    assert!(after.is_dir());
    assert_eq!((after.ino(), after.mode()), (meta.ino(), meta.mode()));
    assert_eq!(fs::read(sentinel).unwrap(), b"keep");
}

#[test]
fn unreadable_settings_are_left_untouched() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    if rustix::process::geteuid().is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let original = br#"{"font_size":17}"#;
    fs::write(&path, original).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let meta = fs::metadata(&path).unwrap();
    let base = Settings::load_from_path(&path);
    assert_eq!(base, Settings::default());
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    let after = fs::metadata(&path).unwrap();
    assert_eq!((after.ino(), after.mode()), (meta.ino(), meta.mode()));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn denied_lock_creation_and_denied_staging_keep_settings_bytes() {
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        eprintln!("skipping settings permission test: root bypasses directory mode bits");
        return;
    }

    struct RestoreMode<'a>(&'a File, fs::Permissions);
    impl Drop for RestoreMode<'_> {
        fn drop(&mut self) {
            let _ = self.0.set_permissions(self.1.clone());
        }
    }

    for has_lock in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = br#"{ "font_size": 13, "future": 7 }"#;
        fs::write(&path, original).unwrap();
        let lock = path.with_extension("lock");
        if has_lock {
            drop(File::create_new(&lock).unwrap());
        }
        let directory = File::open(dir.path()).unwrap();
        let _restore = RestoreMode(&directory, directory.metadata().unwrap().permissions());
        directory.set_permissions(fs::Permissions::from_mode(0o500)).unwrap();

        let mut edited = false;
        let err = Settings::update_committed_at_path(&path, |settings| {
            edited = true;
            settings.font_size = Some(24.0);
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(edited, has_lock, "only an existing lock allows the edit to reach staging");
        assert_eq!(lock.exists(), has_lock);
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1 + usize::from(has_lock));
    }
}

#[test]
fn unrelated_settings_edits_preserve_malformed_host_rows_but_host_edits_fail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut expected = json!({"remote_hosts": [
        {"id": "studio", "name": "Studio", "address": "studio.example.test", "future": true},
        {"id": "broken", "future": [7]}
    ]});
    fs::write(&path, pretty_settings(&expected)).unwrap();
    assert_eq!(Settings::load_from_path_checked(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);

    let base = Settings::load_from_path(&path);
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    let saved = edit.save_changes_to_path(&base, &path).unwrap();
    expected["font_size"] = json!(24.0);
    let expected = pretty_settings(&with_default_opacities(expected));
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);

    let mut edit = saved.clone();
    edit.remote_hosts[0].paused = true;
    let err = edit.save_changes_to_path(&saved, &path).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(err.to_string(), "remote_hosts row 2 is not a host");
    let err = Settings::update_remote_hosts(&path, |_| panic!("malformed host list accepted")).unwrap_err();
    assert_eq!(err, "Could not read settings: remote_hosts row 2 is not a host");
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
}

#[test]
fn failed_atomic_settings_replacement_keeps_destination_and_removes_staged_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::create_dir(&path).unwrap();
    let sentinel = path.join("sentinel");
    fs::write(&sentinel, b"keep these bytes").unwrap();
    let mut root = Map::from_iter([("font_size".into(), json!(24.0))]);

    // A writable parent allows staging; a regular file cannot replace a directory.
    let err = write_root(&path, &mut root).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::IsADirectory);
    assert!(path.is_dir());
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep these bytes");
    assert_eq!(fs::read_dir(path).unwrap().count(), 1);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no staged file remains");
}

#[test]
fn script_questions_migrate_old_rows_once_and_preserve_other_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut raw = json!({"opaque": [1, 2], "remote_hosts": [
        {"id":"local", "name":"Local", "address":"/lab/studio.sock", "future":42},
        {"id":"home", "name":"Shared", "address":"studio.example.test", "home_key":"/lab/home.sock", "paused":true},
        {"id":"denied", "name":"Denied", "address":"denied.example.test", "allow_script_questions":false},
        {"id":"invalid", "name":"Invalid flag", "address":"invalid.example.test", "allow_script_questions":"true"}
    ]});
    fs::write(&path, raw.to_string()).unwrap();
    assert!(Settings::load_from_path(&path).remote_hosts.iter().all(|h| !h.allow_script_questions));
    Settings::migrate_script_questions(&path).unwrap();
    let migrated = Value::Object(read_root_checked(&path).unwrap());
    raw[SCRIPT_QUESTIONS_VERSION] = json!(1);
    raw["remote_hosts"][0][SCRIPT_QUESTIONS_ENDPOINT] = json!("unix:///lab/studio.sock");
    raw["remote_hosts"][1][SCRIPT_QUESTIONS_ENDPOINT] = json!("https://studio.example.test");
    for (i, row) in raw["remote_hosts"].as_array_mut().unwrap().iter_mut().enumerate() {
        let identity = migrated["remote_hosts"][i][SCRIPT_QUESTIONS_IDENTITY].as_str().unwrap();
        assert!(!identity.is_empty());
        let row = row.as_object_mut().unwrap();
        row.remove(LEGACY_ALLOW_SCRIPT_QUESTIONS);
        row.insert(SCRIPT_QUESTIONS_IDENTITY.into(), json!(identity));
    }
    let mut raw = with_default_opacities(raw);
    assert_eq!(migrated, raw);

    raw["remote_hosts"].as_array_mut().unwrap().push(json!({
        "id":"later", "name":"Later", "address":"later.example.test"
    }));
    fs::write(&path, raw.to_string()).unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), raw.to_string());
    let restarted = Settings::load_from_path(&path);
    assert!(restarted.local_allow_script_questions);
    assert_eq!(
        restarted.remote_hosts.iter().map(|h| h.allow_script_questions).collect::<Vec<_>>(),
        [true, true, false, false, false]
    );
}

#[test]
fn script_questions_fresh_profile_stamps_first_write_and_new_hosts_start_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    Settings::migrate_script_questions(&path).unwrap();
    assert!(!path.exists());
    assert!(Settings::load_from_path(&path).local_allow_script_questions);

    let host = RemoteHost::from_json(&json!({
        "id":"new", "name":"New", "address":"new.example.test", "allow_script_questions":true
    }))
    .unwrap();
    let saved = Settings::update_remote_hosts(&path, |rows| {
        rows.push(host);
        Ok(())
    })
    .unwrap();
    assert!(!saved.remote_hosts[0].allow_script_questions);
    assert_eq!(read_root_checked(&path).unwrap()[SCRIPT_QUESTIONS_VERSION], 1);
    Settings::migrate_script_questions(&path).unwrap();
    assert_eq!(saved, Settings::load_from_path(&path));
}

#[test]
fn script_questions_toggle_changes_only_the_selected_permission() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
            &path,
            json!({"script_questions_version":1, "future":7, "remote_hosts": [
                {"id":"studio", "name":"Studio", "address":"studio.example.test", "future":2},
                {"id":"build", "name":"Build", "address":"build.example.test", "script_questions_endpoint":"https://build.example.test"}
            ]})
            .to_string(),
        )
        .unwrap();
    let mut expected = with_default_opacities(raw_settings(&path));
    let before = Settings::load_from_path(&path);
    let saved = Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), true).unwrap();
    expected["remote_hosts"][0][SCRIPT_QUESTIONS_ENDPOINT] = json!("https://studio.example.test");
    assert_eq!(Value::Object(read_root_checked(&path).unwrap()), expected);
    assert!(saved.remote_hosts[0].allow_script_questions);
    assert_eq!(saved.remote_hosts[1], before.remote_hosts[1]);

    assert!(!Settings::set_script_questions(&path, None, false).unwrap().local_allow_script_questions);
    expected[LOCAL_ALLOW_SCRIPT_QUESTIONS] = json!(false);
    assert_eq!(Value::Object(read_root_checked(&path).unwrap()), expected);
    assert!(!Settings::load_from_path(&path).local_allow_script_questions);
}

#[test]
fn script_questions_edits_preserve_consent_only_for_the_same_row_and_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
        &path,
        json!({"remote_hosts":[
            {"id":"studio", "name":"Studio", "address":"studio.example.test", "future":7},
            {"id":"build", "name":"Build", "address":"build.example.test"}
        ]})
        .to_string(),
    )
    .unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    let original = Settings::load_from_path(&path);
    let mut renamed = original.clone();
    assert!(renamed.edit_remote_host_locally(
        "studio",
        "Renamed".into(),
        "wss://STUDIO.example.test:443/".into(),
        HostIcon::Cloud
    ));
    assert_eq!(renamed.move_remote_host(0, 1), Some(1));
    let renamed = renamed.save_changes_to_path(&original, &path).unwrap();
    assert!(renamed.remote_hosts[1].allow_script_questions);
    assert_eq!(renamed.remote_hosts[1].name, "Renamed");
    assert_eq!(Value::Object(read_root_checked(&path).unwrap())["remote_hosts"][1]["future"], 7);

    let mut changed = renamed.clone();
    assert!(changed.edit_remote_host_locally(
        "studio",
        "Replacement".into(),
        "other.example.test".into(),
        HostIcon::Cloud
    ));
    let replaced = changed.save_changes_to_path(&renamed, &path).unwrap();
    assert!(!replaced.remote_hosts[1].allow_script_questions);
    assert!(Settings::set_script_questions(&path, Some(&renamed.remote_hosts[1]), true).is_err());
    let mut changed_back = replaced.clone();
    changed_back.remote_hosts[1].address.clone_from(&renamed.remote_hosts[1].address);
    let changed_back = changed_back.save_changes_to_path(&replaced, &path).unwrap();
    assert!(Settings::set_script_questions(&path, Some(&renamed.remote_hosts[1]), true).is_err());

    let mut removed = changed_back.clone();
    let host = removed.remote_hosts.remove(1);
    assert!(removed.save_changes_to_path(&changed_back, &path).unwrap().script_question_host(&host.address).is_none());
    assert!(Settings::set_script_questions(&path, Some(&host), true).is_err());
    let readded = Settings::update_remote_hosts(&path, |hosts| {
        hosts.push(host.clone());
        Ok(())
    })
    .unwrap();
    assert!(!readded.remote_hosts[1].allow_script_questions);
    assert!(Settings::set_script_questions(&path, Some(&host), true).is_err());
    assert!(Settings::set_script_questions(&path, Some(&readded.remote_hosts[1]), true).is_ok());
}

#[test]
fn script_questions_stale_settings_delta_does_not_restore_a_revoked_grant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
        &path,
        json!({"remote_hosts":[
            {"id":"studio", "name":"Studio", "address":"studio.example.test"}
        ]})
        .to_string(),
    )
    .unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    let before = Settings::load_from_path(&path);
    Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), false).unwrap();
    let mut edit = before.clone();
    edit.remote_hosts[0].name = "New label".into();
    let merged = edit.save_changes_to_path(&before, &path).unwrap();
    assert_eq!(merged.remote_hosts[0].name, "New label");
    assert!(!merged.remote_hosts[0].allow_script_questions);
    assert!(Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), true).is_err());
}

#[test]
fn script_questions_ambiguous_addresses_or_ids_do_not_grant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for (id, address) in [("studio", "other.example.test"), ("other", "wss://STUDIO.example.test:443/")] {
        let raw = json!({"script_questions_version":1, "remote_hosts":[
            {"id":"studio", "name":"Studio", "address":"studio.example.test", "script_questions_endpoint":"https://studio.example.test"},
            {"id":id, "name":"Other", "address":address, "home_key":"/lab/home.sock"}
        ]});
        fs::write(&path, raw.to_string()).unwrap();
        let before = Settings::load_from_path(&path);
        assert!(before.script_question_host("studio.example.test").is_none());
        assert!(before.remote_hosts.iter().all(|h| !h.allow_script_questions));
        assert!(Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw.to_string());
        let saved = Settings::update_remote_hosts(&path, |hosts| {
            hosts.pop();
            Ok(())
        })
        .unwrap();
        assert!(!saved.remote_hosts[0].allow_script_questions);
    }
}

#[test]
fn script_questions_lookup_keeps_unix_and_network_addresses_separate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
        &path,
        json!({"remote_hosts":[
            {"id":"net", "name":"Build", "address":"https://build"},
            {"id":"bare-unix", "name":"Relative", "address":"unix://build"},
            {"id":"dot-unix", "name":"Relative", "address":"./rex.sock"},
            {"id":"absolute", "name":"Absolute", "address":"/lab/rex.sock"}
        ]})
        .to_string(),
    )
    .unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    let settings = Settings::load_from_path(&path);
    assert!(settings.script_question_host("wss://BUILD:443/").unwrap().allow_script_questions);
    assert!(settings.script_question_host("unix:///lab/rex.sock").unwrap().allow_script_questions);
    for (index, address) in [(1, "unix://build"), (2, "./rex.sock")] {
        let host = &settings.remote_hosts[index];
        assert_eq!(host.address, address, "migration must not rewrite relative sockets");
        assert!(settings.script_question_host(address).is_none());
        assert!(!host.allow_script_questions);
        assert!(Settings::set_script_questions(&path, Some(host), true).is_err());
    }
}

#[test]
fn script_questions_grant_stays_with_the_endpoint_when_an_older_writer_moves_the_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
        &path,
        json!({"remote_hosts":[{"id":"studio", "name":"Studio", "address":"first.example.test"}]}).to_string(),
    )
    .unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    let before = Settings::load_from_path(&path);
    assert!(before.remote_hosts[0].allow_script_questions);
    let mut raw = Value::Object(read_root_checked(&path).unwrap());

    // The older host editor updates the address but preserves unknown row fields.
    raw["remote_hosts"][0]["address"] = json!("wss://FIRST.example.test:443/");
    fs::write(&path, raw.to_string()).unwrap();
    assert!(Settings::load_from_path(&path).remote_hosts[0].allow_script_questions);
    raw["remote_hosts"][0]["address"] = json!("second.example.test");
    fs::write(&path, raw.to_string()).unwrap();
    let replaced = Settings::load_from_path(&path);
    assert!(!replaced.script_question_host("second.example.test").unwrap().allow_script_questions);
    assert_eq!(replaced.remote_hosts[0].script_questions_identity, before.remote_hosts[0].script_questions_identity);
    assert!(Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), true).is_err());

    // A boolean alone gives no proof of which address was approved.
    raw["remote_hosts"][0].as_object_mut().unwrap().remove(SCRIPT_QUESTIONS_ENDPOINT);
    raw["remote_hosts"][0][LEGACY_ALLOW_SCRIPT_QUESTIONS] = json!(true);
    fs::write(&path, raw.to_string()).unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    assert!(!Settings::load_from_path(&path).remote_hosts[0].allow_script_questions);
}

#[test]
fn script_questions_failed_migration_or_save_does_not_grant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for invalid in ["[]", "{", r#"{"remote_hosts":[{"name":"Broken"}]}"#] {
        fs::write(&path, invalid).unwrap();
        assert!(Settings::migrate_script_questions(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    }
    let raw = json!({"remote_hosts":[
        {"id":"studio", "name":"Studio", "address":"studio.example.test"},
        {"id":"build", "name":"Build", "address":"build.example.test", "allow_script_questions":true}
    ]});
    fs::write(&path, raw.to_string()).unwrap();
    let lock = lock_settings(&path).unwrap();
    assert_eq!(Settings::migrate_script_questions(&path).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    let before = Settings::load_from_path(&path);
    assert!(before.remote_hosts.iter().all(|h| !h.allow_script_questions));
    assert!(Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), true).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), raw.to_string());
    drop(lock);

    let mut unrelated = before.clone();
    unrelated.font_family = Some("Fixture".into());
    let saved = unrelated.save_changes_to_path(&before, &path).unwrap();
    assert!(saved.remote_hosts.iter().all(|h| !h.allow_script_questions));
    assert!(!read_root_checked(&path).unwrap().contains_key(SCRIPT_QUESTIONS_VERSION));
}

#[test]
fn script_questions_migration_retry_does_not_grant_to_a_new_host() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, json!({"remote_hosts":[{"id":"old", "name":"Old", "address":"old.example.test"}]}).to_string())
        .unwrap();
    let lock = lock_settings(&path).unwrap();
    assert_eq!(Settings::migrate_script_questions(&path).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    drop(lock);

    let new = RemoteHost::from_json(&json!({"id":"new", "name":"New", "address":"new.example.test"})).unwrap();
    let added = Settings::update_remote_hosts(&path, |rows| {
        rows.push(new);
        Ok(())
    })
    .unwrap();
    assert!(added.remote_hosts[1].script_questions_identity.is_some());
    assert!(added.remote_hosts.iter().all(|h| !h.allow_script_questions));
    assert!(!read_root_checked(&path).unwrap().contains_key(SCRIPT_QUESTIONS_VERSION));

    Settings::migrate_script_questions(&path).unwrap();
    let restarted = Settings::load_from_path(&path);
    assert!(restarted.script_question_host("old.example.test").unwrap().allow_script_questions);
    assert!(!restarted.script_question_host("new.example.test").unwrap().allow_script_questions);
}

#[test]
fn a_host_another_writer_removed_stays_removed_even_if_this_one_edited_it() {
    let dir = std::env::temp_dir().join(format!("rex-settings-host-removed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let stored = json!({"remote_hosts": [
        {"id": "studio", "name": "Studio", "address": "https://studio.example.test", "icon": "cloud"}
    ]});
    fs::write(&path, stored.to_string()).unwrap();
    let base = Settings::load_from_path(&path);
    let mut edited = base.clone();
    edited.remote_hosts[0].paused = true;

    // Another window removed the host while this one had the list open.
    fs::write(&path, "{}").unwrap();
    let saved = edited.save_changes_to_path(&base, &path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(raw.get("remote_hosts").is_none(), "the edit must not put the host back: {raw}");
    assert!(saved.remote_hosts.is_empty());
    let _ = fs::remove_dir_all(&dir);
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

#[test]
fn trackpad_gestures_default_on_and_round_trip_when_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::load_from_path(&path);
    assert!(base.trackpad_gestures);
    assert!(Settings::parse(r#"{"trackpad_gestures":"false"}"#).trackpad_gestures);

    let disabled = Settings { trackpad_gestures: false, ..base.clone() };
    disabled.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(read_root_checked(&path).unwrap()["trackpad_gestures"], false);
    assert_eq!(Settings::load_from_path(&path), disabled);

    base.save_changes_to_path(&disabled, &path).unwrap();
    assert!(!read_root_checked(&path).unwrap().contains_key("trackpad_gestures"));
    assert_eq!(Settings::load_from_path(&path), base);
}

#[test]
fn sidebar_swipe_merges_with_independent_settings_and_elides_the_default() {
    use crate::settings::SidebarSwipeMode::{Off, OptionSwipe, Swipe};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for invalid in [json!({}), json!({"sidebar_swipe": false}), json!({"sidebar_swipe": "alt_swipe"})] {
        assert_eq!(Settings::parse(&invalid.to_string()).sidebar_swipe, Swipe);
    }
    fs::write(&path, json!({"future_key": "kept"}).to_string()).unwrap();
    let first = Settings::load_from_path(&path);
    let alt_swipe = Settings { sidebar_swipe: OptionSwipe, ..first.clone() };
    alt_swipe.save_changes_to_path(&first, &path).unwrap();
    let master_off = Settings { trackpad_gestures: false, ..first.clone() };
    master_off.save_changes_to_path(&first, &path).unwrap();
    let assigned = Settings::load_from_path(&path);
    assert_eq!(assigned.sidebar_swipe, OptionSwipe);
    assert!(!assigned.trackpad_gestures);
    let raw = read_root_checked(&path).unwrap();
    assert_eq!(raw["sidebar_swipe"], "option_swipe");
    assert_eq!(raw["future_key"], "kept");

    let off = Settings { sidebar_swipe: Off, ..assigned.clone() };
    off.save_changes_to_path(&assigned, &path).unwrap();
    assert_eq!(Settings::load_from_path(&path), off);
    let default = Settings { sidebar_swipe: Swipe, ..off.clone() };
    default.save_changes_to_path(&off, &path).unwrap();
    assert!(!read_root_checked(&path).unwrap().contains_key("sidebar_swipe"));
    assert_eq!(Settings::load_from_path(&path), default);
}

#[test]
fn tailscale_notifications_round_trip_and_omit_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let original = json!({"unrelated_key": "keep"});
    fs::write(&path, original.to_string()).unwrap();
    let base = Settings::load_from_path(&path);
    assert!(base.tailscale_sign_in_notifications);
    assert!(base.tailscale_device_approval_notifications);
    assert!(base.tailscale_failure_notifications);
    let off = Settings {
        tailscale_sign_in_notifications: false,
        tailscale_device_approval_notifications: false,
        tailscale_failure_notifications: false,
        ..base.clone()
    };
    off.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(Settings::load_from_path(&path), off);
    let read = || serde_json::from_str::<Value>(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        read(),
        with_default_opacities(json!({
            "unrelated_key": "keep",
            "tailscale_sign_in_notifications": false,
            "tailscale_device_approval_notifications": false,
            "tailscale_failure_notifications": false,
        }))
    );
    base.save_changes_to_path(&off, &path).unwrap();
    assert_eq!(read(), with_default_opacities(original));
    assert_eq!(Settings::load_from_path(&path), base);
}

#[test]
fn tint_with_theme_round_trips_and_omits_default() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"future_flag": "keep_me"}"#).unwrap();
    let base = Settings::load_from_path(&path);
    let off = Settings { tint_with_theme: false, ..base.clone() };
    off.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(Settings::load_from_path(&path), off);
    let read = || serde_json::from_str::<Value>(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(read(), with_default_opacities(json!({"tint_with_theme": false, "future_flag": "keep_me"})));

    base.save_changes_to_path(&off, &path).unwrap();
    assert_eq!(Settings::load_from_path(&path), base);
    assert_eq!(read(), with_default_opacities(json!({"future_flag": "keep_me"})));
}

#[test]
fn removed_keys_survive_a_save_untouched() {
    let dir = std::env::temp_dir().join(format!("rex-settings-removed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    fs::write(
        &path,
        r#"{
                "show_window_on_launch": false,
                "font_rendering": "subpixel",
                "cursor_shaders": true,
                "quick_switcher": false,
                "pane_fill": "never",
                "extended_palette_light": false,
                "extended_palette_dark": true,
                "tailscale_serve": true,
                "tailscale_limit_access": false,
                "tailscale_hostname": "devbox"
            }"#,
    )
    .unwrap();

    let base = Settings::load_from_path(&path);
    assert!(!base.extended_palette_enabled(false));
    assert!(base.extended_palette_enabled(true));
    let edit = Settings { link_handling: LinkHandling::Off, ..base.clone() };
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap(), edit);
    assert_eq!(Settings::load_from_path(&path), edit);

    let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    // An unrelated delta preserves both explicit values, even the default.
    assert_eq!(saved["extended_palette_light"], false);
    assert_eq!(saved["extended_palette_dark"], true);
    assert_eq!(saved["show_window_on_launch"], false);
    assert_eq!(saved["font_rendering"], "subpixel");
    assert_eq!(saved["cursor_shaders"], true);
    assert_eq!(saved["quick_switcher"], false);
    assert_eq!(saved["pane_fill"], "never");
    assert_eq!(saved["tailscale_serve"], true);
    assert_eq!(saved["tailscale_limit_access"], false);
    assert_eq!(saved["tailscale_hostname"], "devbox");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn close_policy_defaults_and_round_trips_without_changing_other_settings() {
    use crate::settings::ClosePolicy;
    assert_eq!(Settings::default().close_policy, ClosePolicy::Existing);
    for raw in ["{}", r#"{"close_policy":"unknown"}"#, r#"{"close_policy":false}"#] {
        assert_eq!(Settings::parse(raw).close_policy, ClosePolicy::Existing);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"future_flag":true}"#).unwrap();
    let base = Settings::load_from_path(&path);
    for policy in [ClosePolicy::Extended, ClosePolicy::Busy, ClosePolicy::Always] {
        let changed = Settings { close_policy: policy, ..base.clone() };
        changed.save_changes_to_path(&base, &path).unwrap();
        assert_eq!(Settings::load_from_path(&path).close_policy, policy);
    }
    assert_eq!(raw_settings(&path)["future_flag"], true);
}
