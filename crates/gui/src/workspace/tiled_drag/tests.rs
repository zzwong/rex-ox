mod property;
mod title;

use std::time::{Duration, Instant};

use gpui_kit::{
    App, AppContext, Keystroke, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, TestApp, TouchPhase,
    WindowHandle, point, size,
};
use rex_core::view::SessionView;
use serde_json::json;
use tokio::runtime::Runtime;

use super::*;
use crate::{
    settings::{HeaderMode, ToolbarBehavior, ToolbarLayout},
    workspace::{
        Ordered, ordered_queue,
        tests::{
            TestPeer,
            drag_resize::{down, input, motion, next_request, reply, request, up},
            open_test_workspace,
            script_question_keys::dispatch_key,
            test_control_peer, with_test_clipboard_workspace,
        },
    },
};

fn at(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds { origin: at(x, y), size: size(px(width), px(height)) }
}

#[test]
fn zones_use_outer_quarters_and_preview_halves_of_the_painted_tile() {
    let r = rect(20., 10., 200., 100.);
    for (p, zone, preview) in [
        (at(70., 60.), Zone::Left, rect(20., 10., 100., 100.)),
        (at(170., 60.), Zone::Right, rect(120., 10., 100., 100.)),
        (at(120., 35.), Zone::Top, rect(20., 10., 200., 50.)),
        (at(120., 85.), Zone::Bottom, rect(20., 60., 200., 50.)),
        (at(120., 60.), Zone::Middle, r),
        (at(70., 35.), Zone::Left, rect(20., 10., 100., 100.)),
        (at(71., 35.), Zone::Top, rect(20., 10., 200., 50.)),
    ] {
        assert_eq!(Zone::at(r, p), zone);
        assert_eq!(zone.preview(r), preview);
    }
}

#[test]
fn a_gap_hits_the_nearer_tile_but_the_exterior_margin_does_not() {
    let tiles = [("a", rect(6., 6., 104., 100.)), ("b", rect(118., 6., 70., 100.))];
    assert_eq!(tile_at(tiles.into_iter(), at(112., 35.), px(8.)), Some(tiles[0]));
    assert_eq!(tile_at(tiles.into_iter(), at(116., 35.), px(8.)), Some(tiles[1]));
    assert_eq!(tile_at(tiles.into_iter(), at(114., 35.), px(8.)), Some(tiles[0]));
    assert_eq!(tile_at(tiles.into_iter(), at(3., 35.), px(8.)), None);
    assert_eq!(tile_at(tiles.into_iter(), at(112., 3.), px(8.)), None);
    let from_animation = [("a", rect(0., 0., 100., 100.)), ("b", rect(70., 0., 100., 100.))];
    assert_eq!(tile_at(from_animation.into_iter(), at(80., 30.), px(8.)), Some(from_animation[1]));
}

#[test]
fn a_t_junction_hits_the_nearest_tile_even_without_an_aligned_neighbor() {
    let tiles = [
        ("left", rect(6., 6., 100., 208.)),
        ("top", rect(114., 6., 100., 100.)),
        ("bottom", rect(114., 114., 100., 100.)),
    ];
    for (p, tile) in [(at(107., 110.), 0), (at(113., 109.), 1), (at(113., 111.), 2)] {
        assert_eq!(tile_at(tiles.into_iter(), p, px(8.)), Some(tiles[tile]), "at {p:?}");
    }
    assert_eq!(tile_at(tiles.into_iter(), at(107., 3.), px(8.)), None);

    let cross =
        [("top-left", rect(6., 6., 100., 100.)), ("bottom-left", rect(6., 114., 100., 100.)), tiles[1], tiles[2]];
    assert_eq!(tile_at(cross.into_iter(), at(107., 109.), px(8.)), Some(cross[0]));
}

#[test]
fn a_vacated_notch_during_a_close_is_not_a_gutter() {
    let tiles = [("top", rect(6., 6., 208., 100.)), ("expanding", rect(114., 114., 100., 100.))];
    assert_eq!(tile_at(tiles.into_iter(), at(113., 157.), px(8.)), None);
    assert_eq!(tile_at(tiles.into_iter(), at(111., 113.), px(8.)), None);
    assert_eq!(tile_at(tiles.into_iter(), at(160., 113.), px(8.)), Some(tiles[1]));
}

fn draw(ws: WindowHandle<Workspace>, cx: &mut App) {
    cx.update_window(ws.into(), |_, w, cx| w.draw(cx).clear(cx)).unwrap();
}

fn with_drag_stage(
    name: &str,
    run: impl FnOnce(WindowHandle<Workspace>, &mut App, &mut ordered_queue::OrderedRx, Point<Pixels>, Bounds<Pixels>)
    + 'static,
) {
    with_drag_app(name, None, move |ws, app, rx, press, target, _| app.update(|cx| run(ws, cx, rx, press, target)));
}

fn drag_points(ws: &Workspace) -> (Point<Pixels>, Bounds<Pixels>) {
    let source = ws.painted_bounds("source").unwrap();
    let target = ws.painted_bounds("target").unwrap();
    (point(source.left() + px(17.), source.top() + px(crate::header::HEADER / 2.0)), target)
}

fn with_drag_app(
    name: &str,
    blocks: Option<serde_json::Value>,
    run: impl FnOnce(
        WindowHandle<Workspace>,
        &mut TestApp,
        &mut ordered_queue::OrderedRx,
        Point<Pixels>,
        Bounds<Pixels>,
        (&Runtime, &mut TestPeer),
    ) + 'static,
) {
    with_test_clipboard_workspace(module_path!(), name, move |ws, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        let connection = ctl.connection();
        let (tx, mut rx) = ordered_queue::channel();
        let (press, target) = app.update(|cx| {
            ws.update(cx, |ws, window, _| {
                ws.settings.toolbar_layout = ToolbarLayout::Above;
                ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                ws.settings.pane_headers = HeaderMode::Always;
                ws.settings.focus_follows_mouse = true;
                ws.rt = rt.handle().clone();
                crate::workspace::tests::bootstrap_test_display(ws, "s", connection);
                crate::workspace::tests::mark_test_attached(ws);
                ws.pane_drop_methods = Some(protocol::MethodCache::test_methods(12, connection));
                crate::workspace::tests::bootstrap_test_control_as(ws, 12, ctl, connection);
                ws.ordered_tx = Some(tx);
                let blocks = blocks.unwrap_or_else(|| json!([{"block_id":"target"},{"block_id":"source"}]));
                ws.on_view(json!({"session_id":"s", "revision":1, "active_window_id":"w", "windows":[{
                    "window_id":"w", "focused_block_id":"target", "layers":[{
                        "layer_id":"base", "kind":"tiled", "blocks": blocks,
                        "layout":{"split":{"direction":"horizontal", "ratio":0.68,
                            "before":{"block_id":"target"},"after":{"block_id":"source"}}}
                    }]
                }]}));
                assert!(window.is_window_active());
            })
            .unwrap();
            draw(ws, cx);
            drag_points(ws.read(cx).unwrap())
        });
        run(ws, app, &mut rx, press, target, (&rt, &mut peer));
    });
}

fn with_other_tab(state: &Workspace, active: &str) -> serde_json::Value {
    let mut view = state.snapshot().raw().clone();
    if SessionView::of(&view).window("other").is_none() {
        view["windows"].as_array_mut().unwrap().push(json!({
            "window_id":"other", "focused_block_id":"destination", "layers":[{
                "layer_id":"destination-layer", "kind":"tiled", "blocks":[{"block_id":"destination"}],
                "layout":{"block_id":"destination"}
            }]
        }));
    }
    view["revision"] = (state.view_floor() + 1).into();
    view["active_window_id"] = active.into();
    view
}

