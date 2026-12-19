use std::fs;

use super::*;
use crate::settings::Settings;

#[test]
fn confirmation_version_detects_an_edited_created_or_replaced_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Theme");
    assert_eq!(ThemeFileVersion::at(&path).unwrap(), None);
    fs::write(&path, "before").unwrap();
    let initial = ThemeFileVersion::at(&path).unwrap().unwrap();
    assert_eq!(ThemeFileVersion::at(&path).unwrap(), Some(initial));
    fs::write(&path, "edited").unwrap();
    let edited = ThemeFileVersion::at(&path).unwrap().unwrap();
    assert_ne!(initial, edited);
    let replacement = dir.path().join("replacement");
    fs::write(&replacement, "edited").unwrap();
    fs::rename(replacement, &path).unwrap();
    assert_ne!(ThemeFileVersion::at(&path).unwrap(), Some(edited));
    fs::remove_file(&path).unwrap();
    assert_eq!(ThemeFileVersion::at(&path).unwrap(), None);
}

#[test]
fn the_highlight_rows_show_only_while_the_highlight_is_on() {
    let on = Settings { highlight_active_pane: true, ..Settings::default() };
    assert!(highlight_rows_shown(&on));
    let off = Settings { highlight_active_pane: false, ..Settings::default() };
    assert!(!highlight_rows_shown(&off));
}

#[test]
fn nav_history_tracks_push_back_forward_and_truncates_future() {
    let mut h = NavHistory::new(Page::Section(Section::Server));
    assert!(!h.can_back());
    assert!(!h.can_forward());

    h.push(Page::Section(Section::Server));
    assert!(!h.can_back(), "duplicate current page should not push");

    h.push(Page::Section(Section::Interface));
    h.push(Page::Tabs);
    assert_eq!(h.current(), Page::Tabs);
    assert_eq!(h.current().parent_section(), Section::Interface);
    assert!(h.can_back());
    assert!(!h.can_forward());

    assert_eq!(h.back(), Some(Page::Section(Section::Interface)));
    assert!(h.can_forward());
    assert_eq!(h.back(), Some(Page::Section(Section::Server)));
    assert_eq!(h.back(), None);

    assert_eq!(h.forward(), Some(Page::Section(Section::Interface)));
    h.push(Page::Section(Section::Themes));
    assert!(!h.can_forward(), "pushing after back truncates stale forward stack");
    assert_eq!(h.current(), Page::Section(Section::Themes));
}

#[test]
fn sidebar_groups_follow_the_macs_page_order() {
    let order: Vec<(u8, Section)> = Section::ALL.into_iter().map(|s| (s.group(), s)).collect();
    assert_eq!(
        order,
        [
            (0, Section::Server),
            (1, Section::General),
            (1, Section::RemoteHosts),
            (2, Section::Interface),
            (2, Section::Themes),
            (3, Section::Terminal),
            (3, Section::Shortcuts),
            (3, Section::Integrations),
            (3, Section::Notifications),
            (4, Section::Developer),
        ]
    );
    assert_eq!(Section::parse("general"), Some(Section::General));
}

#[test]
fn settings_opens_on_the_last_page_or_the_one_it_was_asked_for() {
    let themes = Some(Page::Section(Section::Themes));
    let shortcuts = Some(Page::Section(Section::Shortcuts));
    assert_eq!(page_on_invoke(None, false, None), Some(Page::Section(Section::General)));
    assert_eq!(page_on_invoke(None, false, themes), themes);
    assert_eq!(page_on_invoke(Some(Section::Shortcuts), false, themes), shortcuts);
    assert_eq!(page_on_invoke(Some(Section::Shortcuts), true, themes), shortcuts);
    assert_eq!(page_on_invoke(None, true, themes), None, "an open window keeps its page");
}

#[test]
fn parse_fc_families_takes_first_alias_dedupes_and_sorts() {
    let text = "JetBrains Mono NL,JetBrains Mono NL Light\nDejaVu Sans Mono,DejaVu Sans Mono Book\n\nHack\nHack,Hack Nerd Font\nAdwaita Mono\nNoto Color Emoji\n";
    assert_eq!(parse_fc_families(text), vec!["Adwaita Mono", "DejaVu Sans Mono", "Hack", "JetBrains Mono NL"]);
    assert!(parse_fc_families("\n  \n").is_empty());
}

#[test]
fn font_choices_group_monospaced_first_then_every_other_family() {
    let mono = vec!["Hack".to_owned(), "JetBrains Mono".to_owned()];
    let all = vec!["Hack".to_owned(), "Inter".to_owned(), "JetBrains Mono".to_owned(), "Noto Sans".to_owned()];
    let values = font_choice_values(&mono, &all);
    let names: Vec<&str> = values.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(names, ["Hack", "JetBrains Mono", "Inter", "Noto Sans"]);
}

#[test]
fn the_font_picker_lists_each_family_once_and_searches_without_case() {
    let installed = vec!["Inter".to_owned(), "inter".to_owned(), "Noto Sans".to_owned(), "Hack".to_owned()];
    let mono = vec!["Hack".to_owned(), "JetBrains Mono".to_owned()];
    assert_eq!(picker_fonts(false, &installed, &mono, ""), ["Hack", "Inter", "Noto Sans"]);
    assert_eq!(picker_fonts(true, &installed, &mono, ""), ["Hack", "JetBrains Mono"]);
    assert_eq!(picker_fonts(false, &installed, &mono, "NO"), ["Noto Sans"]);
    assert_eq!(picker_fonts(true, &installed, &mono, "inter"), Vec::<String>::new());
}

