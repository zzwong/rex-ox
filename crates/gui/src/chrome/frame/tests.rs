use gpui_kit::{Corners, Decorations, Edges, Tiling, px};

use super::{WINDOW_RADIUS, WINDOW_SHADOW, client_frame_insets, frame_corner_radii};

#[::core::prelude::v1::test]
fn frame_insets_and_radii_match_decorations_and_tiling() {
    assert_eq!(client_frame_insets(Decorations::Server), Edges::all(px(0.0)));
    assert_eq!(frame_corner_radii(Decorations::Server), Corners::all(px(0.0)));

    let floating = Decorations::Client { tiling: Tiling::default() };
    assert_eq!(client_frame_insets(floating), Edges::all(px(WINDOW_SHADOW)));
    assert_eq!(frame_corner_radii(floating), Corners::all(px(WINDOW_RADIUS)));

    let maximized = Decorations::Client { tiling: Tiling { top: true, bottom: true, left: true, right: true } };
    assert_eq!(client_frame_insets(maximized), Edges::all(px(0.0)));
    assert_eq!(frame_corner_radii(maximized), Corners::all(px(0.0)));

    let left_half = Decorations::Client { tiling: Tiling { top: true, bottom: true, left: true, right: false } };
    assert_eq!(
        client_frame_insets(left_half),
        Edges { top: px(0.0), bottom: px(0.0), left: px(0.0), right: px(WINDOW_SHADOW) }
    );
    assert_eq!(frame_corner_radii(left_half), Corners::all(px(0.0)));
}

#[::core::prelude::v1::test]
fn the_hovered_close_button_reads_on_its_wash() {
    use super::{BTN, WindowButton, window_button};
    use crate::marks::test_tones::{ToneProbe, faint_tones};
    use gpui_kit::IntoElement;
    for theme in [false, true].map(faint_tones) {
        for ground in [theme.chrome, theme.bg] {
            let theme = theme.clone();
            let seen = ToneProbe::new().swatches(ground, move |_, _| {
                vec![window_button(WindowButton::Close, &theme, false, None, px(BTN), None).into_any_element()]
            });
            assert_eq!(seen, 1, "the × is toned only under the pointer");
        }
    }
}
