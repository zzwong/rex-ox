use gpui_kit::{
    App, AppContext, Bounds, Decorations, MouseButton, Pixels, PlatformInput, Quad, ScrollDelta, ScrollEvent,
    ScrollHandle, point, px, size,
};
use rex_core::session::SessionEntry;
use serde_json::{Value, json};

use super::ToolbarLayout;
use crate::{
    motion::{Feel, Spring, Style},
    theme::Theme,
    workspace::tests::{
        install_test_ordered_queue, install_test_switch, install_test_terminal_peer, with_test_native_input_workspace,
        with_test_workspace_using,
    },
};

#[::core::prelude::v1::test]
fn active_tab_reveals_once_using_the_laid_out_sidebar_rows() {
    with_test_workspace_using(
        module_path!(),
        "active_tab_reveals_once_using_the_laid_out_sidebar_rows",
        true, // The test platform lays out a visible window without a display server.
        |workspace, cx| {
            cx.update_window(workspace.into(), |_, window, cx| {
                window.resize(size(px(1280.), px(800.)));
                window.bounds_changed(cx);
            })
            .unwrap();
            let view = |active, revision| fixture_view("fixture", active, 48, revision);
            let scroll = workspace
                .update(cx, |ws, _, cx| {
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.sidebar_open = true;
                    ws.motion = Style::Off;
                    assert!(install_test_switch(ws, "fixture", view(0, 1), cx));
                    ws.sessions.load(
                        vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                        0,
                        ws.sessions.epoch(),
                    );
                    ws.sidebar_scroll.clone()
                })
                .unwrap();
            let draw = |cx: &mut App, next: Option<Value>| {
                if let Some(view) = next {
                    workspace.update(cx, |ws, _, _| ws.on_view(view)).unwrap();
                }
                cx.update_window(workspace.into(), |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                })
                .unwrap();
            };
            let row = |i| tab_slot(&scroll, i);

            draw(cx, Some(view(0, 1)));
            draw(cx, None);
            let viewport = scroll.bounds();
            assert_eq!(scroll.offset().y, px(0.));
            assert!(row(0).top() >= viewport.top() && row(0).bottom() <= viewport.bottom());

            let clipped = viewport.top() - row(1).top() - px(8.);
            scroll.set_offset(point(px(0.), clipped));
            draw(cx, Some(view(0, 2)));
            assert_eq!(scroll.offset().y, clipped, "the same active tab must not undo a manual scroll");
            assert!(row(0).bottom() + clipped < viewport.top());

            draw(cx, Some(view(1, 3)));
            assert_eq!(scroll.offset().y, viewport.top() - row(1).top(), "reveal exactly the clipped top edge");
            let top = scroll.offset().y;
            draw(cx, Some(view(2, 4)));
            assert_eq!(scroll.offset().y, top, "a fully visible tab must not move the list");

            draw(cx, Some(view(47, 5)));
            assert_eq!(
                scroll.offset().y,
                viewport.bottom() - row(47).bottom(),
                "reveal exactly the hidden bottom edge"
            );
            let toggle = |cx: &mut App| {
                workspace.update(cx, |ws, window, cx| ws.toggle_activity(window, cx)).unwrap();
                draw(cx, None);
                draw(cx, None);
            };
            toggle(cx);
            assert!(scroll.bounds().size.height < viewport.size.height);
            assert_eq!(row(47).bottom() + scroll.offset().y, scroll.bounds().bottom());
            toggle(cx);
            scroll.set_offset(point(px(0.), clipped));
            draw(cx, None);
            toggle(cx);
            assert_eq!(scroll.offset().y, clipped, "opening Activity must respect a manual scroll");
            toggle(cx);
            workspace.update(cx, |ws, _, _| ws.sidebar_state.collapse("fixture")).unwrap();
            draw(cx, Some(view(0, 6)));
            assert!(workspace.read(cx).unwrap().sidebar_state.is_collapsed("fixture"));
            assert!(scroll.bounds_for_item(1).is_none(), "no tab slot in the collapsed list");
            draw(cx, Some(view(47, 7)));
            workspace.update(cx, |ws, _, _| ws.sidebar_state.expand("fixture")).unwrap();
            draw(cx, None);
            assert_eq!(scroll.offset().y, px(0.), "unfolding must not replay a switch from when the row was absent");

            draw(cx, Some(view(0, 8)));
            workspace
                .update(cx, |ws, _, cx| {
                    ws.sidebar_state.collapse("fixture");
                    ws.motion = Style::Natural;
                    ws.toggle_session_collapsed("fixture", cx);
                    assert!(!ws.sidebar_state.is_collapsed("fixture"));
                    assert!(!ws.session_folds.is_empty());
                })
                .unwrap();
            draw(cx, Some(view(47, 9)));
            assert!(scroll.bounds_for_item(3).is_none(), "tabs are still inside the opening fold wrapper");
            workspace.update(cx, |ws, _, _| ws.motion = Style::Off).unwrap();
            draw(cx, None);
            draw(cx, None);
            assert_eq!(
                scroll.offset().y,
                viewport.bottom() - row(47).bottom(),
                "reveal the new active tab when it gets its own slot after unfolding"
            );

            let grow_header = |cx: &mut App| {
                workspace
                    .update(cx, |ws, _, _| {
                        let mut row = Spring::new(0.0, Feel::Move);
                        row.set(1.0);
                        ws.session_rows.insert("fixture".into(), row);
                        ws.motion = Style::Natural;
                    })
                    .unwrap();
            };
            let finish_growth = |cx: &mut App| {
                workspace.update(cx, |ws, _, _| ws.motion = Style::Off).unwrap();
                draw(cx, None);
            };
            draw(cx, Some(view(0, 10)));
            grow_header(cx);
            draw(cx, Some(view(47, 11)));
            assert!(scroll.bounds_for_item(1).is_none(), "a growing session header does not draw the tabs yet");
            draw(cx, Some(view(46, 12)));
            finish_growth(cx);
            assert_eq!(scroll.offset().y, viewport.bottom() - row(46).bottom(), "only reveal the latest selection");

            for (i, owner) in ["scroll", "fold", "filter", "activity"].into_iter().enumerate() {
                let revision = 13 + 2 * i as u64;
                draw(cx, Some(view(0, revision)));
                grow_header(cx);
                draw(cx, Some(view(47, revision + 1)));
                assert!(workspace.read(cx).unwrap().sidebar_reveal_pending);
                if owner == "scroll" {
                    cx.update_window(workspace.into(), |_, window, cx| {
                        window.dispatch_event(
                            PlatformInput::Scroll(ScrollEvent {
                                position: point(viewport.left() + px(20.), viewport.top() + px(20.)),
                                delta: ScrollDelta::Lines(point(0., 1.)),
                                ..Default::default()
                            }),
                            cx,
                        );
                    })
                    .unwrap();
                } else {
                    workspace
                        .update(cx, |ws, _, _| match owner {
                            "fold" => {
                                ws.sidebar_state.collapse("fixture");
                            }
                            "filter" => ws.sidebar_state.set_filter_query("Tab 47".into()),
                            "activity" => {
                                ws.activity_sidebar = true;
                                ws.sidebar_activity.expanded = true;
                            }
                            _ => unreachable!(),
                        })
                        .unwrap();
                    draw(cx, None);
                }
                assert!(!workspace.read(cx).unwrap().sidebar_reveal_pending, "{owner} cancels the pending reveal");
                workspace
                    .update(cx, |ws, _, _| {
                        ws.sidebar_state.expand("fixture");
                        ws.sidebar_state.clear_filter();
                        ws.activity_sidebar = false;
                    })
                    .unwrap();
                finish_growth(cx);
                assert_eq!(scroll.offset().y, px(0.), "{owner} must not replay the reveal after growth");
            }

            let upper = fixture_view("upper", 0, 40, 1);
            for loading in [false, true] {
                workspace
                    .update(cx, |ws, _, cx| {
                        ws.sessions.load(
                            ["upper", "fixture"].map(|id| SessionEntry { id: id.into(), label: id.into() }).into(),
                            0,
                            ws.sessions.epoch(),
                        );
                        ws.sidebar_state.forget_session("upper");
                        if !loading {
                            ws.sidebar_state.cache_view("upper", &upper);
                            ws.sidebar_state.collapse("upper");
                            ws.motion = Style::Natural;
                            ws.toggle_session_collapsed("upper", cx);
                        }
                    })
                    .unwrap();
                scroll.set_offset(point(px(0.), px(0.)));
                draw(cx, Some(view(if loading { 1 } else { 0 }, 30 + u64::from(loading))));
                draw(cx, None);
                if loading {
                    workspace.update(cx, |ws, _, _| ws.sidebar_state.cache_view("upper", &upper)).unwrap();
                }
                finish_growth(cx);
                draw(cx, None);
                draw(cx, None);
                let bottom = row(42 + usize::from(loading)).bottom();
                assert_eq!(
                    scroll.offset().y,
                    viewport.bottom() - bottom,
                    "keep the selected row visible after preceding rows change (loading: {loading})"
                );
            }
        },
    );
}

