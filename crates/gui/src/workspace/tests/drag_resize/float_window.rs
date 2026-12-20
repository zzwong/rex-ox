use std::collections::HashSet;

use gpui_kit::{AnyWindowHandle, Decorations, Keystroke, Tiling, size};

use super::*;
use crate::{
    chrome::visible_frame,
    term::TerminalSize,
    workspace::{
        SurfaceKey,
        terminal_streams::RESIZE_SETTLE,
        tests::{
            bootstrap_test_control_as, bootstrap_test_display, mark_test_attached, replace_test_terminal_stream,
            script_question_keys::dispatch_key, test_terminal_snapshot, with_test_native_input_workspace,
        },
    },
};

const START: [f64; 4] = [0.23, 0.23, 0.46, 0.48];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DropCase {
    Inside,
    Left,
    Right,
    Top,
    Bottom,
    Return,
    Shadow,
    JustInside,
    Escape,
    Deactivate,
    FrameChange,
    PeerSwap,
    ChangedBounds,
    Denied,
    Failed,
    SplitOrdered,
    TabPresenter,
}

fn view(case: DropCase) -> Value {
    let split = matches!(case, DropCase::SplitOrdered | DropCase::TabPresenter);
    let layout = if split {
        json!({"split":{"direction":"horizontal","ratio":0.5,"before":{"block_id":"card-pane"},
                        "after":{"block_id":"second-pane"}}})
    } else {
        json!({"block_id":"card-pane"})
    };
    let mut blocks = vec![
        json!({"block_id":"card-pane", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"], "owner":"fixture"}),
    ];
    if split {
        blocks.push(json!({"block_id":"second-pane", "flavor":"com.superlogical.terminal.shell", "ui":["terminal"]}));
    }
    json!({"session_id":SESSION, "revision":2, "active_window_id":"w", "windows":[{
        "window_id":"w", "focused_block_id":if split { "card-pane" } else { "base-pane" }, "layers":[
            {"layer_id":"base", "kind":"tiled", "layout":{"block_id":"base-pane"}},
            {"layer_id":"card", "kind":"floating", "bounds":START,
             "blocks":blocks, "layout":layout}
        ]}, {"window_id":"other", "focused_block_id":"peer-pane", "layers":[
            {"layer_id":"peer-tile", "kind":"tiled", "layout":{"block_id":"peer-pane"}}
        ]}
    ]})
}

fn dispatch(handle: AnyWindowHandle, cx: &mut App, events: impl IntoIterator<Item = PlatformInput>) {
    cx.update_window(handle, |_, window, cx| {
        for event in events {
            window.dispatch_event(event, cx);
        }
    })
    .unwrap();
}

fn check_drop(name: &str, case: DropCase) {
    use DropCase::*;
    with_test_native_input_workspace(module_path!(), name, move |owner, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        let (tx, mut rx) = ordered_queue::channel();
        let (scope, handle) = app.cx.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    ws.surface.focus.focus(window, cx);
                    mark_test_attached(ws);
                    ws.rt = rt.handle().clone();
                    let connection = ctl.connection();
                    bootstrap_test_control_as(ws, CONTROL_ID, ctl.clone(), connection);
                    ws.ordered_tx = Some(tx);
                    bootstrap_test_display(ws, SESSION, connection);
                    ws.on_view(view(case));
                    let surface = match case {
                        SplitOrdered => {
                            ws.open_test_presenter("other", cx);
                            window.activate_window();
                            (SurfaceKey::Main, owner.into())
                        }
                        TabPresenter => {
                            let handle = ws.open_test_presenter("w", cx);
                            (SurfaceKey::Presenter(ws.presented_tab("w").unwrap()), handle)
                        }
                        _ => (SurfaceKey::Main, owner.into()),
                    };
                    ws.probe_presenter_open(case == Failed);
                    surface
                })
                .unwrap()
        });
        if case == TabPresenter {
            app.simulate_window_resize(handle, size(px(860.), px(660.)));
        }
        if matches!(case, Shadow | JustInside) {
            app.simulate_window_decorations_change(handle, Decorations::Client { tiling: Tiling::default() });
        }
        let (windows, initial, area, grab, drop, away) = app.cx.update(|cx| {
            let (visible, viewport) = cx
                .update_window(handle, |_, window, cx| {
                    window.activate_window();
                    window.draw(cx).clear(cx);
                    (visible_frame(window), window.viewport_size())
                })
                .unwrap();
            let ws = owner.read(cx).unwrap();
            if !matches!(case, SplitOrdered | TabPresenter) {
                assert!(ws.pane_window_scope(Some("card-pane")).is_ok());
            }
            let stage = ws.surface_for(scope).unwrap();
            let initial = stage.placement.float_of("card-pane").unwrap().bounds;
            let grab = match case {
                SplitOrdered | TabPresenter => {
                    point(stage.placement.bounds_of("second-pane").unwrap().left() + px(20.), initial.top() + px(12.))
                }
                _ => initial.origin + point(px(40.), px(12.)),
            };
            let inside = grab + point(px(58.), px(30.));
            let away = match case {
                Left => point(visible.left() - px(2.), grab.y),
                Top => point(grab.x, visible.top() - px(2.)),
                Bottom => point(grab.x, visible.bottom() + px(2.)),
                Inside | SplitOrdered | TabPresenter => inside,
                JustInside => point(visible.right() - px(2.), grab.y),
                _ => point(visible.right() + px(2.), grab.y),
            };
            if matches!(case, Shadow | JustInside) {
                assert!(visible.right() + px(2.) < viewport.width, "fixture must have a client shadow");
            }
            let drop = if matches!(case, Return | PeerSwap) { inside } else { away };
            (cx.windows().len(), initial, stage.stage_area, grab, drop, away)
        });
        if matches!(case, Left | Right | Top | Bottom | Shadow | Failed | ChangedBounds) {
            let baseline = app.cx.update(|cx| offer_source_size(owner, cx));
            rt.block_on(expect_source_size(&mut peer, baseline));
        }
        app.cx.update(|cx| {
            dispatch(handle, cx, [down(grab), motion(away, Some(MouseButton::Left))]);
            cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            let ws = owner.read(cx).unwrap();
            assert_ne!(ws.surface_for(scope).unwrap().placement.float_of("card-pane").unwrap().bounds, initial);
            if case == TabPresenter {
                check_focus(rx.try_recv().expect("presenter must focus on press"), "second-pane");
            } else {
                assert!(ws.pending_pane_focus().is_none(), "main-window focus must wait for an inside release");
            }
            assert!(rx.try_recv().is_err(), "a held header must not write bounds or defer another focus");
        });
        if case == FrameChange {
            app.simulate_window_resize(handle, area.size + size(px(45.), px(45.)));
        } else if case == Deactivate {
            app.deactivate_window();
        }
        app.cx.update(|cx| match case {
            Return => dispatch(handle, cx, [motion(drop, Some(MouseButton::Left))]),
            Escape => dispatch_key(owner, cx, Keystroke::parse("escape").unwrap()),
            Denied | PeerSwap | ChangedBounds => {
                let mut next = view(case);
                next["revision"] = json!(3);
                if case == Denied {
                    next["windows"][0]["layers"][1]["blocks"][0]["flavor"] = json!("com.example.fixture");
                } else if case == ChangedBounds {
                    next["windows"][0]["layers"][1]["bounds"][2] = json!(0.37);
                } else {
                    next["windows"][0]["layers"][1]["layout"]["block_id"] = json!("peer-pane");
                    next["windows"][0]["layers"][1]["blocks"][0]["block_id"] = json!("peer-pane");
                    next["windows"][1]["layers"][0]["layout"]["block_id"] = json!("card-pane");
                    next["windows"][1]["focused_block_id"] = json!("card-pane");
                }
                owner.update(cx, |ws, _, _| assert!(ws.apply_view(next))).unwrap();
            }
            _ => {}
        });
        let opens = matches!(case, Left | Right | Top | Bottom | Shadow);
        let moves = matches!(case, Inside | Return | JustInside | SplitOrdered | TabPresenter);
        let fractions = [
            (START[0] + f64::from((drop.x - grab.x).as_f32()) / f64::from(area.size.width.as_f32()))
                .min(1.0 - START[2]),
            START[1] + f64::from((drop.y - grab.y).as_f32()) / f64::from(area.size.height.as_f32()),
            START[2],
            START[3],
        ];
        let payload = json!({"session_id":SESSION, "layer_id":"card", "bounds":fractions});
        app.cx.update(|cx| {
            if matches!(case, Escape | Deactivate | PeerSwap) {
                assert!(owner.read(cx).unwrap().surface.drag.is_none(), "cancel left a live gesture");
            }
            dispatch(handle, cx, [up(drop), up(drop)]);
            draw(owner, cx);
            let ws = owner.read(cx).unwrap();
            assert!(ws.surface_for(scope).unwrap().drag.is_none());
            assert_eq!(ws.main_tab_id(), Some("w"));
            assert_eq!(ws.lent_pane_presenter("card-pane").is_some(), opens);
            assert_eq!(ws.presenter_open_attempts(), usize::from(opens || case == Failed));
            assert_eq!(cx.windows().len(), windows + usize::from(opens));
            if moves && case != SplitOrdered {
                let Ordered::DragResize(update) = rx.try_recv().unwrap() else { panic!("expected one resize") };
                assert_eq!(update.window, "w");
                assert_eq!(update.request(), ("session.resize_layer", payload.clone()));
            }
            if !moves && !opens && !matches!(case, FrameChange | PeerSwap | ChangedBounds) {
                assert_eq!(ws.painted_bounds("card-pane"), Some(initial));
            }
            let toast = ws.toast.as_ref().map(|notice| notice.text.as_ref());
            match case {
                Denied => assert_eq!(toast, Some("Not a terminal pane")),
                ChangedBounds => assert_eq!(toast, Some("Wait for the floating pane to settle")),
                Failed => assert_eq!(toast, Some("Couldn’t open a window for this pane.")),
                _ => assert_eq!(toast, None),
            }
        });
        if case == Shadow {
            let presenter = app.cx.update(|cx| other_window(owner, cx));
            app.simulate_window_decorations_change(presenter, Decorations::Client { tiling: Tiling::default() });
            app.cx.update(|cx| draw_presenter(presenter, cx));
            app.run_until_parked();
            app.cx.background_executor.advance_clock(crate::workspace::terminal_streams::RESIZE_SETTLE);
            app.cx.update(|cx| {
                draw_presenter(presenter, cx);
                let ws = owner.read(cx).unwrap();
                assert!(ws.lent_pane_presenter("card-pane").is_some());
                assert_eq!(cx.windows().len(), windows + 1);
                assert_eq!(ws.presenter_open_attempts(), 1);
            });
            rt.block_on(expect_no_requests(&mut peer));
        }
        if case == SplitOrdered {
            rt.block_on(async {
                let (replies, _results) = mpsc::unbounded_channel();
                let attachments = Attachments::new(ctl.clone(), ctl.connection(), SESSION.into());
                let worker = tokio::spawn(run_ordered(rx, ctl.clone(), attachments, replies, CONTROL_ID));
                let id =
                    request(&mut peer, "session.focus_block", json!({"session_id":SESSION,"block_id":"second-pane"}))
                        .await;
                reply(&mut peer, id, json!({"revision":3})).await;
                // The resize response is deliberately held; the press target must already have been sent.
                let resize = loop {
                    let next = next_request(&mut peer).await;
                    if next["method"] != "data.connect" {
                        break next;
                    }
                    reply(&mut peer, next["id"].clone(), json!({})).await;
                };
                assert_eq!(resize["method"], "session.resize_layer");
                assert_eq!(resize["payload"], payload);
                reply(&mut peer, resize["id"].clone(), json!({"revision":4})).await;
                worker.abort();
            });
        } else {
            assert!(rx.try_recv().is_err(), "unexpected or duplicate bounds or focus request");
            if moves && case != TabPresenter {
                rt.block_on(async {
                    let id =
                        request(&mut peer, "session.focus_block", json!({"session_id":SESSION,"block_id":"card-pane"}))
                            .await;
                    reply(&mut peer, id, json!({"revision":3})).await;
                });
            }
        }
    });
}

