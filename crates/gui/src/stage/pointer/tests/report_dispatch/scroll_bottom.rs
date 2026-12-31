use super::*;

#[test]
fn scroll_bottom_click_is_local_to_the_unfocused_tracking_pane() {
    with_test_native_input_workspace(
        module_path!(),
        "scroll_bottom_click_is_local_to_the_unfocused_tracking_pane",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    let mut output = b"Sample output\r\n".repeat(100);
                    output.extend_from_slice(b"\x1b[?1000h\x1b[?1006h");
                    tracking_panes(ws, &output, true);
                    ws.settings.smooth_terminal_resizing = false;
                    for block in ["b1", "b2"] {
                        let mut term = ws.terminals.present(block).unwrap();
                        term.scroll_rows(-2);
                        term.refresh();
                    }
                })
                .unwrap();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let first = cx.debug_bounds("scroll-bottom:b1").unwrap().center();
            let second = cx.debug_bounds("scroll-bottom:b2").unwrap().center();
            let initial = cx.read(|cx| workspace.read(cx).unwrap().terminals.get("b1").unwrap().pane.scrolled());
            assert!(initial.is_some());
            let plain = Modifiers::default();
            cx.simulate_mouse_down(second, Left, plain);
            cx.simulate_mouse_up(first, Left, plain);
            cx.read(|cx| assert!(workspace.read(cx).unwrap().terminals.get("b2").unwrap().pane.scrolled().is_some()));
            cx.simulate_mouse_down(second, Left, plain);
            cx.simulate_mouse_up(second, Middle, plain);
            cx.read(|cx| assert!(workspace.read(cx).unwrap().terminals.get("b2").unwrap().pane.scrolled().is_some()));
            cx.simulate_mouse_up(first, Left, plain);
            cx.simulate_click(second, plain);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(cx.debug_bounds("scroll-bottom:b1").is_some());
            assert!(cx.debug_bounds("scroll-bottom:b2").is_none());
            cx.read(|cx| {
                let ws = workspace.read(cx).unwrap();
                assert_eq!(ws.focused_block().as_deref(), Some("b1"));
                assert_eq!(ws.terminals.get("b1").unwrap().pane.scrolled(), initial);
                let term = ws.terminals.get("b2").unwrap();
                assert!(term.pane.scrolled().is_none());
                assert!(ws.test_writes.take().is_empty());
                assert!(ws.surface.drag.is_none());
            });
        },
    );
}

fn scrolled_float(ws: &mut Workspace) {
    let mut view = preview_view();
    let mut second = view["windows"][0]["layers"][0]["blocks"][0].clone();
    second["block_id"] = json!("b2");
    let layers = view["windows"][0]["layers"].as_array_mut().unwrap();
    layers[0]["kind"] = json!("tiled");
    layers[0]["layout"] = json!({"block_id": "b1"});
    layers.push(json!({"layer_id":"float", "kind":"floating", "bounds":[0.5,0.5,0.5,0.5],
        "layout":{"block_id":"b2"}, "blocks":[second]}));
    let output = b"History\r\n".repeat(100);
    preview_workspace_with_view(ws, &output, view);
    install_test_mirror(ws, "b2", mouse_pane(&output));
    for block in ["b1", "b2"] {
        let mut term = ws.terminals.present(block).unwrap();
        term.scroll_edge(true);
        term.refresh();
    }
}

#[test]
fn scroll_bottom_does_not_cover_a_float() {
    with_test_native_input_workspace(module_path!(), "scroll_bottom_does_not_cover_a_float", |workspace, cx| {
        workspace.update(cx, |ws, _, _| scrolled_float(ws)).unwrap();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("scroll-bottom:b1").is_none());
        let button = cx.debug_bounds("scroll-bottom:b2").unwrap();
        cx.read(|cx| {
            let ws = workspace.read(cx).unwrap();
            let pane = ws.surface.placement.bounds_of("b2").unwrap();
            assert!(crate::float_resize::regions(pane).all(|(_, grip)| !grip.intersects(&button)));
        });
        cx.simulate_click(button.center(), Modifiers::default());
        cx.read(|cx| {
            let ws = workspace.read(cx).unwrap();
            assert!(ws.terminals.get("b1").unwrap().pane.scrolled().is_some());
            assert!(ws.terminals.get("b2").unwrap().pane.scrolled().is_none());
        });
    });
}