#[::core::prelude::v1::test]
fn sidebar_vertical_finger_scroll_moves_farther_than_wheel_input() {
    use gpui_kit::{ScrollSource, TouchPhase, with_finger_pointer_scroll};

    with_test_native_input_workspace(
        module_path!(),
        "sidebar_vertical_finger_scroll_moves_farther_than_wheel_input",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.), px(800.)));
            let scroll = workspace
                .update(cx, |ws, _, cx| {
                    ws.motion = Style::Off;
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.sidebar_open = true;
                    assert!(install_test_switch(ws, "fixture", fixture_view("fixture", 0, 48, 1), cx));
                    ws.sessions.load(
                        vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                        0,
                        ws.sessions.epoch(),
                    );
                    ws.sidebar_scroll.clone()
                })
                .unwrap();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let position = scroll.bounds().center();
            let mut send = |finger, delta| {
                let mut dispatch = || {
                    cx.simulate_event(ScrollEvent {
                        position,
                        delta,
                        modifiers: Default::default(),
                        touch_phase: TouchPhase::Moved,
                        source: ScrollSource::Pointer,
                    });
                };
                if finger {
                    with_finger_pointer_scroll(dispatch);
                } else {
                    dispatch();
                }
                cx.update(|window, cx| window.draw(cx).clear(cx));
                scroll.offset().y
            };
            let pixels = |y| ScrollDelta::Pixels(point(px(0.), px(y)));
            assert_eq!(send(false, pixels(-60.)), px(-60.));
            assert_eq!(send(true, pixels(-60.)), px(-150.));
            assert_eq!(send(true, pixels(20.)), px(-120.));
            assert_eq!(send(true, pixels(0.)), px(-120.));
            assert_eq!(send(true, pixels(1000.)), px(0.));
            let line = ScrollDelta::Lines(point(0., -1.));
            let wheel = send(false, line);
            assert!(wheel < px(0.));
            assert_eq!(send(true, line), wheel * 2.5);
            assert_eq!(send(true, pixels(-5000.)), -scroll.max_offset().y);
        },
    );
}

#[::core::prelude::v1::test]
fn sidebar_coasts_after_lift_but_not_after_a_click_or_with_motion_off() {
    use gpui_kit::{ScrollSource, TouchPhase, with_finger_pointer_scroll};
    with_test_native_input_workspace(
        module_path!(),
        "sidebar_coasts_after_lift_but_not_after_a_click_or_with_motion_off",
        |workspace, cx| {
            let (scroll, _) = left_overflowing_sidebar(workspace, cx);
            cx.update(|window, cx| {
                window.activate_window();
                cx.set_reduce_motion(false);
                window.draw(cx).clear(cx);
            });
            cx.run_until_parked();
            let at = scroll.bounds().center();
            let send = |cx: &mut gpui_kit::VisualTestContext, phase, y| {
                with_finger_pointer_scroll(|| {
                    cx.simulate_event(ScrollEvent {
                        position: at,
                        delta: ScrollDelta::Pixels(point(px(0.), px(y))),
                        modifiers: Default::default(),
                        touch_phase: phase,
                        source: ScrollSource::Pointer,
                    })
                });
                cx.update(|window, cx| window.draw(cx).clear(cx));
            };
            let frame = |cx: &mut gpui_kit::VisualTestContext| {
                cx.executor().advance_clock(std::time::Duration::from_millis(40));
                cx.update(|window, cx| window.draw(cx).clear(cx));
                scroll.offset().y
            };
            let flick = |cx: &mut gpui_kit::VisualTestContext| {
                send(cx, TouchPhase::Started, -12.);
                send(cx, TouchPhase::Moved, -16.);
                send(cx, TouchPhase::Ended, 0.);
                scroll.offset().y
            };
            let lift = flick(cx);
            assert!(frame(cx) < lift - px(20.));
            cx.simulate_click(point(px(1.), px(1.)), Default::default());
            let held = scroll.offset().y;
            assert_eq!(frame(cx), held);
            cx.update(|_, cx| cx.set_reduce_motion(true));
            assert_eq!(flick(cx), frame(cx));
            cx.update(|_, cx| {
                cx.set_reduce_motion(false);
                crate::kinetic::configure(false, cx);
            });
            assert_eq!(flick(cx), frame(cx));
        },
    );
}

