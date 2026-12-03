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
fn pane_fade_uses_the_stronger_dim_in_each_mode() {
    let mut spring = Spring::new(0.0, Feel::Quick);
    let now = Instant::now();
    let partial = sample_window_fade(&mut spring, true, Some(false), Style::Snappy, now);
    assert!(partial > 0.0 && partial < 1.0);
    let inactive = sample_window_fade(&mut spring, true, Some(false), Style::Off, now);
    for pane_fade in Fade::ALL {
        let settings = Settings { pane_fade, pane_fade_amount: 40, ..Settings::default() };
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
