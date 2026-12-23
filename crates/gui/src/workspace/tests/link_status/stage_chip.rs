use super::*;
use crate::{motion::Style, settings::ToolbarBehavior};
use gpui_kit::{Bounds, NoopTextSystem, Pixels, VisualTestContext, WindowVisibility, px, size};
use std::{cell::RefCell, rc::Rc};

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

fn tree(view: &mut VisualTestContext) -> Value {
    view.update(|window, _| serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap())
}

fn advance(view: &VisualTestContext, by: Duration) {
    let executor = view.executor();
    while executor.tick() {}
    executor.advance_clock(by);
    while executor.tick() {}
}

fn notifications(
    view: &VisualTestContext,
    workspace: WindowHandle<Workspace>,
) -> (Rc<RefCell<Vec<Instant>>>, gpui_kit::Subscription) {
    let times = Rc::new(RefCell::new(Vec::new()));
    let sub = view.cx.update(|cx| {
        let times = times.clone();
        cx.observe(&workspace.entity(cx).unwrap(), move |_, cx| {
            times.borrow_mut().push(cx.background_executor().now());
        })
    });
    (times, sub)
}

fn lose(workspace: WindowHandle<Workspace>, view: &mut VisualTestContext) {
    workspace.update(view, |ws, window, cx| ws.observe_test_host_lost(window, cx)).unwrap();
}

fn restore(workspace: WindowHandle<Workspace>, view: &mut VisualTestContext) {
    workspace
        .update(view, |ws, _, cx| {
            ws.mark_link_restored(cx);
            cx.notify();
        })
        .unwrap();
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
            let before = view.read(|cx| pane_grid(workspace.read(cx).unwrap()));
            lose(workspace, view);
            advance(view, Duration::from_millis(400));
            for revealed in [false, true, false] {
                let context = format!("{layout:?} {behavior:?} quick={quick} revealed={revealed}");
                workspace
                    .update(view, |ws, _, cx| {
                        ws.toolbar.revealed_until =
                            revealed.then(|| cx.background_executor().now() + Duration::from_secs(2));
                        cx.notify();
                    })
                    .unwrap();
                let tree = tree(view);
                let toolbar = !quick && !layout.has_sidebar() && (behavior == AlwaysShow || revealed);
                assert_eq!(chips(&tree, "Reconnecting"), 1, "{context}");
                assert_eq!(view.debug_bounds(BAR_CHIP).is_some(), toolbar, "{context}");
                let stage_chip = view.debug_bounds(STAGE_CHIP);
                assert_eq!(stage_chip.is_some(), !toolbar, "{context}");
                if let Some(chip) = stage_chip {
                    let stage = before.0;
                    assert!(stage.left() < chip.left() && chip.right() < stage.right(), "{context}: {chip:?}");
                    assert!(chip.top() >= stage.top() + px(crate::header::HEADER), "{context}: {chip:?}");
                    assert!((chip.center().x - stage.center().x).abs() <= px(1.0), "{context}: {chip:?}");
                }
                assert_eq!(view.read(|cx| pane_grid(workspace.read(cx).unwrap())), before, "{context}");
            }
        }
    });
}