#[test]
fn dispatched_release_over_a_painted_tab_queues_a_cross_tab_drop() {
    with_drag_stage("dispatched_release_over_a_painted_tab_queues_a_cross_tab_drop", |ws, cx, rx, press, tile| {
        ws.update(cx, |state, _, _| state.on_view(with_other_tab(state, "w"))).unwrap();
        draw(ws, cx);
        let state = ws.read(cx).unwrap();
        let pill = (0..800)
            .map(|x| at(x as f32, state.surface.stage_area.top().as_f32() - 19.0))
            .find(|&at| state.pane_drop_strip_hit(at) == Some(PaneDropStripHit::Tab("other".into())))
            .expect("destination tab is painted");
        input(ws, cx, [down(press), motion(tile.center(), Some(MouseButton::Left))]);
        assert_eq!(ws.read(cx).unwrap().tiled_drag_strip_preview(), None);
        input(ws, cx, [motion(pill, Some(MouseButton::Left)), up(pill)]);
        let Ok(Ordered::PaneDrop(job)) = rx.try_recv() else { panic!("expected tab drop") };
        assert_eq!(job.test_tab_destination(), Some("other"));
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn a_sidebar_tab_row_takes_a_pane_drop_but_its_close_button_and_empty_space_do_not() {
    with_drag_stage(
        "a_sidebar_tab_row_takes_a_pane_drop_but_its_close_button_and_empty_space_do_not",
        |ws, cx, rx, _, _| {
            ws.update(cx, |state, _, _| state.on_view(with_other_tab(state, "w"))).unwrap();
            let other = || Some(PaneDropStripHit::Tab("other".into()));
            for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
                ws.update(cx, |state, _, _| {
                    state.settings.toolbar_layout = layout;
                    state.sidebar_open = true;
                    // A hovered row shows its close button at once.
                    state.motion = crate::motion::Style::Off;
                })
                .unwrap();
                draw(ws, cx);
                let (press, tile) = drag_points(ws.read(cx).unwrap());
                input(ws, cx, [down(press), motion(tile.center(), Some(MouseButton::Left))]);
                // The rows record their bounds only while a pane is dragged.
                draw(ws, cx);
                let state = ws.read(cx).unwrap();
                let stage = state.surface.stage_area;
                let column =
                    if layout == ToolbarLayout::Left { stage.left() - px(60.) } else { stage.right() + px(60.) };
                let on_other: Vec<_> = (0..600)
                    .map(|y| point(column, px(y as f32)))
                    .filter(|&at| state.pane_drop_strip_hit(at) == other())
                    .collect();
                let (Some(top), Some(bottom)) = (on_other.first(), on_other.last()) else {
                    panic!("{layout:?}: the other tab's row is a target")
                };
                let row = point(column, (top.y + bottom.y) / 2.);
                // The other tab's row is the last one, so this is the list's empty space below the rows.
                let empty = point(column, bottom.y + px(30.));
                assert!(empty.y < stage.bottom() - px(80.), "{layout:?}: above the sidebar's bottom row");
                assert_eq!(state.pane_drop_strip_hit(empty), None, "{layout:?}");

                input(ws, cx, [motion(row, Some(MouseButton::Left))]);
                // The test window does not deliver hover to the row; mark it as the pointer would.
                ws.update(cx, |_, window, cx| crate::chrome::hover_tracker("w:other".into())(&true, window, cx))
                    .unwrap();
                draw(ws, cx);
                let state = ws.read(cx).unwrap();
                assert_eq!(state.tiled_drag_strip_preview(), other(), "{layout:?}");
                let sidebar = if layout == ToolbarLayout::Left {
                    0..stage.left().as_f32() as i32
                } else {
                    stage.right().as_f32() as i32..(stage.right() + px(400.)).as_f32() as i32
                };
                let across: Vec<_> = sidebar.map(|x| point(px(x as f32), row.y)).collect();
                let close = across
                    .windows(3)
                    .find(|w| {
                        state.pane_drop_strip_hit(w[1]).is_none()
                            && across.iter().any(|at| at.x < w[1].x && state.pane_drop_strip_hit(*at) == other())
                            && across.iter().any(|at| at.x > w[1].x && state.pane_drop_strip_hit(*at) == other())
                    })
                    .map(|w| w[1])
                    .unwrap_or_else(|| panic!("{layout:?}: the hovered row's close button blocks the drop"));

                input(ws, cx, [motion(close, Some(MouseButton::Left))]);
                assert_eq!(ws.read(cx).unwrap().tiled_drag_strip_preview(), None, "{layout:?}");
                input(ws, cx, [up(close)]);
                assert!(rx.try_recv().is_err(), "{layout:?}: the close button is not a drop target");

                input(ws, cx, [down(press), motion(tile.center(), Some(MouseButton::Left))]);
                draw(ws, cx);
                input(ws, cx, [motion(empty, Some(MouseButton::Left))]);
                assert_eq!(ws.read(cx).unwrap().tiled_drag_strip_preview(), None, "{layout:?}");
                input(ws, cx, [up(empty)]);
                assert!(rx.try_recv().is_err(), "{layout:?}: empty sidebar space is not a drop target");

                input(ws, cx, [down(press), motion(tile.center(), Some(MouseButton::Left))]);
                draw(ws, cx);
                input(ws, cx, [motion(row, Some(MouseButton::Left)), up(row)]);
                let Ok(Ordered::PaneDrop(job)) = rx.try_recv() else {
                    panic!("{layout:?}: expected a sidebar row drop")
                };
                assert_eq!(job.test_tab_destination(), Some("other"), "{layout:?}");
                assert!(rx.try_recv().is_err());
            }
        },
    );
}

#[test]
fn dispatched_escape_restores_the_tab_after_a_confirmed_hover_switch() {
    with_drag_stage("dispatched_escape_restores_the_tab_after_a_confirmed_hover_switch", |ws, cx, rx, press, tile| {
        ws.update(cx, |state, window, cx| {
            state.on_view(with_other_tab(state, "w"));
            state.surface.focus.focus(window, cx);
        })
        .unwrap();
        input(ws, cx, [down(press), motion(tile.center(), Some(MouseButton::Left))]);
        ws.update(cx, |state, _, _| {
            state.test_queue_hover("other");
            state.on_view(with_other_tab(state, "other"));
        })
        .unwrap();
        assert!(matches!(rx.try_recv(), Ok(Ordered::TiledHover(focus)) if focus.test_destination() == "other"));
        dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
        assert!(matches!(rx.try_recv(), Ok(Ordered::TiledHover(focus)) if focus.test_destination() == "w"));
        assert!(ws.read(cx).unwrap().surface.drag.is_none());
        input(ws, cx, [up(tile.center())]);
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn back_after_a_submitted_hover_reads_the_new_origin_before_the_view_arrives() {
    with_drag_stage(
        "back_after_a_submitted_hover_reads_the_new_origin_before_the_view_arrives",
        |ws, cx, rx, press, tile| {
            input(ws, cx, [down(press), motion(tile.center(), Some(MouseButton::Left))]);
            ws.update(cx, |state, _, _| {
                state.test_queue_hover("other");
                assert_eq!(state.snapshot().active_window_id(), Some("w"));
                state.navigate(crate::history::Direction::Back);
            })
            .unwrap();
            assert!(matches!(rx.try_recv(), Ok(Ordered::TiledHover(_))));
            assert!(matches!(rx.try_recv(), Ok(Ordered::Navigate(step)) if step.test_picks_fresh_origin()));
        },
    );
}

#[test]
fn back_from_a_painted_hover_returns_without_changing_the_existing_walk() {
    use crate::history::{Direction, Location, Step};

    with_drag_stage(
        "back_from_a_painted_hover_returns_without_changing_the_existing_walk",
        |ws, cx, rx, press, tile| {
            ws.update(cx, |state, _, cx| {
                let mut initial = with_other_tab(state, "previous");
                initial["windows"].as_array_mut().unwrap().push(json!({
                    "window_id":"previous", "focused_block_id":"forward", "layers":[{
                        "kind":"tiled", "blocks":[{"block_id":"forward"}], "layout":{"block_id":"forward"}
                    }]
                }));
                state.on_view(initial);
                state.navigate(Direction::Back);
                let Ordered::Navigate(first) = rx.try_recv().unwrap() else { panic!("expected first Back") };
                first.test_land(state, with_other_tab(state, "w"), Some(12), cx);
                assert!(state.can_navigate(true));
            })
            .unwrap();
            draw(ws, cx);
            input(ws, cx, [down(press), motion(tile.center(), Some(MouseButton::Left))]);
            ws.update(cx, |state, _, _| {
                state.test_queue_hover("other");
                state.on_view(with_other_tab(state, "other"));
            })
            .unwrap();
            draw(ws, cx);
            assert!(matches!(rx.try_recv(), Ok(Ordered::TiledHover(_))));
            ws.update(cx, |state, _, cx| {
                state.navigate(Direction::Back);
                let Ordered::Navigate(back) = rx.try_recv().unwrap() else { panic!("expected Back after hover") };
                assert_eq!(back.test_step(), &Step::Reverse(None), "Back must first leave the hover tab");
                back.test_land(state, with_other_tab(state, "w"), Some(21), cx);
                assert!(state.can_navigate(true));

                state.navigate(Direction::Back);
                let Ordered::Navigate(older) = rx.try_recv().unwrap() else { panic!("expected older Back") };
                assert_eq!(older.test_step(), &Step::Reverse(Some(12)), "keep the original server cursor");
                let mut older_view = with_other_tab(state, "w");
                older_view["windows"][0]["focused_block_id"] = "source".into();
                older.test_land(state, older_view, Some(11), cx);

                state.navigate(Direction::Forward);
                let Ordered::Navigate(forward) = rx.try_recv().unwrap() else { panic!("expected Forward") };
                assert_eq!(forward.test_step(), &Step::Replay(Location::new("s", "w", "target")));
                let mut source_view = with_other_tab(state, "w");
                source_view["windows"][0]["focused_block_id"] = "target".into();
                forward.test_land(state, source_view, None, cx);

                state.navigate(Direction::Forward);
                let Ordered::Navigate(forward) = rx.try_recv().unwrap() else { panic!("expected original Forward") };
                assert_eq!(forward.test_step(), &Step::Replay(Location::new("s", "previous", "forward")));
                forward.test_land(state, with_other_tab(state, "previous"), None, cx);
                assert!(!state.can_navigate(true), "the hover tab is not a Forward stop");
            })
            .unwrap();
        },
    );
}

#[test]
fn activity_sidebar_leaves_the_visible_tile_handles_and_targets_available() {
    with_drag_stage("activity_sidebar_leaves_the_visible_tile_handles_and_targets_available", |ws, cx, rx, _, _| {
        for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
            ws.update(cx, |state, _, _| {
                state.settings.toolbar_layout = layout;
                state.sidebar_open = true;
                state.activity_sidebar = true;
            })
            .unwrap();
            draw(ws, cx);
            let state = ws.read(cx).unwrap();
            let source = state.painted_bounds("source").unwrap();
            let target = state.painted_bounds("target").unwrap();
            let press = point(source.left() + px(17.), source.top() + px(crate::header::HEADER / 2.0));
            let edge = point(target.left() + px(5.), target.center().y);
            input(ws, cx, [down(press), motion(edge, Some(MouseButton::Left)), up(edge)]);
            assert!(
                matches!(rx.try_recv(), Ok(Ordered::PaneDrop(job)) if job.test_split() == Some(("horizontal", "before")))
            );
        }
    });
}

#[test]
fn the_ghost_stays_inside_the_viewport_at_the_bottom_right() {
    let viewport = size(px(800.), px(600.));
    let (top, inset, from_right, width) = ghost_position(at(790., 590.), viewport);
    assert_eq!(top + GHOST_HEIGHT, px(576.));
    assert_eq!(inset, px(22.));
    assert!(from_right);
    assert_eq!(width, px(240.));
    assert_eq!(ghost_position(at(30., 20.), viewport), (px(34.), px(42.), false, px(240.)));
}

#[test]
fn the_tile_preview_does_not_paint_a_pointer_from_an_earlier_motion() {
    with_drag_stage("the_tile_preview_does_not_paint_a_pointer_from_an_earlier_motion", |ws, cx, _, press, tile| {
        input(ws, cx, [down(press), motion(tile.center(), Some(MouseButton::Left))]);
        let state = ws.read(cx).unwrap();
        let Some(Drag::Tiled(capture)) = &state.surface.drag else { panic!("no tiled drag") };
        assert_eq!(capture.painted_pointer(tile.center()), Some(tile.center()));
        assert_eq!(capture.painted_pointer(at(300., 12.)), None);
    });
}

#[test]
fn switched_tabs_offer_tile_targets_only_after_paint_and_navigation_cancels_the_drag() {
    with_drag_stage(
        "switched_tabs_offer_tile_targets_only_after_paint_and_navigation_cancels_the_drag",
        |ws, cx, rx, press, target| {
            input(ws, cx, [down(press), motion(target.center(), Some(MouseButton::Left))]);
            ws.update(cx, |state, window, _| {
                let Some(Drag::Tiled(capture)) = &mut state.surface.drag else { panic!("no tiled drag") };
                hover::Hover::test_sent(capture, "other");
                let Some(Drag::Tiled(capture)) = &state.surface.drag else { unreachable!() };
                assert_eq!(capture.hover.shown, "w");
                assert!(state.tiled_target(capture, target.center(), window).is_none());
            })
            .unwrap();
            ws.update(cx, |state, window, _| {
                let mut arriving = state.snapshot().raw().clone();
                arriving["windows"].as_array_mut().unwrap().push(json!({
                    "window_id": "other", "focused_block_id": "destination", "layers": [{
                        "layer_id":"destination-layer", "kind":"tiled", "blocks":[{"block_id":"destination"}],
                        "layout":{"block_id":"destination"}
                    }]
                }));
                arriving["revision"] = 2.into();
                arriving["active_window_id"] = "other".into();
                state.on_view(arriving);
                let Some(Drag::Tiled(capture)) = &state.surface.drag else { panic!("switch cancelled the drag") };
                assert_eq!(capture.hover.shown, "other");
                assert!(!capture.painted_tab);
                assert!(state.tiled_target(capture, target.center(), window).is_none());
            })
            .unwrap();
            draw(ws, cx);
            ws.update(cx, |state, window, _| {
                let Some(Drag::Tiled(capture)) = &state.surface.drag else { panic!("draw cancelled the drag") };
                let bounds = state.painted_bounds("destination").unwrap();
                assert_eq!(
                    state.tiled_target(capture, bounds.center(), window),
                    Some((
                        Target::Tile { window: "other".into(), block: "destination".into(), zone: Zone::Middle },
                        Zone::Left.preview(bounds)
                    ))
                );
                state.choose_switch_target();
                assert!(state.escape_pane_drag());
            })
            .unwrap();
            input(ws, cx, [up(target.center())]);
            assert!(rx.try_recv().is_err());
        },
    );
}

#[test]
fn an_overlay_cancels_capture_instead_of_accepting_a_drop_under_it() {
    with_drag_stage("an_overlay_cancels_capture_instead_of_accepting_a_drop_under_it", |ws, cx, rx, press, target| {
        input(ws, cx, [down(press), motion(target.center(), Some(MouseButton::Left))]);
        ws.update(cx, |state, window, cx| state.open_palette(crate::palette::Mode::Commands, window, cx)).unwrap();
        draw(ws, cx);
        assert!(ws.read(cx).unwrap().surface.drag.is_none());
        input(ws, cx, [up(target.center())]);
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn capture_defers_focus_and_mutation_and_rechecks_the_release_point() {
    with_drag_stage("capture_defers_focus_and_mutation_and_rechecks_the_release_point", |ws, cx, rx, press, target| {
        input(ws, cx, [down(press), motion(press + at(4., 0.), Some(MouseButton::Left))]);
        let focused = || Some("target");
        let state = ws.read(cx).unwrap();
        assert!(matches!(&state.surface.drag, Some(Drag::Tiled(c)) if c.active_pointer().is_none()));
        assert_eq!(state.focused_block().as_deref(), focused());
        assert!(rx.try_recv().is_err());

        let mid = target.center();
        input(ws, cx, [motion(mid, Some(MouseButton::Left))]);
        let state = ws.read(cx).unwrap();
        assert!(matches!(&state.surface.drag, Some(Drag::Tiled(c)) if c.active_pointer() == Some(mid)));
        assert_eq!(state.focused_block().as_deref(), focused());
        assert!(rx.try_recv().is_err());
        let edge = point(target.left() + px(5.), mid.y);
        input(ws, cx, [up(edge)]);
        let Ok(Ordered::PaneDrop(job)) = rx.try_recv() else { panic!("expected one ordered pane drop") };
        assert_eq!(
            job.test_split(),
            Some(("horizontal", "before")),
            "release, not the previous motion, chooses the action"
        );
        let state = ws.read(cx).unwrap();
        assert!(state.surface.drag.is_none());
        assert_eq!(state.painted_bounds("target"), Some(target));
        assert_eq!(state.focused_block().as_deref(), focused());
        assert!(rx.try_recv().is_err());
    });
}

fn ask(ws: WindowHandle<Workspace>, cx: &mut App, call_id: &str, timeout_ms: Option<u64>) -> Instant {
    let payload = json!({"call_id": call_id, "prompt": {"kind": "input"}, "timeout_ms": timeout_ms});
    ws.update(cx, |ws, window, cx| {
        let received_at = Instant::now();
        ws.prompt_requested(ws.accepted_epoch(), &payload, received_at, window, cx);
        assert!(ws.has_waiting_question());
        received_at
    })
    .unwrap()
}

fn end_question(ws: WindowHandle<Workspace>, cx: &mut App, call_id: &str) {
    ws.update(cx, |ws, _, cx| ws.prompt_ended(ws.accepted_epoch(), &json!({"call_id": call_id}), cx)).unwrap();
}

fn assert_question_waiting(ws: WindowHandle<Workspace>, cx: &App) {
    let state = ws.read(cx).unwrap();
    assert!(!state.has_script_question_card(), "the question opened over the stage");
    assert!(state.has_waiting_question(), "the question must wait for an explicit choice");
}

fn assert_open_question(ws: WindowHandle<Workspace>, cx: &App, call_id: &str) {
    let state = ws.read(cx).unwrap();
    let question = state.palette.as_ref().and_then(|p| p.prompt.as_ref()).expect("expected a script question card");
    assert_eq!(question.prompt.call_id, call_id);
    assert!(!state.has_waiting_question());
}

#[test]
fn a_question_during_a_tiled_drag_waits_through_the_swap_until_the_chip_is_clicked() {
    with_drag_stage(
        "a_question_during_a_tiled_drag_waits_through_the_swap_until_the_chip_is_clicked",
        |ws, cx, rx, press, target| {
            let mid = target.center();
            input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left))]);
            assert!(
                matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.active_pointer() == Some(mid))
            );
            ask(ws, cx, "during-drag", None);
            draw(ws, cx);
            assert_question_waiting(ws, cx);
            assert!(rx.try_recv().is_err());

            input(ws, cx, [up(mid)]);
            draw(ws, cx);
            let Ok(Ordered::PaneDrop(job)) = rx.try_recv() else { panic!("expected one ordered pane drop") };
            assert_eq!(job.test_split(), None, "the middle of the tile must queue a swap");
            assert!(rx.try_recv().is_err());
            assert!(!ws.read(cx).unwrap().pane_drag_captures_pointer());
            assert_question_waiting(ws, cx);

            let right = {
                let ws = ws.read(cx).unwrap();
                ws.bar_pads()[1] + ws.toolbar.window_buttons[1].width()
            };
            let chip = cx
                .update_window(ws.into(), |_, w, _| {
                    let frame = crate::chrome::client_frame_insets(w.window_decorations());
                    let eye = crate::toolbar::eye_right_inset(right, ToolbarLayout::Above);
                    // With no link indicator, this is inside the chip immediately left of Activity.
                    point(
                        w.viewport_size().width - frame.right - px(eye + 80.),
                        frame.top + px(crate::toolbar::TOOLBAR_H / 2.0),
                    )
                })
                .unwrap();
            input(ws, cx, [motion(chip, None), down(chip), up(chip)]);
            assert_open_question(ws, cx, "during-drag");
        },
    );
}

#[test]
fn the_closed_sidebar_question_chip_does_not_cover_a_drop_target_during_capture() {
    with_drag_stage(
        "the_closed_sidebar_question_chip_does_not_cover_a_drop_target_during_capture",
        |ws, cx, rx, _, _| {
            ws.update(cx, |ws, _, _| {
                ws.sidebar_open = false;
                let mut view = ws.snapshot().raw().clone();
                view["revision"] = json!(2);
                view["windows"][0]["layers"][0]["layout"]["split"]["direction"] = json!("vertical");
                ws.on_view(view);
            })
            .unwrap();
            for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
                let chip = ws
                    .update(cx, |ws, window, _| {
                        ws.settings.toolbar_layout = layout;
                        let frame = crate::chrome::client_frame_insets(window.window_decorations());
                        // The floating chip sits at top 5, right 12 and is 28 pixels high.
                        point(window.viewport_size().width - frame.right - px(30.), frame.top + px(19.))
                    })
                    .unwrap();
                draw(ws, cx);
                let (press, target) = drag_points(ws.read(cx).unwrap());
                assert!(target.contains(&chip), "{layout:?}: the chip must overlap the target tile");

                let drag_to_chip = || [down(press), motion(chip, Some(MouseButton::Left))];
                input(ws, cx, drag_to_chip());
                input(ws, cx, [up(chip)]);
                let Ok(Ordered::PaneDrop(control)) = rx.try_recv() else {
                    panic!("{layout:?}: expected a drop without a question")
                };

                input(ws, cx, drag_to_chip());
                assert!(
                    matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.active_pointer() == Some(chip))
                );
                ask(ws, cx, "at-edge", None);
                draw(ws, cx);
                assert_question_waiting(ws, cx);
                assert!(rx.try_recv().is_err());
                input(ws, cx, [up(chip)]);
                let Ok(Ordered::PaneDrop(job)) = rx.try_recv() else {
                    panic!("{layout:?}: the waiting chip blocked the drop")
                };
                assert_eq!(job.test_split(), control.test_split());
                assert!(rx.try_recv().is_err());

                draw(ws, cx);
                assert_question_waiting(ws, cx);
                input(ws, cx, [motion(chip, None), down(chip), up(chip)]);
                assert_open_question(ws, cx, "at-edge");
                end_question(ws, cx, "at-edge");
            }
        },
    );
}