#[::core::prelude::v1::test]
fn sidebar_thumb_drags_clear_of_row_controls_and_resize_edges_in_both_layouts() {
    with_test_native_input_workspace(
        module_path!(),
        "sidebar_thumb_drags_clear_of_row_controls_and_resize_edges_in_both_layouts",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
            cx.simulate_window_decorations_change(workspace.into(), Decorations::Client { tiling: Default::default() });
            for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
                let scroll = workspace
                    .update(cx, |ws, window, cx| {
                        ws.motion = Style::Off;
                        assert!(install_test_switch(ws, "fixture", fixture_view("fixture", 0, 48, 1), cx));
                        if layout == ToolbarLayout::Left {
                            ws.settings.toolbar_layout = ToolbarLayout::Above;
                            ws.toggle_activity(window, cx);
                        }
                        ws.settings.toolbar_layout = layout;
                        ws.sidebar_open = true;
                        if layout == ToolbarLayout::Left {
                            ws.start_rename(crate::rename::Target::Tab("fixture-tab-0".into()), window, cx);
                        }
                        ws.sessions.load(
                            vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                            0,
                            ws.sessions.epoch(),
                        );
                        ws.sidebar_scroll.clone()
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.update(|window, cx| window.draw(cx).clear(cx));
                assert!(scroll.max_offset().y > px(0.0));
                let sidebar_width = workspace.update(cx, |ws, _, _| ws.sidebar.value()).unwrap();
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    assert!(
                        !window
                            .painted_quads()
                            .into_iter()
                            .any(|q| { is_thumb(&q, window.scale_factor(), scroll.bounds()) }),
                        "the sidebar hides its bar at rest"
                    );
                });
                // Aim low on the thumb: the Activity popover hangs over the top of the track.
                let (height, content) =
                    (scroll.bounds().size.height, scroll.max_offset().y + scroll.bounds().size.height);
                let edge =
                    point(scroll.bounds().right() - px(2.0), scroll.bounds().top() + height * (height / content) * 0.8);
                cx.simulate_mouse_move(edge, None, Default::default());
                let grab = cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    let viewport = scroll.bounds();
                    let thumb: Quad = window
                        .painted_quads()
                        .into_iter()
                        .find(|q| is_thumb(q, window.scale_factor(), scroll.bounds()))
                        .expect("the pointer at the edge reveals the sidebar's thumb");
                    let thumb = thumb.bounds.map(|p| px(p.0 / window.scale_factor()));
                    let grab = thumb.center();
                    let first_row = tab_slot(&scroll, 0);
                    let row_right = first_row.right() - super::sidebar_row_insets(layout).1;
                    let track_left = viewport.right() - super::scrollbars::TRACK_WIDTH;
                    // A Left row runs under the track, so only its end padding may sit there.
                    let clear = if layout.is_right() { row_right } else { row_right - px(super::ROW_PAD) };
                    assert!(track_left >= clear, "{layout:?}: the entire track must clear the row's controls");
                    assert!(thumb.left() >= track_left);
                    assert_eq!(
                        scroll.bounds_for_item(0).unwrap().right(),
                        first_row.right() - super::sidebar_row_insets(layout).1,
                        "highlight width"
                    );
                    assert!(grab.x < viewport.right());
                    let frame = super::super::visible_frame(window);
                    if layout.is_right() {
                        let resize_left = frame.right() - px(super::super::frame::RESIZE_INNER);
                        assert!(viewport.right() <= resize_left, "leave the CSD resize edge free");
                    } else {
                        let sidebar_right = frame.left() + px(super::super::WINDOW_BORDER + sidebar_width);
                        let resize_left = sidebar_right - super::sidebar_resize::BAND_WIDTH;
                        assert!(viewport.right() <= resize_left, "leave the sidebar resize edge free");
                    }
                    grab
                });
                // A pointer gesture owns scrolling even if an active-row reveal is waiting.
                workspace
                    .update(cx, |ws, _, _| {
                        if layout == ToolbarLayout::Left {
                            assert!(ws.rename.is_some());
                            assert!(ws.activity_open() && !ws.activity_sidebar);
                        }
                        ws.sidebar_reveal_pending = true;
                    })
                    .unwrap();
                cx.simulate_mouse_down(grab, MouseButton::Left, Default::default());
                workspace
                    .update(cx, |ws, _, _| {
                        assert!(!ws.sidebar_reveal_pending);
                        assert!(ws.sidebar_resize.is_none(), "a thumb press must not resize the sidebar");
                        assert!(ws.rename.is_none(), "a thumb press must settle the rename");
                        assert!(!ws.activity_open(), "a thumb press must close the Activity popover");
                    })
                    .unwrap();
                let to = grab + point(px(0.0), px(80.0));
                cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
                cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
                assert!(scroll.offset().y < px(0.0), "the painted thumb must drag the list");

                workspace
                    .update(cx, |ws, _, _| ws.sidebar_state.set_filter_query("no-matching-fixture".into()))
                    .unwrap();
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    assert_eq!(scroll.max_offset().y, px(0.0));
                    assert!(
                        !window
                            .painted_quads()
                            .into_iter()
                            .any(|q| { is_thumb(&q, window.scale_factor(), scroll.bounds()) }),
                        "a fitting list must hide its thumb"
                    );
                });
                workspace.update(cx, |ws, _, _| ws.sidebar_state.clear_filter()).unwrap();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn sidebar_rows_reach_both_insets_and_the_highlight_matches_them_when_the_list_fits() {
    use super::super::{WINDOW_BORDER, frame::RESIZE_INNER, sidebar_resize::BAND_WIDTH, visible_frame};

    with_test_native_input_workspace(
        module_path!(),
        "sidebar_rows_reach_both_insets_and_the_highlight_matches_them_when_the_list_fits",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
            cx.simulate_window_decorations_change(workspace.into(), Decorations::Client { tiling: Default::default() });
            for layout in [ToolbarLayout::Left, ToolbarLayout::Right] {
                let (scroll, raised) = workspace
                    .update(cx, |ws, _, cx| {
                        ws.motion = Style::Off;
                        ws.settings.toolbar_layout = layout;
                        ws.sidebar_open = true;
                        assert!(install_test_switch(ws, "fixture", fixture_view("fixture", 0, 3, 1), cx));
                        ws.sessions.load(
                            vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                            0,
                            ws.sessions.epoch(),
                        );
                        (ws.sidebar_scroll.clone(), crate::theme::color(ws.interface_theme().raised))
                    })
                    .unwrap();
                cx.simulate_mouse_move(point(px(640.0), px(400.0)), None, Default::default());
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let sidebar_width = workspace.update(cx, |ws, _, _| ws.sidebar.value()).unwrap();
                let (frame, highlight) = cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    let scale = window.scale_factor();
                    let slot = tab_slot(&scroll, 0);
                    let highlight = window
                        .painted_quads()
                        .into_iter()
                        .filter(|q| q.background.as_solid() == Some(raised))
                        .map(|q| q.bounds.map(|p| px(p.0 / scale)))
                        .find(|b| (b.center().y - slot.center().y).abs() < px(1.0))
                        .expect("the active tab paints a highlight");
                    (visible_frame(window), highlight)
                });
                assert_eq!(scroll.max_offset().y, px(0.0), "{layout:?}: the list fits");
                let viewport = scroll.bounds();
                let slot = tab_slot(&scroll, 0);
                assert_eq!((slot.left(), slot.right()), (viewport.left(), viewport.right()), "{layout:?}: no lane");
                let (left, right) = super::sidebar_row_insets(layout);
                let near = |a: Pixels, b: Pixels, what: &str| {
                    assert!((a - b).abs() < px(0.5), "{layout:?} {what}: {a:?} vs {b:?}")
                };
                near(highlight.left(), slot.left() + left, "highlight left");
                near(highlight.right(), slot.right() - right, "highlight right");
                let title = cx.debug_bounds("sidebar-title:w:fixture-tab-0").expect("Tab 0's title");
                near(title.right(), highlight.right() - px(super::ROW_PAD), "title column end");
                let inset = px(super::SIDE_INSET);
                if layout.is_right() {
                    let sidebar_right = frame.right() - px(WINDOW_BORDER);
                    near(sidebar_right - px(RESIZE_INNER) - highlight.right(), inset, "outer inset");
                    near(highlight.left(), sidebar_right - px(sidebar_width), "pane-facing edge");
                } else {
                    let sidebar_left = frame.left() + px(WINDOW_BORDER);
                    near(highlight.left() - sidebar_left, inset, "outer inset");
                    near(highlight.right(), sidebar_left + px(sidebar_width) - BAND_WIDTH, "pane-facing edge");
                }

                workspace
                    .update(cx, |ws, window, cx| {
                        ws.toggle_activity(window, cx);
                        assert!(ws.activity_sidebar);
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let activity = workspace.update(cx, |ws, _, _| ws.sidebar_activity.scroll.clone()).unwrap();
                let first = activity.bounds_for_item(0).expect("the Activity section's first row");
                near(first.left(), highlight.left(), "Activity row left");
                near(first.right(), highlight.right(), "Activity row right");
                workspace.update(cx, |ws, window, cx| ws.toggle_activity(window, cx)).unwrap();
            }
        },
    );
}