fn offer_source_size(owner: WindowHandle<Workspace>, cx: &mut App) -> TerminalSize {
    owner
        .update(cx, |ws, window, cx| {
            let metrics = ws.surface.metrics.as_ref().unwrap();
            let card = ws.painted_bounds("card-pane").unwrap();
            let (cols, rows) = metrics.grid_for(card, crate::header::HEADER);
            let cell = metrics.device_cell(window.scale_factor());
            install_grid(ws, (cols, rows));
            ws.want_size("card-pane", cols, rows, cell, true, cx);
            TerminalSize { grid: (cols, rows), cell }
        })
        .unwrap()
}

fn install_grid(ws: &mut Workspace, grid: (u16, u16)) {
    install_pane_grid(ws, "card-pane", grid);
}

fn install_pane_grid(ws: &mut Workspace, block: &str, (cols, rows): (u16, u16)) {
    let mut pane = rex_core::pane::Pane::new(1).unwrap();
    pane.feed(&test_terminal_snapshot(cols, rows, b"fixture"));
    assert!(pane.ready());
    ws.terminals.install_fixture(block, pane);
}

fn other_window(owner: WindowHandle<Workspace>, cx: &App) -> AnyWindowHandle {
    cx.windows().into_iter().find(|window| window.window_id() != owner.window_id()).unwrap()
}