#[test]
fn a_question_does_not_shift_the_hovered_tab_under_a_tiled_drag() {
    with_drag_stage("a_question_does_not_shift_the_hovered_tab_under_a_tiled_drag", |ws, cx, rx, press, target| {
        ws.update(cx, |state, _, _| {
            let mut view = with_other_tab(state, "w");
            for id in ["third", "fourth", "fifth", "sixth"] {
                view["windows"].as_array_mut().unwrap().push(json!({
                    "window_id": id, "focused_block_id": id, "layers": [{
                        "layer_id": id, "kind": "tiled", "blocks": [{"block_id": id}],
                        "layout": {"block_id": id}
                    }]
                }));
            }
            state.on_view(view);
        })
        .unwrap();
        draw(ws, cx);
        // Near the trailing edge of the second tab, where stealing space from the strip changes the hit.
        let pill = point(px(468.), ws.read(cx).unwrap().surface.stage_area.top() - px(19.));
        input(
            ws,
            cx,
            [down(press), motion(target.center(), Some(MouseButton::Left)), motion(pill, Some(MouseButton::Left))],
        );
        draw(ws, cx);
        assert_eq!(ws.read(cx).unwrap().tiled_drag_strip_preview(), Some(PaneDropStripHit::Tab("other".into())));
        ask(ws, cx, "tab-drop", None);
        draw(ws, cx);
        assert_question_waiting(ws, cx);
        assert!(rx.try_recv().is_err());

        input(ws, cx, [up(pill)]);
        let Ok(Ordered::PaneDrop(job)) = rx.try_recv() else { panic!("expected a cross-tab drop") };
        assert_eq!(job.test_tab_destination(), Some("other"));
        assert!(rx.try_recv().is_err());
        assert_question_waiting(ws, cx);
    });
}

