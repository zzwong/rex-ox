mod cases {
    use super::super::*;

    #[test]
    fn link_gestures_open_only_complete_targets() {
        use crate::{
            links::OPEN_LOG_ENV,
            settings::{CustomSchemes, LinkHandling, Settings},
        };

        crate::workspace::tests::with_test_clipboard_workspace_configured(
            module_path!(),
            "link_gestures_open_only_complete_targets",
            |child, home| {
                child.env(OPEN_LOG_ENV, home.join("open.log"));
            },
            |workspace, app| {
                let log = std::env::var_os(OPEN_LOG_ENV).unwrap();
                let cut_start = b"https://outer.test/xhttps://inner.test/a https://side.test/a\r\nend";
                let cut_end = b"first\r\nsecond\r\n       https://a.io/path\r\nend";
                let custom = b"first\r\nsecond\r\n        x-app://a.io/path\r\nend";
                Settings::update_committed(|s| s.custom_schemes = CustomSchemes::AlwaysOpen).unwrap();
                let osc8 = b"first\r\nsecond\r\n\x1b]8;;https://target.test/path\x1b\\a label that continues offscreen\x1b]8;;\x1b\\";
                for mode in [LinkHandling::CtrlClick, LinkHandling::Click] {
                    for (bytes, offset, cell, expected) in [
                        (cut_start.as_slice(), 0, (2, 0), None),
                        (cut_start.as_slice(), 0, (4, 1), Some("https://side.test/a\n")),
                        (cut_end.as_slice(), -2, (9, 2), None),
                        (custom.as_slice(), -2, (9, 2), None),
                        (custom.as_slice(), 0, (9, 0), Some("x-app://a.io/path\n")),
                        (osc8.as_slice(), -1, (2, 2), Some("https://target.test/path\n")),
                    ] {
                        app.update(|cx| {
                            workspace
                                .update(cx, |ws, _, _| {
                                    tracking_panes(ws, bytes, false);
                                    ws.settings.link_handling = mode;
                                    ws.surface.opened_link = None;
                                    if offset != 0 {
                                        ws.terminals.present("b1").unwrap().scroll_rows(offset);
                                    }
                                })
                                .unwrap();
                            draw(workspace, cx);
                            let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                            let pos = grid.origin
                                + point(grid.cell_w * (cell.0 as f32 + 0.5), grid.line_h * (cell.1 as f32 + 0.5));
                            let modifiers =
                                Modifiers { control: mode == LinkHandling::CtrlClick, ..Default::default() };
                            input(workspace, cx, [down(Left, pos, modifiers)]);
                            let pressed = expected.filter(|_| mode == LinkHandling::CtrlClick);
                            assert_eq!(
                                std::fs::read_to_string(&log).ok().as_deref(),
                                pressed,
                                "{mode:?} {cell:?} after press"
                            );
                            if expected.is_none() {
                                assert!(matches!(workspace.read(cx).unwrap().surface.drag, Some(Drag::Select(_))));
                            }
                            input(workspace, cx, [up(Left, pos, modifiers)]);
                            assert_eq!(
                                std::fs::read_to_string(&log).ok().as_deref(),
                                expected,
                                "{mode:?} {cell:?} after release"
                            );
                            assert!(workspace.read(cx).unwrap().pending_terminal_link.is_none());
                            if expected.is_some() {
                                std::fs::remove_file(&log).unwrap();
                            }
                        });
                    }
                }
            },
        );
    }

    #[test]
    fn only_a_complete_remote_loopback_gesture_can_forward() {
        use crate::{settings::LinkHandling, workspace::tests::with_terminal_forward_fixture};

        with_terminal_forward_fixture(
            module_path!(),
            "only_a_complete_remote_loopback_gesture_can_forward",
            "https://fixture.invalid",
            "30",
            |f| {
                f.allow_terminal_display_traffic();
                let workspace = f.window;
                let setup = |app: &mut gpui_kit::TestApp, bytes: &[u8], mode, offset, col, row| {
                    app.update(|cx| {
                        workspace
                            .update(cx, |ws, _, _| {
                                tracking_panes(ws, bytes, false);
                                seed_test_terminal_follower(ws, "b1");
                                ws.settings.link_handling = mode;
                                ws.settings.copy_on_select = false;
                                ws.surface.opened_link = None;
                                if offset != 0 {
                                    ws.terminals.present("b1").unwrap().scroll_rows(offset);
                                }
                            })
                            .unwrap();
                        draw(workspace, cx);
                        let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                        grid.origin + point(grid.cell_w * col, grid.line_h * row)
                    })
                };
                let gesture = |app: &mut gpui_kit::TestApp, pos, modifiers, press| {
                    app.update(|cx| {
                        input(
                            workspace,
                            cx,
                            [if press { down(Left, pos, modifiers) } else { up(Left, pos, modifiers) }],
                        )
                    });
                };
                let control = Modifiers { control: true, ..Default::default() };
                let plain = Modifiers::default();
                let wrapped = b"go http://localhost:54321/check";
                let clipped = b"first\r\nsecond\r\n       http://localhost:54321/clipped\r\nend";

                let pos = setup(f.app, wrapped, LinkHandling::Off, 0, 2.5, 1.5);
                gesture(f.app, pos, control, true);
                gesture(f.app, pos, control, false);
                f.quiet(0, 0);

                let pos = setup(f.app, clipped, LinkHandling::CtrlClick, -2, 9.5, 2.5);
                gesture(f.app, pos, control, true);
                gesture(f.app, pos, control, false);
                f.quiet(0, 0);

                let scrolled = b"first\r\nsecond\r\nhttp://localhost:54321/stale\r\nend";
                let pos = setup(f.app, scrolled, LinkHandling::Click, 0, 2.5, 0.5);
                gesture(f.app, pos, plain, true);
                f.app.update(|cx| {
                    workspace
                        .update(cx, |ws, _, _| {
                            assert!(matches!(&ws.surface.drag, Some(Drag::Select(drag)) if drag.click.is_some()));
                            let mut term = ws.terminals.present("b1").unwrap();
                            term.smooth_scroll(1.75);
                            assert!(term.view_stamp().unwrap().fractional());
                        })
                        .unwrap()
                });
                gesture(f.app, pos, plain, false);
                f.quiet(0, 0);

                let pos = setup(f.app, wrapped, LinkHandling::Click, 0, 2.5, 1.5);
                f.quiet(0, 0);
                gesture(f.app, pos, control, true);
                let new = f.dial();
                f.answer(&new, json!({"block_id": "block:gesture"}));
                assert_eq!(f.wait_for_handoff(0).path(), "/check");
                gesture(f.app, pos, control, false);
                f.quiet(1, 1);

                let osc8 = b"\x1b]8;;https://localhost:54321/osc8\x1b\\http://label.invalid/a\x1b]8;;\x1b\\";
                let pos = setup(f.app, osc8, LinkHandling::Click, 0, 2.5, 0.5);
                gesture(f.app, pos, plain, true);
                f.quiet(1, 1);
                gesture(f.app, pos, plain, false);
                let url = f.wait_for_handoff(1);
                assert_eq!((url.scheme(), url.path()), ("https", "/osc8"));
                f.quiet(2, 1);
            },
        );
    }

    #[test]
    fn fractional_scroll_between_press_and_release_cannot_open_a_link() {
        use crate::{links::OPEN_LOG_ENV, settings::LinkHandling};

        crate::workspace::tests::with_test_clipboard_workspace_configured(
            module_path!(),
            "fractional_scroll_between_press_and_release_cannot_open_a_link",
            |child, home| {
                child.env(OPEN_LOG_ENV, home.join("open.log"));
            },
            |workspace, app| {
                app.update(|cx| {
                    workspace
                        .update(cx, |ws, _, _| {
                            tracking_panes(
                                ws,
                                b"first\r\nsecond\r\nhttps://a.io/path/to/the/destination\r\nend",
                                false,
                            );
                            ws.settings.link_handling = LinkHandling::Click;
                        })
                        .unwrap();
                    draw(workspace, cx);
                    let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                    let pos = grid.origin + point(grid.cell_w * 2.5, grid.line_h * 0.5);
                    let modifiers = Modifiers::default();
                    input(workspace, cx, [down(Left, pos, modifiers)]);
                    let ws = workspace.read(cx).unwrap();
                    assert!(matches!(&ws.surface.drag, Some(Drag::Select(drag)) if drag.click.is_some()));
                    workspace
                        .update(cx, |ws, _, _| {
                            let mut term = ws.terminals.present("b1").unwrap();
                            term.smooth_scroll(1.75);
                            assert!(term.view_stamp().unwrap().fractional());
                        })
                        .unwrap();
                    // Release can arrive before a frame aligns the selection to whole rows.
                    input(workspace, cx, [up(Left, pos, modifiers)]);
                    assert!(!std::path::Path::new(&std::env::var_os(OPEN_LOG_ENV).unwrap()).exists());
                    assert!(workspace.read(cx).unwrap().pending_terminal_link.is_none());
                })
            },
        );
    }

    #[test]
    fn selection_release_and_explicit_copy_have_separate_feedback() {
        use crate::motion::Style;

        crate::workspace::tests::with_test_workspace_using(
            module_path!(),
            "selection_release_and_explicit_copy_have_separate_feedback",
            true,
            |workspace, cx| {
                workspace.update(cx, |ws, _, _| tracking_panes(ws, b"\r\nabcdef", false)).unwrap();
                draw(workspace, cx);
                let grid = workspace.read(cx).unwrap().surface.painted_grids["b1"];
                let (start, end) = (at(grid, 0.5), at(grid, 4.5));
                let modifiers = Modifiers::default();
                let clipboard = |cx: &App| cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
                for (auto_copy, animation, style) in [
                    (true, true, Style::Natural),
                    (true, false, Style::Natural),
                    (false, true, Style::Snappy),
                    (false, false, Style::Snappy),
                    (true, true, Style::Off),
                    (false, true, Style::Off),
                ] {
                    let sweep = animation && style != Style::Off;
                    workspace
                        .update(cx, |ws, _, _| {
                            ws.settings.copy_on_select = auto_copy;
                            ws.settings.copy_animation = animation;
                            ws.motion = style;
                            ws.chip = None;
                            ws.shine = None;
                        })
                        .unwrap();
                    cx.write_to_clipboard(ClipboardItem::new_string("untouched".into()));
                    input(workspace, cx, [down(Left, start, modifiers), motion(end, Left, modifiers)]);
                    input(workspace, cx, [up(Left, end, modifiers)]);
                    let ws = workspace.read(cx).unwrap();
                    let selected = ws.terminals.get("b1").unwrap().pane.selection_text().unwrap();
                    assert!(selected.starts_with("abcd"));
                    assert_eq!(clipboard(cx), if auto_copy { selected.as_str() } else { "untouched" });
                    assert_eq!(ws.chip.as_ref().map(|chip| chip.at), (auto_copy && animation).then_some(end));
                    assert_eq!(
                        ws.shine.as_ref().map(|shine| (shine.block.as_str(), shine.rows.as_slice())),
                        (auto_copy && sweep).then_some(("b1", [(1, 0, 4)].as_slice()))
                    );

                    workspace
                        .update(cx, |ws, _, cx| {
                            ws.chip = None;
                            ws.shine = None;
                            ws.command(crate::workspace::Command::Copy, cx);
                            assert!(ws.chip.is_some());
                            assert_eq!(ws.shine.is_some(), sweep);
                        })
                        .unwrap();
                    assert_eq!(clipboard(cx), selected);
                }
            },
        );
    }
}
