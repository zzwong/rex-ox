use super::*;

#[::core::prelude::v1::test]
fn pane_drop_preserves_integer_cell_grids_at_fractional_x11_scale() {
    use crate::settings::CharacterSpacingUnit;

    with_test_workspace(
        module_path!(),
        "pane_drop_preserves_integer_cell_grids_at_fractional_x11_scale",
        |owner, cx| {
            owner
                .update(cx, |ws, window, _| {
                    let sizing = PaneDropSizing {
                        scale: 1.5,
                        x11: true,
                        client_frame: true,
                        insets: Edges::all(8.),
                        header: 0.,
                    };
                    let mut settings = ws.settings.clone();
                    settings.character_spacing_unit = CharacterSpacingUnit::Pixels;
                    for (font_size, spacing) in [(8., -5), (14., 0)] {
                        settings.character_spacing_px = spacing;
                        let mut metrics =
                            Metrics::measure(window.text_system(), crate::stage::FONT_FAMILY, font_size, &settings);
                        metrics.pad_x = 2.;
                        metrics.pad_y = 2.;
                        assert_eq!(metrics.cell_w.as_f32().fract(), 0.);
                        assert_eq!(metrics.line_h.as_f32().fract(), 0.);
                        if spacing < 0 {
                            assert_eq!(metrics.cell_w, px(1.));
                        }
                        for width in [101.1, 100.99, 4. + 24. * metrics.cell_w.as_f32() - 0.01] {
                            let card =
                                Bounds::new(Point::default(), size(px(width), px(32. + 9. * metrics.line_h.as_f32())));
                            let grid = metrics.grid_for(card, crate::header::HEADER);
                            let request = sizing.outer_size(card, &metrics, grid).expect("a matching X11 request");
                            let device = request.to_device_pixels(1.5);
                            // Each side uses 30 device pixels for the shadow and one for the border.
                            // The title strip uses 54; the stage subtracts another 16 logical pixels per axis.
                            let stage = (device - size(DevicePixels(62), DevicePixels(116))).to_pixels(1.5)
                                - size(px(16.), px(16.));
                            assert_eq!(metrics.grid_for(Bounds::new(Point::default(), stage), 0.), grid);
                            if spacing < 0 && width == 101.1 {
                                assert_eq!(grid.0, 97);
                                assert_eq!(device.width, DevicePixels(238));
                            }
                        }
                    }
                })
                .unwrap();
        },
    );
}

#[::core::prelude::v1::test]
fn split_drop_finds_a_fitting_native_width_before_a_quantized_divider_jump() {
    let name = "split_drop_finds_a_fitting_native_width_before_a_quantized_divider_jump";
    with_test_workspace(module_path!(), name, |owner, cx| {
        owner
            .update(cx, |ws, window, _| {
                let sizing =
                    PaneDropSizing { scale: 1.25, x11: true, client_frame: false, insets: Edges::all(8.), header: 0. };
                let mut metrics = Metrics::measure(window.text_system(), crate::stage::FONT_FAMILY, 14., &ws.settings);
                metrics.cell_w = px(8.);
                metrics.pad_x = 6.;
                let layout = json!({"split": {"direction":"horizontal", "ratio":0.50025,
                    "before":{"block_id":"left"}, "after":{"block_id":"right"}}});
                let height = px(300.);
                let area = |width| Bounds::new(Point::default(), size(px(width), height));
                let cols = |area| {
                    let placed = place_stage_layer("card", &layout, area, 8., &Default::default());
                    ["left", "right"].map(|block| metrics.grid_for(placed.bounds_of(block).unwrap(), 0.).0)
                };
                assert_eq!(cols(area(800.45)), [48, 48]);
                assert_eq!(cols(area(800.)), [48, 48]);
                assert_eq!(cols(area(800.8)), [48, 47]);
                // The nearest request fails in the first case, and both bracketing requests
                // fail in the second case. The viewport limit itself cannot fit both panes.
                for width in [800.45, 798.] {
                    let requested = sizing
                        .split_outer_size(area(width), size(px(816.8), px(500.)), |area| {
                            (cols(area).into_iter().all(|n| n >= 48), true)
                        })
                        .expect("1020 device pixels fit both grids at the original ratio");
                    assert_eq!(requested.to_device_pixels(1.25).width, DevicePixels(1020));
                }
            })
            .unwrap();
    });
}

