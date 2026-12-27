use super::*;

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
fn quick_terminal_appearance_overrides_merge_and_reset_independently() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::parse(r#"{"color_scheme":"dark","pane_style":"compact","opacity":0.8}"#);
    base.save_changes_to_path(&Settings::default(), &path).unwrap();
    let quick = Settings {
        quick_terminal_style: Some(ColorScheme::Auto),
        quick_terminal_pane_style: Some(PaneStyle::Comfortable),
        quick_terminal_opacity: Some(1.0),
        ..base.clone()
    };
    let ordinary = Settings { color_scheme: ColorScheme::Light, opacity: 0.9, ..base.clone() };
    ordinary.save_changes_to_path(&base, &path).unwrap();
    let merged = quick.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(merged, Settings { color_scheme: ColorScheme::Light, opacity: 0.9, ..quick.clone() });
    let raw = raw_settings(&path);
    assert_eq!(raw["quick_terminal_style"], "auto");
    assert_eq!(raw["quick_terminal_pane_style"], "comfortable");
    assert_eq!(raw["quick_terminal_opacity"], 1.0);

    assert_eq!(base.save_changes_to_path(&quick, &path).unwrap(), ordinary);
    let raw = raw_settings(&path);
    for key in ["quick_terminal_style", "quick_terminal_pane_style", "quick_terminal_opacity"] {
        assert!(raw.get(key).is_none(), "{key} must be absent when inherited");
    }
}

#[test]
fn quick_terminal_appearance_uses_inheritance_for_unset_or_invalid_values() {
    for raw in [
        "{}",
        r#"{"quick_terminal_style":null,"quick_terminal_pane_style":null,"quick_terminal_opacity":null}"#,
        r#"{"quick_terminal_style":"unknown","quick_terminal_pane_style":false,"quick_terminal_opacity":"opaque"}"#,
    ] {
        assert_eq!(Settings::parse(raw), Settings::default());
    }
    assert_eq!(Settings::parse(r#"{"quick_terminal_opacity":0.1}"#).quick_terminal_opacity, Some(0.3));
    assert_eq!(Settings::parse(r#"{"quick_terminal_opacity":2}"#).quick_terminal_opacity, Some(1.0));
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
fn cursor_shader_is_sparse_and_independent_of_the_existing_trail_switch() {
    use crate::settings::CursorShader;

    for json in [r#"{"cursor_trail":true}"#, r#"{"cursor_trail":true,"cursor_shader":"unknown"}"#] {
        let s = Settings::parse(json);
        assert!(s.cursor_trail);
        assert_eq!(s.cursor_shader, CursorShader::Warp);
    }
    let mut raw = serde_json::Map::new();
    for shader in CursorShader::ALL.iter().rev() {
        let s = Settings { cursor_shader: *shader, ..Settings::default() };
        s.merge_scalar_settings(&mut raw);
        assert!(!raw.contains_key("cursor_trail"));
        assert_eq!(raw.contains_key("cursor_shader"), *shader != CursorShader::Warp);
        assert_eq!(Settings::parse(&json!(raw).to_string()), s);
    }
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
fn smooth_scrolling_defaults_on_and_merges_with_other_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::load_from_path(&path);
    assert!(base.smooth_scrolling);
    assert!(Settings::parse(r#"{"smooth_scrolling":"false"}"#).smooth_scrolling);

    let disabled = Settings { smooth_scrolling: false, ..base.clone() };
    disabled.save_changes_to_path(&base, &path).unwrap();
    assert_eq!(read_root_checked(&path).unwrap()["smooth_scrolling"], false);
    assert_eq!(Settings::load_from_path(&path), disabled);

    let stale = Settings { font_size: Some(14.0), ..base.clone() };
    let merged = stale.save_changes_to_path(&base, &path).unwrap();
    assert!(!merged.smooth_scrolling);
    assert_eq!(merged.font_size, Some(14.0));

    base.save_changes_to_path(&disabled, &path).unwrap();
    assert!(!read_root_checked(&path).unwrap().contains_key("smooth_scrolling"));
    let reloaded = Settings::load_from_path(&path);
    assert!(reloaded.smooth_scrolling);
    assert_eq!(reloaded.font_size, Some(14.0));
}

#[test]
fn touchpad_momentum_can_be_disabled_independently() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let base = Settings::parse(r#"{"smooth_scrolling":true}"#);
    assert!(base.scroll_momentum);
    let disabled = Settings { scroll_momentum: false, ..base.clone() };
    disabled.save_changes_to_path(&Settings::default(), &path).unwrap();
    assert_eq!(Settings::load_from_path(&path), disabled);
    base.save_changes_to_path(&disabled, &path).unwrap();
    assert!(!read_root_checked(&path).unwrap().contains_key("scroll_momentum"));
    assert_eq!(Settings::load_from_path(&path), base);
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
fn direct_panes_preserves_an_explicit_opt_out_and_never_coerces_invalid_values_to_true() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut base = Settings::default();
    assert_eq!(base.direct_panes, None);
    for enabled in [true, false] {
        let changed = Settings { direct_panes: Some(enabled), ..base.clone() };
        changed.save_changes_to_path(&base, &path).unwrap();
        base = Settings::load_from_path(&path);
        assert_eq!(base.direct_panes, Some(enabled));
        assert_eq!(crate::settings::direct_panes_enabled(base.direct_panes), enabled);
    }
    assert_eq!(Settings::parse(r#"{"direct_panes":"true"}"#).direct_panes, Some(false));
}

#[test]
fn changing_one_half_of_legacy_extended_undo_preserves_the_other() {
    use crate::settings::ClosePolicy;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for confirm_first in [true, false] {
        fs::write(&path, r#"{"close_policy":"extended"}"#).unwrap();
        let base = Settings::load_from_path(&path);
        assert_eq!((base.close_policy, base.longer_undo), (ClosePolicy::Never, true));
        let ask = Settings { close_policy: ClosePolicy::Always, ..base.clone() };
        let short = Settings { longer_undo: false, ..base.clone() };
        let (first, second) = if confirm_first { (ask, short) } else { (short, ask) };
        first.save_changes_to_path(&base, &path).unwrap();
        assert_eq!(Settings::load_from_path(&path), first);
        second.save_changes_to_path(&base, &path).unwrap();
        let saved = Settings::load_from_path(&path);
        assert_eq!((saved.close_policy, saved.longer_undo), (ClosePolicy::Always, false));
    }
}

#[test]
fn close_policy_defaults_and_round_trips_without_changing_other_settings() {
    use crate::settings::ClosePolicy;
    assert_eq!(Settings::default().close_policy, ClosePolicy::Never);
    assert_eq!(Settings::parse(r#"{"close_policy":"busy"}"#).close_policy, ClosePolicy::Automatic);
    for raw in ["{}", r#"{"close_policy":"unknown"}"#, r#"{"close_policy":false}"#] {
        assert_eq!(Settings::parse(raw).close_policy, ClosePolicy::Never);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, r#"{"future_flag":true}"#).unwrap();
    let base = Settings::load_from_path(&path);
    for policy in [ClosePolicy::Automatic, ClosePolicy::Always] {
        let changed = Settings { close_policy: policy, ..base.clone() };
        changed.save_changes_to_path(&base, &path).unwrap();
        assert_eq!(Settings::load_from_path(&path).close_policy, policy);
    }
    assert_eq!(raw_settings(&path)["future_flag"], true);
}
