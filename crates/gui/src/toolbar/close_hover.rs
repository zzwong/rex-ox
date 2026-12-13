//! The tab close buttons hover like the pane header's **Close**.

use gpui_kit::{App, AppContext, Pixels, Point, WindowHandle, point, px, size};
use rex_core::session::SessionEntry;
use serde_json::json;

use crate::{
    header::CLOSE_HOVER_WASH,
    motion::Style,
    settings::{ColorScheme, ToolbarLayout},
    theme::{Theme, alpha},
    workspace::{
        Workspace,
        tests::{install_test_switch, with_test_workspace_using},
    },
};

/// Moves the pointer over `points`, redraws after each move and returns the
/// first point where a quad under the pointer is the danger wash a hovered
/// **Close** paints.
fn find_danger_wash(
    workspace: WindowHandle<Workspace>,
    cx: &mut App,
    points: impl IntoIterator<Item = Point<Pixels>>,
) -> Option<Point<Pixels>> {
    let wash = workspace.read(cx).unwrap().interface_theme().danger;
    let wash = alpha(wash, CLOSE_HOVER_WASH);
    for at in points {
        cx.update_window(workspace.into(), |_, window, cx| {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                    position: at,
                    pressed_button: None,
                    modifiers: Default::default(),
                }),
                cx,
            );
            window.refresh();
            window.draw(cx).clear(cx);
            window.refresh();
            window.draw(cx).clear(cx);
        })
        .unwrap();
        let hit = cx
            .update_window(workspace.into(), |_, window, _| {
                let scale = window.scale_factor();
                window.painted_quads().into_iter().any(|q| {
                    q.background.as_solid() == Some(wash)
                        && q.bounds.contains(&at.map(|p| gpui_kit::ScaledPixels(p.as_f32() * scale)))
                })
            })
            .unwrap();
        if hit {
            return Some(at);
        }
    }
    None
}

pub(crate) fn grid(x: std::ops::Range<i32>, y: std::ops::Range<i32>, step: usize) -> Vec<Point<Pixels>> {
    y.step_by(step).flat_map(|y| x.clone().step_by(step).map(move |x| point(px(x as f32), px(y as f32)))).collect()
}

fn two_tabs() -> serde_json::Value {
    json!({"session_id": "fixture", "active_window_id": "fixture-tab-0", "revision": 1, "windows": [
        {"window_id": "fixture-tab-0", "label": "Tab 0"},
        {"window_id": "fixture-tab-1", "label": "Tab 1"},
    ]})
}

fn run(name: &'static str, layout: ToolbarLayout, scheme: ColorScheme) {
    with_test_workspace_using(module_path!(), name, true, move |workspace, cx| {
        cx.update_window(workspace.into(), |_, window, cx| {
            window.resize(size(px(1000.), px(700.)));
            window.bounds_changed(cx);
        })
        .unwrap();
        workspace
            .update(cx, |ws, _, cx| {
                ws.settings.toolbar_layout = layout;
                ws.settings.color_scheme = scheme;
                ws.theme = Theme::for_appearance(scheme == ColorScheme::Dark);
                ws.sidebar_open = layout.has_sidebar();
                ws.motion = Style::Off;
                assert!(install_test_switch(ws, "fixture", two_tabs(), cx));
                ws.sessions.load(
                    vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                    0,
                    ws.sessions.epoch(),
                );
            })
            .unwrap();
        let dark = workspace.read(cx).unwrap().interface_theme().dark;
        assert_eq!(dark, scheme == ColorScheme::Dark);
        // Each probe draws two frames. A 9 px stride still crosses the 18 px
        // sidebar button and the 20 px toolbar button away from their edges.
        let strip = if layout.has_sidebar() { grid(0..260, 30..300, 9) } else { grid(0..1000, 0..60, 9) };
        let found = find_danger_wash(workspace, cx, strip);
        assert!(found.is_some(), "{name}: hovering a tab's close button paints the danger wash");
        let quiet = if layout.has_sidebar() { grid(400..900, 100..600, 40) } else { grid(0..1000, 300..600, 40) };
        assert!(find_danger_wash(workspace, cx, quiet).is_none(), "{name}: nothing else paints the danger wash");
    });
}

#[::core::prelude::v1::test]
fn toolbar_tab_close_hovers_danger_in_dark() {
    run("toolbar_tab_close_hovers_danger_in_dark", ToolbarLayout::Above, ColorScheme::Dark);
}

#[::core::prelude::v1::test]
fn toolbar_tab_close_hovers_danger_in_light() {
    run("toolbar_tab_close_hovers_danger_in_light", ToolbarLayout::Above, ColorScheme::Light);
}

#[::core::prelude::v1::test]
fn sidebar_tab_close_hovers_danger_in_dark() {
    run("sidebar_tab_close_hovers_danger_in_dark", ToolbarLayout::Left, ColorScheme::Dark);
}

#[::core::prelude::v1::test]
fn sidebar_tab_close_hovers_danger_in_light() {
    run("sidebar_tab_close_hovers_danger_in_light", ToolbarLayout::Left, ColorScheme::Light);
}
