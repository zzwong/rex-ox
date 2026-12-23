#![cfg(target_os = "linux")]

use std::{borrow::Cow, fs, process::Command, sync::Arc, time::Duration};

use gpui::{Font, FontRun, FontStyle, FontWeight, PlatformTextSystem, RenderGlyphParams, TextSystem, font, point, px};
use gpui_wgpu::CosmicTextSystem;

const CHILD: &str = "REX_TEST_UI_FONT_FALLBACK";
const VARIABLE: &str = "Weight Test";
const VARIABLE_FONT: (&str, &[u8]) = ("weight-test.ttf", include_bytes!("fixtures/weight-test.ttf"));
const STATIC: &str = "Static Weight Test";
const STATIC_BOLD: (&str, &[u8]) = ("bold.ttf", include_bytes!("fixtures/static-weight-bold-test.ttf"));
const STATIC_REGULAR: (&str, &[u8]) = ("regular.ttf", include_bytes!("fixtures/static-weight-regular-test.ttf"));
const STATIC_SEMIBOLD: (&str, &[u8]) = ("semibold.ttf", include_bytes!("fixtures/static-weight-semibold-test.ttf"));
const PREFERRED_BOLD: &[u8] = include_bytes!("fixtures/preferred-ui-bold-test.ttf");

const REGULAR_ONLY: (&str, &[u8]) = ("regular-only-test.ttf", include_bytes!("fixtures/regular-only-test.ttf"));

/// These tests check which font is chosen, so a busy machine must not cut the Fontconfig lookup short.
fn load_system_fonts(preferred_ui_family: &str) -> CosmicTextSystem {
    CosmicTextSystem::new_with_fontconfig_budget(preferred_ui_family, Duration::from_secs(60))
}

/// Loads the fonts as if Fontconfig had not answered in time.
fn load_system_fonts_without_fontconfig() -> CosmicTextSystem {
    CosmicTextSystem::new_with_fontconfig_budget("IBM Plex Sans", Duration::ZERO)
}

fn run_isolated(
    test: &str,
    expected_family: &str,
    aliases: &[(&str, &[&str])],
    font_files: &[(&str, &[u8])],
) -> anyhow::Result<()> {
    let scratch = tempfile::tempdir()?;
    let fonts = scratch.path().join("fonts");
    fs::create_dir(&fonts)?;
    for (name, bytes) in font_files {
        fs::write(fonts.join(name), bytes)?;
    }
    let aliases_xml: String = aliases
        .iter()
        .map(|(name, families)| {
            let prefer: String = families.iter().map(|family| format!("<family>{family}</family>")).collect();
            format!("  <alias><family>{name}</family><prefer>{prefer}</prefer></alias>\n")
        })
        .collect();
    let config = scratch.path().join("fonts.conf");
    fs::write(
        &config,
        format!(
            r#"<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig>
  <dir prefix="relative">fonts</dir>
  <cachedir prefix="xdg">fontconfig</cachedir>
{aliases_xml}</fontconfig>"#,
        ),
    )?;
    let result = Command::new(std::env::current_exe()?)
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, expected_family)
        .env("FONTCONFIG_FILE", &config)
        .env("XDG_CACHE_HOME", scratch.path().join("cache"))
        .output()?;
    assert!(
        result.status.success(),
        "isolated font test failed (expected {expected_family}, aliases {aliases:?}):\n{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(())
}

#[test]
fn ui_fallback_follows_fontconfig_sans_serif_order() -> anyhow::Result<()> {
    if let Ok(expected_family) = std::env::var(CHILD) {
        assert_regular_family(&expected_family)
    } else {
        let fonts = [VARIABLE_FONT, STATIC_REGULAR, STATIC_BOLD];
        for order in [[STATIC, VARIABLE], [VARIABLE, STATIC]] {
            // Keep `sans` ranked separately so an unescaped pattern can't pass by accident.
            run_isolated(
                "ui_fallback_follows_fontconfig_sans_serif_order",
                order[0],
                &[("sans-serif", &order), ("sans", &[VARIABLE, STATIC])],
                &fonts,
            )?;
        }
        Ok(())
    }
}

#[test]
fn ui_fallback_skips_a_family_with_thin_and_bold_but_no_regular() -> anyhow::Result<()> {
    if let Ok(expected_family) = std::env::var(CHILD) {
        assert_regular_family(&expected_family)
    } else {
        let order = [STATIC, VARIABLE];
        run_isolated(
            "ui_fallback_skips_a_family_with_thin_and_bold_but_no_regular",
            VARIABLE,
            &[("sans-serif", &order)],
            &[VARIABLE_FONT, ("thin.ttf", include_bytes!("fixtures/static-weight-thin-test.ttf")), STATIC_BOLD],
        )
    }
}