/// fontconfig packs a named instance above the collection face; the face
/// is the low half, which is what the font's directory is indexed by.
#[test]
fn face_index_keeps_the_collection_face_and_drops_the_instance() {
    assert_eq!(face_index(0x0001_0000), 0);
    assert_eq!(face_index(0x0002_0001), 1);
    assert_eq!(face_index(0x0002_0003), 3);
    assert_eq!(face_index(7), 7);
}

#[test]
fn bold_weights_offer_static_faces_or_the_variable_range_and_keep_a_missing_weight() {
    let face = |weight, italic| FontFaceInfo { weight, italic, style: "Lab".into() };
    let faces = [face(700, false), face(350, false), face(700, true)];
    assert_eq!(bold_weights(None, Some(&faces), Some(600)), [None, Some(350), Some(600), Some(700)]);
    assert_eq!(bold_weights(Some((350, 550)), None, None), [None, Some(350), Some(400), Some(500), Some(550)]);
    assert_eq!(bold_weights(None, None, None).len(), 10);
}

#[test]
fn a_weight_axis_is_read_from_the_face_table_directory_only() {
    let single = sfnt_with_fvar(100, 900);
    let mut cursor = std::io::Cursor::new(single);
    let table = read_fvar_table(&mut cursor, face_index(0x0001_0000)).unwrap();
    assert_eq!(fvar_weight_axis(&table), Some((100, 900)));

    let collection = ttc(vec![sfnt_with_fvar(100, 900), sfnt_with_fvar(250, 750)]);
    let mut cursor = std::io::Cursor::new(collection);
    let table = read_fvar_table(&mut cursor, face_index(0x0002_0001)).unwrap();
    assert_eq!(fvar_weight_axis(&table), Some((250, 750)));
    assert!(read_fvar_table(&mut cursor, 2).is_none(), "no face past the collection");

    let mut cursor = std::io::Cursor::new(vec![0u8; 12]);
    assert!(read_fvar_table(&mut cursor, 0).is_none(), "a font without an fvar table");
}

#[test]
fn the_weight_stepper_takes_the_axis_or_a_saved_weight() {
    assert_eq!(weight_stepper(Some((200, 700)), 400), (200, 700, true));
    assert_eq!(weight_stepper(None, 400), (100, 900, false));
    assert_eq!(weight_stepper(None, 300), (100, 900, true), "a saved weight can return to 400");
}

/// The lines `fc-list` prints for a family, as the menu needs them: by
/// weight with each upright face before its italic, and one face per
/// weight and slant.
#[test]
fn installed_faces_are_listed_by_weight_and_slant_once_each() {
    let family = "Face Fixture Mono";
    let text = [
        "Face Fixture Mono\tBold\t200\t0\t0",
        "Face Fixture Mono\tItalic\t80\t100\t0",
        "Face Fixture Mono\tRegular\t80\t0\t0",
        "Face Fixture Mono\tLight\t50\t0\t0",
        "Face Fixture Mono\tLight Italic\t50\t100\t0",
        "Face Fixture Mono\tThin\t0\t0\t0",
        // Names fontconfig matched instead of the family's own.
        "Other Family\tRegular\t80\t0\t0",
        // Named instances are points on a variable face, not faces.
        "Face Fixture Mono\tBook\t55\t0\t65536",
    ]
    .join("\n");
    let faces = parse_fc_faces(&text, family).unwrap();
    let listed: Vec<(&str, u16, bool)> =
        faces.iter().map(|face| (face.style.as_str(), face.weight, face.italic)).collect();
    assert_eq!(
        listed,
        [
            ("Thin", 100, false),
            ("Light", 300, false),
            ("Light Italic", 300, true),
            ("Regular", 400, false),
            ("Italic", 400, true),
            ("Bold", 700, false),
        ]
    );
}

/// `fc-list`'s own output for installed families: a style is printed with
/// its aliases and a weight can be a fraction. A Book keeps the weight it
/// reports, below its Regular, and a name that shares a weight and slant
/// with another is the one a renderer reports for it.
#[test]
fn real_fontconfig_lines_keep_each_faces_own_weight() {
    // Red Hat Text and URW Gothic, verbatim from `fc-list`.
    let red_hat_text = [
        "Red Hat Text\tBold\t200\t0\t0",
        "Red Hat Text\tBold Italic\t200\t100\t0",
        "Red Hat Text,Red Hat Text Italic\tItalic,Regular\t80\t100\t0",
        "Red Hat Text,Red Hat Text SemiBold\tSemiBold,Regular\t186.4\t0\t0",
        "Red Hat Text\tRegular\t80\t0\t0",
    ]
    .join("\n");
    let faces = parse_fc_faces(&red_hat_text, "Red Hat Text").unwrap();
    let listed: Vec<(&str, u16, bool)> =
        faces.iter().map(|face| (face.style.as_str(), face.weight, face.italic)).collect();
    assert_eq!(
        listed,
        [
            ("Regular", 400, false),
            ("Italic", 400, true),
            ("SemiBold", 632, false),
            ("Bold", 700, false),
            ("Bold Italic", 700, true),
        ]
    );

    // URW Gothic's Book is 75 and comes in a second variant at 80, so
    // both stay; and a family with a Book and a Regular keeps them apart.
    let books = [
        "URW Gothic\tBook\t75\t0\t0",
        "URW Gothic\tBook\t80\t0\t0",
        "URW Gothic\tBook Oblique\t75\t110\t0",
        "URW Gothic\tBook Oblique\t80\t110\t0",
    ]
    .join("\n");
    let faces = parse_fc_faces(&books, "URW Gothic").unwrap();
    let listed: Vec<(&str, u16, bool)> =
        faces.iter().map(|face| (face.style.as_str(), face.weight, face.italic)).collect();
    assert_eq!(
        listed,
        [("Book", 350, false), ("Book Oblique", 350, true), ("Book", 400, false), ("Book Oblique", 400, true),]
    );
    let book_and_regular = ["Book Fixture\tBook\t75\t0\t0", "Book Fixture\tRegular\t80\t0\t0"].join("\n");
    let faces = parse_fc_faces(&book_and_regular, "Book Fixture").unwrap();
    let listed: Vec<(&str, u16)> = faces.iter().map(|face| (face.style.as_str(), face.weight)).collect();
    assert_eq!(listed, [("Book", 350), ("Regular", 400)], "a Book stays lighter than its Regular");
}