#[::core::prelude::v1::test]
fn idle_stage_chip_appears_and_expires_on_its_wakes() {
    with_stage("idle_stage_chip_appears_and_expires_on_its_wakes", |workspace, view| {
        let (notified, _sub) = notifications(view, workspace);
        let clock = view.executor();
        for motion in [Style::Off, Style::Natural, Style::Snappy] {
            workspace
                .update(view, |ws, _, cx| {
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.motion = motion;
                    ws.control_state.begin_retry();
                    cx.notify();
                })
                .unwrap();
            assert_eq!(chips(&tree(view), "Connecting"), 1);
            let lost = clock.now();
            lose(workspace, view);
            assert_eq!(chips(&tree(view), "Reconnecting"), 0);
            advance(view, Duration::from_millis(399));
            assert_eq!(chips(&tree(view), "Reconnecting"), 0);
            advance(view, Duration::from_millis(1));
            assert!(
                notified.borrow().contains(&(lost + Duration::from_millis(400))),
                "the delay wakes the idle stage ({motion:?})"
            );
            if motion != Style::Off {
                advance(view, Duration::from_millis(16));
                assert!(view.update(|window, cx| window.simulate_next_frame(cx)) > 0, "the wake starts the fade");
            }
            assert_eq!(chips(&tree(view), "Reconnecting"), 1);

            let at = view.debug_bounds(STAGE_CHIP).unwrap().center();
            view.simulate_mouse_move(at, None, Default::default());
            assert_eq!(view.read(|cx| workspace.read(cx).unwrap().surface.pointer), Some(at));
            restore(workspace, view);
            assert_eq!(chips(&tree(view), "Connected"), 1);
            let at = view.read(|cx| restored_at(workspace.read(cx).unwrap()));
            let fade = crate::motion::link_chip_fade(motion);
            if !fade.is_zero() {
                advance(view, RESTORED - fade);
                assert!(
                    notified.borrow().contains(&(at + RESTORED - fade)),
                    "the exit fade wakes the idle stage ({motion:?})"
                );
            }
            advance(view, if fade.is_zero() { RESTORED } else { fade });
            assert_eq!(view.read(|cx| restored_at(workspace.read(cx).unwrap())), at);
            advance(view, Duration::from_millis(1));
            assert!(
                notified.borrow().contains(&(at + RESTORED + Duration::from_nanos(1))),
                "expiry wakes the idle stage ({motion:?})"
            );
            assert_eq!(chips(&tree(view), "Connected"), 0);
        }
    });
}

#[::core::prelude::v1::test]
fn revealing_the_toolbar_cannot_show_an_unearned_recovery() {
    with_stage("revealing_the_toolbar_cannot_show_an_unearned_recovery", |workspace, view| {
        workspace
            .update(view, |ws, _, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.settings.toolbar_behavior = ToolbarBehavior::ShowOnHover;
                cx.notify();
            })
            .unwrap();
        lose(workspace, view);
        advance(view, Duration::from_millis(250));
        assert_eq!(chips(&tree(view), "Reconnecting"), 0);
        restore(workspace, view);
        assert_eq!(chips(&tree(view), "Connected"), 0);
        workspace
            .update(view, |ws, _, cx| {
                ws.toolbar.revealed_until = Some(cx.background_executor().now() + RESTORED);
                cx.notify();
            })
            .unwrap();
        assert_eq!(chips(&tree(view), "Connected"), 0, "revealed toolbar");
        workspace
            .update(view, |ws, _, cx| {
                ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                cx.notify();
            })
            .unwrap();
        assert_eq!(chips(&tree(view), "Connected"), 0, "always-visible toolbar");
        lose(workspace, view);
        assert_eq!(chips(&tree(view), "Reconnecting"), 1, "no delay with always-visible toolbar");
        restore(workspace, view);
        assert_eq!(chips(&tree(view), "Connected"), 1);
    });
}

#[::core::prelude::v1::test]
fn drops_during_an_outage_do_not_restart_its_delay() {
    with_stage("drops_during_an_outage_do_not_restart_its_delay", |workspace, view| {
        workspace
            .update(view, |ws, _, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Left;
                cx.notify();
            })
            .unwrap();
        lose(workspace, view);
        advance(view, Duration::from_millis(250));
        lose(workspace, view);
        advance(view, Duration::from_millis(150));
        assert_eq!(chips(&tree(view), "Reconnecting"), 1);
        lose(workspace, view);
        assert_eq!(chips(&tree(view), "Reconnecting"), 1, "still shown after another drop");
        lose(workspace, view);
        restore(workspace, view);
        assert_eq!(chips(&tree(view), "Connected"), 1);
    });
}

