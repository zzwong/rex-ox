use super::*;
use crate::header::{self, HeaderBtn};

#[test]
fn a_painted_button_runs_its_command() {
    with_drag_app("title::header_press::a_painted_button_runs_its_command", None, |ws, app, _, _, _, (rt, peer)| {
        app.update(|cx| {
            let state = ws.read(cx).unwrap();
            let tile = state.painted_bounds("source").unwrap();
            let hover = point(
                tile.right() - px(header::BTN_INSET + header::BTN_PITCH + header::BTN / 2.),
                header::bar(tile).center().y,
            );
            assert_eq!(state.button_at(hover).unwrap().btn, HeaderBtn::Zoom);
            assert!(state.surface.painted_header_buttons.iter().all(|hit| hit.block != "source"));
            input(ws, cx, [motion(hover, None)]);
            draw(ws, cx);
            let state = ws.read(cx).unwrap();
            assert_eq!(state.surface.hovered_btn, Some(("source".into(), HeaderBtn::Zoom)));
            let hit = state.painted_button_at(hover).expect("hovering paints the button");
            assert!(hit.enabled && hit.btn == HeaderBtn::Zoom);
            let press = hit.bounds.center();
            input(ws, cx, [down(press)]);
            assert!(matches!(
                &ws.read(cx).unwrap().surface.drag,
                Some(Drag::HeaderButton { block, btn: HeaderBtn::Zoom, .. }) if block == "source"
            ));
            input(ws, cx, [up(press)]);
        });
        rt.block_on(async {
            let id = request(peer, "session.zoom_block", json!({"session_id":"s", "block_id":"source"})).await;
            reply(peer, id, json!({})).await;
        });
    });
}

#[test]
fn a_press_on_a_nondraggable_title_focuses_the_pane_without_running_a_button() {
    with_drag_stage(
        "title::header_press::a_press_on_a_nondraggable_title_focuses_the_pane_without_running_a_button",
        |ws, cx, _, _, _| {
            ws.update(cx, |ws, _, _| {
                ws.motion = crate::motion::Style::Off;
                ws.settings.focus_follows_mouse = false;
                ws.pane_drop_methods = None;
                compact_source(ws, 173., "A long synthetic pane title", None);
            })
            .unwrap();
            draw(ws, cx);
            let press = ws
                .update(cx, |ws, window, _| {
                    assert_eq!(ws.stage_focused_block(), Some("target"));
                    assert!(!ws.can_drag_tiled("source"));
                    assert!(!ws.surface.painted_drag_pills.contains_key("source"));
                    let tile = ws.painted_bounds("source").unwrap();
                    let end = ws.test_main_resting_title_end("source", tile, window);
                    let press = (TITLE as i32..tile.size.width.as_f32() as i32)
                        .map(|x| tile.origin + at(x as f32, header::HEADER / 2.))
                        .take_while(|p| p.x < end)
                        .find(|&p| ws.button_at(p).is_some_and(|hit| hit.block == "source" && hit.enabled))
                        .expect("the resting title reaches into the would-be button row");
                    assert!(ws.painted_button_at(press).is_none());
                    press
                })
                .unwrap();
            input(ws, cx, [down(press)]);
            let state = ws.read(cx).unwrap();
            assert!(state.surface.drag.is_none(), "the press must not capture an unpainted button");
            assert_eq!(state.chosen_pane(), Some("source"));
            input(ws, cx, [up(press)]);
            assert_eq!(ws.read(cx).unwrap().chosen_pane(), Some("source"));
        },
    );
}

#[test]
fn a_zoom_installed_after_paint_does_not_turn_the_title_into_a_button() {
    with_drag_stage(
        "title::header_press::a_zoom_installed_after_paint_does_not_turn_the_title_into_a_button",
        |ws, cx, _, _, _| {
            ws.update(cx, |ws, _, _| {
                ws.motion = crate::motion::Style::Off;
                compact_source(ws, 173., "A long synthetic pane title", None);
            })
            .unwrap();
            draw(ws, cx);
            let press = ws
                .update(cx, |ws, _, _| {
                    let tile = ws.painted_bounds("source").unwrap();
                    let end = ws.test_painted_title_end("source").unwrap();
                    assert_eq!(ws.stage_focused_block(), Some("target"));
                    assert!(ws.surface.painted_header_buttons.iter().all(|hit| hit.block != "source"));
                    let mut view = ws.snapshot().raw().clone();
                    view["revision"] = json!(ws.snapshot().revision() + 1);
                    view["windows"][0]["tiled_zoomed_block_id"] = "source".into();
                    ws.on_view(view);
                    assert!(!ws.can_drag_tiled("source"));
                    assert_eq!(ws.painted_bounds("source"), Some(tile));
                    (0..tile.size.width.as_f32() as i32)
                        .map(|x| tile.origin + at(x as f32, crate::header::HEADER / 2.))
                        .take_while(|p| p.x < end)
                        .find(|&p| ws.button_at(p).is_some_and(|hit| hit.btn == HeaderBtn::Close && hit.enabled))
                        .expect("the old title overlaps the newly possible Close button")
                })
                .unwrap();
            input(ws, cx, [down(press)]);
            let state = ws.read(cx).unwrap();
            assert!(state.surface.drag.is_none(), "the old title must not capture an unpainted button");
            input(ws, cx, [up(press)]);
            assert_eq!(ws.read(cx).unwrap().chosen_pane(), Some("source"));
        },
    );
}