#[test]
fn one_face_per_weight_and_slant_keeps_the_regular_name() {
    let text = [
        "Preference Fixture\tBook\t80\t0\t0",
        "Preference Fixture\tRegular\t80\t0\t0",
        "Preference Fixture\tOblique\t80\t100\t0",
        "Preference Fixture\tItalic\t80\t100\t0",
    ]
    .join("\n");
    let faces = parse_fc_faces(&text, "Preference Fixture").unwrap();
    let styles: Vec<&str> = faces.iter().map(|face| face.style.as_str()).collect();
    assert_eq!(styles, ["Regular", "Italic"]);
}

#[test]
fn a_variable_family_has_no_face_list() {
    assert_eq!(parse_fc_faces("Noto Sans\t\t[80 200]\t0\t0", "Noto Sans"), None);
    assert_eq!(parse_fc_faces("Noto Sans\tBold\t200\t0\t262144", "Noto Sans"), None);
    assert_eq!(parse_fc_faces("", "Noto Sans"), None);
    assert_eq!(parse_fc_faces("Other\tRegular\t80\t0\t0", "Noto Sans"), None);
}

/// Fontconfig's own scale, including the fractions it reports, read as
/// the OpenType weights a renderer picks faces by.
#[test]
fn fontconfig_weights_read_as_open_type_ones() {
    for (fontconfig, weight) in [
        ("0", 100),
        ("40", 200),
        ("50", 300),
        ("55", 310),
        ("75", 350),
        ("80", 400),
        ("100", 500),
        ("152", 565),
        ("180", 600),
        ("186.4", 632),
        ("200", 700),
        ("205", 800),
        ("210", 900),
        // Past the scale, and a fraction inside a stop.
        ("999", 900),
        ("79.5", 395),
    ] {
        assert_eq!(weight_class(fontconfig), Some(weight), "{fontconfig}");
    }
    assert_eq!(weight_class("[0 210]"), None, "a range is an axis, not one face's weight");
    assert_eq!(weight_class(""), None);
    assert_eq!(weight_class("bold"), None);
}

#[test]
fn weight_axes_are_cached_per_family() {
    let static_family = "Rex Test Static Family";
    assert_eq!(cached_weight_axis(static_family), None);
    remember_weight_axis(static_family, None);
    assert_eq!(cached_weight_axis(static_family), Some(None));

    let variable_family = "Rex Test Variable Family";
    remember_weight_axis(variable_family, Some((200, 800)));
    assert_eq!(cached_weight_axis("rex test variable family"), Some(Some((200, 800))));
}

/// A minimal sfnt with one `fvar` table holding a single `wght` axis.
fn sfnt_with_fvar(min: u16, max: u16) -> Vec<u8> {
    let fvar = fvar_table(min, max);
    let mut font = Vec::new();
    font.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    font.extend_from_slice(&1u16.to_be_bytes());
    font.extend_from_slice(&[0u8; 6]);
    font.extend_from_slice(b"fvar");
    font.extend_from_slice(&0u32.to_be_bytes());
    font.extend_from_slice(&((12 + 16) as u32).to_be_bytes());
    font.extend_from_slice(&(fvar.len() as u32).to_be_bytes());
    font.extend_from_slice(&fvar);
    font
}

fn fvar_table(min: u16, max: u16) -> Vec<u8> {
    let fixed = |value: u16| i32::from(value) << 16;
    let mut table = Vec::new();
    table.extend_from_slice(&1u16.to_be_bytes());
    table.extend_from_slice(&0u16.to_be_bytes());
    table.extend_from_slice(&16u16.to_be_bytes());
    table.extend_from_slice(&2u16.to_be_bytes());
    table.extend_from_slice(&1u16.to_be_bytes());
    table.extend_from_slice(&20u16.to_be_bytes());
    table.extend_from_slice(&0u16.to_be_bytes());
    table.extend_from_slice(&8u16.to_be_bytes());
    table.extend_from_slice(b"wght");
    table.extend_from_slice(&fixed(min).to_be_bytes());
    table.extend_from_slice(&fixed(400).to_be_bytes());
    table.extend_from_slice(&fixed(max).to_be_bytes());
    table.extend_from_slice(&0u16.to_be_bytes());
    table.extend_from_slice(&256u16.to_be_bytes());
    table
}