#[::core::prelude::v1::test]
fn sidebar_rows_keep_their_full_width_when_the_list_overflows_and_scrolls() {
    with_test_native_input_workspace(
        module_path!(),
        "sidebar_rows_keep_their_full_width_when_the_list_overflows_and_scrolls",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
            let mut revision = 0;
            for (layout, left, right) in [(ToolbarLayout::Left, 12.0, 0.0), (ToolbarLayout::Right, 0.0, 12.0)] {
                let mut fitting = None;
                for count in [3, 48] {
                    revision += 1;
                    let (scroll, raised) = workspace
                        .update(cx, |ws, _, cx| {
                            ws.motion = Style::Off;
                            ws.settings.toolbar_layout = layout;
                            ws.sidebar_open = true;
                            let view = fixture_view("fixture", 0, count, revision);
                            assert!(install_test_switch(ws, "fixture", view, cx));
                            ws.sessions.load(
                                vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                                0,
                                ws.sessions.epoch(),
                            );
                            (ws.sidebar_scroll.clone(), crate::theme::color(ws.interface_theme().raised))
                        })
                        .unwrap();
                    let near = |a: Pixels, b: Pixels, what: &str| {
                        assert!((a - b).abs() < px(0.5), "{layout:?}, {count} tabs, {what}: {a:?} vs {b:?}")
                    };
                    let active_row = |cx: &mut gpui_kit::VisualTestContext| {
                        cx.update(|window, cx| {
                            window.draw(cx).clear(cx);
                            let scale = window.scale_factor();
                            let y = tab_slot(&scroll, 0).center().y + scroll.offset().y;
                            window
                                .painted_quads()
                                .into_iter()
                                .filter(|q| q.background.as_solid() == Some(raised))
                                .map(|q| q.bounds.map(|p| px(p.0 / scale)))
                                .find(|b| (b.center().y - y).abs() < px(1.0))
                                .expect("the active tab paints a highlight")
                        })
                    };
                    let title = |cx: &mut gpui_kit::VisualTestContext| {
                        cx.debug_bounds("sidebar-title:w:fixture-tab-1").expect("Tab 1's title")
                    };
                    cx.simulate_mouse_move(point(px(640.0), px(400.0)), None, Default::default());
                    cx.update(|window, cx| window.draw(cx).clear(cx));

                    let at_rest = active_row(cx);
                    let viewport = scroll.bounds();
                    let overflows = count == 48;
                    assert_eq!(scroll.max_offset().y > px(0.0), overflows, "{layout:?}, {count} tabs");
                    assert_eq!(painted_thumb(cx, &scroll), None, "{layout:?}, {count} tabs: no thumb at rest");
                    near(at_rest.left(), viewport.left() + px(left), "row start");
                    near(at_rest.right(), viewport.right() - px(right), "row end");
                    let fit = *fitting.get_or_insert(at_rest);
                    near(at_rest.left(), fit.left(), "start against a fitting list");
                    near(at_rest.right(), fit.right(), "end against a fitting list");
                    let title_end = at_rest.right() - px(super::ROW_PAD);
                    near(title(cx).right(), title_end, "title end");

                    if overflows {
                        cx.simulate_event(ScrollEvent {
                            position: viewport.center(),
                            delta: ScrollDelta::Pixels(point(px(0.0), px(-20.0))),
                            ..Default::default()
                        });
                        let scrolled = active_row(cx);
                        assert_eq!(scroll.offset().y, px(-20.0));
                        near(scrolled.left(), at_rest.left(), "start while scrolling");
                        near(scrolled.right(), at_rest.right(), "end while scrolling");
                    }

                    let over_title = title(cx).center();
                    cx.simulate_mouse_move(over_title, None, Default::default());
                    let thumb = painted_thumb(cx, &scroll);
                    assert_eq!(thumb.is_some(), overflows, "{layout:?}, {count} tabs: only scrolling shows a thumb");
                    let close =
                        cx.debug_bounds("debug-sidebar-close:fixture:fixture-tab-1").expect("Tab 1's close button");
                    near(close.right(), title_end, "close button end");
                    near(title(cx).right(), title_end, "title end under the pointer");
                    let track_left = viewport.right() - super::scrollbars::TRACK_WIDTH;
                    assert!(close.right() < track_left + px(0.5), "{layout:?}: {close:?} under the track");
                    assert!(thumb.is_none_or(|t| close.right() < t.left()), "{layout:?}: {close:?} under {thumb:?}");
                    scroll.set_offset(point(px(0.0), px(0.0)));
                }
            }
        },
    );
}

#[::core::prelude::v1::test]
fn a_sidebar_rows_close_button_works_while_the_track_shows() {
    use rex_core::session::close::UndoHold;

    with_test_native_input_workspace(
        module_path!(),
        "a_sidebar_rows_close_button_works_while_the_track_shows",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
            let (_runtime, _peer) = workspace.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
            let mut closes = workspace.update(cx, |ws, _, _| install_test_ordered_queue(ws)).unwrap();
            let (scroll, _) = left_overflowing_sidebar(workspace, cx);
            painted_thumb(cx, &scroll);
            assert!(scroll.max_offset().y > px(0.0));
            let edge = point(scroll.bounds().right() - px(2.0), scroll.bounds().top() + px(10.0));
            cx.simulate_mouse_move(edge, None, Default::default());
            painted_thumb(cx, &scroll).expect("the pointer on the thumb shows the track");
            let row = cx.debug_bounds("sidebar-title:w:fixture-tab-1").expect("Tab 1's title").center();
            cx.simulate_mouse_move(row, None, Default::default());
            painted_thumb(cx, &scroll);
            let close = cx.debug_bounds("debug-sidebar-close:fixture:fixture-tab-1").expect("Tab 1's close button");
            let track_left = scroll.bounds().right() - super::scrollbars::TRACK_WIDTH;
            assert!(close.right() < track_left + px(0.5), "{close:?} must stay clear of the track at {track_left:?}");
            // The button's last pixel is the one nearest the thumb.
            let at = point(close.right() - px(1.0), close.center().y);
            cx.simulate_mouse_move(at, None, Default::default());
            let thumb = painted_thumb(cx, &scroll).expect("the track is still showing");
            assert!(thumb.top() < close.top() && close.bottom() < thumb.bottom(), "{thumb:?} is beside {close:?}");
            std::thread::sleep(crate::chrome::CLOSE_READY + std::time::Duration::from_millis(100));
            cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
            cx.simulate_mouse_up(at, MouseButton::Left, Default::default());
            assert_eq!(
                closes.take_close(),
                Some((
                    "session.close_window",
                    json!({"session_id": "fixture", "window_id": "fixture-tab-1"}),
                    UndoHold::Standard,
                ))
            );
            assert_eq!(scroll.offset().y, px(0.0), "the press must not reach the track");
        },
    );
}

#[::core::prelude::v1::test]
fn dragging_a_row_by_its_end_under_the_track_keeps_the_lifted_tab_in_its_slot() {
    with_test_native_input_workspace(
        module_path!(),
        "dragging_a_row_by_its_end_under_the_track_keeps_the_lifted_tab_in_its_slot",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
            let (_runtime, _peer) = workspace.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
            let _queue = workspace.update(cx, |ws, _, _| install_test_ordered_queue(ws)).unwrap();
            let (scroll, raised) = left_overflowing_sidebar(workspace, cx);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let viewport = scroll.bounds();
            cx.simulate_mouse_move(
                point(viewport.right() - px(2.0), viewport.top() + px(10.0)),
                None,
                Default::default(),
            );
            let thumb = painted_thumb(cx, &scroll).expect("the pointer on the thumb shows the track");
            let slot = tab_slot(&scroll, 20);
            let at = point(viewport.right() - px(3.0), slot.center().y);
            assert!(at.y > thumb.bottom() + px(30.0));
            cx.simulate_mouse_move(at, None, Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
            let to = at + point(px(0.0), px(60.0));
            cx.simulate_mouse_move(at + point(px(0.0), px(20.0)), MouseButton::Left, Default::default());
            cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(
                workspace.update(cx, |ws, _, _| ws.tab_reorder.carrying()).unwrap(),
                "the press off the thumb lifts the tab"
            );
            assert_eq!(scroll.offset().y, px(0.0), "the press must not jump the list");
            let lifted = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                let scale = window.scale_factor();
                window
                    .painted_quads()
                    .into_iter()
                    .filter(|q| q.background.as_solid() == Some(raised))
                    .map(|q| q.bounds.map(|p| px(p.0 / scale)))
                    .find(|b| b.top() <= to.y && b.bottom() >= to.y)
                    .expect("the lifted tab is drawn under the pointer")
            });
            let (left, right) = super::sidebar_row_insets(ToolbarLayout::Left);
            assert!((lifted.left() - (slot.left() + left)).abs() < px(0.5), "{lifted:?} in {slot:?}");
            assert!((lifted.right() - (slot.right() - right)).abs() < px(0.5), "{lifted:?} in {slot:?}");
            workspace.update(cx, |ws, _, _| ws.tab_reorder.cancel()).unwrap();
            cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
        },
    );
}