#[test]
fn a_question_does_not_reveal_the_folded_toolbar_over_a_top_edge_drop() {
    with_drag_stage("a_question_does_not_reveal_the_folded_toolbar_over_a_top_edge_drop", |ws, cx, rx, _, _| {
        ws.update(cx, |ws, _, _| {
            ws.settings.toolbar_behavior = ToolbarBehavior::ShowOnHover;
            ws.toolbar.pointer_y = Some(220.);
            ws.toolbar.reveal.snap(0.);
            ws.toolbar.left_at = Some(Instant::now() - Duration::from_secs(10));
        })
        .unwrap();
        draw(ws, cx);
        let (press, target) = drag_points(ws.read(cx).unwrap());
        let edge = point(target.center().x, target.top() + px(12.));
        for question in [false, true] {
            input(ws, cx, [down(press), motion(edge, Some(MouseButton::Left))]);
            assert!(
                matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.active_pointer() == Some(edge))
            );
            if question {
                ask(ws, cx, "edge-drop", None);
            }
            draw(ws, cx);
            let reveal = ws.read(cx).unwrap().toolbar.reveal.value();
            assert!(rx.try_recv().is_err());

            input(ws, cx, [up(edge)]);
            let Ok(Ordered::PaneDrop(job)) = rx.try_recv() else {
                panic!("expected a top split at {edge:?} (question: {question}, toolbar reveal: {reveal})")
            };
            assert_eq!(job.test_split(), Some(("vertical", "before")));
            assert!(rx.try_recv().is_err());
        }
        draw(ws, cx);
        assert_question_waiting(ws, cx);
        assert_eq!(ws.read(cx).unwrap().toolbar.reveal.value(), 1.);
    });
}

