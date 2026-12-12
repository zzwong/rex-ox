use std::time::Instant;

use gpui_kit::{Context, Pixels, Size, Window};

use super::{Workspace, terminal_streams::RESIZE_SETTLE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowResize {
    Debounced,
    Discrete,
    Leading,
}

#[derive(Clone, Copy, PartialEq)]
struct WindowSample {
    fullscreen: bool,
    maximized: bool,
    viewport: Size<Pixels>,
}

#[derive(Default)]
pub(super) struct WindowResizes {
    layout: Option<WindowSample>,
    last_change: Option<(Size<Pixels>, Instant)>,
    leading: bool,
    suppress_leading: bool,
}

impl WindowResizes {
    fn observe(&mut self, viewport: Size<Pixels>, now: Instant) -> bool {
        if let Some((previous, changed_at)) = self.last_change {
            if previous == viewport {
                return false;
            }
            // Several bounds changes can precede the first layout of a drag.
            self.leading |= now.duration_since(changed_at) >= RESIZE_SETTLE;
        }
        self.last_change = Some((viewport, now));
        true
    }

    fn sample(&mut self, current: WindowSample) -> WindowResize {
        let previous = self.layout.replace(current);
        let leading = self.leading && !self.suppress_leading;
        // A reversal can leave nothing new to offer on this repaint.
        self.leading = leading && previous == Some(current);
        self.suppress_leading = false;
        // Some backends report mode and geometry separately. Don't carry a
        // mode change over to a later layout that might be an ordinary drag.
        match previous {
            Some(old) if old.viewport == current.viewport => WindowResize::Debounced,
            Some(old) if old.fullscreen != current.fullscreen || old.maximized != current.maximized => {
                WindowResize::Discrete
            }
            Some(_) if leading => WindowResize::Leading,
            _ => WindowResize::Debounced,
        }
    }
}

impl Workspace {
    pub(super) fn suppress_leading_window_resize(&mut self, window: &Window) {
        // A bounds observer can cancel the gesture before the stage sees the new viewport.
        let resizes = &mut self.surface.window_resizes;
        if resizes.layout.is_some_and(|sample| sample.viewport != window.viewport_size()) {
            resizes.suppress_leading = true;
        }
    }

    pub(super) fn observe_window_viewport(&mut self, window: &Window, cx: &Context<Self>) {
        // A drag can reverse between layouts or stay within a single grid cell.
        if self.surface.window_resizes.observe(window.viewport_size(), cx.background_executor().now()) {
            self.cancel_stage_sizes();
        }
    }

    pub(crate) fn sample_window_resize(&mut self, window: &Window, cx: &Context<Self>) -> WindowResize {
        self.observe_window_viewport(window, cx);
        self.surface.window_resizes.sample(WindowSample {
            fullscreen: window.is_fullscreen(),
            maximized: window.is_maximized(),
            viewport: window.viewport_size(),
        })
    }

    /// Returns whether this pane should use confirmed geometry instead of the preview in this layout.
    pub(crate) fn want_confirmed_stage_size(
        &mut self,
        block: &str,
        (cols, rows): (u16, u16),
        cell: (u32, u32),
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.offers_stage_size(block) || !self.terminals.has_ready_sized_mirror(block) {
            return false;
        }
        self.want_size(block, cols, rows, cell, true, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        rc::Rc,
        time::{Duration, Instant},
    };

    use futures::StreamExt;
    use ghostty_vt::{Terminal, terminal::Options};
    use gpui_kit::{App, AppContext, Context, Window, WindowHandle, px, size};
    use rex_core::{control::Control, pane::Pane};
    use serde_json::{Value, json};
    use tokio_tungstenite::tungstenite::Message;

    use super::{WindowResize, WindowResizes, WindowSample, Workspace};
    use crate::{
        drag_resize::{Geometry, Target},
        header,
        motion::Style,
        settings::ToolbarLayout,
        split::{Placement, place_window},
        workspace::{
            Drag, ordered_queue,
            terminal_streams::RESIZE_SETTLE,
            tests::{
                TestPeer, drag_resize::request, install_test_mirror, open_test_workspace, test_control_peer,
                with_test_clipboard_workspace, with_test_workspace,
            },
        },
    };

    fn sample(now: Instant, fullscreen: bool, maximized: bool, width: f32, height: f32) -> (Instant, WindowSample) {
        (now, WindowSample { fullscreen, maximized, viewport: size(px(width), px(height)) })
    }

    fn layout(resizes: &mut WindowResizes, (now, current): (Instant, WindowSample)) -> WindowResize {
        resizes.observe(current.viewport, now);
        resizes.sample(current)
    }

    #[test]
    fn only_a_mode_change_with_new_geometry_in_the_same_layout_is_discrete() {
        use WindowResize::{Debounced, Discrete};

        let now = Instant::now();
        let mut resizes = WindowResizes::default();
        for (case, current, expect) in [
            ("first layout", sample(now, false, false, 1000., 640.), Debounced),
            ("repeat", sample(now, false, false, 1000., 640.), Debounced),
            ("enter fullscreen", sample(now + RESIZE_SETTLE, true, false, 1280., 800.), Discrete),
            ("repeat in fullscreen", sample(now + RESIZE_SETTLE, true, false, 1280., 800.), Debounced),
            ("leave fullscreen", sample(now + RESIZE_SETTLE, false, false, 1000., 640.), Discrete),
            ("maximize", sample(now + RESIZE_SETTLE, false, true, 1280., 768.), Discrete),
            ("restore", sample(now + RESIZE_SETTLE, false, false, 1000., 640.), Discrete),
            ("ordinary resize", sample(now + RESIZE_SETTLE, false, false, 1000., 660.), Debounced),
            ("mode alone", sample(now + RESIZE_SETTLE, true, false, 1000., 660.), Debounced),
            ("later geometry", sample(now + RESIZE_SETTLE, true, false, 1280., 800.), Debounced),
        ] {
            assert_eq!(layout(&mut resizes, current), expect, "{case}");
        }
    }

    #[test]
    fn only_the_first_viewport_change_after_quiet_leads() {
        use WindowResize::{Debounced, Leading};

        let start = Instant::now();
        let tick = Duration::from_millis(1);
        let mut resizes = WindowResizes::default();
        let mut resize = |width, elapsed| layout(&mut resizes, sample(start + elapsed, false, false, width, 640.));
        assert_eq!(resize(960., Duration::ZERO), Debounced);
        assert_eq!(resize(970., tick), Debounced);
        assert_eq!(resize(970., RESIZE_SETTLE), Debounced, "a repaint does not restart the quiet interval");
        assert_eq!(resize(980., RESIZE_SETTLE + tick), Leading);
        assert_eq!(resize(990., 2 * RESIZE_SETTLE), Debounced);
        assert_eq!(resize(1000., 2 * RESIZE_SETTLE + tick), Debounced, "trailing changes also reset the interval");
        assert_eq!(resize(1010., 3 * RESIZE_SETTLE + tick), Leading);
    }

    #[test]
    fn coalesced_bounds_changes_preserve_one_leading_layout() {
        let mut resizes = WindowResizes::default();
        let start = Instant::now();
        let tick = Duration::from_millis(1);
        let at = |elapsed, width| sample(start + elapsed, false, false, width, 640.);
        layout(&mut resizes, at(Duration::ZERO, 960.));
        resizes.observe(size(px(1120.), px(640.)), start + RESIZE_SETTLE);
        assert_eq!(layout(&mut resizes, at(RESIZE_SETTLE + tick, 1160.)), WindowResize::Leading);
        assert_eq!(layout(&mut resizes, at(RESIZE_SETTLE + tick, 1160.)), WindowResize::Debounced);
        resizes.observe(size(px(1120.), px(640.)), start + 2 * RESIZE_SETTLE);
        assert_eq!(layout(&mut resizes, at(2 * RESIZE_SETTLE, 1160.)), WindowResize::Debounced);
        assert_eq!(layout(&mut resizes, at(2 * RESIZE_SETTLE + tick, 1240.)), WindowResize::Debounced);

        let quiet = 3 * RESIZE_SETTLE + tick;
        resizes.observe(size(px(1120.), px(640.)), start + quiet);
        assert_eq!(layout(&mut resizes, at(quiet, 1240.)), WindowResize::Debounced);
        assert_eq!(layout(&mut resizes, at(quiet + tick, 1250.)), WindowResize::Leading);
        assert_eq!(layout(&mut resizes, at(quiet + 2 * tick, 1260.)), WindowResize::Debounced);
    }

    #[test]
    fn presenter_bounds_cancel_only_its_own_candidates() {
        use crate::workspace::{SurfaceKey, tests::show_test_snapshot};

        let name = "presenter_bounds_cancel_only_its_own_candidates";
        with_test_clipboard_workspace(module_path!(), name, |main, app| {
            app.update(|cx| {
                let presenter = main
                    .update(cx, |ws, _, cx| {
                        crate::workspace::tests::bootstrap_test_display(ws, "fixture", 1);
                        let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"one",
                            "windows":[{"window_id":"one", "layers":[]}, {"window_id":"two", "layers":[]}]});
                        show_test_snapshot(ws, view);
                        ws.open_test_presenter("two", cx)
                    })
                    .unwrap();
                cx.update_window(presenter, |_, window, cx| window.bounds_changed(cx)).unwrap();
                main.update(cx, |ws, _, cx| {
                    let key = SurfaceKey::Presenter(ws.presented_tab("two").unwrap());
                    let panes = [("main", SurfaceKey::Main), ("presenter", key)];
                    ws.terminals.set_size_presenters(panes.map(|(block, key)| (block, (key, None))).into());
                    for (block, key) in panes {
                        install_sized_mirror(ws, block, (22, 10), true);
                        ws.with_surface(key, |ws| ws.want_size(block, 40, 20, (8, 20), false, cx)).unwrap();
                    }
                })
                .unwrap();
                cx.update_window(presenter, |_, window, cx| window.bounds_changed(cx)).unwrap();
                assert_eq!(main.read(cx).unwrap().terminals.pending_grid("presenter"), Some((40, 20)));
                cx.update_window(presenter, |_, window, cx| {
                    window.resize(window.viewport_size() + size(px(1.), px(0.)));
                    window.bounds_changed(cx);
                })
                .unwrap();
                let ws = main.read(cx).unwrap();
                assert_eq!(ws.terminals.pending_grid("presenter"), None);
                assert_eq!(ws.terminals.pending_grid("main"), Some((40, 20)));
            });
        });
    }

    #[test]
    fn each_workspace_tracks_its_own_previous_layout() {
        with_test_workspace(module_path!(), "each_workspace_tracks_its_own_previous_layout", |left, cx| {
            let rt = left.read(cx).unwrap().rt.clone();
            let right = open_test_workspace(&rt, cx);
            let sample = |ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>| {
                ws.sample_window_resize(window, cx)
            };
            assert_eq!(left.update(cx, sample).unwrap(), WindowResize::Debounced);
            assert_eq!(right.update(cx, sample).unwrap(), WindowResize::Debounced);
            cx.update_window(right.into(), |_, window, cx| {
                let mut viewport = window.viewport_size();
                viewport.width += px(100.);
                window.toggle_fullscreen();
                window.resize(viewport);
                window.bounds_changed(cx);
            })
            .unwrap();
            assert_eq!(right.update(cx, sample).unwrap(), WindowResize::Discrete);
            assert_eq!(left.update(cx, sample).unwrap(), WindowResize::Debounced);
            assert_eq!(right.update(cx, sample).unwrap(), WindowResize::Debounced);
        });
    }

    fn ready_pane((cols, rows): (u16, u16)) -> Pane {
        Pane::for_terminal(Terminal::new(Options { cols, rows, max_scrollback: 0 }).unwrap()).unwrap()
    }

    fn install_sized_mirror(ws: &mut Workspace, block: &str, grid: (u16, u16), ready: bool) {
        let pane = if ready { ready_pane(grid) } else { Pane::new(0).unwrap() };
        ws.terminals.install_sized_fixture(block, pane, grid);
    }

    fn requested(ws: &Workspace, block: &str) -> Option<(u16, u16)> {
        ws.terminals.get(block).unwrap().requested_grid()
    }

    enum ResizeFixture {
        ConfirmedLayout(Value),
        ShownLayout(Value),
        TransportOnly(&'static [&'static str]),
    }

    impl ResizeFixture {
        fn install(self, ws: &mut Workspace, ctl: &Control) {
            // Size claims are leased to the connection that attached the pane.
            let bootstrap = ws.control_state.begin_bootstrap(ctl.connection());
            crate::workspace::tests::bootstrap_test_display(ws, "fixture", ctl.connection());
            let layout = match self {
                Self::ConfirmedLayout(view) | Self::ShownLayout(view) => Some(view),
                Self::TransportOnly(blocks) => {
                    ws.terminals
                        .set_size_presenters(blocks.iter().map(|&block| (block, (ws.surface.key, None))).collect());
                    None
                }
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
                                install_sized_mirror(ws, block, grid, true);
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
                        assert_eq!(
                            ws.terminals.pending_grid(block).is_some(),
                            block != "right",
                            "only drawn panes queue timers"
                        );
                        assert_eq!(requested(ws, block), Some(old));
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
                                assert_eq!(requested(ws, block), Some(grid), "{block} must use confirmed geometry");
                                assert_eq!(ws.terminals.pending_grid(block), None, "the old candidate must be cleared");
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
                        assert_eq!(requested(ws, block), Some(grid));
                        assert_eq!(
                            ws.terminals.pending_grid(block).is_some(),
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
                                install_sized_mirror(ws, block, (22, 10), true);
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
                                assert_eq!(requested(ws, block), Some(grid));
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
    fn ordinary_window_resize_leads_for_owned_panes_then_settles_the_burst() {
        let name = "ordinary_window_resize_leads_for_owned_panes_then_settles_the_burst";
        with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
            let manual = app.to_async();
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
            let blocks = ["owned", "shared"];
            let old = (22, 10);
            let tick = Duration::from_millis(1);
            let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w", "windows":[{
                "window_id":"w", "focused_block_id":"owned", "layers":[{
                    "layer_id":"base", "kind":"tiled", "layout":{"split":{
                        "direction":"horizontal", "ratio":0.5,
                        "before":{"block_id":"owned"}, "after":{"block_id":"shared"},
                    }},
                    "blocks":[
                        {"block_id":"owned", "flavor":"com.superlogical.terminal.shell", "owner":"fixture"},
                        {"block_id":"shared", "flavor":"com.superlogical.terminal.shell", "owner":"peer"},
                    ],
                }],
            }]});
            let resize = |cx: &mut App, width| {
                cx.update_window(workspace.into(), |_, window, cx| {
                    window.resize(size(px(width), px(600.)));
                    window.bounds_changed(cx);
                })
                .unwrap();
            };
            let draw = |cx: &mut App| {
                cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                workspace
                    .update(cx, |ws, window, _| {
                        let metrics = ws.surface.metrics.as_ref().unwrap();
                        let grids = blocks.map(|block| {
                            let rect = ws.surface.placement.bounds_of(block).unwrap();
                            metrics.grid_for(rect, ws.pane_inset(block, rect))
                        });
                        (grids, metrics.device_cell(window.scale_factor()))
                    })
                    .unwrap()
            };
            app.update(|cx| {
                resize(cx, 960.);
                workspace
                    .update(cx, |ws, _, _| {
                        ws.settings.toolbar_layout = ToolbarLayout::Above;
                        ws.settings.smooth_terminal_resizing = false;
                        ws.motion = Style::Off;
                        ResizeFixture::ShownLayout(view).install(ws, &ctl);
                        for block in blocks {
                            ws.terminals.install_test_follower(block);
                        }
                        // The fixture seeds the last size but doesn't send an initial request.
                        ws.pane_sizing.keep_peer_on_first_size("shared");
                    })
                    .unwrap();
                draw(cx);
                workspace
                    .update(cx, |ws, _, _| {
                        for block in blocks {
                            install_sized_mirror(ws, block, old, true);
                        }
                    })
                    .unwrap();
            });
            app.advance_clock(RESIZE_SETTLE);
            let (first, cell) = app.update(|cx| {
                resize(cx, 1120.);
                let (grids, cell) = draw(cx);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(requested(ws, "owned"), Some(grids[0]));
                assert_eq!(ws.terminals.pending_grid("owned"), None);
                assert_eq!(requested(ws, "shared"), Some(old));
                assert_eq!(ws.terminals.pending_grid("shared"), Some(grids[1]));
                (grids, cell)
            });
            let payload = |block, (cols, rows), (cell_w, cell_h)| {
                json!({"session_id": "fixture", "block_id": block, "method": "resize", "args": {
                    "columns": cols, "rows": rows, "cell_width_px": cell_w, "cell_height_px": cell_h,
                }})
            };
            rt.block_on(request(&mut peer, "block.method", payload("owned", first[0], cell)));

            app.advance_clock(tick);
            let (final_grids, cell) = app.update(|cx| {
                resize(cx, 1240.);
                let (grids, cell) = draw(cx);
                assert_ne!(grids, first);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(requested(ws, "owned"), Some(first[0]));
                assert_eq!(requested(ws, "shared"), Some(old));
                for (block, grid) in blocks.into_iter().zip(grids) {
                    assert_eq!(ws.terminals.pending_grid(block), Some(grid));
                }
                (grids, cell)
            });
            app.advance_clock(RESIZE_SETTLE - tick);
            manual.update(|cx| {
                resize(cx, 1241.);
                assert_eq!(draw(cx).0, final_grids, "the drag is still within the same cell");
            });
            app.advance_clock(tick);
            manual.update(|cx| {
                draw(cx);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(requested(ws, "owned"), Some(first[0]));
                assert_eq!(requested(ws, "shared"), Some(old));
            });
            app.advance_clock(RESIZE_SETTLE - tick);
            app.run_until_parked();
            manual.update(|cx| {
                // The wake can already have driven a layout. Another must not duplicate the requests.
                draw(cx);
                let ws = workspace.read(cx).unwrap();
                for (block, grid) in blocks.into_iter().zip(final_grids) {
                    assert_eq!(requested(ws, block), Some(grid));
                    assert_eq!(ws.terminals.pending_grid(block), None);
                }
            });
            rt.block_on(async {
                for (block, grid) in blocks.into_iter().zip(final_grids) {
                    request(&mut peer, "block.method", payload(block, grid, cell)).await;
                }
            });

            manual.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        let divider = ws.surface.placement.dividers[0].clone();
                        let capture = ws.geometry_capture(divider.target(), divider.bounds.center(), cx).unwrap();
                        ws.surface.drag = Some(Drag::Divider { divider, gap: ws.gap(), minimum: 0., capture });
                    })
                    .unwrap();
                resize(cx, 1360.);
                assert!(workspace.read(cx).unwrap().surface.drag.is_none(), "bounds callback cancels the drag");
                let (grids, _) = draw(cx);
                draw(cx);
                let ws = workspace.read(cx).unwrap();
                for ((block, pending), last) in blocks.into_iter().zip(grids).zip(final_grids) {
                    assert_eq!(requested(ws, block), Some(last), "do not lead on the frame that cancels a drag");
                    assert_eq!(ws.terminals.pending_grid(block), Some(pending));
                }
                resize(cx, 1240.);
                draw(cx);
                let ws = workspace.read(cx).unwrap();
                for block in blocks {
                    assert_eq!(ws.terminals.pending_grid(block), None, "return to the last requested grid");
                }
            });
            ctl.close();
            rt.block_on(expect_control_closed(&mut peer));
        });
    }

    #[test]
    fn viewport_reversals_between_layouts_restart_peer_sizing() {
        let name = "viewport_reversals_between_layouts_restart_peer_sizing";
        with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
            let manual = app.to_async();
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
            let view = json!({"session_id":"fixture", "revision":1, "active_window_id":"w", "windows":[{
                "window_id":"w", "focused_block_id":"pane", "layers":[{
                    "layer_id":"base", "kind":"tiled", "layout":{"block_id":"pane"},
                    "blocks":[{"block_id":"pane", "flavor":"com.superlogical.terminal.shell", "owner":"peer"}],
                }],
            }]});
            let resize = |cx: &mut App, width| {
                cx.update_window(workspace.into(), |_, window, cx| {
                    window.resize(size(px(width), px(600.)));
                    window.bounds_changed(cx);
                })
                .unwrap();
            };
            let draw = |cx: &mut App| {
                cx.update_window(workspace.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            };
            manual.update(|cx| {
                resize(cx, 960.);
                workspace
                    .update(cx, |ws, _, _| {
                        ws.settings.toolbar_layout = ToolbarLayout::Above;
                        ws.settings.smooth_terminal_resizing = false;
                        ws.motion = Style::Off;
                        ResizeFixture::ShownLayout(view).install(ws, &ctl);
                        ws.terminals.install_test_follower("pane");
                        ws.pane_sizing.keep_peer_on_first_size("pane");
                    })
                    .unwrap();
                draw(cx);
                workspace
                    .update(cx, |ws, _, _| {
                        // Keep the fixture grids independent of installed fonts.
                        let metrics = ws.surface.metrics.as_mut().unwrap();
                        metrics.cell_w = px(8.);
                        metrics.line_h = px(21.);
                        install_sized_mirror(ws, "pane", (115, 24), true);
                    })
                    .unwrap();
            });
            app.advance_clock(RESIZE_SETTLE);
            manual.update(|cx| {
                resize(cx, 1120.);
                draw(cx);
                assert_eq!(workspace.read(cx).unwrap().terminals.pending_grid("pane"), Some((135, 24)));
            });
            // Each draw at 30, 60 and 89 ms sees the same viewport as the previous draw.
            for delta in [30, 30, 29] {
                app.advance_clock(Duration::from_millis(delta));
                manual.update(|cx| {
                    resize(cx, 1160.);
                    resize(cx, 1120.);
                    draw(cx);
                });
            }
            app.advance_clock(Duration::from_millis(1));
            manual.update(|cx| {
                draw(cx);
                resize(cx, 1240.);
                draw(cx);
                assert_eq!(workspace.read(cx).unwrap().terminals.pending_grid("pane"), Some((150, 24)));
            });
            app.advance_clock(RESIZE_SETTLE);
            let (cell_w, cell_h) = manual.update(|cx| {
                draw(cx);
                workspace
                    .update(cx, |ws, window, _| ws.surface.metrics.as_ref().unwrap().device_cell(window.scale_factor()))
                    .unwrap()
            });
            rt.block_on(request(
                &mut peer,
                "block.method",
                json!({"session_id": "fixture", "block_id": "pane", "method": "resize", "args": {
                    "columns": 150, "rows": 24, "cell_width_px": cell_w, "cell_height_px": cell_h,
                }}),
            ));
            ctl.close();
            rt.block_on(expect_control_closed(&mut peer));
        });
    }

    #[test]
    fn changed_grid_restarts_debounce_and_only_a_layout_sends() {
        let name = "changed_grid_restarts_debounce_and_only_a_layout_sends";
        with_test_clipboard_workspace(module_path!(), name, |workspace, app| {
            let manual = app.to_async();
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
            let block = "pane";
            let old = (22, 10);
            let first = (40, 20);
            let final_grid = (41, 20);
            let cell = (8, 20);
            let final_cell = (10, 22);
            let offer = |(cols, rows), cell, cx: &mut App| {
                workspace.update(cx, |ws, _, cx| ws.want_size(block, cols, rows, cell, false, cx)).unwrap();
            };
            let woke = Rc::new(Cell::new(false));
            let _observer = manual.update(|cx| {
                let entity = workspace.update(cx, |_, _, cx| cx.entity()).unwrap();
                let woke = woke.clone();
                cx.observe(&entity, move |_, _| woke.set(true))
            });
            manual.update(|cx| {
                workspace
                    .update(cx, |ws, _, cx| {
                        ResizeFixture::TransportOnly(&["pane"]).install(ws, &ctl);
                        ws.want_size(block, first.0, first.1, cell, true, cx);
                        assert_eq!(ws.terminals.pending_grid(block), None, "no mirror to size");
                        install_sized_mirror(ws, block, old, true);
                        assert!(!ws.can_resize_immediately(block), "not the first request");
                    })
                    .unwrap();
                offer(first, cell, cx);
                offer(old, cell, cx);
                assert_eq!(
                    workspace.read(cx).unwrap().terminals.pending_grid(block),
                    None,
                    "the old request still fits"
                );
                offer(first, cell, cx);
            });
            let tick = Duration::from_millis(1);
            app.run_until_parked();
            app.advance_clock(RESIZE_SETTLE - tick);
            manual.update(|cx| offer(final_grid, final_cell, cx));
            app.run_until_parked();

            // Drain the first grid's wakes so they cannot satisfy the replacement assertion.
            app.advance_clock(tick);
            app.run_until_parked();
            woke.set(false);
            app.advance_clock(RESIZE_SETTLE - 2 * tick);
            app.run_until_parked();
            assert!(!woke.get(), "the replacement must not wake before its own deadline");
            manual.update(|cx| {
                offer(final_grid, final_cell, cx);
                assert_eq!(requested(workspace.read(cx).unwrap(), block), Some(old));
            });
            app.run_until_parked();
            assert!(!woke.get(), "a repeat offer must not wake the workspace");
            app.advance_clock(tick);
            app.run_until_parked();
            assert!(woke.get(), "the replacement timer must wake the workspace at its own deadline");
            manual.update(|cx| {
                assert_eq!(requested(workspace.read(cx).unwrap(), block), Some(old), "a timer may only notify");
            });
            rt.block_on(async {
                assert!(tokio::time::timeout(Duration::from_millis(50), peer.next()).await.is_err());
            });
            manual.update(|cx| {
                offer(final_grid, final_cell, cx);
                let ws = workspace.read(cx).unwrap();
                assert_eq!(requested(ws, block), Some(final_grid));
                assert_eq!(ws.terminals.pending_grid(block), None);
                offer(final_grid, final_cell, cx);
            });
            rt.block_on(request(
                &mut peer,
                "block.method",
                json!({"session_id": "fixture", "block_id": block, "method": "resize", "args": {
                    "columns": final_grid.0, "rows": final_grid.1,
                    "cell_width_px": final_cell.0, "cell_height_px": final_cell.1,
                }}),
            ));
            ctl.close();
            rt.block_on(expect_control_closed(&mut peer));
        });
    }

    #[test]
    fn zero_grid_clears_the_settling_candidate() {
        with_test_workspace(module_path!(), "zero_grid_clears_the_settling_candidate", |workspace, cx| {
            workspace
                .update(cx, |ws, _, cx| {
                    crate::workspace::tests::show_test_snapshot(
                        ws,
                        json!({"active_window_id": "w", "windows": [
                            {"window_id": "w", "layers": [{"kind":"tiled", "layout":{"block_id":"pane"}}]},
                        ]}),
                    );
                    install_sized_mirror(ws, "pane", (22, 10), true);
                    ws.want_size("pane", 40, 20, (8, 20), false, cx);
                    assert_eq!(ws.terminals.pending_grid("pane"), Some((40, 20)));
                    assert!(ws.want_confirmed_stage_size("pane", (40, 0), (8, 20), cx));
                    assert_eq!(ws.terminals.pending_grid("pane"), None);
                    ws.want_size("pane", 40, 20, (8, 20), false, cx);
                    assert_eq!(ws.terminals.pending_grid("pane"), Some((40, 20)));
                    assert_eq!(requested(ws, "pane"), Some((22, 10)));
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
                            install_sized_mirror(ws, "pane", old, true);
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
                    assert_eq!(requested(ws, "pane"), Some(old), "do not send an interpolated grid immediately");
                    ws.terminals.pending_grid("pane").unwrap()
                });
                let result = app.update(|cx| {
                    workspace.update(cx, |ws, _, _| ws.font_size.snap(target)).unwrap();
                    draw(cx);
                    workspace
                        .update(cx, |ws, window, _| {
                            assert!(!ws.font_moving);
                            assert_eq!(requested(ws, "pane"), Some(old));
                            let grid = ws.terminals.pending_grid("pane").unwrap();
                            assert_ne!(grid, intermediate);
                            let metrics = ws.surface.metrics.as_ref().unwrap();
                            assert_eq!(metrics.size, px(target));
                            let scale = window.scale_factor();
                            let cell = (
                                (metrics.cell_w.as_f32() * scale).round() as u32,
                                (metrics.line_h.as_f32() * scale).round() as u32,
                            );
                            (grid, cell)
                        })
                        .unwrap()
                });
                app.advance_clock(RESIZE_SETTLE);
                app.update(|cx| {
                    draw(cx);
                    assert_eq!(requested(workspace.read(cx).unwrap(), "pane"), Some(result.0));
                });
                let ((cols, rows), (cell_w, cell_h)) = result;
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
                            install_sized_mirror(ws, "pane", old, true);
                            ws.motion = Style::Snappy;
                        })
                        .unwrap();
                    enter_fullscreen(workspace, cx);
                    draw(cx);
                    let ws = workspace.read(cx).unwrap();
                    assert!(ws.sidebar_open && !ws.sidebar.settled());
                    assert_eq!(requested(ws, "pane"), Some(old), "do not send the intermediate grid");
                    ws.terminals.pending_grid("pane").unwrap()
                });
                let result = app.update(|cx| {
                    workspace.update(cx, |ws, _, _| ws.sidebar.snap(ws.sidebar.target())).unwrap();
                    draw(cx);
                    workspace
                        .update(cx, |ws, window, _| {
                            assert_eq!(requested(ws, "pane"), Some(old), "do not replay the fullscreen change");
                            let grid = ws.terminals.pending_grid("pane").unwrap();
                            assert_ne!(grid, intermediate);
                            let metrics = ws.surface.metrics.as_ref().unwrap();
                            let scale = window.scale_factor();
                            let cell = (
                                (metrics.cell_w.as_f32() * scale).round() as u32,
                                (metrics.line_h.as_f32() * scale).round() as u32,
                            );
                            (grid, cell)
                        })
                        .unwrap()
                });
                app.advance_clock(RESIZE_SETTLE);
                app.update(|cx| {
                    draw(cx);
                    assert_eq!(requested(workspace.read(cx).unwrap(), "pane"), Some(result.0));
                });
                let ((cols, rows), (cell_w, cell_h)) = result;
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
                    ResizeFixture::TransportOnly(&[
                        "left",
                        "top",
                        "bottom",
                        "unchanged",
                        "zero-cols",
                        "zero-rows",
                        "not-ready",
                        "unrequested",
                    ])
                    .install(ws, &ctl);
                    for (block, old, _) in changed {
                        install_sized_mirror(ws, block, old, true);
                        ws.want_size(block, old.0 - 1, old.1, cell, false, cx);
                        assert_eq!(ws.terminals.pending_grid(block), Some((old.0 - 1, old.1)));
                    }
                    for (block, old, _, ready) in skipped {
                        install_sized_mirror(ws, block, old, ready);
                    }
                    install_test_mirror(ws, "unrequested", ready_pane((42, 18)));
                    let now = cx.background_executor().now();
                    layout(&mut ws.surface.window_resizes, sample(now, true, false, 1280., 800.));
                    let resize = layout(&mut ws.surface.window_resizes, sample(now, false, false, 1000., 640.));
                    assert_eq!(resize, WindowResize::Discrete);
                    for (block, _, grid) in changed {
                        assert!(ws.want_confirmed_stage_size(block, grid, cell, cx));
                        assert_eq!(requested(ws, block), Some(grid));
                        assert_eq!(ws.terminals.pending_grid(block), None);
                    }
                    for (block, old, grid, ready) in skipped {
                        assert_eq!(ws.want_confirmed_stage_size(block, grid, cell, cx), ready);
                        assert_eq!(requested(ws, block), Some(old));
                    }
                    assert!(!ws.want_confirmed_stage_size("unrequested", (42, 15), cell, cx));
                    assert_eq!(requested(ws, "unrequested"), None);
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
                    let now = cx.background_executor().now();
                    let resize = layout(&mut ws.surface.window_resizes, sample(now, false, false, 1000., 640.));
                    assert_eq!(resize, WindowResize::Debounced);
                    for (block, _, (cols, rows)) in changed {
                        ws.want_size(block, cols, rows, cell, false, cx);
                        assert_eq!(ws.terminals.pending_grid(block), None);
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
                    let now = cx.background_executor().now();
                    let resize = layout(&mut ws.surface.window_resizes, sample(now, true, false, 1280., 800.));
                    assert_eq!(resize, WindowResize::Discrete);
                    for (block, grid, last) in changed {
                        assert!(ws.want_confirmed_stage_size(block, grid, cell, cx));
                        assert_eq!(requested(ws, block), Some(last));
                        assert_eq!(ws.terminals.pending_grid(block), None);
                    }
                })
                .unwrap();
        });
    }
}