#[test]
fn ui_fallback_prefers_bold_over_semibold() -> anyhow::Result<()> {
    if let Ok(expected_family) = std::env::var(CHILD) {
        let system = Arc::new(load_system_fonts("IBM Plex Sans"));
        let bold = Font::default().bold();
        let ui = TextSystem::new(system.clone()).resolve_font(&bold);
        assert_eq!(system.font_weight_and_style(ui)?, (FontWeight::BOLD, FontStyle::Normal));
        assert_matching_advance(&system, ui, &font(expected_family).bold())
    } else {
        for alias in [VARIABLE, "weight  test"] {
            run_isolated(
                "ui_fallback_prefers_bold_over_semibold",
                VARIABLE,
                &[("sans-serif", &[STATIC, alias])],
                &[VARIABLE_FONT, STATIC_REGULAR, STATIC_SEMIBOLD],
            )?;
        }
        Ok(())
    }
}

#[test]
fn ui_fallback_keeps_semibold_if_no_family_has_bold() -> anyhow::Result<()> {
    if std::env::var_os(CHILD).is_some() {
        let system = Arc::new(load_system_fonts("IBM Plex Sans"));
        let ui = TextSystem::new(system.clone()).resolve_font(&Font::default().bold());
        assert_eq!(system.font_weight_and_style(ui)?, (FontWeight::SEMIBOLD, FontStyle::Normal));
        Ok(())
    } else {
        run_isolated(
            "ui_fallback_keeps_semibold_if_no_family_has_bold",
            STATIC,
            &[("sans-serif", &[STATIC])],
            &[STATIC_REGULAR, STATIC_SEMIBOLD],
        )
    }
}

#[test]
fn ui_fallback_keeps_semibold_sans_over_non_sans_bold() -> anyhow::Result<()> {
    if let Ok(expected_family) = std::env::var(CHILD) {
        let system = Arc::new(load_system_fonts("IBM Plex Sans"));
        let text_system = TextSystem::new(system.clone());
        let regular = text_system.resolve_font(&Font::default());
        assert_matching_advance(&system, regular, &font(expected_family.clone()))?;
        let bold = text_system.resolve_font(&Font::default().bold());
        assert_eq!(system.font_weight_and_style(bold)?, (FontWeight::SEMIBOLD, FontStyle::Normal));
        assert_matching_advance(&system, bold, &font(expected_family).bold())
    } else {
        for other in ["serif", "monospace"] {
            run_isolated(
                "ui_fallback_keeps_semibold_sans_over_non_sans_bold",
                STATIC,
                &[("sans-serif", &[STATIC]), (other, &[VARIABLE])],
                &[VARIABLE_FONT, STATIC_REGULAR, STATIC_SEMIBOLD],
            )?;
        }
        Ok(())
    }
}

#[test]
fn registering_the_preferred_ui_family_replaces_the_cached_fallback() -> anyhow::Result<()> {
    if let Ok(expected_family) = std::env::var(CHILD) {
        let system = Arc::new(load_system_fonts("IBM Plex Sans"));
        let text_system = TextSystem::new(system.clone());
        let bold = Font::default().bold();
        let initial = text_system.resolve_font(&bold);
        assert_matching_advance(&system, initial, &font(expected_family.clone()).bold())?;

        text_system.add_fonts(vec![Cow::Borrowed(STATIC_BOLD.1)])?;
        assert_eq!(text_system.resolve_font(&bold), initial);

        text_system.add_fonts(vec![Cow::Borrowed(PREFERRED_BOLD)])?;
        let preferred = text_system.resolve_font(&bold);
        assert_ne!(preferred, initial, "the UI still uses its startup fallback");
        assert_matching_advance(&system, preferred, &font("IBM Plex Sans").bold())?;
        // Existing layouts can still refer to the fallback ID.
        assert_matching_advance(&system, initial, &font(expected_family).bold())
    } else {
        run_isolated(
            "registering_the_preferred_ui_family_replaces_the_cached_fallback",
            VARIABLE,
            &[("sans-serif", &[VARIABLE])],
            &[VARIABLE_FONT],
        )
    }
}