fn draw_presenter(presenter: AnyWindowHandle, cx: &mut App) {
    cx.update_window(presenter, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
}

async fn next_foreground_request(peer: &mut TestPeer) -> Value {
    loop {
        let call = next_request(peer).await;
        let stream = call["method"] == "data.connect";
        let activity = call["method"] == "block.method"
            && matches!(call["payload"]["method"].as_str(), Some("program_status" | "process" | "title"));
        if !stream && !activity {
            return call;
        }
        reply(peer, call["id"].clone(), json!({})).await;
    }
}

fn source_size_payload(block: &str, size: TerminalSize) -> Value {
    json!({"session_id":SESSION, "block_id":block, "method":"resize",
        "args":{"columns":size.grid.0, "rows":size.grid.1, "cell_width_px":size.cell.0, "cell_height_px":size.cell.1}})
}

async fn expect_source_size(peer: &mut TestPeer, size: TerminalSize) {
    let call = next_foreground_request(peer).await;
    assert_eq!(call["method"], "block.method", "{call}");
    assert_eq!(call["payload"], source_size_payload("card-pane", size));
}

async fn expect_no_requests(peer: &mut TestPeer) {
    if let Ok(call) = tokio::time::timeout(Duration::from_millis(80), next_foreground_request(peer)).await {
        panic!("unexpected request: {call}");
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplitDrop {
    MissingLeaf,
    UnsettledLeaf,
    ChangedDivider,
    VacancyAndScale,
    MisfitLeaf,
    Inline,
    MisfitMainSizing,
    Divider(DividerDrop),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DividerDrop {
    Changed,
    RegrabBeforeReply,
    RoundTrip,
    Cancelled,
    Unconfirmed,
}

const SPLIT_PANES: [&str; 2] = ["card-pane", "second-pane"];

fn split_drop_sizing(name: &str, case: SplitDrop) {
    use SPLIT_PANES as PANES;
    with_test_native_input_workspace(module_path!(), name, move |owner, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        let connection = ctl.connection();
        let (tx, mut rx) = ordered_queue::channel();
        let mut snapshot = view(DropCase::SplitOrdered);
        let layer = &mut snapshot["windows"][0]["layers"][1];
        layer["layout"]["split"]["direction"] = json!("vertical");
        layer["blocks"][1]["owner"] = json!("fixture");
        let (grab, release, scale, grids) = app.cx.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    ws.settings.pane_headers = crate::settings::HeaderMode::Always;
                    ws.motion = crate::motion::Style::Off;
                    ws.surface.focus.focus(window, cx);
                    mark_test_attached(ws);
                    ws.rt = rt.handle().clone();
                    bootstrap_test_control_as(ws, CONTROL_ID, ctl, connection);
                    ws.ordered_tx = Some(tx);
                    bootstrap_test_display(ws, SESSION, connection);
                    ws.on_view(snapshot.clone());
                })
                .unwrap();
            draw(owner, cx);
            owner
                .update(cx, |ws, window, cx| {
                    let p = &ws.surface.placement;
                    let metrics = ws.surface.metrics.as_ref().unwrap();
                    let scale = window.scale_factor();
                    let cell = metrics.device_cell(scale);
                    let grab = p.float_of(PANES[0]).unwrap().bounds.origin + point(px(40.), px(12.));
                    let release = point(visible_frame(window).right() + px(2.), grab.y);
                    let sizes = PANES.map(|block| {
                        let rect = p.bounds_of(block).unwrap();
                        let inset = crate::header::pane_inset(p, block, rect, ws.settings.pane_headers);
                        TerminalSize { grid: metrics.grid_for(rect, inset), cell }
                    });
                    for (i, (block, size)) in PANES.into_iter().zip(sizes).enumerate() {
                        if i == 0 || case != SplitDrop::MissingLeaf {
                            install_pane_grid(ws, block, size.grid);
                            ws.want_size(block, size.grid.0, size.grid.1, cell, true, cx);
                        }
                    }
                    (grab, release, scale, sizes)
                })
                .unwrap()
        });
        rt.block_on(async {
            let count = if case == SplitDrop::MissingLeaf { 1 } else { 2 };
            for (block, grid) in PANES.into_iter().zip(grids).take(count) {
                let call = next_foreground_request(&mut peer).await;
                assert_eq!(call["method"], "block.method", "{call}");
                assert_eq!(call["payload"], source_size_payload(block, grid));
                reply(&mut peer, call["id"].clone(), json!({})).await;
            }
        });
        let unset = matches!(case, SplitDrop::MissingLeaf | SplitDrop::UnsettledLeaf);
        let window = app.cx.update(|cx| {
            if case == SplitDrop::Inline {
                return None;
            }
            if case == SplitDrop::UnsettledLeaf {
                owner
                    .update(cx, |ws, _, cx| {
                        let TerminalSize { grid: (cols, rows), cell } = grids[1];
                        ws.want_size(PANES[1], cols, rows + 1, cell, false, cx);
                        assert_eq!(ws.terminals.pending_grid(PANES[1]), Some((cols, rows + 1)));
                        assert!(ws.terminals.has_ready_sized_mirror(PANES[1]));
                        assert!(ws.terminals.size_is_settled(PANES[0], SurfaceKey::Main, grids[0]));
                    })
                    .unwrap();
            }
            dispatch(owner.into(), cx, [down(grab), motion(release, Some(MouseButton::Left))]);
            let Some(Drag::Float { header: Some(header), .. }) = &owner.read(cx).unwrap().surface.drag else {
                panic!("expected a held header drag");
            };
            assert_eq!(header.drop.as_ref().map(|drop| drop.panes.len()), (!unset).then_some(2));
            if case == SplitDrop::ChangedDivider {
                let mut changed = snapshot.clone();
                changed["revision"] = json!(3);
                changed["windows"][0]["layers"][1]["layout"]["split"]["ratio"] = json!(0.65);
                owner.update(cx, |ws, _, _| assert!(ws.apply_view(changed))).unwrap();
            }
            dispatch(owner.into(), cx, [up(release)]);
            let ws = owner.read(cx).unwrap();
            if case == SplitDrop::ChangedDivider || unset {
                assert!(ws.lent_pane_presenter(PANES[0]).is_none());
                assert_eq!(ws.toast.as_ref().unwrap().text, "Wait for the floating pane to settle");
                return None;
            }
            let token = ws.lent_pane_presenter(PANES[0]).expect("settled split opens");
            assert_eq!(ws.lent_pane_presenter(PANES[1]), Some(token));
            let presenter = other_window(owner, cx);
            let viewport = cx
                .update_window(presenter, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.viewport_size()
                })
                .unwrap();
            Some((presenter, token, viewport))
        });
        rt.block_on(expect_no_requests(&mut peer));
        if matches!(case, SplitDrop::Inline | SplitDrop::MisfitMainSizing) {
            check_split_main_sizing(owner, app, (&rt, &mut peer), window, snapshot, grids);
            return;
        }
        let Some((presenter, token, viewport)) = window else { return };
        app.cx.update(|cx| {
            let ws = owner.read(cx).unwrap();
            let stage = ws.surface_for(SurfaceKey::Presenter(token)).unwrap();
            assert_eq!(stage.placement.dividers.len(), 1);
            for (block, size) in PANES.into_iter().zip(grids) {
                let rect = stage.placement.bounds_of(block).unwrap();
                let inset = crate::header::pane_inset(&stage.placement, block, rect, ws.settings.pane_headers);
                let available = stage.metrics.as_ref().unwrap().grid_for(rect, inset);
                assert!(available.0 >= size.grid.0 && available.1 >= size.grid.1);
            }
        });
        if let SplitDrop::Divider(outcome) = case {
            check_drop_divider(owner, app, (&rt, &mut peer), (presenter, token, &mut rx), snapshot, grids, outcome);
            return;
        }
        if case == SplitDrop::VacancyAndScale {
            snapshot["revision"] = json!(3);
            snapshot["windows"][0]["layers"][1]["blocks"][1]["owner"] = Value::Null;
            app.simulate_window_resize(presenter, viewport + size(px(100.), px(100.)));
            app.cx.update(|cx| {
                owner.update(cx, |ws, _, _| assert!(ws.apply_view(snapshot))).unwrap();
                cx.update_window(presenter, |_, window, cx| {
                    window.set_scale_factor(scale * 0.75);
                    window.draw(cx).clear(cx);
                })
                .unwrap();
            });
        } else {
            app.cx.update(|cx| {
                owner
                    .update(cx, |ws, _, _| {
                        let (cols, rows) = grids[1].grid;
                        replace_test_terminal_stream(
                            ws,
                            PANES[1],
                            test_terminal_snapshot(cols, rows + 12, b"peer grid"),
                        );
                    })
                    .unwrap();
                draw_presenter(presenter, cx);
            });
        }
        app.run_until_parked();
        rt.block_on(expect_no_requests(&mut peer));
        app.cx.background_executor.advance_clock(RESIZE_SETTLE);
        app.cx.update(|cx| {
            if owner.read(cx).unwrap().lent_pane_presenter(PANES[0]).is_some() {
                draw_presenter(presenter, cx);
            }
        });
        app.run_until_parked();
        app.cx.update(|cx| {
            let ws = owner.read(cx).unwrap();
            for (block, size) in PANES.into_iter().zip(grids) {
                assert_eq!(ws.lent_pane_presenter(block), (case == SplitDrop::VacancyAndScale).then_some(token));
                assert_eq!(ws.terminals.get(block).unwrap().requested_size(), Some(size));
            }
            if case == SplitDrop::MisfitLeaf {
                draw(owner, cx);
            }
        });
        rt.block_on(expect_no_requests(&mut peer));
    });
}