#[test]
fn scroll_bottom_passes_wheel_and_touchpad_to_the_history() {
    with_test_native_input_workspace(
        module_path!(),
        "scroll_bottom_passes_wheel_and_touchpad_to_the_history",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    tracking_panes(ws, &b"History\r\n".repeat(100), false);
                    ws.settings.smooth_terminal_resizing = false;
                    let mut term = ws.terminals.present("b1").unwrap();
                    term.scroll_rows(-5);
                    term.refresh();
                })
                .unwrap();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let at = cx.debug_bounds("scroll-bottom:b1").unwrap().center();
            let above = |cx: &App| workspace.read(cx).unwrap().terminals.get("b1").unwrap().pane.scrolled().unwrap().0;
            let plain = Modifiers::default();
            cx.simulate_mouse_move(at, None, plain);
            let start = cx.read(above);
            cx.cx.update(|app| input(workspace, app, [scroll(at, 0., 2.)]));
            let wheel = cx.read(above);
            assert!(wheel > start);
            finger_scroll(cx, at, plain, TouchPhase::Started, 0., 2.);
            assert!(cx.read(above) > wheel);
        },
    );
}

#[test]
fn scroll_bottom_yields_to_the_palette_and_revealed_bottom_toolbar() {
    use crate::settings::ToolbarBehavior;

    with_test_native_input_workspace(
        module_path!(),
        "scroll_bottom_yields_to_the_palette_and_revealed_bottom_toolbar",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    tracking_panes(ws, &b"History\r\n".repeat(100), false);
                    ws.command(Command::ScrollEdge(true), cx);
                })
                .unwrap();
            cx.simulate_accessibility_activation();
            cx.run_until_parked();
            let visible = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                    let tree: serde_json::Value =
                        serde_json::from_str(&window.debug_a11y_tree_json().unwrap()).unwrap();
                    tree["nodes"].as_object().unwrap().values().any(|node| node["aria"]["label"] == "Scroll to Bottom")
                })
            };
            assert!(visible(cx));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.settings.toolbar_layout = ToolbarLayout::Below;
                    ws.settings.toolbar_behavior = ToolbarBehavior::ShowOnHover;
                    ws.toolbar.reveal.snap(1.);
                    ws.toolbar_pointer(Some((799., 800.)), window, cx);
                })
                .unwrap();
            assert!(!visible(cx));
            workspace
                .update(cx, |ws, window, cx| {
                    ws.settings.toolbar_behavior = ToolbarBehavior::AlwaysShow;
                    ws.command_in(Command::OpenPalette, window, cx);
                })
                .unwrap();
            assert!(!visible(cx));
            assert!(cx.debug_bounds("scroll-bottom:b1").is_none());
        },
    );
}

#[test]
fn scroll_bottom_ignores_a_release_after_a_tab_switch_before_paint() {
    with_test_native_input_workspace(
        module_path!(),
        "scroll_bottom_ignores_a_release_after_a_tab_switch_before_paint",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    tracking_panes(ws, &b"History\r\n".repeat(100), false);
                    ws.command(Command::ScrollEdge(true), cx);
                })
                .unwrap();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let at = cx.debug_bounds("scroll-bottom:b1").unwrap().center();
            cx.cx.update(|app| {
                input(workspace, app, [down(Left, at, Modifiers::default())]);
                workspace
                    .update(app, |ws, _, _| {
                        let mut view = ws.snapshot().raw().clone();
                        view["windows"].as_array_mut().unwrap().push(json!({"window_id":"w2", "layers":[]}));
                        view["active_window_id"] = json!("w2");
                        crate::workspace::tests::show_test_snapshot(ws, view);
                        assert_eq!(ws.stage_tab().unwrap().id(), Some("w2"));
                    })
                    .unwrap();
                input(workspace, app, [up(Left, at, Modifiers::default())]);
                assert!(workspace.read(app).unwrap().terminals.get("b1").unwrap().pane.scrolled().is_some());
            });
        },
    );
}

