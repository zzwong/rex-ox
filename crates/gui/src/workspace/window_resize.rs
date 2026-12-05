use gpui_kit::{Context, Pixels, Size, Window};

use super::Workspace;

pub(super) struct WindowSample {
    fullscreen: bool,
    maximized: bool,
    viewport: Size<Pixels>,
}

impl WindowSample {
    fn replace(self, previous: &mut Option<Self>) -> bool {
        // Some backends report mode and geometry separately. Don't carry a
        // mode change over to a later layout that might be an ordinary drag.
        let discrete = previous.as_ref().is_some_and(|old| {
            old.viewport != self.viewport && (old.fullscreen != self.fullscreen || old.maximized != self.maximized)
        });
        *previous = Some(self);
        discrete
    }
}

impl Workspace {
    pub(crate) fn sample_window_resize(&mut self, window: &Window) -> bool {
        WindowSample {
            fullscreen: window.is_fullscreen(),
            maximized: window.is_maximized(),
            viewport: window.viewport_size(),
        }
        .replace(&mut self.surface.window_resize_sample)
    }

    /// Returns whether this pane should use confirmed geometry instead of the preview in this layout.
    pub(crate) fn want_confirmed_stage_size(
        &mut self,
        block: &str,
        (cols, rows): (u16, u16),
        cell: (u32, u32),
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.terms.get(block).is_some_and(|t| t.pane.ready() && t.requested.is_some()) {
            return false;
        }
        self.want_size(block, cols, rows, cell, true, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use futures::StreamExt;
    use ghostty_vt::{Terminal, terminal::Options};
    use gpui_kit::{App, AppContext, WindowHandle, px, size};
    use rex_core::{control::Control, pane::Pane};
    use serde_json::{Value, json};
    use tokio_tungstenite::tungstenite::Message;

    use super::{WindowSample, Workspace};
    use crate::{
        drag_resize::{Geometry, Target},
        header,
        motion::Style,
        settings::ToolbarLayout,
        split::{Placement, place_window},
        term::Term,
        workspace::{
            ordered_queue,
            terminal_streams::RESIZE_SETTLE,
            tests::{
                TestPeer, drag_resize::request, open_test_workspace, test_control_peer, with_test_clipboard_workspace,
                with_test_workspace,
            },
        },
    };

    fn sample(fullscreen: bool, maximized: bool, width: f32, height: f32) -> WindowSample {
        WindowSample { fullscreen, maximized, viewport: size(px(width), px(height)) }
    }

    #[test]
    fn only_a_mode_change_with_new_geometry_in_the_same_layout_is_discrete() {
        let mut previous = None;
        for (case, current, expect) in [
            ("first layout", sample(false, false, 1000., 640.), false),
            ("repeat", sample(false, false, 1000., 640.), false),
            ("enter fullscreen", sample(true, false, 1280., 800.), true),
            ("repeat in fullscreen", sample(true, false, 1280., 800.), false),
            ("leave fullscreen", sample(false, false, 1000., 640.), true),
            ("maximize", sample(false, true, 1280., 768.), true),
            ("restore", sample(false, false, 1000., 640.), true),
            ("ordinary resize", sample(false, false, 1000., 660.), false),
            ("mode alone", sample(true, false, 1000., 660.), false),
            ("later geometry", sample(true, false, 1280., 800.), false),
        ] {
            assert_eq!(current.replace(&mut previous), expect, "{case}");
        }
    }

    #[test]
    fn each_workspace_tracks_its_own_previous_layout() {
        with_test_workspace(module_path!(), "each_workspace_tracks_its_own_previous_layout", |left, cx| {
            let rt = left.read(cx).unwrap().rt.clone();
            let right = open_test_workspace(&rt, cx);
            left.update(cx, |ws, window, _| assert!(!ws.sample_window_resize(window))).unwrap();
            right.update(cx, |ws, window, _| assert!(!ws.sample_window_resize(window))).unwrap();
            cx.update_window(right.into(), |_, window, cx| {
                let mut viewport = window.viewport_size();
                viewport.width += px(100.);
                window.toggle_fullscreen();
                window.resize(viewport);
                window.bounds_changed(cx);
            })
            .unwrap();
            right.update(cx, |ws, window, _| assert!(ws.sample_window_resize(window))).unwrap();
            left.update(cx, |ws, window, _| assert!(!ws.sample_window_resize(window))).unwrap();
            right.update(cx, |ws, window, _| assert!(!ws.sample_window_resize(window))).unwrap();
        });
    }

    fn terminal((cols, rows): (u16, u16), ready: bool) -> Term {
        let pane = if ready {
            Pane::for_terminal(Terminal::new(Options { cols, rows, max_scrollback: 0 }).unwrap()).unwrap()
        } else {
            Pane::new(0).unwrap()
        };
        let mut term = Term::new(pane);
        term.requested = Some((cols, rows));
        term
    }

    enum ResizeFixture {
        ConfirmedLayout(Value),
        ShownLayout(Value),
        TransportOnly,
    }

    impl ResizeFixture {
        fn install(self, ws: &mut Workspace, ctl: &Control) {
            // Size claims are leased to the connection that attached the pane.
            let bootstrap = ws.control_state.begin_bootstrap(ctl.connection());
            crate::workspace::tests::bootstrap_test_display(ws, "fixture", ctl.connection());
            let layout = match self {
                Self::ConfirmedLayout(view) | Self::ShownLayout(view) => Some(view),
                Self::TransportOnly => None,
            };
            // Seed the layout before opening the fixture handle so size requests are the only traffic.
            if let Some(view) = layout {
                crate::workspace::tests::mark_test_attached(ws);
                ws.on_view(view);
            }
            ws.control_state.install(bootstrap, ctl.clone());
        }
    }

    async fn expect_control_closed(peer: &mut TestPeer) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match peer.next().await.unwrap().unwrap() {
                    Message::Close(_) => break,
                    Message::Ping(_) | Message::Pong(_) => (),
                    other => panic!("unexpected resize request: {other:?}"),
                }
            }
        })
        .await
        .unwrap();
    }

    fn enter_fullscreen(workspace: WindowHandle<Workspace>, cx: &mut App) {
        cx.update_window(workspace.into(), |_, window, cx| {
            window.toggle_fullscreen();
            window.resize(size(px(1280.), px(800.)));
            window.bounds_changed(cx);
            assert!(window.is_fullscreen());
        })
        .unwrap();
    }

    #[test]
    fn discrete_layout_uses_confirmed_grid_with_pending_previews() {
        with_test_clipboard_workspace(
            module_path!(),
            "discrete_layout_uses_confirmed_grid_with_pending_previews",
            |workspace, app| {
                // Drive the draws before letting the scheduler run pending redraws.
                let manual = app.to_async();
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
                let (ordered, _pending) = ordered_queue::channel();
                let blocks = ["left", "right", "float"];
                let old = [(22, 10), (26, 14), (30, 18)];
                let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w", "windows":[{
                    "window_id":"w", "focused_block_id":"left", "layers":[
                        {"layer_id":"base", "kind":"tiled", "layout":{"split":{
                            "direction":"horizontal", "ratio":0.45,
                            "before":{"block_id":"left"}, "after":{"block_id":"right"},
                        }}},
                        {"layer_id":"card", "kind":"floating", "bounds":[0.1, 0.1, 0.4, 0.4],
                            "layout":{"block_id":"float"}},
                    ],
                }]});
                let draw = |cx: &mut App| {
                    cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                };
                manual.update(|cx| {
                    cx.update_window(workspace.into(), |_, window, cx| {
                        window.resize(size(px(960.), px(600.)));
                        window.bounds_changed(cx);
                    })
                    .unwrap();
                    workspace
                        .update(cx, |ws, _, _| {
                            ws.settings.toolbar_layout = ToolbarLayout::Above;
                            ws.settings.smooth_terminal_resizing = false;
                            ResizeFixture::ConfirmedLayout(view.clone()).install(ws, &ctl);
                            ws.ordered_tx = Some(ordered);
                            for block in blocks {
                                ws.terminals.install_test_follower(block);
                            }
                        })
                        .unwrap();
                    draw(cx);
                });
                manual.update(|cx| {
                    workspace
                        .update(cx, |ws, _, cx| {
                            for (block, grid) in blocks.into_iter().zip(old) {
                                ws.terms.insert(block.into(), terminal(grid, true));
                            }
                            let divider = &ws.surface.placement.dividers[0];
                            for (target, grab, geometry) in [
                                // A preview that collapses the right pane must not hide it from confirmed sizing.
                                (divider.target(), divider.bounds.center(), Geometry::Ratio(1.0)),
                                (
                                    Target::Layer("card".into()),
                                    ws.surface.placement.floats[0].bounds.center(),
                                    Geometry::BoundsFractions([0.1, 0.1, 0.6, 0.55]),
                                ),
                            ] {
                                let capture = ws.geometry_capture(target, grab, cx).unwrap();
                                assert!(ws.update_geometry_preview(&capture, Some(geometry), true));
                            }
                        })
                        .unwrap();
                    draw(cx);
                    let ws = workspace.read(cx).unwrap();
                    assert!(ws.surface.placement.bounds_of("right").is_none());
                    for (block, old) in blocks.into_iter().zip(old) {
                        assert_eq!(ws.settling.contains_key(block), block != "right", "only drawn panes queue timers");
                        assert_eq!(ws.terms[block].requested, Some(old));
                    }
                });
                let (grids, cell) = manual.update(|cx| {
                    enter_fullscreen(workspace, cx);
                    draw(cx);
                    workspace
                        .update(cx, |ws, window, _| {
                            let confirmed = place_window(&view["windows"][0], ws.surface.stage_area, ws.gap());
                            let metrics = ws.surface.metrics.as_ref().unwrap();
                            let grid_for = |placement: &Placement, block: &str| {
                                let rect = placement.bounds_of(block).unwrap();
                                metrics.grid_for(
                                    rect,
                                    header::pane_inset(placement, block, rect, ws.settings.pane_headers),
                                )
                            };
                            assert_eq!(ws.geometry_previews().len(), 2);
                            assert!(ws.surface.placement.bounds_of("right").is_none());
                            let grids = blocks.map(|block| {
                                let grid = grid_for(&confirmed, block);
                                assert!(grid.0 > 0 && grid.1 > 0);
                                if block != "right" {
                                    assert_ne!(
                                        grid,
                                        grid_for(&ws.surface.placement, block),
                                        "{block} still draws its preview"
                                    );
                                }
                                assert_eq!(
                                    ws.terms[block].requested,
                                    Some(grid),
                                    "{block} must use confirmed geometry"
                                );
                                assert!(!ws.settling.contains_key(block), "the old candidate must be cleared");
                                grid
                            });
                            let scale = window.scale_factor();
                            let cell = (
                                (metrics.cell_w.as_f32() * scale).round() as u32,
                                (metrics.line_h.as_f32() * scale).round() as u32,
                            );
                            (grids, cell)
                        })
                        .unwrap()
                });
                rt.block_on(async {
                    for (block, (cols, rows)) in blocks.into_iter().zip(grids) {
                        request(
                            &mut peer,
                            "block.method",
                            json!({
                                "session_id": "fixture", "block_id": block, "method": "resize",
                                "args": {"columns": cols, "rows": rows, "cell_width_px": cell.0, "cell_height_px": cell.1},
                            }),
                        )
                        .await;
                    }
                });

                manual.update(|cx| {
                    draw(cx);
                    // A slow runner can take longer than the debounce between layouts.
                    // Only the simulated clock should settle this preview.
                    std::thread::sleep(RESIZE_SETTLE);
                    draw(cx);
                    let ws = workspace.read(cx).unwrap();
                    for (block, grid) in blocks.into_iter().zip(grids) {
                        assert_eq!(ws.terms[block].requested, Some(grid));
                        assert_eq!(
                            ws.settling.contains_key(block),
                            block != "right",
                            "drawn previews still use the ordinary debounce"
                        );
                    }
                });
                ctl.close();
                rt.block_on(expect_control_closed(&mut peer));

                let woke = Rc::new(Cell::new(false));
                let _observer = manual.update(|cx| {
                    let entity = workspace.update(cx, |_, _, cx| cx.entity()).unwrap();
                    let woke = woke.clone();
                    cx.observe(&entity, move |_, _| woke.set(true))
                });
                app.advance_clock(RESIZE_SETTLE);
                app.run_until_parked();
                assert!(woke.get(), "the pending debounce timers must wake the workspace");
            },
        );
    }

    #[test]
    fn fullscreen_without_previews_sends_all_grids_before_the_clock_advances() {
        with_test_clipboard_workspace(
            module_path!(),
            "fullscreen_without_previews_sends_all_grids_before_the_clock_advances",
            |workspace, app| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
                let blocks = ["left", "right", "float"];
                let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w", "windows":[{
                    "window_id":"w", "focused_block_id":"left", "layers":[
                        {"layer_id":"base", "kind":"tiled", "layout":{"split":{
                            "direction":"horizontal", "ratio":0.45,
                            "before":{"block_id":"left"}, "after":{"block_id":"right"},
                        }}},
                        {"layer_id":"card", "kind":"floating", "bounds":[0.1, 0.1, 0.4, 0.4],
                            "layout":{"block_id":"float"}},
                    ],
                }]});
                let draw = |cx: &mut App| {
                    cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                };
                app.update(|cx| {
                    cx.update_window(workspace.into(), |_, window, cx| {
                        window.resize(size(px(960.), px(600.)));
                        window.bounds_changed(cx);
                    })
                    .unwrap();
                    workspace
                        .update(cx, |ws, _, _| {
                            ws.settings.toolbar_layout = ToolbarLayout::Above;
                            ws.settings.smooth_terminal_resizing = false;
                            ResizeFixture::ConfirmedLayout(view).install(ws, &ctl);
                            for block in blocks {
                                ws.terminals.install_test_follower(block);
                            }
                        })
                        .unwrap();
                    draw(cx);
                    workspace
                        .update(cx, |ws, _, _| {
                            assert!(ws.geometry_previews().is_empty());
                            for block in blocks {
                                ws.terms.insert(block.into(), terminal((22, 10), true));
                            }
                        })
                        .unwrap();
                    enter_fullscreen(workspace, cx);
                    draw(cx);
                });
                let (grids, cell) = app.update(|cx| {
                    workspace
                        .update(cx, |ws, window, _| {
                            assert!(ws.geometry_previews().is_empty());
                            let metrics = ws.surface.metrics.as_ref().unwrap();
                            let grids = blocks.map(|block| {
                                let rect = ws.surface.placement.bounds_of(block).unwrap();
                                let grid = metrics.grid_for(
                                    rect,
                                    header::pane_inset(&ws.surface.placement, block, rect, ws.settings.pane_headers),
                                );
                                assert_ne!(grid, (22, 10));
                                assert_eq!(ws.terms[block].requested, Some(grid));
                                grid
                            });
                            let scale = window.scale_factor();
                            (
                                grids,
                                (
                                    (metrics.cell_w.as_f32() * scale).round() as u32,
                                    (metrics.line_h.as_f32() * scale).round() as u32,
                                ),
                            )
                        })
                        .unwrap()
                });
                rt.block_on(async {
                    for (block, (cols, rows)) in blocks.into_iter().zip(grids) {
                        request(
                        &mut peer,
                        "block.method",
                        json!({
                            "session_id": "fixture", "block_id": block, "method": "resize",
                            "args": {"columns": cols, "rows": rows, "cell_width_px": cell.0, "cell_height_px": cell.1},
                        }),
                    )
                    .await;
                    }
                });
                ctl.close();
                rt.block_on(expect_control_closed(&mut peer));
            },
        );
    }

    #[test]
    fn zero_grid_clears_the_settling_candidate() {
        with_test_workspace(module_path!(), "zero_grid_clears_the_settling_candidate", |workspace, cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    ws.terms.insert("pane".into(), terminal((22, 10), true));
                    ws.want_size("pane", 40, 20, (8, 20), false, cx);
                    let now = cx.background_executor().now();
                    ws.settling.get_mut("pane").unwrap().1 = now - RESIZE_SETTLE;
                    assert!(ws.want_confirmed_stage_size("pane", (40, 0), (8, 20), cx));
                    assert!(!ws.settling.contains_key("pane"));
                    ws.want_size("pane", 40, 20, (8, 20), false, cx);
                    assert!(cx.background_executor().now().duration_since(ws.settling["pane"].1) < RESIZE_SETTLE);
                    assert_eq!(ws.terms["pane"].requested, Some((22, 10)));
                })
                .unwrap();
        });
    }

    #[test]
    fn discrete_layout_during_font_animation_uses_the_ordinary_debounce() {
        with_test_clipboard_workspace(
            module_path!(),
            "discrete_layout_during_font_animation_uses_the_ordinary_debounce",
            |workspace, app| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
                let old = (22, 10);
                let target = 32.0;
                let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w", "windows":[{
                    "window_id":"w", "focused_block_id":"pane", "layers":[
                        {"layer_id":"base", "kind":"tiled", "layout":{"block_id":"pane"}},
                    ],
                }]});
                let draw = |cx: &mut App| {
                    cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                };
                app.update(|cx| {
                    cx.update_window(workspace.into(), |_, window, cx| {
                        window.resize(size(px(960.), px(600.)));
                        window.bounds_changed(cx);
                    })
                    .unwrap();
                    workspace
                        .update(cx, |ws, _, _| {
                            ws.settings.toolbar_layout = ToolbarLayout::Above;
                            ws.settings.smooth_terminal_resizing = false;
                            ResizeFixture::ShownLayout(view).install(ws, &ctl);
                            ws.terminals.install_test_follower("pane");
                        })
                        .unwrap();
                    draw(cx);
                });
                let intermediate = app.update(|cx| {
                    workspace
                        .update(cx, |ws, _, _| {
                            ws.terms.insert("pane".into(), terminal(old, true));
                            ws.motion = Style::Snappy;
                            ws.font_size.snap(16.0);
                            ws.font_size.set(target);
                        })
                        .unwrap();
                    enter_fullscreen(workspace, cx);
                    draw(cx);
                    let ws = workspace.read(cx).unwrap();
                    assert!(ws.font_moving);
                    assert_ne!(ws.surface.metrics.as_ref().unwrap().size, px(target));
                    assert_eq!(ws.terms["pane"].requested, Some(old), "do not send an interpolated grid immediately");
                    ws.settling["pane"].0
                });
                let ((cols, rows), (cell_w, cell_h)) = app.update(|cx| {
                    workspace.update(cx, |ws, _, _| ws.font_size.snap(target)).unwrap();
                    draw(cx);
                    let result = workspace
                        .update(cx, |ws, window, cx| {
                            assert!(!ws.font_moving);
                            assert_eq!(ws.terms["pane"].requested, Some(old));
                            let (grid, since) = ws.settling.get_mut("pane").unwrap();
                            assert_ne!(*grid, intermediate);
                            *since = cx.background_executor().now() - RESIZE_SETTLE;
                            let metrics = ws.surface.metrics.as_ref().unwrap();
                            assert_eq!(metrics.size, px(target));
                            let scale = window.scale_factor();
                            let cell = (
                                (metrics.cell_w.as_f32() * scale).round() as u32,
                                (metrics.line_h.as_f32() * scale).round() as u32,
                            );
                            (*grid, cell)
                        })
                        .unwrap();
                    draw(cx);
                    assert_eq!(workspace.read(cx).unwrap().terms["pane"].requested, Some(result.0));
                    result
                });
                rt.block_on(request(
                    &mut peer,
                    "block.method",
                    json!({
                        "session_id": "fixture", "block_id": "pane", "method": "resize",
                        "args": {"columns": cols, "rows": rows, "cell_width_px": cell_w, "cell_height_px": cell_h},
                    }),
                ));
                ctl.close();
                rt.block_on(expect_control_closed(&mut peer));
            },
        );
    }

    #[test]
    fn fullscreen_crossing_the_sidebar_threshold_waits_for_the_final_grid() {
        with_test_clipboard_workspace(
            module_path!(),
            "fullscreen_crossing_the_sidebar_threshold_waits_for_the_final_grid",
            |workspace, app| {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
                let old = (22, 10);
                let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w", "windows":[{
                    "window_id":"w", "focused_block_id":"pane", "layers":[
                        {"layer_id":"base", "kind":"tiled", "layout":{"block_id":"pane"}},
                    ],
                }]});
                let draw = |cx: &mut App| {
                    cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                };
                app.update(|cx| {
                    cx.update_window(workspace.into(), |_, window, cx| {
                        window.resize(size(px(560.), px(600.)));
                        window.bounds_changed(cx);
                    })
                    .unwrap();
                    workspace
                        .update(cx, |ws, _, _| {
                            ws.settings.toolbar_layout = ToolbarLayout::Left;
                            ws.settings.smooth_terminal_resizing = false;
                            ResizeFixture::ShownLayout(view).install(ws, &ctl);
                            ws.terminals.install_test_follower("pane");
                        })
                        .unwrap();
                    draw(cx);
                    let ws = workspace.read(cx).unwrap();
                    assert!(!ws.sidebar_open);
                    assert_eq!(ws.sidebar.value(), 0.0);
                });
                let intermediate = app.update(|cx| {
                    workspace
                        .update(cx, |ws, _, _| {
                            ws.terms.insert("pane".into(), terminal(old, true));
                            ws.motion = Style::Snappy;
                        })
                        .unwrap();
                    enter_fullscreen(workspace, cx);
                    draw(cx);
                    let ws = workspace.read(cx).unwrap();
                    assert!(ws.sidebar_open && !ws.sidebar.settled());
                    assert_eq!(ws.terms["pane"].requested, Some(old), "do not send the intermediate grid");
                    ws.settling["pane"].0
                });
                let ((cols, rows), (cell_w, cell_h)) = app.update(|cx| {
                    workspace.update(cx, |ws, _, _| ws.sidebar.snap(ws.sidebar.target())).unwrap();
                    draw(cx);
                    let result = workspace
                        .update(cx, |ws, window, cx| {
                            assert_eq!(ws.terms["pane"].requested, Some(old), "do not replay the fullscreen change");
                            let (grid, since) = ws.settling.get_mut("pane").unwrap();
                            assert_ne!(*grid, intermediate);
                            *since = cx.background_executor().now() - RESIZE_SETTLE;
                            let metrics = ws.surface.metrics.as_ref().unwrap();
                            let scale = window.scale_factor();
                            let cell = (
                                (metrics.cell_w.as_f32() * scale).round() as u32,
                                (metrics.line_h.as_f32() * scale).round() as u32,
                            );
                            (*grid, cell)
                        })
                        .unwrap();
                    draw(cx);
                    assert_eq!(workspace.read(cx).unwrap().terms["pane"].requested, Some(result.0));
                    result
                });
                rt.block_on(request(
                    &mut peer,
                    "block.method",
                    json!({
                        "session_id": "fixture", "block_id": "pane", "method": "resize",
                        "args": {"columns": cols, "rows": rows, "cell_width_px": cell_w, "cell_height_px": cell_h},
                    }),
                ));
                ctl.close();
                rt.block_on(expect_control_closed(&mut peer));
            },
        );
    }

    #[test]
    fn discrete_layout_submits_each_changed_ready_pane_once() {
        with_test_workspace(module_path!(), "discrete_layout_submits_each_changed_ready_pane_once", |workspace, cx| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, mut events, mut peer) = rt.block_on(test_control_peer());
            let changed = [("left", (70, 35), (55, 28)), ("top", (62, 17), (48, 12)), ("bottom", (62, 16), (48, 11))];
            let skipped = [
                ("unchanged", (42, 18), (42, 18), true),
                ("zero-cols", (42, 18), (0, 18), true),
                ("zero-rows", (42, 18), (42, 0), true),
                ("not-ready", (42, 18), (42, 15), false),
            ];
            let cell = (8, 20);
            workspace
                .update(cx, |ws, _, cx| {
                    ResizeFixture::TransportOnly.install(ws, &ctl);
                    for (block, old, _) in changed {
                        ws.terms.insert(block.into(), terminal(old, true));
                        ws.want_size(block, old.0 - 1, old.1, cell, false, cx);
                        assert!(ws.settling.contains_key(block));
                    }
                    for (block, old, _, ready) in skipped {
                        ws.terms.insert(block.into(), terminal(old, ready));
                    }
                    let mut unrequested = terminal((42, 18), true);
                    unrequested.requested = None;
                    ws.terms.insert("unrequested".into(), unrequested);
                    ws.surface.window_resize_sample = Some(sample(true, false, 1280., 800.));
                    let discrete = sample(false, false, 1000., 640.).replace(&mut ws.surface.window_resize_sample);
                    assert!(discrete);
                    for (block, _, grid) in changed {
                        assert!(ws.want_confirmed_stage_size(block, grid, cell, cx));
                        assert_eq!(ws.terms[block].requested, Some(grid));
                        assert!(!ws.settling.contains_key(block));
                    }
                    for (block, old, grid, ready) in skipped {
                        assert_eq!(ws.want_confirmed_stage_size(block, grid, cell, cx), ready);
                        assert_eq!(ws.terms[block].requested, Some(old));
                    }
                    assert!(!ws.want_confirmed_stage_size("unrequested", (42, 15), cell, cx));
                    assert_eq!(ws.terms["unrequested"].requested, None);
                })
                .unwrap();
            rt.block_on(async {
                for (block, _, (cols, rows)) in changed {
                    request(
                        &mut peer,
                        "block.method",
                        json!({
                            "session_id": "fixture", "block_id": block, "method": "resize",
                            "args": {"columns": cols, "rows": rows, "cell_width_px": cell.0, "cell_height_px": cell.1},
                        }),
                    )
                    .await;
                }
            });

            std::thread::sleep(RESIZE_SETTLE);
            workspace
                .update(cx, |ws, _, cx| {
                    // A pending debounce timer only causes another layout.
                    let discrete = sample(false, false, 1000., 640.).replace(&mut ws.surface.window_resize_sample);
                    assert!(!discrete);
                    for (block, _, (cols, rows)) in changed {
                        ws.want_size(block, cols, rows, cell, false, cx);
                        assert!(!ws.settling.contains_key(block));
                    }
                })
                .unwrap();

            ctl.close();
            rt.block_on(async {
                // Close queues after any requests this test might have submitted.
                expect_control_closed(&mut peer).await;
                assert!(tokio::time::timeout(Duration::from_secs(5), events.recv()).await.unwrap().is_none());
            });
            assert!(!ctl.is_up());
            workspace
                .update(cx, |ws, _, cx| {
                    let discrete = sample(true, false, 1280., 800.).replace(&mut ws.surface.window_resize_sample);
                    assert!(discrete);
                    for (block, grid, requested) in changed {
                        assert!(ws.want_confirmed_stage_size(block, grid, cell, cx));
                        assert_eq!(ws.terms[block].requested, Some(requested));
                        assert!(!ws.settling.contains_key(block));
                    }
                })
                .unwrap();
        });
    }
}