fn split_sizes(ws: &Workspace, key: SurfaceKey, scale: f32) -> [TerminalSize; 2] {
    let stage = ws.surface_for(key).unwrap();
    let metrics = stage.metrics.as_ref().unwrap();
    SPLIT_PANES.map(|block| {
        let rect = stage.placement.bounds_of(block).unwrap();
        let inset = crate::header::pane_inset(&stage.placement, block, rect, ws.settings.pane_headers);
        TerminalSize { grid: metrics.grid_for(rect, inset), cell: metrics.device_cell(scale) }
    })
}

fn check_drop_divider(
    owner: WindowHandle<Workspace>,
    app: &mut gpui_kit::VisualTestContext,
    (rt, peer): (&tokio::runtime::Runtime, &mut TestPeer),
    (presenter, token, rx): (AnyWindowHandle, crate::workspace::presenters::Token, &mut ordered_queue::OrderedRx),
    mut snapshot: Value,
    baseline: [TerminalSize; 2],
    outcome: DividerDrop,
) {
    let key = SurfaceKey::Presenter(token);
    let held = |cx: &App| owner.read(cx).unwrap().surface_for(key).unwrap().drop_size_hold.is_some();
    let (grab, end) = app.cx.update(|cx| {
        let stage = owner.read(cx).unwrap().surface_for(key).unwrap();
        let grab = stage.placement.dividers[0].bounds.center();
        let end = grab + point(px(0.), px(36.));
        dispatch(presenter, cx, [down(grab), up(grab)]);
        assert!(rx.try_recv().is_err(), "a divider tap is not sizing intent");
        dispatch(presenter, cx, [down(grab), motion(end, Some(MouseButton::Left))]);
        draw_presenter(presenter, cx);
        assert!(held(cx));
        (grab, end)
    });
    app.run_until_parked();
    app.cx.background_executor.advance_clock(RESIZE_SETTLE * 2);
    rt.block_on(expect_no_requests(peer));
    let update = app.cx.update(|cx| {
        if outcome == DividerDrop::Cancelled {
            owner.update(cx, |ws, _, _| ws.with_surface(key, |ws| assert!(ws.cancel_geometry_capture()))).unwrap();
        }
        dispatch(presenter, cx, [up(if outcome == DividerDrop::RoundTrip { grab } else { end })]);
        draw_presenter(presenter, cx);
        assert!(held(cx));
        if outcome == DividerDrop::Cancelled {
            assert!(rx.try_recv().is_err(), "cancellation discards the queued drag");
            return None;
        }
        let Ordered::DragResize(update) = rx.try_recv().unwrap() else { panic!("expected divider mutation") };
        if outcome == DividerDrop::RegrabBeforeReply {
            let regrab = owner.read(cx).unwrap().surface_for(key).unwrap().placement.dividers[0].bounds.center();
            assert_ne!(regrab, grab, "the second grab must hit the first drag’s preview");
            let excursion = regrab + point(px(0.), px(24.));
            dispatch(presenter, cx, [down(regrab), motion(excursion, Some(MouseButton::Left)), up(regrab)]);
            draw_presenter(presenter, cx);
            assert!(held(cx));
        }
        assert!(rx.try_recv().is_err(), "a regrab must not replace the pending divider final");
        Some(update)
    });
    let should_settle = matches!(outcome, DividerDrop::Changed | DividerDrop::RegrabBeforeReply);
    if let Some(update) = update {
        rt.block_on(expect_no_requests(peer));
        app.cx.update(|cx| {
            owner.update(cx, |ws, _, _| ws.on_drag_resize_result(CONTROL_ID, update.clone(), Ok(3), None)).unwrap();
        });
        let crate::drag_resize::Geometry::Ratio(ratio) = update.geometry else { unreachable!() };
        assert_eq!(ratio == 0.5, outcome == DividerDrop::RoundTrip);
        // Even a successful reply must not release the hold before the confirming view.
        app.cx.background_executor.advance_clock(RESIZE_SETTLE * 2);
        app.cx.update(|cx| {
            draw_presenter(presenter, cx);
            assert!(held(cx));
        });
        let read = rt.block_on(request(peer, "session.view", json!({"session_id":SESSION})));
        rt.block_on(expect_no_requests(peer));
        snapshot["revision"] = json!(3);
        if outcome != DividerDrop::Unconfirmed {
            snapshot["windows"][0]["layers"][1]["layout"]["split"]["ratio"] = json!(ratio);
        }
        rt.block_on(reply(peer, read, snapshot.clone()));
        app.cx.update(|cx| {
            owner.update(cx, |ws, _, cx| ws.on_drag_view_result(CONTROL_ID, update, Ok(snapshot), cx)).unwrap();
            draw_presenter(presenter, cx);
            assert_eq!(held(cx), !should_settle);
        });
    }
    rt.block_on(expect_no_requests(peer));
    app.run_until_parked();
    app.cx.background_executor.advance_clock(RESIZE_SETTLE * 2);
    let expected = app.cx.update(|cx| {
        draw_presenter(presenter, cx);
        let ws = owner.read(cx).unwrap();
        for block in SPLIT_PANES {
            assert_eq!(ws.lent_pane_presenter(block), Some(token), "the split must stay in its window");
        }
        let scale = cx.update_window(presenter, |_, window, _| window.scale_factor()).unwrap();
        split_sizes(owner.read(cx).unwrap(), key, scale)
    });
    if should_settle {
        for (before, after) in baseline.into_iter().zip(expected) {
            assert_ne!(before.grid, after.grid);
        }
        rt.block_on(async {
            let mut remaining = HashSet::from(SPLIT_PANES);
            for _ in SPLIT_PANES {
                let call = next_foreground_request(peer).await;
                assert_eq!(call["method"], "block.method", "{call}");
                let block = call["payload"]["block_id"].as_str().unwrap();
                assert!(remaining.remove(block), "duplicate or unrelated resize: {call}");
                let i = SPLIT_PANES.iter().position(|&pane| pane == block).unwrap();
                assert_eq!(call["payload"], source_size_payload(block, expected[i]));
                reply(peer, call["id"].clone(), json!({})).await;
            }
        });
        if outcome == DividerDrop::RegrabBeforeReply {
            app.cx.update(|cx| {
                let stage = owner.read(cx).unwrap().surface_for(key).unwrap();
                let grab = stage.placement.dividers[0].bounds.center();
                dispatch(presenter, cx, [down(grab)]);
                assert!(matches!(owner.read(cx).unwrap().surface_for(key).unwrap().drag, Some(Drag::Divider { .. })));
                dispatch(presenter, cx, [up(grab)]);
                assert!(rx.try_recv().is_err());
            });
        }
        app.run_until_parked();
        app.cx.background_executor.advance_clock(RESIZE_SETTLE * 2);
        app.cx.update(|cx| draw_presenter(presenter, cx));
    }
    rt.block_on(expect_no_requests(peer));
}