#[test]
fn a_question_while_the_handle_is_armed_waits_through_click_to_focus() {
    with_drag_stage("a_question_while_the_handle_is_armed_waits_through_click_to_focus", |ws, cx, rx, press, _| {
        input(ws, cx, [down(press)]);
        let state = ws.read(cx).unwrap();
        assert!(matches!(&state.surface.drag, Some(Drag::Tiled(c)) if !c.started));
        assert_eq!(state.chosen_pane(), Some("target"));
        // Release before the next draw so only receipt can mark the question as explicit.
        ask(ws, cx, "armed", None);
        input(ws, cx, [up(press + at(3., 0.))]);
        draw(ws, cx);
        let state = ws.read(cx).unwrap();
        assert!(!state.pane_drag_captures_pointer());
        assert_eq!(state.chosen_pane(), Some("source"));
        assert!(rx.try_recv().is_err());
        assert_question_waiting(ws, cx);
    });
}

#[test]
fn escape_cancels_the_drag_without_answering_the_question() {
    const MARKER: &str = "fixture.after-release";
    with_drag_app(
        "escape_cancels_the_drag_without_answering_the_question",
        None,
        |ws, app, rx, press, target, (rt, peer)| {
            app.update(|cx| {
                let mid = target.center();
                input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left))]);
                ask(ws, cx, "before-escape", None);
                draw(ws, cx);
                assert_question_waiting(ws, cx);
                dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
                assert_question_waiting(ws, cx);
                assert_consume_cancelled(ws, cx, mid);
                draw(ws, cx);
                assert_question_waiting(ws, cx);
                assert!(rx.try_recv().is_err());
                ws.update(cx, |ws, window, cx| assert!(ws.open_waiting_question(window, cx))).unwrap();
                assert_open_question(ws, cx, "before-escape");

                // Replies are queued synchronously on this same connection, before the marker.
                ws.read(cx).unwrap().installed_control().unwrap().send(MARKER, json!(null));
            });
            rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let call = next_request(peer).await;
                        assert_ne!(call["method"], "client.reply", "unexpected reply: {call}");
                        if call["method"] == MARKER {
                            break;
                        }
                    }
                })
                .await
                .expect("peer did not receive the marker");
            });
        },
    );
}