#[test]
fn text_draws_when_no_gpui_fallback_family_is_installed() -> anyhow::Result<()> {
    if let Ok(expected_family) = std::env::var(CHILD) {
        for system in [load_system_fonts("IBM Plex Sans"), load_system_fonts_without_fontconfig()] {
            let system = Arc::new(system);
            let text_system = TextSystem::new(system.clone());
            let missing = text_system.resolve_font(&font("Not Installed"));
            assert_matching_advance(&system, missing, &font(expected_family.clone()))?;
            // gpui-component reads a different ID as proof that a family is installed.
            assert_eq!(text_system.resolve_font(&font("Also Not Installed")), missing);
            assert_eq!(text_system.resolve_font(&Font::default()), missing);
        }
        Ok(())
    } else {
        // Static Weight Test has no bold face, so the UI font lookup rejects it.
        for (family, file) in [(VARIABLE, VARIABLE_FONT), (STATIC, STATIC_REGULAR)] {
            run_isolated(
                "text_draws_when_no_gpui_fallback_family_is_installed",
                family,
                &[("sans-serif", &[family])],
                &[file],
            )?;
        }
        Ok(())
    }
}

#[test]
fn an_installed_gpui_fallback_family_comes_before_other_fonts() -> anyhow::Result<()> {
    if let Ok(expected_family) = std::env::var(CHILD) {
        for system in [load_system_fonts("IBM Plex Sans"), load_system_fonts_without_fontconfig()] {
            let system = Arc::new(system);
            let missing = TextSystem::new(system.clone()).resolve_font(&font("Not Installed"));
            assert_matching_advance(&system, missing, &font(expected_family.clone()))?;
        }
        Ok(())
    } else {
        run_isolated(
            "an_installed_gpui_fallback_family_comes_before_other_fonts",
            "Lilex",
            &[("sans-serif", &[STATIC])],
            &[STATIC_REGULAR, STATIC_BOLD, REGULAR_ONLY],
        )
    }
}

#[test]
fn no_installed_font_leaves_no_last_resort() -> anyhow::Result<()> {
    if std::env::var_os(CHILD).is_some() {
        assert!(load_system_fonts("IBM Plex Sans").last_resort_font_id(&Font::default()).is_none());
        Ok(())
    } else {
        run_isolated("no_installed_font_leaves_no_last_resort", "none", &[], &[])
    }
}

fn assert_regular_family(expected_family: &str) -> anyhow::Result<()> {
    let system = Arc::new(load_system_fonts("IBM Plex Sans"));
    let ui = TextSystem::new(system.clone()).resolve_font(&Font::default());
    assert_eq!(system.font_weight_and_style(ui)?, (FontWeight::NORMAL, FontStyle::Normal));
    assert_matching_advance(&system, ui, &font(expected_family.to_owned()))
}

fn assert_matching_advance(system: &CosmicTextSystem, ui: gpui::FontId, expected: &Font) -> anyhow::Result<()> {
    let expected_id = system.font_id(expected)?;
    let m_advance = |id| system.advance(id, system.glyph_for_char(id, 'm').unwrap());
    assert_eq!(m_advance(ui)?, m_advance(expected_id)?, "expected UI text from {}", expected.family);
    Ok(())
}

#[test]
fn missing_plex_preserves_ui_weight() -> anyhow::Result<()> {
    if std::env::var_os(CHILD).is_none() {
        return run_isolated(
            "missing_plex_preserves_ui_weight",
            VARIABLE,
            &[("sans-serif", &["Lilex", VARIABLE])],
            &[VARIABLE_FONT, REGULAR_ONLY],
        );
    }

    let system = Arc::new(load_system_fonts("IBM Plex Sans"));
    assert_eq!(system.all_font_names(), ["Lilex", "Weight Test"]);
    assert!(system.font_id(&font("IBM Plex Sans")).is_err());
    let installed_preference = load_system_fonts("Lilex");
    let preferred_id = installed_preference.font_id(&Font::default().bold())?;
    assert_eq!(installed_preference.font_weight_and_style(preferred_id)?, (FontWeight::NORMAL, FontStyle::Normal));
    let text_system = TextSystem::new(system.clone());
    let mut ink = Vec::new();
    for weight in [FontWeight::NORMAL, FontWeight::SEMIBOLD, FontWeight::BOLD] {
        let id = text_system.resolve_font(&Font { weight, ..Font::default() });
        assert_eq!(system.font_weight_and_style(id)?, (weight, FontStyle::Normal));
        let font_size = px(32.0);
        let layout = system.layout_line("m", font_size, &[FontRun { len: 1, font_id: id }]);
        assert_eq!(layout.runs[0].font_id, id);
        let params = RenderGlyphParams {
            font_id: id,
            glyph_id: layout.runs[0].glyphs[0].id,
            font_size,
            scale_factor: 1.0,
            subpixel_variant: point(0, 0),
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        let bounds = system.glyph_raster_bounds(&params)?;
        let (_, pixels) = system.rasterize_glyph(&params, bounds)?;
        ink.push(pixels.into_iter().map(u64::from).sum::<u64>());
    }
    assert!(ink.windows(2).all(|pair| pair[0] < pair[1]), "raster ink: {ink:?}");
    Ok(())
}