#[::core::prelude::v1::test]
fn pane_windows_require_a_revision_with_qualified_addressed_keys() {
    assert!(!pane_window_revision(None));
    let max = rex_core::control::API_REVISION;
    for revision in 19..=max + 1 {
        assert_eq!(
            pane_window_revision(Some(revision)),
            matches!(revision, 20 | 24) || (30..=max).contains(&revision),
            "r{revision}"
        );
    }
}

#[::core::prelude::v1::test]
fn failed_and_duplicate_native_opens_do_not_add_assignments() {
    with_test_clipboard_workspace(
        module_path!(),
        "failed_and_duplicate_native_opens_do_not_add_assignments",
        |owner, app| {
            app.update(|cx| {
                owner
                    .update(cx, |ws, window, cx| {
                        setup(ws);
                        let scope = Scope::Tab("one".into());
                        let identity = ws.presenter_identity();
                        assert!(
                            ws.presenter_windows
                                .open(
                                    &mut ws.presenters,
                                    scope.clone(),
                                    identity.clone(),
                                    ws.displayed.snapshot(),
                                    cx,
                                    |_, _| None
                                )
                                .is_none()
                        );
                        assert!(ws.presenters.assigned(&identity, &scope).is_none());
                        assert!(ws.presenter_windows.handles.is_empty());
                        let first = present(ws, "one", cx);
                        window.activate_window();
                        assert_eq!(cx.active_window().unwrap().window_id(), owner.window_id());
                        let second = ws
                            .presenter_windows
                            .open(
                                &mut ws.presenters,
                                scope.clone(),
                                identity.clone(),
                                ws.displayed.snapshot(),
                                cx,
                                |_, _| panic!("an existing assignment must not open a second native window"),
                            )
                            .unwrap();
                        assert_eq!(first.window_id(), second.window_id());
                        assert_eq!(cx.active_window().unwrap().window_id(), first.window_id());
                        assert_eq!(ws.presenter_windows.handles.len(), 1);
                    })
                    .unwrap();
                assert_eq!(crate::workspace::workspace_windows(cx), [owner]);
                assert_eq!(cx.windows().len(), 2);
            });
        },
    );
}

fn public_show(name: &str, tabs: &'static [&str], requested: Option<&'static str>) {
    with_test_workspace(module_path!(), name, move |owner, cx| {
        let (_rt, _listener, _peer) = owner
            .update(cx, |ws, window, cx| {
                let fixture = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, view("fixture", 1, tabs));
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let tab = requested.unwrap_or(tabs[0]);
                let before = ws.snapshot().raw().clone();
                let command = Command::ShowTabWindow(requested.map(str::to_owned));
                ws.command(command.clone(), cx);
                let token = ws.presented_tab(tab).expect("public Show opened the requested tab");
                let presenter = ws.presenter_windows.handles[&token];
                assert_eq!(ws.main_tab_id(), Some(tabs[0]));
                assert_eq!(ws.snapshot().raw(), &before);
                assert!(rx.try_recv().is_err(), "Show must not send any ordered work");
                assert_eq!(ws.can_float_tab(Some(tab)), Err("Restore the tab to this window first."));
                for other in tabs.iter().filter(|id| **id != tab) {
                    assert!(ws.tab_to_show_in_window(Some(other)).is_err());
                    ws.command(Command::ShowTabWindow(Some((*other).into())), cx);
                    assert!(ws.presented_tab(other).is_none());
                }
                window.activate_window();
                ws.command(command, cx);
                assert_eq!(ws.presenter_windows.handles.len(), 1);
                assert_eq!(ws.presenter_windows.handles[&token].window_id(), presenter.window_id());
                ws.command(Command::RestoreTabWindow(None), cx);
                assert!(
                    matches!(rx.try_recv(), Ok(Ordered::PostRestoreView { token: restored, .. }) if restored == token)
                );
                assert!(rx.try_recv().is_err(), "Restore must not close anything on Rex");
                assert!(!ws.has_presenter_windows());
                fixture
            })
            .unwrap();
        owner.read(cx).unwrap().installed_control().unwrap().close();
    });
}

#[::core::prelude::v1::test]
fn show_the_only_tab_from_the_dispatcher() {
    public_show("show_the_only_tab_from_the_dispatcher", &["one"], None);
}