fn check_split_main_sizing(
    owner: WindowHandle<Workspace>,
    app: &mut gpui_kit::VisualTestContext,
    (rt, peer): (&tokio::runtime::Runtime, &mut TestPeer),
    window: Option<(AnyWindowHandle, crate::workspace::presenters::Token, gpui_kit::Size<Pixels>)>,
    mut snapshot: Value,
    baseline: [TerminalSize; 2],
) {
    let [first, second] = SPLIT_PANES;
    let viewport = app.cx.update(|cx| owner.update(cx, |_, window, _| window.viewport_size()).unwrap());
    app.simulate_window_resize(owner.into(), viewport + size(px(90.), px(100.)));
    snapshot["revision"] = json!(3);
    snapshot["windows"][0]["layers"][1]["blocks"][1]["owner"] = Value::Null;
    let (mut replies, _worker) = app.cx.update(|cx| {
        owner
            .update(cx, |ws, _, _| {
                let ctl = ws.installed_control().unwrap().clone();
                let (tx, replies, worker) =
                    rt.block_on(async { start(&ctl, Attachments::new(ctl.clone(), ctl.connection(), SESSION.into())) });
                ws.ordered_tx = Some(tx);
                assert!(ws.apply_view(snapshot.clone()));
                (replies, worker)
            })
            .unwrap()
    });
    if let Some((presenter, token, _)) = window {
        app.cx.update(|cx| {
            draw(owner, cx);
            owner
                .update(cx, |ws, _, cx| {
                    for (block, size) in SPLIT_PANES.into_iter().zip(baseline) {
                        assert!(!ws.offers_stage_size(block), "Main is not the presenter yet");
                        ws.want_size(block, size.grid.0 + 1, size.grid.1, size.cell, true, cx);
                    }
                    let (cols, rows) = baseline[1].grid;
                    replace_test_terminal_stream(ws, second, test_terminal_snapshot(cols, rows + 12, b"peer grid"));
                })
                .unwrap();
            draw_presenter(presenter, cx);
            assert_eq!(owner.read(cx).unwrap().lent_pane_presenter(second), Some(token));
        });
        rt.block_on(expect_no_requests(peer));
        app.run_until_parked();
        app.cx.background_executor.advance_clock(RESIZE_SETTLE);
        app.cx.update(|cx| {
            if owner.read(cx).unwrap().lent_pane_presenter(second).is_some() {
                draw_presenter(presenter, cx);
            }
        });
        app.run_until_parked();
    }
    let expected = app.cx.update(|cx| {
        draw(owner, cx);
        owner
            .update(cx, |ws, window, _| {
                assert!(ws.lent_pane_presenter(second).is_none());
                assert!(ws.offers_stage_size(first) && ws.offers_stage_size(second));
                split_sizes(ws, SurfaceKey::Main, window.scale_factor())
            })
            .unwrap()
    });
    assert!(expected.iter().zip(baseline).all(|(new, old)| new.grid != old.grid));
    app.run_until_parked();
    app.cx.background_executor.advance_clock(RESIZE_SETTLE);
    app.cx.update(|cx| draw(owner, cx));
    snapshot["revision"] = json!(4);
    snapshot["windows"][0]["layers"][1]["blocks"][1]["owner"] = json!("fixture");
    let restored = rt.block_on(async {
        let (mut claimed, mut read) = (false, false);
        let mut remaining = HashSet::from(SPLIT_PANES);
        for _ in 0..3 + usize::from(window.is_some()) {
            let call = next_foreground_request(peer).await;
            let response = match call["method"].as_str() {
                Some("session.own_block") => {
                    assert!(!claimed);
                    assert_eq!(call["payload"], json!({"session_id":SESSION,"block_ids":[second],"mode":"take"}));
                    claimed = true;
                    json!({})
                }
                Some("block.method") => {
                    let block = call["payload"]["block_id"].as_str().unwrap();
                    assert!(remaining.remove(block), "duplicate or unrelated resize: {call}");
                    assert!(block != second || claimed);
                    let size = expected[usize::from(block == second)];
                    assert_eq!(call["payload"], source_size_payload(block, size));
                    json!({})
                }
                Some("session.view") => {
                    assert!(window.is_some() && !read);
                    assert_eq!(call["payload"], json!({"session_id":SESSION}));
                    read = true;
                    json!({"view":snapshot})
                }
                _ => panic!("unexpected request: {call}"),
            };
            reply(peer, call["id"].clone(), response).await;
        }
        assert!(claimed && remaining.is_empty());
        assert_eq!(read, window.is_some());
        if read { Some(bounded(replies.recv()).await.unwrap()) } else { None }
    });
    app.cx.update(|cx| {
        owner
            .update(cx, |ws, _, cx| {
                if let Some(restored) = restored {
                    ws.on_msg(restored, cx);
                    assert!(ws.post_restore.is_none());
                } else {
                    assert!(ws.apply_view(snapshot));
                }
                assert_eq!(ws.snapshot().revision(), 4);
            })
            .unwrap();
        draw(owner, cx);
    });
    app.cx.background_executor.advance_clock(RESIZE_SETTLE);
    app.cx.update(|cx| draw(owner, cx));
    rt.block_on(expect_no_requests(peer));
}

#[test]
fn inline_split_main_sizes_its_owned_and_vacant_leaves() {
    split_drop_sizing("inline_split_main_sizes_its_owned_and_vacant_leaves", SplitDrop::Inline);
}

#[test]
fn split_misfit_restore_sizes_its_leaves_like_inline_after_main_handoff() {
    split_drop_sizing(
        "split_misfit_restore_sizes_its_leaves_like_inline_after_main_handoff",
        SplitDrop::MisfitMainSizing,
    );
}

#[test]
fn drag_opened_split_settles_one_size_per_leaf_after_a_confirmed_divider_drag() {
    split_drop_sizing(
        "drag_opened_split_settles_one_size_per_leaf_after_a_confirmed_divider_drag",
        SplitDrop::Divider(DividerDrop::Changed),
    );
}

#[test]
fn drag_opened_split_settles_after_a_regrab_before_the_divider_reply() {
    split_drop_sizing(
        "drag_opened_split_settles_after_a_regrab_before_the_divider_reply",
        SplitDrop::Divider(DividerDrop::RegrabBeforeReply),
    );
}

#[test]
fn drag_opened_split_keeps_its_hold_after_a_round_trip_divider_drag() {
    split_drop_sizing(
        "drag_opened_split_keeps_its_hold_after_a_round_trip_divider_drag",
        SplitDrop::Divider(DividerDrop::RoundTrip),
    );
}

#[test]
fn drag_opened_split_keeps_its_hold_after_a_cancelled_divider_drag() {
    split_drop_sizing(
        "drag_opened_split_keeps_its_hold_after_a_cancelled_divider_drag",
        SplitDrop::Divider(DividerDrop::Cancelled),
    );
}

#[test]
fn drag_opened_split_keeps_its_hold_without_a_confirming_view() {
    split_drop_sizing(
        "drag_opened_split_keeps_its_hold_without_a_confirming_view",
        SplitDrop::Divider(DividerDrop::Unconfirmed),
    );
}

#[test]
fn split_drop_requires_a_mirror_for_every_leaf_at_grab() {
    split_drop_sizing("split_drop_requires_a_mirror_for_every_leaf_at_grab", SplitDrop::MissingLeaf);
}

#[test]
fn split_drop_requires_every_leaf_to_settle_at_grab() {
    split_drop_sizing("split_drop_requires_every_leaf_to_settle_at_grab", SplitDrop::UnsettledLeaf);
}

#[test]
fn split_drop_checks_the_divider_at_release() {
    split_drop_sizing("split_drop_checks_the_divider_at_release", SplitDrop::ChangedDivider);
}

#[test]
fn split_drop_holds_every_leaf_through_peer_vacancy_and_late_scale() {
    split_drop_sizing("split_drop_holds_every_leaf_through_peer_vacancy_and_late_scale", SplitDrop::VacancyAndScale);
}

