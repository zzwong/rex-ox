mod momentum;

mod cases {
    use super::super::*;

    #[test]
    fn sidebar_swipe_commits_once_and_returns_filter_focus() {
        with_test_native_input_workspace(
            module_path!(),
            "sidebar_swipe_commits_once_and_returns_filter_focus",
            |workspace, cx| {
                use TouchPhase::{Ended, Moved, Started};
                workspace
                    .update(cx, |ws, _, _| {
                        tracking_panes(ws, b"one\r\ntwo\r\nthree\r\nfour", false);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.smooth_terminal_resizing = false;
                        ws.sidebar_open = true;
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                workspace
                    .update(cx, |ws, window, cx| {
                        ws.command_in(Command::FocusTabFilter, window, cx);
                        assert!(ws.sidebar_filter_focused(window, cx));
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let position = at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5);
                let plain = Modifiers::default();
                cx.simulate_event(gpui_kit::KeyDownEvent {
                    keystroke: gpui_kit::Keystroke::parse("shift").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                });
                finger_scroll(cx, position, plain, Started, -4.75, 0.0);
                assert!(cx.read(|app| workspace.read(app).unwrap().sidebar_open));
                finger_scroll(cx, position, plain, Moved, -0.25, 0.0);
                workspace
                    .update(cx, |ws, window, _| {
                        assert!(!ws.sidebar_open);
                        assert!(ws.surface.focus.is_focused(window));
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let position = at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5);
                let viewport = |cx: &App| {
                    let ws = workspace.read(cx).unwrap();
                    ws.terminals.get("b1").unwrap().pane.terminal().unwrap().scrollbar().unwrap().offset
                };
                let before = cx.read(viewport);
                finger_scroll(cx, position, plain, Moved, 12.0, -3.0);
                assert_eq!(cx.read(viewport), before, "a claimed tail must not scroll history");
                assert!(!cx.read(|app| workspace.read(app).unwrap().sidebar_open));
                finger_scroll(cx, position, plain, Ended, 0.0, 0.0);
                finger_scroll(cx, position, plain, Started, 5.0, 0.0);
                cx.read(|app| {
                    let ws = workspace.read(app).unwrap();
                    assert!(ws.sidebar_open);
                    assert!(ws.test_writes.take().is_empty());
                });
            },
        );
    }

    #[test]
    fn quick_terminal_passes_new_swipes_and_claimed_tails_to_terminal_history() {
        with_test_native_input_workspace(
            module_path!(),
            "quick_terminal_passes_new_swipes_and_claimed_tails_to_terminal_history",
            |workspace, cx| {
                use TouchPhase::{Ended, Moved, Started};
                let (_rt, _peer) = workspace
                    .update(cx, |ws, _, _| {
                        let peer = crate::workspace::tests::install_test_terminal_peer(ws);
                        tracking_panes(ws, &b"Lab line\r\n".repeat(200), false);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.sidebar_swipe = SidebarSwipeMode::Swipe;
                        ws.settings.trackpad_gestures = true;
                        ws.settings.smooth_scrolling = false;
                        ws.settings.smooth_terminal_resizing = false;
                        ws.sidebar_open = true;
                        peer
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let position = at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5);
                let plain = Modifiers::default();
                finger_scroll(cx, position, plain, Started, -4.0, 1.0);
                assert!(cx.read(|app| workspace.read(app).unwrap().sidebar_swipe.in_progress()));
                finger_scroll(cx, position, plain, Moved, -2.0, 1.0);
                cx.read(|app| {
                    let ws = workspace.read(app).unwrap();
                    assert!(!ws.sidebar_open);
                    assert!(ws.sidebar_swipe.in_progress());
                });

                // Keep the claimed stream to exercise capture as well as new-stream admission.
                workspace
                    .update(cx, |ws, _, _| {
                        crate::workspace::tests::pin_test_quick_tab(ws);
                        ws.sidebar_open = true;
                        assert!(ws.sidebar_swipe.in_progress());
                    })
                    .unwrap();
                let viewport = |app: &App| {
                    let ws = workspace.read(app).unwrap();
                    ws.terminals.get("b1").unwrap().pane.terminal().unwrap().scrollbar().unwrap().offset
                };
                let before_tail = cx.read(viewport);
                finger_scroll(cx, position, plain, Moved, -2.0, 1.0);
                assert_ne!(cx.read(viewport), before_tail, "an ineligible claimed tail must reach history");
                assert!(!cx.read(|app| workspace.read(app).unwrap().sidebar_swipe.in_progress()));
                finger_scroll(cx, position, plain, Ended, 0.0, 0.0);
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let position = at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5);

                let before_swipe = cx.read(viewport);
                for (phase, x) in [(Started, -4.0), (Moved, -2.0)] {
                    finger_scroll(cx, position, plain, phase, x, 1.0);
                    cx.read(|app| {
                        let ws = workspace.read(app).unwrap();
                        assert!(ws.is_quick_terminal());
                        assert!(ws.sidebar_open);
                        assert!(!ws.sidebar_swipe.in_progress(), "compact chrome must not reserve a swipe");
                        assert!(ws.test_writes.take().is_empty());
                    });
                }
                assert_ne!(cx.read(viewport), before_swipe, "a new horizontal gesture must still scroll history");
                finger_scroll(cx, position, plain, Ended, 0.0, 0.0);
            },
        );
    }

    #[test]
    fn sidebar_swipe_ignores_a_hover_header_over_the_terminal_grid() {
        with_test_native_input_workspace(
            module_path!(),
            "sidebar_swipe_ignores_a_hover_header_over_the_terminal_grid",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        tracking_panes(ws, b"plain", false);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.settings.pane_headers = crate::settings::HeaderMode::Hover;
                        ws.settings.smooth_terminal_resizing = false;
                        ws.sidebar_open = true;
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let title = cx.read(|app| {
                    let ws = workspace.read(app).unwrap();
                    let grid = ws.surface.painted_grids["b1"];
                    let bar = crate::header::bar(ws.painted_bounds("b1").unwrap());
                    point(grid.origin.x + grid.cell_w * 8.5, bar.center().y)
                });
                let modifiers = Modifiers::default();
                cx.simulate_event(MouseMoveEvent { position: title, pressed_button: None, modifiers });
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.read(|app| {
                    let ws = workspace.read(app).unwrap();
                    assert_eq!(ws.header_at(title).as_deref(), Some("b1"));
                    assert!(ws.button_at(title).is_none());
                    assert!(ws.surface.painted_grids["b1"].clip.contains(&title));
                });
                finger_scroll(cx, title, modifiers, TouchPhase::Started, -6.0, 0.0);
                assert!(cx.read(|app| workspace.read(app).unwrap().sidebar_open));
            },
        );
    }

    #[test]
    fn sidebar_swipe_preserves_report_remainders_and_uses_the_hit_or_captured_grid() {
        with_test_native_input_workspace(
            module_path!(),
            "sidebar_swipe_preserves_report_remainders_and_uses_the_hit_or_captured_grid",
            |workspace, cx| {
                use TouchPhase::{Ended, Moved, Started};
                let plain = Modifiers::default();
                let alt = Modifiers { alt: true, ..plain };
                let shift = Modifiers { shift: true, ..plain };
                for (mode, mods, captured) in [
                    (SidebarSwipeMode::Swipe, plain, false),
                    (SidebarSwipeMode::OptionSwipe, alt, false),
                    (SidebarSwipeMode::Swipe, shift, false),
                    (SidebarSwipeMode::OptionSwipe, alt, true),
                ] {
                    let check = |cx: &mut VisualTestContext, sidebar_swipe| {
                        workspace
                            .update(cx, |ws, _, _| {
                                tracking_panes(ws, b"plain", true);
                                install_test_mirror(ws, "b2", mouse_pane(b"\x1b[?1000h\x1b[?1006h"));
                                ws.reset_scrolling();
                                ws.settings.toolbar_layout = ToolbarLayout::Left;
                                ws.settings.smooth_terminal_resizing = false;
                                ws.settings.sidebar_swipe = sidebar_swipe;
                                ws.sidebar_open = false;
                            })
                            .unwrap();
                        cx.update(|window, cx| window.draw(cx).clear(cx));
                        let (left, right) = cx.read(|app| {
                            let ws = workspace.read(app).unwrap();
                            assert_eq!(ws.focused_block().as_deref(), Some("b1"));
                            (at(ws.surface.painted_grids["b1"], 2.5), at(ws.surface.painted_grids["b2"], 2.5))
                        });
                        let position = if captured {
                            cx.cx.update(|app| input(workspace, app, [down(Left, right, plain)]));
                            cx.read(|app| workspace.read(app).unwrap().test_writes.take());
                            left
                        } else {
                            right
                        };
                        finger_scroll(cx, position, mods, Started, 0.5, 0.0);
                        for (x, y) in [(2.5, 1.0), (3.0, -1.0), (-3.0, 0.0)] {
                            finger_scroll(cx, position, mods, Moved, x, y);
                        }
                        finger_scroll(cx, position, mods, Ended, 0.0, 0.0);
                        let writes = cx.read(|app| {
                            let ws = workspace.read(app).unwrap();
                            assert!(!ws.sidebar_open);
                            ws.test_writes.take()
                        });
                        assert!(!writes.is_empty());
                        assert!(writes.iter().all(|(block, _)| block == "b2"));
                        if captured {
                            cx.cx.update(|app| input(workspace, app, [up(Left, position, plain)]));
                            cx.read(|app| workspace.read(app).unwrap().test_writes.take());
                        }
                        writes
                    };
                    let enabled = check(cx, mode);
                    let disabled = check(cx, SidebarSwipeMode::Off);
                    assert_eq!(enabled, disabled);
                }
            },
        );
    }

    pub(super) fn pixel_scroll(
        cx: &mut VisualTestContext,
        position: Point<Pixels>,
        phase: TouchPhase,
        dy: f32,
        finger: bool,
    ) {
        let event = ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
            modifiers: Modifiers::default(),
            touch_phase: phase,
            source: ScrollSource::Pointer,
        };
        if finger {
            gpui_kit::with_finger_pointer_scroll(|| cx.simulate_event(event));
        } else {
            cx.simulate_event(event);
        }
    }

    /// The scrollback offset and held fraction of "b1", and every byte the
    /// pane's program has been sent.
    pub(super) fn view_and_bytes(
        workspace: WindowHandle<Workspace>,
        cx: &mut VisualTestContext,
    ) -> ((u64, u32), Vec<u8>) {
        cx.read(|app| {
            let ws = workspace.read(app).unwrap();
            let term = ws.terminals.get("b1").unwrap();
            let offset = term.pane.terminal().unwrap().scrollbar().unwrap().offset;
            let bytes = ws.test_writes.borrow().iter().flat_map(|(_, bytes)| bytes.clone()).collect();
            ((offset, term.fraction_bits()), bytes)
        })
    }

    /// Lets every timer a lift could have started run out, then checks that
    /// the view and the program's input stayed where the last event left them.
    fn assert_lift_is_inert(workspace: WindowHandle<Workspace>, cx: &mut VisualTestContext, position: Point<Pixels>) {
        let before = view_and_bytes(workspace, cx);
        pixel_scroll(cx, position, TouchPhase::Ended, 0.0, true);
        for _ in 0..40 {
            cx.executor().advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        assert!(view_and_bytes(workspace, cx) == before, "a finger lift must not move the view or reach the program");
    }

    pub(super) fn lift_workspace(
        workspace: WindowHandle<Workspace>,
        cx: &mut VisualTestContext,
        content: &[u8],
    ) -> Point<Pixels> {
        workspace
            .update(cx, |ws, _, _| {
                tracking_panes(ws, content, false);
                ws.settings.smooth_scrolling = true;
                ws.settings.scroll_momentum = true;
                ws.motion = crate::motion::Style::Natural;
                ws.surface.window_active = true;
                ws.settings.smooth_terminal_resizing = false;
            })
            .unwrap();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5)
    }

    #[test]
    fn a_finger_lift_on_the_primary_screen_ends_the_scroll_where_the_finger_left_it() {
        with_test_native_input_workspace(
            module_path!(),
            "a_finger_lift_on_the_primary_screen_ends_the_scroll_where_the_finger_left_it",
            |workspace, cx| {
                let position = lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
                workspace.update(cx, |ws, _, _| ws.settings.scroll_momentum = false).unwrap();
                assert!(
                    cx.read(|app| workspace.read(app).unwrap().scroll_route_for("b1")) == Some(ScrollRoute::Precise)
                );
                let start = view_and_bytes(workspace, cx).0;
                for (phase, dy) in [(TouchPhase::Started, 21.0), (TouchPhase::Moved, 23.0), (TouchPhase::Moved, 27.0)] {
                    pixel_scroll(cx, position, phase, dy, true);
                }
                let moved = view_and_bytes(workspace, cx);
                assert!(moved.0 != start, "the finger's own motion scrolls");
                assert!(moved.1.is_empty());
                assert_lift_is_inert(workspace, cx, position);
                // A second lift, as from a cancelled stream, is just as inert.
                assert_lift_is_inert(workspace, cx, position);
            },
        );
    }

    fn lift_after_reports(name: &'static str, mode: &'static [u8]) {
        with_test_native_input_workspace(module_path!(), name, move |workspace, cx| {
            let position = lift_workspace(workspace, cx, mode);
            assert!(cx.read(|app| workspace.read(app).unwrap().scroll_route_for("b1")) != Some(ScrollRoute::Precise));
            for (phase, dy) in [(TouchPhase::Started, 60.0), (TouchPhase::Moved, 60.0), (TouchPhase::Moved, 60.0)] {
                pixel_scroll(cx, position, phase, dy, true);
            }
            assert!(!view_and_bytes(workspace, cx).1.is_empty(), "the program that asked for the wheel receives it");
            assert_lift_is_inert(workspace, cx, position);
        });
    }

    #[test]
    fn a_finger_lift_leaves_alternate_screen_arrows_to_the_finger() {
        lift_after_reports("a_finger_lift_leaves_alternate_screen_arrows_to_the_finger", b"\x1b[?1049h\x1b[?1007h");
    }

    #[test]
    fn a_finger_lift_leaves_mouse_reports_to_the_finger() {
        lift_after_reports("a_finger_lift_leaves_mouse_reports_to_the_finger", b"\x1b[?1000h\x1b[?1006h");
    }

    #[test]
    fn a_discrete_wheel_stops_with_its_last_notch() {
        with_test_native_input_workspace(
            module_path!(),
            "a_discrete_wheel_stops_with_its_last_notch",
            |workspace, cx| {
                let position = lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
                let start = view_and_bytes(workspace, cx).0;
                for _ in 0..3 {
                    cx.simulate_event(ScrollEvent {
                        position,
                        delta: ScrollDelta::Lines(point(0.0, 1.0)),
                        modifiers: Modifiers::default(),
                        touch_phase: TouchPhase::Moved,
                        source: ScrollSource::Pointer,
                    });
                }
                let landed = view_and_bytes(workspace, cx);
                assert!(landed.0 != start);
                for _ in 0..40 {
                    cx.executor().advance_clock(std::time::Duration::from_millis(16));
                    cx.run_until_parked();
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                }
                assert!(view_and_bytes(workspace, cx) == landed);
            },
        );
    }

    #[test]
    fn a_horizontal_swipe_and_its_lift_leave_the_view_and_the_program_alone() {
        with_test_native_input_workspace(
            module_path!(),
            "a_horizontal_swipe_and_its_lift_leave_the_view_and_the_program_alone",
            |workspace, cx| {
                use TouchPhase::{Ended, Moved, Started};
                lift_workspace(workspace, cx, &b"Lab line\r\n".repeat(400));
                workspace
                    .update(cx, |ws, _, _| {
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                        ws.toolbar.layout_changed = true;
                        ws.settings.sidebar_swipe = SidebarSwipeMode::Swipe;
                        ws.settings.trackpad_gestures = true;
                        ws.sidebar_open = true;
                    })
                    .unwrap();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                // The sidebar moved the pane.
                let position = at(cx.read(|app| workspace.read(app).unwrap().surface.painted_grids["b1"]), 2.5);
                let plain = Modifiers::default();
                let start = view_and_bytes(workspace, cx);
                finger_scroll(cx, position, plain, Started, -4.75, 0.0);
                finger_scroll(cx, position, plain, Moved, -0.25, 0.0);
                assert!(!cx.read(|app| workspace.read(app).unwrap().sidebar_open));
                finger_scroll(cx, position, plain, Moved, -20.0, 0.0);
                finger_scroll(cx, position, plain, Ended, 0.0, 0.0);
                for _ in 0..40 {
                    cx.executor().advance_clock(std::time::Duration::from_millis(16));
                    cx.run_until_parked();
                    cx.update(|window, cx| window.draw(cx).clear(cx));
                }
                assert!(view_and_bytes(workspace, cx) == start);
                assert!(!cx.read(|app| workspace.read(app).unwrap().sidebar_open));
            },
        );
    }
}