#[::core::prelude::v1::test]
fn show_an_inactive_tab_from_the_dispatcher() {
    public_show("show_an_inactive_tab_from_the_dispatcher", &["one", "two"], Some("two"));
}

#[::core::prelude::v1::test]
fn show_the_selected_tab_from_the_dispatcher() {
    public_show("show_the_selected_tab_from_the_dispatcher", &["one", "two"], None);
}

fn outside_drop(test: &str, tabs: &'static [&str], pressed: &'static str, invalidate: Option<fn(&mut Workspace)>) {
    // The test platform models desktop activation; Linux's headless backend doesn't.
    with_test_workspace_using(module_path!(), test, true, move |owner, cx| {
        let (_rt, _listener, _peer) = owner
            .update(cx, |ws, window, cx| {
                let fixture = bootstrap_test_terminal_peer(ws);
                show_test_snapshot(ws, view("fixture", 1, tabs));
                let (tx, mut rx) = ordered_queue::channel();
                ws.ordered_tx = Some(tx);
                let scope = ws.tab_transfer_scope().expect("live drag scope");
                if let Some(invalidate) = invalidate {
                    invalidate(ws);
                }
                let before = ws.snapshot().raw().clone();
                let release = point(px(-2.), px(40.));
                ws.show_dragged_tab_window(&scope, pressed, release, window, cx);
                if invalidate.is_none() {
                    let token = ws.presented_tab(pressed).expect("the pressed tab opened");
                    let native = ws.presenter_windows.handles[&token].window_id();
                    window.activate_window();
                    assert_eq!(cx.active_window().unwrap().window_id(), owner.window_id());
                    ws.show_dragged_tab_window(&scope, pressed, release, window, cx);
                    assert_eq!(ws.presenter_windows.handles[&token].window_id(), native);
                    assert_eq!(cx.active_window().unwrap().window_id(), native);
                    if let Some(other) = tabs.iter().find(|&&tab| tab != pressed) {
                        ws.show_dragged_tab_window(&scope, other, release, window, cx);
                        assert!(ws.presented_tab(other).is_none());
                        assert_eq!(
                            ws.toast.as_ref().unwrap().text.as_ref(),
                            "Restore the other tab to this window first."
                        );
                    }
                    assert_eq!(ws.presenter_windows.handles.len(), 1);
                    assert_eq!(ws.main_tab_id(), Some(tabs[0]));
                } else {
                    assert!(!ws.has_presenter_windows());
                    assert!(ws.toast.is_none());
                }
                assert_eq!(ws.snapshot().raw(), &before);
                assert!(rx.try_recv().is_err(), "outside drop must not send any ordered work");
                fixture
            })
            .unwrap();
        if let Some(ctl) = owner.read(cx).unwrap().installed_control() {
            ctl.close();
        }
    });
}

