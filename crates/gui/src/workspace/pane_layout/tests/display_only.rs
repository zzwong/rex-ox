use super::*;
use crate::workspace::tests::feed_test_terminal;

#[test]
fn parked_draw_does_not_advance_main_font_motion_or_start_following_a_pane() {
    with_test_workspace(
        module_path!(),
        "parked_draw_does_not_advance_main_font_motion_or_start_following_a_pane",
        |main, cx| {
            let (workspace, _rt, _peer) = main
                .update(cx, |ws, _, cx| {
                    let (rt, peer) = install_test_terminal_peer(ws);
                    ws.motion = Style::Off;
                    show_test_snapshot(ws, view());
                    (cx.entity(), rt, peer)
                })
                .unwrap();
            let second = second_stage(&workspace, cx);
            let key = park(second, Scope::Tab("other".into()), cx);
            let old_font = workspace.update(cx, |ws, _| {
                let old = ws.font_size.value();
                ws.font_size.set(old + 2.0);
                old
            });
            draw_second(second, cx);
            let ws = workspace.read(cx);
            assert_eq!((ws.font_size.value(), ws.terminals.follows("other-pane")), (old_font, false));
            retire(&workspace, key, cx);
        },
    );
}

#[test]
fn parked_draw_reads_the_frame_prepared_by_terminal_output() {
    with_test_workspace(module_path!(), "parked_draw_reads_the_frame_prepared_by_terminal_output", |main, cx| {
        let workspace = main
            .update(cx, |ws, _, cx| {
                show_test_snapshot(ws, view());
                ws.terminals.install_fixture("other-pane", ready_pane());
                cx.entity()
            })
            .unwrap();
        let second = second_stage(&workspace, cx);
        let key = park(second, Scope::Tab("other".into()), cx);
        let frame_text = |ws: &Workspace| {
            ws.terminals
                .get("other-pane")
                .unwrap()
                .frame
                .rows
                .iter()
                .flat_map(|row| &row.spans)
                .map(|span| span.text.as_str())
                .collect::<String>()
        };
        workspace.update(cx, |ws, _| feed_test_terminal(ws, "other-pane", b"fixture"));
        let before = frame_text(workspace.read(cx));
        workspace.update(cx, |ws, _| ws.terminals.feed_fixture_locally("other-pane", b" later"));
        draw_second(second, cx);
        assert_eq!((before.as_str(), frame_text(workspace.read(cx)).as_str()), ("fixture", "fixture"));
        retire(&workspace, key, cx);
    });
}

#[test]
fn suspended_parked_resize_does_not_submit_pty_sizes_or_replace_main_candidates() {
    // Keep Main's candidates on the simulated clock while checking the parked surface.
    with_test_workspace_using(
        module_path!(),
        "suspended_parked_resize_does_not_submit_pty_sizes_or_replace_main_candidates",
        true,
        |main, cx| {
            let (workspace, rt, mut peer) = main
                .update(cx, |ws, _, cx| {
                    let (rt, peer) = install_test_terminal_peer(ws);
                    ws.motion = Style::Off;
                    show_test_snapshot(ws, view());
                    for block in ["left", "right", "near", "far", "other-pane"] {
                        ws.terminals.install_sized_fixture(block, ready_pane(), (20, 4));
                        ws.terminals.install_test_follower(block);
                    }
                    (cx.entity(), rt, peer)
                })
                .unwrap();
            draw(main, cx);
            let expected = workspace.read(cx).terminals.pending_size_candidates();
            assert_eq!(expected.len(), 4);
            let assert_quiet = |peer: &mut crate::workspace::tests::TestPeer| {
                rt.block_on(async {
                    let next = tokio::time::timeout(Duration::from_millis(80), peer.next()).await;
                    assert!(next.is_err(), "layout reached the wire: {next:?}");
                });
            };
            assert_quiet(&mut peer);

            let second = second_stage(&workspace, cx);
            let key = park(second, Scope::Tab("other".into()), cx);
            workspace.update(cx, |ws, _| {
                ws.presenters.on_connection_lost();
                ws.reconcile_size_presenters();
            });
            draw_second(second, cx);
            second
                .update(cx, |_, window, cx| {
                    window.resize(size(px(820.), px(520.)));
                    window.bounds_changed(cx);
                })
                .unwrap();
            draw_second(second, cx);
            let after_ordinary = workspace.read(cx).terminals.pending_size_candidates();
            second
                .update(cx, |_, window, cx| {
                    window.toggle_fullscreen();
                    window.resize(size(px(1280.), px(800.)));
                    window.bounds_changed(cx);
                    assert!(window.is_fullscreen());
                })
                .unwrap();
            draw_second(second, cx);
            assert_quiet(&mut peer);
            workspace.update(cx, |ws, _| {
                assert_eq!(after_ordinary, expected, "ordinary parked resize replaced Main's candidates");
                assert_eq!(
                    ws.terminals.pending_size_candidates(),
                    expected,
                    "discrete parked resize removed Main's candidates"
                );
                for block in expected.keys() {
                    assert_eq!(ws.terminals.get(block).unwrap().requested_grid(), Some((20, 4)));
                }
                let main_area = ws.surface.stage_area;
                ws.with_surface(key, |ws| {
                    assert_ne!(ws.surface.stage_area.size, main_area.size);
                    assert!(ws.surface.painted_grids.contains_key("other-pane"));
                })
                .unwrap();
            });
            retire(&workspace, key, cx);
        },
    );
}