fn ttc(faces: Vec<Vec<u8>>) -> Vec<u8> {
    let mut collection = Vec::new();
    collection.extend_from_slice(b"ttcf");
    collection.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    collection.extend_from_slice(&(faces.len() as u32).to_be_bytes());
    let mut offset = 12 + 4 * faces.len() as u32;
    for face in &faces {
        collection.extend_from_slice(&offset.to_be_bytes());
        offset += face.len() as u32;
    }
    for face in faces {
        collection.extend_from_slice(&face);
    }
    collection
}

#[test]
fn edited_ghostty_theme_round_trips_all_terminal_colors() {
    let name = "Midnight Slate";
    let mut edited = Theme {
        name: name.into(),
        bg: 0x10141a,
        fg: 0xe6edf3,
        cursor: 0x3b82f6,
        cursor_text: 0x010203,
        cursor_text_explicit: true,
        selection: 0x264f78,
        selection_text: 0xf5eedc,
        selection_tinted: false,
        ..Theme::kiln()
    };
    for (i, c) in edited.ansi.iter_mut().enumerate() {
        *c = i as u32 * 0x10203;
    }
    let edited = themes::recolor(&edited);
    let content = format_ghostty_theme(&edited);
    assert_eq!(content.lines().count(), 23);
    assert!(content.contains("palette-generate = true\n"));
    assert!(!content.contains(themes::FROZEN_PALETTE_BEGIN));
    assert!(!content.contains(themes::EXTENDED_PALETTE_OPT_OUT));
    assert_eq!(themes::parse(name, &content), edited);

    let dir = tempfile::tempdir().unwrap();
    let saved = save_custom_theme(dir.path(), name, &content, None).unwrap();
    assert_eq!(read_theme_import(&saved).unwrap(), (name.to_owned(), edited, content));
}

#[test]
fn formatting_a_partial_theme_preserves_inherited_selection_and_cursor_ink() {
    let name = "Partial";
    let theme = themes::parse(name, "background = #151515\nselection-background = #abcdef\n");
    let content = format_ghostty_theme(&theme);
    assert!(!content.contains("selection-foreground"));
    assert!(!content.contains("cursor-text"));
    assert_eq!(themes::parse(name, &content), theme);
}

#[test]
fn formatting_a_disabled_frozen_palette_keeps_the_base_and_sorted_overrides_separate() {
    let mut theme = themes::parse("Frozen", "background = #151515\nforeground = #dddddd\npalette-generate = true\n");
    let base = theme.extended_colors();
    theme.extended.regenerate = false;
    theme.extended.enabled = false;
    theme.extended.frozen_base = Some(Box::new(base));
    theme.extended.overrides.extend([(255, 0xabcdef), (232, 0xfedcba), (16, 0x123456), (231, 0x654321)]);
    let content = format_ghostty_theme(&theme);
    assert!(content.contains("palette-generate = false\n# rex-gui-extended-palette = false\n"));
    let (block, authored) = content.split_once("# rex-gui-frozen-palette-end\n").unwrap();
    let (_, baseline) = block.split_once("# rex-gui-frozen-palette-begin\n").unwrap();
    assert_eq!(baseline.lines().count(), 240);
    assert_eq!(authored, "palette = 16=#123456\npalette = 231=#654321\npalette = 232=#fedcba\npalette = 255=#abcdef\n",);
    assert_eq!(themes::parse(&theme.name, &content), theme);
}

#[test]
fn ghostty_import_keeps_a_sparse_extended_only_file_as_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Sparse");
    let text = "palette = 16=#123456\npalette = 255=#ABCDEF\npalette = 256=#FFFFFF\nbackground-opacity = 0.9\n";
    fs::write(&path, text).unwrap();
    let (name, theme, content) = read_theme_import(&path).unwrap();
    assert_eq!(name, "Sparse");
    assert_eq!(content, text);
    assert_eq!(theme.extended_colors()[0], 0x123456);
    assert_eq!(theme.extended_colors()[239], 0xabcdef);
    assert_eq!(theme.extended.overrides.len(), 2);
}

#[test]
fn theme_file_reads_require_regular_files() {
    use rustix::fs::{CWD, Mode, mkfifoat};

    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("Fifo");
    mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
    for path in [dir.path(), fifo.as_path(), Path::new("/dev/null")] {
        assert_eq!(read_theme_file(path).unwrap_err(), "Not a regular theme file.", "{path:?}");
    }
    assert_eq!(read_theme_import(&fifo).unwrap_err(), "Not a regular theme file.");
}

#[test]
fn theme_file_reads_bound_size_and_require_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Bounded");
    let at_limit = "a".repeat(MAX_THEME_FILE_BYTES as usize);
    fs::write(&path, &at_limit).unwrap();
    assert_eq!(read_theme_file(&path).unwrap(), at_limit);

    fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b"a").unwrap();
    assert_eq!(read_theme_import(&path).unwrap_err(), "Theme file exceeds the 1 MiB limit.");
    fs::write(&path, [0xff]).unwrap();
    assert!(read_theme_file(&path).is_err());
}