#[test]
fn a_question_arriving_after_escape_waits_while_left_is_still_held() {
    with_drag_stage("a_question_arriving_after_escape_waits_while_left_is_still_held", |ws, cx, rx, press, target| {
        let mid = target.center();
        input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left))]);
        dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
        assert!(ws.read(cx).unwrap().pane_drag_captures_pointer());
        ask(ws, cx, "after-escape", None);
        draw(ws, cx);
        assert_question_waiting(ws, cx);
        assert!(ws.read(cx).unwrap().waiting_question_label(|_| true).is_none());
        assert_consume_cancelled(ws, cx, mid);
        draw(ws, cx);
        assert_question_waiting(ws, cx);
        assert!(ws.read(cx).unwrap().waiting_question_label(|_| true).is_some());
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn a_question_auto_opens_without_tiled_capture() {
    with_drag_stage("a_question_auto_opens_without_tiled_capture", |ws, cx, rx, _, _| {
        assert!(!ws.read(cx).unwrap().pane_drag_captures_pointer());
        ask(ws, cx, "idle", None);
        draw(ws, cx);
        assert_open_question(ws, cx, "idle");
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn expired_and_withdrawn_questions_do_not_open_after_tiled_release() {
    with_drag_stage("expired_and_withdrawn_questions_do_not_open_after_tiled_release", |ws, cx, rx, press, _| {
        input(ws, cx, [down(press)]);
        ask(ws, cx, "withdrawn", None);
        draw(ws, cx);
        assert_question_waiting(ws, cx);
        end_question(ws, cx, "withdrawn");
        assert!(!ws.read(cx).unwrap().has_waiting_question());

        let timeout_ms = 1_000;
        let deadline = ask(ws, cx, "expired", Some(timeout_ms)) + Duration::from_millis(timeout_ms);
        std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        input(ws, cx, [up(press)]);
        draw(ws, cx);
        let state = ws.read(cx).unwrap();
        assert!(!state.pane_drag_captures_pointer());
        assert!(!state.has_waiting_question());
        assert!(!state.has_script_question_card());
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn new_tab_drop_waits_for_focus_correction_before_animating_in_main() {
    with_drag_stage("new_tab_drop_waits_for_focus_correction_before_animating_in_main", |ws, cx, _, _, _| {
        let mut after_close = json!({"session_id":"s", "revision":2, "active_window_id":"w", "windows":[
            {"window_id":"w", "focused_block_id":"target", "layers":[{
                "layer_id":"base", "kind":"tiled", "blocks":[{"block_id":"target"}], "layout":{"block_id":"target"}
            }]},
            {"window_id":"new", "focused_block_id":"source", "layers":[{
                "layer_id":"base-new", "kind":"tiled", "blocks":[{"block_id":"source"}], "layout":{"block_id":"source"}
            }]}
        ]});
        ws.update(cx, |ws, _, _| {
            ws.motion = crate::motion::Style::Snappy;
            ws.surface.tiled_drop_presentation.submitted_transfer(
                "source".into(),
                "w".into(),
                None,
                Some(at(300., 25.)),
                1,
                Instant::now(),
            );
            assert!(ws.apply_view(after_close.clone()));
        })
        .unwrap();
        draw(ws, cx);
        let state = ws.read(cx).unwrap();
        assert_eq!(state.surface.stage_window.as_deref(), Some("w"));
        assert!(state.surface.placement.bounds_of("source").is_none());
        after_close["active_window_id"] = json!("new");
        after_close["revision"] = json!(3);
        ws.update(cx, |ws, _, _| assert!(ws.apply_view(after_close))).unwrap();
        draw(ws, cx);
        let state = ws.read(cx).unwrap();
        assert_eq!(state.surface.stage_window.as_deref(), Some("new"));
        assert_eq!(state.surface.tiled_drop_presentation.raised(), Some("source"));
        assert!(!state.surface.pane_motion["source"].settled());
    });
}

#[test]
fn lift_tracks_source_motion_without_reordering_drop_targets() {
    with_drag_stage("lift_tracks_source_motion_without_reordering_drop_targets", |ws, cx, _, _, target| {
        let gutter = point(target.right() + px(4.), target.center().y);
        let away = gutter + at(12., 0.);
        ws.update(cx, |ws, _, _| {
            ws.motion = crate::motion::Style::Snappy;
            let mut presentation = std::mem::take(&mut ws.surface.tiled_drop_presentation);
            presentation.submitted(
                "source".into(),
                "target".into(),
                protocol::Action::Swap,
                ws.view_floor(),
                ws.pane_drop_tab_in(ws.snapshot()),
                Instant::now(),
            );
            ws.surface.tiled_drop_presentation = presentation;
            ws.surface.tiled_drop_presentation.release_at = Some(gutter);
            assert!(ws.divider_hover_blocked_for_drop(gutter, true));
            assert!(!ws.divider_hover_blocked_for_drop(gutter, false));
            assert!(!ws.divider_hover_blocked_for_drop(away, true));
        })
        .unwrap();
        ws.update(cx, |ws, _, _| {
            let mut resized = ws.snapshot().raw().clone();
            resized["revision"] = json!(2);
            resized["windows"][0]["layers"][0]["layout"]["split"]["ratio"] = json!(0.6);
            ws.on_view(resized);
        })
        .unwrap();
        draw(ws, cx);
        assert!(ws.read(cx).unwrap().surface.tiled_drop_presentation.raised().is_none());
        ws.update(cx, |ws, _, _| {
            ws.on_view(json!({"session_id":"s", "revision":3, "active_window_id":"w", "windows":[{
                "window_id":"w", "focused_block_id":"target", "layers":[{
                    "layer_id":"base", "kind":"tiled", "blocks":[{"block_id":"target"},{"block_id":"source"}],
                    "layout":{"split":{"direction":"horizontal", "ratio":0.68,
                        "before":{"block_id":"source"},"after":{"block_id":"target"}}}
                }]
            }]}));
        })
        .unwrap();
        draw(ws, cx);
        let covered_divider = ws
            .update(cx, |ws, _, _| {
                assert!(!ws.surface.pane_motion["source"].settled());
                assert_eq!(ws.surface.placement.panes.first().unwrap().0, "source");
                assert_eq!(ws.surface.painted.first().unwrap().0, "source");
                assert_eq!(ws.surface.tiled_drop_presentation.raised(), Some("source"));
                let source = ws.painted_bounds("source").unwrap();
                let target = ws.painted_bounds("target").unwrap();
                let overlap = point(source.left().max(target.left()) + px(1.), source.top() + px(35.));
                assert!(source.contains(&overlap) && target.contains(&overlap));
                assert_eq!(ws.pane_under(overlap), Some("source"));
                assert_eq!(ws.hovered_pane_header(Some(overlap)), Some("source"));
                assert_eq!(
                    tile_at(ws.surface.painted.iter().map(|(b, r)| (b.as_str(), *r)), overlap, px(8.)).unwrap().0,
                    "target"
                );
                assert!(ws.divider_hover_blocked_for_drop(away, true));
                assert!(!ws.divider_hover_blocked_for_drop(away, false));
                let divider = ws.surface.placement.dividers[0].bounds.center();
                assert!(source.contains(&divider));
                divider
            })
            .unwrap();
        input(ws, cx, [down(covered_divider), up(covered_divider)]);
        assert_eq!(ws.read(cx).unwrap().chosen_pane(), Some("source"));
        assert!(!matches!(ws.read(cx).unwrap().surface.drag, Some(Drag::Divider { .. })));
        ws.update(cx, |ws, _, _| ws.motion = crate::motion::Style::Off).unwrap();
        draw(ws, cx);
        ws.update(cx, |ws, _, _| {
            assert!(ws.surface.pane_motion["source"].settled());
            assert_eq!(ws.surface.tiled_drop_presentation.raised(), None);
            assert!(!ws.divider_hover_blocked_for_drop(away, true));
        })
        .unwrap();
    });
}

#[test]
fn divider_hover_is_blocked_during_capture_and_at_the_release_point() {
    with_drag_stage("divider_hover_is_blocked_during_capture_and_at_the_release_point", |ws, cx, _, press, target| {
        let gutter = point(target.right() + px(4.), target.center().y);
        let check =
            |cx: &mut App, at, tiled| ws.update(cx, |ws, _, _| ws.divider_hover_blocked_for_drop(at, tiled)).unwrap();
        assert!(!check(cx, gutter, true));
        input(ws, cx, [down(press), motion(gutter, Some(MouseButton::Left))]);
        assert!(check(cx, gutter, true));
        assert!(check(cx, gutter, false));
        input(ws, cx, [up(gutter)]);
        assert!(check(cx, gutter, true));
        assert!(!check(cx, gutter, false));
        assert!(!check(cx, gutter + at(5., 0.), true));
        assert!(!check(cx, gutter, true));
    });
}

fn assert_consume_cancelled(ws: WindowHandle<Workspace>, cx: &mut App, at: Point<Pixels>) {
    let state = ws.read(cx).unwrap();
    assert!(state.surface.drag.is_none() && state.surface.left_drag_release.is_some());
    input(ws, cx, [up(at)]);
    let state = ws.read(cx).unwrap();
    assert!(state.surface.drag.is_none() && state.surface.left_drag_release.is_none());
}

#[test]
fn escape_resize_and_invalid_destinations_consume_release_without_dropping() {
    with_drag_stage(
        "escape_resize_and_invalid_destinations_consume_release_without_dropping",
        |ws, cx, rx, press, target| {
            let mid = target.center();
            let toolbar = point(mid.x, target.top() - px(5.));
            for at in [press, toolbar, point(px(-10.), mid.y)] {
                input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left)), up(at)]);
                assert!(ws.read(cx).unwrap().surface.drag.is_none());
                assert!(rx.try_recv().is_err());
            }

            input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left))]);
            dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
            assert_consume_cancelled(ws, cx, mid);
            assert!(rx.try_recv().is_err());

            input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left))]);
            cx.update_window(ws.into(), |_, w, cx| {
                let mut size = w.viewport_size();
                size.width += px(50.);
                w.resize(size);
                w.bounds_changed(cx);
            })
            .unwrap();
            assert_consume_cancelled(ws, cx, mid);
            assert!(rx.try_recv().is_err());
        },
    );
}