#[::core::prelude::v1::test]
fn dragging_a_left_sidebars_thumb_over_the_rows_leaves_them_unlit() {
    with_test_native_input_workspace(
        module_path!(),
        "dragging_a_left_sidebars_thumb_over_the_rows_leaves_them_unlit",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
            let (scroll, _) = left_overflowing_sidebar(workspace, cx);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let viewport = scroll.bounds();
            cx.simulate_mouse_move(
                point(viewport.right() - px(2.0), viewport.top() + px(10.0)),
                None,
                Default::default(),
            );
            let grab = painted_thumb(cx, &scroll).expect("the pointer on the thumb shows the track").center();
            cx.simulate_mouse_move(grab, None, Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_mouse_down(grab, MouseButton::Left, Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            for step in 1..=12 {
                let x = viewport.right() - px(2.0) - px(15.0 * step as f32);
                let to = point(x, grab.y + px(15.0 * step as f32));
                cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
                assert_eq!(lit_rows(cx), Vec::<usize>::new(), "no row lights at step {step}");
            }
            assert!(scroll.offset().y < px(0.0), "the thumb drags the list");
            let end = point(viewport.left() + px(100.0), grab.y + px(180.0));
            cx.simulate_mouse_up(end, MouseButton::Left, Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_mouse_move(end + point(px(1.0), px(0.0)), None, Default::default());
            assert!(!lit_rows(cx).is_empty(), "after the drag the row under the pointer lights again");
        },
    );
}

#[::core::prelude::v1::test]
fn a_lost_release_after_a_thumb_press_leaves_the_rows_live() {
    with_test_native_input_workspace(
        module_path!(),
        "a_lost_release_after_a_thumb_press_leaves_the_rows_live",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
            let (scroll, _) = left_overflowing_sidebar(workspace, cx);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let viewport = scroll.bounds();
            cx.simulate_mouse_move(
                point(viewport.right() - px(2.0), viewport.top() + px(10.0)),
                None,
                Default::default(),
            );
            let grab = painted_thumb(cx, &scroll).expect("the pointer on the thumb shows the track").center();
            cx.simulate_mouse_move(grab, None, Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_mouse_down(grab, MouseButton::Left, Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            // No mouse-up arrives, as when a pointer grab swallows the release.
            let row = point(viewport.left() + px(100.0), grab.y + px(120.0));
            cx.simulate_mouse_move(row, None, Default::default());
            assert_eq!(lit_rows(cx).len(), 1, "a move with no button held frees the rows");
            let before = scroll.offset();
            cx.simulate_mouse_down(row, MouseButton::Left, Default::default());
            cx.simulate_mouse_up(row, MouseButton::Left, Default::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(scroll.offset(), before, "the next click leaves the list where it was");
        },
    );
}
#[::core::prelude::v1::test]
fn a_left_sidebars_thumb_takes_presses_up_to_its_painted_ends_and_no_further() {
    with_test_native_input_workspace(
        module_path!(),
        "a_left_sidebars_thumb_takes_presses_up_to_its_painted_ends_and_no_further",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
            let (_runtime, _peer) = workspace.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
            let _queue = workspace.update(cx, |ws, _, _| install_test_ordered_queue(ws)).unwrap();
            let (scroll, _) = left_overflowing_sidebar(workspace, cx);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            // Mid-list, so both thumb ends have rows beyond them.
            let middle = point(px(0.0), -scroll.max_offset().y / 2.0);
            let viewport = scroll.bounds();
            let (x, edge) = (viewport.right() - px(3.0), viewport.right() - px(0.5));
            // Whether a press at the picked height, then a drag, scrolls the list or lifts a tab.
            let press = |cx: &mut gpui_kit::VisualTestContext, x: Pixels, pick: fn(Bounds<Pixels>) -> Pixels| {
                scroll.set_offset(middle);
                cx.simulate_mouse_move(
                    point(viewport.right() - px(3.0), viewport.center().y),
                    None,
                    Default::default(),
                );
                let thumb = painted_thumb(cx, &scroll).expect("the pointer on the thumb shows the track");
                let at = point(x, pick(thumb));
                cx.simulate_mouse_move(at, None, Default::default());
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.simulate_mouse_down(at, MouseButton::Left, Default::default());
                let to = at + point(px(0.0), px(60.0));
                cx.simulate_mouse_move(at + point(px(0.0), px(20.0)), MouseButton::Left, Default::default());
                cx.simulate_mouse_move(to, MouseButton::Left, Default::default());
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let carried = workspace.update(cx, |ws, _, _| ws.tab_reorder.carrying()).unwrap();
                let scrolled = scroll.offset() != middle;
                workspace.update(cx, |ws, _, _| ws.tab_reorder.cancel()).unwrap();
                cx.simulate_mouse_up(to, MouseButton::Left, Default::default());
                cx.update(|window, cx| window.draw(cx).clear(cx));
                (scrolled, carried)
            };
            assert_eq!(press(cx, x, |t| t.top() + px(1.0)), (true, false), "1 px inside the top drags the thumb");
            assert_eq!(press(cx, x, |t| t.bottom() - px(1.0)), (true, false), "1 px inside the bottom drags the thumb");
            assert_eq!(press(cx, x, |t| t.top() - px(1.0)), (false, true), "1 px above the thumb lifts the tab");
            assert_eq!(press(cx, x, |t| t.bottom() + px(1.0)), (false, true), "1 px below the thumb lifts the tab");
            assert_eq!(press(cx, edge, |t| t.center().y), (false, true), "the edge beside the thumb lifts the tab");
        },
    );
}

/// The tab rows showing their close button, which a lit row does.
fn lit_rows(cx: &mut gpui_kit::VisualTestContext) -> Vec<usize> {
    // Debug selectors are looked up by static name.
    static CLOSES: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    let closes = CLOSES
        .get_or_init(|| (0..48).map(|i| &*format!("debug-sidebar-close:fixture:fixture-tab-{i}").leak()).collect());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    (0..closes.len()).filter(|&i| cx.debug_bounds(closes[i]).is_some()).collect()
}

/// A shown thumb on `scroll`'s track, in either its idle or its active colour.
fn is_thumb(q: &Quad, scale: f32, scroll: Bounds<Pixels>) -> bool {
    let bounds = q.bounds.map(|p| px(p.0 / scale));
    (crate::scrollbar_style::WIDTH..=crate::scrollbar_style::HOVER_WIDTH).contains(&bounds.size.width)
        && bounds.left() >= scroll.right() - super::scrollbars::TRACK_WIDTH
        && bounds.right() <= scroll.right()
        && q.background.as_solid().is_some_and(|c| c.a > 0.0)
}

fn left_overflowing_sidebar(
    workspace: gpui_kit::WindowHandle<crate::workspace::Workspace>,
    cx: &mut gpui_kit::VisualTestContext,
) -> (ScrollHandle, gpui_kit::Hsla) {
    workspace
        .update(cx, |ws, _, cx| {
            ws.motion = Style::Off;
            ws.settings.toolbar_layout = ToolbarLayout::Left;
            ws.sidebar_open = true;
            assert!(install_test_switch(ws, "fixture", fixture_view("fixture", 0, 48, 1), cx));
            ws.sessions.load(
                vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                0,
                ws.sessions.epoch(),
            );
            let theme = ws.interface_theme();
            (ws.sidebar_scroll.clone(), crate::theme::color(theme.raised))
        })
        .unwrap()
}

fn painted_thumb(cx: &mut gpui_kit::VisualTestContext, scroll: &ScrollHandle) -> Option<Bounds<Pixels>> {
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .find(|q| is_thumb(q, scale, scroll.bounds()))
            .map(|q| q.bounds.map(|p| px(p.0 / scale)))
    })
}

#[::core::prelude::v1::test]
fn a_shortcut_badge_has_the_whole_row_past_the_title() {
    use super::{ROW_GAP, ROW_PAD, badge_room, tab_row_end};
    let (row, lead, title) = (218.0, 40.0, 60.0);
    let rest = tab_row_end(None, 0.0, 0.0);
    assert_eq!(badge_room(row, lead, title, rest), row - lead - title - ROW_GAP - ROW_PAD);
    let hovered = tab_row_end(None, 1.0, 18.0);
    assert_eq!(badge_room(row, lead, title, hovered), row - lead - title - ROW_GAP - hovered.badge);
    assert!(badge_room(row, lead, title, hovered) < badge_room(row, lead, title, rest));
}

#[::core::prelude::v1::test]
fn a_tab_titles_column_runs_to_the_row_padding_and_keeps_its_width_under_the_pointer() {
    use super::{ROW_GAP, ROW_PAD, TAB_CLOSE_SIDE, tab_row_end};
    let rest = tab_row_end(None, 0.0, 0.0);
    assert_eq!(rest.column, ROW_PAD, "at rest nothing is reserved for the close button");
    assert_eq!(rest.badge, ROW_PAD);
    for shown in [0.4, 1.0] {
        let hovered = tab_row_end(None, shown, 0.0);
        assert_eq!(hovered.column, rest.column, "the pointer must not move the column's end");
    }
    // A trail moves left past the button and the scrim gap; a badge stays left of the trail.
    let trail = 18.0;
    let hovered = tab_row_end(None, 1.0, trail);
    assert!(hovered.column + hovered.trail_shift >= ROW_PAD + TAB_CLOSE_SIDE);
    assert!(hovered.badge >= hovered.column + hovered.trail_shift + trail);
    // A presented tab's restore button keeps its place, and the title stops before it.
    let presented = tab_row_end(Some(TAB_CLOSE_SIDE), 1.0, trail);
    assert_eq!(presented.column, ROW_PAD + TAB_CLOSE_SIDE + ROW_GAP);
    assert_eq!(presented.trail_shift, 0.0);
    assert_eq!(presented.badge, presented.column + trail);
}

#[::core::prelude::v1::test]
fn sidebar_close_buttons_cover_the_title_end_and_answer_shift_delete_and_screen_readers() {
    use gpui_kit::VisualTestContext;
    use serde_json::Map;

    fn descendants<'a>(nodes: &'a Map<String, Value>, node: &'a Value, out: &mut Vec<&'a Value>) {
        for child in node["children"].as_array().into_iter().flatten() {
            if let Some(child) = child.as_str().and_then(|id| nodes.get(id)) {
                out.push(child);
                descendants(nodes, child, out);
            }
        }
    }

    with_test_native_input_workspace(
        module_path!(),
        "sidebar_close_buttons_cover_the_title_end_and_answer_shift_delete_and_screen_readers",
        |workspace, cx| {
            cx.simulate_resize(size(px(1280.0), px(800.0)));
            cx.simulate_accessibility_activation();
            cx.update(|_, cx| crate::workspace::bind_keys(cx));
            let (scroll, fill) = workspace
                .update(cx, |ws, _, cx| {
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.sidebar_open = true;
                    ws.motion = Style::Off;
                    assert!(install_test_switch(ws, "fixture", fixture_view("fixture", 0, 3, 1), cx));
                    ws.sessions.load(
                        vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                        0,
                        ws.sessions.epoch(),
                    );
                    (ws.sidebar_scroll.clone(), super::row_fill(&ws.interface_theme(), 1.0))
                })
                .unwrap();
            cx.run_until_parked();
            let read_tree = |cx: &mut VisualTestContext| -> Value {
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap()
                })
            };
            let tree = read_tree(cx);
            let nodes = tree["nodes"].as_object().unwrap();
            for i in 0..3 {
                let title = format!("Tab {i}");
                let row = nodes
                    .values()
                    .find(|n| n["aria"]["role"] == "TreeItem" && n["aria"]["label"] == title.as_str())
                    .unwrap_or_else(|| panic!("a row for {title}"));
                let mut under = Vec::new();
                descendants(nodes, row, &mut under);
                let name = format!("Close Tab: {title}");
                assert_eq!(
                    under
                        .iter()
                        .filter(|n| n["aria"]["role"] == "Button" && n["aria"]["label"] == name.as_str())
                        .count(),
                    1,
                    "{title} has its close button in the tree without the pointer"
                );
            }

            // Under the pointer the button sits on a scrim that ends at the row's padding.
            let row = tab_slot(&scroll, 1);
            let scrim = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    let scale = window.scale_factor();
                    window
                        .painted_quads()
                        .into_iter()
                        .filter(|q| q.background.as_solid() == Some(crate::theme::color(fill)))
                        .map(|q| q.bounds.map(|p| px(p.0 / scale)))
                        .find(|b| b.top() >= row.top() && b.bottom() <= row.bottom())
                })
            };
            let title =
                |cx: &mut VisualTestContext| cx.debug_bounds("sidebar-title:w:fixture-tab-1").expect("Tab 1's title");
            assert_eq!(scrim(cx), None, "no scrim at rest");
            let at_rest = title(cx);
            let end = row.right() - px(super::ROW_PAD);
            assert!((at_rest.right() - end).abs() < px(0.5), "{at_rest:?} in {row:?}");
            cx.simulate_mouse_move(row.center(), None, Default::default());
            let covered = scrim(cx).expect("a scrim under the pointer");
            assert!((covered.right() - end).abs() < px(0.5), "{covered:?} in {row:?}");
            assert!(covered.left() > row.left() + px(super::ROW_PAD));
            assert_eq!(title(cx), at_rest, "the pointer must not move the title column");
            cx.simulate_mouse_move(point(px(1000.0), px(700.0)), None, Default::default());

            // Selection in Filter Tabs brings the row's button out, and the guard counts it from that frame.
            let selected_at = std::time::Instant::now();
            workspace
                .update(cx, |ws, window, cx| {
                    ws.focus_sidebar_filter(window, cx);
                    ws.sidebar_filter_move(1, cx);
                })
                .unwrap();
            cx.run_until_parked();
            let _ = read_tree(cx);
            workspace
                .update(cx, |ws, _, _| {
                    let (host, session, tab) = ws.sidebar_navigable().swap_remove(1);
                    let key = crate::chrome::sidebar_ui::row_key(&host, true, &format!("close:{session}:{tab}"));
                    let ready = selected_at + crate::chrome::CLOSE_READY;
                    let guarded = ready - std::time::Duration::from_millis(1);
                    assert!(!ws.close_guard.press(&key, guarded));
                    assert!(ws.close_guard.press(&key, guarded + crate::chrome::DOUBLE_CLICK));
                    assert!(ws.close_guard.take_press(&key));
                })
                .unwrap();

            // Tab and Shift+Tab move the selection and leave the keys in the filter.
            for (keys, selected) in [("tab", 2), ("shift-tab", 1)] {
                cx.simulate_keystrokes(keys);
                cx.run_until_parked();
                workspace
                    .update(cx, |ws, window, cx| {
                        assert!(ws.sidebar_filter_focused(window, cx), "{keys} keeps the filter focused");
                        assert_eq!(ws.sidebar_state.clamped_selection(3), Some(selected), "{keys}");
                    })
                    .unwrap();
            }
            workspace
                .update(cx, |ws, window, cx| {
                    ws.sidebar_filter.update(cx, |input, cx| input.set_value("Tab", window, cx));
                    ws.sidebar_state.set_filter_query("Tab".into());
                })
                .unwrap();
            cx.run_until_parked();

            // Shift+Delete keeps the filter text and its focus.
            cx.simulate_keystrokes("home shift-delete");
            cx.run_until_parked();
            workspace
                .update(cx, |ws, window, cx| {
                    assert_eq!(ws.sidebar_filter.read(cx).value().to_string(), "Tab", "the field keeps its text");
                    assert!(ws.sidebar_filter_focused(window, cx));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn sidebar_close_a11y_click_closes_the_tab_without_the_pointer() {
    use rex_core::session::close::UndoHold;
    with_test_workspace_using(
        module_path!(),
        "sidebar_close_a11y_click_closes_the_tab_without_the_pointer",
        true,
        |workspace, cx| {
            cx.update_window(workspace.into(), |_, window, cx| {
                window.resize(size(px(1280.0), px(800.0)));
                window.bounds_changed(cx);
            })
            .unwrap();
            let (_runtime, _peer) = workspace.update(cx, |ws, _, _| install_test_terminal_peer(ws)).unwrap();
            let mut closes = workspace.update(cx, |ws, _, _| install_test_ordered_queue(ws)).unwrap();
            workspace
                .update(cx, |ws, _, cx| {
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.sidebar_open = true;
                    ws.motion = Style::Off;
                    assert!(install_test_switch(ws, "fixture", fixture_view("fixture", 0, 3, 1), cx));
                    ws.sessions.load(
                        vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                        0,
                        ws.sessions.epoch(),
                    );
                })
                .unwrap();
            cx.update_window(workspace.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })
            .unwrap();
            let (host, session, tab) = workspace.update(cx, |ws, _, _| ws.sidebar_navigable().swap_remove(1)).unwrap();
            assert_eq!(tab, "fixture-tab-1");
            workspace
                .update(cx, |ws, window, cx| {
                    ws.sidebar_close_a11y_clicked(&host, &session, &tab, window, cx);
                })
                .unwrap();
            assert_eq!(
                closes.take_close(),
                Some(("session.close_window", json!({"session_id": "fixture", "window_id": tab}), UndoHold::Standard,))
            );
            assert!(closes.is_empty());
        },
    );
}

fn fixture_view(session: &str, active: usize, count: usize, revision: u64) -> Value {
    let windows: Vec<_> =
        (0..count).map(|i| json!({"window_id": format!("{session}-tab-{i}"), "label": format!("Tab {i}")})).collect();
    json!({"session_id": session, "active_window_id": format!("{session}-tab-{active}"), "windows": windows,
        "revision": revision})
}

fn tab_slot(scroll: &ScrollHandle, tab: usize) -> Bounds<Pixels> {
    // The absolute highlight and the session header are also scroll children.
    scroll.bounds_for_item(tab + 2).expect("the sidebar contains the tab row")
}

#[::core::prelude::v1::test]
fn sidebar_rows_are_inset_only_on_the_windows_side() {
    use super::sidebar_row_insets;

    assert_eq!(sidebar_row_insets(ToolbarLayout::Left), (px(12.0), px(0.0)));
    assert_eq!(sidebar_row_insets(ToolbarLayout::Right), (px(0.0), px(12.0)));
}

#[::core::prelude::v1::test]
fn sidebar_host_and_session_gaps_follow_the_row_list() {
    use super::{
        SidebarGap, SidebarGaps,
        SidebarRowKind::{self, *},
        drawn_px,
        sidebar_ui::{SidebarGroup, fold_collapsed_host},
    };
    use crate::{
        icons::IconName,
        sidebar::{SidebarSessionInput, SidebarSessionTabs, SidebarState},
        sidebar_hosts::SidebarHost,
    };

    let session = |i: usize| SidebarSessionInput {
        id: i.to_string(),
        name: format!("Session {i}"),
        current: false,
        leaving: false,
        status: SidebarSessionTabs::Loaded(Vec::new()),
    };
    let check = |sessions_per_host: &[usize], collapsed: &[usize], expected: &[(SidebarRowKind, f32, bool)]| {
        let mut groups: Vec<_> = sessions_per_host
            .iter()
            .enumerate()
            .map(|(i, &count)| {
                let mut tree = SidebarState::default().build_tree(&(0..count).map(session).collect::<Vec<_>>());
                fold_collapsed_host(&mut tree, collapsed.contains(&i));
                SidebarGroup {
                    host: SidebarHost {
                        canonical: format!("/run/host-{i}.sock"),
                        address: format!("/run/host-{i}.sock"),
                        name: format!("Host {i}"),
                        icon: IconName::Server,
                        is_local: i == 0,
                        is_current: i == 0,
                    },
                    tree,
                }
            })
            .collect();
        let multi_host = groups.len() > 1;
        let mut gaps = SidebarGaps::default();
        let mut rows = groups.iter_mut().flat_map(|group| group.rows(multi_host)).map(|(_, session)| {
            let row = if session.is_none() { HostHeader } else { Session };
            let gap = gaps.before(row);
            (row, gap.map_or(0.0, SidebarGap::height), gap.and_then(|g| g.separator(1.0)).is_some())
        });
        for &row in expected {
            assert_eq!(rows.next(), Some(row), "sessions per host: {sessions_per_host:?}, collapsed: {collapsed:?}");
        }
        assert_eq!(rows.next(), None, "sessions per host: {sessions_per_host:?}, collapsed: {collapsed:?}");
    };

    check(&[2], &[], &[(Session, 0.0, false), (Session, 8.0, false)]);
    let three_hosts = [
        (HostHeader, 0.0, false),
        (Session, 0.0, false),
        (Session, 8.0, false),
        (HostHeader, 16.0, true),
        (Session, 0.0, false),
        (HostHeader, 16.0, true),
        (Session, 0.0, false),
    ];
    check(&[2, 1], &[], &three_hosts[..5]);
    check(&[2, 1, 1], &[], &three_hosts);
    check(&[2, 1], &[0], &[(HostHeader, 0.0, false), (HostHeader, 16.0, true), (Session, 0.0, false)]);
    check(&[2, 1, 1], &[0, 1, 2], &[(HostHeader, 0.0, false), (HostHeader, 16.0, true), (HostHeader, 16.0, true)]);

    for (scale, top_px, height_px) in [(1.0, 7.0, 1.0), (1.25, 9.0, 1.0), (1.5, 11.0, 1.0), (2.0, 15.0, 2.0)] {
        let (top, height) = SidebarGap::Host.separator(scale).unwrap();
        assert_eq!((top, height), (top_px / scale, height_px / scale), "separator at {scale}x");
        assert_eq!((drawn_px(top, scale), drawn_px(height, scale)), (top_px, height_px));
    }
}

#[::core::prelude::v1::test]
fn row_offsets_are_whole_device_pixels_at_any_scale() {
    use super::{LIST_TOP, ROW_H, drawn_px};
    // A half rounds toward zero, as the layout engine rounds it.
    assert_eq!(drawn_px(ROW_H, 1.25), 37.0);
    assert_eq!(drawn_px(LIST_TOP, 1.25), 2.0);
    assert_eq!(drawn_px(ROW_H, 1.0), ROW_H);
    assert_eq!(drawn_px(ROW_H, 2.0), 2.0 * ROW_H);
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
        // The offset handed to the engine comes back as the same whole
        // pixel however far down the list it is.
        for rows in [0.0, 1.0, 19.0, 500.0, 5000.0] {
            let device = drawn_px(LIST_TOP, scale) + rows * drawn_px(ROW_H, scale);
            assert_eq!(drawn_px(device / scale, scale), device, "{rows} rows at {scale}");
        }
    }
}

