//! Checks the fade policy used by stage paint.

use std::time::Instant;

use super::{PaneFade, sample_window_fade};
use crate::{
    motion::{Feel, Spring, Style},
    settings::{Fade, Settings},
};

#[test]
fn window_fade_switch_and_activation_apply_on_the_first_paint_with_motion_off() {
    let mut spring = Spring::new(0.0, Feel::Quick);
    let now = Instant::now();
    let mut sample = |enabled, active| sample_window_fade(&mut spring, enabled, Some(active), Style::Off, now);
    assert_eq!(sample(false, false), 0.0);
    assert_eq!(sample(true, false), 1.0);
    assert_eq!(sample(false, false), 0.0);
    assert_eq!(sample(true, false), 1.0);
    assert_eq!(sample(true, true), 0.0);
}

#[test]
fn hidden_paint_preserves_the_window_fade_until_focus_is_visible() {
    for initial in [0.0, 1.0] {
        let mut spring = Spring::new(initial, Feel::Quick);
        let now = Instant::now();
        assert_eq!(sample_window_fade(&mut spring, true, None, Style::Natural, now), initial);
        assert!(spring.settled());
        let back = now + std::time::Duration::from_secs(1);
        assert_eq!(sample_window_fade(&mut spring, true, Some(initial == 0.0), Style::Natural, back), initial);
    }
}

#[test]
fn separate_opacities_compose_to_the_requested_strengths() {
    for (content, surface) in [(20, 60), (60, 20), (0, 0), (100, 0)] {
        let settings =
            Settings { inactive_content_opacity: content, inactive_surface_opacity: surface, ..Settings::default() };
        for (dark, share) in [(true, 1.0), (false, 0.6)] {
            for dim in [0.0, 0.5, 1.0] {
                let fade = PaneFade::new(&settings, dark, dim, 0.0);
                for (opacity, extra) in [(content, fade.content), (surface, fade.surface)] {
                    let total = fade.veil + extra * (1.0 - fade.veil);
                    let expected = f32::from(100 - opacity) / 100.0 * share * dim;
                    assert!((total - expected).abs() < 1e-6, "{fade:?}: {total} != {expected}");
                }
            }
        }
    }
}

#[test]
fn fully_faded_terminals_keep_the_header_veil_translucent() {
    let settings = Settings { inactive_content_opacity: 0, inactive_surface_opacity: 0, ..Settings::default() };
    let fade = PaneFade::new(&settings, true, 1.0, 0.0);
    assert_eq!(fade.veil, 1.0);
    assert_eq!(fade.header_veil(), 0.6);
}

#[test]
fn pane_fade_uses_the_stronger_dim_in_each_mode() {
    let mut spring = Spring::new(0.0, Feel::Quick);
    let now = Instant::now();
    let partial = sample_window_fade(&mut spring, true, Some(false), Style::Snappy, now);
    assert!(partial > 0.0 && partial < 1.0);
    let inactive = sample_window_fade(&mut spring, true, Some(false), Style::Off, now);
    for pane_fade in Fade::ALL {
        let (inactive_content_opacity, inactive_surface_opacity) = pane_fade.opacities(40);
        let settings = Settings { inactive_content_opacity, inactive_surface_opacity, ..Settings::default() };
        for (dark, amount) in [(true, 0.4), (false, 0.4 * 0.6)] {
            for (focus, window, larger) in [
                (0.0, 0.0, 0.0),
                (1.0, 0.0, 1.0),
                (0.0, inactive, 1.0),
                (1.0, inactive, 1.0),
                (partial / 2.0, partial, partial),
                (partial, partial / 2.0, partial),
                (partial, partial, partial),
            ] {
                let strength = larger * amount;
                let expected = match pane_fade {
                    Fade::Off => PaneFade::default(),
                    Fade::Surface => PaneFade { surface: strength, ..PaneFade::default() },
                    Fade::Content => PaneFade { content: strength, ..PaneFade::default() },
                    Fade::SurfaceContent => PaneFade { veil: strength, ..PaneFade::default() },
                };
                assert_eq!(
                    PaneFade::new(&settings, dark, focus, window),
                    expected,
                    "{pane_fade:?}, {dark}, {focus}, {window}"
                );
            }
        }
    }
}