#[::core::prelude::v1::test]
fn outside_drop_mouse_up_dispatches_once_and_returns_to_its_slot_on_failure() {
    use crate::{
        chrome::tab_drag::Axis,
        motion::{Feel, Spring, Style},
    };
    use std::time::{Duration, Instant};

    with_test_workspace(
        module_path!(),
        "outside_drop_mouse_up_dispatches_once_and_returns_to_its_slot_on_failure",
        |owner, cx| {
            let ((rt, _listener, mut peer), mut ordered_rx) = owner
                .update(cx, |ws, _, _| {
                    let fixture = bootstrap_test_terminal_peer(ws);
                    show_test_snapshot(ws, view("fixture", 1, &["one", "two"]));
                    ws.settings.toolbar_layout = crate::settings::ToolbarLayout::Above;
                    ws.motion = Style::Off;
                    let (tx, rx) = ordered_queue::channel();
                    ws.ordered_tx = Some(tx);
                    ws.presenter_windows.test_open = Some(OpenProbe { attempts: 0, fail: true });
                    (fixture, rx)
                })
                .unwrap();
            cx.update_window(owner.into(), |_, window, cx| window.draw(cx).clear(cx)).unwrap();
            let release = point(px(-10.), px(40.));
            let attempts = |cx: &App| owner.read(cx).unwrap().presenter_windows.test_open.as_ref().unwrap().attempts;
            let arm = |cx: &mut App, stale| {
                owner
                    .update(cx, |ws, _, _| {
                        let scope = ws.tab_transfer_scope().expect("live drag scope");
                        ws.tab_reorder.arm_test_tab(scope, "two", 64., point(px(80.), px(40.)));
                        let track = ws.tab_reorder.track("fixture", Axis::X);
                        ws.tab_reorder.layout(track, &["one", "two"], &[60.; 2], 4., 0.);
                        if stale {
                            ws.navigation += 1;
                        }
                    })
                    .unwrap()
            };

            arm(cx, true);
            input(owner, cx, [up(release)]);
            assert_eq!(attempts(cx), 0, "stale mouse-up must not open");
            arm(cx, false);
            input(owner, cx, [up(release), up(release)]);
            assert_eq!(attempts(cx), 1, "duplicate mouse-up must not retry a failed open");
            owner
                .update(cx, |ws, _, _| {
                    assert!(ws.presented_tab("two").is_none());
                    assert!(ws.presenter_windows.handles.is_empty());
                    assert_eq!(ws.toast.as_ref().unwrap().text.as_ref(), "Couldn’t open the tab window. Try again.");
                    let track = ws.tab_reorder.track("fixture", Axis::X);
                    let layout = ws.tab_reorder.layout(track, &["one", "two"], &[60.; 2], 4., 0.);
                    assert_eq!(layout.order(2).collect::<Vec<_>>(), [0, 1]);
                    let mut spring = Spring::pixels(240., Feel::Move);
                    let (position, lifted) = layout.step(1, 64., &mut spring, Style::Off, Instant::now());
                    assert_eq!(position, 64.);
                    assert!(layout.has_landed(1, lifted));
                    ws.presenter_windows.test_open.as_mut().unwrap().fail = false;
                })
                .unwrap();

            arm(cx, false);
            input(owner, cx, [up(release), up(release)]);
            assert_eq!(attempts(cx), 2, "a valid drop opens exactly once");
            let ws = owner.read(cx).unwrap();
            assert!(ws.presented_tab("two").is_some());
            assert_eq!(ws.main_tab_id(), Some("one"));
            assert_eq!(ws.snapshot().raw(), &view("fixture", 1, &["one", "two"]));
            assert!(ordered_rx.try_recv().is_err());
            rt.block_on(async {
                use futures::StreamExt;
                let result = tokio::time::timeout(Duration::from_millis(100), peer.next()).await;
                assert!(result.is_err(), "unexpected direct request: {result:?}");
            });
            ws.installed_control().unwrap().close();
        },
    );
}

#[::core::prelude::v1::test]
fn outside_drop_opens_the_pressed_inactive_tab() {
    outside_drop("outside_drop_opens_the_pressed_inactive_tab", &["one", "two"], "two", None);
}

#[::core::prelude::v1::test]
fn outside_drop_opens_the_selected_tab() {
    outside_drop("outside_drop_opens_the_selected_tab", &["one", "two"], "one", None);
}

#[::core::prelude::v1::test]
fn outside_drop_opens_the_only_tab() {
    outside_drop("outside_drop_opens_the_only_tab", &["one"], "one", None);
}

#[::core::prelude::v1::test]
fn outside_drop_ignores_a_removed_tab() {
    outside_drop(
        "outside_drop_ignores_a_removed_tab",
        &["one", "two"],
        "two",
        Some(|ws| {
            show_test_snapshot(ws, view("fixture", 2, &["one"]));
        }),
    );
}

#[::core::prelude::v1::test]
fn outside_drop_ignores_a_changed_session() {
    outside_drop(
        "outside_drop_ignores_a_changed_session",
        &["one", "two"],
        "two",
        Some(|ws| {
            crate::workspace::tests::show_test_session(ws, "other");
            show_test_snapshot(ws, view("other", 1, &["one", "two"]));
        }),
    );
}

#[::core::prelude::v1::test]
fn outside_drop_ignores_a_stale_navigation_generation() {
    outside_drop(
        "outside_drop_ignores_a_stale_navigation_generation",
        &["one", "two"],
        "two",
        Some(|ws| {
            ws.navigation += 1;
        }),
    );
}

#[::core::prelude::v1::test]
fn outside_drop_ignores_a_disconnected_workspace() {
    outside_drop(
        "outside_drop_ignores_a_disconnected_workspace",
        &["one", "two"],
        "two",
        Some(|ws| {
            ws.control_state.take_for_disconnect().unwrap().close();
        }),
    );
}
