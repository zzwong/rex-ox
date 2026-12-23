mod cases {
    use super::super::*;

    fn with_hover_workspace(name: &str, test: impl FnOnce(WindowHandle<Workspace>, &mut App) + 'static) {
        crate::workspace::tests::with_test_workspace_using(module_path!(), name, true, test);
    }

    #[test]
    fn site_hint_requires_the_complete_wrapped_url() {
        with_hover_workspace("site_hint_requires_the_complete_wrapped_url", |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    tracking_panes(ws, b"one\r\ntwo\r\n        https://user@real.example/a", false);
                })
                .unwrap();
            draw(workspace, cx);
            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
            ctrl_hover(workspace, cx, at(grid, 10.5));
            assert_eq!(painted_site(workspace, cx).as_deref(), Some("https://real.example"));

            workspace
                .update(cx, |ws, _, _| {
                    let mut term = ws.terminals.present("b1").unwrap();
                    term.scroll_rows(-1);
                    term.refresh();
                })
                .unwrap();
            draw(workspace, cx);
            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
            ctrl_hover(workspace, cx, at(grid, 10.5) + point(px(0.0), grid.line_h));
            assert_eq!(painted_site(workspace, cx), None);
        });
    }

    #[test]
    fn scroll_end_preserves_hover_selection_and_viewport() {
        with_hover_workspace("scroll_end_preserves_hover_selection_and_viewport", |workspace, cx| {
            workspace.update(cx, |ws, _, _| tracking_panes(ws, b"\r\nhttps://a.invalid/x", false)).unwrap();
            draw(workspace, cx);
            let position = at(workspace.read(cx).unwrap().surface.painted_grids["b1"], 2.5);
            ctrl_hover(workspace, cx, position);
            assert_eq!(painted_site(workspace, cx).as_deref(), Some("https://a.invalid"));
            let (selection, view) = workspace
                .update(cx, |ws, _, _| {
                    let mut term = ws.terminals.present("b1").unwrap();
                    assert!(term.select_all());
                    (term.pane.selection_text().unwrap(), term.view_stamp().unwrap())
                })
                .unwrap();
            for delta in [ScrollDelta::Lines(point(0.0, 0.0)), ScrollDelta::Pixels(point(Pixels::ZERO, Pixels::ZERO))] {
                input(
                    workspace,
                    cx,
                    [PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta,
                        modifiers: Modifiers { control: true, ..Default::default() },
                        touch_phase: TouchPhase::Ended,
                        source: ScrollSource::Pointer,
                    })],
                );
                let ws = workspace.read(cx).unwrap();
                let term = ws.terminals.get("b1").unwrap();
                assert_eq!(term.pane.selection_text().as_deref(), Some(selection.as_str()));
                assert_eq!(term.view_stamp(), Some(view));
                assert!(ws.surface.hovered_link.is_some());
                assert!(ws.test_writes.borrow().is_empty());
            }
        });
    }

    #[test]
    fn site_hint_hides_for_activity_dropdown_but_not_sidebar() {
        with_hover_workspace("site_hint_hides_for_activity_dropdown_but_not_sidebar", |workspace, cx| {
            use crate::settings::ToolbarLayout;
            use gpui_kit::{KeyDownEvent, Keystroke};

            workspace
                .update(cx, |ws, _, _| {
                    tracking_panes(ws, b"\r\nhttps://a.invalid/x", false);
                    ws.settings.toolbar_layout = ToolbarLayout::Above;
                    // The fixed-size mirror cannot acknowledge the sidebar's resize.
                    ws.settings.smooth_terminal_resizing = false;
                })
                .unwrap();
            draw(workspace, cx);
            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
            let position = at(grid, 2.5);
            ctrl_hover(workspace, cx, position);
            assert_eq!(painted_site(workspace, cx).as_deref(), Some("https://a.invalid"));
            input(
                workspace,
                cx,
                [PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: Keystroke::parse("ctrl-shift-.").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                })],
            );
            assert!(workspace.read(cx).unwrap().activity_panel.is_some());
            assert_eq!(painted_site(workspace, cx), None);

            workspace
                .update(cx, |ws, window, cx| {
                    ws.settings.toolbar_layout = ToolbarLayout::Left;
                    ws.toggle_activity(window, cx);
                })
                .unwrap();
            draw(workspace, cx);
            let ws = workspace.read(cx).unwrap();
            assert!(ws.activity_sidebar && ws.sidebar_open && ws.activity_panel.is_none());
            let position = at(ws.surface.painted_grids["b1"], 2.5);
            ctrl_hover(workspace, cx, position);
            assert_eq!(painted_site(workspace, cx).as_deref(), Some("https://a.invalid"));
        });
    }

    #[test]
    fn site_hint_does_not_reach_through_a_split_floats_divider() {
        with_hover_workspace("site_hint_does_not_reach_through_a_split_floats_divider", |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    tracking_panes(ws, b"\r\nhttps://a.example/x", false);
                })
                .unwrap();
            draw(workspace, cx);
            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
            let position = at(grid, 18.0);
            ctrl_hover(workspace, cx, position);
            assert_eq!(painted_site(workspace, cx).as_deref(), Some("https://a.example"));

            workspace
                .update(cx, |ws, _, _| {
                    let area = ws.surface.stage_area;
                    let x = ((at(grid, 18.0).x - area.left()) / area.size.width).clamp(0.0, 1.0);
                    let mut view = ws.snapshot().raw().clone();
                    view["windows"][0]["layers"].as_array_mut().unwrap().push(json!({
                        "layer_id": "float", "kind": "floating", "bounds": [0.0, 0.0, x * 2.0, 0.5],
                        "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                            "before": {"block_id": "f1"}, "after": {"block_id": "f2"}}},
                        "blocks": [{"block_id": "f1", "flavor": "com.superlogical.terminal.shell"},
                                   {"block_id": "f2", "flavor": "com.superlogical.terminal.shell"}]
                    }));
                    ws.on_view(view);
                })
                .unwrap();
            draw(workspace, cx);
            let ws = workspace.read(cx).unwrap();
            let divider = ws.surface.placement.dividers.iter().find(|d| d.before == "f1").unwrap();
            assert!(divider.bounds.contains(&position));
            assert_eq!(painted_site(workspace, cx), None);
        });
    }

    #[test]
    fn normal_click_releases_after_switch_to_drag_reporting() {
        with_test_workspace(module_path!(), "normal_click_releases_after_switch_to_drag_reporting", |workspace, cx| {
            workspace.update(cx, |ws, _, _| tracking_panes(ws, b"\x1b[?1000h\x1b[?1006h", false)).unwrap();
            draw(workspace, cx);
            let position = at(workspace.read(cx).unwrap().surface.painted_grids["b1"], 2.5);
            let mods = Modifiers::default();
            input(workspace, cx, [down(Left, position, mods)]);
            assert_reports(workspace.read(cx).unwrap(), ["\x1b[<0;3;2M"]);
            workspace
                .update(cx, |ws, _, _| {
                    feed_test_terminal(ws, "b1", b"\x1b[?1000l\x1b[?1002h");
                })
                .unwrap();
            input(workspace, cx, [up(Left, position, mods)]);
            assert_reports(workspace.read(cx).unwrap(), ["\x1b[<0;3;2m"]);
        });
    }

    #[test]
    fn overlapping_buttons_report_matching_releases_and_motion() {
        with_test_workspace(
            module_path!(),
            "overlapping_buttons_report_matching_releases_and_motion",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        tracking_panes(ws, b"\x1b[?1002h\x1b[?1006h", false);
                    })
                    .unwrap();
                draw(workspace, cx);
                let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                let (start, moved, later) = (at(grid, 2.5), at(grid, 4.5), at(grid, 6.5));
                let mods = Modifiers::default();
                for (first_up, last_up, expected) in [
                    (Left, Middle, ["\x1b[<0;5;2m", "\x1b[<33;7;2M", "\x1b[<1;7;2m"]),
                    (Middle, Left, ["\x1b[<1;5;2m", "\x1b[<32;7;2M", "\x1b[<0;7;2m"]),
                ] {
                    input(
                        workspace,
                        cx,
                        [
                            down(Left, start, mods),
                            down(Middle, start, mods),
                            motion(moved, Middle, mods),
                            up(first_up, moved, mods),
                            motion(later, last_up, mods),
                            up(last_up, later, mods),
                        ],
                    );
                    let ws = workspace.read(cx).unwrap();
                    let [first, moved, last] = expected;
                    assert_reports(ws, ["\x1b[<0;3;2M", "\x1b[<1;3;2M", "\x1b[<32;5;2M", first, moved, last]);
                    assert!(ws.surface.drag.is_none());
                }
            },
        );
    }

    #[test]
    fn fractional_paint_cannot_select_on_a_same_id_replacement() {
        with_test_workspace(
            module_path!(),
            "fractional_paint_cannot_select_on_a_same_id_replacement",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        let output = [b"history\r\n".repeat(20), b"abcdef\r\nend".to_vec()].concat();
                        tracking_panes(ws, &output, false);
                        seed_test_terminal_follower(ws, "b1");
                        ws.settings.smooth_scrolling = true;
                        ws.settings.copy_on_select = false;
                    })
                    .unwrap();
                draw(workspace, cx);
                let ws = workspace.read(cx).unwrap();
                let registration = test_terminal_registration(ws, "b1");
                assert!(registration.2.is_some());
                let grid = ws.surface.painted_grids["b1"];
                let (start, end) = (at(grid, 0.5), at(grid, 4.5));
                let mods = Modifiers::default();
                input(workspace, cx, [down(Left, start, mods), motion(end, Left, mods), up(Left, end, mods)]);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(ws.terminals.get("b1").unwrap().pane.selection_text().as_deref(), Some("abcde"));
                assert!(ws.surface.drag.is_none());
                assert_eq!(test_terminal_registration(ws, "b1"), registration);

                input(workspace, cx, [scroll(start, 0.0, 0.5)]);
                draw(workspace, cx);
                let ws = workspace.read(cx).unwrap();
                let painted = ws.surface.painted_grids["b1"];
                assert_eq!(painted.fraction, 0.5);
                assert!(painted.hit_cell(ws.terminals.get("b1").unwrap(), start).is_some());
                assert!(ws.test_writes.borrow().is_empty());
                assert_eq!(test_terminal_registration(ws, "b1"), registration);

                let replacement = workspace
                    .update(cx, |ws, _, _| {
                        // Keep the paint to exercise the identity check rather than Open's paint invalidation.
                        let output = [b"history\r\n".repeat(20), b"uvwxyz\r\nend".to_vec()].concat();
                        install_test_mirror(ws, "b1", mouse_pane(&output));
                        let mut replacement = ws.terminals.present("b1").unwrap();
                        replacement.smooth_scroll(0.5);
                        replacement.refresh();
                        let stamp = replacement.view_stamp().unwrap();
                        let old = painted.stamp.unwrap();
                        assert_eq!((stamp.top, stamp.fraction()), (old.top, old.fraction()));
                        assert!(!stamp.same_screen_geometry(old));
                        stamp
                    })
                    .unwrap();
                assert_eq!(workspace.read(cx).unwrap().surface.painted_grids["b1"].stamp, painted.stamp);
                input(workspace, cx, [down(Left, start, mods), motion(end, Left, mods), up(Left, end, mods)]);
                let ws = workspace.read(cx).unwrap();
                assert!(ws.surface.drag.is_none());
                assert!(ws.terminals.get("b1").unwrap().pane.selection_text().is_none());
                assert_eq!(ws.terminals.get("b1").unwrap().view_stamp(), Some(replacement));
                assert!(ws.test_writes.borrow().is_empty());
                assert_eq!(test_terminal_registration(ws, "b1"), registration);

                input(workspace, cx, [scroll(start, 0.0, -0.5)]);
                draw(workspace, cx);
                input(workspace, cx, [down(Left, start, mods), motion(end, Left, mods), up(Left, end, mods)]);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(ws.terminals.get("b1").unwrap().pane.selection_text().as_deref(), Some("uvwxy"));
                assert_eq!(test_terminal_registration(ws, "b1"), registration);
            },
        );
    }

    #[test]
    fn captures_one_pane_until_the_stream_is_replaced() {
        with_test_workspace(module_path!(), "captures_one_pane_until_the_stream_is_replaced", |workspace, cx| {
            let mode = b"\x1b[?1003h\x1b[?1006h";
            workspace
                .update(cx, |ws, _, _| {
                    tracking_panes(ws, mode, true);
                    seed_test_terminal_follower(ws, "b1");
                    ws.settings.right_click_menu = true;
                })
                .unwrap();
            draw(workspace, cx);
            let ws = workspace.read(cx).unwrap();
            let registration = test_terminal_registration(ws, "b1");
            assert!(registration.2.is_some());
            let (left_grid, right_grid) = (ws.surface.painted_grids["b1"], ws.surface.painted_grids["b2"]);
            let (left, right, moved) = (at(left_grid, 2.5), at(right_grid, 2.5), at(left_grid, 4.5));
            let plain = Modifiers::default();
            let shift = Modifiers { shift: true, ..plain };
            input(
                workspace,
                cx,
                [
                    down(Left, left, plain),
                    up(Middle, right, plain),
                    down(Middle, right, plain),
                    down(Right, right, shift),
                ],
            );
            let ws = workspace.read(cx).unwrap();
            assert_eq!(ws.focused_block().as_deref(), Some("b1"));
            assert!(matches!(&ws.surface.drag, Some(Drag::Report { block, .. }) if block == "b1"));
            assert!(ws.resize_preview_blocked("b1", None));
            assert!(!ws.resize_preview_blocked("b2", None));
            assert_reports(ws, ["\x1b[<0;3;2M", "\x1b[<1;20;2M", "\x1b[<2;20;2M"]);
            input(
                workspace,
                cx,
                [
                    motion(moved, Right, shift),
                    up(Left, moved, plain),
                    motion(left, Middle, shift),
                    up(Right, left, shift),
                    motion(moved, Middle, shift),
                ],
            );
            let ws = workspace.read(cx).unwrap();
            assert_reports(ws, ["\x1b[<36;5;2M", "\x1b[<0;5;2m", "\x1b[<34;3;2M", "\x1b[<2;3;2m", "\x1b[<37;5;2M"]);
            assert_eq!(test_terminal_registration(ws, "b1"), registration);

            let replacement = workspace
                .update(cx, |ws, _, _| {
                    let next = mouse_term(mode);
                    let snapshot = ghostty_vt::snapshot::encode(next.pane.terminal().unwrap()).unwrap();
                    replace_test_terminal_stream(ws, "b1", snapshot.to_vec());
                    assert!(ws.terminals.get("b1").unwrap().pane.mouse_tracking());
                    test_terminal_registration(ws, "b1")
                })
                .unwrap();
            assert_eq!((replacement.0, replacement.1), (registration.0, registration.1));
            assert!(replacement.2.is_some());
            assert_ne!(replacement.2, registration.2);
            draw(workspace, cx);
            input(workspace, cx, [up(Middle, left, plain)]);
            let ws = workspace.read(cx).unwrap();
            assert_reports(ws, []);
            assert!(!ws.resize_preview_blocked("b1", None));
            assert_eq!(test_terminal_registration(ws, "b1"), replacement);
            input(workspace, cx, [down(Left, left, plain), up(Left, left, plain)]);
            let ws = workspace.read(cx).unwrap();
            assert_reports(ws, ["\x1b[<0;3;2M", "\x1b[<0;3;2m"]);
            assert_eq!(test_terminal_registration(ws, "b1"), replacement);
        });
    }

    #[test]
    fn captured_wheel_uses_the_press_pane_grid_and_remainder() {
        with_test_workspace(
            module_path!(),
            "captured_wheel_uses_the_press_pane_grid_and_remainder",
            |workspace, cx| {
                workspace.update(cx, |ws, _, _| tracking_panes(ws, b"\x1b[?1000h\x1b[?1006h", true)).unwrap();
                draw(workspace, cx);
                let ws = workspace.read(cx).unwrap();
                let (left, right) = (at(ws.surface.painted_grids["b1"], 2.5), at(ws.surface.painted_grids["b2"], 2.5));
                let plain = Modifiers::default();
                input(
                    workspace,
                    cx,
                    [
                        scroll(left, 0.5, 0.0),
                        down(Left, left, plain),
                        motion(right, Left, plain),
                        scroll(right, 2.5, 3.0),
                        up(Left, right, plain),
                    ],
                );
                let ws = workspace.read(cx).unwrap();
                assert_reports(
                    ws,
                    ["\x1b[<0;3;2M", "\x1b[<64;20;2M\x1b[<64;20;2M\x1b[<64;20;2M\x1b[<66;20;2M", "\x1b[<0;20;2m"],
                );
                assert!(ws.surface.drag.is_none(), "wheel buttons do not extend the gesture");
                input(workspace, cx, [scroll(right, 3.0, 0.0)]);
                assert_eq!(workspace.read(cx).unwrap().test_writes.take(), [("b2".into(), b"\x1b[<66;3;2M".to_vec())]);
            },
        );
    }

    #[test]
    fn local_selection_and_middle_reports_survive_either_release_order() {
        with_test_workspace(
            module_path!(),
            "local_selection_and_middle_reports_survive_either_release_order",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        tracking_panes(ws, b"\x1b[?1000h\x1b[?1006habcdefghijk", false);
                        ws.settings.copy_on_select = false;
                    })
                    .unwrap();
                draw(workspace, cx);
                let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                let at = |col| grid.origin + point(grid.cell_w * col, grid.line_h * 0.5);
                let plain = Modifiers::default();
                let shift = Modifiers { shift: true, ..plain };
                for first in [Left, Middle] {
                    let last = if first == Left { Middle } else { Left };
                    input(
                        workspace,
                        cx,
                        [
                            down(Left, at(0.5), shift),
                            down(Middle, at(2.5), plain),
                            motion(at(5.5), Middle, plain),
                            up(first, at(5.5), plain),
                            up(last, at(5.5), plain),
                        ],
                    );
                    let ws = workspace.read(cx).unwrap();
                    assert_reports(ws, ["\x1b[<1;3;1M", "\x1b[<1;6;1m"]);
                    assert!(ws.surface.drag.is_none());
                    assert!(
                        ws.terminals
                            .get("b1")
                            .unwrap()
                            .pane
                            .selection_text()
                            .is_some_and(|text| text.starts_with("abcde"))
                    );
                }
            },
        );
    }

    #[test]
    fn unrelated_left_up_retires_a_header_press_without_releasing_middle() {
        with_test_workspace(
            module_path!(),
            "unrelated_left_up_retires_a_header_press_without_releasing_middle",
            |workspace, cx| {
                workspace
                    .update(cx, |ws, _, _| {
                        tracking_panes(ws, b"\x1b[?1002h\x1b[?1006h", false);
                        ws.settings.toolbar_layout = ToolbarLayout::Left;
                    })
                    .unwrap();
                draw(workspace, cx);
                let pane = workspace.read(cx).unwrap().painted_bounds("b1").unwrap();
                let bottom = crate::header::bar(pane).bottom();
                let header = point(pane.origin.x + pane.size.width * 0.5, bottom - px(1.0));
                let text = header + point(px(0.0), px(2.0));
                let plain = Modifiers::default();
                input(workspace, cx, [down(Left, header, plain), motion(text, Left, plain)]);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(ws.surface.header_press, Some(header));
                assert!(ws.test_writes.take().iter().all(|(_, bytes)| bytes.is_empty()));
                input(workspace, cx, [down(Middle, text, plain), up(Left, text, plain)]);
                let ws = workspace.read(cx).unwrap();
                assert!(matches!(ws.surface.drag, Some(Drag::Report { .. })), "left-up must not retire middle capture");
                assert!(ws.surface.header_press.is_none(), "left-up must retire the local header press");
                input(workspace, cx, [up(Middle, text, plain)]);
                let ws = workspace.read(cx).unwrap();
                let column = ((text.x - ws.surface.painted_grids["b1"].origin.x).as_f32()
                    / ws.surface.painted_grids["b1"].cell_w.as_f32())
                .floor() as u16
                    + 1;
                let column = column.min(20);
                let press = format!("\x1b[<1;{column};1M");
                let release = format!("\x1b[<1;{column};1m");
                assert_reports(ws, [&press, &release]);
                assert!(ws.surface.drag.is_none());
            },
        );
    }
}
