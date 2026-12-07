use gpui_kit::{
    AnyWindowHandle, AppContext, Corners, Decorations, Edges, ScaledPixels, TestAppContext, TestDispatcher, Tiling,
    point, px,
};

use super::{WINDOW_BORDER, WINDOW_RADIUS, WINDOW_SHADOW, client_frame_insets, frame_corner_radii, inset_frame};
use crate::{
    diagnostics_window::{self, DiagnosticsWindow},
    settings::{ColorScheme, Settings},
    settings_window::{self, Section, kit},
    theme::Theme,
    workspace::tests::test_workspace_child,
};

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
fn split_window_sidebar_follows_frame_corners() {
    if !test_workspace_child(module_path!(), "split_window_sidebar_follows_frame_corners", |child, home| {
        // Diagnostics probes for a Rex CLI on PATH.
        child.env("PATH", home);
    }) {
        return;
    }
    let platform = gpui_linux::linux_platform(gpui_kit::WindowingModes::HEADLESS);
    let app = TestAppContext::build_with_text_system(TestDispatcher::new(0), None, platform.text_system());
    let theme = Theme::kiln().for_interface(false, true);
    let endpoint = "fixture.invalid";
    let windows: [AnyWindowHandle; 2] = app.update(|cx| {
        gpui_kit::init(cx);
        let settings = Settings { color_scheme: ColorScheme::Dark, tint_with_theme: false, ..Settings::default() };
        let settings = settings_window::open_window(
            Section::General,
            settings,
            None,
            endpoint.into(),
            crate::diagnostics::local(endpoint, false, false),
            cx,
        )
        .unwrap();
        diagnostics_window::open_binary(endpoint, theme.clone(), cx).unwrap();
        let diagnostics = cx.windows().into_iter().find(|w| w.downcast::<DiagnosticsWindow>().is_some()).unwrap();
        [settings.into(), diagnostics]
    });
    let r = px(WINDOW_RADIUS - WINDOW_BORDER);
    for (decorations, tl, bl) in [
        (Decorations::Client { tiling: Tiling::default() }, r, r),
        (Decorations::Client { tiling: Tiling { top: true, ..Tiling::default() } }, px(0.0), r),
        (Decorations::Client { tiling: Tiling::tiled() }, px(0.0), px(0.0)),
        (Decorations::Server, px(0.0), px(0.0)),
    ] {
        for handle in windows {
            app.simulate_window_decorations_change(handle, decorations);
            app.update(|cx| {
                cx.update_window(handle, |_, window, cx| {
                    assert_eq!(window.window_decorations(), decorations);
                    window.refresh();
                    window.draw(cx).clear(cx);
                    let scale = window.scale_factor();
                    let frame = inset_frame(window.viewport_size(), client_frame_insets(decorations)).scale(scale);
                    let fill = kit::sidebar_bg(&theme);
                    let quads = window.painted_quads();
                    let sidebar = quads.iter().filter(|quad| {
                        quad.bounds.size.height >= frame.size.height - px(2.0 * WINDOW_BORDER).scale(scale)
                            && quad.bounds.size.width < frame.size.width
                            && quad.background.as_solid() == Some(fill)
                    });
                    let bounds = sidebar.clone().next().expect("missing full-height sidebar fill").bounds;
                    let half_px = ScaledPixels(0.5);
                    let expected = Corners { top_left: tl, bottom_left: bl, ..Corners::default() }.scale(scale);
                    // GPUI emits a square interior quad and separate masked strips for the rounded edges.
                    for y in [bounds.top() + half_px, bounds.bottom() - half_px] {
                        let p = point(bounds.left() + half_px, y);
                        let quad = sidebar
                            .clone()
                            .find(|q| q.bounds == bounds && q.content_mask.bounds.contains(&p))
                            .expect("missing sidebar paint at the left edge");
                        assert_eq!(quad.corner_radii, expected, "{handle:?} with {decorations:?} at {p:?}");
                    }
                })
                .unwrap();
            });
        }
    }
}