#[test]
fn releasing_over_the_folded_toolbar_restores_its_hover_without_dropping() {
    with_drag_stage("releasing_over_the_folded_toolbar_restores_its_hover_without_dropping", |ws, cx, rx, _, _| {
        let strip = ws
            .update(cx, |ws, window, _| {
                ws.settings.toolbar_behavior = ToolbarBehavior::ShowOnHover;
                ws.toolbar.reveal.snap(0.0);
                ws.toolbar.pointer_y = Some(200.0);
                ws.toolbar.left_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(10));
                let origin = crate::chrome::client_frame_insets(window.window_decorations());
                point(origin.left + px(240.0), origin.top + px(1.0))
            })
            .unwrap();
        draw(ws, cx);
        let state = ws.read(cx).unwrap();
        assert_eq!(state.toolbar.reveal.target(), 0.0);
        let press = state.painted_bounds("source").unwrap().origin + at(17., crate::header::HEADER / 2.0);
        input(ws, cx, [motion(press, None), down(press), motion(strip, Some(MouseButton::Left))]);
        assert!(matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.started));
        input(ws, cx, [up(strip)]);
        draw(ws, cx);
        let state = ws.read(cx).unwrap();
        assert_eq!(state.toolbar.reveal.target(), 1.0);
        assert!(state.surface.drag.is_none());
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn a_short_handle_click_focuses_only_on_release() {
    with_drag_stage("a_short_handle_click_focuses_only_on_release", |ws, cx, rx, press, _| {
        let near = press + at(3., 0.);
        input(ws, cx, [down(press), motion(near, Some(MouseButton::Left))]);
        assert_eq!(ws.read(cx).unwrap().chosen_pane(), Some("target"));
        input(ws, cx, [up(near)]);
        let state = ws.read(cx).unwrap();
        assert!(state.surface.drag.is_none());
        assert_eq!(state.chosen_pane(), Some("source"));
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn source_close_and_session_switch_cancel_and_keep_the_captured_release() {
    with_drag_stage(
        "source_close_and_session_switch_cancel_and_keep_the_captured_release",
        |ws, cx, rx, press, target| {
            let mid = target.center();
            input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left))]);
            ws.update(cx, |ws, window, cx| {
                ws.on_shown_session_event(
                    1,
                    &json!({"type":"block_closed", "payload":{"block_id":"source"}}),
                    (ws.accepted_epoch(), Instant::now(), window),
                    cx,
                );
            })
            .unwrap();
            assert_consume_cancelled(ws, cx, mid);
            assert!(rx.try_recv().is_err());

            ws.update(cx, |ws, _, _| {
                ws.terminals.lift_test_tombstones();
            })
            .unwrap();
            input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left))]);
            assert!(matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.started));
            ws.update(cx, |ws, _, cx| {
                ws.install_switched_view("other".into(), json!({"session_id":"other", "revision":1, "windows":[]}), cx)
                    .unwrap();
            })
            .unwrap();
            draw(ws, cx);
            assert_consume_cancelled(ws, cx, mid);
            assert!(rx.try_recv().is_err());
        },
    );
}

#[test]
fn deactivation_cancels_the_drag_before_release() {
    with_drag_app("deactivation_cancels_the_drag_before_release", None, |ws, app, rx, press, target, _| {
        let mid = target.center();
        app.update(|cx| {
            input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left))]);
            assert!(matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.started));
            let rt = ws.read(cx).unwrap().rt.clone();
            let other = open_test_workspace(&rt, cx);
            other.update(cx, |_, window, _| window.activate_window()).unwrap();
        });
        app.update(|cx| {
            assert!(!ws.read(cx).unwrap().surface.window_active);
            assert_consume_cancelled(ws, cx, mid);
            assert!(rx.try_recv().is_err());
        });
    });
}

#[test]
fn hover_focus_does_not_take_away_the_unfocused_header_handle() {
    with_drag_app(
        "hover_focus_does_not_take_away_the_unfocused_header_handle",
        None,
        |ws, app, rx, press, target, _| {
            app.update(|cx| input(ws, cx, [motion(target.center(), None), motion(press, None)]));
            assert!(app.read(|cx| ws.read(cx).unwrap().surface.hover_focus.due().is_none()));
            std::thread::sleep(std::time::Duration::from_millis(80));
            app.update(|cx| {
                assert_eq!(ws.read(cx).unwrap().chosen_pane(), Some("target"));
                input(ws, cx, [motion(press + at(20., 48.), None)]);
                assert!(
                    ws.read(cx).unwrap().surface.hover_focus.due().is_some(),
                    "a single move into the body can focus it"
                );
                input(ws, cx, [motion(press, None), down(press), motion(target.center(), Some(MouseButton::Left))]);
                assert!(matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.started));
                assert!(rx.try_recv().is_err());
            });
        },
    );
}

#[test]
fn missing_release_restores_hover_but_cannot_drop_on_a_late_release() {
    with_drag_stage("missing_release_restores_hover_but_cannot_drop_on_a_late_release", |ws, cx, rx, press, target| {
        let mid = target.center();
        let next = mid + at(10., 0.);
        input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left)), motion(next, None)]);
        assert_eq!(ws.read(cx).unwrap().surface.pointer, Some(next));
        assert_consume_cancelled(ws, cx, mid);
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn an_ambiguous_wayland_button_stays_captured_after_escape() {
    with_drag_stage("an_ambiguous_wayland_button_stays_captured_after_escape", |ws, cx, rx, press, target| {
        let mid = target.center();
        let PlatformInput::MouseUp(mut right) = up(mid) else { unreachable!() };
        right.button = MouseButton::Right;
        input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left)), PlatformInput::MouseUp(right)]);
        dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
        let next = mid + at(10., 0.);
        input(ws, cx, [motion(next, None)]);
        let state = ws.read(cx).unwrap();
        assert!(state.surface.left_drag_release == Some(ReleaseSuppression::UnknownButton));
        assert_ne!(state.surface.pointer, Some(next));
        assert_consume_cancelled(ws, cx, mid);
        assert!(rx.try_recv().is_err());
    });
}

fn track_mouse(ws: WindowHandle<Workspace>, cx: &mut App) {
    ws.update(cx, |ws, _, _| {
        ws.settings.smooth_terminal_resizing = false;
        let mut tty =
            ghostty_vt::Terminal::new(ghostty_vt::terminal::Options { cols: 100, rows: 80, max_scrollback: 128 << 10 })
                .unwrap();
        tty.resize(100, 80, 8, 20).unwrap();
        tty.vt_write(b"\x1b[?1002h\x1b[?1006h");
        crate::workspace::tests::install_test_mirror(ws, "target", rex_core::pane::Pane::for_terminal(tty).unwrap());
    })
    .unwrap();
    draw(ws, cx);
}

