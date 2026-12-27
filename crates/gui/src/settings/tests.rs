//! Tests for the settings model, defaults, and schema used by the rest of rex-gui.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use serde_json::json;

use super::shortcuts::FONT_WEIGHT_SETTING;
use super::*;

/// A file an older build wrote has one string per action, and one it
/// cleared wrote an empty string.
#[test]
fn shortcuts_saved_as_one_key_still_load() {
    let s = Settings::parse(r#"{"shortcuts": {"pane.float": "Alt+F", "tab.next": ""}}"#);
    let keys = |id: &str| s.shortcuts.iter().find(|e| e.id == id).unwrap().effective_keys();
    assert_eq!(keys("pane.float"), ["Alt+F"]);
    assert!(keys("tab.next").is_empty(), "a cleared entry has no key");
    assert_eq!(keys("pane.close"), ["Ctrl+Shift+W"], "an action the file doesn't name keeps its defaults");
}

/// A named weight saved as a shortcut key becomes the numeric key that
/// replaced it, so the binding survives the move from a choice to a
/// number.
#[test]
fn a_saved_named_weight_shortcut_loads_as_its_number() {
    let s = Settings::parse(
        r#"{"shortcuts": {"client.setting.terminal.typography.weight=bold": "Ctrl+Shift+B", "client.setting.terminal.typography.weight=thin": ["Alt+1", "Alt+2"]}}"#,
    );
    let keys = |id: &str| s.shortcuts.iter().find(|e| e.id == id).unwrap().effective_keys();
    assert_eq!(keys("client.setting.terminal.typography.weight=700"), ["Ctrl+Shift+B"]);
    assert_eq!(keys("client.setting.terminal.typography.weight=100"), ["Alt+1", "Alt+2"]);
    let old: Vec<String> =
        TerminalFontWeight::ALL.iter().map(|weight| format!("{FONT_WEIGHT_SETTING}={}", weight.key())).collect();
    assert!(s.shortcuts.iter().all(|entry| !old.contains(&entry.id)), "the old named keys are gone");

    let saved = s.to_json();
    assert_eq!(saved["shortcuts"]["client.setting.terminal.typography.weight=700"], json!("Ctrl+Shift+B"));
    assert!(saved["shortcuts"].get("client.setting.terminal.typography.weight=bold").is_none());
}

/// Every name a weight action can take, and the number it means.
#[test]
fn weight_names_and_numbers_agree() {
    for weight in TerminalFontWeight::ALL {
        assert_eq!(TerminalFontWeight::parse_any(weight.key()), Some(*weight));
        assert_eq!(TerminalFontWeight::parse_any(weight.label()), Some(*weight));
        assert_eq!(TerminalFontWeight::parse_any(&weight.number().to_string()), Some(*weight));
    }
    assert_eq!(TerminalFontWeight::parse_any("Extra-Light"), Some(TerminalFontWeight::ExtraLight));
    assert_eq!(TerminalFontWeight::parse_any("Semi Bold"), Some(TerminalFontWeight::SemiBold));
    assert_eq!(TerminalFontWeight::parse_any("heavy"), None);
    assert_eq!(TerminalFontWeight::parse_any("350"), None);
}

/// The Mac's two-key rows and this build's agree on what a key list is.
#[test]
fn an_action_can_hold_several_default_keys() {
    let s = Settings::default();
    let keys = |id: &str| s.shortcuts.iter().find(|e| e.id == id).unwrap().effective_keys();
    assert_eq!(keys("tab.next"), ["Ctrl+PgDn", "Ctrl+Shift+]"]);
    assert_eq!(keys("view.zoom_in"), ["Ctrl+=", "Ctrl+Shift+="]);
    assert_eq!(keys("app.palette"), ["Ctrl+Shift+P"]);
}

/// Settings > Shortcuts uses the registry names without palette punctuation.
#[test]
fn shortcut_rows_use_plain_action_names() {
    for entry in default_shortcuts() {
        let row =
            crate::commands::by_shortcut(&entry.id).unwrap_or_else(|| panic!("{} binds no palette action", entry.id));
        assert_eq!(entry.label(), crate::commands::without_ellipsis(&row.title), "{}", entry.id);
    }
    let entries = default_shortcuts();
    let label = |id: &str| entries.iter().find(|e| e.id == id).unwrap().label().to_owned();
    assert_eq!(
        [
            "app.sessions",
            "app.themes",
            "tab.next",
            "tab.prev",
            "pane.split_right",
            "pane.split_down",
            "pane.float",
            "find.open",
            "view.zoom_in",
            "view.zoom_out",
            "view.zoom_reset",
            "view.copy_mode",
            "view.copy",
            "view.paste",
            "view.select_all",
        ]
        .map(label),
        [
            "Change Session",
            "Change Theme",
            "Show Next Tab",
            "Show Previous Tab",
            "Split Pane Right",
            "Split Pane Down",
            "Float Pane",
            "Find",
            "Increase Font Size",
            "Decrease Font Size",
            "Reset Font Size",
            "Enter Copy Mode",
            "Copy from Pane",
            "Paste into Pane",
            "Select All in Pane",
        ]
    );
    // The Mac has no row for the Leader Key, and this client's row keeps
    // its own name rather than borrowing one.
    assert_eq!(label("app.leader"), "Leader Key");
    assert_eq!(label("app.palette"), "Command Palette");
    assert_eq!(label("app.settings"), "Settings");
    assert_eq!(label("app.anything"), "Go to Anything");
    assert_eq!(label("pane.insert_file"), "Insert File");
}

fn prod_code(src: &str) -> String {
    let body = src.split("\n#[cfg(test)]").next().unwrap_or(src);
    let mut out = String::with_capacity(body.len());
    for line in body.lines() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn scan_ident(bytes: &[u8], start: usize) -> Option<(&str, usize)> {
    let mut end = start;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    (end > start).then(|| (std::str::from_utf8(&bytes[start..end]).unwrap_or_default(), end))
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// The names of the fields declared in `pub struct Settings`.
fn settings_struct_fields() -> BTreeSet<String> {
    let src = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/settings.rs")).unwrap();
    let start = src.find("pub struct Settings {").expect("Settings struct");
    let body = &src[start..start + src[start..].find("\n}").expect("struct end")];
    body.lines()
        .filter_map(|l| l.trim().strip_prefix("pub ")?.split_once(':').map(|(name, _)| name.trim().to_owned()))
        .collect()
}

fn extract_dot_fields(code: &str, needle: &str, out: &mut BTreeSet<String>) {
    let bytes = code.as_bytes();
    let mut from = 0;
    while let Some(rel) = code[from..].find(needle) {
        let pos = from + rel;
        from = pos + needle.len();
        let boundary = pos == 0 || !(bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_');
        if !boundary {
            continue;
        }
        let Some((field, mut after)) = scan_ident(bytes, from) else { continue };
        while after < bytes.len() && bytes[after].is_ascii_whitespace() {
            after += 1;
        }
        if bytes.get(after) == Some(&b'(') {
            continue;
        }
        out.insert(field.to_owned());
    }
}

#[test]
fn missing_and_bad_values_take_defaults() {
    let s = Settings::parse(r#"{"font_size": 99, "theme_dark": "", "cursor_trail": false}"#);
    assert_eq!(s.font_size, Some(64.0));
    assert_eq!(s.theme_dark, None);
    assert!(!s.cursor_trail);
    assert_eq!(s.opacity, 1.0);
    assert_eq!(Settings::parse("not json"), Settings::default());
    assert_eq!(Settings::parse(r#"{"opacity": 0.1}"#).opacity, 0.3);
    assert_eq!(Settings::parse(r#"{"opacity": 2}"#).opacity, 1.0);
    assert!(Settings::default().to_json().get("opacity").is_none());
}

#[test]
fn settings_round_trip() {
    let s = Settings {
        theme_dark: Some("Dracula".into()),
        font_size: Some(15.0),
        font_fallbacks: vec!["Inter".into(), "Noto Sans".into()],
        opacity: 0.8,
        ..Settings::default()
    };
    assert_eq!(s.to_json()["opacity"].as_f64().map(|o| o as f32), Some(0.8));
    assert_eq!(Settings::parse(&s.to_json().to_string()), s);
}

#[test]
fn opacity_serializes_as_a_clean_two_decimal_number() {
    let s = Settings { opacity: 0.8, ..Settings::default() };
    assert_eq!(s.to_json()["opacity"].as_f64(), Some(0.8));
    assert!(serde_json::to_string(&s.to_json()).unwrap().contains("\"opacity\":0.8"));

    let s = Settings { opacity: 0.876, ..Settings::default() };
    assert_eq!(s.to_json()["opacity"].as_f64(), Some(0.88));

    // A rounded 1.0 is the default, so it needs no field at all.
    let s = Settings { opacity: 0.999, ..Settings::default() };
    assert!(s.to_json().get("opacity").is_none());
    assert_eq!(Settings::parse(&s.to_json().to_string()).opacity, 1.0);
}

#[test]
fn toolbar_layout_defaults_above_and_round_trips() {
    assert_eq!(Settings::default().toolbar_layout, ToolbarLayout::Above);
    assert!(Settings::default().to_json().get("toolbar_layout").is_none());
    assert_eq!(Settings::parse(r#"{"toolbar_layout": "sideways"}"#).toolbar_layout, ToolbarLayout::Above);
    for (layout, key) in
        [(ToolbarLayout::Below, "below"), (ToolbarLayout::Left, "left"), (ToolbarLayout::Right, "right")]
    {
        let s = Settings { toolbar_layout: layout, ..Settings::default() };
        assert_eq!(s.to_json()["toolbar_layout"], key);
        assert_eq!(Settings::parse(&s.to_json().to_string()), s);
    }
}

#[test]
fn toggling_the_layout_switches_between_a_toolbar_row_and_a_sidebar() {
    use ToolbarLayout::{Above, Below, Left, Right};
    assert_eq!([Above, Below, Left, Right].map(ToolbarLayout::flipped), [Left, Left, Above, Above]);
    assert!(!Above.has_sidebar() && !Below.has_sidebar() && Left.has_sidebar() && Right.has_sidebar());
}

#[test]
fn sidebar_width_defaults_clamps_and_round_trips() {
    assert_eq!(Settings::default().sidebar_width, 232.0);
    assert!(Settings::default().to_json().get("sidebar_width").is_none());
    assert_eq!(Settings::parse(r#"{"sidebar_width":"wide"}"#).sidebar_width, 232.0);
    assert_eq!(Settings::parse(r#"{"sidebar_width":-50}"#).sidebar_width, 180.0);
    assert_eq!(Settings::parse(r#"{"sidebar_width":1000}"#).sidebar_width, 420.0);
    let s = Settings { sidebar_width: 301.5, ..Settings::default() };
    assert_eq!(Settings::parse(&s.to_json().to_string()), s);
}

#[test]
fn tab_numbers_require_an_explicit_opt_in() {
    for profile in ["{}", r#"{"show_tab_numbers":1}"#, r#"{"show_tab_numbers":false}"#] {
        let s = Settings::parse(profile);
        assert!(!s.show_tab_numbers);
        assert!(s.to_json().get("show_tab_numbers").is_none());
    }
    let s = Settings { show_tab_numbers: true, ..Settings::default() };
    assert_eq!(Settings::parse(&s.to_json().to_string()), s);
}

#[test]
fn tab_icon_count_caps_only_sidebar_layouts() {
    use ToolbarLayout::{Above, Below, Left, Right};
    for (layout, expected) in [
        (Above, [0, 1, 2, 3, 4, 5]),
        (Below, [0, 1, 2, 3, 4, 5]),
        (Left, [0, 1, 2, 3, 3, 3]),
        (Right, [0, 1, 2, 3, 3, 3]),
    ] {
        for (show_tab_icons, expected_count) in (0..=5).zip(expected) {
            let s = Settings { toolbar_layout: layout, show_tab_icons, ..Settings::default() };
            assert_eq!(s.tab_icon_count(), expected_count, "{layout:?} with {show_tab_icons} icons");
        }
    }
}

#[test]
fn sidebar_layout_keeps_the_saved_tab_icon_count() {
    for show_tab_icons in [4, 5] {
        let s = Settings { toolbar_layout: ToolbarLayout::Left, show_tab_icons, ..Settings::default() };
        assert_eq!(s.tab_icon_count(), 3);
        let saved = s.to_json();
        assert_eq!(saved["show_tab_icons"], show_tab_icons);
        let mut restored = Settings::parse(&saved.to_string());
        restored.toolbar_layout = ToolbarLayout::Above;
        assert_eq!(restored.tab_icon_count(), show_tab_icons);
    }
}

pub(in crate::settings) fn integer_controls(settings: &Settings) -> (u16, i16, i16, i16, u8) {
    (
        settings.font_weight,
        settings.line_height_pct,
        settings.character_spacing_pct,
        settings.character_spacing_px,
        settings.show_tab_icons,
    )
}

pub(in crate::settings) const OUT_OF_RANGE_CONTROLS: &str = r#"{
        "font_weight":65536,"line_height_pct":32768,"character_spacing_pct":-32769,
        "character_spacing_px":32768,"show_tab_icons":256
    }"#;

#[test]
fn integer_controls_saturate_instead_of_wrapping() {
    assert_eq!(integer_controls(&Settings::parse(OUT_OF_RANGE_CONTROLS)), (900, 100, -50, 20, 5));
}

#[test]
fn integer_controls_preserve_endpoints_and_clamp_extremes() {
    for ((weight, height, percent, pixels, icons), expected) in [
        ((100, -25, -50, -5, 0), (100, -25, -50, -5, 0)),
        ((900, 100, 100, 20, 5), (900, 100, 100, 20, 5)),
        ((99, -26, -51, -6, 6), (100, -25, -50, -5, 5)),
        ((901, 101, 101, 21, 4), (900, 100, 100, 20, 4)),
        ((u64::MAX, i64::MIN, i64::MIN, i64::MIN, u64::MAX), (900, -25, -50, -5, 5)),
        ((0, i64::MAX, i64::MAX, i64::MAX, u64::MAX), (100, 100, 100, 20, 5)),
    ] {
        let raw = json!({
            "font_weight": weight,
            "line_height_pct": height,
            "character_spacing_pct": percent,
            "character_spacing_px": pixels,
            "show_tab_icons": icons,
        });
        assert_eq!(integer_controls(&Settings::parse(&raw.to_string())), expected, "{raw}");
    }
}

#[test]
fn signed_integer_controls_use_defaults_above_i64_max() {
    let raw = json!({
        "line_height_pct": i64::MAX as u64 + 1,
        "character_spacing_pct": u64::MAX,
        "character_spacing_px": u64::MAX,
    });
    assert_eq!(integer_controls(&Settings::parse(&raw.to_string())), integer_controls(&Settings::default()));
}

#[test]
fn tab_icon_colour_takes_for_active_panes_and_round_trips() {
    assert_eq!(Settings::default().tab_icon_color, TabIconColor::Always);
    assert_eq!(
        TabIconColor::ALL.iter().map(|c| c.label()).collect::<Vec<_>>(),
        ["Always", "For active panes", "For active tabs", "Never"]
    );
    for &tab_icon_color in TabIconColor::ALL {
        for &shell_icon_theme in ShellIconTheme::ALL {
            for show_tab_icons in [0, 4] {
                let s = Settings { tab_icon_color, shell_icon_theme, show_tab_icons, ..Settings::default() };
                let restored = Settings::parse(&s.to_json().to_string());
                assert_eq!(restored, s);
                assert_eq!(restored.tab_icon_count(), show_tab_icons);
            }
        }
    }
    assert_eq!(Settings::parse(r#"{"tab_icon_color":"active_panes"}"#).tab_icon_color, TabIconColor::ActivePanes);
    assert_eq!(Settings::parse(r#"{"tab_icon_color":"purple"}"#).tab_icon_color, TabIconColor::Always);
    assert_eq!(Settings::parse(r#"{"show_tab_icons":9}"#).show_tab_icons, TAB_ICON_LIMIT);
}

#[test]
fn developer_mode_is_off_by_default_and_keeps_hidden_values() {
    let d = Settings::default();
    assert!(!d.developer_mode);
    assert!(d.to_json().get("developer_mode").is_none());
    // What Developer Mode hides keeps its value, and comes back as it was.
    let hidden = Settings {
        developer_mode: true,
        terminal_anchoring: TerminalAnchoring::Bottom,
        web_origins: vec!["https://dev.example.com".to_owned()],
        ..Settings::default()
    };
    let off = Settings { developer_mode: false, ..hidden.clone() };
    let read_back = Settings::parse(&off.to_json().to_string());
    assert!(!read_back.developer_mode);
    assert_eq!(read_back.terminal_anchoring, TerminalAnchoring::Bottom);
    assert_eq!(read_back.web_origins, ["https://dev.example.com"]);
    assert_eq!(Settings::parse(&hidden.to_json().to_string()), hidden);
}

#[test]
fn preserve_width_is_on_by_default_and_round_trips() {
    let d = Settings::default();
    assert!(d.preserve_sidebar_width);
    assert!(d.to_json().get("preserve_sidebar_width").is_none());
    let off = Settings { preserve_sidebar_width: false, ..Settings::default() };
    assert_eq!(off.to_json()["preserve_sidebar_width"], false);
    assert_eq!(Settings::parse(&off.to_json().to_string()), off);
    assert!(Settings::parse(r#"{"preserve_sidebar_width":"yes"}"#).preserve_sidebar_width);
}

#[test]
fn preserve_width_off_keeps_the_sidebars_share_within_the_limits() {
    // A window 1200 wide holding a 300-wide sidebar: a quarter of it.
    let share = Some(300.0 / 1200.0);
    let keeping = Settings { sidebar_width: 300.0, ..Settings::default() };
    let following = Settings { preserve_sidebar_width: false, ..keeping.clone() };
    assert_eq!(following.sidebar_width_at(1200.0, share), 300.0);
    assert_eq!(following.sidebar_width_at(2400.0, share), 420.0, "the high limit holds");
    assert_eq!(following.sidebar_width_at(400.0, share), 180.0, "the low limit holds");
    assert_eq!(following.sidebar_width_at(800.0, share), 200.0, "it shrinks with the window");
    assert_eq!(following.sidebar_width, 300.0, "a resize leaves the saved width alone");
    // Keeping the width ignores the share, which is measured when the
    // setting changes and dropped when it goes back on.
    assert_eq!(keeping.sidebar_width_at(2400.0, share), 300.0);
    assert_eq!(keeping.sidebar_width_at(800.0, share), 300.0);
    assert_eq!(following.sidebar_width_at(800.0, None), 300.0);
}

#[test]
fn sidebar_target_width_uses_the_saved_width_only_when_visible() {
    use ToolbarLayout::{Above, Below, Left, Right};
    for (toolbar_layout, open_width) in [(Above, 0.0), (Below, 0.0), (Left, 301.5), (Right, 301.5)] {
        let s = Settings { toolbar_layout, sidebar_width: 301.5, ..Settings::default() };
        assert_eq!(s.sidebar_target_width(true), open_width);
        assert_eq!(s.sidebar_target_width(false), 0.0);
    }
}

#[test]
fn sidebar_text_and_back_forward_buttons_default_to_todays_look_and_round_trip() {
    let d = Settings::default();
    assert_eq!(d.sidebar_text_size, SidebarTextSize::System);
    assert_eq!(Settings::parse("{}").sidebar_text_size, SidebarTextSize::System);
    assert_eq!(d.sidebar_text_size.logical_px(SidebarTextSize::BASE_PX), 13.0);
    assert!(!d.show_back_forward_buttons);
    let json = d.to_json();
    assert!(json.get("sidebar_text_size").is_none() && json.get("show_back_forward_buttons").is_none());
    for size in SidebarTextSize::ALL.iter().copied() {
        let s = Settings { sidebar_text_size: size, show_back_forward_buttons: true, ..Settings::default() };
        assert_eq!(Settings::parse(&s.to_json().to_string()), s);
    }
    for (key, expected) in [("small", 12.0), ("medium", 13.0), ("large", 15.0)] {
        let legacy = json!({"sidebar_text_size": key});
        let s = Settings::parse(&legacy.to_string());
        assert_eq!(s.sidebar_text_size.logical_px(17.0), expected);
        assert_eq!(s.to_json()["sidebar_text_size"], key);
    }
    let s = Settings::parse(r#"{"sidebar_text_size": "huge", "show_back_forward_buttons": "yes"}"#);
    assert_eq!(s.sidebar_text_size, SidebarTextSize::System);
    assert!(!s.show_back_forward_buttons);
}

#[test]
fn pane_headers_round_trip_and_default() {
    let d = Settings::default();
    assert_eq!(d.pane_headers, HeaderMode::Always);
    assert!(d.to_json().get("pane_headers").is_none());
    for pane_headers in HeaderMode::ALL {
        let s = Settings { pane_headers, ..Settings::default() };
        assert_eq!(Settings::parse_json(&s.to_json()), s);
    }
    assert_eq!(Settings::parse(r#"{"pane_headers": "sometimes"}"#).pane_headers, HeaderMode::Always);
}

#[test]
fn inactive_opacity_keys_override_legacy_values_independently() {
    for (input, expected) in [
        (json!({}), (70, 70)),
        (json!({"pane_fade": 3, "pane_fade_amount": 1}), (95, 95)),
        (json!({"pane_fade_amount": 99}), (40, 40)),
        (json!({"pane_fade": "low", "pane_fade_amount": 45}), (55, 55)),
        (json!({"pane_fade": "surface", "pane_fade_amount": 27, "inactive_content_opacity": 0}), (0, 73)),
        (json!({"pane_fade": "content", "inactive_surface_opacity": 200}), (70, 100)),
    ] {
        let s = Settings::parse_json(&input);
        assert_eq!((s.inactive_content_opacity, s.inactive_surface_opacity), expected, "{input}");
        let saved = s.to_json();
        assert_eq!(saved["inactive_content_opacity"], expected.0);
        assert_eq!(saved["inactive_surface_opacity"], expected.1);
        assert_eq!(Settings::parse_json(&saved), s);
    }
}

#[test]
fn minimized_float_corner_round_trips_and_defaults_to_bottom_right() {
    let default = MinimizedFloatCorner::BottomRight;
    assert_eq!(Settings::default().minimized_float_corner, default);
    for input in [json!({}), json!({"minimized_float_corner": "center"}), json!({"minimized_float_corner": 1})] {
        assert_eq!(Settings::parse_json(&input).minimized_float_corner, default);
    }
    for &corner in MinimizedFloatCorner::ALL {
        let explicit = json!({"minimized_float_corner": corner.key()});
        let settings = Settings::parse_json(&explicit);
        assert_eq!(settings.minimized_float_corner, corner);
        let saved = settings.to_json();
        let mut expected = Settings::default().to_json();
        if corner != default {
            expected["minimized_float_corner"] = explicit["minimized_float_corner"].clone();
        }
        assert_eq!(saved, expected);
        assert_eq!(Settings::parse_json(&saved).minimized_float_corner, corner);
    }
}

#[test]
fn pane_decorations_default_calm_and_round_trip() {
    let d = Settings::default();
    assert!(!d.highlight_active_pane);
    assert_eq!(d.highlight_color, HighlightColor::Accent);
    assert_eq!(d.highlight_animation, HighlightAnimation::Fade);
    assert!(!d.active_pane_glow && !d.pane_shadows);
    assert_eq!(d.pane_progress, PaneProgress::Off);
    assert!(HIGHLIGHT_OPACITY.contains(&d.highlight_opacity));
    let json = d.to_json();
    for key in [
        "highlight_active_pane",
        "highlight_color",
        "highlight_opacity",
        "highlight_animation",
        "active_pane_glow",
        "pane_shadows",
        "pane_progress",
    ] {
        assert!(json.get(key).is_none(), "{key} saved at its default");
    }

    for color in HighlightColor::ALL {
        for animation in HighlightAnimation::ALL {
            for progress in PaneProgress::ALL {
                let s = Settings {
                    highlight_active_pane: false,
                    highlight_color: color,
                    highlight_opacity: 70,
                    highlight_animation: *animation,
                    active_pane_glow: true,
                    pane_shadows: true,
                    pane_progress: *progress,
                    ..Settings::default()
                };
                assert_eq!(Settings::parse(&s.to_json().to_string()), s);
            }
        }
    }

    let s = Settings::parse(
        r#"{"highlight_color": "palette_9", "highlight_opacity": 400, "highlight_animation": "glide",
                "pane_progress": true, "pane_shadows": "yes"}"#,
    );
    assert_eq!(s.highlight_color, HighlightColor::Accent);
    assert_eq!(s.highlight_opacity, 100);
    assert_eq!(s.highlight_animation, HighlightAnimation::Fade);
    assert_eq!(s.pane_progress, PaneProgress::Off);
    assert!(!s.pane_shadows);
    assert_eq!(Settings::parse(r#"{"highlight_opacity": 0}"#).highlight_opacity, 10);
}

#[test]
fn the_swatches_round_trip_and_a_swatchless_color_keeps_its_own() {
    // The Mac's eight, then the popup's Terminal text: every named value
    // reads back as itself.
    assert_eq!(HighlightColor::SWATCHES.len(), 8);
    for color in HighlightColor::ALL {
        let s = Settings { highlight_color: color, ..Settings::default() };
        let saved = s.to_json();
        assert_eq!(HighlightColor::parse(&color.key()), Some(color));
        if color != HighlightColor::Accent {
            assert_eq!(saved["highlight_color"], color.key());
        }
        assert_eq!(Settings::parse(&saved.to_string()).highlight_color, color);
    }
    // Terminal text came from a popup the swatches replaced, and has no
    // swatch of its own; it still reads back as it was saved.
    assert!(!HighlightColor::SWATCHES.contains(&HighlightColor::TerminalText));
    assert_eq!(
        Settings::parse(r#"{"highlight_color": "terminal_text"}"#).highlight_color,
        HighlightColor::TerminalText
    );
    // A hand-edited or newer file's colour is kept, not replaced with
    // the accent.
    let custom = Settings::parse(r##"{"highlight_color": "#3fa7ff"}"##);
    assert_eq!(custom.highlight_color, HighlightColor::Custom(0x3fa7ff));
    assert_eq!(custom.to_json()["highlight_color"], "#3fa7ff");
    assert_eq!(Settings::parse(&custom.to_json().to_string()).highlight_color, custom.highlight_color);
    assert_eq!(HighlightColor::parse("#3fa7"), None);
    assert_eq!(HighlightColor::parse("#gggggg"), None);
}

#[test]
fn splits_and_focus_default_off_and_round_trip() {
    let d = Settings::default();
    assert!(!d.focus_follows_mouse && d.autobalance_splits);
    let json = d.to_json();
    assert!(json.get("focus_follows_mouse").is_none() && json.get("autobalance_splits").is_none());
    for (follow, balance) in [(true, false), (false, true), (true, true)] {
        let s = Settings { focus_follows_mouse: follow, autobalance_splits: balance, ..Settings::default() };
        assert_eq!(Settings::parse(&s.to_json().to_string()), s);
    }
    let s = Settings::parse(r#"{"focus_follows_mouse": "yes", "autobalance_splits": 1}"#);
    assert!(!s.focus_follows_mouse && s.autobalance_splits);
}

/// The settings that keep the look they replace: on, at today's padding
/// and the Normal blink.
#[test]
fn padding_blink_selection_and_motion_default_to_todays_look_and_round_trip() {
    let d = Settings::default();
    assert_eq!((d.padding_x, d.padding_y, d.blink_interval_ms), (10, 6, 530));
    assert!(d.fade_inactive_windows && d.rounded_selection && d.copy_animation);
    assert!(d.recent_paths && d.prefer_generated && d.animate_blocked_tabs);
    assert_eq!(BlinkSpeed::Custom.half_period(d.blink_interval_ms), BlinkSpeed::Normal.half_period(0));
    assert_eq!(d.to_json(), json!({"inactive_content_opacity": 70, "inactive_surface_opacity": 70}));
    let s = Settings {
        padding_x: 0,
        padding_y: 40,
        fade_inactive_windows: false,
        blink_interval_ms: 250,
        blink_speed: BlinkSpeed::Custom,
        rounded_selection: false,
        copy_animation: false,
        recent_paths: false,
        prefer_generated: false,
        animate_blocked_tabs: false,
        ..Settings::default()
    };
    assert_eq!(Settings::parse(&s.to_json().to_string()), s);
    let s = Settings::parse(r#"{"padding_x": 90, "padding_y": -3, "blink_interval_ms": 5}"#);
    assert_eq!((s.padding_x, s.padding_y, s.blink_interval_ms), (48, 6, 100));
}

#[test]
fn program_padding_defaults_and_invalid_keys() {
    for s in [
        Settings::default(),
        Settings::parse(r#"{"pane_padding_color": "never", "pane_padding_program_background": "false"}"#),
        Settings::parse(r#"{"pane_fill": "always"}"#),
    ] {
        assert_eq!(s.pane_padding_color, PanePaddingColor::Automatic);
        assert!(s.pane_padding_program_background);
        assert_eq!(s.to_json(), Settings::default().to_json());
    }
}

#[test]
fn selection_sources_default_to_theme_and_round_trip_as_keys() {
    use SelectionColorSource::{CellBackground, CellForeground, Theme};

    let defaults = Settings::default();
    assert_eq!((defaults.selection_foreground, defaults.selection_background), (Theme, Theme));
    let choices = [(Theme, "theme"), (CellForeground, "cell_foreground"), (CellBackground, "cell_background")];
    for (foreground, fg_key) in choices {
        for (background, bg_key) in choices {
            let s = Settings { selection_foreground: foreground, selection_background: background, ..defaults.clone() };
            let saved = s.to_json();
            assert_eq!(saved["selection_foreground"].as_str(), (foreground != Theme).then_some(fg_key));
            assert_eq!(saved["selection_background"].as_str(), (background != Theme).then_some(bg_key));
            assert_eq!(Settings::parse(&saved.to_string()), s);
        }
    }
    let s = Settings::parse(r#"{"selection_foreground": "cell_foreground", "selection_background": "amber"}"#);
    assert_eq!((s.selection_foreground, s.selection_background), (CellForeground, Theme));
    let s = Settings::parse(r#"{"selection_foreground": false, "selection_background": "cell_background"}"#);
    assert_eq!((s.selection_foreground, s.selection_background), (Theme, CellBackground));
}

#[test]
fn sound_volume_keeps_the_macs_zero_to_two_hundred_percent() {
    for (saved, stored) in [(0, 0), (100, 100), (141, 141), (200, 200), (201, 200), (300, 200)] {
        let s = Settings::parse(&format!(r#"{{"sound_volume": {saved}}}"#));
        assert_eq!(s.sound_volume, stored, "{saved}");
    }
    let s = Settings { sound_volume: 141, ..Settings::default() };
    assert_eq!(Settings::parse(&s.to_json().to_string()).sound_volume, 141);
}

#[test]
fn line_height_and_character_spacing_clamp_to_the_macs_ranges() {
    let s = Settings::parse(r#"{"line_height_pct": 200, "character_spacing_pct": -90}"#);
    assert_eq!((s.line_height_pct, s.character_spacing_pct), (100, -50));
    let s = Settings::parse(r#"{"line_height_pct": -90, "character_spacing_pct": 200}"#);
    assert_eq!((s.line_height_pct, s.character_spacing_pct), (-25, 100));
    let s = Settings::parse(r#"{"character_spacing_px": 40, "character_spacing_unit": "px"}"#);
    assert_eq!((s.character_spacing_px, s.character_spacing_unit), (20, CharacterSpacingUnit::Pixels));
    assert_eq!(Settings::parse(r#"{"character_spacing_px": -9}"#).character_spacing_px, -5);
}

#[test]
fn saved_character_spacing_profiles_round_trip_in_both_units() {
    for (raw, unit, pct, px) in [
        (json!({"character_spacing_pct": 25}), CharacterSpacingUnit::Percent, 25, 0),
        (
            json!({"character_spacing_pct": 25, "character_spacing_px": -3, "character_spacing_unit": "px"}),
            CharacterSpacingUnit::Pixels,
            25,
            -3,
        ),
    ] {
        let s = Settings::parse(&raw.to_string());
        assert_eq!((s.character_spacing_unit, s.character_spacing_pct, s.character_spacing_px), (unit, pct, px));
        let saved = s.to_json();
        for field in ["character_spacing_unit", "character_spacing_pct", "character_spacing_px"] {
            assert_eq!(saved.get(field), raw.get(field), "{field}");
        }
        assert_eq!(Settings::parse(&saved.to_string()), s);
    }
}

#[test]
fn terminal_text_keeps_todays_look_by_default_and_round_trips() {
    let d = Settings::default();
    assert!(d.ligatures);
    assert_eq!((d.font_weight, d.render_bold_italic), (400, RenderBoldItalic::Both));
    let json = d.to_json();
    assert!(["ligatures", "font_weight", "render_bold_italic"].iter().all(|k| json.get(*k).is_none()));
    for weight in [100, 350, 400, 700, 900] {
        for &render in RenderBoldItalic::ALL {
            let s = Settings { ligatures: true, font_weight: weight, render_bold_italic: render, ..d.clone() };
            assert_eq!(Settings::parse(&s.to_json().to_string()), s);
        }
    }
    let s = Settings::parse(r#"{"ligatures": "on", "font_weight": "heavy", "render_bold_italic": true}"#);
    assert_eq!((s.ligatures, s.font_weight, s.render_bold_italic), (true, 400, RenderBoldItalic::Both));
}

#[test]
fn a_saved_named_weight_reads_as_its_number_and_numbers_clamp() {
    for &weight in TerminalFontWeight::ALL {
        let s = Settings::parse(&format!(r#"{{"font_weight": "{}"}}"#, weight.key()));
        assert_eq!(s.font_weight, weight.number(), "{weight:?}");
    }
    assert_eq!(Settings::parse(r#"{"font_weight": 50}"#).font_weight, 100);
    assert_eq!(Settings::parse(r#"{"font_weight": 1200}"#).font_weight, 900);
    assert_eq!(Settings::parse(r#"{"font_weight": "heavy"}"#).font_weight, 400);
    let s = Settings { font_weight: 550, ..Settings::default() };
    let saved = s.to_json();
    assert_eq!(saved["font_weight"], json!(550));
    assert_eq!(Settings::parse(&saved.to_string()).font_weight, 550);
}

/// A face is saved with the family it was chosen from, and a file that
/// names only a Font style, or half a face, still reads.
#[test]
fn a_chosen_face_round_trips_beside_the_font_style() {
    let s = Settings::parse(r#"{"font_style": "bold-italic"}"#);
    assert_eq!(s.font_style, FontStyle::BoldItalic);
    assert_eq!(s.font_face, None);
    assert!(s.to_json().get("font_face").is_none(), "no face is no entry");
    assert!(Settings::default().to_json().get("font_face").is_none());

    let face = FontFace { family: "Face Fixture Mono".to_owned(), style: "Light".to_owned() };
    let s = Settings {
        font_family: Some("Face Fixture Mono".to_owned()),
        font_face: Some(face.clone()),
        ..Settings::default()
    };
    let saved = s.to_json();
    assert_eq!(saved["font_face"], json!({"family": "Face Fixture Mono", "style": "Light"}));
    assert_eq!(Settings::parse(&saved.to_string()), s);

    assert_eq!(Settings::parse(r#"{"font_face": {"style": "Light"}}"#).font_face, None);
    assert_eq!(Settings::parse(r#"{"font_face": {"family": "Face Fixture Mono"}}"#).font_face, None);
    assert_eq!(Settings::parse(r#"{"font_face": "Light"}"#).font_face, None);
}

#[test]
fn bold_weight_is_sparse_and_only_accepts_a_valid_weight() {
    for profile in ["{}", r#"{"bold_weight":-1}"#, r#"{"bold_weight":901}"#, r#"{"bold_weight":"heavy"}"#] {
        assert_eq!(Settings::parse(profile).bold_weight, None);
    }
    assert!(Settings::default().to_json().get("bold_weight").is_none());
    for weight in [100, 350, 650, 900] {
        let settings = Settings { bold_weight: Some(weight), ..Settings::default() };
        assert_eq!(Settings::parse(&settings.to_json().to_string()), settings);
    }
}

#[test]
fn font_weights_climb_by_hundreds_and_bold_and_italic_split_as_named() {
    let values: Vec<u16> = TerminalFontWeight::ALL.iter().map(|w| w.number()).collect();
    assert_eq!(values, (1..=9).map(|n| n * 100).collect::<Vec<_>>());
    let drawn: Vec<(bool, bool)> = RenderBoldItalic::ALL.iter().map(|r| (r.bold(), r.italic())).collect();
    assert_eq!(drawn, vec![(true, true), (true, false), (false, true), (false, false)]);
}

#[test]
fn font_fallbacks_round_trip_and_default_to_empty() {
    let s = Settings { font_fallbacks: vec!["Inter".into(), "Noto Sans".into()], ..Settings::default() };
    assert_eq!(Settings::parse(&s.to_json().to_string()), s);
    assert!(Settings::default().to_json().get("font_fallbacks").is_none());
    assert!(Settings::parse("{}").font_fallbacks.is_empty());

    let s = Settings::parse(r#"{"font_fallbacks": ["Inter", "", 3, "Arial"]}"#);
    assert_eq!(s.font_fallbacks, vec!["Inter".to_string(), "Arial".to_string()]);
}

#[test]
fn right_click_menu_defaults_on_and_round_trips() {
    assert!(Settings::default().right_click_menu);
    assert!(Settings::default().to_json().get("right_click_menu").is_none());
    assert!(Settings::parse(r#"{"right_click_menu": "no"}"#).right_click_menu);
    let s = Settings { right_click_menu: false, ..Settings::default() };
    assert_eq!(s.to_json()["right_click_menu"], false);
    assert_eq!(Settings::parse(&s.to_json().to_string()), s);
}

#[test]
fn show_window_defaults_on_and_is_independent_of_reopening() {
    assert!(Settings::default().show_window_on_launch);
    assert!(Settings::default().to_json().get("show_window_on_launch").is_none());
    assert!(Settings::parse(r#"{"show_window_on_launch":"false"}"#).show_window_on_launch);
    for reopen_last_session in [true, false] {
        let settings = Settings { show_window_on_launch: false, reopen_last_session, ..Settings::default() };
        let saved = settings.to_json();
        assert_eq!(saved["show_window_on_launch"], false);
        assert_eq!(Settings::parse_json(&saved), settings);
    }
}

#[test]
fn reopen_last_session_defaults_on_and_round_trips() {
    assert!(Settings::default().reopen_last_session);
    assert!(Settings::default().to_json().get("reopen_last_session").is_none());
    assert!(Settings::parse(r#"{"reopen_last_session": "no"}"#).reopen_last_session);
    let s = Settings { reopen_last_session: false, ..Settings::default() };
    assert_eq!(s.to_json()["reopen_last_session"], false);
    assert_eq!(Settings::parse(&s.to_json().to_string()), s);
}

#[test]
fn automatic_update_checks_default_on_and_disable_for_any_explicit_value_except_true() {
    assert!(Settings::default().check_for_updates_automatically);
    assert!(Settings::parse("{}").check_for_updates_automatically);
    assert!(Settings::default().to_json().get("check_for_updates_automatically").is_none());
    assert!(Settings::parse(r#"{"check_for_updates_automatically": true}"#).check_for_updates_automatically);

    for value in [json!(false), Value::Null, json!(0), json!(1), json!("false"), json!("true"), json!([]), json!({})] {
        let input = json!({"check_for_updates_automatically": value});
        assert!(!Settings::parse_json(&input).check_for_updates_automatically, "{input}");
    }
}

#[test]
fn download_override_distinguishes_absence_from_false_and_requires_literal_true() {
    let key = "download_updates_automatically";
    let old =
        Settings::parse(r#"{"auto_download_updates":true,"auto_install_updates":true,"update_channel":"stable"}"#);
    assert_eq!(old.download_updates_automatically, None);
    assert!(old.to_json().get(key).is_none());
    for value in [json!(true), json!(false), json!("true"), json!(1), json!([]), Value::Null] {
        let parsed = Settings::parse_json(&json!({(key): value}));
        let expected = value == json!(true);
        assert_eq!(parsed.download_updates_automatically, Some(expected));
        assert_eq!(parsed.to_json()[key], expected);
    }
}

#[test]
fn automatic_install_requires_its_own_literal_opt_in() {
    let key = "install_updates_automatically";
    assert!(!Settings::default().install_updates_automatically);
    assert!(
        !Settings::parse(r#"{"auto_install_updates":true,"download_updates_automatically":true}"#)
            .install_updates_automatically
    );
    for value in [json!(true), json!(false), json!("true"), json!(1), json!([]), Value::Null] {
        let parsed = Settings::parse_json(&json!({(key): value}));
        assert_eq!(parsed.install_updates_automatically, value == json!(true));
        assert_eq!(
            Settings::parse_json(&parsed.to_json()).install_updates_automatically,
            parsed.install_updates_automatically
        );
    }
}

#[test]
fn settings_ignores_invalid_startup_command_without_dropping_other_settings() {
    assert!(Settings::parse("{}").startup_command.is_empty());
    for value in [json!(" \t"), json!("echo 'invalid"), json!("echo\0"), json!(["echo"]), Value::Null] {
        let settings = Settings::parse_json(&json!({"startup_command": value, "font_size": 14}));
        assert!(settings.startup_command.is_empty());
        assert_eq!(settings.font_size, Some(14.0));
    }
}

#[test]
fn new_session_default_folder_normalizes_only_supported_paths() {
    for (input, expected) in [
        ("", ""),
        (" \t", ""),
        ("  /var/tmp/Lab Projects\t ", "/var/tmp/Lab Projects"),
        ("/", "/"),
        (" ~ ", "~"),
        ("~/", "~/"),
        (" ~/Lab Projects ", "~/Lab Projects"),
    ] {
        assert_eq!(parse_new_session_default_folder(input), Ok(expected), "{input:?}");
    }
    for input in ["projects", ".", "../projects", "~lab/projects", "/lab\0data", "~/lab\ndata", "/lab\r", "\n"] {
        assert!(parse_new_session_default_folder(input).is_err(), "{input:?}");
    }
}

#[test]
fn expands_only_a_leading_home_directory_marker() {
    let home = Some(Path::new("/lab/home"));
    for (value, expected) in [("~", "/lab/home"), ("~//Lab Alpha", "/lab/home/Lab Alpha"), ("/lab/~", "/lab/~")] {
        assert_eq!(expand_home_path(value, home).as_deref(), Some(Path::new(expected)));
    }
    for value in ["~/Lab Alpha", "~other", "project"] {
        assert_eq!(expand_home_path(value, None), None);
    }
}

#[test]
fn settings_ignore_an_invalid_new_session_default_folder_without_dropping_other_settings() {
    assert!(Settings::parse("{}").new_session_default_folder.is_empty());
    for value in [json!("relative"), json!("/lab\0"), json!("/lab\ndata"), json!(["/lab"]), Value::Null] {
        let settings = Settings::parse_json(&json!({"new_session_default_folder": value, "font_size": 14}));
        assert!(settings.new_session_default_folder.is_empty());
        assert_eq!(settings.font_size, Some(14.0));
    }
}

#[test]
fn links_that_open_apps_defaults_to_ask_first_and_round_trips() {
    assert_eq!(Settings::default().custom_schemes, CustomSchemes::AskFirst);
    assert!(Settings::default().to_json().get("custom_schemes").is_none());
    for wrong in [json!("always"), json!(true), json!(1), Value::Null] {
        assert_eq!(Settings::parse_json(&json!({"custom_schemes": wrong})).custom_schemes, CustomSchemes::AskFirst);
    }
    for (policy, key) in [(CustomSchemes::AlwaysOpen, "always_open"), (CustomSchemes::NeverOpen, "never_open")] {
        let s = Settings { custom_schemes: policy, ..Settings::default() };
        assert_eq!(s.to_json()["custom_schemes"], key);
        assert_eq!(Settings::parse_json(&s.to_json()).custom_schemes, policy);
    }
    let labels: Vec<_> = CustomSchemes::ALL.iter().map(|p| p.label()).collect();
    assert_eq!(labels, ["Ask First", "Always Open", "Never Open"]);
}

#[test]
fn quick_toolbar_is_opt_in_and_independent_of_the_workspace_toolbar() {
    let mut settings = Settings::parse(r#"{"toolbar_behavior":"hidden","quick_terminal_toolbar":true}"#);
    assert_eq!(settings.quick_terminal_toolbar, ToolbarBehavior::AlwaysShow);
    assert_eq!(settings.to_json()["quick_terminal_toolbar"], true);
    assert_eq!(settings.toolbar_behavior, ToolbarBehavior::Hidden);
    settings.quick_terminal_toolbar = ToolbarBehavior::ShowOnHover;
    assert_eq!(settings.to_json()["quick_terminal_toolbar"], "hover");
    assert_eq!(Settings::parse_json(&settings.to_json()), settings);
    settings.quick_terminal_toolbar = ToolbarBehavior::Hidden;
    assert!(settings.to_json().get("quick_terminal_toolbar").is_none());
    for raw in [json!(false), json!("false"), json!(1), Value::Null] {
        assert_eq!(
            Settings::parse_json(&json!({"quick_terminal_toolbar":raw})).quick_terminal_toolbar,
            ToolbarBehavior::Hidden
        );
    }
}

#[test]
fn quick_terminal_size_defaults_and_invalid_values_are_independent() {
    let defaults = Settings::default().to_json();
    for field in ["quick_terminal_width", "quick_terminal_height"] {
        assert!(defaults.get(field).is_none());
    }
    for &width in QUICK_TERMINAL_SIZES {
        let s = Settings { quick_terminal_width: width, quick_terminal_height: 75, ..Settings::default() };
        assert_eq!(Settings::parse_json(&s.to_json()), s);
    }
    for invalid in [json!(-5), json!(0), json!(37), json!(101), json!(300), json!("80")] {
        let s = Settings::parse_json(&json!({"quick_terminal_width": invalid,"quick_terminal_height": 80}));
        assert_eq!((s.quick_terminal_width, s.quick_terminal_height), (50, 80));
    }
}

#[test]
fn toolbar_behavior_drops_the_macos_only_choices() {
    assert_eq!(Settings::default().toolbar_behavior, ToolbarBehavior::AlwaysShow);
    // Values the earlier control stored fall back to the default.
    for old in ["auto_hide", "fullscreen"] {
        let s = Settings::parse(&format!(r#"{{"toolbar_behavior": "{old}"}}"#));
        assert_eq!(s.toolbar_behavior, ToolbarBehavior::AlwaysShow, "{old}");
    }
    let s = Settings { toolbar_behavior: ToolbarBehavior::Hidden, ..Settings::default() };
    assert_eq!(s.to_json()["toolbar_behavior"], "hidden");
    assert_eq!(Settings::parse(&s.to_json().to_string()).toolbar_behavior, ToolbarBehavior::Hidden);
}

#[test]
fn host_name_names_remote_servers_only() {
    let s = Settings {
        remote_hosts: vec![
            RemoteHost {
                id: "studio".to_owned(),
                name: "Studio".to_owned(),
                address: "https://studio:8443".to_owned(),
                icon: HostIcon::Server,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            },
            RemoteHost {
                id: "qa".to_owned(),
                name: "QA Stand-in".to_owned(),
                address: "/var/tmp/qa-studio.sock".to_owned(),
                icon: HostIcon::Cloud,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            },
        ],
        ..Settings::default()
    };
    assert_eq!(s.host_name("/run/user/1000/rex/server.sock"), None);
    assert_eq!(s.host_name("https://studio:8443"), Some("Studio".to_owned()));
    assert_eq!(s.host_name(" https://studio:8443/ "), Some("Studio".to_owned()));
    assert_eq!(s.host_name("unix:///var/tmp/qa-studio.sock"), Some("QA Stand-in".to_owned()));
    // An address no host matches shows without its scheme or credentials.
    assert_eq!(s.host_name("https://rex.tail1234.ts.net/"), Some("rex.tail1234.ts.net".to_owned()));
    assert_eq!(s.host_name("https://user:secret@rex.tail1234.ts.net/"), Some("rex.tail1234.ts.net".to_owned()));
    assert_eq!(s.host_name("ws://lab:9000"), Some("lab:9000".to_owned()));
}

#[test]
fn remote_host_paused_round_trips_and_omits_default_false() {
    let mut s = Settings {
        remote_hosts: vec![
            RemoteHost {
                id: "h1".into(),
                name: "Studio".into(),
                address: "https://studio.ts.net".into(),
                icon: HostIcon::Server,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            },
            RemoteHost {
                id: "h2".into(),
                name: "Lab".into(),
                address: "https://lab.ts.net".into(),
                icon: HostIcon::Cloud,
                paused: true,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            },
        ],
        ..Settings::default()
    };
    let j = s.to_json();
    assert!(j["remote_hosts"][0].get("paused").is_none());
    assert_eq!(j["remote_hosts"][1]["paused"], true);

    let parsed = Settings::parse(&j.to_string());
    assert!(!parsed.is_host_paused("https://studio.ts.net/"));
    assert!(parsed.is_host_paused("https://lab.ts.net/"));
    assert!(s.set_host_paused("https://lab.ts.net/", false));
    assert!(!s.set_host_paused("https://lab.ts.net/", false));
    assert!(!s.is_host_paused("https://lab.ts.net"));
}

#[test]
fn remote_host_home_key_round_trips_and_omits_none() {
    let s = Settings {
        remote_hosts: vec![
            RemoteHost {
                id: "h1".into(),
                name: "LocalOnly".into(),
                address: "https://local.ts.net".into(),
                icon: HostIcon::Server,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            },
            RemoteHost {
                id: "h2".into(),
                name: "Synced".into(),
                address: "https://synced.ts.net".into(),
                icon: HostIcon::Cloud,
                paused: false,
                home_key: Some("https://home.ts.net".into()),
                allow_script_questions: false,
                script_questions_identity: None,
            },
        ],
        ..Settings::default()
    };
    let j = s.to_json();
    assert!(j["remote_hosts"][0].get("home_key").is_none());
    assert_eq!(j["remote_hosts"][1]["home_key"], "https://home.ts.net");

    let parsed = Settings::parse(&j.to_string());
    assert_eq!(parsed.remote_hosts[0].home_key, None);
    assert_eq!(parsed.remote_hosts[1].home_key.as_deref(), Some("https://home.ts.net"));
}

#[test]
fn local_edit_by_id_survives_rows_shifting_under_it() {
    let host = |id: &str, home: Option<&str>| RemoteHost {
        id: id.into(),
        name: id.to_uppercase(),
        address: format!("https://{id}.ts.net"),
        icon: HostIcon::Server,
        paused: false,
        home_key: home.map(str::to_owned),
        allow_script_questions: false,
        script_questions_identity: None,
    };
    let mut s = Settings {
        remote_hosts: vec![
            host("gone", Some("https://home.ts.net")),
            host("mine", None),
            host("shared", Some("https://home.ts.net")),
        ],
        ..Settings::default()
    };
    // The form opened on "mine" at position 1; a sync then dropped the row above it.
    s.remote_hosts.remove(0);
    assert_eq!(s.remote_host_index("mine"), Some(0));
    assert!(s.edit_remote_host_locally("mine", "Mine 2".into(), "https://mine2.ts.net".into(), HostIcon::Cloud));
    assert_eq!(s.remote_hosts[0].name, "Mine 2");
    assert_eq!(s.remote_hosts[1].name, "SHARED");
    assert_eq!(s.remote_hosts[1].home_key.as_deref(), Some("https://home.ts.net"));
    assert!(!s.edit_remote_host_locally("gone", "X".into(), "https://x.ts.net".into(), HostIcon::Cloud));
}

#[test]
fn move_remote_host_reorders_within_bounds_and_keeps_identity() {
    let mut s = Settings {
        remote_hosts: vec![
            RemoteHost {
                id: "a".into(),
                name: "A".into(),
                address: "a".into(),
                icon: HostIcon::Server,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            },
            RemoteHost {
                id: "b".into(),
                name: "B".into(),
                address: "b".into(),
                icon: HostIcon::Server,
                paused: true,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            },
            RemoteHost {
                id: "c".into(),
                name: "C".into(),
                address: "c".into(),
                icon: HostIcon::Server,
                paused: false,
                home_key: None,
                allow_script_questions: false,
                script_questions_identity: None,
            },
        ],
        ..Settings::default()
    };
    assert_eq!(s.move_remote_host(0, -1), None);
    assert_eq!(s.move_remote_host(2, 1), None);
    assert_eq!(s.move_remote_host(1, -1), Some(0));
    let ids: Vec<_> = s.remote_hosts.iter().map(|h| (h.id.as_str(), h.paused)).collect();
    assert_eq!(ids, [("b", true), ("a", false), ("c", false)]);
}

/// A drag lands where it is dropped, moving the rows between along, and
/// keeps every host's identity and settings.
#[test]
fn a_host_dragged_further_moves_the_rows_between_and_keeps_identity() {
    let host = |id: &str, paused| RemoteHost {
        id: id.into(),
        name: id.to_uppercase(),
        address: format!("https://{id}.ts.net"),
        icon: HostIcon::Server,
        paused,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: None,
    };
    let mut s = Settings {
        remote_hosts: vec![host("a", false), host("b", true), host("c", false), host("d", false)],
        ..Settings::default()
    };
    assert_eq!(s.move_remote_host_to(0, 2), Some(2));
    let rows: Vec<_> = s.remote_hosts.iter().map(|h| (h.id.as_str(), h.name.as_str(), h.paused)).collect();
    assert_eq!(rows, [("b", "B", true), ("c", "C", false), ("a", "A", false), ("d", "D", false)]);
    assert_eq!(s.move_remote_host_to(3, 0), Some(0));
    assert_eq!(s.remote_hosts[0].id, "d");
    // A drop on the row it came from, or outside the list, changes nothing.
    assert_eq!(s.move_remote_host_to(1, 1), None);
    assert_eq!(s.move_remote_host_to(1, 4), None);
    assert_eq!(s.move_remote_host_to(9, 0), None);
    let unchanged: Vec<_> = s.remote_hosts.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(unchanged, ["d", "b", "c", "a"]);
}

#[test]
fn live_settings_fields_match_app_reads() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);

    let mut seen = BTreeSet::new();
    for path in files {
        if path.file_name().and_then(|n| n.to_str()) == Some("settings.rs")
            || path == src_dir.join("settings/activity.rs")
            || path == src_dir.join("settings/choices.rs")
            || path == src_dir.join("settings/hosts.rs")
            || path == src_dir.join("settings/persistence.rs")
            || path == src_dir.join("settings/persistence/tests.rs")
            || path == src_dir.join("settings/shortcuts.rs")
            || path == src_dir.join("settings/tests.rs")
            || path.components().any(|c| c.as_os_str() == "settings_window")
        {
            continue;
        }
        let code = prod_code(&fs::read_to_string(&path).unwrap());
        extract_dot_fields(&code, "settings.", &mut seen);
        // The app reads these together through the slot accessor.
        if code.contains("settings.extended_palette_enabled(") {
            seen.extend(["extended_palette_dark", "extended_palette_light"].map(str::to_owned));
        }
    }

    // Text like `settings.json` in a string isn't a field read.
    let fields = settings_struct_fields();
    seen.retain(|f| fields.contains(f));
    for state in STATE_FIELDS {
        assert!(seen.remove(*state), "state field {state} is never read by the app");
    }
    let got: Vec<&str> = seen.iter().map(String::as_str).collect();
    assert_eq!(got, LIVE_SETTINGS_FIELDS, "app settings reads diverged from LIVE_SETTINGS_FIELDS");
}

#[test]
fn settings_window_only_mutates_live_fields() {
    let sw_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/settings_window");
    let mut files = Vec::new();
    collect_rs_files(&sw_dir, &mut files);

    let mut mutated = BTreeSet::new();
    for path in files {
        let code = prod_code(&fs::read_to_string(&path).unwrap());
        extract_dot_fields(&code, "sw.data.", &mut mutated);
        // A setting the window saves straight to the file edits `committed`.
        extract_dot_fields(&code, "committed.", &mut mutated);
        if code.contains("self.data.set_named_theme(") {
            mutated.extend(["theme_dark", "theme_light"].map(str::to_owned));
        }
        if code.contains("Settings::set_script_questions(") {
            mutated.insert(LOCAL_ALLOW_SCRIPT_QUESTIONS.to_owned());
        }

        let bytes = code.as_bytes();
        let needle = "self.data.";
        let mut from = 0;
        while let Some(rel) = code[from..].find(needle) {
            let pos = from + rel;
            from = pos + needle.len();
            let Some((field, mut after)) = scan_ident(bytes, from) else { continue };
            while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            let rest = &code[after..];
            let mutates = (rest.starts_with('=') && !rest.starts_with("=="))
                || rest.starts_with("+=")
                || rest.starts_with("-=")
                || rest.starts_with('[')
                || [".push(", ".remove(", ".insert(", ".clear(", ".retain(", ".pop(", ".truncate("]
                    .iter()
                    .any(|op| rest.starts_with(op));
            if mutates {
                mutated.insert(field.to_owned());
            }
        }
    }

    let got: Vec<&str> = mutated.iter().map(String::as_str).collect();
    assert_eq!(got, LIVE_SETTINGS_FIELDS, "settings_window mutations diverged from LIVE_SETTINGS_FIELDS");
}

#[test]
fn macos_only_keys_are_not_persisted() {
    let s = Settings::parse(
        r#"{
                "interface_style": "glass",
                "option_key_mode": "meta",
                "quick_look_links": false,
                "auto_download_updates": false,
                "auto_install_updates": true,
                "update_channel": "bleeding_edge"
            }"#,
    );
    assert_eq!(s.to_json(), Settings::default().to_json());
}

/// Every status starts on, with the Mac's sounds behind the statuses that
/// play one.
#[test]
fn status_defaults_follow_the_macs_pages() {
    let s = Settings::default();
    for kind in ActivityKind::ALL {
        assert!(s.activity_rule(kind).enabled, "{} starts on", kind.label());
    }
    assert!(s.dock_badge);
    assert!(s.working_rule.tabs);
    assert!(!s.working_rule.notifications);
    assert!(!s.working_rule.dock_badge);
    assert!(!s.working_rule.play_sound, "Working starts silent, as on the Mac");
    assert_eq!(s.blocked_rule.sound, SoundChoice::Attention);
    assert_eq!(s.error_rule.sound, SoundChoice::Error);
    assert_eq!(s.done_rule.sound, SoundChoice::Success);

    assert_eq!(s.working_rule.summary(), "Tabs");
    for kind in [ActivityKind::Blocked, ActivityKind::Error, ActivityKind::Done] {
        assert!(s.activity_rule(kind).dock_badge);
        assert_eq!(s.activity_rule(kind).summary(), "Tabs, Notifications, Dock Badge, Sound");
    }
    assert!(s.to_json().get("dock_badge").is_none());
    assert!(s.to_json().get("activity_rules").is_none());
}

#[test]
fn status_rules_round_trip_and_summarize_what_is_on() {
    let mut s = Settings { dock_badge: false, ..Settings::default() };
    s.blocked_rule.play_sound = false;
    s.done_rule.enabled = false;
    s.error_rule.notifications = false;
    s.working_rule.dock_badge = true;
    s.working_rule.play_sound = true;

    assert_eq!(s.blocked_rule.summary(), "Tabs, Notifications, Dock Badge");
    assert_eq!(s.done_rule.summary(), "Off", "a disabled status lists nothing");
    assert_eq!(s.error_rule.summary(), "Tabs, Dock Badge, Sound");
    assert_eq!(s.working_rule.summary(), "Tabs, Dock Badge, Sound");

    s.error_rule.tabs = false;
    s.error_rule.play_sound = false;
    assert_eq!(s.error_rule.summary(), "Dock Badge", "the summary ignores the global switch");
    s.error_rule.dock_badge = false;
    assert_eq!(s.error_rule.summary(), "Off");

    let json = s.to_json();
    assert_eq!(json["dock_badge"], false);
    assert_eq!(json["activity_rules"]["working"]["dock_badge"], true);
    assert_eq!(json["activity_rules"]["error"]["dock_badge"], false);
    assert_eq!(Settings::parse(&json.to_string()), s);
}

/// A settings file from before Enable status and Play sound existed keeps
/// what it asked for: a status silenced with the None sound stays silent,
/// and a saved sound keeps playing.
#[test]
fn a_settings_file_from_before_the_status_switches_still_reads() {
    let s = Settings::parse(
        r#"{
                "activity_rules": {
                    "working": {"tabs": true, "notifications": false, "sound": "none"},
                    "blocked": {"tabs": true, "notifications": true, "sound": "chime"},
                    "error": {"tabs": true, "notifications": true, "sound": "none"}
                }
            }"#,
    );
    assert!(s.dock_badge);
    for kind in ActivityKind::ALL {
        assert!(s.activity_rule(kind).enabled, "a status that had no switch starts on");
        assert_eq!(s.activity_rule(kind).dock_badge, kind != ActivityKind::Working);
    }
    assert!(!s.working_rule.notifications);
    assert!(!s.working_rule.play_sound);

    assert!(s.blocked_rule.play_sound);
    assert_eq!(s.blocked_rule.sound, SoundChoice::Chime, "a saved sound keeps playing");
    assert!(!s.error_rule.play_sound, "the None sound meant silence");
    assert_eq!(s.error_rule.sound, SoundChoice::Error, "the status keeps a sound to turn on");

    // Done wasn't in the file, so it takes the Mac's default.
    assert!(s.done_rule.play_sound);
    assert_eq!(s.done_rule.sound, SoundChoice::Success);

    // Writing the file back stores the switches, and reading that is the same.
    assert_eq!(Settings::parse(&s.to_json().to_string()), s);
}

#[test]
fn tint_with_theme_reads_legacy_booleans_and_defaults_on() {
    assert!(Settings::default().tint_with_theme);
    assert!(Settings::parse("{}").tint_with_theme);
    assert!(Settings::parse(r#"{"tint_with_theme": true}"#).tint_with_theme);
    assert!(!Settings::parse(r#"{"tint_with_theme": false}"#).tint_with_theme);
    for bad in [json!("false"), json!(0), json!(null), json!([]), json!({})] {
        assert!(Settings::parse_json(&json!({"tint_with_theme": bad})).tint_with_theme, "{bad}");
    }
}

#[test]
fn tint_only_adoption_excludes_changes_that_need_a_full_settings_refresh() {
    let previous = Settings::default();
    let mut next = Settings { tint_with_theme: false, ..previous.clone() };
    assert!(next.changes_only_tint_from(&previous));
    assert!(previous.changes_only_tint_from(&next));
    assert!(!previous.changes_only_tint_from(&previous));
    next.theme_dark = Some("Paper".to_owned());
    assert!(!next.changes_only_tint_from(&previous));
}

#[test]
fn extended_theme_palette_defaults_on_in_both_slots() {
    for s in [Settings::default(), Settings::parse("{}")] {
        assert!(s.extended_palette_enabled(false));
        assert!(s.extended_palette_enabled(true));
    }
}

#[test]
fn invalid_extended_theme_palette_values_take_the_default() {
    for bad in [json!("false"), json!(0), json!(null), json!([]), json!({})] {
        let s = Settings::parse_json(&json!({"extended_palette_light": bad, "extended_palette_dark": bad}));
        assert!(s.extended_palette_enabled(false), "{bad}");
        assert!(s.extended_palette_enabled(true), "{bad}");
    }
}

#[test]
fn extended_theme_palette_slots_follow_effective_appearance_independently() {
    let mut s = Settings::parse(
        r#"{"theme_light":"Kiln","theme_dark":"Kiln","extended_palette_light":false,"extended_palette_dark":true}"#,
    );
    assert_eq!(s.color_scheme, ColorScheme::Auto);
    assert!(!s.extended_palette_enabled(s.effective_dark(false)));
    assert!(s.extended_palette_enabled(s.effective_dark(true)));

    s.color_scheme = ColorScheme::Light;
    assert!(!s.extended_palette_enabled(s.effective_dark(true)));
    s.color_scheme = ColorScheme::Dark;
    assert!(s.extended_palette_enabled(s.effective_dark(false)));

    let saved = Settings::parse(&s.to_json().to_string());
    assert_eq!(saved, s);
    assert_eq!(saved.theme_light, saved.theme_dark);
}

#[test]
fn plain_http_notices_round_trip_and_are_written_only_when_seen() {
    const HOST: &str = "http://192.168.0.20:7297";
    assert!(Settings::default().to_json().get("plain_http_notices").is_none());
    let seen = Settings { plain_http_notices: vec![HOST.into()], ..Settings::default() };
    assert_eq!(seen.to_json()["plain_http_notices"], json!([HOST]));
    assert_eq!(Settings::parse(&seen.to_json().to_string()), seen);
    assert_eq!(
        Settings::parse(r#"{"plain_http_notices":["http://lab-alpha.example.invalid:7297"]}"#).plain_http_notices,
        ["http://lab-alpha.example.invalid:7297"]
    );
    // A file without the list, or with bad entries, records nothing.
    assert!(Settings::parse(r#"{"plain_http_notices":["",""]}"#).plain_http_notices.is_empty());
    assert!(Settings::parse("{}").plain_http_notices.is_empty());
}
