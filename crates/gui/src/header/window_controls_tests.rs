//! The window controls sit on the pane header's button grid: the same size
//! and pitch, on the column of the outer pane header button, and on the
//! header's centre line where they share its row.

use gpui_kit::{Decorations, VisualTestContext, WindowHandle, *};
use serde_json::json;

use super::{BTN, BTN_INSET, BTN_PITCH, Close, HeaderBtn, bar, title_icon};
use crate::{
    chrome::{GROUP_GAP, TestButtonLayout},
    motion::Style,
    settings::{HeaderMode, PaneStyle, ToolbarBehavior, ToolbarLayout},
    workspace::{
        Workspace,
        tests::{install_test_switch, mark_test_attached, with_test_native_input_workspace},
    },
};

const STYLES: [PaneStyle; 2] = [PaneStyle::Comfortable, PaneStyle::Compact];

/// What one frame drew at the window's top corner.
struct Scene {
    /// The window buttons, left to right.
    buttons: Vec<Bounds<Pixels>>,
    close: Bounds<Pixels>,
    /// The top pane at the window's right edge, or left edge for a leading group.
    pane: Bounds<Pixels>,
    pane_buttons: Vec<(HeaderBtn, Bounds<Pixels>)>,
    title: Bounds<Pixels>,
    toggle: Option<Bounds<Pixels>>,
    _layout: TestButtonLayout,
}

impl Scene {
    fn pane_close(&self) -> Bounds<Pixels> {
        self.pane_buttons.iter().find(|(b, _)| *b == Close).expect("the pane header has a Close").1
    }
}

struct Setup {
    toolbar: ToolbarLayout,
    style: PaneStyle,
    headers: HeaderMode,
    sidebar: bool,
    buttons: &'static str,
    panes: usize,
}

