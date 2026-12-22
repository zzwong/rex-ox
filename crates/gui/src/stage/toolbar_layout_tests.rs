use gpui_kit::{Bounds, VisualTestContext, WindowHandle, point, px, size};
use rex_core::session::SHELL_FLAVOR;
use serde_json::{Value, json};

use crate::{
    motion::{Feel, Spring},
    settings::{AnimationStyle, ToolbarBehavior, ToolbarLayout},
    workspace::{
        Command, Workspace,
        tests::{
            mark_test_attached, replace_test_terminal_stream, show_test_session, show_test_snapshot,
            test_terminal_snapshot, with_test_native_input_workspace,
        },
    },
};

const LAYOUT_ACTION: &str = "client.setting.interface.toolbar.layout";

#[derive(Clone, Copy, Debug)]
enum Contents {
    Single,
    Split,
    Zoomed,
    Walkthrough,
}

impl Contents {
    fn view(self) -> Value {
        let flavor = if matches!(self, Self::Walkthrough) { crate::onboarding::FLAVOR } else { SHELL_FLAVOR };
        let mut blocks = vec![json!({"block_id": "a", "flavor": flavor})];
        let tile = if matches!(self, Self::Split | Self::Zoomed) {
            blocks.push(json!({"block_id": "b", "flavor": SHELL_FLAVOR}));
            json!({"split": {"direction": "horizontal", "ratio": 0.37,
                "before": {"block_id": "a"}, "after": {"block_id": "b"}}})
        } else {
            json!({"block_id": "a"})
        };
        let zoomed = matches!(self, Self::Zoomed).then_some("a");
        json!({"session_id": "fixture", "active_window_id": "w", "windows": [{
            "window_id": "w", "name": "Lab Tab", "focused_block_id": "a", "tiled_zoomed_block_id": zoomed,
            "layers": [{"layer_id": "tiles", "kind": "tiled", "blocks": blocks, "layout": tile}],
        }]})
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn set_layout(
    ws: &mut Workspace,
    layout: ToolbarLayout,
    style: AnimationStyle,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<Workspace>,
) {
    let mut settings = ws.settings.clone();
    settings.toolbar_layout = layout;
    settings.animation_style = style;
    ws.apply_settings_from_window(settings, window, cx);
}

fn check_frame(
    cx: &mut VisualTestContext,
    workspace: WindowHandle<Workspace>,
    layout: ToolbarLayout,
    contents: Contents,
    sidebar_open: bool,
) {
    let page = cx.debug_bounds("onboarding-page");
    workspace
        .update(cx, |ws, window, _| {
            let context = format!("{contents:?} {layout:?}, sidebar open: {sidebar_open}");
            assert_eq!(ws.settings.toolbar_layout, layout, "{context}");
            let sidebar = if layout.has_sidebar() && sidebar_open {
                ws.settings.sidebar_width_at(crate::chrome::frame_viewport(window).width.as_f32(), ws.sidebar_share)
            } else {
                0.0
            };
            assert!(ws.sidebar.settled(), "{context}: sidebar is still moving");
            assert_eq!(ws.sidebar.value(), sidebar, "{context}: sidebar width");
            let area = ws.surface.stage_area;
            let viewport = crate::chrome::frame_viewport(window);
            let edges = crate::stage::pane_area_insets(layout, ws.settings.pane_style);
            assert_eq!(
                area.size.width,
                viewport.width - px(sidebar + edges.left + edges.right),
                "{context}: stage width"
            );
            assert_eq!(ws.surface.painted.len(), if matches!(contents, Contents::Split) { 2 } else { 1 }, "{context}");
            assert_eq!(
                ws.surface.painted, ws.surface.placement.panes,
                "{context}: panes must paint at their new positions"
            );
            if matches!(contents, Contents::Walkthrough) {
                let pane = ws.surface.painted[0].1;
                let top = pane.top() + px(ws.pane_inset("a", pane));
                let rect = Bounds::from_corners(point(pane.left(), top), pane.bottom_right());
                let page = page.unwrap_or_else(|| panic!("{context}: walkthrough missing from the frame"));
                for (actual, expected) in [
                    (page.left(), rect.left()),
                    (page.top(), rect.top()),
                    (page.right(), rect.right()),
                    (page.bottom(), rect.bottom()),
                ] {
                    assert!((actual - expected).as_f32().abs() <= 1.0, "{context}: page {page:?}, expected {rect:?}");
                }
            } else {
                for (block, rect) in &ws.surface.painted {
                    let grid = &ws.surface.painted_grids[block];
                    let term = ws.terminals.get(block).unwrap();
                    let metrics = ws.surface.metrics.as_ref().unwrap();
                    assert!(!grid.projected, "{context}: paint the mirror without waiting for or predicting a resize");
                    assert_eq!(term.frame.cols, 96);
                    assert_eq!(grid.cell_w, metrics.cell_w);
                    assert!(
                        !grid.clip.is_empty() && rect.contains(&grid.clip.center()),
                        "{context}: paint text in the new pane"
                    );
                }
            }
        })
        .unwrap();
}

#[::core::prelude::v1::test]
fn every_toolbar_layout_cuts_panes_and_walkthrough_to_the_new_frame() {
    with_test_native_input_workspace(
        module_path!(),
        "every_toolbar_layout_cuts_panes_and_walkthrough_to_the_new_frame",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1120.0), px(720.0)));
            let view = workspace.update(cx, |_, _, cx| cx.entity()).unwrap();
            for (contents, shown) in [
                (Contents::Single, true),
                (Contents::Split, true),
                (Contents::Zoomed, true),
                (Contents::Walkthrough, true),
                (Contents::Split, false),
            ] {
                workspace
                    .update(cx, |ws, _, _| {
                        show_test_session(ws, "fixture");
                        show_test_snapshot(ws, contents.view());
                        mark_test_attached(ws);
                        ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                        ws.settings.smooth_terminal_resizing = true;
                        ws.sidebar_open = shown;
                        if matches!(contents, Contents::Walkthrough) {
                            ws.onboarding_steps.insert("a".into(), "appearance".into());
                        } else {
                            for block in ["a", "b"] {
                                replace_test_terminal_stream(
                                    ws,
                                    block,
                                    test_terminal_snapshot(96, 30, b"Lab terminal text"),
                                );
                            }
                        }
                    })
                    .unwrap();
                for &from in ToolbarLayout::ALL {
                    for &to in ToolbarLayout::ALL.iter().filter(|&&layout| layout != from) {
                        workspace
                            .update(cx, |ws, window, cx| set_layout(ws, from, AnimationStyle::Off, window, cx))
                            .unwrap();
                        draw(cx);
                        cx.update(|window, cx| {
                            view.update(cx, |ws, cx| {
                                set_layout(ws, to, AnimationStyle::Natural, window, cx);
                                // The page must be placed even without a previous pane paint to borrow.
                                if matches!(contents, Contents::Walkthrough) {
                                    ws.surface.painted.clear();
                                }
                            });
                            window.refresh();
                            window.draw(cx).clear(cx);
                        });
                        check_frame(cx, workspace, to, contents, shown);
                        // Draw each change before GPUI can schedule a follow-up frame.
                        cx.update(|window, cx| {
                            view.update(cx, |ws, cx| {
                                ws.command_in(Command::Setting(LAYOUT_ACTION, Some(json!(from.key()))), window, cx);
                            });
                            window.refresh();
                            window.draw(cx).clear(cx);
                        });
                        check_frame(cx, workspace, from, contents, shown);
                    }
                }
            }
        },
    );
}

