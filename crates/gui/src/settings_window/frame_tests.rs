use gpui_kit::{
    AnyWindowHandle, AppContext, Bounds, Corners, Decorations, Hsla, Quad, ScaledPixels, TestAppContext,
    TestDispatcher, Tiling, point, px,
};

use super::{Section, kit, model::Modal, open_window};
use crate::{
    chrome::{WINDOW_BORDER, client_frame_insets, inset_frame},
    diagnostics_window::{self, DiagnosticsWindow},
    settings::{ColorScheme, Settings},
    theme::{Theme, alpha},
    workspace::tests::test_workspace_child,
};

fn assert_fill_corners(
    quads: &[Quad],
    frame: Bounds<ScaledPixels>,
    border: ScaledPixels,
    fill: Hsla,
    expected: Corners<ScaledPixels>,
    sidebar: bool,
) {
    let fills = quads.iter().filter(|quad| {
        quad.bounds.size.height >= frame.size.height - border - border
            && (quad.bounds.size.width < frame.size.width - border - border) == sidebar
            && quad.background.as_solid() == Some(fill)
    });
    let bounds = fills.clone().next().expect("missing full-height fill").bounds;
    let half_px = ScaledPixels(0.5);
    let mut xs = vec![bounds.left() + half_px];
    if !sidebar {
        xs.push(bounds.right() - half_px);
    }
    // GPUI emits a square interior quad and separate masked strips for the rounded edges.
    for x in xs {
        for y in [bounds.top() + half_px, bounds.bottom() - half_px] {
            let p = point(x, y);
            let quad = fills
                .clone()
                .find(|q| q.bounds == bounds && q.content_mask.bounds.contains(&p))
                .expect("missing fill at the corner");
            assert_eq!(quad.corner_radii, expected, "corner at {p:?}, sidebar: {sidebar}");
        }
    }
}

#[::core::prelude::v1::test]
fn sidebar_and_dialog_fills_follow_frame_corners() {
    if !test_workspace_child(module_path!(), "sidebar_and_dialog_fills_follow_frame_corners", |child, home| {
        // Diagnostics probes for a Rex CLI on PATH.
        child.env("PATH", home);
    }) {
        return;
    }
    let platform = gpui_linux::linux_platform(gpui_kit::WindowingModes::HEADLESS);
    let app = TestAppContext::build_with_text_system(TestDispatcher::new(0), None, platform.text_system());
    let theme = Theme::kiln().for_interface(false, true);
    let endpoint = "fixture.invalid";
    let (settings, diagnostics) = app.update(|cx| {
        gpui_kit::init(cx);
        let data = Settings { color_scheme: ColorScheme::Dark, tint_with_theme: false, ..Settings::default() };
        let settings = open_window(
            Section::Shortcuts,
            data,
            None,
            endpoint.into(),
            crate::diagnostics::local(endpoint, false, false),
            cx,
        )
        .unwrap();
        diagnostics_window::open_binary(endpoint, theme.clone(), cx).unwrap();
        let diagnostics = cx.windows().into_iter().find(|w| w.downcast::<DiagnosticsWindow>().is_some()).unwrap();
        (settings, diagnostics)
    });
    app.update(|cx| settings.update(cx, |sw, w, cx| sw.open_modal(Modal::ConfirmResetShortcuts, w, cx)).unwrap());
    let round = px(11.0);
    let square = px(0.0);
    for (decorations, [tl, tr, br, bl]) in [
        (Decorations::Client { tiling: Tiling::default() }, [round, round, round, round]),
        (Decorations::Client { tiling: Tiling { top: true, ..Tiling::default() } }, [square, square, round, round]),
        (Decorations::Client { tiling: Tiling { left: true, ..Tiling::default() } }, [square, round, round, square]),
        (Decorations::Client { tiling: Tiling::tiled() }, [square; 4]),
        (Decorations::Server, [square; 4]),
    ] {
        for (handle, dialog_open) in [(AnyWindowHandle::from(settings), true), (diagnostics, false)] {
            app.simulate_window_decorations_change(handle, decorations);
            app.update(|cx| {
                cx.update_window(handle, |_, window, cx| {
                    assert_eq!(window.window_decorations(), decorations);
                    window.refresh();
                    window.draw(cx).clear(cx);
                    let scale = window.scale_factor();
                    let frame = inset_frame(window.viewport_size(), client_frame_insets(decorations)).scale(scale);
                    let quads = window.painted_quads();
                    let border = px(WINDOW_BORDER).scale(scale);
                    let sidebar = Corners { top_left: tl, bottom_left: bl, ..Corners::default() }.scale(scale);
                    assert_fill_corners(&quads, frame, border, kit::sidebar_bg(&theme), sidebar, true);
                    if dialog_open {
                        let scrim =
                            Corners { top_left: tl, top_right: tr, bottom_right: br, bottom_left: bl }.scale(scale);
                        assert_fill_corners(&quads, frame, border, alpha(0x000000, 0.45), scrim, false);
                    }
                })
                .unwrap();
            });
        }
    }
}