#[test]
fn middle_button_cannot_start_a_terminal_gesture_while_cancelled_left_is_held() {
    with_drag_stage(
        "middle_button_cannot_start_a_terminal_gesture_while_cancelled_left_is_held",
        |ws, cx, rx, press, target| {
            track_mouse(ws, cx);
            let body = target.origin + at(37., 60.);
            let PlatformInput::MouseDown(mut middle_down) = down(body) else { unreachable!() };
            let PlatformInput::MouseUp(mut middle_up) = up(body) else { unreachable!() };
            middle_down.button = MouseButton::Middle;
            middle_up.button = MouseButton::Middle;
            let middle = || [PlatformInput::MouseDown(middle_down.clone()), PlatformInput::MouseUp(middle_up.clone())];

            input(ws, cx, [down(press), motion(body, Some(MouseButton::Left))]);
            assert!(matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.started));
            dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
            assert!(ws.read(cx).unwrap().surface.left_drag_release.is_some());
            input(ws, cx, middle().into_iter().chain([up(body)]));
            let state = ws.read(cx).unwrap();
            assert!(state.surface.drag.is_none() && state.surface.left_drag_release.is_none());
            assert!(state.test_writes.take().is_empty());
            assert!(rx.try_recv().is_err());

            input(ws, cx, middle());
            let state = ws.read(cx).unwrap();
            assert!(state.surface.drag.is_none());
            let reports = state.test_writes.take();
            assert_eq!(reports.len(), 2);
            assert!(reports[0].1.starts_with(b"\x1b[<1;") && reports[0].1.ends_with(b"M"));
            assert!(reports[1].1.starts_with(b"\x1b[<1;") && reports[1].1.ends_with(b"m"));
        },
    );
}

#[test]
fn wheel_does_not_reach_the_terminal_until_tiled_capture_ends() {
    with_drag_stage("wheel_does_not_reach_the_terminal_until_tiled_capture_ends", |ws, cx, rx, press, target| {
        track_mouse(ws, cx);
        let body = target.origin + at(37., 60.);
        let wheel = || {
            PlatformInput::Scroll(ScrollEvent {
                position: body,
                delta: ScrollDelta::Lines(point(0., 3.)),
                modifiers: Default::default(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            })
        };
        input(ws, cx, [down(press), motion(body, Some(MouseButton::Left))]);
        assert!(matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.started));
        input(ws, cx, [wheel()]);
        assert!(ws.read(cx).unwrap().test_writes.take().is_empty(), "wheel leaked during the drag");
        dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
        input(ws, cx, [motion(body, Some(MouseButton::Left)), wheel()]);
        assert!(ws.read(cx).unwrap().test_writes.take().is_empty(), "wheel leaked after Escape with Left held");
        assert_consume_cancelled(ws, cx, body);
        assert!(rx.try_recv().is_err());

        // GPUI suppresses hover until the pointer moves after a key press.
        input(ws, cx, [motion(body + at(1., 0.), None)]);
        assert!(ws.read(cx).unwrap().test_writes.take().iter().all(|(_, bytes)| bytes.is_empty()));
        input(ws, cx, [wheel()]);
        let reports = ws.read(cx).unwrap().test_writes.take();
        assert_eq!(reports.len(), 1, "ordinary terminal wheel reporting stopped");
        assert_eq!(reports[0].0, "target");
        assert_eq!(reports[0].1.split(|&b| b == b'M').filter(|p| p.starts_with(b"\x1b[<64;")).count(), 3);
    });
}

#[test]
fn quick_rejects_the_same_tiled_drag_an_ordinary_workspace_accepts() {
    with_drag_stage("quick_rejects_the_same_tiled_drag_an_ordinary_workspace_accepts", |ws, cx, rx, press, target| {
        let gesture = || [down(press), motion(target.center(), Some(MouseButton::Left))];
        input(ws, cx, gesture());
        assert!(matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.started));
        dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
        assert_consume_cancelled(ws, cx, target.center());
        ws.update(cx, |ws, _, _| crate::workspace::tests::pin_test_quick_tab(ws)).unwrap();
        input(ws, cx, gesture());
        assert!(!matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(_))));
        input(ws, cx, [up(target.center())]);
        while let Ok(job) = rx.try_recv() {
            assert!(!matches!(job, Ordered::PaneDrop(_)));
        }
    });
}

#[test]
fn a_zoom_cancels_the_drag_even_before_the_stage_repaints() {
    with_drag_stage("a_zoom_cancels_the_drag_even_before_the_stage_repaints", |ws, cx, rx, press, target| {
        let mid = target.center();
        input(ws, cx, [down(press), motion(mid, Some(MouseButton::Left))]);
        ws.update(cx, |ws, _, _| {
            let mut view = ws.snapshot().raw().clone();
            view["revision"] = 2.into();
            view["windows"][0]["tiled_zoomed_block_id"] = "source".into();
            ws.on_view(view);
            assert!(!ws.can_drag_tiled("source"));
        })
        .unwrap();
        assert_consume_cancelled(ws, cx, mid);
        assert!(rx.try_recv().is_err());
    });
}

#[test]
fn only_a_failure_for_the_shown_connection_and_session_reports_and_refreshes() {
    with_test_clipboard_workspace(
        module_path!(),
        "only_a_failure_for_the_shown_connection_and_session_reports_and_refreshes",
        |ws, app| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
            let connection = ctl.connection();
            app.update(|cx| {
                ws.update(cx, |ws, _, _| {
                    crate::workspace::tests::bootstrap_test_control_as(ws, 3, ctl, connection);
                    ws.rt = rt.handle().clone();
                    crate::workspace::tests::show_test_session(ws, "s");
                    let failure = |control_id, connection, session: &str| protocol::Update::Failed {
                        surface: SurfaceKey::Main,
                        control_id,
                        connection,
                        session: session.into(),
                        rejected_source: None,
                        message: "pane drop refused".into(),
                    };
                    for stale in [
                        failure(2, connection, "s"),
                        failure(3, connection + 1, "s"),
                        failure(3, connection, "elsewhere"),
                    ] {
                        ws.on_pane_drop_update(stale);
                        assert!(ws.toast.is_none());
                    }
                    ws.on_pane_drop_update(failure(3, connection, "s"));
                    assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "pane drop refused");
                })
                .unwrap()
            });
            rt.block_on(async {
                let id = request(&mut peer, "session.view", json!({"session_id":"s"})).await;
                reply(&mut peer, id, json!({"session_id":"s", "revision":1, "windows":[]})).await;
            });
            app.update(|cx| {
                ws.update(cx, |ws, window, cx| {
                    ws.drop_connection(window, cx);
                    ws.toast = None;
                    ws.on_pane_drop_update(protocol::Update::Failed {
                        surface: SurfaceKey::Main,
                        control_id: 3,
                        connection,
                        session: "s".into(),
                        rejected_source: None,
                        message: "old connection failure".into(),
                    });
                    assert!(ws.toast.is_none());
                })
                .unwrap()
            });
        },
    );
}

#[test]
fn a_drawn_float_covers_the_tile_behind_it() {
    with_drag_stage("a_drawn_float_covers_the_tile_behind_it", |ws, cx, rx, press, target| {
        ws.update(cx, |ws, _, _| {
            let mut view = ws.snapshot().raw().clone();
            view["revision"] = 2.into();
            view["windows"][0]["layers"].as_array_mut().unwrap().push(json!({
                "layer_id":"float", "kind":"floating", "bounds":[0.20,0.25,0.3,0.5],
                "blocks":[{"block_id":"cover"}], "layout":{"block_id":"cover"}
            }));
            ws.on_view(view);
        })
        .unwrap();
        draw(ws, cx);
        let covered = target.center();
        assert!(ws.read(cx).unwrap().painted_bounds("cover").unwrap().contains(&covered));
        input(ws, cx, [down(press), motion(covered, Some(MouseButton::Left))]);
        assert!(matches!(&ws.read(cx).unwrap().surface.drag, Some(Drag::Tiled(c)) if c.started));
        input(ws, cx, [up(covered)]);
        assert!(ws.read(cx).unwrap().surface.drag.is_none());
        assert!(rx.try_recv().is_err());
    });
}
