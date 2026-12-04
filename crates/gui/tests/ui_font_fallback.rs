#![cfg(target_os = "linux")]

use std::{fs, process::Command, sync::Arc};

use gpui::{Font, FontRun, FontStyle, FontWeight, PlatformTextSystem, RenderGlyphParams, TextSystem, font, point, px};
use gpui_wgpu::CosmicTextSystem;

const CHILD: &str = "REX_TEST_UI_FONT_FALLBACK";
const VARIABLE: &str = "Weight Test";
const STATIC: &str = "Static Weight Test";
const STATIC_BOLD: (&str, &[u8]) = ("bold.ttf", include_bytes!("fixtures/static-weight-bold-test.ttf"));

fn run_isolated(
    test: &str,
    expected_family: &str,
    sans_serif: &[&str],
    sans: &[&str],
    extra_fonts: &[(&str, &[u8])],
) -> anyhow::Result<()> {
    let scratch = tempfile::tempdir()?;
    let fonts = scratch.path().join("fonts");
    fs::create_dir(&fonts)?;
    fs::write(fonts.join("weight-test.ttf"), include_bytes!("fixtures/weight-test.ttf"))?;
    for (name, bytes) in extra_fonts {
        fs::write(fonts.join(name), bytes)?;
    }
    let alias = |name, families: &[&str]| {
        let prefer: String = families.iter().map(|family| format!("<family>{family}</family>")).collect();
        format!("<alias><family>{name}</family><prefer>{prefer}</prefer></alias>")
    };
    let config = scratch.path().join("fonts.conf");
    fs::write(
        &config,
        format!(
            r#"<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig>
  <dir prefix="relative">fonts</dir>
  <cachedir prefix="xdg">fontconfig</cachedir>
  {}
  {}
</fontconfig>"#,
            alias("sans-serif", sans_serif),
            alias("sans", sans),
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
        "isolated font test failed (expected {expected_family}, sans-serif order {sans_serif:?}):\n{}\n{}",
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
        let fonts = [("regular.ttf", &include_bytes!("fixtures/static-weight-regular-test.ttf")[..]), STATIC_BOLD];
        for order in [[STATIC, VARIABLE], [VARIABLE, STATIC]] {
            // Keep `sans` ranked separately so an unescaped pattern can't pass by accident.
            run_isolated(
                "ui_fallback_follows_fontconfig_sans_serif_order",
                order[0],
                &order,
                &[VARIABLE, STATIC],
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
            &order,
            &order,
            &[("thin.ttf", include_bytes!("fixtures/static-weight-thin-test.ttf")), STATIC_BOLD],
        )
    }
}

fn assert_regular_family(expected_family: &str) -> anyhow::Result<()> {
    let system = Arc::new(CosmicTextSystem::new("IBM Plex Sans"));
    let expected = system.font_id(&font(expected_family.to_owned()))?;
    let ui = TextSystem::new(system.clone()).resolve_font(&Font::default());
    assert_eq!(system.font_weight_and_style(ui)?, (FontWeight::NORMAL, FontStyle::Normal));
    let m_advance = |id| system.advance(id, system.glyph_for_char(id, 'm').unwrap());
    assert_eq!(m_advance(ui)?, m_advance(expected)?, "expected regular UI text from {expected_family}");
    Ok(())
}

#[test]
fn missing_plex_preserves_ui_weight() -> anyhow::Result<()> {
    if std::env::var_os(CHILD).is_none() {
        return run_isolated(
            "missing_plex_preserves_ui_weight",
            VARIABLE,
            &["Lilex", VARIABLE],
            &["Lilex", VARIABLE],
            &[("regular-only-test.ttf", include_bytes!("fixtures/regular-only-test.ttf"))],
        );
    }

    let system = Arc::new(CosmicTextSystem::new("IBM Plex Sans"));
    assert_eq!(system.all_font_names(), ["Lilex", "Weight Test"]);
    assert!(system.font_id(&font("IBM Plex Sans")).is_err());
    let installed_preference = CosmicTextSystem::new("Lilex");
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