#[::core::prelude::v1::test]
fn sidebar_rows_follow_the_text_size_and_stay_on_whole_device_pixels() {
    use super::{LIST_TOP, ROW_H, drawn_px, sidebar_row_h};
    use crate::settings::SidebarTextSize;
    assert_eq!(sidebar_row_h(SidebarTextSize::BASE_PX), ROW_H, "the fallback keeps today's rows");
    let cases = [(12.0, 28.0), (13.0, 30.0), (14.0, 32.0), (15.0, 34.0), (16.25, 36.5), (39.0, 82.0)];
    for (size, expected) in cases {
        let row = sidebar_row_h(size);
        assert_eq!(row, expected);
        // GPUI sets a line at 1.618 times its size; the line, the 20 px
        // tab icon both fit in the row.
        assert!(size * 1.618 < row && 20.0 < row);
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for rows in [0.0, 1.0, 19.0, 500.0] {
                let device = drawn_px(LIST_TOP, scale) + rows * drawn_px(row, scale);
                assert_eq!(drawn_px(device / scale, scale), device, "{rows} rows of {row} at {scale}");
            }
        }
    }
}

#[::core::prelude::v1::test]
fn scrolling_to_the_last_tab_restores_its_menu_target() {
    with_test_native_input_workspace(
        module_path!(),
        "scrolling_to_the_last_tab_restores_its_menu_target",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
            let scroll = workspace
                .update(cx, |ws, _, cx| {
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.sidebar_open = true;
                    ws.motion = Style::Off;
                    assert!(install_test_switch(ws, "fixture", fixture_view("fixture", 0, 64, 1), cx));
                    ws.sessions.load(
                        vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                        0,
                        ws.sessions.epoch(),
                    );
                    ws.sidebar_scroll.clone()
                })
                .unwrap();
            for _ in 0..3 {
                cx.update(|window, cx| window.draw(cx).clear(cx));
            }
            let last = tab_slot(&scroll, 63);
            assert!(last.top() > scroll.bounds().bottom());
            let extent = scroll.max_offset();
            scroll.set_offset(point(px(0.), -extent.y));
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            assert_eq!(scroll.max_offset(), extent);
            let target = last.center() + scroll.offset();
            assert!(scroll.bounds().contains(&target));
            cx.simulate_mouse_down(target, MouseButton::Right, Default::default());
            cx.simulate_mouse_up(target, MouseButton::Right, Default::default());
            workspace
                .update(cx, |ws, _, _| {
                    assert_eq!(ws.tab_menu.as_ref().and_then(|menu| menu.window.as_deref()), Some("fixture-tab-63"));
                    ws.tab_menu = None;
                    ws.on_view(fixture_view("fixture", 0, 32, 2));
                })
                .unwrap();

            // The list shrank without changing the selection. The first draw
            // must restore hit targets even though layout clamps the offset.
            assert_eq!(scroll.offset().y, -extent.y);
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            assert!(scroll.offset().y > -extent.y && scroll.offset().y < px(0.));
            let target = tab_slot(&scroll, 14).center() + scroll.offset();
            assert!(scroll.bounds().contains(&target));
            cx.simulate_mouse_down(target, MouseButton::Right, Default::default());
            cx.simulate_mouse_up(target, MouseButton::Right, Default::default());
            workspace
                .update(cx, |ws, _, _| {
                    assert_eq!(ws.tab_menu.as_ref().and_then(|menu| menu.window.as_deref()), Some("fixture-tab-14"));
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn sidebar_tones_read_on_every_row_and_control() {
    use super::{color, sidebar_tab_label};
    use crate::{
        marks::test_tones::{ToneProbe, faint_tones},
        sidebar::HostFilter,
        workspace::tests::{test_workspace_child, test_workspace_root},
    };
    use gpui_kit::IntoElement;
    let name = "sidebar_tones_read_on_every_row_and_control";
    if !test_workspace_child(module_path!(), name, |_, _| {}) {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    for dark in [false, true] {
        let theme = faint_tones(dark);
        let picked = [theme.chrome, theme.raised].map(|row| crate::themes::mix(row, theme.accent, 0.16));
        for ground in [theme.chrome, theme.raised, picked[0], picked[1]] {
            let theme = theme.clone();
            let seen = ToneProbe::new().swatches(ground, move |_, _| {
                vec![sidebar_tab_label("Lab build", &[0, 1, 2], color(theme.muted), &theme).into_any_element()]
            });
            assert_eq!(seen, 3, "only the match is toned");
        }

        let mut probe = ToneProbe::new();
        let window = probe.open([900.0, 400.0], |window, cx| test_workspace_root(rt.handle(), window, cx));
        window
            .update(&mut probe.app, |ws, _, cx| {
                ws.settings.toolbar_layout = ToolbarLayout::Left;
                ws.sidebar_open = true;
                ws.motion = Style::Off;
                ws.settings.tint_with_theme = true;
                ws.theme = theme.clone();
                assert!(install_test_switch(ws, "fixture", fixture_view("fixture", 0, 4, 1), cx));
                ws.sessions.load(
                    vec![rex_core::session::SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                    0,
                    ws.sessions.epoch(),
                );
            })
            .unwrap();
        probe.check(window, theme.chrome);
        let rest = probe.check(window, theme.chrome);
        let scroll = window.update(&mut probe.app, |ws, _, _| ws.sidebar_scroll.clone()).unwrap();
        let row = tab_slot(&scroll, 1);
        probe.point_at(window, row.center());
        assert_eq!(probe.check(window, theme.chrome), rest);
        let end = row.right() - px(super::ROW_PAD);
        probe.point_at(window, point(end - px(super::TAB_CLOSE_SIDE / 2.0), row.center().y));
        assert_eq!(probe.check(window, theme.chrome), rest + 1, "the × under the pointer");
        probe.point_at(window, point(px(600.0), px(300.0)));
        window
            .update(&mut probe.app, |ws, window, cx| {
                ws.sidebar_filter.update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
            })
            .unwrap();
        assert_eq!(probe.check(window, theme.chrome), rest + 1, "the focused field's magnifier");
        window
            .update(&mut probe.app, |ws, window, cx| {
                ws.sidebar_state.set_host_filter(HostFilter::Online);
                ws.sidebar_filter_button.focus(window, cx);
                cx.notify();
            })
            .unwrap();
        assert_eq!(probe.check(window, theme.chrome), rest + 1, "the filter button");
        let key = gpui_kit::Keystroke::parse("f5").unwrap();
        probe.app.update_window(window.into(), |_, window, cx| window.dispatch_keystroke(key, cx)).unwrap();
        window.update(&mut probe.app, |ws, window, cx| ws.sidebar_filter_button.focus(window, cx)).unwrap();
        assert_eq!(probe.check(window, theme.chrome), rest + 1);
        let focused = window.update(&mut probe.app, |ws, window, _| ws.sidebar_filter_button.is_focused(window));
        assert!(focused.unwrap(), "the filter button shows a keyboard focus");
    }
}

/// The lower of a shade's contrasts with the plain and the lit row.
fn worst_contrast(theme: &Theme, shade: u32) -> f32 {
    let on = |row| crate::themes::contrast_ratio(shade, row);
    on(theme.chrome).min(on(super::row_fill(theme, 1.0)))
}

#[test]
fn a_slot_line_stands_out_from_the_rows_it_sits_between() {
    for theme in [Theme::kiln(), Theme::paper()] {
        for high_contrast in [false, true] {
            let theme = theme.for_interface_with_contrast(true, theme.dark, high_contrast);
            let line = super::slot_line_color(&theme);
            assert!(worst_contrast(&theme, line) >= 3.0, "{}: #{line:06x}", theme.name);
        }
    }
    assert_eq!(super::slot_line_color(&Theme::kiln()), Theme::kiln().accent, "a readable accent is left alone");
}

#[test]
fn a_slot_line_reads_on_both_rows_whenever_a_shade_can() {
    let gray = "background = 888888\nforeground = ffffff\ncursor-color = 440000";
    let gray = crate::themes::parse("gray", gray);
    let line = super::slot_line_color(&gray);
    assert!(worst_contrast(&gray, line) >= 3.0, "#{line:06x} reaches {}", worst_contrast(&gray, line));

    let split = Theme { chrome: 0x404040, raised: 0xffffff, accent: 0x440000, ..Theme::kiln() };
    let best = (0..=0xff).map(|gray| worst_contrast(&split, gray * 0x010101)).fold(0.0, f32::max);
    let line = super::slot_line_color(&split);
    let reached = worst_contrast(&split, line);
    assert!(best < 3.0 && reached > best - 0.2, "#{line:06x} reaches {reached} of {best}");
}

#[::core::prelude::v1::test]
fn offscreen_reconnecting_host_header_does_not_request_ambient_redraws() {
    use crate::workspace::tests::{mark_test_attached, seed_test_reconnecting_host};

    with_test_native_input_workspace(
        module_path!(),
        "offscreen_reconnecting_host_header_does_not_request_ambient_redraws",
        |workspace, cx| {
            cx.simulate_window_resize(workspace.into(), size(px(1280.0), px(800.0)));
            let scroll = workspace
                .update(cx, |ws, _, cx| {
                    ws.motion = Style::Off;
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.sidebar_open = true;
                    assert!(install_test_switch(ws, "fixture", fixture_view("fixture", 0, 48, 1), cx));
                    mark_test_attached(ws);
                    ws.sessions.load(
                        vec![SessionEntry { id: "fixture".into(), label: "Fixture".into() }],
                        0,
                        ws.sessions.epoch(),
                    );
                    seed_test_reconnecting_host(ws, "builder", "unix:///lab-builder.sock");
                    ws.sidebar_scroll.clone()
                })
                .unwrap();
            // First settle sidebar layout and scroll bounds with motion off, then turn motion on.
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window.draw(cx).clear(cx);
            });
            workspace
                .update(cx, |ws, _, cx| {
                    ws.motion = Style::Natural;
                    cx.notify();
                })
                .unwrap();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let extent = scroll.max_offset().y;
            assert!(extent > px(0.));
            workspace
                .update(cx, |ws, _, _| {
                    assert!(!ws.ambient, "an offscreen reconnecting host must not arm ambient redraws");
                    assert!(ws.ambient_tick.is_none());
                })
                .unwrap();

            scroll.set_offset(point(px(0.), -extent));
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            workspace
                .update(cx, |ws, _, _| {
                    assert!(ws.ambient, "a visible reconnecting host spins on the ambient tick");
                    assert!(ws.ambient_tick.is_some());
                })
                .unwrap();

            scroll.set_offset(point(px(0.), px(0.)));
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            workspace
                .update(cx, |ws, _, _| {
                    assert!(!ws.ambient, "scrolling the reconnecting host back offscreen stops ambient redraws");
                    assert!(ws.ambient_tick.is_none());
                })
                .unwrap();
        },
    );
}