#[test]
fn custom_theme_saving_validates_names_and_requires_overwrite_consent() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().join("themes");
    for name in ["../evil", "a/b", "a\\b", "   ", "\0", "Kiln", " Paper "] {
        assert!(save_custom_theme(&dir, name, "old", None).is_err(), "{name:?}");
    }
    assert!(!dir.exists());

    let saved = save_custom_theme(&dir, "Midnight Slate", "old", None).unwrap();
    assert!(is_custom_theme_in(&dir, "Midnight Slate"));
    assert!(!is_custom_theme_in(&dir, "Missing"));
    assert!(save_custom_theme(&dir, "Midnight Slate", "new", None).unwrap_err().contains("already exists"));
    assert_eq!(fs::read_to_string(&saved).unwrap(), "old");

    let original = dir.with_file_name("original");
    fs::hard_link(&saved, &original).unwrap();
    let version = ThemeFileVersion::at(&saved).unwrap();
    assert_eq!(save_custom_theme(&dir, "Midnight Slate", "new", version).unwrap(), saved);
    assert!(save_custom_theme(&dir, "Midnight Slate", "stale", version).unwrap_err().contains("changed on disk"));
    assert_eq!(fs::read_to_string(&saved).unwrap(), "new");
    assert_eq!(fs::read_to_string(&original).unwrap(), "old");

    fs::write(dir.join("Paper"), "old").unwrap();
    fs::create_dir(dir.join("Directory")).unwrap();
    std::os::unix::fs::symlink(&original, dir.join("Link")).unwrap();
    for name in ["Paper", "Directory", "Link", "../original"] {
        assert!(!is_custom_theme_in(&dir, name));
        assert!(save_custom_theme(&dir, name, "new", ThemeFileVersion::at(&dir.join(name)).unwrap()).is_err());
    }
    assert_eq!(fs::read_to_string(&original).unwrap(), "old");
}

#[test]
fn dot_prefixed_theme_destinations_are_rejected_but_interior_dots_work() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("themes");
    let content = "background = #123456\nforeground = #ffffff\n";
    for name in [".Night", " .Night ", ".", "..", ".rex-theme-example"] {
        assert_eq!(sanitize_theme_name(name), Err("Theme names cannot start with a dot."), "{name:?}");
        assert_eq!(save_custom_theme(&dest, name, content, None).unwrap_err(), "Theme names cannot start with a dot.");
    }
    assert!(!dest.exists());

    let saved = save_custom_theme(&dest, "Night.v2", content, None).unwrap();
    assert_eq!(saved.file_name().unwrap(), "Night.v2");
    assert_eq!(themes::load(saved.to_str().unwrap()).unwrap().bg, 0x123456);
}

#[test]
fn dot_prefixed_theme_imports_reject_the_name_before_reading_contents() {
    let dir = tempfile::tempdir().unwrap();
    for filename in [".Night", ".Night.itermcolors"] {
        let path = dir.path().join(filename);
        fs::write(&path, "not a theme").unwrap();
        assert_eq!(read_theme_import(&path).unwrap_err(), "Theme names cannot start with a dot.", "{filename}");
        assert_eq!(fs::read_to_string(path).unwrap(), "not a theme");
    }
}

#[test]
fn theme_saves_stage_through_a_hidden_temp_file() {
    let dir = tempfile::tempdir().unwrap();
    let temp = temp_theme_file(dir.path()).unwrap();
    let name = temp.path().file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with(".rex-theme-"), "{name}");
}

#[test]
fn refusing_to_save_an_unreadably_large_theme_leaves_the_original_alone() {
    let dir = tempfile::tempdir().unwrap();
    let saved = save_custom_theme(dir.path(), "Theme", "old", None).unwrap();
    let version = ThemeFileVersion::at(&saved).unwrap();
    let large = "a".repeat(MAX_THEME_FILE_BYTES as usize + 1);
    assert!(save_custom_theme(dir.path(), "Theme", &large, version).unwrap_err().contains("1 MiB limit"));
    assert_eq!(read_theme_file(&saved).unwrap(), "old");
}

#[test]
fn iterm_xml_import_maps_colors_and_uses_appearance_fallbacks() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Background Color</key>
    <dict>
        <key>Alpha Component</key><real>1</real>
        <key>Blue Component</key><real>0.9</real>
        <key>Color Space</key><string>sRGB</string>
        <key>Green Component</key><real>0.95</real>
        <key>Red Component</key><real>1</real>
    </dict>
    <key>Cursor Color</key>
    <dict>
        <key>Red Component</key><real>0.1</real>
        <key>Green Component</key><real>0.2</real>
        <key>Blue Component</key><real>0.5</real>
    </dict>
    <key>Cursor Text Color</key>
    <dict>
        <key>Red Component</key><integer>1</integer>
        <key>Green Component</key><real>0.5</real>
        <key>Blue Component</key><integer>0</integer>
    </dict>
    <key>Selection Color</key>
    <dict>
        <key>Red Component</key><integer>0</integer>
        <key>Green Component</key><real>0.5</real>
        <key>Blue Component</key><integer>1</integer>
    </dict>
    <key>Selected Text Color</key>
    <dict>
        <key>Red Component</key><integer>1</integer>
        <key>Green Component</key><integer>1</integer>
        <key>Blue Component</key><integer>1</integer>
    </dict>
    <key>Ansi 0 Color</key>
    <dict>
        <key>Red Component</key><real>0.5</real>
        <key>Green Component</key><integer>0</integer>
        <key>Blue Component</key><integer>1</integer>
    </dict>
    <key>Ansi 1 Color</key>
    <dict>
        <key>Red Component</key><real>NaN</real>
        <key>Green Component</key><integer>0</integer>
        <key>Blue Component</key><integer>0</integer>
    </dict>
    <key>Ansi 15 Color</key>
    <dict>
        <key>Red Component</key><integer>1</integer>
        <key>Green Component</key><real>0.25</real>
        <key>Blue Component</key><integer>0</integer>
    </dict>