#[test]
fn a_quick_press_on_an_inactive_float_title_focuses_it() {
    with_drag_stage("title::header_press::a_quick_press_on_an_inactive_float_title_focuses_it", |ws, cx, _, _, _| {
        let title = "A long synthetic floating pane title that reaches into the hidden button row";
        ws.update(cx, |ws, _, _| {
            ws.motion = crate::motion::Style::Off;
            ws.settings.focus_follows_mouse = false;
            ws.surface.pointer = None;
            let mut view = ws.snapshot().raw().clone();
            view["revision"] = json!(ws.snapshot().revision() + 1);
            view["windows"][0]["layers"].as_array_mut().unwrap().push(json!({
                "layer_id":"card", "kind":"floating", "bounds":[0.2,0.2,0.35,0.4],
                "blocks":[{"block_id":"float", "title":title}], "layout":{"block_id":"float"}
            }));
            ws.on_view(view);
        })
        .unwrap();
        draw(ws, cx);
        let press = ws
            .update(cx, |ws, window, _| {
                assert_eq!(ws.stage_focused_block(), Some("target"));
                let viewport = Bounds::new(at(0., 0.), window.viewport_size());
                let nodes = ws.pane_header_nodes(&ws.surface.painted, at(0., 0.), None, viewport, false, window);
                let bounds = nodes.iter().find(|n| n.node.value() == Some(title)).unwrap().node.bounds().unwrap();
                let scale = f64::from(window.scale_factor());
                let y = ((bounds.y0 + bounds.y1) / (2. * scale)) as f32;
                ((bounds.x0 / scale).ceil() as i32..(bounds.x1 / scale).floor() as i32)
                    .map(|x| at(x as f32, y))
                    .find(|&p| ws.button_at(p).is_some_and(|hit| hit.key == "card" && hit.enabled))
                    .expect("the floating title overlaps the would-be button row")
            })
            .unwrap();

        // Paint the row, then leave the card and repaint so the old row cannot take the next press.
        input(ws, cx, [motion(press, None)]);
        draw(ws, cx);
        assert!(ws.read(cx).unwrap().painted_button_at(press).is_some());
        let outside = on_header(ws, cx, "target", TITLE);
        input(ws, cx, [motion(outside, None)]);
        draw(ws, cx);
        input(ws, cx, [motion(press, None), down(press)]);
        assert!(
            matches!(
                ws.read(cx).unwrap().surface.drag,
                Some(Drag::Float { action: crate::float_resize::FloatDrag::Move, .. })
            ),
            "the unpainted row must not capture the press"
        );
        input(ws, cx, [up(press)]);
        assert_eq!(ws.read(cx).unwrap().chosen_pane(), Some("float"));
    });
}

#[test]
fn a_double_click_with_find_open_renames_the_title() {
    with_drag_stage("title::header_press::a_double_click_with_find_open_renames_the_title", |ws, cx, _, _, _| {
        install_target_mirror(ws, cx);
        ws.update(cx, |ws, window, cx| ws.open_find(window, cx)).unwrap();
        draw(ws, cx);
        assert!(ws.read(cx).unwrap().active_find().is_some());
        let press = on_header(ws, cx, "target", TITLE);
        input(ws, cx, [down(press), up(press)]);
        let state = ws.read(cx).unwrap();
        assert!(state.surface.find.is_none() && state.rename.is_none());
        input(ws, cx, [down(press), up(press)]);
        let field = ws.read(cx).unwrap().rename.as_ref().expect("the second click must open rename");
        assert_eq!(field.target, rename::Target::Pane("target".into()));
    });
}

#[test]
fn a_drag_after_dismissing_find_does_not_complete_a_rename() {
    with_drag_stage(
        "title::header_press::a_drag_after_dismissing_find_does_not_complete_a_rename",
        |ws, cx, _, _, _| {
            install_target_mirror(ws, cx);
            for cancel in [true, false] {
                ws.update(cx, |ws, window, cx| {
                    ws.surface.last_click = None;
                    ws.open_find(window, cx);
                })
                .unwrap();
                draw(ws, cx);
                let press = on_header(ws, cx, "target", TITLE);
                input(ws, cx, [down(press), up(press), down(press)]);
                assert_eq!(dragged(ws, cx), Some(("target".into(), false)));
                let release = if cancel {
                    dispatch_key(ws, cx, Keystroke::parse("escape").unwrap());
                    press
                } else {
                    let moved = press + at(0., 50.);
                    input(ws, cx, [motion(moved, Some(MouseButton::Left))]);
                    assert_eq!(dragged(ws, cx), Some(("target".into(), true)));
                    moved
                };
                input(ws, cx, [up(release)]);
                assert!(ws.read(cx).unwrap().rename.is_none());
                input(ws, cx, [down(press), up(press)]);
                assert!(ws.read(cx).unwrap().rename.is_none(), "a drag must break the two clicks");
            }
        },
    );
}