#[test]
fn scroll_bottom_rechecks_the_layout_when_a_float_is_hidden_before_release() {
    with_test_native_input_workspace(
        module_path!(),
        "scroll_bottom_rechecks_the_layout_when_a_float_is_hidden_before_release",
        |workspace, cx| {
            workspace.update(cx, |ws, _, _| scrolled_float(ws)).unwrap();
            let original = cx.read(|cx| workspace.read(cx).unwrap().snapshot().raw().clone());
            let mut fullscreen = original.clone();
            fullscreen["windows"][0]["zoomed_block_id"] = json!("b1");
            let mut minimized = original.clone();
            minimized["windows"][0]["layers"][1]["state"] = json!("minimized");
            for (case, view) in [("fullscreen", fullscreen), ("minimized", minimized)] {
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let at = cx.debug_bounds("scroll-bottom:b2").unwrap().center();
                cx.cx.update(|app| {
                    input(workspace, app, [down(Left, at, Modifiers::default())]);
                    workspace
                        .update(app, |ws, _, _| {
                            crate::workspace::tests::show_test_snapshot(ws, view);
                            assert!(ws.stage_tab().unwrap().block("b2").is_some());
                            assert!(ws.surface.painted_scroll_buttons.contains_key("b2"));
                        })
                        .unwrap();
                    input(workspace, app, [up(Left, at, Modifiers::default())]);
                    workspace
                        .update(app, |ws, _, _| {
                            assert!(ws.terminals.get("b2").unwrap().pane.scrolled().is_some(), "{case}");
                            crate::workspace::tests::show_test_snapshot(ws, original.clone());
                        })
                        .unwrap();
                });
            }
        },
    );
}

#[test]
fn scroll_bottom_tracks_history_across_output_and_screen_changes() {
    with_test_native_input_workspace(
        module_path!(),
        "scroll_bottom_tracks_history_across_output_and_screen_changes",
        |workspace, cx| {
            workspace
                .update(cx, |ws, _, _| {
                    tracking_panes(ws, &b"History\r\n".repeat(100), false);
                    ws.settings.smooth_terminal_resizing = false;
                })
                .unwrap();
            let visible = |cx: &mut VisualTestContext| {
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.debug_bounds("scroll-bottom:b1").is_some()
            };
            assert!(!visible(cx));
            workspace
                .update(cx, |ws, _, _| {
                    let mut term = ws.terminals.present("b1").unwrap();
                    term.smooth_scroll(0.5);
                    term.refresh();
                    assert_ne!(term.fraction_bits(), 0);
                })
                .unwrap();
            assert!(visible(cx));
            let button = cx.debug_bounds("scroll-bottom:b1").unwrap();
            cx.simulate_click(button.center(), Modifiers::default());
            assert!(!visible(cx));
            assert_eq!(cx.read(|cx| workspace.read(cx).unwrap().terminals.get("b1").unwrap().fraction_bits()), 0);
            workspace.update(cx, |ws, _, cx| ws.command(Command::ScrollEdge(true), cx)).unwrap();
            assert!(visible(cx));
            for (data, expected) in [(b"More\r\n".as_slice(), true), (b"\x1b[?1049h", false), (b"\x1b[?1049l", true)] {
                workspace.update(cx, |ws, _, _| feed_test_terminal(ws, "b1", data)).unwrap();
                assert_eq!(visible(cx), expected);
            }
            workspace.update(cx, |ws, _, cx| ws.command(Command::ScrollEdge(false), cx)).unwrap();
            assert!(!visible(cx));
            workspace
                .update(cx, |ws, _, cx| {
                    ws.command(Command::ScrollEdge(true), cx);
                    ws.command(Command::CopyMode, cx);
                    assert!(ws.surface.copy.is_some());
                })
                .unwrap();
            assert!(!visible(cx));
        },
    );
}