</dict>
</plist>"#;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Synthetic.iTermColors");
    fs::write(&source, xml).unwrap();
    let (name, theme, content) = read_theme_import(&source).unwrap();
    assert_eq!(name, "Synthetic");
    assert!(!theme.dark);
    assert_eq!((theme.bg, theme.fg), (0xfff2e6, Theme::paper().fg));
    assert_eq!((theme.cursor, theme.cursor_text), (0x1a3380, 0xff8000));
    assert_eq!((theme.selection, theme.selection_text), (0x0080ff, 0xffffff));
    let mut ansi = Theme::paper().ansi;
    ansi[0] = 0x8000ff;
    ansi[15] = 0xff4000;
    assert_eq!(theme.ansi, ansi);
    assert_eq!(themes::parse(&name, &content), theme);
    assert_eq!(fs::read_to_string(source).unwrap(), xml);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn iterm_theme_import_preserves_missing_cursor_and_selection_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Partial.itermcolors");
    fs::write(
        &path,
        "<plist><dict><key>Selection Color</key><dict>\
            <key>Red Component</key><real>0.5</real>\
            <key>Green Component</key><integer>0</integer>\
            <key>Blue Component</key><integer>1</integer>\
        </dict></dict></plist>",
    )
    .unwrap();
    let (name, theme, content) = read_theme_import(&path).unwrap();
    assert_eq!(theme.selection, 0x8000ff);
    assert!(theme.selection_tinted);
    assert!(!theme.cursor_text_explicit);
    assert_eq!(themes::parse(&name, &content), theme);
}

#[test]
fn import_rejects_invalid_colors_and_external_xml_entities() {
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in [
        ("Invalid Ghostty", "foreground = #wrong!\n# palette = 1=#123456\n"),
        ("Unrelated Ghostty", "font-size = 12\n"),
        ("Invalid.itermcolors", "<plist><dict><key>Background Color</key><string>invalid</string></dict></plist>"),
        ("Broken.itermcolors", "<plist><dict>"),
        (
            "External.itermcolors",
            r#"<!DOCTYPE plist [<!ENTITY color SYSTEM "file:///not-a-theme">]>
                <plist><dict><key>Background Color</key>&color;</dict></plist>"#,
        ),
    ] {
        let path = dir.path().join(name);
        fs::write(&path, content).unwrap();
        assert!(read_theme_import(&path).is_err(), "{name}");
    }
}

#[tokio::test]
async fn only_a_missing_or_refused_direct_unix_connect_means_no_listener() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    let dir = crate::test_socket::socket_dir(&["status.sock"]);
    let socket = dir.path().join("status.sock");
    let endpoint = socket.to_str().unwrap();
    let probe = || async {
        rex_core::control::Control::connect_as(endpoint, "fixture").await.err().expect("probe should fail")
    };
    for kind in [ErrorKind::NotFound, ErrorKind::ConnectionRefused] {
        if kind == ErrorKind::ConnectionRefused {
            drop(UnixListener::bind(&socket).unwrap());
        }
        let error = probe().await.context("inspect server");
        assert_eq!(server::unix_connect_error_kind(&error), Some(kind));
        assert_eq!(error.root_cause().downcast_ref::<std::io::Error>().unwrap().kind(), kind);
        assert_eq!(ServerLiveLoad::from_error(&error).label(), "No listener");
    }

    std::fs::remove_file(&socket).unwrap();
    let listener = UnixListener::bind(&socket).unwrap();
    for (status, label) in [("403 Forbidden", "Access denied"), ("404 Not Found", "Status unknown")] {
        let respond = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0; 1024];
            let _ = stream.read(&mut buf).await.unwrap();
            stream.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n").as_bytes()).await.unwrap();
        };
        let (error, ()) = tokio::join!(probe(), respond);
        assert_eq!(server::unix_connect_error_kind(&error), None);
        let load = ServerLiveLoad::from_error(&error);
        assert_eq!(load.label(), label);
        assert!(matches!(load, ServerLiveLoad::Unavailable { message, .. } if message.contains(&status[..3])));
    }
    for (kind, label) in [
        (ErrorKind::NotFound, "Status unknown"),
        (ErrorKind::ConnectionRefused, "Status unknown"),
        (ErrorKind::PermissionDenied, "Access denied"),
        (ErrorKind::TimedOut, "Timed out"),
    ] {
        let late = anyhow::Error::new(std::io::Error::from(kind)).context("after Unix connect");
        assert_eq!(server::unix_connect_error_kind(&late), None);
        assert_eq!(ServerLiveLoad::from_error(&late).label(), label);
    }
}

#[test]
fn changed_and_revoked_ssh_keys_keep_the_host_key_warning() {
    for (problem, detail) in
        [(SshProblem::ChangedHostKey, "host key has changed"), (SshProblem::RevokedHostKey, "host key is revoked")]
    {
        let err = anyhow::Error::new(SshError { host: "fixture".into(), problem }).context("connect to Rex");
        let load = ServerLiveLoad::from_error(&err);
        assert_eq!(load.label(), "Status unknown");
        assert!(matches!(load, ServerLiveLoad::Unavailable { message, .. } if message.contains(detail)));
    }
}

