use super::*;
use crate::{motion::Style, settings::ToolbarBehavior};
use gpui_kit::{Bounds, NoopTextSystem, Pixels, VisualTestContext, px, size};

const STAGE_CHIP: &str = "stage-link-chip";
const BAR_CHIP: &str = "toolbar-link-chip";

fn with_stage(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut VisualTestContext)) {
    with_test_text_workspace(
        module_path!(),
        name,
        |_| Arc::new(NoopTextSystem),
        |workspace, view| {
            view.simulate_resize(size(px(960.0), px(600.0)));
            view.simulate_accessibility_activation();
            workspace
                .update(view, |ws, _, _| {
                    ws.motion = Style::Off;
                    ws.settings.pane_headers = crate::settings::HeaderMode::Always;
                    show_test_session(ws, "fixture");
                    mark_test_attached(ws);
                    show_test_snapshot(
                        ws,
                        json!({
                            "session_id": "fixture", "active_window_id": "w1", "windows": [{
                                "window_id": "w1", "focused_block_id": "b1", "layers": [{
                                    "layer_id": "tiles", "kind": "tiled", "layout": {"block_id": "b1"},
                                    "blocks": [{"block_id": "b1", "flavor": session::SHELL_FLAVOR, "ui": ["terminal"]}]
                                }]
                            }]
                        }),
                    );
                    replace_test_terminal_stream(ws, "b1", test_terminal_snapshot(80, 24, b"Lab output"));
                })
                .unwrap();
            test(workspace, view);
        },
    );
}

fn draw(view: &mut VisualTestContext) -> Value {
    view.update(|window, cx| {
        window.draw(cx).clear(cx);
        serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap()
    })
}

fn advance(view: &VisualTestContext, millis: u64) {
    view.read(|cx| cx.background_executor().clone()).advance_clock(Duration::from_millis(millis));
}

fn chips(tree: &Value, label: &str) -> usize {
    tree["nodes"].as_object().unwrap().values().filter(|node| node["aria"]["label"] == label).count()
}

fn pane_grid(ws: &Workspace) -> (Bounds<Pixels>, Bounds<Pixels>, (u16, u16)) {
    assert!(ws.surface.painted_grids.contains_key("b1"));
    let pane = ws.painted_bounds("b1").expect("painted terminal");
    let grid = ws.surface.metrics.as_ref().unwrap().grid_for(pane, ws.pane_inset("b1", pane));
    (ws.surface.stage_area, pane, grid)
}

#[::core::prelude::v1::test]
fn one_link_chip_per_layout_without_moving_the_grid() {
    with_stage("one_link_chip_per_layout_without_moving_the_grid", |workspace, view| {
        use ToolbarBehavior::{AlwaysShow, Hidden, ShowOnHover};
        use ToolbarLayout::{Above, Below, Left, Right};
        for (layout, behavior, quick) in [Above, Below, Left, Right]
            .into_iter()
            .flat_map(|layout| [AlwaysShow, ShowOnHover, Hidden].map(|behavior| (layout, behavior, false)))
            .chain([(Above, AlwaysShow, true)])
        {
            workspace
                .update(view, |ws, _, cx| {
                    ws.settings.toolbar_layout = layout;
                    ws.settings.toolbar_behavior = behavior;
                    ws.toolbar.layout_changed = true;
                    ws.toolbar.revealed_until = None;
                    if quick {
                        pin_test_quick_tab(ws);
                    }
                    mark_test_attached(ws);
                    cx.notify();
                })
                .unwrap();
            draw(view);
            let before = view.read(|cx| pane_grid(workspace.read(cx).unwrap()));
            workspace.update(view, |ws, window, cx| ws.observe_test_host_lost(window, cx)).unwrap();
            advance(view, 400);
            for revealed in [false, true, false] {
                let context = format!("{layout:?} {behavior:?} quick={quick} revealed={revealed}");
                workspace
                    .update(view, |ws, _, cx| {
                        ws.toolbar.revealed_until =
                            revealed.then(|| cx.background_executor().now() + Duration::from_secs(2));
                        cx.notify();
                    })
                    .unwrap();
                let tree = draw(view);
                let toolbar = !quick && !layout.has_sidebar() && (behavior == AlwaysShow || revealed);
                assert_eq!(chips(&tree, "Reconnecting"), 1, "{context}");
                assert_eq!(view.debug_bounds(BAR_CHIP).is_some(), toolbar, "{context}");
                let stage_chip = view.debug_bounds(STAGE_CHIP);
                assert_eq!(stage_chip.is_some(), !toolbar, "{context}");
                if let Some(chip) = stage_chip {
                    let stage = before.0;
                    assert!(stage.left() < chip.left() && chip.right() < stage.right(), "{context}: {chip:?}");
                    assert!(chip.top() >= stage.top() + px(crate::header::HEADER), "{context}: {chip:?}");
                }
                assert_eq!(view.read(|cx| pane_grid(workspace.read(cx).unwrap())), before, "{context}");
            }
        }
    });
}

#[::core::prelude::v1::test]
fn stage_chip_waits_and_only_reports_recovery_after_a_visible_drop() {
    with_stage("stage_chip_waits_and_only_reports_recovery_after_a_visible_drop", |workspace, view| {
        workspace
            .update(view, |ws, _, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Left;
                ws.control_state.begin_retry();
                cx.notify();
            })
            .unwrap();
        assert_eq!(chips(&draw(view), "Connecting"), 1);
        let drop_link = |view: &mut VisualTestContext| {
            workspace.update(view, |ws, window, cx| ws.observe_test_host_lost(window, cx)).unwrap();
        };
        let restore_link = |view: &mut VisualTestContext| {
            workspace
                .update(view, |ws, _, cx| {
                    ws.control_state.restored_at(Instant::now());
                    cx.notify();
                })
                .unwrap();
        };
        drop_link(view);
        assert_eq!(chips(&draw(view), "Reconnecting"), 0);
        advance(view, 399);
        assert_eq!(chips(&draw(view), "Reconnecting"), 0);
        restore_link(view);
        assert_eq!(chips(&draw(view), "Connected"), 0);

        drop_link(view);
        draw(view);
        view.run_until_parked();
        advance(view, 399);
        assert_eq!(chips(&draw(view), "Reconnecting"), 0);
        advance(view, 1);
        assert_eq!(chips(&draw(view), "Reconnecting"), 1);
        let at = view.debug_bounds(STAGE_CHIP).unwrap().center();
        view.simulate_mouse_move(at, None, Default::default());
        assert_eq!(view.read(|cx| workspace.read(cx).unwrap().surface.pointer), Some(at));
        restore_link(view);
        assert_eq!(chips(&draw(view), "Connected"), 1);

        workspace
            .update(view, |ws, _, cx| {
                ws.control_state.restored_at(Instant::now() - Duration::from_secs(2));
                cx.notify();
            })
            .unwrap();
        assert_eq!(chips(&draw(view), "Connected"), 0);
    });
}