#[test]
fn split_drop_restores_if_only_the_second_leaf_does_not_fit() {
    split_drop_sizing("split_drop_restores_if_only_the_second_leaf_does_not_fit", SplitDrop::MisfitLeaf);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SizingChange {
    FontWhileHeld,
    FontPendingAtGrab,
    LateNativeGeometry,
    StableMisfit,
    ChangingMisfit,
    VacancyDuringHold,
    VacancyAfterDrop,
    MainSizing(MainSizing),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MainSizing {
    Inline,
    ExplicitRestore,
    MisfitRestore,
}

fn check_drop_sizing(name: &str, change: SizingChange) {
    with_test_native_input_workspace(module_path!(), name, move |owner, app| {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (ctl, _events, mut peer) = rt.block_on(test_control_peer());
        let connection = ctl.connection();
        let mut snapshot = view(DropCase::Right);
        let (tx, mut replies, _worker) =
            rt.block_on(async { start(&ctl, Attachments::new(ctl.clone(), connection, SESSION.into())) });
        let (grab, release, font, baseline, card, scale) = app.cx.update(|cx| {
            owner
                .update(cx, |ws, window, cx| {
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    ws.motion = crate::motion::Style::Off;
                    ws.surface.focus.focus(window, cx);
                    mark_test_attached(ws);
                    ws.rt = rt.handle().clone();
                    bootstrap_test_control_as(ws, CONTROL_ID, ctl, connection);
                    ws.ordered_tx = Some(tx);
                    bootstrap_test_display(ws, SESSION, connection);
                    ws.on_view(snapshot.clone());
                })
                .unwrap();
            draw(owner, cx);
            let baseline = offer_source_size(owner, cx);
            owner
                .update(cx, |ws, window, _| {
                    let card = ws.painted_bounds("card-pane").unwrap();
                    let grab = card.origin + point(px(40.), px(12.));
                    (
                        grab,
                        point(visible_frame(window).right() + px(2.), grab.y),
                        ws.font_size.target(),
                        baseline,
                        card,
                        window.scale_factor(),
                    )
                })
                .unwrap()
        });
        rt.block_on(expect_source_size(&mut peer, baseline));
        let font_change = |cx: &mut App, size| {
            owner
                .update(cx, |ws, _, cx| {
                    ws.font_size.set(size);
                    cx.notify();
                })
                .unwrap();
            draw(owner, cx);
        };
        if matches!(change, SizingChange::FontWhileHeld | SizingChange::FontPendingAtGrab) {
            app.cx.update(|cx| {
                if change == SizingChange::FontPendingAtGrab {
                    font_change(cx, font * 1.75);
                    let ws = owner.read(cx).unwrap();
                    assert_ne!(ws.terminals.pending_grid("card-pane").unwrap(), baseline.grid);
                }
                dispatch(owner.into(), cx, [down(grab), motion(release, Some(MouseButton::Left))]);
                let ws = owner.read(cx).unwrap();
                let Some(Drag::Float { header: Some(header), .. }) = &ws.surface.drag else {
                    panic!("expected a held header drag");
                };
                assert_eq!(header.drop.is_some(), change == SizingChange::FontWhileHeld);
                if change == SizingChange::FontWhileHeld {
                    font_change(cx, font * 1.75);
                    let ws = owner.read(cx).unwrap();
                    assert_ne!(ws.surface.metrics.as_ref().unwrap().device_cell(scale), baseline.cell);
                    assert!(
                        ws.terminals.pending_grid("card-pane").is_none(),
                        "the held preview suppresses source offers"
                    );
                }
                let ws = owner.read(cx).unwrap();
                assert_eq!(ws.terminals.get("card-pane").unwrap().requested_size(), Some(baseline));
                dispatch(owner.into(), cx, [up(release)]);
                let ws = owner.read(cx).unwrap();
                assert!(ws.lent_pane_presenter("card-pane").is_none(), "a changing grid must not open a window");
                assert_eq!(ws.toast.as_ref().unwrap().text, "Wait for the floating pane to settle");
            });
            rt.block_on(expect_no_requests(&mut peer));
            app.cx.update(|cx| font_change(cx, font));
        }
        if let SizingChange::MainSizing(mode) = change {
            check_main_sizing(owner, app, &rt, (&mut peer, &mut replies), baseline, (grab, release), mode);
            return;
        }
        let vacancy = matches!(change, SizingChange::VacancyDuringHold | SizingChange::VacancyAfterDrop);
        let (presenter, token, viewport) = app.cx.update(|cx| {
            dispatch(owner.into(), cx, [down(grab), motion(release, Some(MouseButton::Left))]);
            if vacancy {
                set_owner(&mut snapshot, json!("other-fixture"), 3);
                owner
                    .update(cx, |ws, _, _| {
                        assert!(ws.apply_view(snapshot.clone()));
                        // The peer's actual grid is not the settled local request.
                        let (cols, rows) = baseline.grid;
                        replace_test_terminal_stream(
                            ws,
                            "card-pane",
                            test_terminal_snapshot(cols - 4, rows - 2, b"peer grid"),
                        );
                        assert_eq!(ws.terminals.get("card-pane").unwrap().requested_size(), Some(baseline));
                    })
                    .unwrap();
                draw(owner, cx);
                if change == SizingChange::VacancyDuringHold {
                    set_owner(&mut snapshot, Value::Null, 4);
                    owner.update(cx, |ws, _, _| assert!(ws.apply_view(snapshot.clone()))).unwrap();
                    draw(owner, cx);
                }
            }
            dispatch(owner.into(), cx, [up(release)]);
            let token = owner.read(cx).unwrap().lent_pane_presenter("card-pane").expect("settled drop opens");
            let presenter = other_window(owner, cx);
            let viewport = cx
                .update_window(presenter, |_, window, cx| {
                    window.set_scale_factor(scale);
                    window.draw(cx).clear(cx);
                    window.viewport_size()
                })
                .unwrap();
            let ws = owner.read(cx).unwrap();
            let stage = ws.surface_for(SurfaceKey::Presenter(token)).unwrap();
            let pane = stage.placement.bounds_of("card-pane").unwrap();
            let metrics = stage.metrics.as_ref().unwrap();
            let inset = crate::header::pane_inset(&stage.placement, "card-pane", pane, ws.settings.pane_headers);
            assert_eq!(metrics.grid_for(pane, inset), baseline.grid, "provisional geometry must match");
            assert_eq!(metrics.device_cell(scale), baseline.cell);
            (presenter, token, viewport)
        });
        // A fitting draw must not submit even an unchanged offer after vacancy.
        rt.block_on(expect_no_requests(&mut peer));
        if change == SizingChange::VacancyAfterDrop {
            set_owner(&mut snapshot, Value::Null, 4);
            app.cx.update(|cx| {
                owner.update(cx, |ws, _, _| assert!(ws.apply_view(snapshot.clone()))).unwrap();
                draw_presenter(presenter, cx);
            });
        }
        if change == SizingChange::LateNativeGeometry {
            app.simulate_window_resize(presenter, viewport + size(px(35.), px(40.)));
            app.cx.update(|cx| {
                cx.update_window(presenter, |_, window, cx| {
                    window.set_scale_factor(scale * 0.75);
                    window.draw(cx).clear(cx);
                })
                .unwrap()
            });
        } else if matches!(change, SizingChange::StableMisfit | SizingChange::ChangingMisfit) {
            let resize = |app: &mut gpui_kit::VisualTestContext, fraction| {
                app.simulate_window_resize(presenter, size(viewport.width * fraction, viewport.height * fraction));
                let grid = app.cx.update(|cx| {
                    draw_presenter(presenter, cx);
                    let ws = owner.read(cx).unwrap();
                    let stage = ws.surface_for(SurfaceKey::Presenter(token)).unwrap();
                    let pane = stage.placement.bounds_of("card-pane").unwrap();
                    let inset =
                        crate::header::pane_inset(&stage.placement, "card-pane", pane, ws.settings.pane_headers);
                    stage.metrics.as_ref().unwrap().grid_for(pane, inset)
                });
                app.run_until_parked();
                grid
            };
            let first = resize(app, 0.5);
            assert!(first.0 < baseline.grid.0 && first.1 < baseline.grid.1);
            app.cx.background_executor.advance_clock(RESIZE_SETTLE - Duration::from_millis(1));
            app.cx.update(|cx| {
                draw_presenter(presenter, cx);
                assert_eq!(owner.read(cx).unwrap().lent_pane_presenter("card-pane"), Some(token));
            });
            rt.block_on(expect_no_requests(&mut peer));
            if change == SizingChange::ChangingMisfit {
                let second = resize(app, 0.75);
                assert_ne!(first, second);
                assert!(second.0 < baseline.grid.0 && second.1 < baseline.grid.1);
            }
            // Cross the first sample's deadline while the current geometry is still clipped.
            app.cx.background_executor.advance_clock(Duration::from_millis(2));
            if change == SizingChange::ChangingMisfit {
                app.cx.update(|cx| draw_presenter(presenter, cx));
                app.cx.update(|cx| {
                    assert_eq!(owner.read(cx).unwrap().lent_pane_presenter("card-pane"), Some(token));
                });
                rt.block_on(expect_no_requests(&mut peer));
                assert_eq!(resize(app, 1.0), baseline.grid);
            }
        }
        app.run_until_parked();
        if change != SizingChange::StableMisfit {
            app.cx.background_executor.advance_clock(RESIZE_SETTLE);
        }
        app.cx.update(|cx| {
            if owner.read(cx).unwrap().lent_pane_presenter("card-pane").is_some() {
                draw_presenter(presenter, cx);
            }
            let ws = owner.read(cx).unwrap();
            assert_eq!(ws.terminals.get("card-pane").unwrap().requested_size(), Some(baseline));
            if vacancy {
                assert_eq!(ws.snapshot().block("card-pane").unwrap().owner(), None);
                let term = ws.terminals.get("card-pane").unwrap().pane.terminal().unwrap();
                assert_ne!(term.cols().unwrap(), baseline.grid.0);
                assert!(ws.surface_for(SurfaceKey::Presenter(token)).unwrap().painted_grids.contains_key("card-pane"));
            }
        });
        app.run_until_parked();
        if change != SizingChange::StableMisfit {
            rt.block_on(expect_no_requests(&mut peer));
            app.cx.update(|cx| {
                assert_eq!(owner.read(cx).unwrap().lent_pane_presenter("card-pane"), Some(token));
            });
        }
        if vacancy {
            if change == SizingChange::VacancyAfterDrop {
                // An explicit client-edge resize, unlike the native updates above,
                // returns the window to ordinary settling and vacancy handling.
                app.simulate_window_decorations_change(presenter, Decorations::Client { tiling: Tiling::default() });
                app.cx.update(|cx| {
                    draw_presenter(presenter, cx);
                    let bottom = point(viewport.width / 2., viewport.height - px(20.));
                    dispatch(presenter, cx, [down(bottom)]);
                });
                app.simulate_window_resize(presenter, viewport + size(px(80.), px(90.)));
                app.cx.update(|cx| draw_presenter(presenter, cx));
                rt.block_on(expect_no_requests(&mut peer));
                app.cx.background_executor.advance_clock(RESIZE_SETTLE);
                app.cx.update(|cx| draw_presenter(presenter, cx));
                rt.block_on(async {
                    let take = next_foreground_request(&mut peer).await;
                    assert_eq!(take["method"], "session.own_block", "{take}");
                    assert_eq!(take["payload"], json!({"session_id":SESSION,"block_ids":["card-pane"],"mode":"take"}));
                    reply(&mut peer, take["id"].clone(), json!({})).await;
                    let resize = next_foreground_request(&mut peer).await;
                    assert_eq!(resize["method"], "block.method", "{resize}");
                    assert_eq!(resize["payload"]["method"], "resize");
                    assert_eq!(resize["payload"]["block_id"], "card-pane");
                    assert_ne!(resize["payload"]["args"]["columns"], baseline.grid.0);
                });
            }
            return;
        }
        app.cx.update(|cx| {
            if change == SizingChange::StableMisfit {
                let ws = owner.read(cx).unwrap();
                assert!(ws.lent_pane_presenter("card-pane").is_none());
                assert_eq!(
                    ws.toast.as_ref().unwrap().text,
                    "Couldn’t keep the pane’s terminal size in its own window."
                );
            } else {
                owner.update(cx, |ws, _, cx| ws.restore_presenter(token, cx)).unwrap();
            }
        });
        snapshot["revision"] = json!(3);
        let restored = rt.block_on(async {
            let read = next_foreground_request(&mut peer).await;
            assert_eq!(read["method"], "session.view", "{read}");
            assert_eq!(read["payload"], json!({"session_id":SESSION}));
            reply(&mut peer, read["id"].clone(), json!({"view":snapshot})).await;
            bounded(replies.recv()).await.unwrap()
        });
        app.cx.update(|cx| {
            owner.update(cx, |ws, _, cx| ws.on_msg(restored, cx)).unwrap();
            draw(owner, cx);
            let ws = owner.read(cx).unwrap();
            assert_eq!(ws.painted_bounds("card-pane"), Some(card));
            assert_eq!(ws.terminals.get("card-pane").unwrap().requested_size(), Some(baseline));
        });
        app.cx.background_executor.advance_clock(RESIZE_SETTLE);
        app.cx.update(|cx| draw(owner, cx));
        rt.block_on(expect_no_requests(&mut peer));
    });
}

fn check_main_sizing(
    owner: WindowHandle<Workspace>,
    app: &mut gpui_kit::VisualTestContext,
    rt: &tokio::runtime::Runtime,
    (peer, replies): (&mut TestPeer, &mut mpsc::UnboundedReceiver<crate::workspace::Msg>),
    baseline: TerminalSize,
    (grab, release): (Point<Pixels>, Point<Pixels>),
    mode: MainSizing,
) {
    let presenter = (mode != MainSizing::Inline).then(|| {
        app.cx.update(|cx| {
            dispatch(owner.into(), cx, [down(grab), motion(release, Some(MouseButton::Left)), up(release)]);
            let token = owner.read(cx).unwrap().lent_pane_presenter("card-pane").unwrap();
            let window = other_window(owner, cx);
            draw_presenter(window, cx);
            (token, window)
        })
    });
    let mut snapshot = view(DropCase::Right);
    set_owner(&mut snapshot, json!("other-fixture"), 3);
    let viewport = app.cx.update(|cx| {
        owner
            .update(cx, |ws, window, _| {
                assert!(ws.apply_view(snapshot.clone()));
                let (cols, rows) = baseline.grid;
                replace_test_terminal_stream(ws, "card-pane", test_terminal_snapshot(cols - 4, rows - 2, b"peer grid"));
                window.viewport_size()
            })
            .unwrap()
    });
    set_owner(&mut snapshot, Value::Null, 4);
    app.simulate_window_resize(owner.into(), viewport + size(px(90.), px(100.)));
    app.cx.update(|cx| {
        owner.update(cx, |ws, _, _| assert!(ws.apply_view(snapshot.clone()))).unwrap();
        draw(owner, cx);
    });
    if let Some((token, window)) = presenter {
        app.cx.update(|cx| {
            owner
                .update(cx, |ws, _, cx| {
                    // Even an immediate offer from Main is unauthorized while the pane is lent.
                    assert!(!ws.offers_stage_size("card-pane"));
                    ws.want_size("card-pane", baseline.grid.0 + 1, baseline.grid.1, baseline.cell, true, cx);
                    assert_eq!(ws.terminals.get("card-pane").unwrap().requested_size(), Some(baseline));
                })
                .unwrap();
            draw_presenter(window, cx);
        });
        rt.block_on(expect_no_requests(peer));
        if mode == MainSizing::MisfitRestore {
            app.simulate_window_resize(window, size(px(100.), px(80.)));
            app.cx.update(|cx| draw_presenter(window, cx));
            app.run_until_parked();
            app.cx.background_executor.advance_clock(RESIZE_SETTLE);
            app.cx.update(|cx| {
                if owner.read(cx).unwrap().lent_pane_presenter("card-pane").is_some() {
                    draw_presenter(window, cx);
                }
            });
        } else {
            app.cx.update(|cx| owner.update(cx, |ws, _, cx| ws.restore_presenter(token, cx)).unwrap());
        }
    }
    app.run_until_parked();
    app.cx.background_executor.advance_clock(RESIZE_SETTLE);
    let expected = app.cx.update(|cx| {
        draw(owner, cx);
        owner
            .update(cx, |ws, window, _| {
                assert!(ws.lent_pane_presenter("card-pane").is_none());
                assert!(ws.offers_stage_size("card-pane"));
                let card = ws.painted_bounds("card-pane").unwrap();
                let metrics = ws.surface.metrics.as_ref().unwrap();
                let grid = metrics.grid_for(card, crate::header::HEADER);
                assert_ne!(grid, baseline.grid, "Main must offer its changed size");
                TerminalSize { grid, cell: metrics.device_cell(window.scale_factor()) }
            })
            .unwrap()
    });
    // Both inline and returned panes should send one take and one resize for
    // changed Main geometry and a confirmed vacancy. Restore also reads a view
    // for input; the order of that read relative to size offers is immaterial.
    set_owner(&mut snapshot, json!("fixture"), 5);
    let restored = rt.block_on(async {
        let (mut takes, mut resizes, mut reads) = (0, 0, 0);
        for _ in 0..2 + usize::from(presenter.is_some()) {
            let call = next_foreground_request(peer).await;
            match call["method"].as_str() {
                Some("session.own_block") => {
                    assert_eq!(call["payload"], json!({"session_id":SESSION,"block_ids":["card-pane"],"mode":"take"}));
                    reply(peer, call["id"].clone(), json!({})).await;
                    takes += 1;
                }
                Some("block.method") => {
                    assert_eq!(call["payload"], source_size_payload("card-pane", expected));
                    resizes += 1;
                }
                Some("session.view") => {
                    assert_eq!(call["payload"], json!({"session_id":SESSION}));
                    reply(peer, call["id"].clone(), json!({"view":snapshot})).await;
                    reads += 1;
                }
                _ => panic!("unexpected request: {call}"),
            }
        }
        assert_eq!((takes, resizes, reads), (1, 1, usize::from(presenter.is_some())));
        if presenter.is_some() { Some(bounded(replies.recv()).await.expect("Restore view reply")) } else { None }
    });
    app.cx.update(|cx| {
        owner
            .update(cx, |ws, _, cx| {
                if let Some(restored) = restored {
                    ws.on_msg(restored, cx);
                    assert_eq!(ws.snapshot().revision(), 5);
                    assert!(ws.post_restore.is_none());
                } else {
                    assert!(ws.apply_view(snapshot));
                }
                assert_eq!(ws.terminals.get("card-pane").unwrap().requested_size(), Some(expected));
            })
            .unwrap();
        draw(owner, cx);
    });
    app.cx.background_executor.advance_clock(RESIZE_SETTLE);
    app.cx.update(|cx| draw(owner, cx));
    rt.block_on(expect_no_requests(peer));
}

fn set_owner(snapshot: &mut Value, owner: Value, revision: u64) {
    snapshot["windows"][0]["layers"][1]["blocks"][0]["owner"] = owner;
    snapshot["revision"] = json!(revision);
}

#[test]
fn font_change_while_held_cannot_reach_the_presenter_size_offer() {
    check_drop_sizing("font_change_while_held_cannot_reach_the_presenter_size_offer", SizingChange::FontWhileHeld);
}

#[test]
fn font_size_pending_at_grab_cannot_reach_the_presenter_size_offer() {
    check_drop_sizing(
        "font_size_pending_at_grab_cannot_reach_the_presenter_size_offer",
        SizingChange::FontPendingAtGrab,
    );
}

#[test]
fn matching_provisional_frame_does_not_arm_sizing_on_late_native_changes() {
    check_drop_sizing(
        "matching_provisional_frame_does_not_arm_sizing_on_late_native_changes",
        SizingChange::LateNativeGeometry,
    );
}

#[test]
fn stable_misfit_restores_unchanged_owner_without_resizing() {
    check_drop_sizing("stable_misfit_restores_unchanged_owner_without_resizing", SizingChange::StableMisfit);
}

#[test]
fn changed_misfit_waits_again_and_a_fitting_frame_cancels_restore() {
    check_drop_sizing("changed_misfit_waits_again_and_a_fitting_frame_cancels_restore", SizingChange::ChangingMisfit);
}

#[test]
fn inline_vacant_pane_claims_and_resizes_once_after_main_geometry_changes() {
    check_drop_sizing(
        "inline_vacant_pane_claims_and_resizes_once_after_main_geometry_changes",
        SizingChange::MainSizing(MainSizing::Inline),
    );
}

#[test]
fn explicit_restore_sizes_vacant_pane_like_inline_after_main_handoff() {
    check_drop_sizing(
        "explicit_restore_sizes_vacant_pane_like_inline_after_main_handoff",
        SizingChange::MainSizing(MainSizing::ExplicitRestore),
    );
}

#[test]
fn misfit_restore_sizes_vacant_pane_like_inline_after_main_handoff() {
    check_drop_sizing(
        "misfit_restore_sizes_vacant_pane_like_inline_after_main_handoff",
        SizingChange::MainSizing(MainSizing::MisfitRestore),
    );
}

#[test]
fn vacancy_during_hold_does_not_claim_or_resize_on_drop() {
    check_drop_sizing("vacancy_during_hold_does_not_claim_or_resize_on_drop", SizingChange::VacancyDuringHold);
}

#[test]
fn vacancy_after_drop_stays_fenced_until_client_edge_resize() {
    check_drop_sizing("vacancy_after_drop_stays_fenced_until_client_edge_resize", SizingChange::VacancyAfterDrop);
}

fn check_focus(job: Ordered, block: &str) {
    let Ordered::Focus { call, .. } = job else { panic!("expected a focus request") };
    assert_eq!(call.method(), "session.focus_block");
    assert_eq!(call.into_payload(), json!({"session_id":SESSION,"block_id":block}));
}

macro_rules! release_tests {
    ($($name:ident => $case:ident),+ $(,)?) => {$(
        #[test]
        fn $name() {
            check_drop(stringify!($name), DropCase::$case);
        }
    )+};
}

release_tests! {
    inside_focuses_the_card_and_writes_one_move => Inside,
    past_left_edge_opens_without_a_write => Left,
    past_right_edge_opens_without_a_write => Right,
    past_top_edge_opens_without_a_write => Top,
    past_bottom_edge_opens_without_a_write => Bottom,
    out_and_back_writes_one_move => Return,
    drop_in_client_shadow_opens_only_once => Shadow,
    just_inside_the_visible_frame_moves_card => JustInside,
    escape_then_release_does_nothing => Escape,
    deactivation_then_release_does_nothing => Deactivate,
    frame_change_then_release_does_nothing => FrameChange,
    peer_swap_keeps_layer_but_cancels_late_release => PeerSwap,
    bounds_changed_during_drag_prevent_open => ChangedBounds,
    newly_ineligible_pane_stays_a_card_without_a_write => Denied,
    failed_open_is_not_retried_by_duplicate_release => Failed,
    split_move_sends_press_target_before_ordered_resize => SplitOrdered,
    tab_presenter_move_focuses_press_target_before_release => TabPresenter,
}