#[tokio::test]
async fn incompatible_welcome_preserves_the_reported_api_range() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        Message,
        handshake::server::{Request, Response},
    };

    let dir = crate::test_socket::socket_dir(&["old.sock"]);
    let socket = dir.path().join("old.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let old = API_MIN_REVISION - 1;
    let respond = async {
        let (stream, _) = listener.accept().await.unwrap();
        #[allow(clippy::result_large_err)]
        let mut ws = tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
            response.headers_mut().insert("Sec-WebSocket-Protocol", control::CONTROL_SUBPROTOCOL.parse().unwrap());
            Ok(response)
        })
        .await
        .unwrap();
        let _hello = ws.next().await.unwrap().unwrap();
        let welcome = serde_json::json!({
            "type": "welcome", "protocol": control::CONTROL_SUBPROTOCOL,
            "api_revision": old, "api_min_revision": old, "api_server_revision": old
        });
        ws.send(Message::text(welcome.to_string())).await.unwrap();
    };
    let (result, ()) = tokio::join!(control::Control::connect_as(socket.to_str().unwrap(), "fixture"), respond);
    let load = ServerLiveLoad::from_error(&result.err().expect("incompatible welcome"));
    assert_eq!(load.label(), "Incompatible server");
    assert_eq!(load.compatibility(), ServerCompatibility::Unqualified(old));
    assert!(matches!(load, ServerLiveLoad::Unavailable { message, .. } if message.contains(&format!("r{old}–r{old}"))));
}

#[test]
fn server_snapshot_respects_explicit_endpoint() {
    let socket = "unix:///fixture/custom.sock";
    let snap = ServerSnapshot::detect(Some(socket));
    assert_eq!(snap.local_endpoint, socket);
    assert_eq!(snap.remote_address, None);

    for endpoint in ["https://rex.ts.net", "wss://rex.ts.net", "rex.ts.net:443", "ssh://pair-test.local"] {
        let remote = ServerSnapshot::detect(Some(endpoint));
        assert_eq!(remote.local_endpoint, endpoint);
        assert_eq!(remote.remote_address.as_deref(), Some(endpoint));
        assert_eq!(remote.pairing, Err(NOT_HERE));
    }
}

fn server_info_with_installation(installed: Option<InstalledBinary>) -> ServerLiveInfo {
    ServerLiveInfo {
        status: rex_core::session::ServerStatus { pid: 42, ..Default::default() },
        version: Some(rex_core::session::ServerVersion {
            rex_version: "0.1.0-preview.25".into(),
            ..Default::default()
        }),
        negotiated_revision: Some(24),
        whoami: None,
        installed,
        pairing: None,
    }
}

#[test]
fn server_version_row_only_adds_a_distinct_local_installation() {
    use super::super::server_binary::InstalledVersion;

    let path = Path::new("/opt/rex/bin/rex");
    let local =
        |version| server_info_with_installation(Some(InstalledBinary { path: path.into(), version, image: None }));
    let same = local(InstalledVersion::Version("0.1.0-preview.25".into()));
    assert!(same.installed_row().is_none());
    let upgraded = local(InstalledVersion::Version("0.1.0-snapshot.2683".into()));
    assert_eq!(upgraded.installed_row(), Some((path, "0.1.0-snapshot.2683")));
    assert_eq!(local(InstalledVersion::Removed).installed_row(), Some((path, "Removed since the server started")));
    assert_eq!(local(InstalledVersion::Unknown).installed_row(), Some((path, "Unknown")));

    // Remote peers can report a PID too, but have no validated local executable.
    let remote = server_info_with_installation(None);
    assert_eq!(remote.running_version(), same.running_version());
    assert!(remote.installed_row().is_none());
}

#[test]
fn server_compatibility_uses_negotiated_revision_and_only_explicit_refusals() {
    let compatible = |server_revision, negotiated_revision| {
        ServerLiveLoad::Ready(Box::new(ServerLiveInfo {
            status: rex_core::session::ServerStatus::default(),
            version: Some(rex_core::session::ServerVersion { api_revision: server_revision, ..Default::default() }),
            negotiated_revision,
            whoami: None,
            installed: None,
            pairing: None,
        }))
        .compatibility()
    };
    let ready = |negotiated_revision| compatible(31, negotiated_revision);
    assert_eq!(compatible(31, Some(31)), ServerCompatibility::Full);
    assert_eq!(compatible(41, Some(41)), ServerCompatibility::Full);
    assert_eq!(compatible(40, Some(40)), ServerCompatibility::Full);
    assert_eq!(compatible(39, Some(39)), ServerCompatibility::Full);
    assert_eq!(compatible(37, Some(37)), ServerCompatibility::Full);
    assert_eq!(compatible(39, Some(33)), ServerCompatibility::Full);
    assert_eq!(compatible(31, Some(30)), ServerCompatibility::Limited(30));
    assert_eq!(compatible(31, Some(28)), ServerCompatibility::Limited(28));
    assert_eq!(compatible(27, Some(27)).label(), "Compatible with fewer features (API r27)");
    let unavailable = |unqualified_revision| {
        ServerLiveLoad::Unavailable {
            message: "Could not connect".to_owned(),
            reason: ServerCheckFailure::Incompatible(unqualified_revision),
        }
        .compatibility()
    };
    assert_eq!(ready(Some(API_REVISION)), ServerCompatibility::Full);
    assert_eq!(ready(Some(API_MIN_REVISION)), ServerCompatibility::Limited(API_MIN_REVISION));
    assert_eq!(ready(Some(24)).label(), "Compatible with fewer features (API r24)");
    assert_eq!(unavailable(Some(API_MIN_REVISION - 1)), ServerCompatibility::Unqualified(API_MIN_REVISION - 1));
    assert_eq!(unavailable(Some(API_MIN_REVISION)), ServerCompatibility::Unknown);
    assert_eq!(unavailable(None), ServerCompatibility::Unknown);
    assert_eq!(ready(None), ServerCompatibility::Unknown);
    assert_eq!(ready(Some(API_MIN_REVISION - 1)), ServerCompatibility::Unqualified(API_MIN_REVISION - 1));
    assert_eq!(ready(Some(API_REVISION)).label(), "Fully compatible with the current app version");
    assert_eq!(
        ready(Some(API_MIN_REVISION)).label(),
        format!("Compatible with fewer features (API r{API_MIN_REVISION})")
    );
    assert_eq!(
        unavailable(Some(API_MIN_REVISION - 1)).label(),
        format!("Not qualified (server API r{}; requires r{API_MIN_REVISION} or newer)", API_MIN_REVISION - 1)
    );
}