fn with_sidebar(name: &'static str, test: impl FnOnce(WindowHandle<Workspace>, &mut VisualTestContext)) {
    with_test_native_input_workspace(module_path!(), name, |workspace, cx| {
        cx.simulate_window_resize(workspace.into(), size(px(1120.0), px(720.0)));
        workspace
            .update(cx, |ws, window, cx| {
                show_test_session(ws, "fixture");
                show_test_snapshot(ws, Contents::Split.view());
                mark_test_attached(ws);
                set_layout(ws, ToolbarLayout::Left, AnimationStyle::Off, window, cx);
            })
            .unwrap();
        draw(cx);
        test(workspace, cx);
    });
}

#[::core::prelude::v1::test]
fn toggle_sidebar_still_moves_but_changing_layout_ends_it() {
    with_sidebar("toggle_sidebar_still_moves_but_changing_layout_ends_it", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                set_layout(ws, ToolbarLayout::Left, AnimationStyle::Natural, window, cx);
                ws.command_in(Command::ToggleSidebar, window, cx);
            })
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, window, cx| {
                assert!(!ws.sidebar_open);
                assert!(ws.sidebar.value() > 0.0 && !ws.sidebar.settled());
                set_layout(ws, ToolbarLayout::Right, AnimationStyle::Natural, window, cx);
            })
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, _, _| {
                assert!(ws.sidebar.settled());
                assert_eq!(ws.sidebar.value(), 0.0);
                assert_eq!(ws.surface.painted.len(), 2);
                assert_eq!(ws.surface.painted, ws.surface.placement.panes);
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn switching_to_a_sidebar_does_not_replay_rows_added_while_hidden() {
    with_sidebar("switching_to_a_sidebar_does_not_replay_rows_added_while_hidden", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| set_layout(ws, ToolbarLayout::Above, AnimationStyle::Off, window, cx))
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, window, cx| {
                let mut row = Spring::new(0.0, Feel::Move);
                row.set(1.0);
                ws.session_rows.insert("fixture".into(), row);
                set_layout(ws, ToolbarLayout::Left, AnimationStyle::Natural, window, cx);
            })
            .unwrap();
        draw(cx);
        assert!(cx.debug_bounds("sidebar-title:w:w").is_some(), "the tab's title is laid out immediately");
        workspace.update(cx, |ws, _, _| assert!(ws.session_rows.is_empty())).unwrap();
    });
}

#[::core::prelude::v1::test]
fn changing_layout_uses_the_new_edges_hover_policy_without_a_partial_reveal() {
    with_sidebar("changing_layout_uses_the_new_edges_hover_policy_without_a_partial_reveal", |workspace, cx| {
        workspace
            .update(cx, |ws, window, cx| {
                ws.settings.toolbar_behavior = ToolbarBehavior::ShowOnHover;
                ws.toolbar.reveal.snap(0.5);
                ws.toolbar.pointer_y = Some(crate::chrome::frame_viewport(window).height.as_f32() - 1.0);
                set_layout(ws, ToolbarLayout::Below, AnimationStyle::Natural, window, cx);
            })
            .unwrap();
        draw(cx);
        workspace
            .update(cx, |ws, _, _| {
                assert_eq!(ws.toolbar.pointer_y, Some(1.0));
                assert_eq!(ws.toolbar.reveal.value(), 1.0);
                assert!(ws.toolbar.reveal.settled());
            })
            .unwrap();
    });
}