#[test]
fn parked_scale_change_keeps_main_scroll_fraction_and_shine() {
    with_test_workspace(module_path!(), "parked_scale_change_keeps_main_scroll_fraction_and_shine", |main, cx| {
        let workspace = main
            .update(cx, |ws, _, cx| {
                show_test_snapshot(ws, view());
                ws.motion = Style::Off;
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
        let key = park(second, Scope::Tab("other".into()), cx);
        draw_second(second, cx);
        workspace.update(cx, |ws, _| {
            let mut t = ws.terminals.present("left").unwrap();
            t.smooth_scroll(0.5);
            assert_eq!(t.fraction_bits(), 0.5_f32.to_bits());
            ws.shine = Some(crate::workspace::Shine { block: "left".into(), rows: vec![], start: Instant::now() });
        });
        second.update(cx, |_, window, _| window.set_scale_factor(2.0)).unwrap();
        draw_second(second, cx);
        let ws = workspace.read(cx);
        assert_eq!(ws.terminals.get("left").unwrap().fraction_bits(), 0.5_f32.to_bits());
        assert_eq!(ws.shine.as_ref().map(|shine| shine.block.as_str()), Some("left"));
        // A parked paint must not expire Main's effect either.
        workspace.update(cx, |ws, _| ws.shine.as_mut().unwrap().start -= Duration::from_secs(1));
        draw_second(second, cx);
        assert!(workspace.read(cx).shine.is_some());
        retire(&workspace, key, cx);
    });
}

#[test]
fn parked_paint_neither_forgets_nor_observes_main_resize_episodes() {
    with_test_workspace(
        module_path!(),
        "parked_paint_neither_forgets_nor_observes_main_resize_episodes",
        |main, cx| {
            let workspace = main
                .update(cx, |ws, _, cx| {
                    ws.motion = Style::Off;
                    show_test_snapshot(ws, view());
                    ws.terminals.install_sized_fixture("left", ready_pane(), (20, 4));
                    cx.entity()
                })
                .unwrap();
            draw(main, cx);
            let second = second_stage(&workspace, cx);
            for scope in [Scope::Tab("other".into()), Scope::Tab("main".into())] {
                let key = park(second, scope, cx);
                let drawn = (30, 6);
                let mirror = (20, 4);
                let now = Instant::now();
                let deadline = workspace.update(cx, |ws, _| {
                    let mut t = ws.terminals.present("left").unwrap();
                    t.forget_resize_preview();
                    t.observe_drawn_grid(mirror, now);
                    t.observe_drawn_grid(drawn, now);
                    t.resize_preview.episode.deadline(now).unwrap()
                });
                draw_second(second, cx);
                let t = workspace.read(cx).terminals.get("left").unwrap();
                assert_eq!(t.resize_preview.episode.deadline(now), Some(deadline));
                retire(&workspace, key, cx);
            }
        },
    );
}