#[test]
fn server_uptime_wording_and_refresh_boundaries() {
    let timestamp = "2026-01-01T00:00:00Z";
    let start = crate::activity::parse_rfc3339(timestamp).unwrap();
    for (seconds, label) in [
        (0, "Running for 0s"),
        (59, "Running for 59s"),
        (60, "Running for 1m"),
        (3_599, "Running for 59m"),
        (3_600, "Running for 1h 0m"),
        (5_880, "Running for 1h 38m"),
        (93_660, "Running for 1d 2h 1m"),
    ] {
        assert_eq!(format_server_uptime(timestamp, start + Duration::from_secs(seconds)), label);
    }
    assert_eq!(format_server_uptime("invalid", start), "Running");
    assert_eq!(format_server_uptime(timestamp, start - Duration::from_secs(1)), "Running");
    for (elapsed_ms, next_ms) in [(59_750, 250), (60_000, 60_000), (3_599_500, 500), (86_400_000, 60_000)] {
        let now = start + Duration::from_millis(elapsed_ms);
        assert_eq!(next_server_uptime_update(start, now), Duration::from_millis(next_ms));
    }
}

#[test]
fn stop_confirmation_separates_consequences_from_socket_and_session_count() {
    let endpoint = "unix:///run/user/1000/rex/test.sock";
    let (title, button, danger, body) = server_confirm_copy(ServerAction::Stop, endpoint);
    assert_eq!(title, "Stop the Rex Server?");
    assert_eq!(button, "Stop");
    assert!(danger);
    assert_eq!(
        body,
        "All processes running on Rex will be stopped. Anything you have running in your sessions will be lost."
    );
    assert_eq!(stop_server_target(endpoint, Some(1)), "/run/user/1000/rex/test.sock · 1 active session");
    assert_eq!(stop_server_target(endpoint, Some(2)), "/run/user/1000/rex/test.sock · 2 active sessions");
}

#[test]
fn no_server_over_ssh_has_its_own_status_and_message() {
    let target = rex_core::ssh::SshTarget::parse("lab-alpha@build-01.example.invalid").unwrap();
    let err = rex_core::ssh::no_server(&target, anyhow::anyhow!("handshake failed")).context("connect");
    assert_eq!(ServerCheckFailure::from_error(&err), ServerCheckFailure::NoServer);
    let load = ServerLiveLoad::from_error(&err);
    assert_eq!(load.label(), "No server");
    let ServerLiveLoad::Unavailable { message, .. } = load else { panic!("{load:?}") };
    assert_eq!(message, "No Rex server answered at its default socket on build-01.example.invalid.");
}

#[test]
fn ssh_start_copy_names_the_host_and_socket() {
    let message = ssh_start_message("build-01.example.invalid", "/run/user/1001/rex/server.sock");
    assert_eq!(
        message,
        "Start a Rex server on build-01.example.invalid at /run/user/1001/rex/server.sock. Nothing already at that \
         path will be replaced."
    );
}

#[test]
fn tailscale_confirm_copy_names_endpoint_and_consequences_for_every_action() {
    let endpoint = "/run/user/1000/rex/test.sock";
    let actions = [
        ServerAction::TailscaleEnable,
        ServerAction::TailscaleDisable,
        ServerAction::TailscaleSetLimitAccess { limit_to_account: true },
        ServerAction::TailscaleSetLimitAccess { limit_to_account: false },
        ServerAction::TailscaleLogin,
        ServerAction::TailscaleLogout,
        ServerAction::TailscaleRename,
    ];
    for action in actions {
        let (title, button, _, body) = server_confirm_copy(action, endpoint);
        assert!(!title.is_empty());
        assert!(!button.is_empty());
        assert!(body.contains(endpoint), "{action:?} missing endpoint in: {body}");
    }
}

#[test]
fn a_network_plugin_rule_leaves_the_pairing_policy_alone() {
    let rule = |allowed: bool| {
        if allowed {
            serde_json::json!({"allowed": true})
        } else {
            serde_json::json!({"allowed": false, "cause": "key", "key": "allow_network_plugins",
                               "reason": "allow_network_plugins is false in the device policy"})
        }
    };
    for pairing in [
        serde_json::json!({"allowed": true}),
        serde_json::json!({"allowed": false, "cause": "key", "key": "allow_pairing", "reason": "Pairing is off."}),
    ] {
        let status =
            serde_json::json!({"device_policy": {"managed": true, "managed_by": "Lab Alpha", "pairing": pairing}});
        let expected = PairingPolicy::parse(&status).unwrap();
        for plugins in
            [rule(true), rule(false), serde_json::json!({"allowed": false}), serde_json::json!("future-shape")]
        {
            let mut extended = status.clone();
            extended["device_policy"]["network_plugins"] = plugins;
            assert_eq!(PairingPolicy::parse(&extended).as_ref(), Some(&expected));
        }
    }
}
