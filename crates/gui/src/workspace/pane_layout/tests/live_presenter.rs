use super::*;
use crate::workspace::tests::feed_test_terminal;

#[test]
fn native_presenter_paints_the_parked_tab() {
    with_test_workspace(module_path!(), "native_presenter_paints_the_parked_tab", |main, cx| {
        let (presenter, key) = main
            .update(cx, |ws, _, cx| {
                show_test_snapshot(ws, view());
                ws.terminals.install_fixture("other-pane", ready_pane());
                let presenter = ws.open_test_presenter("other", cx);
                (presenter, SurfaceKey::Presenter(ws.presented_tab("other").unwrap()))
            })
            .unwrap();
        cx.update_window(presenter, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
        main.update(cx, |ws, _, _| {
            assert!(
                ws.with_surface(key, |ws| ws.surface.painted_grids.contains_key("other-pane")) == Some(true),
                "the native presenter did not paint its pane"
            );
        })
        .unwrap();
    });
}

#[test]
fn pane_drop_uses_the_surface_tab_with_a_presenter_open() {
    with_test_workspace(module_path!(), "pane_drop_uses_the_surface_tab_with_a_presenter_open", |main, cx| {
        main.update(cx, |ws, _, cx| {
            show_test_snapshot(ws, view());
            ws.open_test_presenter("other", cx);
            let key = SurfaceKey::Presenter(ws.presented_tab("other").unwrap());
            assert_eq!(ws.snapshot().active_window_id(), Some("main"));
            assert_eq!(
                ws.with_surface(key, |ws| ws
                    .pane_drop_tab_in(ws.snapshot())
                    .and_then(|tab| tab.id())
                    .map(str::to_owned)),
                Some(Some("other".into()))
            );
            let mut peer = view();
            peer["revision"] = json!(2);
            peer["active_window_id"] = json!("other");
            assert!(ws.apply_view(peer));
            assert_eq!(ws.snapshot().active_window_id(), Some("other"));
            assert_eq!(ws.pane_drop_tab_in(ws.snapshot()).and_then(|tab| tab.id()), Some("main"));
        })
        .unwrap();
    });
}

#[test]
fn parked_output_does_not_invalidate_the_link_main_still_shows() {
    with_test_workspace(module_path!(), "parked_output_does_not_invalidate_the_link_main_still_shows", |main, cx| {
        let workspace = main
            .update(cx, |ws, _, cx| {
                show_test_snapshot(ws, view());
                ws.motion = Style::Off;
                let mut pane = ready_pane();
                pane.feed_local(b"\x1b]8;;https://example.invalid/link\x1b\\link\x1b]8;;\x1b\\\r\nsecond\r\nthird");
                ws.terminals.install_fixture("left", pane);
                cx.entity()
            })
            .unwrap();
        draw(main, cx);
        let stamp = workspace.read(cx).terminals.get("left").unwrap().frame_link_view().unwrap();
        let second = second_stage(&workspace, cx);
        let key = park(second, Scope::Tab("main".into()), cx);
        draw_second(second, cx);
        workspace.update(cx, |ws, _| {
            feed_test_terminal(ws, "left", b"\rupdated third row");
            assert!(
                stamp.is_current(ws.terminals.get("left").unwrap(), false, 0),
                "parked output invalidated the link Main still shows"
            );
            feed_test_terminal(ws, "left", b"\x1b[1;1Hchanged");
            assert!(
                !stamp.is_current(ws.terminals.get("left").unwrap(), false, 0),
                "changed link text is not a valid hit"
            );
        });
        retire(&workspace, key, cx);
    });
}

#[test]
fn parked_output_refreshes_while_main_holds_a_scroll_fraction() {
    with_test_workspace(module_path!(), "parked_output_refreshes_while_main_holds_a_scroll_fraction", |main, cx| {
        let workspace = main
            .update(cx, |ws, _, cx| {
                show_test_snapshot(ws, view());
                let mut tty = Terminal::new(Options { cols: 20, rows: 4, max_scrollback: 100 }).unwrap();
                tty.resize(20, 4, 8, 16).unwrap();
                let mut pane = Pane::for_terminal(tty).unwrap();
                pane.feed_local(b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8");
                ws.terminals.install_fixture("left", pane);
                cx.entity()
            })
            .unwrap();
        draw(main, cx);
        let second = second_stage(&workspace, cx);
        let key = park(second, Scope::Tab("main".into()), cx);
        workspace.update(cx, |ws, _| {
            ws.terminals.present("left").unwrap().smooth_scroll(0.5);
            feed_test_terminal(ws, "left", b"\x1b[2;1Hupdated");
            let term = ws.terminals.get("left").unwrap();
            assert_eq!(term.fraction_bits(), 0.5_f32.to_bits());
            assert!(term.frame.rows.iter().any(|row| row.spans.iter().any(|span| span.text.contains("updated"))));
        });
        draw_second(second, cx);
        retire(&workspace, key, cx);
    });
}

#[test]
fn quiet_parked_pane_takes_the_new_theme() {
    with_test_workspace(module_path!(), "quiet_parked_pane_takes_the_new_theme", |main, cx| {
        let workspace = main
            .update(cx, |ws, _, cx| {
                show_test_snapshot(ws, view());
                ws.terminals.install_fixture("other-pane", ready_pane());
                cx.entity()
            })
            .unwrap();
        let second = second_stage(&workspace, cx);
        let key = park(second, Scope::Tab("other".into()), cx);
        draw(main, cx);
        draw_second(second, cx);
        workspace.update(cx, |ws, cx| {
            let mut theme = ws.theme.clone();
            theme.bg = 0x123456;
            ws.set_theme(theme, cx);
        });
        draw(main, cx);
        draw_second(second, cx);
        assert_eq!(
            workspace.read(cx).terminals.get("other-pane").unwrap().frame.bg,
            0x123456,
            "the quiet parked frame kept its old colors"
        );
        retire(&workspace, key, cx);
    });
}

#[test]
fn kitty_animation_advances_in_a_parked_only_pane() {
    with_test_clipboard_workspace(module_path!(), "kitty_animation_advances_in_a_parked_only_pane", |main, app| {
        let (second, key, workspace, first) = app.update(|cx| {
            let workspace = main
                .update(cx, |ws, _, cx| {
                    show_test_snapshot(ws, view());
                    ws.motion = Style::Off;
                    let mut tty = Terminal::new(Options { cols: 20, rows: 4, max_scrollback: 0 }).unwrap();
                    tty.resize(20, 4, 8, 16).unwrap();
                    let mut pane = Pane::for_terminal(tty).unwrap();
                    pane.feed_local(
                        concat!(
                            "\x1b_Gf=32,s=1,v=1,a=T,i=1,c=1,r=1,C=1,q=2;/wAA/w==\x1b\\",
                            "\x1b_Ga=f,f=32,s=1,v=1,i=1,q=2,z=100;AAD//w==\x1b\\",
                            "\x1b_Ga=a,i=1,r=1,z=100,q=2\x1b\\\x1b_Ga=a,i=1,s=3,q=2\x1b\\"
                        )
                        .as_bytes(),
                    );
                    ws.terminals.install_fixture("other-pane", pane);
                    cx.entity()
                })
                .unwrap();
            let second = second_stage(&workspace, cx);
            let key = park(second, Scope::Tab("other".into()), cx);
            draw(main, cx);
            draw_second(second, cx);
            let first = workspace.update(cx, |ws, _| ws.with_surface(key, texture_id).unwrap());
            (second, key, workspace, first)
        });
        app.run_until_parked();
        std::thread::sleep(Duration::from_millis(120));
        app.advance_clock(Duration::from_millis(120));
        app.run_until_parked();
        app.update(|cx| {
            draw_second(second, cx);
            let latest = workspace.update(cx, |ws, _| ws.with_surface(key, texture_id).unwrap());
            assert_ne!(first, latest, "the parked-only image did not advance at its deadline");
            retire(&workspace, key, cx);
        });
    });
}

fn texture_id(ws: &mut Workspace) -> gpui_kit::ImageId {
    ws.surface.images["other-pane"].get(1).unwrap().id
}

#[test]
fn admitted_view_invalidates_the_retired_stage_key() {
    with_test_workspace(module_path!(), "admitted_view_invalidates_the_retired_stage_key", |main, cx| {
        let workspace = main
            .update(cx, |ws, _, cx| {
                show_test_snapshot(ws, view());
                cx.entity()
            })
            .unwrap();
        let second = second_stage(&workspace, cx);
        let key = park(second, Scope::Tab("other".into()), cx);
        draw_second(second, cx);
        workspace.update(cx, |ws, _| {
            let mut removed = view();
            removed["revision"] = json!(2);
            removed["windows"].as_array_mut().unwrap().pop();
            ws.on_view(removed);
            assert!(ws.presented_tab("other").is_none(), "the view did not retire the assignment");
            assert!(!ws.has_surface(key), "the retired assignment's key was still accepted");
            let mut restored = view();
            restored["revision"] = json!(3);
            ws.on_view(restored);
            assert!(ws.with_surface(key, |_| ()).is_none(), "a returning tab revived the old key");
        });
        draw_second(second, cx);
    });
}

#[test]
fn data_batches_repaint_only_the_window_that_owns_the_changed_panes() {
    use rex_core::stream::DataMsg;
    use std::collections::HashSet;

    with_test_clipboard_workspace(
        module_path!(),
        "data_batches_repaint_only_the_window_that_owns_the_changed_panes",
        |main, app| {
            let (workspace, key) = app.update(|cx| {
                main.update(cx, |ws, _, cx| {
                    ws.motion = Style::Off;
                    show_test_snapshot(ws, view());
                    for block in ["left", "right", "near", "far", "other-pane"] {
                        ws.terminals.install_fixture(block, ready_pane());
                        ws.terminals.install_test_follower(block);
                    }
                    ws.open_test_presenter("other", cx);
                    (cx.entity(), SurfaceKey::Presenter(ws.presented_tab("other").unwrap()))
                })
                .unwrap()
            });
            for (block, expected) in [("left", (true, false)), ("other-pane", (false, true))] {
                app.update(|cx| {
                    workspace.update(cx, |ws, cx| {
                        let follower = ws.terminals.repair_handle(block).unwrap();
                        let source = ws.terminals.test_follower(block);
                        let mut touched = HashSet::new();
                        for bytes in [b"first-".as_slice(), b"second"] {
                            touched.extend(ws.on_data(
                                source.data(DataMsg::Chunk { block: block.into(), bytes: bytes.to_vec() }),
                                std::convert::identity,
                            ));
                        }
                        assert_eq!(touched, HashSet::from([block.to_owned()]));
                        // The test compositor draws dirty windows when the update flushes.
                        ws.for_each_surface(|ws| ws.surface.painted.clear());
                        ws.finish_data_batch(&touched, cx);
                        assert!(follower.same(&ws.terminals.repair_handle(block).unwrap()));
                    })
                });
                app.update(|cx| {
                    let ws = workspace.read(cx);
                    assert_eq!(
                        (!ws.surface.painted.is_empty(), !ws.parked_surfaces[&key].painted.is_empty()),
                        expected,
                        "the batch must redraw only the window presenting its output"
                    );
                    let frame = &ws.terminals.get(block).unwrap().frame;
                    let text: String = frame.rows[0].spans.iter().map(|span| span.text.as_str()).collect();
                    assert_eq!(text.trim_end(), "first-second", "the follower output must be fed exactly once");
                });
            }
        },
    );
}

#[test]
fn native_presenter_disposal_releases_its_textures_and_entity() {
    with_test_clipboard_workspace(
        module_path!(),
        "native_presenter_disposal_releases_its_textures_and_entity",
        |main, app| {
            app.update(|cx| {
                main.update(cx, |ws, _, _| {
                    ws.motion = Style::Off;
                    show_test_snapshot(ws, view());
                    install_image(ws);
                })
                .unwrap();
                draw(main, cx);
            });
            for _ in 0..20 {
                let (weak, image) = app.update(|cx| {
                    let presenter =
                        main.update(cx, |ws, _, cx| ws.open_test_presenter_scope(layer_scope(), cx)).unwrap();
                    let weak = cx
                        .update_window(presenter, |root, window, cx| {
                            window.draw(cx).clear(cx);
                            root.downgrade()
                        })
                        .unwrap();
                    let image = main
                        .update(cx, |ws, _, _| {
                            let key = *ws.parked_surfaces.keys().next().unwrap();
                            assert_eq!(ws.parked_surfaces.len(), 1);
                            ws.with_surface(key, |ws| ws.surface.images["far"].get(1).unwrap().clone()).unwrap()
                        })
                        .unwrap();
                    cx.update_window(presenter, |_, window, _| {
                        assert!(window.has_image_atlas_entry(&image));
                        window.remove_window();
                    })
                    .unwrap();
                    (weak, std::sync::Arc::downgrade(&image))
                });
                app.run_until_parked();
                app.update(|cx| {
                    assert!(weak.upgrade().is_none(), "the native presenter entity survived close");
                    assert!(image.upgrade().is_none(), "the presenter texture survived close");
                    assert!(main.read(cx).unwrap().parked_surfaces.is_empty());
                    assert_eq!(cx.windows().len(), 1);
                });
            }
        },
    );
}