fn view(panes: usize, revision: u64) -> serde_json::Value {
    let (blocks, layout) = if panes == 1 {
        (json!([{"block_id": "a"}]), json!({"block_id": "a"}))
    } else {
        (
            json!([{"block_id": "a"}, {"block_id": "b"}]),
            json!({"split": {"direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "a"}, "after": {"block_id": "b"}}}),
        )
    };
    json!({"session_id": "fixture", "revision": revision, "active_window_id": "w", "windows": [{
        "window_id": "w", "focused_block_id": "a",
        "layers": [{"layer_id": "base", "kind": "tiled", "blocks": blocks, "layout": layout}],
    }]})
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
}

fn arrange(cx: &mut VisualTestContext, workspace: WindowHandle<Workspace>, setup: &Setup, revision: u64) -> Scene {
    let layout = TestButtonLayout::set(setup.buttons);
    workspace
        .update(cx, |ws, _, cx| {
            ws.motion = Style::Off;
            ws.settings.toolbar_layout = setup.toolbar;
            ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
            ws.settings.pane_headers = setup.headers;
            ws.settings.pane_style = setup.style;
            ws.sidebar_open = setup.sidebar;
            mark_test_attached(ws);
            assert!(install_test_switch(ws, "fixture", view(setup.panes, revision), cx));
        })
        .unwrap();
    draw(cx);
    let mut buttons: Vec<_> = ["window-button:min", "window-button:max", "window-button:close"]
        .into_iter()
        .filter_map(|id| cx.debug_bounds(id))
        .collect();
    buttons.sort_by(|a, b| a.left().partial_cmp(&b.left()).unwrap());
    let close = cx.debug_bounds("window-button:close").expect("the window draws its Close button");
    let trailing = close.center().x > cx.update(|window, _| window.viewport_size().width / 2.0);
    workspace
        .read_with(cx, |ws, _| {
            let painted = &ws.surface.painted;
            let top = painted.iter().map(|(_, r)| r.top()).fold(px(f32::MAX), Pixels::min);
            let (block, pane) = painted
                .iter()
                .filter(|(_, r)| r.top() == top)
                .max_by(|(_, a), (_, b)| {
                    let (a, b) = if trailing { (a.right(), b.right()) } else { (b.left(), a.left()) };
                    a.partial_cmp(&b).unwrap()
                })
                .expect("the stage paints a pane");
            let header = ws.tiled_header_layout(block, bar(*pane), Some(ws.header_allow(block)));
            Scene {
                buttons,
                close,
                pane: *pane,
                pane_buttons: header.buttons,
                title: header.title,
                toggle: header.toggle,
                _layout: layout,
            }
        })
        .unwrap()
}

fn with_client_window(name: &'static str, test: impl FnOnce(WindowHandle<Workspace>, &mut VisualTestContext)) {
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
        cx.simulate_window_decorations_change(workspace.into(), Decorations::Client { tiling: Default::default() });
        test(workspace, cx);
    });
}

fn assert_on_grid(scene: &Scene, what: &str) {
    for button in &scene.buttons {
        assert_eq!(button.size, size(px(BTN), px(BTN)), "{what}: window buttons are pane-button size");
    }
    for pair in scene.buttons.windows(2) {
        assert_eq!(pair[1].left() - pair[0].left(), px(BTN_PITCH), "{what}: window buttons keep the pane pitch");
    }
}

#[::core::prelude::v1::test]
fn toolbar_window_buttons_share_the_column_of_the_pane_close() {
    with_client_window("toolbar_window_buttons_share_the_column_of_the_pane_close", |workspace, cx| {
        let mut revision = 0;
        for toolbar in [ToolbarLayout::Above, ToolbarLayout::Below] {
            for style in STYLES {
                for buttons in ["appmenu:close", "appmenu:minimize,maximize,close"] {
                    for panes in [1, 2] {
                        revision += 1;
                        let setup =
                            Setup { toolbar, style, headers: HeaderMode::Always, sidebar: false, buttons, panes };
                        let scene = arrange(cx, workspace, &setup, revision);
                        let what = format!("{toolbar:?} {style:?} {buttons} {panes} panes");
                        assert_on_grid(&scene, &what);
                        let pane_close = scene.pane_close();
                        assert_eq!(scene.close.size, pane_close.size, "{what}");
                        assert_eq!(scene.close.center().x, pane_close.center().x, "{what}");
                        assert_eq!(scene.close.right(), scene.pane.right() - px(BTN_INSET), "{what}");
                    }
                }
            }
        }
    });
}

#[::core::prelude::v1::test]
fn window_buttons_over_the_stage_share_the_pane_header_row() {
    with_client_window("window_buttons_over_the_stage_share_the_pane_header_row", |workspace, cx| {
        let mut revision = 0;
        for style in STYLES {
            for buttons in ["appmenu:close", "appmenu:maximize,close", "appmenu:minimize,maximize,close"] {
                for panes in [1, 2] {
                    revision += 1;
                    let setup = Setup {
                        toolbar: ToolbarLayout::Left,
                        style,
                        headers: HeaderMode::Always,
                        sidebar: true,
                        buttons,
                        panes,
                    };
                    let scene = arrange(cx, workspace, &setup, revision);
                    let what = format!("{style:?} {buttons} {panes} panes");
                    assert_on_grid(&scene, &what);
                    let pane_close = scene.pane_close();
                    assert_eq!(scene.close.right(), scene.pane.right() - px(BTN_INSET), "{what}: same edge inset");
                    for button in &scene.buttons {
                        assert_eq!(button.center().y, pane_close.center().y, "{what}: same centre line");
                    }
                    let first = scene.buttons[0];
                    assert_eq!(first.left() - pane_close.right(), px(GROUP_GAP), "{what}: gap after Close Pane");
                    for (_, b) in &scene.pane_buttons {
                        assert!(b.right() <= first.left() - px(GROUP_GAP), "{what}: {b:?} overlaps {first:?}");
                    }
                }
            }
        }
    });
}

#[::core::prelude::v1::test]
fn leading_window_buttons_mirror_onto_the_left_pane_edge() {
    with_client_window("leading_window_buttons_mirror_onto_the_left_pane_edge", |workspace, cx| {
        let mut revision = 0;
        for style in STYLES {
            for buttons in ["close:appmenu", "close,maximize:appmenu", "close,minimize,maximize:appmenu"] {
                // The Right layout keeps the leading group over the stage
                // with the sidebar out; the Left layout with it put away,
                // and adds the sidebar toggle after the group.
                for (toolbar, sidebar) in [(ToolbarLayout::Right, true), (ToolbarLayout::Left, false)] {
                    revision += 1;
                    let setup = Setup { toolbar, style, headers: HeaderMode::Always, sidebar, buttons, panes: 2 };
                    let scene = arrange(cx, workspace, &setup, revision);
                    let what = format!("{toolbar:?} {style:?} {buttons}");
                    assert_on_grid(&scene, &what);
                    let first = scene.buttons[0];
                    let last = *scene.buttons.last().unwrap();
                    assert_eq!(first.left(), scene.pane.left() + px(BTN_INSET), "{what}: same edge inset");
                    assert_eq!(first.center().y, scene.pane_close().center().y, "{what}: same centre line");
                    match scene.toggle {
                        Some(toggle) => {
                            assert_eq!(toggle.left() - last.right(), px(GROUP_GAP), "{what}: gap before the toggle")
                        }
                        None => assert!(title_icon(scene.title).left() >= last.right() + px(GROUP_GAP), "{what}"),
                    }
                }
            }
        }
    });
}

#[::core::prelude::v1::test]
fn title_strip_window_buttons_share_the_column_of_the_pane_close() {
    with_client_window("title_strip_window_buttons_share_the_column_of_the_pane_close", |workspace, cx| {
        let mut revision = 0;
        for style in STYLES {
            for headers in [HeaderMode::Hover, HeaderMode::Hidden] {
                revision += 1;
                let setup = Setup {
                    toolbar: ToolbarLayout::Left,
                    style,
                    headers,
                    sidebar: true,
                    buttons: "appmenu:minimize,maximize,close",
                    panes: 2,
                };
                let scene = arrange(cx, workspace, &setup, revision);
                let what = format!("{style:?} {headers:?}");
                assert_on_grid(&scene, &what);
                assert!(scene.close.bottom() <= scene.pane.top(), "{what}: the strip sits above the panes");
                assert_eq!(scene.close.center().x, scene.pane_close().center().x, "{what}");
            }
        }
    });
}

#[::core::prelude::v1::test]
fn window_close_hovers_with_the_pane_close_wash() {
    with_client_window("window_close_hovers_with_the_pane_close_wash", |workspace, cx| {
        let setup = Setup {
            toolbar: ToolbarLayout::Above,
            style: PaneStyle::Comfortable,
            headers: HeaderMode::Always,
            sidebar: false,
            buttons: "appmenu:close",
            panes: 1,
        };
        let scene = arrange(cx, workspace, &setup, 1);
        let close = scene.close;
        let wash = workspace.read_with(cx, |ws, _| ws.interface_theme().danger).unwrap();
        let wash = crate::theme::alpha(wash, super::CLOSE_HOVER_WASH);
        cx.simulate_mouse_move(close.center(), None, Modifiers::default());
        draw(cx);
        let washed = cx.update(|window, _| {
            let scale = window.scale_factor();
            window.painted_quads().into_iter().find(|q| {
                q.background.as_solid() == Some(wash)
                    && q.bounds.contains(&close.center().map(|p| ScaledPixels(p.as_f32() * scale)))
            })
        });
        let washed = washed.expect("a hovered window Close paints the pane Close's danger wash");
        let scale = cx.update(|window, _| window.scale_factor());
        assert_eq!(washed.bounds, close.scale(scale), "the wash covers the button");
    });
}

#[::core::prelude::v1::test]
fn leading_toolbar_buttons_share_the_column_of_the_left_pane_edge() {
    with_client_window("leading_toolbar_buttons_share_the_column_of_the_left_pane_edge", |workspace, cx| {
        let mut revision = 0;
        for toolbar in [ToolbarLayout::Above, ToolbarLayout::Below] {
            for style in STYLES {
                revision += 1;
                let setup = Setup {
                    toolbar,
                    style,
                    headers: HeaderMode::Always,
                    sidebar: false,
                    buttons: "close,minimize,maximize:appmenu",
                    panes: 2,
                };
                let scene = arrange(cx, workspace, &setup, revision);
                let what = format!("{toolbar:?} {style:?}");
                assert_on_grid(&scene, &what);
                assert_eq!(scene.buttons[0].left(), scene.pane.left() + px(BTN_INSET), "{what}");
            }
        }
    });
}

#[::core::prelude::v1::test]
fn trailing_buttons_keep_clear_of_the_toggle_with_the_right_sidebar_hidden() {
    with_client_window("trailing_buttons_keep_clear_of_the_toggle_with_the_right_sidebar_hidden", |workspace, cx| {
        let mut revision = 0;
        for style in STYLES {
            for buttons in ["appmenu:close", "appmenu:minimize,maximize,close"] {
                revision += 1;
                let setup = Setup {
                    toolbar: ToolbarLayout::Right,
                    style,
                    headers: HeaderMode::Always,
                    sidebar: false,
                    buttons,
                    panes: 2,
                };
                let scene = arrange(cx, workspace, &setup, revision);
                let what = format!("{style:?} {buttons}");
                assert_on_grid(&scene, &what);
                assert_eq!(scene.close.right(), scene.pane.right() - px(BTN_INSET), "{what}");
                assert_eq!(scene.close.center().y, scene.pane_close().center().y, "{what}");
                let first = scene.buttons[0];
                for (_, b) in scene.pane_buttons.iter().chain(scene.toggle.as_ref().map(|t| (Close, *t)).iter()) {
                    assert!(b.right() <= first.left() - px(GROUP_GAP), "{what}: {b:?} overlaps {first:?}");
                }
            }
        }
    });
}

#[::core::prelude::v1::test]
fn a_narrow_toolbar_keeps_its_buttons_on_the_column() {
    with_client_window("a_narrow_toolbar_keeps_its_buttons_on_the_column", |workspace, cx| {
        cx.simulate_window_resize(workspace.into(), size(px(520.0), px(400.0)));
        for (revision, style) in (1..).zip(STYLES) {
            let setup = Setup {
                toolbar: ToolbarLayout::Above,
                style,
                headers: HeaderMode::Always,
                sidebar: false,
                buttons: "appmenu:minimize,maximize,close",
                panes: 2,
            };
            let scene = arrange(cx, workspace, &setup, revision);
            let what = format!("{style:?}");
            assert_on_grid(&scene, &what);
            assert_eq!(scene.close.center().x, scene.pane_close().center().x, "{what}");
            let actions = cx.debug_bounds("toolbar-new-tab").expect("the toolbar keeps New Tab");
            assert!(actions.right() <= scene.buttons[0].left() - px(GROUP_GAP), "{what}: {actions:?}");
        }
    });
}

#[::core::prelude::v1::test]
fn tab_window_buttons_share_the_column_of_its_pane_close() {
    with_client_window("tab_window_buttons_share_the_column_of_its_pane_close", |workspace, cx| {
        for (revision, style) in (1..).zip(STYLES) {
            let setup = Setup {
                toolbar: ToolbarLayout::Above,
                style,
                headers: HeaderMode::Always,
                sidebar: false,
                buttons: "appmenu:close",
                panes: 2,
            };
            let _scene = arrange(cx, workspace, &setup, revision);
            let (presenter, owner, key) = workspace
                .update(cx, |ws, _, cx| {
                    let presenter = ws.open_test_presenter("w", cx);
                    let token = ws.presented_tab("w").expect("the tab is presented");
                    (presenter, cx.entity(), crate::workspace::SurfaceKey::Presenter(token))
                })
                .unwrap();
            cx.simulate_window_decorations_change(presenter, Decorations::Client { tiling: Default::default() });
            let redraw = |cx: &mut VisualTestContext| {
                for _ in 0..3 {
                    cx.update_window(presenter, |_, window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                    })
                    .unwrap();
                }
            };
            redraw(cx);
            let (pane, close) = cx
                .update_window(presenter, |_, window, cx| {
                    owner.update(cx, |ws, _| {
                        ws.with_surface_in(key, window, |ws, _| {
                            let painted = &ws.surface.painted;
                            let top = painted.iter().map(|(_, r)| r.top()).fold(px(f32::MAX), Pixels::min);
                            let (block, pane) = painted
                                .iter()
                                .filter(|(_, r)| r.top() == top)
                                .max_by(|(_, a), (_, b)| a.right().partial_cmp(&b.right()).unwrap())
                                .expect("the tab window paints a pane");
                            let header = ws.tiled_header_layout(block, bar(*pane), Some(ws.header_allow(block)));
                            let close = header.buttons.iter().find(|(b, _)| *b == Close).unwrap().1;
                            (*pane, close)
                        })
                    })
                })
                .unwrap()
                .expect("the tab window has its surface");
            // Hover down the pane Close's column through the title strip: the
            // window Close washes there, at the pane button's size.
            let danger = workspace.read_with(cx, |ws, _| ws.interface_theme().danger).unwrap();
            let wash = crate::theme::alpha(danger, super::CLOSE_HOVER_WASH);
            let x = close.center().x;
            let mut found = None;
            for y in (0..pane.top().as_f32() as i32).step_by(2) {
                let at = point(x, px(y as f32));
                cx.update_window(presenter, |_, window, cx| {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent { position: at, ..Default::default() }),
                        cx,
                    );
                })
                .unwrap();
                redraw(cx);
                found = cx
                    .update_window(presenter, |_, window, _| {
                        let scale = window.scale_factor();
                        let at = at.map(|p| ScaledPixels(p.as_f32() * scale));
                        window
                            .painted_quads()
                            .into_iter()
                            .find(|q| q.background.as_solid() == Some(wash) && q.bounds.contains(&at))
                            .map(|q| q.bounds.map(|p| px(p.0 / scale)))
                    })
                    .unwrap();
                if found.is_some() {
                    break;
                }
            }
            let button = found.unwrap_or_else(|| panic!("{style:?}: no window Close above the pane Close"));
            assert_eq!(button.size, size(px(BTN), px(BTN)), "{style:?}");
            assert_eq!(button.center().x, close.center().x, "{style:?}: same column as the pane Close");
            cx.update_window(presenter, |_, window, _| window.remove_window()).unwrap();
        }
    });
}
