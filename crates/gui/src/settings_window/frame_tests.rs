use gpui_kit::{
    AnyWindowHandle, AppContext, Bounds, Corners, Decorations, Focusable, Hsla, Quad, ScaledPixels, TestAppContext,
    TestDispatcher, Tiling, point, px,
};

use super::{Section, SettingsWindow, kit, model::Modal, open_window};
use crate::{
    chrome::{WINDOW_BORDER, client_frame_insets, inset_frame},
    desktop_a11y::SystemContrast,
    diagnostics_window::{self, DiagnosticsWindow},
    settings::{ColorScheme, Settings},
    theme::{Theme, alpha, color},
    workspace::tests::test_workspace_child,
};

#[::core::prelude::v1::test]
fn contrast_repaints_standalone_settings_and_its_open_theme_editor() {
    let name = "contrast_repaints_standalone_settings_and_its_open_theme_editor";
    if !test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    let platform = gpui_linux::linux_platform(gpui_kit::WindowingModes::HEADLESS);
    let app = TestAppContext::build_with_text_system(TestDispatcher::new(0), None, platform.text_system());
    let settings = app.update(|cx| {
        gpui_kit::init(cx);
        let data = Settings {
            color_scheme: ColorScheme::Dark,
            tint_with_theme: false,
            theme_dark: Some("Paper".into()),
            ..Settings::default()
        };
        let endpoint = "fixture.invalid";
        let settings = open_window(
            Section::Interface,
            data,
            None,
            endpoint.into(),
            crate::diagnostics::local(endpoint, false, false),
            cx,
        )
        .unwrap();
        assert_eq!(cx.windows().len(), 1);
        settings
    });
    let focus = app.update(|cx| {
        settings
            .update(cx, |sw, w, cx| {
                w.activate_window();
                let focus = sw.search_input.read(cx).focus_handle(cx);
                focus.focus(w, cx);
                focus
            })
            .unwrap()
    });
    app.run_until_parked();
    let mut baseline = None;
    for high in [false, true, false] {
        app.update(|cx| SystemContrast::publish(high, cx));
        app.update(|cx| {
            cx.update_window(settings.into(), |root, window, cx| {
                window.draw(cx).clear(cx);
                let sw = root.downcast::<SettingsWindow>().unwrap();
                let sw = sw.read(cx);
                assert!(!sw.data.tint_with_theme);
                assert_eq!(sw.theme, Theme::paper());
                assert!(focus.is_focused(window));
                let quads = window.painted_quads();
                let edge = if high { color(0x909090) } else { alpha(0xffffff, 0.09) };
                let ground = if high { color(0x202020) } else { color(0x242424) };
                assert!(
                    quads.iter().any(|fill| {
                        fill.background.as_solid() == Some(ground)
                            && quads.iter().any(|stroke| stroke.bounds == fill.bounds && stroke.border_color == edge)
                    }),
                    "Settings card edge, contrast={high}"
                );
                let width = crate::text_field_chrome::RING_WIDTH.scale(window.scale_factor());
                let outline = quads
                    .iter()
                    .find(|q| {
                        q.border_widths.top == width
                            && q.border_widths.bottom == width
                            && q.border_widths.left == width
                            && q.border_widths.right == width
                    })
                    .expect("Settings search outline")
                    .border_color;
                if high {
                    assert_eq!(outline, color(0xffffff));
                    assert_ne!(Some(outline), baseline);
                } else {
                    assert_eq!(*baseline.get_or_insert(outline), outline);
                }
            })
            .unwrap();
        });
    }

    let draft = Theme { name: "Lab Draft".into(), cursor: 0xa26531, ..Theme::paper() };
    let (editor_focus, draft) = app.update(|cx| {
        settings
            .update(cx, |sw, window, cx| {
                sw.open_theme_editor(draft, super::theme_actions::ThemeSource::New, window, cx);
                (window.focused(cx).expect("theme name has focus"), sw.editing_theme().unwrap().clone())
            })
            .unwrap()
    });
    let mut name_outline = None;
    for high in [false, true, false] {
        app.update(|cx| SystemContrast::publish(high, cx));
        app.update(|cx| {
            cx.update_window(settings.into(), |root, window, cx| {
                window.draw(cx).clear(cx);
                let sw = root.downcast::<SettingsWindow>().unwrap();
                let sw = sw.read(cx);
                assert!(editor_focus.is_focused(window));
                assert!(matches!(sw.modal, Some(Modal::ThemeEditor)));
                assert_eq!(sw.editing_theme(), Some(&draft));
                assert_eq!(crate::workspace::EditorThemePreview::get(cx), Some(&draft));
                assert_eq!(sw.interface_theme().chrome, if high { 0x101010 } else { 0x191919 });
                let edge = if high { color(0x909090) } else { alpha(0xffffff, 0.09) };
                let scale = window.scale_factor();
                let quads = window.painted_quads();
                let card = quads
                    .iter()
                    .find(|q| q.bounds.size.width == px(620.0).scale(scale) && q.border_color == edge)
                    .expect("theme editor card edge");
                let width = crate::text_field_chrome::RING_WIDTH.scale(scale);
                let outline = quads
                    .iter()
                    .find(|q| {
                        card.bounds.contains(&q.bounds.center())
                            && q.border_widths.top == width
                            && q.border_widths.bottom == width
                            && q.border_widths.left == width
                            && q.border_widths.right == width
                    })
                    .expect("theme name outline")
                    .border_color;
                if high {
                    assert_eq!(outline, color(0xffffff));
                    assert_ne!(Some(outline), name_outline);
                } else {
                    assert_eq!(*name_outline.get_or_insert(outline), outline);
                }
            })
            .unwrap();
        });
    }
}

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