#[::core::prelude::v1::test]
fn folding_toolbar_hands_off_at_half_without_restarting_the_fade() {
    with_stage("folding_toolbar_hands_off_at_half_without_restarting_the_fade", |workspace, view| {
        workspace
            .update(view, |ws, _, cx| {
                ws.motion = Style::Natural;
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.settings.toolbar_behavior = ToolbarBehavior::ShowOnHover;
                ws.toolbar.reveal.snap(0.0);
                cx.notify();
            })
            .unwrap();
        lose(workspace, view);
        assert_eq!(chips(&tree(view), "Reconnecting"), 0, "the drop starts with the toolbar folded");
        advance(view, Duration::from_millis(600));
        for (reveal, toolbar) in [(0.25, false), (0.75, true), (0.25, false)] {
            workspace
                .update(view, |ws, _, cx| {
                    ws.toolbar.reveal.snap(reveal);
                    ws.toolbar.revealed_until = toolbar.then(|| cx.background_executor().now() + RESTORED);
                    cx.notify();
                })
                .unwrap();
            assert_eq!(chips(&tree(view), "Reconnecting"), 1, "reveal={reveal}");
            assert_eq!(view.debug_bounds(BAR_CHIP).is_some(), toolbar, "reveal={reveal}");
            assert_eq!(view.debug_bounds(STAGE_CHIP).is_some(), !toolbar, "reveal={reveal}");
        }
    });
}

#[::core::prelude::v1::test]
fn suppressed_recovery_unblocks_update_restart_without_a_visible_stage() {
    use crate::updates::restart::Blocked;

    with_stage("suppressed_recovery_unblocks_update_restart_without_a_visible_stage", |template, view| {
        let rt = view.read(|cx| template.read(cx).unwrap().rt.clone());
        let workspace = view.cx.update(|cx| open_test_workspace_at(&rt, "/lab/fixture.sock", cx));
        let entity = view.read(|cx| workspace.entity(cx).unwrap());
        let mut view = VisualTestContext::from_window(workspace.into(), &view.cx);
        let (_rt, _peer) = workspace.update(&mut view, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
        let restart = |view: &mut VisualTestContext| {
            view.update(|window, cx| entity.read(cx).restart_host(window, Default::default(), cx).map(|_| ()))
        };
        assert_eq!(restart(&mut view), Ok(()));
        for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
            workspace
                .update(&mut view, |ws, _, cx| {
                    ws.settings.toolbar_layout = layout;
                    if layout == ToolbarLayout::Left {
                        show_test_snapshot(ws, json!({"session_id":"fixture", "windows":[]}));
                        assert!(ws.shows_empty_session());
                    } else {
                        show_test_snapshot(ws, focused_pane_view(session::SHELL_FLAVOR));
                    }
                    cx.notify();
                })
                .unwrap();
            if layout == ToolbarLayout::Right {
                view.simulate_visibility_change(WindowVisibility::Hidden);
            }
            lose(workspace, &mut view);
            restore(workspace, &mut view);
            assert_eq!(restart(&mut view), Err(Blocked::Attachment));
            advance(&view, RESTORED);
            assert_eq!(restart(&mut view), Err(Blocked::Attachment));
            advance(&view, Duration::from_millis(1));
            assert_eq!(restart(&mut view), Ok(()), "{layout:?}");
        }

        view.simulate_visibility_change(WindowVisibility::Visible);
        workspace
            .update(&mut view, |ws, _, cx| {
                ws.presenters = Default::default();
                ws.open_test_presenter("w1", cx);
                assert!(ws.presented_tab("w1").is_some());
            })
            .unwrap();
        lose(workspace, &mut view);
        restore(workspace, &mut view);
        advance(&view, RESTORED + Duration::from_millis(1));
        assert!(view.read(|cx| matches!(workspace.read(cx).unwrap().status(), Link::Up)));
        assert_eq!(restart(&mut view), Err(Blocked::Detached), "only the presenter still blocks restart");
    });
}
